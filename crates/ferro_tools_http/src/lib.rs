//! `ferro_tools_http`: the HTTP Client (plan §8, Stage 12).
//!
//! [`HttpClientService`] is the project's
//! [`HttpService`](ferro_services::HttpService):
//!
//! - [`parse`]: `.http` / `.rest` files (JetBrains HTTP Client and VS Code
//!   REST Client syntax);
//! - [`vars`]: file variables, `http-client.env.json` environments,
//!   dynamic values and earlier responses;
//! - requests sent with `reqwest` (rustls on ring) on `ferro_runtime`'s
//!   Tokio runtime, which starts with the first request;
//! - [`history`]: the last requests and responses of the project.
//!
//! GUI-free; tested against an in-process HTTP server.

pub mod history;
pub mod parse;
mod service;
pub mod vars;

pub use service::{HttpClientService, HttpOptions, MAX_KEPT_BODY};
