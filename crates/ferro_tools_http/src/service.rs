//! [`HttpClientService`]: the project's [`HttpService`].

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, anyhow};
use ferro_services::{HttpExchange, HttpRequestSummary, HttpResponse, HttpService, SentRequest};
use futures::future::BoxFuture;

use crate::{
    history,
    parse::{self, Body},
    vars::{self, NamedResponse, Scope},
};

/// Bodies larger than this are cut when kept in memory and history.
pub const MAX_KEPT_BODY: usize = 4 * 1024 * 1024;
/// The request body shown in the exchange.
const MAX_SHOWN_REQUEST_BODY: usize = 64 * 1024;

/// `[http_client]` settings, as the service uses them.
#[derive(Debug, Clone)]
pub struct HttpOptions {
    /// The project root: environment files are looked up to here.
    pub root: Option<PathBuf>,
    /// The history file; `None` keeps history in memory only.
    pub history_file: Option<PathBuf>,
    pub history_limit: usize,
    pub timeout: Duration,
    pub follow_redirects: bool,
}

impl Default for HttpOptions {
    fn default() -> Self {
        Self {
            root: None,
            history_file: None,
            history_limit: 50,
            timeout: Duration::from_secs(60),
            follow_redirects: true,
        }
    }
}

#[derive(Default)]
struct State {
    history: Option<Vec<HttpExchange>>,
    /// Responses of named requests, for `{{name.response.…}}`.
    responses: HashMap<String, NamedResponse>,
}

pub struct HttpClientService {
    options: HttpOptions,
    state: Arc<Mutex<State>>,
    /// Clients by (follow redirects, cookie jar), built on first use.
    clients: Arc<Mutex<HashMap<(bool, bool), reqwest::Client>>>,
    next_id: Arc<AtomicU64>,
}

impl HttpClientService {
    pub fn new(options: HttpOptions) -> Self {
        Self {
            options,
            state: Default::default(),
            clients: Default::default(),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    /// Whether nothing has happened yet: no client built (so no runtime),
    /// no history read (the lazy-loading checks).
    pub fn is_idle(&self) -> bool {
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
            && self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .history
                .is_none()
    }

    fn history_loaded(&self) -> Vec<HttpExchange> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .history
            .get_or_insert_with(|| {
                self.options
                    .history_file
                    .as_deref()
                    .map(history::load)
                    .unwrap_or_default()
            })
            .clone()
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// rustls needs a crypto provider; FerroIDE uses ring.
fn install_crypto_provider() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn client(
    clients: &Mutex<HashMap<(bool, bool), reqwest::Client>>,
    redirects: bool,
    cookies: bool,
) -> Result<reqwest::Client> {
    let mut clients = clients.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(client) = clients.get(&(redirects, cookies)) {
        return Ok(client.clone());
    }
    install_crypto_provider();
    let client = reqwest::Client::builder()
        .redirect(if redirects {
            reqwest::redirect::Policy::limited(10)
        } else {
            reqwest::redirect::Policy::none()
        })
        .cookie_store(cookies)
        .user_agent(concat!("FerroIDE/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("cannot create the HTTP client")?;
    clients.insert((redirects, cookies), client.clone());
    Ok(client)
}

/// What the request will be, after substitution.
struct Prepared {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    unresolved: Vec<String>,
    output: Option<(PathBuf, bool)>,
    redirects: bool,
    cookies: bool,
    timeout: Option<Duration>,
}

fn prepare(
    file: &Path,
    text: &str,
    line: u32,
    environment: Option<&str>,
    options: &HttpOptions,
    responses: &HashMap<String, NamedResponse>,
) -> Result<(Prepared, Option<String>)> {
    let parsed = parse::parse(text);
    let request = parsed
        .request_at(line)
        .ok_or_else(|| anyhow!("there is no request at line {}", line + 1))?;
    let dirs = vars::env_dirs(file, options.root.as_deref());
    let mut scope = Scope {
        variables: vars::environment(&dirs, environment),
        responses: responses.clone(),
    };
    for (name, value) in &parsed.variables {
        scope.variables.insert(name.clone(), value.clone());
    }
    let mut unresolved = Vec::new();
    let mut sub = |text: &str| {
        let (value, unknown) = vars::substitute(text, &scope);
        for u in unknown {
            if !unresolved.contains(&u) {
                unresolved.push(u);
            }
        }
        value
    };
    let mut url = sub(&request.url);
    if !url.contains("://") {
        // `GET /path` with a Host header, or a bare host.
        let host = request
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("host"))
            .map(|(_, v)| v.clone());
        url = match host {
            Some(host) if url.starts_with('/') => format!("http://{}{url}", sub(&host)),
            _ => format!("http://{url}"),
        };
    }
    let headers: Vec<(String, String)> = request
        .headers
        .iter()
        .map(|(n, v)| (sub(n), sub(v)))
        .collect();
    let base = file.parent().unwrap_or(Path::new("."));
    let body = match &request.body {
        None => None,
        Some(Body::Inline(text)) => Some(sub(text).into_bytes()),
        Some(Body::File { path, substitute }) => {
            let path = base.join(sub(path));
            let bytes = fs::read(&path)
                .with_context(|| format!("cannot read the body file {}", path.display()))?;
            if *substitute {
                Some(sub(&String::from_utf8_lossy(&bytes)).into_bytes())
            } else {
                Some(bytes)
            }
        }
    };
    let output = request
        .output
        .as_ref()
        .map(|(path, overwrite)| (base.join(sub(path)), *overwrite));
    let timeout = request
        .directive("timeout")
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .map(Duration::from_secs);
    Ok((
        Prepared {
            method: request.method.clone(),
            url,
            headers,
            body,
            unresolved,
            output,
            redirects: options.follow_redirects && request.directive("no-redirect").is_none(),
            cookies: request.directive("no-cookie-jar").is_none(),
            timeout,
        },
        request.name.clone().or_else(|| request.title.clone()),
    ))
}

fn shown_body(body: &Option<Vec<u8>>) -> String {
    match body {
        None => String::new(),
        Some(bytes) if std::str::from_utf8(bytes).is_err() => {
            format!("<{} bytes of binary data>", bytes.len())
        }
        Some(bytes) => {
            let end = bytes.len().min(MAX_SHOWN_REQUEST_BODY);
            String::from_utf8_lossy(&bytes[..end]).into_owned()
        }
    }
}

fn is_binary(content_type: &str, bytes: &[u8]) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.starts_with("text/")
        || ct.contains("json")
        || ct.contains("xml")
        || ct.contains("javascript")
        || ct.contains("x-www-form-urlencoded")
    {
        return false;
    }
    if ct.starts_with("image/")
        || ct.starts_with("audio/")
        || ct.starts_with("video/")
        || ct.contains("octet-stream")
        || ct.contains("zip")
        || ct.contains("pdf")
    {
        return true;
    }
    bytes[..bytes.len().min(8192)].contains(&0)
}

fn decode(content_type: &str, bytes: &[u8]) -> String {
    let charset = content_type
        .split(';')
        .filter_map(|p| p.trim().strip_prefix("charset="))
        .next()
        .map(|c| c.trim_matches('"').to_string());
    if let Some(charset) = charset
        && let Some(encoding) = encoding_rs::Encoding::for_label(charset.as_bytes())
    {
        return encoding.decode(bytes).0.into_owned();
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn version_text(version: reqwest::Version) -> String {
    match version {
        reqwest::Version::HTTP_09 => "HTTP/0.9",
        reqwest::Version::HTTP_10 => "HTTP/1.0",
        reqwest::Version::HTTP_11 => "HTTP/1.1",
        reqwest::Version::HTTP_2 => "HTTP/2",
        reqwest::Version::HTTP_3 => "HTTP/3",
        _ => "HTTP",
    }
    .to_string()
}

/// A path that does not exist yet: `file.json`, `file-1.json`, …
fn free_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..)
        .map(|n| path.with_file_name(format!("{stem}-{n}{ext}")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.to_path_buf())
}

async fn perform(
    client: reqwest::Client,
    prepared: &Prepared,
    default_timeout: Duration,
) -> Result<(HttpResponse, Vec<u8>)> {
    let method = reqwest::Method::from_bytes(prepared.method.as_bytes())
        .with_context(|| format!("invalid method {}", prepared.method))?;
    let mut builder = client
        .request(method, &prepared.url)
        .timeout(prepared.timeout.unwrap_or(default_timeout));
    for (name, value) in &prepared.headers {
        builder = builder.header(name, value);
    }
    if let Some(body) = &prepared.body {
        builder = builder.body(body.clone());
    }
    let response = builder.send().await.map_err(describe)?;
    let status = response.status();
    let version = version_text(response.version());
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(n, v)| {
            (
                n.to_string(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let content_type = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let bytes = response.bytes().await.map_err(describe)?.to_vec();
    let binary = is_binary(&content_type, &bytes);
    let kept = &bytes[..bytes.len().min(MAX_KEPT_BODY)];
    let body = if binary {
        String::new()
    } else {
        decode(&content_type, kept)
    };
    Ok((
        HttpResponse {
            status: status.as_u16(),
            reason: status.canonical_reason().unwrap_or_default().to_string(),
            version,
            headers,
            body,
            binary,
            size: bytes.len() as u64,
            content_type,
            saved_to: None,
        },
        bytes,
    ))
}

/// An error with its causes, without reqwest's URL noise repeated.
fn describe(err: reqwest::Error) -> anyhow::Error {
    let mut message = if err.is_timeout() {
        "the request timed out".to_string()
    } else if err.is_connect() {
        "could not connect".to_string()
    } else {
        err.to_string()
    };
    let mut source = std::error::Error::source(&err);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !message.contains(&text) {
            message.push_str(": ");
            message.push_str(&text);
        }
        source = cause.source();
    }
    anyhow!(message)
}

impl HttpService for HttpClientService {
    fn requests(&self, text: &str) -> Vec<HttpRequestSummary> {
        parse::parse(text)
            .requests
            .into_iter()
            .map(|r| HttpRequestSummary {
                line: r.line,
                method: r.method,
                url: r.url,
                name: r.name.or(r.title),
            })
            .collect()
    }

    fn environments(&self, file: &Path) -> Vec<String> {
        vars::environments(&vars::env_dirs(file, self.options.root.as_deref()))
    }

    fn send(
        &self,
        file: &Path,
        text: String,
        line: u32,
        environment: Option<String>,
    ) -> BoxFuture<'static, Result<HttpExchange>> {
        let file = file.to_path_buf();
        let options = self.options.clone();
        let state = self.state.clone();
        let clients = self.clients.clone();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        // Make sure the history is read before an exchange is added to it.
        let _ = self.history_loaded();
        Box::pin(async move {
            let responses = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .responses
                .clone();
            let (prepared, name) = prepare(
                &file,
                &text,
                line,
                environment.as_deref(),
                &options,
                &responses,
            )?;
            let client = client(&clients, prepared.redirects, prepared.cookies)?;
            let request = SentRequest {
                method: prepared.method.clone(),
                url: prepared.url.clone(),
                headers: prepared.headers.clone(),
                body: shown_body(&prepared.body),
            };
            let started = Instant::now();
            let timeout = options.timeout;
            let output = prepared.output.clone();
            let unresolved = prepared.unresolved.clone();
            let result =
                ferro_runtime::run(async move { perform(client, &prepared, timeout).await })
                    .await
                    .and_then(|r| r);
            let elapsed_ms = started.elapsed().as_millis() as u64;
            let response = match result {
                Ok((mut response, bytes)) => {
                    if let Some((path, overwrite)) = output {
                        let path = if overwrite { path } else { free_path(&path) };
                        if let Some(dir) = path.parent() {
                            let _ = fs::create_dir_all(dir);
                        }
                        match fs::write(&path, &bytes) {
                            Ok(()) => response.saved_to = Some(path),
                            Err(err) => tracing::warn!("cannot save the response: {err}"),
                        }
                    }
                    Ok(response)
                }
                Err(err) => Err(format!("{err:#}")),
            };
            let exchange = HttpExchange {
                id,
                file,
                line,
                name: name.clone(),
                environment,
                request,
                response,
                elapsed_ms,
                timestamp: now_secs(),
                unresolved,
            };
            {
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                if let (Some(name), Ok(response)) = (&name, &exchange.response) {
                    state.responses.insert(
                        name.clone(),
                        NamedResponse {
                            headers: response.headers.clone(),
                            body: response.body.clone(),
                        },
                    );
                }
                let history = state.history.get_or_insert_with(Vec::new);
                history.insert(0, exchange.clone());
                history.truncate(options.history_limit);
                if let Some(path) = &options.history_file
                    && let Err(err) = history::save(path, history)
                {
                    tracing::warn!("cannot save the HTTP history: {err:#}");
                }
            }
            Ok(exchange)
        })
    }

    fn history(&self) -> Vec<HttpExchange> {
        self.history_loaded()
    }

    fn clear_history(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.history = Some(Vec::new());
        if let Some(path) = &self.options.history_file {
            let _ = fs::remove_file(path);
        }
    }
}
