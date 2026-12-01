//! HTTP Client (Stage 12): requests in `.http` / `.rest` files, sent with
//! the selected environment, kept in a history.
//!
//! The real implementation is `ferro_tools_http::HttpClientService`; it
//! starts the network runtime on the first request only.

use std::path::{Path, PathBuf};

use futures::future::BoxFuture;

use crate::Result;

/// A request of a `.http` file, for the editor's ▶ icons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequestSummary {
    /// 0-based line of the request line.
    pub line: u32,
    pub method: String,
    /// As written, before variables are substituted.
    pub url: String,
    /// `# @name` or the `###` title.
    pub name: Option<String>,
}

/// A request as sent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SentRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// The body as text (binary bodies are summarized), at most 64 KiB.
    pub body: String,
}

/// A response, as received.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: String,
    /// `HTTP/1.1`, `HTTP/2`.
    pub version: String,
    pub headers: Vec<(String, String)>,
    /// The body, decoded to text by its charset; binary bodies are empty
    /// with `binary` set.
    pub body: String,
    pub binary: bool,
    /// The body's size in bytes, as received (after decompression).
    pub size: u64,
    pub content_type: String,
    /// Where the body was saved (a `>> file` redirect, or the history).
    pub saved_to: Option<PathBuf>,
}

/// One request and its response (or the error that stopped it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpExchange {
    pub id: u64,
    /// The `.http` file and the request's line.
    pub file: PathBuf,
    pub line: u32,
    pub name: Option<String>,
    pub environment: Option<String>,
    pub request: SentRequest,
    pub response: std::result::Result<HttpResponse, String>,
    pub elapsed_ms: u64,
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    /// `{{name}}`s that had no value (sent as written).
    pub unresolved: Vec<String>,
}

impl HttpExchange {
    /// The language a response body is highlighted as: `json`, `xml`,
    /// `html`, `javascript`, `css`, or `text`.
    pub fn body_language(&self) -> &'static str {
        match &self.response {
            Ok(response) => language_of(&response.content_type, &response.body),
            Err(_) => "text",
        }
    }
}

/// The highlighting language of a body from its content type, or its
/// first character when the type says nothing.
pub fn language_of(content_type: &str, body: &str) -> &'static str {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("json") {
        "json"
    } else if ct.contains("html") {
        "html"
    } else if ct.contains("xml") {
        "xml"
    } else if ct.contains("javascript") {
        "javascript"
    } else if ct.contains("css") {
        "css"
    } else if ct.is_empty() || ct.starts_with("text/plain") {
        match body.trim_start().chars().next() {
            Some('{' | '[') => "json",
            Some('<') => "xml",
            _ => "text",
        }
    } else {
        "text"
    }
}

pub trait HttpService: Send + Sync + 'static {
    /// The requests of a `.http` file's text (no I/O).
    fn requests(&self, text: &str) -> Vec<HttpRequestSummary>;
    /// The environments the file's `http-client.env.json` files define.
    fn environments(&self, file: &Path) -> Vec<String>;
    /// Send the request at 0-based `line` of `text` (the editor's content
    /// of `file`) with environment `environment`.
    fn send(
        &self,
        file: &Path,
        text: String,
        line: u32,
        environment: Option<String>,
    ) -> BoxFuture<'static, Result<HttpExchange>>;
    /// Sent requests, newest first.
    fn history(&self) -> Vec<HttpExchange>;
    fn clear_history(&self);
}

/// A project without the HTTP Client (the mocks' default).
#[derive(Default)]
pub struct NoHttpClient;

impl HttpService for NoHttpClient {
    fn requests(&self, _: &str) -> Vec<HttpRequestSummary> {
        Vec::new()
    }
    fn environments(&self, _: &Path) -> Vec<String> {
        Vec::new()
    }
    fn send(
        &self,
        _: &Path,
        _: String,
        _: u32,
        _: Option<String>,
    ) -> BoxFuture<'static, Result<HttpExchange>> {
        Box::pin(async { anyhow::bail!("the HTTP Client is not available here") })
    }
    fn history(&self) -> Vec<HttpExchange> {
        Vec::new()
    }
    fn clear_history(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_of_bodies() {
        assert_eq!(language_of("application/json; charset=utf-8", ""), "json");
        assert_eq!(language_of("application/problem+json", ""), "json");
        assert_eq!(language_of("text/html", ""), "html");
        assert_eq!(language_of("application/xml", ""), "xml");
        assert_eq!(language_of("", "  [1]"), "json");
        assert_eq!(language_of("text/plain", "<a/>"), "xml");
        assert_eq!(language_of("image/png", ""), "text");
    }
}
