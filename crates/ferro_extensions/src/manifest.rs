//! `extension.toml`: what an extension contributes and which permissions it
//! needs.
//!
//! ```toml
//! id = "toolbox"                   # lower-case letters, digits and dashes
//! name = "Toolbox"
//! version = "0.1.0"                # semantic version
//! api = "0.1"                      # the WIT world it was built against
//! description = "Text tools and project statistics"
//! authors = ["Jane Doe"]
//! license = "MIT"
//! categories = ["tool"]            # language, theme, tool, snippets
//! wasm = "extension.wasm"          # the component, if the extension has code
//! languages = ["languages/jsonc"]  # folders with a language.toml
//! themes = ["themes/dusk.json"]    # GPUI Kit theme files
//!
//! [permissions]
//! filesystem = "read"              # none (default), read, write: the project's files
//! process = ["cargo"]              # programs it may run; "*" for any
//! network = ["api.github.com"]     # hosts it may download from; "*" for any
//!
//! [[snippets]]
//! language = "rust"
//! path = "snippets/rust.toml"
//!
//! [[run_templates]]
//! name = "Make: all"
//! command = "make all"
//! markers = ["Makefile"]
//!
//! [[actions]]
//! id = "sort-lines"
//! title = "Sort Lines"
//! titles = { pl = "Sortuj wiersze" }
//! keys = "ctrl-alt-o"
//!
//! [[panels]]
//! id = "stats"
//! title = "Project Statistics"
//! icon = "chart"
//!
//! [[language_servers]]
//! id = "taplo"
//! languages = ["toml"]
//! command = "taplo"
//! args = ["lsp", "stdio"]
//! # or: from_extension = true — the component's language-server-command
//!
//! [[debug_adapters]]
//! id = "my-dap"
//! languages = ["zig"]
//! from_extension = true
//! ```

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::permissions::Permissions;

/// The WIT world version this host implements.
pub const API_VERSION: &str = "0.1.0";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtensionManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    /// The API version (`major.minor`) the extension was built against.
    #[serde(default = "default_api")]
    pub api: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    /// The WebAssembly component, relative to the extension's folder.
    #[serde(default)]
    pub wasm: Option<String>,
    #[serde(default)]
    pub permissions: Permissions,

    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub themes: Vec<String>,
    #[serde(default)]
    pub snippets: Vec<SnippetsEntry>,
    #[serde(default)]
    pub run_templates: Vec<RunTemplateEntry>,
    #[serde(default)]
    pub actions: Vec<ActionEntry>,
    #[serde(default)]
    pub panels: Vec<PanelEntry>,
    #[serde(default)]
    pub language_servers: Vec<LanguageServerEntry>,
    #[serde(default)]
    pub debug_adapters: Vec<DebugAdapterEntry>,
}

fn default_api() -> String {
    "0.1".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnippetsEntry {
    /// The language id the snippets apply to; `*` for every language.
    pub language: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunTemplateEntry {
    pub name: String,
    /// A shell command line, as in a run configuration.
    pub command: String,
    /// Offered only when one of these files is in the project root (always
    /// when empty).
    #[serde(default)]
    pub markers: Vec<String>,
    /// The configuration's kind (`shell` by default).
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionEntry {
    /// Unique within the extension; the action's full id is
    /// `<extension id>.<id>`.
    pub id: String,
    pub title: String,
    /// Titles in other UI languages, by language code (`pl`).
    #[serde(default)]
    pub titles: BTreeMap<String, String>,
    /// A default key binding (`ctrl-alt-o`), installed unless it conflicts
    /// with a built-in binding.
    #[serde(default)]
    pub keys: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub titles: BTreeMap<String, String>,
    #[serde(default)]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageServerEntry {
    pub id: String,
    /// Language ids it serves.
    pub languages: Vec<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// Ask the component (`language-server-command`) for the command.
    #[serde(default)]
    pub from_extension: bool,
    /// As in a Language Pack: which requests the server answers.
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DebugAdapterEntry {
    pub id: String,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub from_extension: bool,
}

/// Why a manifest is not acceptable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("extension.toml: {0}")]
    Parse(String),
    #[error("extension id {0:?} must be lower-case letters, digits and dashes")]
    BadId(String),
    #[error("{id}: version {version:?} is not a semantic version")]
    BadVersion { id: String, version: String },
    #[error("{id}: built for API {api}, FerroIDE provides {API_VERSION}")]
    IncompatibleApi { id: String, api: String },
    #[error("{id}: {what} needs `wasm` (the extension's component)")]
    NeedsWasm { id: String, what: String },
    #[error("{id}: {what} {item:?} is declared twice")]
    Duplicate {
        id: String,
        what: &'static str,
        item: String,
    },
    #[error("{id}: path {path:?} must stay inside the extension")]
    BadPath { id: String, path: String },
    #[error("{id}: {what} {item:?} needs `command` or `from_extension = true`")]
    NoCommand {
        id: String,
        what: &'static str,
        item: String,
    },
}

impl ExtensionManifest {
    /// Parse and validate a manifest.
    pub fn parse(source: &str) -> Result<Self, ManifestError> {
        let manifest: Self =
            toml::from_str(source).map_err(|e| ManifestError::Parse(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        let id = &self.id;
        if !valid_id(id) {
            return Err(ManifestError::BadId(id.clone()));
        }
        if semver::Version::parse(&self.version).is_err() {
            return Err(ManifestError::BadVersion {
                id: id.clone(),
                version: self.version.clone(),
            });
        }
        if !api_compatible(&self.api) {
            return Err(ManifestError::IncompatibleApi {
                id: id.clone(),
                api: self.api.clone(),
            });
        }
        let needs_wasm = |what: String| ManifestError::NeedsWasm {
            id: id.clone(),
            what,
        };
        if self.wasm.is_none() {
            if let Some(a) = self.actions.first() {
                return Err(needs_wasm(format!("action {:?}", a.id)));
            }
            if let Some(p) = self.panels.first() {
                return Err(needs_wasm(format!("panel {:?}", p.id)));
            }
            if let Some(s) = self.language_servers.iter().find(|s| s.from_extension) {
                return Err(needs_wasm(format!("language server {:?}", s.id)));
            }
            if let Some(d) = self.debug_adapters.iter().find(|d| d.from_extension) {
                return Err(needs_wasm(format!("debug adapter {:?}", d.id)));
            }
        }
        for s in &self.language_servers {
            if s.command.is_none() && !s.from_extension {
                return Err(ManifestError::NoCommand {
                    id: id.clone(),
                    what: "language server",
                    item: s.id.clone(),
                });
            }
        }
        for d in &self.debug_adapters {
            if d.command.is_none() && !d.from_extension {
                return Err(ManifestError::NoCommand {
                    id: id.clone(),
                    what: "debug adapter",
                    item: d.id.clone(),
                });
            }
        }
        duplicates(id, "action", self.actions.iter().map(|a| &a.id))?;
        duplicates(id, "panel", self.panels.iter().map(|p| &p.id))?;
        duplicates(
            id,
            "language server",
            self.language_servers.iter().map(|s| &s.id),
        )?;
        duplicates(
            id,
            "debug adapter",
            self.debug_adapters.iter().map(|d| &d.id),
        )?;
        let paths = self
            .wasm
            .iter()
            .chain(&self.languages)
            .chain(&self.themes)
            .chain(self.snippets.iter().map(|s| &s.path));
        for path in paths {
            if !relative_inside(path) {
                return Err(ManifestError::BadPath {
                    id: id.clone(),
                    path: path.clone(),
                });
            }
        }
        Ok(())
    }

    pub fn semver(&self) -> semver::Version {
        semver::Version::parse(&self.version).unwrap_or(semver::Version::new(0, 0, 0))
    }

    /// The action's title in `language` (`en`, `pl`).
    pub fn action_title<'a>(&self, action: &'a ActionEntry, language: &str) -> &'a str {
        action.titles.get(language).unwrap_or(&action.title)
    }

    /// Whether the extension has code.
    pub fn has_code(&self) -> bool {
        self.wasm.is_some()
    }
}

impl PanelEntry {
    pub fn title_in(&self, language: &str) -> &str {
        self.titles.get(language).unwrap_or(&self.title)
    }
}

/// Lower-case ASCII letters, digits and single dashes, starting with a
/// letter.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && !id.ends_with('-')
        && !id.contains("--")
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Whether an extension built against `api` runs on this host: the same
/// major version, and for 0.x the same minor version.
pub fn api_compatible(api: &str) -> bool {
    let parse = |v: &str| -> Option<(u64, u64)> {
        let mut parts = v.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        Some((major, minor))
    };
    match (parse(api), parse(API_VERSION)) {
        (Some((0, a)), Some((0, b))) => a == b,
        (Some((a, x)), Some((b, y))) => a == b && x <= y,
        _ => false,
    }
}

fn duplicates<'a>(
    id: &str,
    what: &'static str,
    items: impl Iterator<Item = &'a String>,
) -> Result<(), ManifestError> {
    let mut seen = std::collections::HashSet::new();
    for item in items {
        if !seen.insert(item) {
            return Err(ManifestError::Duplicate {
                id: id.to_string(),
                what,
                item: item.clone(),
            });
        }
    }
    Ok(())
}

/// A relative path without `..`, a root or a drive.
pub fn relative_inside(path: &str) -> bool {
    let p = std::path::Path::new(path);
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && p.components().all(|c| {
            matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}

/// One snippet of a snippets file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snippet {
    /// What the user types.
    pub prefix: String,
    /// The text, in the LSP snippet format (`${1:name}`, `$0`).
    pub body: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// A snippets file: `[[snippet]]` tables.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnippetFile {
    #[serde(default)]
    pub snippet: Vec<Snippet>,
}

impl SnippetFile {
    pub fn parse(source: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(source)
    }
}
