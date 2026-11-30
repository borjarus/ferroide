//! The WebAssembly host: components on wasmtime (the LTS line, shared with
//! tree-sitter), one worker thread per loaded extension.
//!
//! Isolation (ADR-005):
//! - **Sandbox.** WASI without files, environment, arguments or sockets;
//!   the host functions of [`crate::host`] check the extension's approved
//!   permissions.
//! - **Memory.** A store may grow its memories to [`Limits::memory`]; a
//!   failed growth traps.
//! - **Time.** Every call has a deadline ([`Limits::call_time`]): an epoch
//!   ticker interrupts the guest when it passes, so an endless loop traps.
//! - **Crashes.** A trap (a panic in the extension, the memory or time
//!   limit) throws the instance away; the next call loads it again. After
//!   [`MAX_FAILURES`] failures within [`FAILURE_WINDOW`] the extension is
//!   disabled until re-enabled. The IDE only ever sees a [`CallError`].
//! - **Laziness.** Nothing is compiled or instantiated until the first call.

use std::{
    collections::VecDeque,
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, OnceLock,
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use wasmtime::{
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap,
    component::{Component, Linker, ResourceTable},
};
use wasmtime_wasi::{
    WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
    p2::pipe::{MemoryOutputPipe, SinkOutputStream},
};

use crate::host::HostEnv;

wasmtime::component::bindgen!({
    world: "extension",
    path: "../ferro_extension_api/wit",
    additional_derives: [PartialEq],
});

pub use ferro::extension::types::{Level, Location, PanelItem, ProcessOutput};

/// How often the epoch ticker advances.
const TICK: Duration = Duration::from_millis(10);
/// Failures that disable an extension…
pub const MAX_FAILURES: usize = 3;
/// …within this window.
pub const FAILURE_WINDOW: Duration = Duration::from_secs(5 * 60);
/// What the extension's stderr (panic messages) may hold.
const STDERR_CAPACITY: usize = 256 * 1024;

/// Per-call resource limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The most linear memory (all memories together) a store may have.
    pub memory: usize,
    /// How long one call may run inside the extension.
    pub call_time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory: 64 << 20,
            call_time: Duration::from_secs(5),
        }
    }
}

/// Why a call into an extension did not return a value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    /// The extension returned an error itself.
    #[error("{0}")]
    Failed(String),
    #[error("the component could not be loaded: {0}")]
    Load(String),
    #[error("the call took longer than {0:?} and was stopped")]
    Timeout(Duration),
    #[error("the extension ran out of memory (limit {} MiB)", .0 >> 20)]
    OutOfMemory(usize),
    #[error("the extension crashed: {0}")]
    Crashed(String),
    #[error("disabled after repeated failures: {0}")]
    Disabled(String),
}

impl CallError {
    /// Whether the extension misbehaved (as opposed to reporting an error).
    pub fn is_fault(&self) -> bool {
        !matches!(self, CallError::Failed(_) | CallError::Disabled(_))
    }
}

/// The shared wasmtime engine and the epoch ticker.
fn engine() -> Result<&'static Engine, String> {
    static ENGINE: LazyLock<Result<Engine, String>> = LazyLock::new(|| {
        let mut config = Config::new();
        config.wasm_component_model(true);
        config.epoch_interruption(true);
        config.max_wasm_stack(1 << 20);
        let engine = Engine::new(&config).map_err(|e| format!("{e:#}"))?;
        let ticker = engine.weak();
        std::thread::Builder::new()
            .name("ferro-ext-epoch".into())
            .spawn(move || {
                while let Some(engine) = ticker.upgrade() {
                    engine.increment_epoch();
                    drop(engine);
                    std::thread::sleep(TICK);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(engine)
    });
    ENGINE.as_ref().map_err(Clone::clone)
}

fn linker() -> Result<&'static Linker<HostState>, String> {
    static LINKER: LazyLock<Result<Linker<HostState>, String>> = LazyLock::new(|| {
        let engine = engine()?;
        let mut linker = Linker::new(engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker).map_err(|e| format!("{e:#}"))?;
        Extension::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)
            .map_err(|e| format!("{e:#}"))?;
        Ok(linker)
    });
    LINKER.as_ref().map_err(Clone::clone)
}

/// The store's data: WASI and the host environment.
pub struct HostState {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
    pub(crate) env: Arc<HostEnv>,
    /// The project root of the current call.
    pub(crate) root: Option<PathBuf>,
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// Where the component comes from.
#[derive(Debug, Clone)]
pub enum WasmSource {
    File(PathBuf),
    Bytes(Arc<[u8]>),
}

struct Shared {
    id: String,
    source: WasmSource,
    env: Arc<HostEnv>,
    limits: Limits,
    component: OnceLock<Result<Component, String>>,
    failures: Mutex<VecDeque<Instant>>,
    disabled: Mutex<Option<String>>,
    last_error: Mutex<Option<String>>,
}

type Job = Box<dyn FnOnce(&mut Worker) + Send>;

/// One extension's component: loaded on first call, on its own thread.
pub struct WasmExtension {
    shared: Arc<Shared>,
    worker: Mutex<Option<mpsc::Sender<Job>>>,
}

impl std::fmt::Debug for WasmExtension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmExtension")
            .field("id", &self.shared.id)
            .finish_non_exhaustive()
    }
}

struct Loaded {
    store: Store<HostState>,
    bindings: Extension,
    stderr: MemoryOutputPipe,
}

struct Worker {
    shared: Arc<Shared>,
    loaded: Option<Loaded>,
}

impl WasmExtension {
    pub fn new(id: &str, source: WasmSource, env: Arc<HostEnv>, limits: Limits) -> Self {
        Self {
            shared: Arc::new(Shared {
                id: id.to_string(),
                source,
                env,
                limits,
                component: OnceLock::new(),
                failures: Mutex::new(VecDeque::new()),
                disabled: Mutex::new(None),
                last_error: Mutex::new(None),
            }),
            worker: Mutex::new(None),
        }
    }

    pub fn id(&self) -> &str {
        &self.shared.id
    }

    /// Whether the component is compiled and instantiated.
    pub fn is_loaded(&self) -> bool {
        lock(&self.worker).is_some()
    }

    /// Why the extension was disabled, if it was.
    pub fn disabled_reason(&self) -> Option<String> {
        lock(&self.shared.disabled).clone()
    }

    /// The last fault (trap, timeout, memory), for the Extensions page.
    pub fn last_error(&self) -> Option<String> {
        lock(&self.shared.last_error).clone()
    }

    /// Enable again after repeated failures; the next call reloads it.
    pub fn reset(&self) {
        *lock(&self.shared.disabled) = None;
        lock(&self.shared.failures).clear();
        *lock(&self.worker) = None;
    }

    /// Stop the worker; the next call starts it again.
    pub fn unload(&self) {
        *lock(&self.worker) = None;
    }

    pub fn run_action(&self, id: &str, cx: Context) -> Result<Outcome, CallError> {
        let id = id.to_string();
        let root = cx.project_root.clone().map(PathBuf::from);
        self.call(root, move |b, s| b.call_run_action(s, &id, &cx))
    }

    pub fn panel_content(&self, panel: &str, cx: Context) -> Result<PanelContent, CallError> {
        let panel = panel.to_string();
        let root = cx.project_root.clone().map(PathBuf::from);
        self.call(root, move |b, s| b.call_panel_content(s, &panel, &cx))
    }

    pub fn panel_activate(
        &self,
        panel: &str,
        item: &str,
        cx: Context,
    ) -> Result<Outcome, CallError> {
        let (panel, item) = (panel.to_string(), item.to_string());
        let root = cx.project_root.clone().map(PathBuf::from);
        self.call(root, move |b, s| {
            b.call_panel_activate(s, &panel, &item, &cx)
        })
    }

    pub fn language_server_command(&self, server: &str, root: &Path) -> Result<Command, CallError> {
        let server = server.to_string();
        let root_text = root.to_string_lossy().into_owned();
        self.call(Some(root.to_path_buf()), move |b, s| {
            b.call_language_server_command(s, &server, &root_text)
        })
    }

    pub fn debug_adapter_command(&self, adapter: &str, root: &Path) -> Result<Command, CallError> {
        let adapter = adapter.to_string();
        let root_text = root.to_string_lossy().into_owned();
        self.call(Some(root.to_path_buf()), move |b, s| {
            b.call_debug_adapter_command(s, &adapter, &root_text)
        })
    }

    /// Run `f` on the worker thread, loading the component first if needed.
    /// Blocks the caller: call from a background thread.
    fn call<R: Send + 'static>(
        &self,
        root: Option<PathBuf>,
        f: impl FnOnce(&Extension, &mut Store<HostState>) -> wasmtime::Result<Result<R, String>>
        + Send
        + 'static,
    ) -> Result<R, CallError> {
        if let Some(reason) = self.disabled_reason() {
            return Err(CallError::Disabled(reason));
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        let job: Job = Box::new(move |worker: &mut Worker| {
            let result = worker.run(root, f);
            let _ = reply_tx.send(result);
        });
        let sender = {
            let mut slot = lock(&self.worker);
            match &*slot {
                Some(tx) => tx.clone(),
                None => {
                    let tx = spawn_worker(self.shared.clone())
                        .map_err(|e| CallError::Load(e.to_string()))?;
                    *slot = Some(tx.clone());
                    tx
                }
            }
        };
        if sender.send(job).is_err() {
            *lock(&self.worker) = None;
            return Err(self.fault(CallError::Crashed("the extension's worker stopped".into())));
        }
        // Compilation and host calls (a process, a download: at most 30 s
        // each) come on top of the guest's own time.
        let wait = self.shared.limits.call_time + Duration::from_secs(60);
        match reply_rx.recv_timeout(wait) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => {
                if err.is_fault() {
                    Err(self.fault(err))
                } else {
                    Err(err)
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                // The worker is stuck in a host call; abandon it.
                *lock(&self.worker) = None;
                Err(self.fault(CallError::Timeout(wait)))
            }
            Err(RecvTimeoutError::Disconnected) => {
                *lock(&self.worker) = None;
                Err(self.fault(CallError::Crashed("the extension's worker stopped".into())))
            }
        }
    }

    /// Record a fault; disable after too many.
    fn fault(&self, err: CallError) -> CallError {
        tracing::warn!("extension {}: {err}", self.shared.id);
        *lock(&self.shared.last_error) = Some(err.to_string());
        let mut failures = lock(&self.shared.failures);
        let now = Instant::now();
        failures.retain(|t| now.duration_since(*t) < FAILURE_WINDOW);
        failures.push_back(now);
        if failures.len() >= MAX_FAILURES {
            *lock(&self.shared.disabled) = Some(err.to_string());
            *lock(&self.worker) = None;
            tracing::error!(
                "extension {} disabled after {} failures",
                self.shared.id,
                failures.len()
            );
        }
        err
    }
}

fn spawn_worker(shared: Arc<Shared>) -> std::io::Result<mpsc::Sender<Job>> {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name(format!("ferro-ext-{}", shared.id))
        .spawn(move || {
            let mut worker = Worker {
                shared,
                loaded: None,
            };
            while let Ok(job) = rx.recv() {
                let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| job(&mut worker)));
                if outcome.is_err() {
                    // A bug in a host function; the reply sender was dropped,
                    // so the caller sees a crash. Start from scratch.
                    tracing::error!("extension {}: host panic", worker.shared.id);
                    worker.loaded = None;
                }
            }
        })?;
    Ok(tx)
}

impl Worker {
    fn run<R>(
        &mut self,
        root: Option<PathBuf>,
        f: impl FnOnce(&Extension, &mut Store<HostState>) -> wasmtime::Result<Result<R, String>>,
    ) -> Result<R, CallError> {
        if self.loaded.is_none() {
            self.loaded = Some(self.load(root.clone())?);
        }
        let limits = self.shared.limits;
        let loaded = self.loaded.as_mut().expect("loaded above");
        loaded.store.data_mut().root = root;
        loaded.store.set_epoch_deadline(ticks(limits.call_time));
        match f(&loaded.bindings, &mut loaded.store) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(message)) => Err(CallError::Failed(message)),
            Err(trap) => {
                let stderr = String::from_utf8_lossy(&loaded.stderr.contents()).into_owned();
                self.loaded = None;
                Err(classify(&trap, &stderr, limits))
            }
        }
    }

    fn load(&self, root: Option<PathBuf>) -> Result<Loaded, CallError> {
        let started = Instant::now();
        let engine = engine().map_err(CallError::Load)?;
        let component = self
            .shared
            .component
            .get_or_init(|| {
                match &self.shared.source {
                    WasmSource::File(path) => Component::from_file(engine, path),
                    WasmSource::Bytes(bytes) => Component::from_binary(engine, bytes),
                }
                .map_err(|e| format!("{e:#}"))
            })
            .clone()
            .map_err(CallError::Load)?;
        let linker = linker().map_err(CallError::Load)?;
        let stderr = MemoryOutputPipe::new(STDERR_CAPACITY);
        let wasi = WasiCtxBuilder::new()
            .stdout(SinkOutputStream)
            .stderr(stderr.clone())
            .allow_tcp(false)
            .allow_udp(false)
            .allow_ip_name_lookup(false)
            .build();
        let limits = self.shared.limits;
        let mut store = Store::new(
            engine,
            HostState {
                wasi,
                table: ResourceTable::new(),
                limits: StoreLimitsBuilder::new()
                    .memory_size(limits.memory)
                    .trap_on_grow_failure(true)
                    .instances(32)
                    .tables(64)
                    .memories(8)
                    .build(),
                env: self.shared.env.clone(),
                root,
            },
        );
        store.limiter(|s| &mut s.limits);
        store.set_epoch_deadline(ticks(limits.call_time));
        let instantiated = Extension::instantiate(&mut store, &component, linker)
            .and_then(|bindings| bindings.call_activate(&mut store).map(|r| (bindings, r)));
        match instantiated {
            Ok((bindings, Ok(()))) => {
                tracing::info!(
                    "extension {} loaded in {:.0} ms",
                    self.shared.id,
                    started.elapsed().as_secs_f64() * 1000.0
                );
                Ok(Loaded {
                    store,
                    bindings,
                    stderr,
                })
            }
            Ok((_, Err(message))) => Err(CallError::Load(format!("activate: {message}"))),
            Err(trap) => {
                let stderr = String::from_utf8_lossy(&stderr.contents()).into_owned();
                Err(match classify(&trap, &stderr, limits) {
                    CallError::Crashed(message) => CallError::Load(message),
                    other => other,
                })
            }
        }
    }
}

fn ticks(time: Duration) -> u64 {
    (time.as_millis() / TICK.as_millis()).max(1) as u64
}

/// Turn a trap into the user's terms, with the extension's last stderr
/// lines (a Rust panic prints its message there).
fn classify(trap: &wasmtime::Error, stderr: &str, limits: Limits) -> CallError {
    if trap
        .downcast_ref::<Trap>()
        .is_some_and(|code| *code == Trap::Interrupt)
    {
        return CallError::Timeout(limits.call_time);
    }
    let text = format!("{trap:#}");
    if text.contains("memory minimum size")
        || text.contains("forcing trap when growing memory")
        || text.contains("exceeds memory limits")
        || text.contains("growing memory")
    {
        return CallError::OutOfMemory(limits.memory);
    }
    let tail: Vec<&str> = stderr
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let first_line = text.lines().next().unwrap_or(&text).to_string();
    if tail.is_empty() {
        CallError::Crashed(first_line)
    } else {
        CallError::Crashed(format!("{first_line} ({})", tail.join(" / ")))
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// An empty request context.
pub fn empty_context() -> Context {
    Context {
        project_root: None,
        file: None,
        language: None,
        selection: None,
        line: None,
    }
}
