//! User settings and where FerroIDE keeps its files (ADR-003).
//!
//! - Global settings: `<config>/FerroIDE/settings.toml`, described by a JSON
//!   Schema written next to it (`settings.schema.json`, generated from these
//!   types) so TOML editors with schema support suggest keys and values.
//! - Project settings: `<project>/.ferroide/settings.toml`, which may
//!   override the `[editor]` section (a cloned repository must not change
//!   the user's keymap or theme).
//! - Keymap overrides: `<config>/FerroIDE/keymap.toml`.
//! - Workspace state: `<data>/FerroIDE/state.db` (the `ferro_db` crate). The
//!   Stage 1–3 layout files in `<data>/FerroIDE/layouts/` are imported once.
//!
//! Settings files carry a `version`; [`migrate`] upgrades older files before
//! they are read. Every read tolerates a missing or broken file by falling
//! back to defaults: a corrupt settings file must never stop the IDE from
//! starting.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use ferro_i18n::Locale;
use ferro_keymap::{KeymapPreset, UserKeymap};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const APP_DIR: &str = "FerroIDE";

/// The settings file format written by this build. See [`migrate`].
///
/// 1: Stage 1 (`keymap = "intellij"`, no `version` key).
/// 2: Stage 2 — `[keymap]` table with `base` and `vim_mode`.
pub const SETTINGS_VERSION: u32 = 2;

/// The project settings directory, relative to a project root.
pub const PROJECT_DIR: &str = ".ferroide";

/// The schema file written next to `settings.toml`.
pub const SCHEMA_FILE: &str = "settings.schema.json";

/// Default UI font size in pixels; the UI zoom scales it.
pub const DEFAULT_UI_FONT_SIZE: f32 = 14.0;
pub const DEFAULT_EDITOR_FONT_SIZE: f32 = 13.0;
pub const MIN_UI_FONT_SIZE: f32 = 10.0;
pub const MAX_UI_FONT_SIZE: f32 = 24.0;

/// Built-in theme names, as registered with the theme registry.
pub mod themes {
    pub const FERRO_DARK: &str = "Ferro Dark";
    pub const FERRO_LIGHT: &str = "Ferro Light";
    pub const HIGH_CONTRAST: &str = "Ferro High Contrast";
    pub const ALL: [&str; 3] = [FERRO_DARK, FERRO_LIGHT, HIGH_CONTRAST];
}

/// Global user settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Settings {
    /// The file format version; FerroIDE upgrades older files on load.
    pub version: u32,
    pub appearance: Appearance,
    pub keymap: KeymapSettings,
    pub locale: Locale,
    pub editor: EditorSettings,
    pub lsp: LspSettings,
    pub search: SearchSettings,
    pub terminal: TerminalSettings,
    pub debugger: DebuggerSettings,
    pub extensions: ExtensionsSettings,
    pub database: DatabaseSettings,
    pub http_client: HttpClientSettings,
    pub docker: DockerSettings,
    pub markdown: MarkdownSettings,
    pub ai: AiSettings,
}

/// `[database]`: Database Tools (Stage 12).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DatabaseSettings {
    /// Rows a result shows before the table asks the server for more.
    pub page_size: usize,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self { page_size: 500 }
    }
}

/// `[http_client]`: the HTTP Client for `.http` / `.rest` files (Stage 12).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct HttpClientSettings {
    /// Seconds a request may take (a request's `# @timeout` overrides it).
    pub timeout_secs: u64,
    /// Follow redirects (a request's `# @no-redirect` turns it off).
    pub follow_redirects: bool,
    /// Requests kept in the history of each project.
    pub history_limit: usize,
}

impl Default for HttpClientSettings {
    fn default() -> Self {
        Self {
            timeout_secs: 60,
            follow_redirects: true,
            history_limit: 50,
        }
    }
}

/// `[docker]`: Docker in the Services tool window (Stage 12).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DockerSettings {
    /// The daemon: `unix:///var/run/docker.sock`,
    /// `npipe:////./pipe/docker_engine`, `tcp://host:2375`. Empty uses
    /// `DOCKER_HOST` or the local daemon.
    pub host: String,
}

/// `[markdown]`: the Markdown preview (Stage 12).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct MarkdownSettings {
    /// Open the preview beside a Markdown file when it opens.
    pub open_preview: bool,
    /// Milliseconds typing must pause before the preview follows.
    pub update_delay_ms: u64,
}

impl Default for MarkdownSettings {
    fn default() -> Self {
        Self {
            open_preview: false,
            update_delay_ms: 150,
        }
    }
}

/// The AI provider (`[ai] provider`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    /// The Claude API (Messages API).
    #[default]
    Anthropic,
    /// Any server speaking OpenAI's Chat Completions protocol: OpenAI,
    /// LM Studio, vLLM, llama.cpp's server, OpenRouter, gateways.
    Openai,
    /// A local Ollama server.
    Ollama,
}

impl AiProvider {
    pub const ALL: [AiProvider; 3] = [
        AiProvider::Anthropic,
        AiProvider::Openai,
        AiProvider::Ollama,
    ];

    pub fn id(self) -> &'static str {
        match self {
            AiProvider::Anthropic => "anthropic",
            AiProvider::Openai => "openai",
            AiProvider::Ollama => "ollama",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }
}

/// `[ai]`: the AI Assistant (Stage 13). Off unless `enabled` is set; while
/// off it costs nothing. API keys are never kept here: they come from an
/// environment variable or the data folder's `ai/credentials.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct AiSettings {
    /// Turn the AI Assistant on.
    pub enabled: bool,
    pub provider: AiProvider,
    /// The model. Empty uses the provider's default (Anthropic:
    /// `claude-opus-5-5`); OpenAI-compatible servers and Ollama need one.
    pub model: String,
    /// A model for inline completions; empty uses `model`.
    pub inline_model: String,
    /// The server. Empty uses the provider's: `https://api.anthropic.com`,
    /// `https://api.openai.com/v1`, `http://localhost:11434`.
    pub base_url: String,
    /// The environment variable holding the API key. Empty uses
    /// `ANTHROPIC_API_KEY` or `OPENAI_API_KEY`.
    pub api_key_env: String,
    /// Suggest code as ghost text while typing (Tab accepts).
    pub inline_completion: bool,
    /// Milliseconds typing must pause before a suggestion is asked for.
    pub inline_delay_ms: u64,
    /// Show what will be sent, and ask, before each chat, explain,
    /// transform or commit message request.
    pub confirm_before_sending: bool,
    /// Files never sent, as glob patterns matched against the path relative
    /// to the project (`**/` matches any folder) and the file name. The
    /// project's `.aiignore` (gitignore syntax) adds more.
    pub exclude: Vec<String>,
    /// Characters of a file the chat attaches at most.
    pub max_context_chars: usize,
    /// Seconds a request may take.
    pub timeout_secs: u64,
}

/// Secrets and keys that never leave the machine unless the user removes
/// them from `[ai] exclude`.
pub const DEFAULT_AI_EXCLUDE: [&str; 12] = [
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.keystore",
    "id_rsa*",
    "id_ed25519*",
    "**/.ssh/**",
    "**/secrets/**",
    "credentials*",
];

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: AiProvider::default(),
            model: String::new(),
            inline_model: String::new(),
            base_url: String::new(),
            api_key_env: String::new(),
            inline_completion: true,
            inline_delay_ms: 400,
            confirm_before_sending: true,
            exclude: DEFAULT_AI_EXCLUDE.iter().map(|s| s.to_string()).collect(),
            max_context_chars: 24_000,
            timeout_secs: 120,
        }
    }
}

/// `[extensions]`: the extension host and registry (Stage 11).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ExtensionsSettings {
    /// The extension registry: a Git repository (URL or folder) with an
    /// `index.toml`. Empty: no registry.
    pub registry: String,
    /// Publishers' Ed25519 public keys (base64) by key id. Packages from
    /// the registry install only when signed with one of these.
    pub trusted_keys: std::collections::BTreeMap<String, String>,
    /// Install packages without a signature (the SHA-256 is still checked).
    pub allow_unsigned: bool,
    /// Check the registry in the background and install updates that ask
    /// for no new permissions.
    pub auto_update: bool,
    /// Hours between background checks.
    pub update_interval_hours: u64,
    /// The most memory one extension may use, in MiB.
    pub memory_limit_mb: u64,
    /// How long one call into an extension may run, in milliseconds.
    pub call_time_limit_ms: u64,
    /// `[extensions.settings.<id>]`: values an extension reads with its
    /// `setting` host function.
    pub settings:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, serde_json::Value>>,
}

impl Default for ExtensionsSettings {
    fn default() -> Self {
        Self {
            registry: String::new(),
            trusted_keys: Default::default(),
            allow_unsigned: false,
            auto_update: true,
            update_interval_hours: 24,
            memory_limit_mb: 64,
            call_time_limit_ms: 5000,
            settings: Default::default(),
        }
    }
}

/// `[debugger]`: debugging (Stage 10).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DebuggerSettings {
    /// Show variable values at the end of lines while paused.
    pub inline_values: bool,
    /// Evaluate the expression under the mouse while paused.
    pub hover_values: bool,
    /// Debug adapters by id (`debugpy`, `codelldb`, `lldb-dap`, `gdb`,
    /// `js-debug`, `delve`, `netcoredbg`, or a new id of your own): the
    /// command to start instead of the one FerroIDE finds. An argument
    /// `{port}` makes FerroIDE connect to that local port.
    pub adapters: std::collections::BTreeMap<String, DebugAdapterSettings>,
}

impl Default for DebuggerSettings {
    fn default() -> Self {
        Self {
            inline_values: true,
            hover_values: true,
            adapters: Default::default(),
        }
    }
}

/// `[debugger.adapters.<id>]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct DebugAdapterSettings {
    pub command: String,
    pub args: Vec<String>,
}

/// `[terminal]`: the Terminal tool window (Stage 8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TerminalSettings {
    /// The default shell: an id (`pwsh`, `powershell`, `cmd`, `bash`,
    /// `zsh`, `fish`, `sh`, `wsl`) or a program path. Empty is the
    /// system's default (`$SHELL`, or PowerShell on Windows).
    pub shell: String,
    /// Lines kept in each session's scrollback.
    pub scrollback: usize,
    /// Mark command boundaries and exit codes (OSC 133) by loading a small
    /// script into the shell, on top of the user's own configuration.
    pub shell_integration: bool,
    /// Extra environment variables for terminal sessions.
    pub env: std::collections::BTreeMap<String, String>,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            shell: String::new(),
            scrollback: 10_000,
            shell_integration: true,
            env: Default::default(),
        }
    }
}

/// `[search]`: Find in Files and the project index (Stage 7).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SearchSettings {
    /// The trigram index speeds up Find in Files in very large
    /// repositories at the cost of disk space: `auto` turns it on above
    /// 2 GB of files.
    pub trigram_index: TrigramIndex,
    /// Named scopes for Find in Files: a name and a file mask, e.g.
    /// `tests = "tests/**, *_test.go"`.
    pub scopes: std::collections::BTreeMap<String, String>,
}

/// `[search] trigram_index`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrigramIndex {
    #[default]
    Auto,
    On,
    Off,
}

/// `[lsp]`: language servers (Stage 6).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct LspSettings {
    /// Language servers running at once; the least recently used one stops
    /// when another starts.
    pub max_servers: usize,
    /// A server unused for this many minutes stops (it restarts on demand).
    pub idle_minutes: u64,
    /// Power save mode: no inlay hints, semantic highlighting or code lens.
    pub power_save: bool,
    /// Per-server overrides by server id (`rust-analyzer`, `gopls`, …).
    pub servers: std::collections::BTreeMap<String, LspServerSettings>,
}

impl Default for LspSettings {
    fn default() -> Self {
        Self {
            max_servers: 6,
            idle_minutes: 30,
            power_save: false,
            servers: Default::default(),
        }
    }
}

/// `[lsp.servers.<id>]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct LspServerSettings {
    /// `false` never starts the server.
    pub enabled: Option<bool>,
    /// The executable, instead of the Language Pack's.
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    /// Answers to the server's `workspace/configuration` requests, e.g.
    /// `[lsp.servers.rust-analyzer.settings.rust-analyzer.check]`.
    pub settings: Option<serde_json::Value>,
    /// The `initializationOptions` sent at startup.
    pub initialization_options: Option<serde_json::Value>,
}

/// `[keymap]` in `settings.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct KeymapSettings {
    /// The scheme; the user's `keymap.toml` overrides apply on top.
    pub base: KeymapPreset,
    /// Modal editing on top of any scheme. Stored now; the modal layer
    /// itself arrives with the editor core (Stage 3).
    pub vim_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Appearance {
    pub theme: String,
    pub ui_font_size: f32,
    /// Compact mode: smaller toolbar, menu behind a hamburger button.
    pub compact: bool,
    /// Animations can be disabled for slow machines (power-save mode).
    pub animations: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct EditorSettings {
    pub font_size: f32,
    /// Open editor tabs above this limit close the oldest unpinned one.
    pub tab_limit: usize,
    /// Spaces per indentation level.
    pub tab_size: usize,
    pub soft_wrap: bool,
    pub line_numbers: bool,
    /// Type and parameter hints shown inline.
    pub inlay_hints: bool,
    /// The enclosing scopes stay at the top while scrolling.
    pub sticky_lines: bool,
    pub breadcrumbs: bool,
    /// Change markers in the gutter (added/modified/deleted lines).
    pub vcs_markers: bool,
    /// A single click opens a preview tab, replaced by the next one.
    pub preview_tabs: bool,
    /// When modified files are saved without an explicit Save.
    pub autosave: Autosave,
    /// Draw spaces and tabs as dots and arrows.
    pub show_whitespace: bool,
}

/// When the editor saves modified files by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Autosave {
    /// Only Save / Save All write files.
    Off,
    /// When the editor or the window loses focus, and when a tab closes
    /// (as IntelliJ IDEA does).
    #[default]
    OnFocusChange,
    /// Also one second after typing stops.
    AfterDelay,
}

impl Autosave {
    pub const ALL: [Autosave; 3] = [Autosave::Off, Autosave::OnFocusChange, Autosave::AfterDelay];

    /// Stable id, as written in `settings.toml`.
    pub fn id(self) -> &'static str {
        match self {
            Autosave::Off => "off",
            Autosave::OnFocusChange => "on_focus_change",
            Autosave::AfterDelay => "after_delay",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            appearance: Appearance::default(),
            keymap: KeymapSettings::default(),
            locale: Locale::from_env(),
            editor: EditorSettings::default(),
            lsp: LspSettings::default(),
            search: SearchSettings::default(),
            terminal: TerminalSettings::default(),
            debugger: DebuggerSettings::default(),
            extensions: ExtensionsSettings::default(),
            database: DatabaseSettings::default(),
            http_client: HttpClientSettings::default(),
            docker: DockerSettings::default(),
            markdown: MarkdownSettings::default(),
            ai: AiSettings::default(),
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: themes::FERRO_DARK.to_string(),
            ui_font_size: DEFAULT_UI_FONT_SIZE,
            compact: false,
            animations: true,
        }
    }
}

impl Default for EditorSettings {
    fn default() -> Self {
        Self {
            font_size: DEFAULT_EDITOR_FONT_SIZE,
            tab_limit: 10,
            tab_size: 4,
            soft_wrap: false,
            line_numbers: true,
            inlay_hints: true,
            sticky_lines: true,
            breadcrumbs: true,
            vcs_markers: true,
            preview_tabs: true,
            autosave: Autosave::default(),
            show_whitespace: false,
        }
    }
}

impl Settings {
    /// Clamp values a hand-edited file may have pushed out of range.
    pub fn sanitized(mut self) -> Self {
        self.appearance.ui_font_size = self
            .appearance
            .ui_font_size
            .clamp(MIN_UI_FONT_SIZE, MAX_UI_FONT_SIZE);
        self.editor.font_size = self.editor.font_size.clamp(6.0, 72.0);
        self.editor.tab_limit = self.editor.tab_limit.clamp(1, 100);
        self.editor.tab_size = self.editor.tab_size.clamp(1, 16);
        self.lsp.max_servers = self.lsp.max_servers.clamp(1, 64);
        // A theme of an extension is known only once extensions load; an
        // unknown name falls back to Ferro Dark when applied.
        if self.appearance.theme.trim().is_empty() {
            self.appearance.theme = themes::FERRO_DARK.to_string();
        }
        self.extensions.memory_limit_mb = self.extensions.memory_limit_mb.clamp(8, 4096);
        self.extensions.call_time_limit_ms = self.extensions.call_time_limit_ms.clamp(100, 600_000);
        self.extensions.update_interval_hours = self.extensions.update_interval_hours.max(1);
        self.database.page_size = self.database.page_size.clamp(10, 100_000);
        self.http_client.timeout_secs = self.http_client.timeout_secs.clamp(1, 3600);
        self.http_client.history_limit = self.http_client.history_limit.clamp(0, 1000);
        self.markdown.update_delay_ms = self.markdown.update_delay_ms.min(5000);
        self.ai.inline_delay_ms = self.ai.inline_delay_ms.clamp(50, 5000);
        self.ai.max_context_chars = self.ai.max_context_chars.clamp(1000, 1_000_000);
        self.ai.timeout_secs = self.ai.timeout_secs.clamp(5, 3600);
        self
    }

    pub fn from_toml(text: &str) -> Result<Self> {
        let mut table: toml::Table = toml::from_str(text)?;
        migrate(&mut table);
        Self::from_table(table)
    }

    fn from_table(table: toml::Table) -> Result<Self> {
        let mut settings = Settings::deserialize(toml::Value::Table(table))?;
        settings.version = SETTINGS_VERSION;
        Ok(settings.sanitized())
    }

    /// The TOML written to `settings.toml`, with a Taplo `#:schema`
    /// directive pointing at the generated schema.
    pub fn to_toml(&self) -> Result<String> {
        let mut settings = self.clone();
        settings.version = SETTINGS_VERSION;
        Ok(format!(
            "#:schema ./{SCHEMA_FILE}\n{}",
            toml::to_string_pretty(&settings)?
        ))
    }

    /// These settings with a project's `.ferroide/settings.toml` applied.
    /// Only `[editor]` can be overridden; other sections are returned in the
    /// list and ignored.
    pub fn with_project_overrides(&self, project_toml: &str) -> Result<(Self, Vec<String>)> {
        let overrides: toml::Table = toml::from_str(project_toml)?;
        let mut base = toml::Table::try_from(self)?;
        let mut ignored = Vec::new();
        for (key, value) in overrides {
            match (key.as_str(), value) {
                ("editor", toml::Value::Table(editor)) => {
                    if let Some(toml::Value::Table(target)) = base.get_mut("editor") {
                        merge(target, editor);
                    }
                }
                ("version", _) => {}
                _ => ignored.push(key),
            }
        }
        Ok((Self::from_table(base)?, ignored))
    }
}

/// The JSON Schema of `settings.toml`, generated from [`Settings`].
pub fn settings_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(Settings)).unwrap_or_default()
}

/// Deep-merge `overlay` into `base`: tables merge, other values replace.
pub fn merge(base: &mut toml::Table, overlay: toml::Table) {
    for (key, value) in overlay {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(target)), toml::Value::Table(value)) => merge(target, value),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Upgrade a settings file, in place, to [`SETTINGS_VERSION`]. Returns the
/// versions it passed through. A file without `version` is version 1; a file
/// from a newer FerroIDE is left alone (unknown keys are ignored on load).
pub fn migrate(table: &mut toml::Table) -> Vec<u32> {
    let mut version = table
        .get("version")
        .and_then(toml::Value::as_integer)
        .map_or(1, |v| v.clamp(0, u32::MAX as i64) as u32);
    let mut applied = Vec::new();
    while version < SETTINGS_VERSION {
        // Stage 1 → 2: `keymap = "<preset>"` becomes `[keymap] base = "<preset>"`.
        if version == 1
            && let Some(toml::Value::String(preset)) = table.get("keymap").cloned()
        {
            let mut keymap = toml::Table::new();
            keymap.insert("base".into(), toml::Value::String(preset));
            table.insert("keymap".into(), toml::Value::Table(keymap));
        }
        version += 1;
        applied.push(version);
    }
    if !applied.is_empty() {
        table.insert("version".into(), toml::Value::Integer(version as i64));
    }
    applied
}

/// Where settings and state are stored. Tests point it at a temp directory.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    /// The platform's standard directories, or `./.ferroide` when the
    /// platform has none (e.g. a minimal container).
    pub fn standard() -> Self {
        let fallback = PathBuf::from(".ferroide");
        Self {
            config_dir: dirs::config_dir()
                .map(|d| d.join(APP_DIR))
                .unwrap_or_else(|| fallback.join("config")),
            data_dir: dirs::data_local_dir()
                .map(|d| d.join(APP_DIR))
                .unwrap_or_else(|| fallback.join("data")),
        }
    }

    pub fn under(root: &Path) -> Self {
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.toml")
    }

    pub fn schema_file(&self) -> PathBuf {
        self.config_dir.join(SCHEMA_FILE)
    }

    /// The workspace state database (`ferro_db`).
    pub fn state_db_file(&self) -> PathBuf {
        self.data_dir.join("state.db")
    }

    /// `<root>/.ferroide/settings.toml`.
    pub fn project_settings_file(root: &Path) -> PathBuf {
        root.join(PROJECT_DIR).join("settings.toml")
    }

    /// `settings` with the project's overrides applied; a missing file
    /// gives `settings` unchanged, a broken one is logged and ignored.
    pub fn with_project_settings(settings: &Settings, root: &Path) -> Settings {
        let path = Self::project_settings_file(root);
        let Ok(text) = fs::read_to_string(&path) else {
            return settings.clone();
        };
        match settings.with_project_overrides(&text) {
            Ok((merged, ignored)) => {
                if !ignored.is_empty() {
                    tracing::warn!(
                        "{}: only [editor] can be set per project; ignoring {}",
                        path.display(),
                        ignored.join(", ")
                    );
                }
                merged
            }
            Err(err) => {
                tracing::warn!(
                    "ignoring invalid project settings {}: {err:#}",
                    path.display()
                );
                settings.clone()
            }
        }
    }

    pub fn keymap_file(&self) -> PathBuf {
        self.config_dir.join("keymap.toml")
    }

    /// Load the user's keymap overrides; missing or broken gives none.
    pub fn load_user_keymap(&self) -> UserKeymap {
        let path = self.keymap_file();
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|err| {
                tracing::warn!("ignoring invalid keymap file {}: {err:#}", path.display());
                UserKeymap::default()
            }),
            Err(_) => UserKeymap::default(),
        }
    }

    pub fn save_user_keymap(&self, keymap: &UserKeymap) -> Result<()> {
        let header = "# FerroIDE keymap overrides, applied on top of the scheme chosen in\n\
                      # settings.toml ([keymap] base). An entry replaces the scheme's\n\
                      # bindings of its action; empty `keys` unbinds the action.\n\n";
        let body = toml::to_string_pretty(keymap)?;
        write_atomic(&self.keymap_file(), format!("{header}{body}").as_bytes())
    }

    pub fn layout_file(&self, key: &str) -> PathBuf {
        self.data_dir
            .join("layouts")
            .join(format!("{}.json", sanitize_key(key)))
    }

    /// Load settings; a missing file gives defaults, a broken one is logged
    /// and gives defaults too.
    pub fn load_settings(&self) -> Settings {
        let path = self.settings_file();
        match fs::read_to_string(&path) {
            Ok(text) => Settings::from_toml(&text).unwrap_or_else(|err| {
                tracing::warn!("ignoring invalid settings file {}: {err:#}", path.display());
                Settings::default()
            }),
            Err(_) => Settings::default(),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        self.write_schema()?;
        write_atomic(&self.settings_file(), settings.to_toml()?.as_bytes())
    }

    /// Write `settings.schema.json` when it is missing or out of date.
    pub fn write_schema(&self) -> Result<()> {
        let schema = serde_json::to_string_pretty(&settings_schema())?;
        if fs::read_to_string(self.schema_file()).ok().as_deref() != Some(schema.as_str()) {
            write_atomic(&self.schema_file(), schema.as_bytes())?;
        }
        Ok(())
    }

    /// Load a window layout saved by Stages 1–3 as raw JSON. From Stage 4
    /// layouts live in the state database; old files are read once to
    /// import them.
    pub fn load_layout(&self, key: &str) -> Option<serde_json::Value> {
        let text = fs::read_to_string(self.layout_file(key)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save_layout(&self, key: &str, layout: &serde_json::Value) -> Result<()> {
        write_atomic(
            &self.layout_file(key),
            serde_json::to_string_pretty(layout)?.as_bytes(),
        )
    }

    pub fn delete_layout(&self, key: &str) {
        let _ = fs::remove_file(self.layout_file(key));
    }
}

/// Make a project path or name usable as a file name.
fn sanitize_key(key: &str) -> String {
    let cleaned: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut cleaned = cleaned.trim_matches('_').to_string();
    if cleaned.is_empty() {
        cleaned = "default".into();
    }
    // A long path would exceed file-name limits; keep the tail plus a hash.
    if cleaned.len() > 80 {
        let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        cleaned = format!("{}-{hash:016x}", &cleaned[cleaned.len() - 60..]);
    }
    cleaned
}

/// Write to a temporary file and rename it over the target, so a crash
/// mid-write never leaves a truncated file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("path has no parent")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder for one test, removed when the test ends.
    fn temp_root(name: &str) -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix(&format!("ferro-settings-{name}-"))
            .tempdir()
            .unwrap()
    }

    #[test]
    fn settings_round_trip_through_disk() {
        let root = temp_root("roundtrip");
        let paths = Paths::under(root.path());
        let mut settings = Settings::default();
        settings.appearance.theme = themes::FERRO_LIGHT.into();
        settings.locale = Locale::Pl;
        settings.keymap = KeymapSettings {
            base: KeymapPreset::Emacs,
            vim_mode: true,
        };
        settings.editor.soft_wrap = true;
        paths.save_settings(&settings).unwrap();
        assert_eq!(paths.load_settings(), settings);
        let text = fs::read_to_string(paths.settings_file()).unwrap();
        assert!(
            text.contains("[keymap]") && text.contains("base = \"emacs\""),
            "{text}"
        );
    }

    #[test]
    fn stage1_keymap_setting_is_migrated() {
        let settings = Settings::from_toml("keymap = \"intellij\"\nlocale = \"pl\"").unwrap();
        assert_eq!(settings.keymap.base, KeymapPreset::JetBrains);
        assert!(!settings.keymap.vim_mode);
        let settings = Settings::from_toml("").unwrap();
        assert_eq!(settings.keymap.base, KeymapPreset::VsCode);
    }

    #[test]
    fn user_keymap_round_trips_through_disk() {
        let root = temp_root("keymap");
        let paths = Paths::under(root.path());
        assert_eq!(paths.load_user_keymap(), UserKeymap::default());
        let mut keymap = UserKeymap::default();
        keymap.set("ferro::QuickOpen", &["ctrl-e".into()]);
        keymap.set("ferro::GoToLine", &[]);
        paths.save_user_keymap(&keymap).unwrap();
        assert_eq!(paths.load_user_keymap(), keymap);
        let text = fs::read_to_string(paths.keymap_file()).unwrap();
        assert!(text.contains("[[binding]]"), "{text}");
    }

    #[test]
    fn broken_or_partial_files_fall_back_to_defaults() {
        let root = temp_root("broken");
        let paths = Paths::under(root.path());
        fs::create_dir_all(&paths.config_dir).unwrap();
        fs::write(paths.settings_file(), "this is = = not toml").unwrap();
        assert_eq!(paths.load_settings().appearance, Appearance::default());

        let partial =
            Settings::from_toml("[appearance]\nui_font_size = 99\ntheme = \"Nope\"").unwrap();
        assert_eq!(partial.appearance.ui_font_size, MAX_UI_FONT_SIZE);
        // An unknown theme may come from an extension that is not loaded
        // yet: kept, and Ferro Dark is used when it cannot be applied.
        assert_eq!(partial.appearance.theme, "Nope");
        assert_eq!(partial.editor, EditorSettings::default());
        let empty = Settings::from_toml(
            "[appearance]
theme = \"\"",
        )
        .unwrap();
        assert_eq!(empty.appearance.theme, themes::FERRO_DARK);
    }

    #[test]
    fn old_files_are_migrated_and_new_ones_carry_a_version() {
        let mut table: toml::Table = toml::from_str("keymap = \"zed\"").unwrap();
        assert_eq!(migrate(&mut table), [2]);
        assert_eq!(table["keymap"]["base"].as_str(), Some("zed"));
        assert_eq!(table["version"].as_integer(), Some(2));
        assert!(migrate(&mut table).is_empty());

        let text = Settings::default().to_toml().unwrap();
        assert!(
            text.starts_with("#:schema ./settings.schema.json\n"),
            "{text}"
        );
        assert!(text.contains("version = 2"), "{text}");
        assert_eq!(Settings::from_toml(&text).unwrap(), Settings::default());
        // A file from a newer FerroIDE still loads.
        let newer =
            Settings::from_toml("version = 99\n[editor]\ntab_size = 2\nfuture = 1").unwrap();
        assert_eq!(newer.editor.tab_size, 2);
    }

    #[test]
    fn project_settings_override_only_the_editor() {
        let mut global = Settings::default();
        global.editor.tab_size = 4;
        global.editor.soft_wrap = true;
        let project = "[editor]\ntab_size = 2\n[appearance]\ntheme = \"Ferro Light\"\n";
        let (merged, ignored) = global.with_project_overrides(project).unwrap();
        assert_eq!(merged.editor.tab_size, 2);
        assert!(
            merged.editor.soft_wrap,
            "untouched keys keep the global value"
        );
        assert_eq!(merged.appearance, global.appearance);
        assert_eq!(ignored, ["appearance"]);

        let dir = temp_root("project");
        let root = dir.path().to_path_buf();
        assert_eq!(Paths::with_project_settings(&global, &root), global);
        let file = Paths::project_settings_file(&root);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "[editor]\nshow_whitespace = true\n").unwrap();
        assert!(
            Paths::with_project_settings(&global, &root)
                .editor
                .show_whitespace
        );
        fs::write(&file, "[editor\nbroken").unwrap();
        assert_eq!(Paths::with_project_settings(&global, &root), global);
    }

    #[test]
    fn the_schema_describes_the_settings_and_is_written_on_save() {
        let schema = settings_schema();
        let props = &schema["properties"];
        assert!(props["editor"].is_object(), "{schema:#}");
        let text = schema.to_string();
        for key in [
            "tab_size",
            "autosave",
            "on_focus_change",
            "vscode",
            "jet-brains",
            "pl",
        ] {
            assert!(text.contains(key), "{key} missing from the schema");
        }
        let root = temp_root("schema");
        let paths = Paths::under(root.path());
        paths.save_settings(&Settings::default()).unwrap();
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(paths.schema_file()).unwrap()).unwrap();
        assert_eq!(written, schema);
    }

    #[test]
    fn layout_keys_become_safe_file_names() {
        let root = temp_root("layout");
        let paths = Paths::under(root.path());
        let key = r"C:\Users\me\projects\demo-app";
        let value = serde_json::json!({"center": [1, 2, 3]});
        paths.save_layout(key, &value).unwrap();
        assert_eq!(paths.load_layout(key), Some(value));
        let file = paths.layout_file(key);
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(!name.contains(['\\', ':', '/']), "{name}");

        let long = "x/".repeat(200);
        assert!(paths.layout_file(&long).file_name().unwrap().len() < 100);
    }

    #[test]
    fn language_server_settings_read_from_toml() {
        let settings: Settings = toml::from_str(
            r#"
[lsp]
max_servers = 2
power_save = true

[lsp.servers.rust-analyzer]
command = "/opt/ra"
settings = { rust-analyzer = { check = { command = "clippy" } } }

[lsp.servers.ruff]
enabled = false
"#,
        )
        .unwrap();
        assert_eq!(settings.lsp.max_servers, 2);
        assert!(settings.lsp.power_save);
        assert_eq!(settings.lsp.idle_minutes, 30);
        let ra = &settings.lsp.servers["rust-analyzer"];
        assert_eq!(ra.command.as_deref(), Some("/opt/ra"));
        assert_eq!(
            ra.settings.as_ref().unwrap()["rust-analyzer"]["check"]["command"],
            "clippy"
        );
        assert_eq!(settings.lsp.servers["ruff"].enabled, Some(false));
        let written = toml::to_string(&settings).unwrap();
        let again: Settings = toml::from_str(&written).unwrap();
        assert_eq!(again.lsp, settings.lsp);
    }
}
