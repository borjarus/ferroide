//! `ferro_tools_ai`: the AI Assistant (plan §8, Stage 13).
//!
//! [`AiToolsService`] is the project's
//! [`AiService`](ferro_services::AiService):
//!
//! - [`options`]: the provider, model, server and API key (an environment
//!   variable or a key saved in the data folder — never `settings.toml`);
//! - [`provider`]: the Anthropic Messages API, OpenAI-compatible Chat
//!   Completions and Ollama's chat API — requests, and their streamed
//!   answers decoded as they arrive;
//! - [`prompt`]: what chat, inline completion, explain, transform and
//!   commit message requests ask, and how answers are cleaned up;
//! - [`exclude`]: files never sent (`[ai] exclude`, `.aiignore`);
//! - requests go out with `reqwest` (rustls on ring) on `ferro_runtime`'s
//!   Tokio runtime, which starts with the first request — a disabled
//!   assistant starts nothing.
//!
//! GUI-free; tested against in-process servers speaking each protocol.

pub mod exclude;
pub mod options;
pub mod prompt;
pub mod provider;
mod service;

pub use options::{AiOptions, Credentials, KeySource, Provider};
pub use service::{AiConfig, AiToolsService, LOG_LIMIT};
