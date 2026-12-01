//! The request history: the last requests sent from the project, with
//! their responses, in `<data>/http-client/<project>/history.json`.
//! Response bodies are cut to 256 KiB there.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use ferro_services::{HttpExchange, HttpResponse, SentRequest};
use serde::{Deserialize, Serialize};

const MAX_SAVED_BODY: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Entry {
    id: u64,
    file: PathBuf,
    line: u32,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    environment: Option<String>,
    method: String,
    url: String,
    #[serde(default)]
    request_headers: Vec<(String, String)>,
    #[serde(default)]
    request_body: String,
    #[serde(default)]
    response: Option<SavedResponse>,
    #[serde(default)]
    error: Option<String>,
    elapsed_ms: u64,
    timestamp: i64,
}

#[derive(Serialize, Deserialize)]
struct SavedResponse {
    status: u16,
    reason: String,
    version: String,
    headers: Vec<(String, String)>,
    body: String,
    binary: bool,
    size: u64,
    content_type: String,
    #[serde(default)]
    saved_to: Option<PathBuf>,
}

fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

impl From<&HttpExchange> for Entry {
    fn from(e: &HttpExchange) -> Self {
        let (response, error) = match &e.response {
            Ok(r) => (
                Some(SavedResponse {
                    status: r.status,
                    reason: r.reason.clone(),
                    version: r.version.clone(),
                    headers: r.headers.clone(),
                    body: cut(&r.body, MAX_SAVED_BODY),
                    binary: r.binary,
                    size: r.size,
                    content_type: r.content_type.clone(),
                    saved_to: r.saved_to.clone(),
                }),
                None,
            ),
            Err(err) => (None, Some(err.clone())),
        };
        Entry {
            id: e.id,
            file: e.file.clone(),
            line: e.line,
            name: e.name.clone(),
            environment: e.environment.clone(),
            method: e.request.method.clone(),
            url: e.request.url.clone(),
            request_headers: e.request.headers.clone(),
            request_body: cut(&e.request.body, MAX_SAVED_BODY),
            response,
            error,
            elapsed_ms: e.elapsed_ms,
            timestamp: e.timestamp,
        }
    }
}

impl From<Entry> for HttpExchange {
    fn from(e: Entry) -> Self {
        let response = match (e.response, e.error) {
            (Some(r), _) => Ok(HttpResponse {
                status: r.status,
                reason: r.reason,
                version: r.version,
                headers: r.headers,
                body: r.body,
                binary: r.binary,
                size: r.size,
                content_type: r.content_type,
                saved_to: r.saved_to,
            }),
            (None, error) => Err(error.unwrap_or_default()),
        };
        HttpExchange {
            id: e.id,
            file: e.file,
            line: e.line,
            name: e.name,
            environment: e.environment,
            request: SentRequest {
                method: e.method,
                url: e.url,
                headers: e.request_headers,
                body: e.request_body,
            },
            response,
            elapsed_ms: e.elapsed_ms,
            timestamp: e.timestamp,
            unresolved: Vec::new(),
        }
    }
}

/// The saved history, newest first; a missing or broken file is empty.
pub fn load(path: &Path) -> Vec<HttpExchange> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<Entry>>(&text).ok())
        .map(|entries| entries.into_iter().map(HttpExchange::from).collect())
        .unwrap_or_default()
}

pub fn save(path: &Path, history: &[HttpExchange]) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let entries: Vec<Entry> = history.iter().map(Entry::from).collect();
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec(&entries)?)?;
    fs::rename(&tmp, path)?;
    Ok(())
}
