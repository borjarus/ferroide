//! The extensions of this FerroIDE: built in, installed and in development,
//! their enabled state and approved permissions, and what they contribute.
//!
//! Layout under `<data>/extensions/`:
//!
//! ```text
//! installed/<id>/        unpacked packages (extension.toml at the root)
//! registry/<hash>/       shallow clones of registry repositories
//! state.json             disabled ids, approved permissions, dev folders
//! ```
//!
//! An installed extension replaces a built-in one with the same id, and a
//! development folder ([`ExtensionManager::install_dev`]) replaces both.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
};

use anyhow::{Context as _, Result, bail};
use ferro_languages::{LanguageRegistry, manifest::LanguageServerManifest, pack_from_files};
use serde::{Deserialize, Serialize};

use crate::{
    host::HostEnv,
    manifest::{
        ActionEntry, DebugAdapterEntry, ExtensionManifest, PanelEntry, RunTemplateEntry, Snippet,
        SnippetFile,
    },
    package::{self, TrustedKeys},
    permissions::Permissions,
    registry::{Index, IndexEntry, RegistryClone},
    runtime::{
        CallError, Command, Context, Level, Limits, Outcome, PanelContent, WasmExtension,
        WasmSource,
    },
};

mod builtin {
    include!(concat!(env!("OUT_DIR"), "/builtin_extensions.rs"));
}

/// How many log lines are kept per extension.
const LOG_LINES: usize = 200;

/// Where an extension comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// Shipped with FerroIDE (`extensions/builtin/`): trusted.
    Builtin,
    /// Installed from a package or the registry.
    Installed,
    /// A folder being developed (Install Dev Extension).
    Dev,
}

/// An extension's files.
#[derive(Debug, Clone)]
pub enum Files {
    Embedded(&'static [(&'static str, &'static [u8])]),
    Dir(PathBuf),
}

impl Files {
    pub fn read(&self, rel: &str) -> Option<Vec<u8>> {
        match self {
            Files::Embedded(files) => files
                .iter()
                .find(|(name, _)| *name == rel)
                .map(|(_, data)| data.to_vec()),
            Files::Dir(dir) => fs::read(dir.join(rel)).ok(),
        }
    }

    pub fn read_string(&self, rel: &str) -> Option<String> {
        self.read(rel)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// The files directly inside folder `rel`: (file name, text).
    pub fn folder(&self, rel: &str) -> Vec<(String, String)> {
        let rel = rel.trim_end_matches('/');
        match self {
            Files::Embedded(files) => files
                .iter()
                .filter_map(|(name, data)| {
                    let rest = name.strip_prefix(rel)?.strip_prefix('/')?;
                    (!rest.contains('/'))
                        .then(|| (rest.to_string(), String::from_utf8_lossy(data).into_owned()))
                })
                .collect(),
            Files::Dir(dir) => fs::read_dir(dir.join(rel))
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                        .filter_map(|e| {
                            let text = fs::read_to_string(e.path()).ok()?;
                            Some((e.file_name().to_string_lossy().into_owned(), text))
                        })
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        match self {
            Files::Dir(dir) => Some(dir),
            Files::Embedded(_) => None,
        }
    }
}

/// One loaded extension.
pub struct Extension {
    pub manifest: ExtensionManifest,
    pub origin: Origin,
    pub files: Files,
    wasm: Mutex<Option<Arc<WasmExtension>>>,
    snippets: OnceLock<Vec<(String, Snippet)>>,
    logs: Arc<Mutex<VecDeque<String>>>,
}

impl std::fmt::Debug for Extension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Extension")
            .field("id", &self.manifest.id)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

impl Extension {
    fn new(manifest: ExtensionManifest, origin: Origin, files: Files) -> Self {
        Self {
            manifest,
            origin,
            files,
            wasm: Mutex::new(None),
            snippets: OnceLock::new(),
            logs: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    pub fn id(&self) -> &str {
        &self.manifest.id
    }

    /// The component, if it was created (it is loaded on its first call).
    pub fn wasm_if_created(&self) -> Option<Arc<WasmExtension>> {
        lock(&self.wasm).clone()
    }

    /// Snippets of every `[[snippets]]` file, with their language.
    pub fn snippets(&self) -> &[(String, Snippet)] {
        self.snippets.get_or_init(|| {
            let mut out = Vec::new();
            for entry in &self.manifest.snippets {
                let Some(text) = self.files.read_string(&entry.path) else {
                    tracing::warn!("{}: {} is missing", self.id(), entry.path);
                    continue;
                };
                match SnippetFile::parse(&text) {
                    Ok(file) => out.extend(
                        file.snippet
                            .into_iter()
                            .map(|s| (entry.language.clone(), s)),
                    ),
                    Err(err) => tracing::warn!("{}: {}: {err}", self.id(), entry.path),
                }
            }
            out
        })
    }

    fn log(&self, line: String) {
        let mut logs = lock(&self.logs);
        if logs.len() >= LOG_LINES {
            logs.pop_front();
        }
        logs.push_back(line);
    }
}

/// What the host gives extensions, from the user's settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostConfig {
    pub limits: Limits,
    /// `[extensions.settings.<id>]`.
    pub settings: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct StateFile {
    disabled: BTreeSet<String>,
    approved: BTreeMap<String, Permissions>,
    dev: Vec<PathBuf>,
}

/// A newer version in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub id: String,
    pub installed: String,
    pub entry: IndexEntry,
    /// The new version asks for permissions not approved yet.
    pub needs_approval: bool,
}

/// Every extension and its state.
pub struct ExtensionManager {
    /// `<data>/extensions`; `None` keeps everything in memory (tests).
    root: Option<PathBuf>,
    config: RwLock<HostConfig>,
    state: Mutex<StateFile>,
    extensions: RwLock<Vec<Arc<Extension>>>,
    /// Problems found while loading, for the Extensions page.
    problems: Mutex<Vec<String>>,
}

impl std::fmt::Debug for ExtensionManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.extensions().iter().map(|e| e.id().to_string()))
            .finish()
    }
}

impl ExtensionManager {
    /// Load the built-in extensions and those under `root`
    /// (`<data>/extensions`).
    pub fn new(root: Option<PathBuf>, config: HostConfig) -> Self {
        let state = root
            .as_ref()
            .and_then(|r| fs::read_to_string(r.join("state.json")).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let manager = Self {
            root,
            config: RwLock::new(config),
            state: Mutex::new(state),
            extensions: RwLock::new(Vec::new()),
            problems: Mutex::new(Vec::new()),
        };
        manager.reload();
        manager
    }

    /// Only the built-in extensions, in memory.
    pub fn builtin_only() -> Self {
        Self::new(None, HostConfig::default())
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    fn installed_dir(&self) -> Option<PathBuf> {
        self.root.as_ref().map(|r| r.join("installed"))
    }

    /// Where registry clones live.
    pub fn registry_dir(&self) -> Option<PathBuf> {
        self.root.as_ref().map(|r| r.join("registry"))
    }

    /// Read every extension again (after installing or removing one).
    pub fn reload(&self) {
        let mut found: Vec<Arc<Extension>> = Vec::new();
        let mut problems = Vec::new();
        let mut add = |ext: Extension| {
            found.retain(|e| e.id() != ext.id());
            found.push(Arc::new(ext));
        };
        for (folder, files) in builtin::EXTENSIONS {
            let files = Files::Embedded(files);
            match files
                .read_string("extension.toml")
                .ok_or_else(|| anyhow::anyhow!("no extension.toml"))
                .and_then(|t| Ok(ExtensionManifest::parse(&t)?))
            {
                Ok(manifest) => add(Extension::new(manifest, Origin::Builtin, files)),
                // Built-in manifests are checked by tests.
                Err(err) => tracing::error!("built-in extension {folder}: {err}"),
            }
        }
        if let Some(dir) = self.installed_dir()
            && let Ok(entries) = fs::read_dir(&dir)
        {
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.join("extension.toml").is_file()
                        && !p
                            .file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
                })
                .collect();
            dirs.sort();
            for dir in dirs {
                match package::read_manifest(&dir) {
                    Ok(manifest) => {
                        add(Extension::new(manifest, Origin::Installed, Files::Dir(dir)))
                    }
                    Err(err) => problems.push(format!("{}: {err:#}", dir.display())),
                }
            }
        }
        let dev = lock(&self.state).dev.clone();
        for dir in dev {
            match package::read_manifest(&dir) {
                Ok(manifest) => add(Extension::new(manifest, Origin::Dev, Files::Dir(dir))),
                Err(err) => problems.push(format!("{}: {err:#}", dir.display())),
            }
        }
        found.sort_by(|a, b| {
            a.manifest
                .name
                .to_lowercase()
                .cmp(&b.manifest.name.to_lowercase())
        });
        for p in &problems {
            tracing::warn!("extension: {p}");
        }
        *self.extensions.write().unwrap_or_else(|e| e.into_inner()) = found;
        *lock(&self.problems) = problems;
    }

    pub fn extensions(&self) -> Vec<Arc<Extension>> {
        self.extensions
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn get(&self, id: &str) -> Option<Arc<Extension>> {
        self.extensions().into_iter().find(|e| e.id() == id)
    }

    /// Problems found while loading.
    pub fn problems(&self) -> Vec<String> {
        lock(&self.problems).clone()
    }

    fn save_state(&self) {
        let Some(root) = &self.root else { return };
        let state = lock(&self.state).clone();
        let result = fs::create_dir_all(root).and_then(|()| {
            fs::write(
                root.join("state.json"),
                serde_json::to_string_pretty(&state).unwrap_or_default(),
            )
        });
        if let Err(err) = result {
            tracing::warn!("could not save the extensions' state: {err}");
        }
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        !lock(&self.state).disabled.contains(id)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) {
        {
            let mut state = lock(&self.state);
            if enabled {
                state.disabled.remove(id);
            } else {
                state.disabled.insert(id.to_string());
            }
        }
        if let Some(ext) = self.get(id) {
            // Disabling stops the component; enabling clears a fault-disable.
            if let Some(wasm) = lock(&ext.wasm).take() {
                wasm.unload();
            }
        }
        self.save_state();
    }

    /// The extensions that are enabled.
    pub fn enabled(&self) -> Vec<Arc<Extension>> {
        self.extensions()
            .into_iter()
            .filter(|e| self.is_enabled(e.id()))
            .collect()
    }

    /// What the extension may do: everything for built-in ones, otherwise
    /// what it asks for and the user approved.
    pub fn granted(&self, ext: &Extension) -> Permissions {
        if ext.origin == Origin::Builtin {
            return Permissions::all();
        }
        let approved = lock(&self.state)
            .approved
            .get(ext.id())
            .cloned()
            .unwrap_or_default();
        ext.manifest.permissions.intersect(&approved)
    }

    /// Whether the extension asks for permissions the user has not
    /// approved.
    pub fn needs_approval(&self, ext: &Extension) -> bool {
        ext.origin != Origin::Builtin
            && !ext.manifest.permissions.is_empty()
            && self.granted(ext)
                != ext
                    .manifest
                    .permissions
                    .intersect(&ext.manifest.permissions)
    }

    /// Approve everything the extension asks for.
    pub fn approve(&self, id: &str) {
        let Some(ext) = self.get(id) else { return };
        lock(&self.state)
            .approved
            .insert(id.to_string(), ext.manifest.permissions.clone());
        if let Some(wasm) = lock(&ext.wasm).take() {
            wasm.unload();
        }
        self.save_state();
    }

    /// Take every approval of the extension back.
    pub fn revoke(&self, id: &str) {
        lock(&self.state).approved.remove(id);
        if let Some(ext) = self.get(id)
            && let Some(wasm) = lock(&ext.wasm).take()
        {
            wasm.unload();
        }
        self.save_state();
    }

    /// New limits and extension settings; loaded components restart with
    /// them on their next call.
    pub fn set_config(&self, config: HostConfig) {
        let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
        if *current == config {
            return;
        }
        *current = config;
        drop(current);
        for ext in self.extensions() {
            lock(&ext.wasm).take();
        }
    }

    // ----- contributions ---------------------------------------------------

    /// Add the Language Packs of the enabled extensions to `registry`, and
    /// their language servers to the packs they serve. Language servers of
    /// extensions without the `process` permission for them are left out.
    /// Returns the problems found.
    pub fn extend_registry(&self, registry: &mut LanguageRegistry) -> Vec<String> {
        let mut problems = Vec::new();
        for ext in self.enabled() {
            let granted = self.granted(&ext);
            for folder in &ext.manifest.languages {
                let files = ext.files.folder(folder);
                let origin = format!("{}/{folder}", ext.id());
                match pack_from_files(&origin, &files) {
                    Ok((mut manifest, queries)) => {
                        manifest.language_servers.retain(|s| {
                            let allowed = granted.may_run(&s.command);
                            if !allowed {
                                problems.push(format!(
                                    "{}: language server {} needs the permission to run {}",
                                    ext.id(),
                                    s.id,
                                    s.command
                                ));
                            }
                            allowed
                        });
                        let dir = ext.files.dir().map(|d| d.join(folder));
                        registry.add(manifest, dir, queries);
                    }
                    Err(err) => problems.push(err.to_string()),
                }
            }
        }
        // Servers after every pack, so they can serve an extension's language.
        for ext in self.enabled() {
            let granted = self.granted(&ext);
            for server in &ext.manifest.language_servers {
                let command = server.command.clone().unwrap_or_else(|| server.id.clone());
                if !server.from_extension && !granted.may_run(&command) {
                    problems.push(format!(
                        "{}: language server {} needs the permission to run {command}",
                        ext.id(),
                        server.id
                    ));
                    continue;
                }
                for language in &server.languages {
                    let manifest = LanguageServerManifest {
                        id: server.id.clone(),
                        command: command.clone(),
                        args: server.args.clone(),
                        install: Default::default(),
                        features: server.features.clone(),
                    };
                    if !registry.add_language_server(language, manifest) {
                        problems.push(format!(
                            "{}: language server {} serves unknown language {language}",
                            ext.id(),
                            server.id
                        ));
                    }
                }
            }
        }
        for p in &problems {
            tracing::warn!("extension: {p}");
        }
        problems
    }

    /// Theme files of the enabled extensions: (extension id, JSON).
    pub fn themes(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for ext in self.enabled() {
            for path in &ext.manifest.themes {
                match ext.files.read_string(path) {
                    Some(text) => out.push((ext.id().to_string(), text)),
                    None => tracing::warn!("{}: {path} is missing", ext.id()),
                }
            }
        }
        out
    }

    /// Snippets for `language` (and those for every language).
    pub fn snippets(&self, language: &str) -> Vec<Snippet> {
        self.enabled()
            .iter()
            .flat_map(|e| {
                e.snippets()
                    .iter()
                    .filter(|(l, _)| l == "*" || l.eq_ignore_ascii_case(language))
                    .map(|(_, s)| s.clone())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Run templates offered for a project: those without markers, and
    /// those whose marker file is in the root.
    pub fn run_templates(&self, root: &Path) -> Vec<(String, RunTemplateEntry)> {
        self.enabled()
            .iter()
            .flat_map(|e| {
                e.manifest
                    .run_templates
                    .iter()
                    .filter(|t| {
                        t.markers.is_empty() || t.markers.iter().any(|m| root.join(m).exists())
                    })
                    .map(|t| (e.id().to_string(), t.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Actions of the enabled extensions.
    pub fn actions(&self) -> Vec<(Arc<Extension>, ActionEntry)> {
        self.enabled()
            .into_iter()
            .flat_map(|e| {
                e.manifest
                    .actions
                    .clone()
                    .into_iter()
                    .map(move |a| (e.clone(), a))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Panels of the enabled extensions.
    pub fn panels(&self) -> Vec<(Arc<Extension>, PanelEntry)> {
        self.enabled()
            .into_iter()
            .flat_map(|e| {
                e.manifest
                    .panels
                    .clone()
                    .into_iter()
                    .map(move |p| (e.clone(), p))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// Debug adapters of the enabled extensions.
    pub fn debug_adapters(&self) -> Vec<(Arc<Extension>, DebugAdapterEntry)> {
        self.enabled()
            .into_iter()
            .flat_map(|e| {
                e.manifest
                    .debug_adapters
                    .clone()
                    .into_iter()
                    .map(move |d| (e.clone(), d))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The extension's component, created on first use (and compiled on
    /// its first call).
    pub fn wasm(&self, id: &str) -> Result<Arc<WasmExtension>, CallError> {
        let ext = self
            .get(id)
            .ok_or_else(|| CallError::Load(format!("no extension {id}")))?;
        if !self.is_enabled(id) {
            return Err(CallError::Disabled(format!("{id} is disabled")));
        }
        let mut slot = lock(&ext.wasm);
        if let Some(wasm) = &*slot {
            return Ok(wasm.clone());
        }
        let path = ext
            .manifest
            .wasm
            .as_ref()
            .ok_or_else(|| CallError::Load(format!("{id} has no component")))?;
        let source = match &ext.files {
            Files::Dir(dir) => WasmSource::File(dir.join(path)),
            Files::Embedded(_) => WasmSource::Bytes(
                ext.files
                    .read(path)
                    .ok_or_else(|| CallError::Load(format!("{id}: {path} is missing")))?
                    .into(),
            ),
        };
        let config = self
            .config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut env = HostEnv::new(id, self.granted(&ext));
        env.settings = config.settings.get(id).cloned().unwrap_or_default();
        let logs = ext.logs.clone();
        let default_log = env.log.clone();
        env.log = Arc::new(move |id, level, message| {
            default_log(id, level, message);
            let mut logs = lock(&logs);
            if logs.len() >= LOG_LINES {
                logs.pop_front();
            }
            let tag = match level {
                Level::Error => "error",
                Level::Warning => "warning",
                Level::Info => "info",
            };
            logs.push_back(format!("[{tag}] {message}"));
        });
        let wasm = Arc::new(WasmExtension::new(id, source, Arc::new(env), config.limits));
        *slot = Some(wasm.clone());
        Ok(wasm)
    }

    fn logged<T>(&self, ext: &str, result: Result<T, CallError>) -> Result<T, CallError> {
        if let Err(err) = &result
            && let Some(ext) = self.get(ext)
        {
            ext.log(format!("[error] {err}"));
        }
        result
    }

    /// Run an extension's action (blocking).
    pub fn run_action(&self, ext: &str, action: &str, cx: Context) -> Result<Outcome, CallError> {
        let result = self.wasm(ext).and_then(|w| w.run_action(action, cx));
        self.logged(ext, result)
    }

    /// A panel's rows (blocking).
    pub fn panel_content(
        &self,
        ext: &str,
        panel: &str,
        cx: Context,
    ) -> Result<PanelContent, CallError> {
        let result = self.wasm(ext).and_then(|w| w.panel_content(panel, cx));
        self.logged(ext, result)
    }

    /// A panel row was activated (blocking).
    pub fn panel_activate(
        &self,
        ext: &str,
        panel: &str,
        item: &str,
        cx: Context,
    ) -> Result<Outcome, CallError> {
        let result = self
            .wasm(ext)
            .and_then(|w| w.panel_activate(panel, item, cx));
        self.logged(ext, result)
    }

    /// The command of a language server an extension computes
    /// (`from_extension = true`); `None` when no enabled extension declares
    /// `server` that way. Blocking: loads the component.
    pub fn server_command(&self, server: &str, root: &Path) -> Option<Result<Command, String>> {
        let ext = self.enabled().into_iter().find(|e| {
            e.manifest
                .language_servers
                .iter()
                .any(|s| s.id == server && s.from_extension)
        })?;
        let result = self
            .wasm(ext.id())
            .and_then(|w| w.language_server_command(server, root));
        Some(self.checked_command(&ext, self.logged(ext.id(), result)))
    }

    /// The command of a debug adapter an extension contributes: its static
    /// `command`, or the one its component computes.
    pub fn adapter_command(&self, adapter: &str, root: &Path) -> Option<Result<Command, String>> {
        let (ext, entry) = self
            .debug_adapters()
            .into_iter()
            .find(|(_, d)| d.id == adapter)?;
        if let Some(command) = &entry.command {
            let command = Command {
                program: command.clone(),
                args: entry.args.clone(),
                env: Vec::new(),
            };
            return Some(self.checked_command(&ext, Ok(command)));
        }
        let result = self
            .wasm(ext.id())
            .and_then(|w| w.debug_adapter_command(adapter, root));
        Some(self.checked_command(&ext, self.logged(ext.id(), result)))
    }

    /// A program an extension wants started counts as running a process.
    fn checked_command(
        &self,
        ext: &Extension,
        result: Result<Command, CallError>,
    ) -> Result<Command, String> {
        let command = result.map_err(|e| e.to_string())?;
        if self.granted(ext).may_run(&command.program) {
            Ok(command)
        } else {
            Err(format!(
                "{}: permission denied: running {} (not approved for this extension)",
                ext.id(),
                command.program
            ))
        }
    }

    /// The extension's recent log lines.
    pub fn logs(&self, id: &str) -> Vec<String> {
        self.get(id)
            .map(|e| lock(&e.logs).iter().cloned().collect())
            .unwrap_or_default()
    }

    // ----- installing ------------------------------------------------------

    /// Install a package (replacing an installed version). With `approve`,
    /// the permissions it asks for are approved too.
    pub fn install_package(&self, bytes: &[u8], approve: bool) -> Result<Arc<Extension>> {
        let installed = self
            .installed_dir()
            .ok_or_else(|| anyhow::anyhow!("extensions are not stored on disk"))?;
        fs::create_dir_all(&installed)?;
        let tmp = installed.join(format!(".tmp-{}", &package::sha256_hex(bytes)[..12]));
        if tmp.exists() {
            fs::remove_dir_all(&tmp)?;
        }
        let manifest = package::unpack(bytes, &tmp)?;
        if let Some(wasm) = &manifest.wasm
            && !tmp.join(wasm).is_file()
        {
            let _ = fs::remove_dir_all(&tmp);
            bail!("{}: the package has no {wasm}", manifest.id);
        }
        let id = manifest.id.clone();
        // Stop the running version before its files go.
        if let Some(old) = self.get(&id)
            && let Some(wasm) = lock(&old.wasm).take()
        {
            wasm.unload();
        }
        let target = installed.join(&id);
        if target.exists() {
            let old = installed.join(format!(".old-{id}"));
            let _ = fs::remove_dir_all(&old);
            fs::rename(&target, &old).with_context(|| format!("replacing {}", target.display()))?;
            let _ = fs::remove_dir_all(&old);
        }
        fs::rename(&tmp, &target)?;
        {
            let mut state = lock(&self.state);
            state.dev.retain(|d| {
                package::read_manifest(d)
                    .map(|m| m.id != id)
                    .unwrap_or(true)
            });
            if approve {
                state
                    .approved
                    .insert(id.clone(), manifest.permissions.clone());
            }
        }
        self.save_state();
        self.reload();
        self.get(&id)
            .ok_or_else(|| anyhow::anyhow!("{id} did not load after installing"))
    }

    /// Use a folder as an extension (development): its files are read in
    /// place, so a rebuilt component is picked up after Reload.
    pub fn install_dev(&self, dir: &Path, approve: bool) -> Result<Arc<Extension>> {
        let manifest = package::read_manifest(dir)?;
        {
            let mut state = lock(&self.state);
            let dir = dir.to_path_buf();
            if !state.dev.contains(&dir) {
                state.dev.push(dir);
            }
            if approve {
                state
                    .approved
                    .insert(manifest.id.clone(), manifest.permissions.clone());
            }
        }
        self.save_state();
        self.reload();
        self.get(&manifest.id)
            .ok_or_else(|| anyhow::anyhow!("{} did not load", manifest.id))
    }

    /// Remove an installed or development extension (built-in ones can only
    /// be disabled).
    pub fn uninstall(&self, id: &str) -> Result<()> {
        let ext = self
            .get(id)
            .ok_or_else(|| anyhow::anyhow!("no extension {id}"))?;
        if let Some(wasm) = lock(&ext.wasm).take() {
            wasm.unload();
        }
        match ext.origin {
            Origin::Builtin => bail!("{id} is built in; disable it instead"),
            Origin::Installed => {
                if let Some(dir) = ext.files.dir() {
                    fs::remove_dir_all(dir)?;
                }
            }
            Origin::Dev => {
                let dir = ext.files.dir().map(Path::to_path_buf);
                lock(&self.state).dev.retain(|d| Some(d) != dir.as_ref());
            }
        }
        {
            let mut state = lock(&self.state);
            state.approved.remove(id);
            state.disabled.remove(id);
        }
        self.save_state();
        self.reload();
        Ok(())
    }

    // ----- registry --------------------------------------------------------

    /// The clone of a registry repository (not synced yet).
    pub fn registry(&self, url: &str) -> Result<RegistryClone> {
        let dir = self
            .registry_dir()
            .ok_or_else(|| anyhow::anyhow!("extensions are not stored on disk"))?;
        Ok(RegistryClone::new(url, &dir))
    }

    /// Download, verify and install an index entry (blocking).
    pub fn install_from_registry(
        &self,
        registry: &RegistryClone,
        entry: &IndexEntry,
        keys: &TrustedKeys,
        allow_unsigned: bool,
        approve: bool,
    ) -> Result<Arc<Extension>> {
        let bytes = registry.fetch(entry)?;
        keys.verify(
            &bytes,
            &entry.sha256,
            entry.signature.as_deref(),
            entry.key.as_deref(),
            allow_unsigned,
        )
        .with_context(|| format!("{} {}", entry.id, entry.version))?;
        // The package must be what the index says it is.
        let tmp = tempdir_in(&self.installed_dir().unwrap_or_default())?;
        let check = package::unpack(&bytes, &tmp.join("x"));
        let _ = fs::remove_dir_all(&tmp);
        let manifest = check?;
        if manifest.id != entry.id || manifest.version != entry.version {
            bail!(
                "the package holds {} {}, the registry announced {} {}",
                manifest.id,
                manifest.version,
                entry.id,
                entry.version
            );
        }
        self.install_package(&bytes, approve)
    }

    /// Installed extensions with a newer compatible version in `index`.
    pub fn updates(&self, index: &Index) -> Vec<Update> {
        let mut out = Vec::new();
        for ext in self.extensions() {
            if ext.origin != Origin::Installed {
                continue;
            }
            let Some(entry) = index.find(ext.id()) else {
                continue;
            };
            if entry.semver() > ext.manifest.semver() {
                let approved = self.granted(&ext);
                out.push(Update {
                    id: ext.id().to_string(),
                    installed: ext.manifest.version.clone(),
                    entry: entry.clone(),
                    needs_approval: !entry.permissions.is_empty()
                        && !approved.covers(&entry.permissions),
                });
            }
        }
        out
    }

    /// Install every update whose permissions are already approved;
    /// returns the installed ones and those waiting for approval or failing.
    pub fn apply_updates(
        &self,
        registry: &RegistryClone,
        index: &Index,
        keys: &TrustedKeys,
        allow_unsigned: bool,
    ) -> (Vec<Update>, Vec<(Update, String)>) {
        let mut done = Vec::new();
        let mut skipped = Vec::new();
        for update in self.updates(index) {
            if update.needs_approval {
                skipped.push((update, "asks for new permissions".to_string()));
                continue;
            }
            match self.install_from_registry(registry, &update.entry, keys, allow_unsigned, false) {
                Ok(_) => done.push(update),
                Err(err) => skipped.push((update, format!("{err:#}"))),
            }
        }
        (done, skipped)
    }
}

fn tempdir_in(parent: &Path) -> Result<PathBuf> {
    fs::create_dir_all(parent)?;
    for i in 0..100u32 {
        let dir = parent.join(format!(".check-{}-{i}", std::process::id()));
        if fs::create_dir(&dir).is_ok() {
            return Ok(dir);
        }
    }
    bail!("cannot create a temporary folder in {}", parent.display())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
