//! Extensions in the window (Stage 11): the process-wide
//! [`ExtensionManager`], and what its extensions contribute — Language
//! Packs, themes, snippets, run templates, language servers and debug
//! adapters, actions with key bindings, and data-driven panels.
//!
//! Calls into an extension block (it runs on its own thread with time and
//! memory limits), so they always run on the background executor; the
//! results come back to the window as an [`Outcome`].

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, RwLock},
    time::Duration,
};

use ferro_extensions::{
    ExtensionManager, HostConfig, Limits,
    manifest::{ActionEntry, Snippet},
    package::TrustedKeys,
    runtime::{Context as ExtContext, Level, Outcome},
};
use ferro_services::TextPos;
use ferro_ui::{tr, tr_args};
use gpui_kit::{
    Action, App, AppContext as _, Context, Global, KeyBinding, KeyBindingContextPredicate, Window,
    component::{ThemeRegistry, WindowExt as _, notification::Notification},
};

use crate::{
    app_state::AppState, requests::OpenLocation, tool_window::ToolWindowKind, workspace::Workspace,
};

static MANAGER: RwLock<Option<Arc<ExtensionManager>>> = RwLock::new(None);

/// The extensions of this process. Before [`init`] (unit tests, the
/// storybook) only the built-in ones, in memory.
pub fn manager() -> Arc<ExtensionManager> {
    if let Some(manager) = MANAGER.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return manager;
    }
    let mut slot = MANAGER.write().unwrap_or_else(|e| e.into_inner());
    slot.get_or_insert_with(|| Arc::new(ExtensionManager::builtin_only()))
        .clone()
}

/// Run an extension's action (with key bindings and in the Command
/// Palette): `<extension>.<action>`.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct RunExtensionAction {
    pub extension: String,
    pub action: String,
}

/// Apply what an extension answered (sent by the extension panels).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct ApplyExtensionOutcome {
    pub extension: String,
    pub outcome: Outcome,
}

/// UI state around the manager.
#[derive(Default)]
pub struct ExtensionsUi {
    /// Names of the themes extensions registered.
    pub themes: Vec<String>,
    /// The result of the last registry check, for the Extensions page.
    pub update_status: Option<String>,
    /// Bumped whenever extensions change, so views reload.
    pub generation: u64,
}

impl Global for ExtensionsUi {}

/// Limits and per-extension settings from `[extensions]`.
pub fn host_config(settings: &ferro_settings::ExtensionsSettings) -> HostConfig {
    HostConfig {
        limits: Limits {
            memory: (settings.memory_limit_mb as usize) << 20,
            call_time: Duration::from_millis(settings.call_time_limit_ms),
        },
        settings: settings
            .settings
            .iter()
            .map(|(id, values)| {
                (
                    id.clone(),
                    values.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
                )
            })
            .collect(),
    }
}

/// Load the extensions (from `<data>/extensions` when `persist`) and
/// register their themes. Call before the Language Packs are loaded.
pub fn init(persist: bool, cx: &mut App) {
    let state = AppState::global(cx);
    let root = persist.then(|| state.paths.data_dir.join("extensions"));
    let config = host_config(&state.settings.extensions);
    let mut slot = MANAGER.write().unwrap_or_else(|e| e.into_inner());
    // In memory (tests run many apps in one process), one manager is
    // shared; on disk, the app's own.
    if persist || slot.is_none() {
        *slot = Some(Arc::new(ExtensionManager::new(root, config)));
    }
    drop(slot);
    cx.set_global(ExtensionsUi::default());
    register_themes(cx);
}

/// Register the themes of the enabled extensions with GPUI Kit.
fn register_themes(cx: &mut App) {
    let mut names = Vec::new();
    for (id, json) in manager().themes() {
        match ThemeRegistry::global_mut(cx).load_themes_from_str(&json) {
            Ok(()) => {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) {
                    names.extend(
                        value["themes"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|t| t["name"].as_str().map(str::to_string)),
                    );
                }
            }
            Err(err) => tracing::warn!("extension {id}: theme: {err:#}"),
        }
    }
    cx.global_mut::<ExtensionsUi>().themes = names;
}

/// Theme names of enabled extensions, for the Settings window (interned:
/// the choice list wants `'static` ids).
pub fn extension_theme_names() -> Vec<&'static str> {
    manager()
        .themes()
        .iter()
        .filter_map(|(_, json)| serde_json::from_str::<serde_json::Value>(json).ok())
        .flat_map(|value| {
            value["themes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t["name"].as_str().map(intern))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// A `'static` copy of `text`, made once.
pub fn intern(text: &str) -> &'static str {
    static STRINGS: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Default::default);
    let mut strings = STRINGS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = strings.get(text) {
        return s;
    }
    let leaked: &'static str = Box::leak(text.to_string().into_boxed_str());
    strings.insert(leaked);
    leaked
}

/// Key bindings of extension actions. A binding a built-in action already
/// uses is skipped (and logged), so extensions never take shortcuts away.
pub fn install_keybindings(cx: &mut App) {
    let taken: HashSet<String> = AppState::global(cx)
        .keymap
        .iter()
        .map(|b| ferro_keymap::normalize_keystrokes(&b.keystrokes))
        .collect();
    let mut bindings = Vec::new();
    for (ext, action) in manager().actions() {
        let Some(keys) = &action.keys else { continue };
        if taken.contains(&ferro_keymap::normalize_keystrokes(keys)) {
            tracing::info!(
                "extension {}: {keys} is taken; {} has no key binding",
                ext.id(),
                action.id
            );
            continue;
        }
        let run = RunExtensionAction {
            extension: ext.id().to_string(),
            action: action.id.clone(),
        };
        let predicate = KeyBindingContextPredicate::parse("Workspace")
            .ok()
            .map(std::rc::Rc::new);
        match KeyBinding::load(keys, Box::new(run), predicate, false, None, cx) {
            Ok(binding) => bindings.push(binding),
            Err(err) => tracing::warn!("extension {}: bad key binding {keys}: {err}", ext.id()),
        }
    }
    cx.bind_keys(bindings);
}

/// An action's title in the UI language.
pub fn action_title(ext: &ferro_extensions::Extension, action: &ActionEntry) -> String {
    ext.manifest
        .action_title(action, ferro_i18n::locale().code())
        .to_string()
}

/// After installing, removing, enabling or approving: reload the
/// extensions and everything they contribute.
pub fn apply_changes(cx: &mut App) {
    let manager = manager();
    manager.reload();
    register_themes(cx);
    crate::languages::rebuild(cx);
    // A theme of a disabled extension stays registered until restart, but
    // the current one falls back to Ferro Dark if it is gone.
    let theme = AppState::settings(cx).appearance.theme.clone();
    let known = ferro_settings::themes::ALL.contains(&theme.as_str())
        || cx.global::<ExtensionsUi>().themes.contains(&theme);
    if !known {
        crate::app_state::set_theme(ferro_settings::themes::FERRO_DARK, cx);
    }
    crate::app_state::reinstall_keymap(cx);
    cx.global_mut::<ExtensionsUi>().generation += 1;
    cx.refresh_windows();
}

/// Settings changed: new limits and extension settings.
pub fn sync_settings(cx: &mut App) {
    let config = host_config(&AppState::settings(cx).extensions);
    manager().set_config(config);
}

/// Snippets for a language, as completion items' parts:
/// (prefix, text, description).
pub fn snippets(language: &str) -> Vec<Snippet> {
    manager().snippets(language)
}

/// Run templates of extensions for a project root, as configurations.
pub fn run_templates(root: &Path) -> Vec<ferro_services::RunConfiguration> {
    manager()
        .run_templates(root)
        .into_iter()
        .map(|(ext, t)| ferro_services::RunConfiguration {
            id: format!("template:{ext}:{}", t.name),
            name: t.name.clone(),
            kind: t.kind.clone().unwrap_or_else(|| "shell".into()),
            command: t.command.clone(),
            ..Default::default()
        })
        .collect()
}

/// Commands of language servers extensions compute.
pub fn lsp_command_provider() -> ferro_lsp::CommandProvider {
    static PROVIDER: LazyLock<ferro_lsp::CommandProvider> = LazyLock::new(|| {
        ferro_lsp::CommandProvider(Arc::new(|server, root| {
            manager().server_command(server, root).map(|r| {
                r.map(|c| ferro_lsp::ProvidedCommand {
                    program: c.program,
                    args: c.args,
                    env: c.env,
                })
            })
        }))
    });
    PROVIDER.clone()
}

/// Debug adapters extensions contribute.
pub fn dap_adapter_provider() -> ferro_dap::AdapterProvider {
    static PROVIDER: LazyLock<ferro_dap::AdapterProvider> = LazyLock::new(|| {
        ferro_dap::AdapterProvider(Arc::new(|adapter, root| {
            manager().adapter_command(adapter, root).map(|r| {
                r.map(|c| ferro_dap::adapters::AdapterOverride {
                    command: c.program,
                    args: c.args,
                })
            })
        }))
    });
    PROVIDER.clone()
}

/// What an extension learns about the window: the project and the active
/// editor.
pub fn context_of(ws: &Workspace, cx: &App) -> ExtContext {
    let root = ws.services.project.roots().first().cloned();
    let editor = ws.active_editor_entity();
    let (file, language, selection, line) = match &editor {
        Some(editor) => {
            let e = editor.read(cx);
            (
                Some(e.path().to_string_lossy().into_owned()),
                Some(e.language().to_string()),
                e.selected_text(cx),
                e.caret(cx).map(|p| p.line),
            )
        }
        None => (None, None, None, None),
    };
    ExtContext {
        project_root: root.map(|r| r.to_string_lossy().into_owned()),
        file,
        language,
        selection,
        line,
    }
}

impl Workspace {
    /// Run an extension's action on the background executor and apply its
    /// outcome.
    pub fn run_extension_action(
        &mut self,
        run: &RunExtensionAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = context_of(self, cx);
        let editor = self.active_editor_entity().map(|e| e.downgrade());
        let (extension, action) = (run.extension.clone(), run.action.clone());
        let task = cx.background_spawn({
            let extension = extension.clone();
            async move { manager().run_action(&extension, &action, context) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(outcome) => {
                    this.apply_extension_outcome(&extension, outcome, editor, window, cx)
                }
                Err(err) => {
                    let message = tr_args(
                        "extension-call-failed",
                        &[
                            ("extension", extension.clone().into()),
                            ("error", err.to_string().into()),
                        ],
                    );
                    window.push_notification(Notification::error(message.to_string()), cx);
                }
            });
        })
        .detach();
    }

    /// Do what an extension asked for: a notification, replacing the
    /// selection of the editor that was active when it ran, opening a
    /// location (relative to the project root), refreshing its panels.
    pub fn apply_extension_outcome(
        &mut self,
        extension: &str,
        outcome: Outcome,
        editor: Option<gpui_kit::WeakEntity<crate::editor::EditorPanel>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = outcome.replace_selection {
            let editor = editor
                .and_then(|e| e.upgrade())
                .or_else(|| self.active_editor_entity());
            match editor {
                Some(editor) => editor.update(cx, |e, cx| e.replace_selection(text, window, cx)),
                None => window.push_notification(
                    Notification::info(tr("extension-no-editor").to_string()),
                    cx,
                ),
            }
        }
        if let Some(location) = outcome.open {
            let path = PathBuf::from(&location.path);
            let path = if path.is_absolute() {
                path
            } else {
                match self.services.project.roots().first() {
                    Some(root) => root.join(path),
                    None => path,
                }
            };
            let mut open = OpenLocation::file(path);
            open.position = Some(TextPos::new(location.line, location.column));
            self.open_location(&open, window, cx);
        }
        if let Some((level, text)) = outcome.message {
            let text = format!("{extension}: {text}");
            let notification = match level {
                Level::Info => Notification::info(text),
                Level::Warning => Notification::warning(text),
                Level::Error => Notification::error(text),
            };
            window.push_notification(notification, cx);
        }
        if outcome.refresh_panels
            && let Some(view) = self
                .tool_window_body::<crate::panels::extensions::ExtensionPanelsView>(
                    ToolWindowKind::Extensions,
                    window,
                    cx,
                )
        {
            view.update(cx, |v, cx| v.refresh(cx));
        }
    }
}

// ----- installing and updating ----------------------------------------------

/// Which way to install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallSource {
    /// A `.ferroext` package.
    File,
    /// A folder, used in place (development).
    Folder,
}

/// Ask for a package or a folder and install it. Permissions are not
/// approved: the Extensions page asks for that.
pub fn prompt_install(source: InstallSource, window: &mut Window, cx: &mut Context<Workspace>) {
    let picked = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
        files: source == InstallSource::File,
        directories: source == InstallSource::Folder,
        multiple: false,
        prompt: Some(tr("extension-install-prompt")),
    });
    cx.spawn_in(window, async move |_, cx| {
        let Ok(Ok(Some(paths))) = picked.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        let task = cx.background_spawn(async move {
            let manager = manager();
            match source {
                InstallSource::File => std::fs::read(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|bytes| manager.install_package(&bytes, false)),
                InstallSource::Folder => manager.install_dev(&path, false),
            }
            .map(|ext| (ext.manifest.name.clone(), manager.needs_approval(&ext)))
        });
        let result = task.await;
        let _ = cx.update(|window, cx| {
            let notification = match result {
                Ok((name, needs_approval)) => {
                    apply_changes(cx);
                    let key = if needs_approval {
                        "extension-installed-needs-approval"
                    } else {
                        "extension-installed"
                    };
                    Notification::success(tr_args(key, &[("name", name.into())]).to_string())
                }
                Err(err) => Notification::error(
                    tr_args(
                        "extension-install-failed",
                        &[("error", format!("{err:#}").into())],
                    )
                    .to_string(),
                ),
            };
            window.push_notification(notification, cx);
        });
    })
    .detach();
}

/// The result of checking the registry.
#[derive(Debug, Clone, Default)]
pub struct UpdateReport {
    pub installed: Vec<String>,
    /// (id, why not installed).
    pub waiting: Vec<(String, String)>,
}

/// Sync the registry and install the updates that need no new approval
/// (blocking).
pub fn check_updates_blocking(
    settings: &ferro_settings::ExtensionsSettings,
    install: bool,
) -> anyhow::Result<UpdateReport> {
    if settings.registry.trim().is_empty() {
        anyhow::bail!("{}", tr("extension-no-registry"));
    }
    let manager = manager();
    let registry = manager.registry(settings.registry.trim())?;
    registry.sync()?;
    let index = registry.index()?;
    let keys = TrustedKeys(settings.trusted_keys.clone());
    if !install {
        let updates = manager.updates(&index);
        return Ok(UpdateReport {
            installed: Vec::new(),
            waiting: updates
                .into_iter()
                .map(|u| (u.id, u.entry.version))
                .collect(),
        });
    }
    let (done, skipped) = manager.apply_updates(&registry, &index, &keys, settings.allow_unsigned);
    Ok(UpdateReport {
        installed: done
            .into_iter()
            .map(|u| format!("{} {}", u.id, u.entry.version))
            .collect(),
        waiting: skipped
            .into_iter()
            .map(|(u, why)| (format!("{} {}", u.id, u.entry.version), why))
            .collect(),
    })
}

/// A one-line summary of a report.
pub fn describe(report: &anyhow::Result<UpdateReport>) -> String {
    match report {
        Ok(r) if r.installed.is_empty() && r.waiting.is_empty() => {
            tr("extension-up-to-date").to_string()
        }
        Ok(r) => tr_args(
            "extension-updates-done",
            &[
                ("installed", r.installed.join(", ").into()),
                (
                    "waiting",
                    r.waiting
                        .iter()
                        .map(|(id, why)| format!("{id} ({why})"))
                        .collect::<Vec<_>>()
                        .join(", ")
                        .into(),
                ),
            ],
        )
        .to_string(),
        Err(err) => tr_args(
            "extension-update-failed",
            &[("error", format!("{err:#}").into())],
        )
        .to_string(),
    }
}

/// Check now and report in `window`.
pub fn check_updates_now(window: &mut Window, cx: &mut Context<Workspace>) {
    let settings = AppState::settings(cx).extensions.clone();
    let task = cx.background_spawn(async move { check_updates_blocking(&settings, true) });
    cx.spawn_in(window, async move |_, cx| {
        let report = task.await;
        let _ = cx.update(|window, cx| {
            let text = describe(&report);
            if report.as_ref().is_ok_and(|r| !r.installed.is_empty()) {
                apply_changes(cx);
            }
            cx.global_mut::<ExtensionsUi>().update_status = Some(text.clone());
            let notification = if report.is_ok() {
                Notification::info(text)
            } else {
                Notification::warning(text)
            };
            window.push_notification(notification, cx);
        });
    })
    .detach();
}

/// Background updates: a first check a minute after start, then every
/// `update_interval_hours`, when a registry is set and `auto_update` is on.
pub fn start_background_updates(cx: &mut App) {
    if !AppState::global(cx).persist {
        return;
    }
    cx.spawn(async move |cx| {
        let mut delay = Duration::from_secs(60);
        loop {
            cx.background_executor().timer(delay).await;
            let settings = cx.update(|cx| AppState::settings(cx).extensions.clone());
            delay = Duration::from_secs(settings.update_interval_hours.max(1) * 3600);
            if !settings.auto_update || settings.registry.trim().is_empty() {
                continue;
            }
            let report = cx
                .background_spawn(async move { check_updates_blocking(&settings, true) })
                .await;
            let text = describe(&report);
            tracing::info!("extension updates: {text}");
            let changed = report.as_ref().is_ok_and(|r| !r.installed.is_empty());
            cx.update(|cx| {
                if changed {
                    apply_changes(cx);
                }
                cx.global_mut::<ExtensionsUi>().update_status = Some(text);
            });
        }
    })
    .detach();
}
