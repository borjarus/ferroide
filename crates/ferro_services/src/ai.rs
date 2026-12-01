//! AI Assistant (Stage 13): chat with project context, inline completion,
//! explaining and transforming a selection, commit message suggestions.
//!
//! The module is **off by default** and costs nothing while off: the window
//! builds no AI tool window, the editor asks for no inline completion and
//! no runtime starts ([`AiStatus::Disabled`]). The real implementation is
//! `ferro_tools_ai::AiToolsService`; it talks to a cloud API (Anthropic,
//! any OpenAI-compatible server) or a local model (Ollama).
//!
//! **Data control.** Every request is built from an [`AiRequest`] whose
//! [`AiRequest::context`] names the files and selections it carries; the
//! service refuses one that carries an excluded file
//! ([`AiService::is_excluded`]: the `[ai] exclude` patterns and the
//! project's `.aiignore`). [`AiService::preview`] shows exactly what would
//! be sent (the API key redacted), and [`AiService::log`] what was sent.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use crate::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiRole {
    User,
    Assistant,
}

impl AiRole {
    pub fn id(self) -> &'static str {
        match self {
            AiRole::User => "user",
            AiRole::Assistant => "assistant",
        }
    }
}

/// One turn of a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiMessage {
    pub role: AiRole,
    pub content: String,
}

impl AiMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: AiRole::User,
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: AiRole::Assistant,
            content: content.into(),
        }
    }
}

/// What a request is for; providers tune it (a short, quick answer for an
/// inline completion or a commit message).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiFeature {
    Chat,
    InlineCompletion,
    Explain,
    Transform,
    CommitMessage,
    /// Settings › AI Assistant › Test Connection.
    TestConnection,
}

impl AiFeature {
    pub fn id(self) -> &'static str {
        match self {
            AiFeature::Chat => "chat",
            AiFeature::InlineCompletion => "inline-completion",
            AiFeature::Explain => "explain",
            AiFeature::Transform => "transform",
            AiFeature::CommitMessage => "commit-message",
            AiFeature::TestConnection => "test-connection",
        }
    }

    /// Short answers: a low effort and a small output limit.
    pub fn is_quick(self) -> bool {
        matches!(
            self,
            AiFeature::InlineCompletion | AiFeature::CommitMessage | AiFeature::TestConnection
        )
    }
}

/// A piece of the project a request carries: a file, a selection, a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiContextItem {
    /// What the user sees: `src/main.rs`, `selection in src/main.rs:10-14`.
    pub label: String,
    /// The file it comes from, checked against the exclusions.
    pub path: Option<PathBuf>,
    /// Characters of it in the request.
    pub chars: usize,
}

/// A request to the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiRequest {
    pub feature: AiFeature,
    /// Instructions; empty is none.
    pub system: String,
    /// The conversation, ending with the user's turn.
    pub messages: Vec<AiMessage>,
    /// What of the project is in `system` and `messages`.
    pub context: Vec<AiContextItem>,
    /// An output limit; `None` uses the provider's default for the feature.
    pub max_tokens: Option<u32>,
}

impl AiRequest {
    pub fn new(feature: AiFeature, system: impl Into<String>, messages: Vec<AiMessage>) -> Self {
        Self {
            feature,
            system: system.into(),
            messages,
            context: Vec::new(),
            max_tokens: None,
        }
    }

    /// Characters of instructions and messages: what is sent, roughly.
    pub fn chars(&self) -> usize {
        self.system.chars().count()
            + self
                .messages
                .iter()
                .map(|m| m.content.chars().count())
                .sum::<usize>()
    }
}

/// Whether the assistant can be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiStatus {
    /// `[ai] enabled = false` (the default).
    Disabled,
    /// Enabled, but something is missing (an API key, a model).
    NotConfigured(String),
    Ready {
        provider: String,
        model: String,
    },
}

impl AiStatus {
    pub fn is_enabled(&self) -> bool {
        !matches!(self, AiStatus::Disabled)
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, AiStatus::Ready { .. })
    }
}

/// Exactly what a request sends.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AiRequestPreview {
    /// `Anthropic`, `OpenAI-compatible`, `Ollama`.
    pub provider: String,
    pub model: String,
    /// The URL the request goes to.
    pub endpoint: String,
    /// Request headers; secrets show as `***`.
    pub headers: Vec<(String, String)>,
    /// The JSON body, pretty-printed.
    pub body: String,
    pub context: Vec<AiContextItem>,
}

/// Why an answer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiFinish {
    Complete,
    /// The output limit cut it.
    Truncated,
    /// The model declined; the provider's explanation, if any.
    Refused(String),
}

/// A streamed answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiEvent {
    /// More text of the answer.
    Text(String),
    Done(AiFinish),
    /// The request failed (no further events).
    Error(String),
}

/// A request in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiLogEntry {
    pub id: u64,
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    pub feature: AiFeature,
    pub request: AiRequestPreview,
    /// Characters of the answer, or the error; `None` while it streams.
    pub outcome: Option<std::result::Result<usize, String>>,
}

pub trait AiService: Send + Sync + 'static {
    fn status(&self) -> AiStatus;

    fn is_enabled(&self) -> bool {
        self.status().is_enabled()
    }

    /// Ghost-text suggestions in the editor (`[ai] inline_completion`).
    fn inline_completion_enabled(&self) -> bool {
        false
    }

    /// How long typing must pause before an inline completion is asked for.
    fn inline_delay(&self) -> Duration {
        Duration::from_millis(400)
    }

    /// Show the preview and ask before a request is sent (inline
    /// completions never ask; they are in the log).
    fn confirm_before_sending(&self) -> bool {
        true
    }

    /// Whether `path` must never be sent (`[ai] exclude`, `.aiignore`).
    fn is_excluded(&self, path: &Path) -> bool {
        let _ = path;
        false
    }

    /// What `request` would send.
    fn preview(&self, request: &AiRequest) -> Result<AiRequestPreview>;

    /// Send `request`; the answer streams in. Dropping the receiver cancels
    /// the request.
    fn send(&self, request: AiRequest) -> async_channel::Receiver<AiEvent>;

    /// Requests sent in this session, newest last.
    fn log(&self) -> Vec<AiLogEntry> {
        Vec::new()
    }

    fn clear_log(&self) {}
}

/// Read a streamed answer to its end: the text, or the error.
pub async fn collect_answer(
    events: async_channel::Receiver<AiEvent>,
) -> Result<(String, AiFinish)> {
    let mut text = String::new();
    while let Ok(event) = events.recv().await {
        match event {
            AiEvent::Text(t) => text.push_str(&t),
            AiEvent::Done(finish) => return Ok((text, finish)),
            AiEvent::Error(err) => anyhow::bail!(err),
        }
    }
    anyhow::bail!("the request was cancelled")
}

/// The assistant when the module is off (and in the mocks): disabled.
#[derive(Debug, Default)]
pub struct NoAi;

impl AiService for NoAi {
    fn status(&self) -> AiStatus {
        AiStatus::Disabled
    }

    fn preview(&self, _: &AiRequest) -> Result<AiRequestPreview> {
        anyhow::bail!("the AI Assistant is disabled")
    }

    fn send(&self, _: AiRequest) -> async_channel::Receiver<AiEvent> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = tx.try_send(AiEvent::Error("the AI Assistant is disabled".into()));
        rx
    }
}

/// An enabled assistant that answers from a script, for tests and the
/// storybook: every request gets [`ScriptedAi::set_reply`]'s text (or the
/// one set for its feature), streamed in a few pieces. It records requests.
pub struct ScriptedAi {
    state: std::sync::Mutex<ScriptedState>,
}

#[derive(Default)]
struct ScriptedState {
    enabled: bool,
    inline: bool,
    confirm: bool,
    reply: String,
    replies: std::collections::HashMap<AiFeature, String>,
    excluded: Vec<String>,
    requests: Vec<AiRequest>,
    log: Vec<AiLogEntry>,
}

impl Default for ScriptedAi {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptedAi {
    /// Enabled, inline completion on, no confirmation, replying "OK".
    pub fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(ScriptedState {
                enabled: true,
                inline: true,
                confirm: false,
                reply: "OK".into(),
                ..Default::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ScriptedState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_enabled(&self, on: bool) {
        self.lock().enabled = on;
    }

    pub fn set_inline_completion(&self, on: bool) {
        self.lock().inline = on;
    }

    pub fn set_confirm(&self, on: bool) {
        self.lock().confirm = on;
    }

    pub fn set_reply(&self, reply: &str) {
        self.lock().reply = reply.to_string();
    }

    pub fn set_reply_for(&self, feature: AiFeature, reply: &str) {
        self.lock().replies.insert(feature, reply.to_string());
    }

    /// Exclude files whose name is `name`.
    pub fn exclude(&self, name: &str) {
        self.lock().excluded.push(name.to_string());
    }

    /// Requests received so far.
    pub fn requests(&self) -> Vec<AiRequest> {
        self.lock().requests.clone()
    }
}

impl AiService for ScriptedAi {
    fn status(&self) -> AiStatus {
        if self.lock().enabled {
            AiStatus::Ready {
                provider: "Scripted".into(),
                model: "scripted".into(),
            }
        } else {
            AiStatus::Disabled
        }
    }

    fn inline_completion_enabled(&self) -> bool {
        let state = self.lock();
        state.enabled && state.inline
    }

    fn inline_delay(&self) -> Duration {
        Duration::from_millis(10)
    }

    fn confirm_before_sending(&self) -> bool {
        self.lock().confirm
    }

    fn is_excluded(&self, path: &Path) -> bool {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.lock().excluded.contains(&name)
    }

    fn preview(&self, request: &AiRequest) -> Result<AiRequestPreview> {
        Ok(AiRequestPreview {
            provider: "Scripted".into(),
            model: "scripted".into(),
            endpoint: "scripted://".into(),
            headers: Vec::new(),
            body: format!("{request:#?}"),
            context: request.context.clone(),
        })
    }

    fn send(&self, request: AiRequest) -> async_channel::Receiver<AiEvent> {
        let (tx, rx) = async_channel::unbounded();
        if let Some(item) = request
            .context
            .iter()
            .find(|c| c.path.as_deref().is_some_and(|p| self.is_excluded(p)))
        {
            let _ = tx.try_send(AiEvent::Error(format!("{} is excluded", item.label)));
            return rx;
        }
        let preview = self.preview(&request).unwrap_or_default();
        let mut state = self.lock();
        if !state.enabled {
            let _ = tx.try_send(AiEvent::Error("the AI Assistant is disabled".into()));
            return rx;
        }
        let reply = state
            .replies
            .get(&request.feature)
            .cloned()
            .unwrap_or_else(|| state.reply.clone());
        let id = state.log.len() as u64 + 1;
        state.log.push(AiLogEntry {
            id,
            timestamp: 0,
            feature: request.feature,
            request: preview,
            outcome: Some(Ok(reply.chars().count())),
        });
        state.requests.push(request);
        // Stream it in up to three pieces, as a provider would.
        let chars: Vec<char> = reply.chars().collect();
        let step = chars.len().div_ceil(3).max(1);
        for piece in chars.chunks(step) {
            let _ = tx.try_send(AiEvent::Text(piece.iter().collect()));
        }
        let _ = tx.try_send(AiEvent::Done(AiFinish::Complete));
        rx
    }

    fn log(&self) -> Vec<AiLogEntry> {
        self.lock().log.clone()
    }

    fn clear_log(&self) {
        self.lock().log.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_ai_streams_its_reply_and_honours_exclusions() {
        let ai = ScriptedAi::new();
        ai.set_reply("Hello world");
        ai.exclude(".env");
        let request = AiRequest::new(AiFeature::Chat, "", vec![AiMessage::user("hi")]);
        let (text, _) = smol::block_on(collect_answer(ai.send(request.clone()))).unwrap();
        assert_eq!(text, "Hello world");
        assert_eq!(ai.requests().len(), 1);
        assert_eq!(ai.log().len(), 1);

        let mut secret = request;
        secret.context.push(AiContextItem {
            label: ".env".into(),
            path: Some(PathBuf::from("/p/.env")),
            chars: 10,
        });
        assert!(smol::block_on(collect_answer(ai.send(secret))).is_err());
        assert_eq!(ai.requests().len(), 1, "an excluded file is never sent");
    }

    #[test]
    fn no_ai_is_disabled_and_refuses() {
        let ai = NoAi;
        assert!(!ai.is_enabled());
        assert!(!ai.inline_completion_enabled());
        let request = AiRequest::new(AiFeature::Chat, "", vec![AiMessage::user("hi")]);
        assert!(ai.preview(&request).is_err());
        let answer = smol::block_on(collect_answer(ai.send(request)));
        assert!(answer.is_err());
    }

    #[test]
    fn answers_are_collected() {
        let (tx, rx) = async_channel::unbounded();
        tx.try_send(AiEvent::Text("Hello ".into())).unwrap();
        tx.try_send(AiEvent::Text("world".into())).unwrap();
        tx.try_send(AiEvent::Done(AiFinish::Complete)).unwrap();
        let (text, finish) = smol::block_on(collect_answer(rx)).unwrap();
        assert_eq!(text, "Hello world");
        assert_eq!(finish, AiFinish::Complete);
    }
}
