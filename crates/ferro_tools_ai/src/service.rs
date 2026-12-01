//! [`AiToolsService`]: the project's [`AiService`].

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, anyhow};
use ferro_services::{AiEvent, AiLogEntry, AiRequest, AiRequestPreview, AiService, AiStatus};
use futures::FutureExt as _;

use crate::{
    exclude::Exclusions,
    options::{AiOptions, Credentials, KeySource, Provider, resolve_key},
    provider::{self, HttpCall, StreamDecoder},
};

/// Requests the log keeps.
pub const LOG_LIMIT: usize = 100;

/// The configuration every window's assistant shares: `[ai]`, the API key
/// and the saved keys. Settings changes go through [`AiConfig::configure`].
pub struct AiConfig {
    options: RwLock<AiOptions>,
    credentials: Credentials,
    /// The resolved key and where it came from.
    key: RwLock<Option<(String, KeySource)>>,
}

impl AiConfig {
    /// Nothing is read while the assistant is off: the key is looked up
    /// when it is turned on.
    pub fn new(options: AiOptions, credentials: Credentials) -> Arc<Self> {
        let key = lookup_key(&options, &credentials);
        Arc::new(Self {
            options: RwLock::new(options),
            credentials,
            key: RwLock::new(key),
        })
    }

    pub fn options(&self) -> AiOptions {
        self.options
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Apply new settings (and look for the key again).
    pub fn configure(&self, options: AiOptions) {
        let key = lookup_key(&options, &self.credentials);
        *self.options.write().unwrap_or_else(|e| e.into_inner()) = options;
        *self.key.write().unwrap_or_else(|e| e.into_inner()) = key;
    }

    /// Save (or forget) the key of `provider` from Settings.
    pub fn save_key(&self, provider: Provider, key: Option<&str>) -> Result<()> {
        self.credentials.set(provider, key)?;
        self.configure(self.options());
        Ok(())
    }

    /// Where the key comes from, if there is one.
    pub fn key_source(&self) -> Option<KeySource> {
        self.key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, source)| source.clone())
    }

    fn key(&self) -> Option<String> {
        self.key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(key, _)| key.clone())
    }

    pub fn status(&self) -> AiStatus {
        let options = self.options();
        if !options.enabled {
            return AiStatus::Disabled;
        }
        let Some(model) = options.model() else {
            return AiStatus::NotConfigured(format!(
                "choose a model for {}",
                options.provider.display_name()
            ));
        };
        let needs_key = match options.provider {
            Provider::Anthropic => true,
            Provider::OpenAi => options.is_default_server(),
            Provider::Ollama => false,
        };
        if needs_key && self.key().is_none() {
            let env = options.key_env().unwrap_or_default();
            return AiStatus::NotConfigured(format!(
                "no API key: set {env} or save a key in Settings › AI Assistant"
            ));
        }
        AiStatus::Ready {
            provider: options.provider.display_name().to_string(),
            model,
        }
    }
}

fn lookup_key(options: &AiOptions, credentials: &Credentials) -> Option<(String, KeySource)> {
    if options.enabled {
        resolve_key(options, credentials)
    } else {
        None
    }
}

/// The AI Assistant of one project.
pub struct AiToolsService {
    config: Arc<AiConfig>,
    root: Option<PathBuf>,
    /// Built when the exclusion patterns change.
    exclusions: Mutex<Option<Arc<Exclusions>>>,
    client: OnceLock<reqwest::Client>,
    log: Arc<Mutex<Vec<AiLogEntry>>>,
    next_id: AtomicU64,
}

impl AiToolsService {
    pub fn new(config: Arc<AiConfig>, root: Option<PathBuf>) -> Self {
        Self {
            config,
            root,
            exclusions: Mutex::new(None),
            client: OnceLock::new(),
            log: Default::default(),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn config(&self) -> &Arc<AiConfig> {
        &self.config
    }

    /// Whether nothing has happened: no client built (so no runtime), no
    /// request sent, no exclusions read (the Definition of Done checks).
    pub fn is_idle(&self) -> bool {
        self.client.get().is_none()
            && self
                .log
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
            && self
                .exclusions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
    }

    fn exclusions(&self) -> Arc<Exclusions> {
        let patterns = self.config.options().exclude;
        let mut cached = self.exclusions.lock().unwrap_or_else(|e| e.into_inner());
        match &*cached {
            Some(ex) if ex.patterns() == patterns.as_slice() => ex.clone(),
            _ => {
                let ex = Arc::new(Exclusions::new(self.root.clone(), &patterns));
                *cached = Some(ex.clone());
                ex
            }
        }
    }

    fn call(&self, request: &AiRequest) -> Result<HttpCall> {
        let options = self.config.options();
        provider::build(&options, self.config.key().as_deref(), request)
    }

    fn client(&self) -> Result<reqwest::Client> {
        if let Some(client) = self.client.get() {
            return Ok(client.clone());
        }
        static CRYPTO: OnceLock<()> = OnceLock::new();
        CRYPTO.get_or_init(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
        let timeout = self.config.options().timeout;
        let client = reqwest::Client::builder()
            .connect_timeout(timeout.min(Duration::from_secs(30)))
            .read_timeout(timeout)
            .user_agent(concat!("FerroIDE/", env!("CARGO_PKG_VERSION")))
            .build()
            .context("cannot create the HTTP client")?;
        Ok(self.client.get_or_init(|| client).clone())
    }

    fn log_request(&self, request: &AiRequest, preview: AiRequestPreview) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or_default();
        let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        log.push(AiLogEntry {
            id,
            timestamp,
            feature: request.feature,
            request: preview,
            outcome: None,
        });
        if log.len() > LOG_LIMIT {
            let excess = log.len() - LOG_LIMIT;
            log.drain(..excess);
        }
        id
    }

    /// Check that `request` may be sent: enabled, configured, nothing
    /// excluded in it.
    fn check(&self, request: &AiRequest) -> Result<()> {
        match self.config.status() {
            AiStatus::Ready { .. } => {}
            AiStatus::Disabled => return Err(anyhow!("the AI Assistant is disabled")),
            AiStatus::NotConfigured(why) => {
                return Err(anyhow!("the AI Assistant is not set up: {why}"));
            }
        }
        if let Some(item) = request
            .context
            .iter()
            .find(|c| c.path.as_deref().is_some_and(|p| self.is_excluded(p)))
        {
            return Err(anyhow!(
                "{} is excluded from the AI Assistant ([ai] exclude, .aiignore)",
                item.label
            ));
        }
        Ok(())
    }
}

fn set_outcome(log: &Mutex<Vec<AiLogEntry>>, id: u64, outcome: std::result::Result<usize, String>) {
    let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = log.iter_mut().find(|e| e.id == id) {
        entry.outcome = Some(outcome);
    }
}

/// Send `call` and forward its answer to `tx` until it ends, fails or the
/// receiver is dropped. Returns the characters received.
async fn stream(
    client: reqwest::Client,
    call: HttpCall,
    tx: &async_channel::Sender<AiEvent>,
) -> std::result::Result<usize, String> {
    let mut builder = client.post(&call.url);
    for (name, value) in &call.headers {
        builder = builder.header(name, value);
    }
    let response = builder
        .body(call.body.to_string())
        .send()
        .await
        .map_err(|e| describe(&e))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(provider::error_message(status.as_u16(), &body));
    }
    let mut response = response;
    let mut decoder = StreamDecoder::new(call.provider);
    let mut received = 0;
    loop {
        let chunk = response.chunk().await.map_err(|e| describe(&e))?;
        let events = match &chunk {
            Some(bytes) => decoder.feed(bytes),
            None => decoder.finish(),
        };
        for event in events {
            match &event {
                AiEvent::Text(text) => received += text.chars().count(),
                AiEvent::Error(err) => {
                    let _ = tx.send(event.clone()).await;
                    return Err(err.clone());
                }
                AiEvent::Done(_) => {}
            }
            if tx.send(event).await.is_err() {
                return Err("cancelled".into());
            }
        }
        if decoder.is_done() || chunk.is_none() {
            return Ok(received);
        }
    }
}

fn describe(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "the server did not answer in time ([ai] timeout_secs)".into()
    } else if err.is_connect() {
        format!("cannot connect to the server: {err}")
    } else {
        err.to_string()
    }
}

/// Resolves when the receiver of `tx` is gone.
async fn receiver_dropped(tx: async_channel::Sender<AiEvent>) {
    while !tx.is_closed() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

impl AiService for AiToolsService {
    fn status(&self) -> AiStatus {
        self.config.status()
    }

    fn inline_completion_enabled(&self) -> bool {
        let options = self.config.options();
        options.enabled && options.inline_completion
    }

    fn inline_delay(&self) -> Duration {
        self.config.options().inline_delay
    }

    fn confirm_before_sending(&self) -> bool {
        self.config.options().confirm_before_sending
    }

    fn is_excluded(&self, path: &Path) -> bool {
        self.exclusions().is_excluded(path)
    }

    fn preview(&self, request: &AiRequest) -> ferro_services::Result<AiRequestPreview> {
        Ok(self.call(request)?.preview(&request.context))
    }

    fn send(&self, request: AiRequest) -> async_channel::Receiver<AiEvent> {
        let (tx, rx) = async_channel::unbounded();
        let call = self.check(&request).and_then(|()| self.call(&request));
        let call = match call {
            Ok(call) => call,
            Err(err) => {
                let _ = tx.try_send(AiEvent::Error(format!("{err:#}")));
                return rx;
            }
        };
        let client = match self.client() {
            Ok(client) => client,
            Err(err) => {
                let _ = tx.try_send(AiEvent::Error(format!("{err:#}")));
                return rx;
            }
        };
        let id = self.log_request(&request, call.preview(&request.context));
        let log = self.log.clone();
        // Detached: it ends with the answer, or soon after the receiver is
        // dropped (which also closes the connection).
        ferro_runtime::handle().spawn(async move {
            let watch = receiver_dropped(tx.clone()).fuse();
            let work = stream(client, call, &tx).fuse();
            futures::pin_mut!(watch, work);
            let outcome = futures::select! {
                outcome = work => outcome,
                () = watch => Err("cancelled".to_string()),
            };
            if let Err(err) = &outcome
                && err != "cancelled"
                && !tx.is_closed()
            {
                // Errors from the stream were sent already; others now.
                let _ = tx.try_send(AiEvent::Error(err.clone()));
            }
            set_outcome(&log, id, outcome);
        });
        rx
    }

    fn log(&self) -> Vec<AiLogEntry> {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn clear_log(&self) {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
mod tests {
    use ferro_services::{AiContextItem, AiFeature, AiMessage, collect_answer};

    use super::*;

    fn service(options: AiOptions) -> AiToolsService {
        AiToolsService::new(
            AiConfig::new(options, Credentials::new(None)),
            Some(PathBuf::from("/p")),
        )
    }

    #[test]
    fn status_follows_the_options() {
        let s = service(AiOptions::default());
        assert_eq!(s.status(), AiStatus::Disabled);
        assert!(!s.inline_completion_enabled());

        let s = service(AiOptions {
            enabled: true,
            provider: Provider::Ollama,
            ..Default::default()
        });
        assert!(matches!(s.status(), AiStatus::NotConfigured(_)));
        s.config().configure(AiOptions {
            enabled: true,
            provider: Provider::Ollama,
            model: "llama".into(),
            ..Default::default()
        });
        assert_eq!(
            s.status(),
            AiStatus::Ready {
                provider: "Ollama".into(),
                model: "llama".into()
            }
        );
        assert!(s.inline_completion_enabled());
        assert!(s.is_idle());
    }

    #[test]
    fn disabled_and_excluded_requests_are_refused_without_network() {
        let s = service(AiOptions::default());
        let request = AiRequest::new(AiFeature::Chat, "", vec![AiMessage::user("hi")]);
        let err = smol::block_on(collect_answer(s.send(request.clone()))).unwrap_err();
        assert!(err.to_string().contains("disabled"));

        let s = service(AiOptions {
            enabled: true,
            provider: Provider::Ollama,
            model: "llama".into(),
            exclude: vec![".env".into()],
            ..Default::default()
        });
        let mut secret = request;
        secret.context.push(AiContextItem {
            label: ".env".into(),
            path: Some(PathBuf::from("/p/.env")),
            chars: 3,
        });
        let err = smol::block_on(collect_answer(s.send(secret))).unwrap_err();
        assert!(err.to_string().contains("excluded"), "{err}");
        assert!(s.log().is_empty(), "nothing was sent");
        assert!(s.client.get().is_none(), "no client, no runtime");
    }
}
