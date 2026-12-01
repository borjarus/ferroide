//! How the assistant is set up: the provider, the model, the server and
//! the API key.
//!
//! Keys are never kept in `settings.toml`. A key comes from an environment
//! variable (`[ai] api_key_env`, by default `ANTHROPIC_API_KEY` or
//! `OPENAI_API_KEY`) or from `<data>/ai/credentials.toml`, a file only the
//! user can read (on Unix), written from Settings › AI Assistant.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// The default Anthropic model.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-opus-5-5";
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
pub const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const OLLAMA_BASE_URL: &str = "http://localhost:11434";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Provider {
    #[default]
    Anthropic,
    /// OpenAI's Chat Completions protocol (OpenAI, LM Studio, vLLM,
    /// llama.cpp's server, OpenRouter, …).
    OpenAi,
    Ollama,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Provider::Anthropic, Provider::OpenAi, Provider::Ollama];

    /// The id in `settings.toml` and in the credentials file.
    pub fn id(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
            Provider::Ollama => "ollama",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Provider::Anthropic => "Anthropic",
            Provider::OpenAi => "OpenAI-compatible",
            Provider::Ollama => "Ollama",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Provider::Anthropic => ANTHROPIC_BASE_URL,
            Provider::OpenAi => OPENAI_BASE_URL,
            Provider::Ollama => OLLAMA_BASE_URL,
        }
    }

    /// The model used when `[ai] model` is empty; `None` when the user must
    /// choose one.
    pub fn default_model(self) -> Option<&'static str> {
        match self {
            Provider::Anthropic => Some(DEFAULT_ANTHROPIC_MODEL),
            Provider::OpenAi | Provider::Ollama => None,
        }
    }

    /// The variable an API key is read from when `[ai] api_key_env` is
    /// empty; Ollama needs none.
    pub fn default_key_env(self) -> Option<&'static str> {
        match self {
            Provider::Anthropic => Some("ANTHROPIC_API_KEY"),
            Provider::OpenAi => Some("OPENAI_API_KEY"),
            Provider::Ollama => None,
        }
    }
}

/// `[ai]`, as the service uses it.
#[derive(Debug, Clone, PartialEq)]
pub struct AiOptions {
    pub enabled: bool,
    pub provider: Provider,
    /// Empty uses [`Provider::default_model`].
    pub model: String,
    /// Empty uses the model.
    pub inline_model: String,
    /// Empty uses [`Provider::default_base_url`].
    pub base_url: String,
    /// Empty uses [`Provider::default_key_env`].
    pub api_key_env: String,
    pub inline_completion: bool,
    pub inline_delay: Duration,
    pub confirm_before_sending: bool,
    /// Glob patterns of files never sent.
    pub exclude: Vec<String>,
    /// How long the server may stay silent (connecting, or between two
    /// pieces of an answer).
    pub timeout: Duration,
}

impl Default for AiOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: Provider::default(),
            model: String::new(),
            inline_model: String::new(),
            base_url: String::new(),
            api_key_env: String::new(),
            inline_completion: true,
            inline_delay: Duration::from_millis(400),
            confirm_before_sending: true,
            exclude: Vec::new(),
            timeout: Duration::from_secs(120),
        }
    }
}

impl AiOptions {
    /// The model for chat, explain, transform and commit messages.
    pub fn model(&self) -> Option<String> {
        let model = self.model.trim();
        if model.is_empty() {
            self.provider.default_model().map(str::to_string)
        } else {
            Some(model.to_string())
        }
    }

    /// The model for inline completions.
    pub fn inline_model(&self) -> Option<String> {
        let model = self.inline_model.trim();
        if model.is_empty() {
            self.model()
        } else {
            Some(model.to_string())
        }
    }

    /// The server, without a trailing `/`.
    pub fn base_url(&self) -> String {
        let url = self.base_url.trim();
        let url = if url.is_empty() {
            self.provider.default_base_url()
        } else {
            url
        };
        url.trim_end_matches('/').to_string()
    }

    /// Whether the server is the provider's own (not a proxy or gateway).
    pub fn is_default_server(&self) -> bool {
        self.base_url() == self.provider.default_base_url()
    }

    /// The variable the key is read from, if the provider takes one.
    pub fn key_env(&self) -> Option<String> {
        let name = self.api_key_env.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
        self.provider.default_key_env().map(str::to_string)
    }
}

/// Where a key came from, for Settings (never the key itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Environment(String),
    Saved,
}

/// The API key of the configured provider: the environment variable first,
/// then the saved key.
pub fn resolve_key(options: &AiOptions, credentials: &Credentials) -> Option<(String, KeySource)> {
    resolve_key_with(options, credentials, |name| std::env::var(name).ok())
}

/// [`resolve_key`] with another environment (tests).
pub fn resolve_key_with(
    options: &AiOptions,
    credentials: &Credentials,
    env: impl Fn(&str) -> Option<String>,
) -> Option<(String, KeySource)> {
    if let Some(name) = options.key_env()
        && let Some(value) = env(&name)
        && !value.trim().is_empty()
    {
        return Some((value.trim().to_string(), KeySource::Environment(name)));
    }
    if options.provider == Provider::Ollama {
        return None;
    }
    credentials
        .get(options.provider)
        .map(|key| (key, KeySource::Saved))
}

/// API keys saved from Settings, by provider id.
#[derive(Debug, Clone)]
pub struct Credentials {
    path: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CredentialsFile {
    #[serde(default)]
    keys: BTreeMap<String, String>,
}

impl Credentials {
    /// `None` keeps nothing (tests).
    pub fn new(path: Option<PathBuf>) -> Self {
        Self { path }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn read(&self) -> CredentialsFile {
        self.path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn get(&self, provider: Provider) -> Option<String> {
        self.read()
            .keys
            .get(provider.id())
            .filter(|k| !k.trim().is_empty())
            .cloned()
    }

    /// Save (or with `None`, forget) the provider's key.
    pub fn set(&self, provider: Provider, key: Option<&str>) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut file = self.read();
        match key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => file.keys.insert(provider.id().to_string(), k.to_string()),
            None => file.keys.remove(provider.id()),
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, toml::to_string_pretty(&file)?)?;
        restrict(path);
        Ok(())
    }
}

#[cfg(unix)]
fn restrict(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_per_provider() {
        let mut options = AiOptions::default();
        assert_eq!(options.model().as_deref(), Some(DEFAULT_ANTHROPIC_MODEL));
        assert_eq!(options.base_url(), ANTHROPIC_BASE_URL);
        assert!(options.is_default_server());
        assert_eq!(options.key_env().as_deref(), Some("ANTHROPIC_API_KEY"));

        options.provider = Provider::Ollama;
        assert_eq!(options.model(), None);
        assert_eq!(options.base_url(), OLLAMA_BASE_URL);
        assert_eq!(options.key_env(), None);

        options.model = " qwen2.5-coder ".into();
        options.base_url = "http://gpu:11434/".into();
        assert_eq!(options.model().as_deref(), Some("qwen2.5-coder"));
        assert_eq!(options.inline_model().as_deref(), Some("qwen2.5-coder"));
        assert_eq!(options.base_url(), "http://gpu:11434");
        assert!(!options.is_default_server());
    }

    #[test]
    fn saved_keys_round_trip_and_the_environment_wins() {
        let dir = tempfile::tempdir().unwrap();
        let creds = Credentials::new(Some(dir.path().join("ai/credentials.toml")));
        let options = AiOptions {
            provider: Provider::OpenAi,
            api_key_env: "FERRO_TEST_AI_KEY_THAT_IS_NOT_SET".into(),
            ..Default::default()
        };
        assert_eq!(resolve_key(&options, &creds), None);
        creds.set(Provider::OpenAi, Some(" sk-test ")).unwrap();
        assert_eq!(
            resolve_key(&options, &creds),
            Some(("sk-test".into(), KeySource::Saved))
        );
        // Another provider's key is not used.
        assert_eq!(creds.get(Provider::Anthropic), None);
        creds.set(Provider::OpenAi, None).unwrap();
        assert_eq!(resolve_key(&options, &creds), None);

        let env = |name: &str| (name == "FERRO_TEST_AI_KEY_ENV").then(|| "sk-env".to_string());
        let options = AiOptions {
            api_key_env: "FERRO_TEST_AI_KEY_ENV".into(),
            ..Default::default()
        };
        creds.set(Provider::Anthropic, Some("sk-saved")).unwrap();
        assert_eq!(
            resolve_key_with(&options, &creds, env),
            Some((
                "sk-env".into(),
                KeySource::Environment("FERRO_TEST_AI_KEY_ENV".into())
            ))
        );
    }
}
