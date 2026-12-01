//! The three wire protocols: building a request and decoding its streamed
//! answer.
//!
//! - **Anthropic** — the Messages API (`POST /v1/messages`, `stream: true`,
//!   server-sent events). Rust has no official Anthropic SDK, so the
//!   request is plain HTTP: `x-api-key`, `anthropic-version`. Effort is
//!   set per feature where the model takes it, and on Anthropic's own
//!   server the current models get server-side fallbacks for refusals.
//! - **OpenAI-compatible** — Chat Completions (`POST …/chat/completions`,
//!   server-sent events ending with `data: [DONE]`).
//! - **Ollama** — `POST /api/chat`, one JSON object per line.

use anyhow::{Result, anyhow};
use ferro_services::{AiContextItem, AiEvent, AiFeature, AiFinish, AiRequest, AiRequestPreview};
use serde_json::{Value, json};

use crate::options::{AiOptions, Provider};

/// The Messages API version FerroIDE speaks.
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Server-side fallbacks for refusals (`fallbacks: "default"`).
pub const ANTHROPIC_FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

/// Header values shown as this in previews and the log.
pub const REDACTED: &str = "***";

/// An HTTP request to a provider.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpCall {
    pub provider: Provider,
    pub model: String,
    pub url: String,
    /// Including secrets: never log these, use [`HttpCall::preview`].
    pub headers: Vec<(String, String)>,
    pub body: Value,
}

impl HttpCall {
    /// What is sent, with secrets redacted.
    pub fn preview(&self, context: &[AiContextItem]) -> AiRequestPreview {
        AiRequestPreview {
            provider: self.provider.display_name().to_string(),
            model: self.model.clone(),
            endpoint: self.url.clone(),
            headers: self
                .headers
                .iter()
                .map(|(name, value)| {
                    let secret = matches!(
                        name.to_ascii_lowercase().as_str(),
                        "x-api-key" | "authorization"
                    );
                    (
                        name.clone(),
                        if secret {
                            REDACTED.to_string()
                        } else {
                            value.clone()
                        },
                    )
                })
                .collect(),
            body: serde_json::to_string_pretty(&self.body).unwrap_or_default(),
            context: context.to_vec(),
        }
    }
}

/// Models that take `output_config.effort`.
pub fn anthropic_supports_effort(model: &str) -> bool {
    [
        "claude-fable-",
        "claude-mythos-",
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-haiku-5",
        "claude-opus-4-6",
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-sonnet-4-6",
    ]
    .iter()
    .any(|prefix| model.starts_with(prefix))
}

/// Models that take server-side fallbacks for refusals.
pub fn anthropic_supports_fallbacks(model: &str) -> bool {
    matches!(
        model,
        "claude-fable-5-2"
            | "claude-fable-5-1"
            | "claude-opus-5-5"
            | "claude-opus-5"
            | "claude-sonnet-5-5"
    )
}

/// The output limit of a feature when the request sets none. Answers
/// stream, so chats get room; quick features stay short (on Anthropic the
/// limit also covers the model's thinking).
fn max_tokens(provider: Provider, feature: AiFeature) -> Option<u32> {
    match (provider, feature) {
        (Provider::Anthropic, AiFeature::InlineCompletion) => Some(2048),
        (Provider::Anthropic, AiFeature::CommitMessage) => Some(4096),
        (Provider::Anthropic, AiFeature::TestConnection) => Some(1024),
        (Provider::Anthropic, _) => Some(64_000),
        (_, AiFeature::InlineCompletion) => Some(256),
        (_, AiFeature::CommitMessage) => Some(512),
        (_, AiFeature::TestConnection) => Some(16),
        _ => None,
    }
}

/// Build the request for `request` with the configured provider.
pub fn build(options: &AiOptions, key: Option<&str>, request: &AiRequest) -> Result<HttpCall> {
    let model = if request.feature == AiFeature::InlineCompletion {
        options.inline_model()
    } else {
        options.model()
    }
    .ok_or_else(|| anyhow!("no model is set ([ai] model)"))?;
    let base = options.base_url();
    let limit = request
        .max_tokens
        .or_else(|| max_tokens(options.provider, request.feature));
    let mut headers = vec![("content-type".to_string(), "application/json".to_string())];
    let messages: Vec<Value> = request
        .messages
        .iter()
        .map(|m| json!({ "role": m.role.id(), "content": m.content }))
        .collect();
    let (url, body) = match options.provider {
        Provider::Anthropic => {
            let key = key.ok_or_else(|| anyhow!("no Anthropic API key"))?;
            headers.push(("x-api-key".into(), key.to_string()));
            headers.push(("anthropic-version".into(), ANTHROPIC_VERSION.into()));
            let mut body = json!({
                "model": model,
                "max_tokens": limit.unwrap_or(16_000),
                "stream": true,
                "messages": messages,
            });
            if !request.system.is_empty() {
                body["system"] = json!(request.system);
            }
            if anthropic_supports_effort(&model) {
                let effort = if request.feature.is_quick() {
                    "low"
                } else {
                    "medium"
                };
                body["output_config"] = json!({ "effort": effort });
            }
            if options.is_default_server() && anthropic_supports_fallbacks(&model) {
                headers.push(("anthropic-beta".into(), ANTHROPIC_FALLBACK_BETA.into()));
                body["fallbacks"] = json!("default");
            }
            (format!("{base}/v1/messages"), body)
        }
        Provider::OpenAi => {
            if let Some(key) = key {
                headers.push(("authorization".into(), format!("Bearer {key}")));
            } else if options.is_default_server() {
                return Err(anyhow!("no OpenAI API key"));
            }
            let mut all = Vec::new();
            if !request.system.is_empty() {
                all.push(json!({ "role": "system", "content": request.system }));
            }
            all.extend(messages);
            let mut body = json!({ "model": model, "messages": all, "stream": true });
            if let Some(limit) = limit {
                body["max_tokens"] = json!(limit);
            }
            (format!("{base}/chat/completions"), body)
        }
        Provider::Ollama => {
            if let Some(key) = key {
                headers.push(("authorization".into(), format!("Bearer {key}")));
            }
            let mut all = Vec::new();
            if !request.system.is_empty() {
                all.push(json!({ "role": "system", "content": request.system }));
            }
            all.extend(messages);
            let mut body = json!({ "model": model, "messages": all, "stream": true });
            if let Some(limit) = limit {
                body["options"] = json!({ "num_predict": limit });
            }
            (format!("{base}/api/chat"), body)
        }
    };
    Ok(HttpCall {
        provider: options.provider,
        model,
        url,
        headers,
        body,
    })
}

/// The message of an error response.
pub fn error_message(status: u16, body: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let message = parsed.as_ref().and_then(|v| {
        v.pointer("/error/message")
            .or_else(|| v.get("error").filter(|e| e.is_string()))
            .or_else(|| v.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let message = message.unwrap_or_else(|| {
        let text = body.trim();
        if text.is_empty() {
            String::new()
        } else {
            text.chars().take(300).collect()
        }
    });
    let hint = match status {
        401 | 403 => " — check the API key",
        404 => " — check the server address and the model",
        429 => " — rate limited, try again later",
        _ => "",
    };
    if message.is_empty() {
        format!("HTTP {status}{hint}")
    } else {
        format!("HTTP {status}: {message}{hint}")
    }
}

/// Decodes a streamed answer, chunk by chunk.
pub struct StreamDecoder {
    provider: Provider,
    buffer: Vec<u8>,
    /// `data:` lines of the server-sent event being read.
    data: Vec<String>,
    /// How the answer ends, once the provider said so.
    finish: Option<AiFinish>,
    done: bool,
}

impl StreamDecoder {
    pub fn new(provider: Provider) -> Self {
        Self {
            provider,
            buffer: Vec::new(),
            data: Vec::new(),
            finish: None,
            done: false,
        }
    }

    /// Whether the answer ended (or failed).
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Events in `chunk` (and in what was left of earlier chunks).
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<AiEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            self.line(line, &mut events);
            if self.done {
                break;
            }
        }
        events
    }

    /// Events at the end of the stream.
    pub fn finish(&mut self) -> Vec<AiEvent> {
        let mut events = Vec::new();
        if !self.done && !self.buffer.is_empty() {
            let rest = String::from_utf8_lossy(&std::mem::take(&mut self.buffer)).into_owned();
            self.line(rest.trim_end(), &mut events);
        }
        if !self.done {
            // An event not followed by a blank line.
            self.line("", &mut events);
        }
        if !self.done {
            self.done = true;
            events.push(match self.finish.take() {
                Some(finish) => AiEvent::Done(finish),
                None => AiEvent::Error("the connection closed before the answer ended".into()),
            });
        }
        events
    }

    fn line(&mut self, line: &str, events: &mut Vec<AiEvent>) {
        if self.done {
            return;
        }
        match self.provider {
            Provider::Ollama => {
                if !line.trim().is_empty() {
                    self.ollama(line.trim(), events);
                }
            }
            Provider::Anthropic | Provider::OpenAi => {
                if line.is_empty() {
                    if !self.data.is_empty() {
                        let data = std::mem::take(&mut self.data).join("\n");
                        self.event(&data, events);
                    }
                } else if let Some(data) = line.strip_prefix("data:") {
                    self.data
                        .push(data.strip_prefix(' ').unwrap_or(data).to_string());
                }
                // `event:`, `id:`, `retry:` and `:` comments: the data says it all.
            }
        }
    }

    fn end(&mut self, event: AiEvent, events: &mut Vec<AiEvent>) {
        self.done = true;
        events.push(event);
    }

    fn event(&mut self, data: &str, events: &mut Vec<AiEvent>) {
        if self.provider == Provider::OpenAi && data.trim() == "[DONE]" {
            let finish = self.finish.take().unwrap_or(AiFinish::Complete);
            self.end(AiEvent::Done(finish), events);
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return;
        };
        match self.provider {
            Provider::Anthropic => self.anthropic(&value, events),
            Provider::OpenAi => self.openai(&value, events),
            Provider::Ollama => {}
        }
    }

    fn anthropic(&mut self, value: &Value, events: &mut Vec<AiEvent>) {
        match value.get("type").and_then(Value::as_str) {
            Some("content_block_delta") => {
                // Text only: thinking (and its signature) is not shown.
                if value.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta")
                    && let Some(text) = value.pointer("/delta/text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    events.push(AiEvent::Text(text.to_string()));
                }
            }
            Some("message_delta") => {
                match value.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    Some("max_tokens") => self.finish = Some(AiFinish::Truncated),
                    Some("refusal") => {
                        let explanation = value
                            .pointer("/delta/stop_details/explanation")
                            .or_else(|| value.pointer("/stop_details/explanation"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        self.finish = Some(AiFinish::Refused(explanation.to_string()));
                    }
                    Some(_) => self.finish = Some(AiFinish::Complete),
                    None => {}
                }
            }
            Some("message_stop") => {
                let finish = self.finish.take().unwrap_or(AiFinish::Complete);
                self.end(AiEvent::Done(finish), events);
            }
            Some("error") => {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("the provider reported an error");
                self.end(AiEvent::Error(message.to_string()), events);
            }
            _ => {}
        }
    }

    fn openai(&mut self, value: &Value, events: &mut Vec<AiEvent>) {
        if let Some(message) = value.pointer("/error/message").and_then(Value::as_str) {
            self.end(AiEvent::Error(message.to_string()), events);
            return;
        }
        let Some(choice) = value.pointer("/choices/0") else {
            return;
        };
        if let Some(text) = choice.pointer("/delta/content").and_then(Value::as_str)
            && !text.is_empty()
        {
            events.push(AiEvent::Text(text.to_string()));
        }
        match choice.get("finish_reason").and_then(Value::as_str) {
            Some("length") => self.finish = Some(AiFinish::Truncated),
            Some("content_filter") => self.finish = Some(AiFinish::Refused(String::new())),
            Some(_) => self.finish = Some(AiFinish::Complete),
            None => {}
        }
    }

    fn ollama(&mut self, line: &str, events: &mut Vec<AiEvent>) {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            self.end(AiEvent::Error(error.to_string()), events);
            return;
        }
        if let Some(text) = value.pointer("/message/content").and_then(Value::as_str)
            && !text.is_empty()
        {
            events.push(AiEvent::Text(text.to_string()));
        }
        if value.get("done").and_then(Value::as_bool) == Some(true) {
            let finish = match value.get("done_reason").and_then(Value::as_str) {
                Some("length") => AiFinish::Truncated,
                _ => AiFinish::Complete,
            };
            self.end(AiEvent::Done(finish), events);
        }
    }
}

#[cfg(test)]
mod tests {
    use ferro_services::AiMessage;

    use super::*;

    fn request(feature: AiFeature) -> AiRequest {
        AiRequest::new(feature, "Be brief.", vec![AiMessage::user("Hi")])
    }

    #[test]
    fn anthropic_requests() {
        let options = AiOptions::default();
        assert!(build(&options, None, &request(AiFeature::Chat)).is_err());
        let call = build(&options, Some("sk-ant"), &request(AiFeature::Chat)).unwrap();
        assert_eq!(call.url, "https://api.anthropic.com/v1/messages");
        assert_eq!(call.model, "claude-opus-5-5");
        assert!(
            call.headers
                .contains(&("x-api-key".into(), "sk-ant".into()))
        );
        assert!(
            call.headers
                .contains(&("anthropic-version".into(), ANTHROPIC_VERSION.into()))
        );
        assert!(
            call.headers
                .contains(&("anthropic-beta".into(), ANTHROPIC_FALLBACK_BETA.into()))
        );
        assert_eq!(call.body["system"], "Be brief.");
        assert_eq!(call.body["stream"], true);
        assert_eq!(call.body["max_tokens"], 64_000);
        assert_eq!(call.body["output_config"]["effort"], "medium");
        assert_eq!(call.body["fallbacks"], "default");
        assert_eq!(call.body["messages"][0]["role"], "user");
        // The preview hides the key.
        let preview = call.preview(&[]);
        assert!(
            preview
                .headers
                .contains(&("x-api-key".into(), REDACTED.into()))
        );
        assert!(!format!("{preview:?}").contains("sk-ant"));

        let quick = build(&options, Some("k"), &request(AiFeature::InlineCompletion)).unwrap();
        assert_eq!(quick.body["output_config"]["effort"], "low");
        assert_eq!(quick.body["max_tokens"], 2048);

        // A gateway gets no fallbacks; an older model no effort.
        let options = AiOptions {
            base_url: "https://gateway.example/anthropic/".into(),
            model: "claude-haiku-4-5".into(),
            ..Default::default()
        };
        let call = build(&options, Some("k"), &request(AiFeature::Chat)).unwrap();
        assert_eq!(call.url, "https://gateway.example/anthropic/v1/messages");
        assert!(call.body.get("fallbacks").is_none());
        assert!(call.body.get("output_config").is_none());
        assert!(!call.headers.iter().any(|(n, _)| n == "anthropic-beta"));
    }

    #[test]
    fn openai_and_ollama_requests() {
        let options = AiOptions {
            provider: Provider::OpenAi,
            model: "gpt-test".into(),
            ..Default::default()
        };
        assert!(build(&options, None, &request(AiFeature::Chat)).is_err());
        let call = build(&options, Some("sk-oa"), &request(AiFeature::Chat)).unwrap();
        assert_eq!(call.url, "https://api.openai.com/v1/chat/completions");
        assert!(
            call.headers
                .contains(&("authorization".into(), "Bearer sk-oa".into()))
        );
        assert_eq!(call.body["messages"][0]["role"], "system");
        assert_eq!(call.body["messages"][1]["content"], "Hi");
        assert!(call.body.get("max_tokens").is_none());
        // A local server needs no key.
        let local = AiOptions {
            base_url: "http://localhost:1234/v1".into(),
            ..options
        };
        let call = build(&local, None, &request(AiFeature::InlineCompletion)).unwrap();
        assert_eq!(call.url, "http://localhost:1234/v1/chat/completions");
        assert_eq!(call.body["max_tokens"], 256);

        let ollama = AiOptions {
            provider: Provider::Ollama,
            ..Default::default()
        };
        assert!(
            build(&ollama, None, &request(AiFeature::Chat)).is_err(),
            "no model"
        );
        let ollama = AiOptions {
            model: "llama".into(),
            inline_model: "coder".into(),
            ..ollama
        };
        let call = build(&ollama, None, &request(AiFeature::InlineCompletion)).unwrap();
        assert_eq!(call.url, "http://localhost:11434/api/chat");
        assert_eq!(call.model, "coder");
        assert_eq!(call.body["options"]["num_predict"], 256);
    }

    fn decode(provider: Provider, chunks: &[&str]) -> Vec<AiEvent> {
        let mut decoder = StreamDecoder::new(provider);
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(decoder.feed(chunk.as_bytes()));
        }
        events.extend(decoder.finish());
        events
    }

    #[test]
    fn anthropic_streams_text_and_skips_thinking() {
        let events = decode(
            Provider::Anthropic,
            &[
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n",
                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel",
                "lo\"}}\r\n\r\nevent: ping\ndata: {\"type\":\"ping\"}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            ],
        );
        assert_eq!(
            events,
            vec![
                AiEvent::Text("Hello".into()),
                AiEvent::Done(AiFinish::Truncated)
            ]
        );
    }

    #[test]
    fn anthropic_refusals_and_errors() {
        let events = decode(
            Provider::Anthropic,
            &[
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\",\"stop_details\":{\"type\":\"refusal\",\"explanation\":\"policy\"}}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
            ],
        );
        assert_eq!(
            events,
            vec![AiEvent::Done(AiFinish::Refused("policy".into()))]
        );
        let events = decode(
            Provider::Anthropic,
            &[
                "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
            ],
        );
        assert_eq!(events, vec![AiEvent::Error("Overloaded".into())]);
        // Cut off mid-answer.
        let events = decode(
            Provider::Anthropic,
            &[
                "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            ],
        );
        assert!(matches!(events.last(), Some(AiEvent::Error(_))));
    }

    #[test]
    fn openai_streams() {
        let events = decode(
            Provider::OpenAi,
            &[
                "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"fn \"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"main\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            ],
        );
        assert_eq!(
            events,
            vec![
                AiEvent::Text("fn ".into()),
                AiEvent::Text("main".into()),
                AiEvent::Done(AiFinish::Complete)
            ]
        );
        // Without [DONE], the finish reason ends it.
        let events = decode(
            Provider::OpenAi,
            &["data: {\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":\"length\"}]}"],
        );
        assert_eq!(
            events,
            vec![
                AiEvent::Text("x".into()),
                AiEvent::Done(AiFinish::Truncated)
            ]
        );
    }

    #[test]
    fn ollama_streams() {
        let events = decode(
            Provider::Ollama,
            &[
                "{\"message\":{\"role\":\"assistant\",\"content\":\"Za\"},\"done\":false}\n{\"message\":{\"content\":\"żółć\"},\"do",
                "ne\":false}\n{\"message\":{\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\"}\n",
            ],
        );
        assert_eq!(
            events,
            vec![
                AiEvent::Text("Za".into()),
                AiEvent::Text("żółć".into()),
                AiEvent::Done(AiFinish::Complete)
            ]
        );
        let events = decode(Provider::Ollama, &["{\"error\":\"model 'x' not found\"}\n"]);
        assert_eq!(events, vec![AiEvent::Error("model 'x' not found".into())]);
    }

    #[test]
    fn multibyte_characters_split_across_chunks() {
        let line = "{\"message\":{\"content\":\"ąę\"},\"done\":true}\n";
        let bytes = line.as_bytes();
        let split = line.find('ą').unwrap() + 1; // inside the 2-byte 'ą'
        let mut decoder = StreamDecoder::new(Provider::Ollama);
        let mut events = decoder.feed(&bytes[..split]);
        events.extend(decoder.feed(&bytes[split..]));
        assert_eq!(events[0], AiEvent::Text("ąę".into()));
    }

    #[test]
    fn error_bodies() {
        assert_eq!(
            error_message(
                401,
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#
            ),
            "HTTP 401: invalid x-api-key — check the API key"
        );
        assert_eq!(
            error_message(404, r#"{"error":"model \"x\" not found"}"#),
            "HTTP 404: model \"x\" not found — check the server address and the model"
        );
        assert_eq!(error_message(500, ""), "HTTP 500");
    }
}
