//! [`DapDebugService`]: the project's [`DebugService`] on the Debug
//! Adapter Protocol.
//!
//! **One run at a time.** A run starts from a run configuration: an
//! optional build (Cargo, `dotnet build`) finds the program, the adapter
//! starts, and the root DAP session is initialized. Adapters that spawn
//! child sessions (`startDebugging`, js-debug) get more sessions in the
//! same run; their threads, frames and variables are merged, with ids
//! made unique by the session's index in the high bits.
//!
//! **Threads.** The adapter's reader thread hands events and reverse
//! requests to a *driver* thread per run, which runs them on a local
//! executor: a stop fetches threads and the stack without blocking the
//! next event, and an epoch counter drops fetches overtaken by a
//! `continued`. Queries from the UI (scopes, variables, evaluate) go to
//! the adapter directly and are answered as futures.
//!
//! **Isolation.** An adapter that crashes, hangs or speaks garbage ends
//! the run with an explanation (its exit code and last stderr lines);
//! requests time out; a panic while handling a message ends the run, not
//! the IDE. Stopping terminates the debuggee (`terminate`, then
//! `disconnect`) and kills the adapter's process tree.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, bail};
use ferro_services::{
    Breakpoint, BreakpointStatus, ConsoleEntry, ConsoleKind, DebugEvent, DebugRequest,
    DebugService, DebugState, DebugThread, EvaluateContext, ExceptionBreakpoint, StackFrame,
    StepKind, StopInfo, Variable,
};
use ferro_tasks::process::{Launch, ProcessControl};
use futures::future::BoxFuture;
use serde_json::{Value, json};

use crate::{
    adapters::{self, AdapterInfo, AdapterOverride, ResolveContext},
    launch::{self, Build, LaunchPlan},
    launcher::{AdapterLink, Launcher, ProcessLauncher},
    protocol::{self, Capabilities, decode},
    store::{self, Saved},
    transport::{Connection, DapError, Incoming},
};

/// Console entries kept per run.
const CONSOLE_LIMIT: usize = 20_000;
/// Frames fetched per stack.
const STACK_LEVELS: u32 = 200;

/// Asks for the command of debug adapter `id` in `root` (adapters that
/// extensions contribute); `None` when the provider does not know it.
#[derive(Clone)]
pub struct AdapterProvider(
    #[allow(clippy::type_complexity)]
    pub  Arc<dyn Fn(&str, &Path) -> Option<Result<AdapterOverride, String>> + Send + Sync>,
);

impl std::fmt::Debug for AdapterProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AdapterProvider")
    }
}

#[derive(Debug, Clone)]
pub struct DapOptions {
    pub roots: Vec<PathBuf>,
    /// `<data>/debuggers`: where adapters are installed.
    pub install_dir: Option<PathBuf>,
    /// Breakpoints and watches are kept here between sessions.
    pub state_file: Option<PathBuf>,
    pub overrides: HashMap<String, AdapterOverride>,
    /// Adapters of extensions; the user's overrides win.
    pub provider: Option<AdapterProvider>,
    /// Environment added to every debuggee.
    pub extra_env: Vec<(String, String)>,
    pub request_timeout: Duration,
    /// For `launch` / `attach`, which may wait for a build or a process.
    pub launch_timeout: Duration,
}

impl Default for DapOptions {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            install_dir: None,
            state_file: None,
            overrides: HashMap::new(),
            provider: None,
            extra_env: Vec::new(),
            request_timeout: Duration::from_secs(10),
            launch_timeout: Duration::from_secs(120),
        }
    }
}

pub struct DapDebugService {
    shared: Arc<Shared>,
}

struct Shared {
    options: DapOptions,
    launcher: Arc<dyn Launcher>,
    inner: Mutex<Inner>,
    subscribers: Mutex<Vec<async_channel::Sender<DebugEvent>>>,
}

struct Inner {
    breakpoints: Vec<Breakpoint>,
    muted: bool,
    exceptions: Vec<ExceptionBreakpoint>,
    exception_choices: std::collections::BTreeMap<String, bool>,
    watches: Vec<String>,
    console: VecDeque<ConsoleEntry>,
    run: Option<Run>,
    next_generation: u64,
}

struct Run {
    generation: u64,
    name: String,
    state: DebugState,
    sessions: Vec<Session>,
    threads: Vec<DebugThread>,
    stop: Option<StopInfo>,
    selected: Option<(u64, usize)>,
    /// Bumped by every stop and continue.
    epoch: u64,
    tx: async_channel::Sender<Msg>,
    /// The build, or processes started for `runInTerminal`.
    processes: Vec<Arc<ProcessControl>>,
    /// Run to Cursor's one-shot breakpoint.
    temporary: Option<(PathBuf, u32)>,
    stopping: bool,
    /// Why the run is ending, once [`Driver::shutdown`] started.
    ending: Option<String>,
}

struct Session {
    conn: Arc<Connection>,
    link: Arc<dyn AdapterLink>,
    adapter: &'static AdapterInfo,
    caps: Capabilities,
    request: &'static str,
    configured: bool,
    terminated: bool,
    /// The adapter's breakpoint ids, for `breakpoint` events.
    breakpoint_ids: HashMap<i64, (PathBuf, u32)>,
}

enum Msg {
    Event {
        session: usize,
        event: String,
        body: Value,
    },
    Request {
        session: usize,
        seq: i64,
        command: String,
        arguments: Value,
    },
    Closed {
        session: usize,
    },
    Command(Command),
    Shutdown,
}

enum Command {
    Resume(u64),
    Pause(u64),
    Step(u64, StepKind),
    RunTo(u64),
    Stop,
    SyncBreakpoints(Option<PathBuf>),
    SyncExceptions,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A session-unique id: the session index in the high bits.
fn gid(session: usize, local: i64) -> u64 {
    ((session as u64) << 40) | (local as u64 & 0xFF_FFFF_FFFF)
}

fn split_gid(id: u64) -> (usize, i64) {
    ((id >> 40) as usize, (id & 0xFF_FFFF_FFFF) as i64)
}

/// Paths compare by components (`a/b` = `a\b`), case-insensitively on
/// Windows.
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| -> PathBuf {
        let p: PathBuf = p.components().collect();
        if cfg!(windows) {
            PathBuf::from(p.to_string_lossy().to_lowercase())
        } else {
            p
        }
    };
    norm(a) == norm(b)
}

/// Text without ANSI escape sequences.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            } else if chars.peek() == Some(&']') {
                // OSC: up to BEL or ST.
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            } else {
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

impl DapDebugService {
    pub fn new(options: DapOptions) -> Self {
        Self::with_launcher(options, Arc::new(ProcessLauncher))
    }

    /// [`DapDebugService::new`] with adapters started by `launcher`
    /// (tests run adapters in-process).
    pub fn with_launcher(options: DapOptions, launcher: Arc<dyn Launcher>) -> Self {
        let saved = options
            .state_file
            .as_deref()
            .map(store::load)
            .unwrap_or_default();
        Self {
            shared: Arc::new(Shared {
                launcher,
                inner: Mutex::new(Inner {
                    breakpoints: saved.breakpoints.into_iter().map(Into::into).collect(),
                    muted: saved.muted,
                    exceptions: Vec::new(),
                    exception_choices: saved.exceptions,
                    watches: saved.watches,
                    console: VecDeque::new(),
                    run: None,
                    next_generation: 1,
                }),
                subscribers: Mutex::new(Vec::new()),
                options,
            }),
        }
    }

    /// Install the adapter `id` into the install folder; blocking.
    pub fn install_adapter(&self, id: &str) -> Result<()> {
        let adapter =
            adapters::info(id).with_context(|| format!("unknown debug adapter `{id}`"))?;
        let dir = self
            .shared
            .options
            .install_dir
            .as_deref()
            .context("no folder to install debuggers into")?;
        adapters::install_adapter(adapter, dir)
    }
}

// ---------------------------------------------------------------------------
// Shared state helpers
// ---------------------------------------------------------------------------

impl Shared {
    fn broadcast(&self, event: DebugEvent) {
        lock(&self.subscribers).retain(|tx| tx.try_send(event.clone()).is_ok() || !tx.is_closed());
    }

    fn save(&self) {
        let Some(path) = &self.options.state_file else {
            return;
        };
        let saved = {
            let inner = lock(&self.inner);
            Saved {
                breakpoints: inner.breakpoints.iter().map(Into::into).collect(),
                watches: inner.watches.clone(),
                muted: inner.muted,
                exceptions: inner.exception_choices.clone(),
            }
        };
        store::save(path, &saved);
    }

    fn say(&self, kind: ConsoleKind, text: impl Into<String>) {
        {
            let mut inner = lock(&self.inner);
            push_console(&mut inner.console, ConsoleEntry::new(kind, text));
        }
        self.broadcast(DebugEvent::Output);
    }

    /// Run `f` on the run of `generation`, if it is still the current one.
    fn with_run<T>(&self, generation: u64, f: impl FnOnce(&mut Run) -> T) -> Option<T> {
        let mut inner = lock(&self.inner);
        match inner.run.as_mut() {
            Some(run) if run.generation == generation => Some(f(run)),
            _ => None,
        }
    }

    fn send(&self, command: Command) -> bool {
        let inner = lock(&self.inner);
        match &inner.run {
            Some(run) => run.tx.try_send(Msg::Command(command)).is_ok(),
            None => false,
        }
    }

    fn set_state(&self, generation: u64, state: DebugState) {
        let changed = self
            .with_run(generation, |run| {
                let changed = run.state != state;
                run.state = state;
                changed
            })
            .unwrap_or(false);
        if changed {
            self.broadcast(DebugEvent::StateChanged(state));
        }
    }

    /// End the run of `generation`: kill everything it started, forget
    /// its threads, and explain an abnormal end.
    fn finish(&self, generation: u64, message: Option<String>) {
        let run = {
            let mut inner = lock(&self.inner);
            match &inner.run {
                Some(run) if run.generation == generation => {}
                _ => return,
            }
            let run = inner.run.take();
            let message = message
                .clone()
                .or(run.as_ref().and_then(|r| r.ending.clone()));
            for bp in &mut inner.breakpoints {
                bp.status = BreakpointStatus::Inactive;
            }
            if let Some(message) = &message {
                push_console(
                    &mut inner.console,
                    ConsoleEntry::new(ConsoleKind::Error, message.clone()),
                );
            }
            run
        };
        let Some(run) = run else { return };
        let message = message.or(run.ending.clone());
        let _ = run.tx.try_send(Msg::Shutdown);
        for process in &run.processes {
            process.stop();
        }
        for session in &run.sessions {
            session.conn.close();
            let link = session.link.clone();
            // Killing waits for the process; do not block the caller.
            let _ = std::thread::Builder::new()
                .name("dap-kill".into())
                .spawn(move || link.kill());
        }
        self.broadcast(DebugEvent::BreakpointsChanged);
        self.broadcast(DebugEvent::ThreadsChanged);
        self.broadcast(DebugEvent::FrameSelected);
        self.broadcast(DebugEvent::StateChanged(DebugState::NotStarted));
        self.broadcast(DebugEvent::Ended(message));
    }

    fn connection(&self, session: usize) -> Option<Arc<Connection>> {
        let inner = lock(&self.inner);
        inner
            .run
            .as_ref()?
            .sessions
            .get(session)
            .map(|s| s.conn.clone())
    }

    /// The session and adapter frame id of thread `thread`'s frame
    /// `frame`.
    fn frame_ref(&self, thread: u64, frame: usize) -> Result<(usize, i64, Arc<Connection>)> {
        let inner = lock(&self.inner);
        let run = inner.run.as_ref().context("no debug session")?;
        let t = run
            .threads
            .iter()
            .find(|t| t.id == thread)
            .with_context(|| format!("no thread {thread}"))?;
        if !t.paused {
            bail!("thread {} is running", t.name);
        }
        let f = t
            .frames
            .get(frame)
            .with_context(|| format!("no frame {frame}"))?;
        let (session, local) = split_gid(f.id as u64);
        let conn = run
            .sessions
            .get(session)
            .map(|s| s.conn.clone())
            .context("the session ended")?;
        Ok((session, local, conn))
    }
}

fn push_console(console: &mut VecDeque<ConsoleEntry>, entry: ConsoleEntry) {
    if console.len() == CONSOLE_LIMIT {
        console.pop_front();
    }
    console.push_back(entry);
}

fn variable(session: usize, v: protocol::Variable) -> Variable {
    Variable {
        name: v.name,
        value: v.value,
        type_name: v.type_name.unwrap_or_default(),
        children: Vec::new(),
        reference: if v.variables_reference > 0 {
            gid(session, v.variables_reference)
        } else {
            0
        },
        evaluate_name: v.evaluate_name,
    }
}

/// Adapter frames as the service's, 0-based, with library frames (no
/// source, a missing file, outside the project, or marked subtle by the
/// adapter) flagged.
fn convert_frames(
    roots: &[PathBuf],
    ix: usize,
    frames: Vec<protocol::StackFrame>,
) -> Vec<StackFrame> {
    frames
        .into_iter()
        .map(|f| {
            let path = f
                .source
                .as_ref()
                .and_then(|s| s.path.clone())
                .map(PathBuf::from);
            let deemphasized = f.presentation_hint.as_deref() == Some("subtle")
                || f.source
                    .as_ref()
                    .and_then(|s| s.presentation_hint.as_deref())
                    == Some("deemphasize");
            let outside = path.as_ref().is_none_or(|p| {
                !p.is_file() || (!roots.is_empty() && !roots.iter().any(|r| p.starts_with(r)))
            });
            StackFrame {
                id: gid(ix, f.id) as i64,
                name: f.name,
                path,
                line: f.line.saturating_sub(1),
                column: f.column.saturating_sub(1),
                is_library: deemphasized || outside,
            }
        })
        .collect()
}

fn map_err(err: DapError) -> anyhow::Error {
    anyhow!(err)
}

// ---------------------------------------------------------------------------
// The run driver
// ---------------------------------------------------------------------------

/// Owned by the driver thread of one run.
struct Driver {
    shared: Arc<Shared>,
    generation: u64,
    tx: async_channel::Sender<Msg>,
    executor: Rc<smol::LocalExecutor<'static>>,
    plan_cwd: PathBuf,
}

impl Driver {
    fn timeout(&self) -> Duration {
        self.shared.options.request_timeout
    }

    fn session(&self, ix: usize) -> Option<(Arc<Connection>, Capabilities, &'static str)> {
        let inner = lock(&self.shared.inner);
        let run = inner
            .run
            .as_ref()
            .filter(|r| r.generation == self.generation)?;
        let s = run.sessions.get(ix)?;
        Some((s.conn.clone(), s.caps.clone(), s.request))
    }

    fn live_sessions(&self) -> Vec<usize> {
        let inner = lock(&self.shared.inner);
        inner
            .run
            .as_ref()
            .filter(|r| r.generation == self.generation)
            .map(|r| {
                r.sessions
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.configured && !s.terminated)
                    .map(|(i, _)| i)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn spawn(&self, future: impl Future<Output = ()> + 'static) {
        self.executor.spawn(future).detach();
    }

    /// Start an adapter connection as session `ix` and run it through
    /// `initialize` and `launch` / `attach`.
    async fn start_session(
        self: Rc<Self>,
        conn: Arc<Connection>,
        request: &'static str,
        arguments: Value,
    ) -> Result<()> {
        let ix = {
            let inner = lock(&self.shared.inner);
            let run = inner
                .run
                .as_ref()
                .filter(|r| r.generation == self.generation)
                .context("the run ended")?;
            run.sessions
                .iter()
                .position(|s| Arc::ptr_eq(&s.conn, &conn))
                .context("unknown session")?
        };
        let adapter = {
            let inner = lock(&self.shared.inner);
            inner.run.as_ref().map(|r| r.sessions[ix].adapter)
        }
        .context("the run ended")?;
        let initialize = json!({
            "clientID": "ferroide",
            "clientName": "FerroIDE",
            "adapterID": adapter.dap_type,
            "locale": "en",
            "linesStartAt1": true,
            "columnsStartAt1": true,
            "pathFormat": "path",
            "supportsVariableType": true,
            "supportsVariablePaging": false,
            "supportsRunInTerminalRequest": true,
            "supportsStartDebuggingRequest": true,
            "supportsProgressReporting": false,
            "supportsInvalidatedEvent": true,
            "supportsMemoryReferences": false,
            "supportsArgsCanBeInterpretedByShell": false,
        });
        let caps: Capabilities = decode(
            conn.request("initialize", initialize, self.timeout())
                .await
                .map_err(|e| anyhow!("the debugger did not initialize: {e}"))?,
        );
        let filters = caps.exception_breakpoint_filters.clone();
        {
            let mut inner = lock(&self.shared.inner);
            let choices = inner.exception_choices.clone();
            if let Some(run) = inner
                .run
                .as_mut()
                .filter(|r| r.generation == self.generation)
                && let Some(s) = run.sessions.get_mut(ix)
            {
                s.caps = caps;
                s.request = request;
            }
            if ix == 0 || !filters.is_empty() {
                inner.exceptions = filters
                    .iter()
                    .map(|f| ExceptionBreakpoint {
                        id: f.filter.clone(),
                        label: f.label.clone(),
                        description: f.description.clone(),
                        enabled: choices.get(&f.filter).copied().unwrap_or(f.default),
                    })
                    .collect();
            }
        }
        self.shared.broadcast(DebugEvent::BreakpointsChanged);
        // The answer to `launch` may only come after `configurationDone`,
        // which follows the `initialized` event: do not wait for it here
        // before handling events.
        let answer = conn
            .request(request, arguments, self.shared.options.launch_timeout)
            .await;
        match answer {
            Ok(_) => {
                if lock(&self.shared.inner).run.as_ref().is_some_and(|r| {
                    r.generation == self.generation && r.state == DebugState::Starting
                }) {
                    self.shared.set_state(self.generation, DebugState::Running);
                }
                Ok(())
            }
            Err(err) => bail!("the debugger could not {request}: {err}"),
        }
    }

    /// After `initialized`: breakpoints, exception filters, then
    /// `configurationDone`.
    async fn configure(self: Rc<Self>, ix: usize) {
        let Some((conn, caps, _)) = self.session(ix) else {
            return;
        };
        self.shared.with_run(self.generation, |run| {
            if let Some(s) = run.sessions.get_mut(ix) {
                s.configured = true;
            }
        });
        let files: Vec<PathBuf> = {
            let inner = lock(&self.shared.inner);
            let mut files: Vec<PathBuf> = Vec::new();
            let temporary = inner
                .run
                .as_ref()
                .and_then(|r| r.temporary.as_ref())
                .map(|(p, _)| p.clone());
            for path in inner
                .breakpoints
                .iter()
                .map(|b| b.path.clone())
                .chain(temporary)
            {
                if !files.iter().any(|f| same_path(f, &path)) {
                    files.push(path);
                }
            }
            files
        };
        for file in files {
            self.sync_file(ix, &file).await;
        }
        self.sync_exceptions(ix).await;
        if caps.supports_configuration_done_request
            && let Err(err) = conn
                .request("configurationDone", Value::Null, self.timeout())
                .await
        {
            self.shared.say(
                ConsoleKind::Error,
                format!("configurationDone failed: {err}"),
            );
        }
    }

    async fn sync_exceptions(&self, ix: usize) {
        let Some((conn, caps, _)) = self.session(ix) else {
            return;
        };
        if caps.exception_breakpoint_filters.is_empty() {
            return;
        }
        let filters: Vec<String> = {
            let inner = lock(&self.shared.inner);
            inner
                .exceptions
                .iter()
                .filter(|e| e.enabled && !inner.muted)
                .map(|e| e.id.clone())
                .collect()
        };
        if let Err(err) = conn
            .request(
                "setExceptionBreakpoints",
                json!({ "filters": filters }),
                self.timeout(),
            )
            .await
        {
            tracing::debug!("setExceptionBreakpoints: {err}");
        }
    }

    /// Send the breakpoints of `path` to session `ix` and record what the
    /// adapter made of them.
    async fn sync_file(&self, ix: usize, path: &Path) {
        let Some((conn, caps, _)) = self.session(ix) else {
            return;
        };
        let (lines, payload): (Vec<u32>, Vec<Value>) = {
            let inner = lock(&self.shared.inner);
            let mut lines = Vec::new();
            let mut payload = Vec::new();
            if !inner.muted {
                for bp in inner
                    .breakpoints
                    .iter()
                    .filter(|b| b.enabled && same_path(&b.path, path))
                {
                    let mut entry = json!({ "line": bp.line + 1 });
                    if let Some(c) = bp.condition.as_deref().filter(|c| !c.trim().is_empty()) {
                        entry["condition"] = json!(c);
                    }
                    if let Some(c) = bp.hit_condition.as_deref().filter(|c| !c.trim().is_empty())
                        && caps.supports_hit_conditional_breakpoints
                    {
                        entry["hitCondition"] = json!(c);
                    }
                    if let Some(m) = bp.log_message.as_deref().filter(|m| !m.is_empty()) {
                        entry["logMessage"] = json!(m);
                    }
                    lines.push(bp.line);
                    payload.push(entry);
                }
            }
            if let Some((tp, tl)) = inner.run.as_ref().and_then(|r| r.temporary.clone())
                && same_path(&tp, path)
                && !lines.contains(&tl)
            {
                lines.push(tl);
                payload.push(json!({ "line": tl + 1 }));
            }
            (lines, payload)
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let answer = conn
            .request(
                "setBreakpoints",
                json!({
                    "source": { "name": name, "path": path.to_string_lossy() },
                    "breakpoints": payload,
                    "lines": lines.iter().map(|l| l + 1).collect::<Vec<_>>(),
                    "sourceModified": false,
                }),
                self.timeout(),
            )
            .await;
        let result: protocol::SetBreakpointsResponse = match answer {
            Ok(body) => decode(body),
            Err(err) => {
                tracing::debug!("setBreakpoints {}: {err}", path.display());
                return;
            }
        };
        {
            let mut inner = lock(&self.shared.inner);
            let mut ids: Vec<(i64, (PathBuf, u32))> = Vec::new();
            for (line, answer) in lines.iter().zip(result.breakpoints) {
                if let Some(id) = answer.id {
                    ids.push((id, (path.to_path_buf(), *line)));
                }
                if let Some(bp) = inner
                    .breakpoints
                    .iter_mut()
                    .find(|b| b.line == *line && same_path(&b.path, path))
                {
                    bp.status = if answer.verified {
                        BreakpointStatus::Verified
                    } else {
                        BreakpointStatus::Unverified(answer.message)
                    };
                }
            }
            for bp in inner
                .breakpoints
                .iter_mut()
                .filter(|b| same_path(&b.path, path) && !lines.contains(&b.line))
            {
                bp.status = BreakpointStatus::Inactive;
            }
            if let Some(run) = inner
                .run
                .as_mut()
                .filter(|r| r.generation == self.generation)
                && let Some(s) = run.sessions.get_mut(ix)
            {
                s.breakpoint_ids.retain(|_, (p, _)| !same_path(p, path));
                s.breakpoint_ids.extend(ids);
            }
        }
        self.shared.broadcast(DebugEvent::BreakpointsChanged);
    }

    fn frames_from(&self, ix: usize, frames: Vec<protocol::StackFrame>) -> Vec<StackFrame> {
        convert_frames(&self.shared.options.roots, ix, frames)
    }

    /// Re-read the thread list of session `ix`, keeping known frames.
    async fn refresh_threads(&self, ix: usize) {
        let Some((conn, _, _)) = self.session(ix) else {
            return;
        };
        let Ok(body) = conn.request("threads", Value::Null, self.timeout()).await else {
            return;
        };
        let threads: protocol::ThreadsResponse = decode(body);
        self.shared.with_run(self.generation, |run| {
            let paused = run.state == DebugState::Paused;
            let previous = std::mem::take(&mut run.threads);
            let mut list: Vec<DebugThread> = previous
                .iter()
                .filter(|t| split_gid(t.id).0 != ix)
                .cloned()
                .collect();
            for t in threads.threads {
                let id = gid(ix, t.id);
                let old = previous.iter().find(|p| p.id == id);
                list.push(DebugThread {
                    id,
                    name: t.name,
                    paused: old.map(|o| o.paused).unwrap_or(paused),
                    frames: old.map(|o| o.frames.clone()).unwrap_or_default(),
                });
            }
            run.threads = list;
        });
        self.shared.broadcast(DebugEvent::ThreadsChanged);
    }

    async fn fetch_stack(&self, ix: usize, thread: i64) -> Result<Vec<StackFrame>> {
        let (conn, _, _) = self.session(ix).context("the session ended")?;
        let body = conn
            .request(
                "stackTrace",
                json!({ "threadId": thread, "startFrame": 0, "levels": STACK_LEVELS }),
                self.timeout(),
            )
            .await
            .map_err(map_err)?;
        let trace: protocol::StackTraceResponse = decode(body);
        Ok(self.frames_from(ix, trace.stack_frames))
    }

    async fn on_stopped(self: Rc<Self>, ix: usize, stopped: protocol::StoppedEvent, epoch: u64) {
        // Threads first (the stopped one may be new), then its stack.
        let Some((conn, _, _)) = self.session(ix) else {
            return;
        };
        let threads: protocol::ThreadsResponse =
            match conn.request("threads", Value::Null, self.timeout()).await {
                Ok(body) => decode(body),
                Err(err) => {
                    tracing::debug!("threads: {err}");
                    protocol::ThreadsResponse::default()
                }
            };
        let thread = stopped
            .thread_id
            .or_else(|| threads.threads.first().map(|t| t.id));
        let frames = match thread {
            Some(t) => self.fetch_stack(ix, t).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let hit_temporary = {
            let inner = lock(&self.shared.inner);
            inner.run.as_ref().is_some_and(|r| r.temporary.is_some())
        };
        let applied = self.shared.with_run(self.generation, |run| {
            if run.epoch != epoch {
                return false;
            }
            let mut list: Vec<DebugThread> = run
                .threads
                .iter()
                .filter(|t| split_gid(t.id).0 != ix)
                .cloned()
                .collect();
            for t in threads.threads {
                let id = gid(ix, t.id);
                let is_stopped = Some(t.id) == thread;
                list.push(DebugThread {
                    id,
                    name: t.name,
                    paused: stopped.all_threads_stopped || is_stopped,
                    frames: if is_stopped {
                        frames.clone()
                    } else {
                        Vec::new()
                    },
                });
            }
            if let Some(t) = thread
                && !list.iter().any(|x| x.id == gid(ix, t))
            {
                list.push(DebugThread {
                    id: gid(ix, t),
                    name: format!("Thread {t}"),
                    paused: true,
                    frames: frames.clone(),
                });
            }
            run.threads = list;
            run.state = DebugState::Paused;
            run.stop = thread.map(|t| ferro_services::StopInfo {
                thread: gid(ix, t),
                reason: stopped.reason.clone(),
                description: stopped.description.clone().or(stopped.text.clone()),
            });
            // The first frame with source in the project, like IntelliJ.
            run.selected = thread.map(|t| {
                let first = frames.iter().position(|f| !f.is_library).unwrap_or(0);
                (gid(ix, t), first)
            });
            true
        });
        if applied != Some(true) {
            return;
        }
        if stopped.reason == "exception" {
            let text = stopped
                .text
                .clone()
                .or(stopped.description.clone())
                .unwrap_or_else(|| "exception".into());
            self.shared.say(ConsoleKind::Error, text);
        }
        self.shared.broadcast(DebugEvent::ThreadsChanged);
        self.shared
            .broadcast(DebugEvent::StateChanged(DebugState::Paused));
        self.shared.broadcast(DebugEvent::FrameSelected);
        if hit_temporary {
            // Run to Cursor is one-shot.
            let path = self
                .shared
                .with_run(self.generation, |run| run.temporary.take().map(|(p, _)| p))
                .flatten();
            if let Some(path) = path {
                for s in self.live_sessions() {
                    self.sync_file(s, &path).await;
                }
            }
        }
    }

    fn on_continued(&self, ix: usize, all: bool, thread: i64) {
        let changed = self.shared.with_run(self.generation, |run| {
            run.epoch += 1;
            for t in &mut run.threads {
                if all || t.id == gid(ix, thread) {
                    t.paused = false;
                    t.frames.clear();
                }
            }
            if all || run.threads.iter().all(|t| !t.paused) {
                run.state = DebugState::Running;
                run.stop = None;
                run.selected = None;
            }
        });
        if changed.is_some() {
            self.shared.broadcast(DebugEvent::ThreadsChanged);
            self.shared.broadcast(DebugEvent::FrameSelected);
            let state = lock(&self.shared.inner)
                .run
                .as_ref()
                .map(|r| r.state)
                .unwrap_or(DebugState::NotStarted);
            self.shared.broadcast(DebugEvent::StateChanged(state));
        }
    }

    fn handle_event(self: &Rc<Self>, ix: usize, event: &str, body: Value) {
        match event {
            "initialized" => {
                let this = self.clone();
                self.spawn(async move { this.configure(ix).await });
            }
            "stopped" => {
                let stopped: protocol::StoppedEvent = decode(body);
                let epoch = self
                    .shared
                    .with_run(self.generation, |run| {
                        run.epoch += 1;
                        run.epoch
                    })
                    .unwrap_or(0);
                let this = self.clone();
                self.spawn(async move { this.on_stopped(ix, stopped, epoch).await });
            }
            "continued" => {
                let continued: protocol::ContinuedEvent = decode(body);
                self.on_continued(
                    ix,
                    continued.all_threads_continued.unwrap_or(true),
                    continued.thread_id,
                );
            }
            "thread" => {
                let this = self.clone();
                self.spawn(async move { this.refresh_threads(ix).await });
            }
            "output" => {
                let output: protocol::OutputEvent = decode(body);
                let kind = match output.category.as_deref() {
                    Some("stdout") => ConsoleKind::Stdout,
                    Some("stderr") => ConsoleKind::Stderr,
                    Some("telemetry") => return,
                    // `console`, `important`, none.
                    _ => ConsoleKind::Info,
                };
                let text = strip_ansi(&output.output);
                let text = text.strip_suffix('\n').unwrap_or(&text);
                let text = text.strip_suffix('\r').unwrap_or(text);
                {
                    let mut inner = lock(&self.shared.inner);
                    for line in text.split('\n') {
                        push_console(
                            &mut inner.console,
                            ConsoleEntry::new(kind, line.trim_end_matches('\r')),
                        );
                    }
                }
                self.shared.broadcast(DebugEvent::Output);
            }
            "breakpoint" => {
                let event: protocol::BreakpointEvent = decode(body);
                let Some(id) = event.breakpoint.id else {
                    return;
                };
                let changed = {
                    let mut inner = lock(&self.shared.inner);
                    let key = inner
                        .run
                        .as_ref()
                        .and_then(|r| r.sessions.get(ix))
                        .and_then(|s| s.breakpoint_ids.get(&id).cloned());
                    match key.and_then(|(path, line)| {
                        inner
                            .breakpoints
                            .iter_mut()
                            .find(|b| b.line == line && same_path(&b.path, &path))
                    }) {
                        Some(bp) => {
                            bp.status = if event.breakpoint.verified {
                                BreakpointStatus::Verified
                            } else {
                                BreakpointStatus::Unverified(event.breakpoint.message)
                            };
                            true
                        }
                        None => false,
                    }
                };
                if changed {
                    self.shared.broadcast(DebugEvent::BreakpointsChanged);
                }
            }
            "exited" => {
                let exited: protocol::ExitedEvent = decode(body);
                self.shared.say(
                    ConsoleKind::Info,
                    format!("Process finished with exit code {}", exited.exit_code),
                );
            }
            "terminated" => {
                self.shared.with_run(self.generation, |run| {
                    if let Some(s) = run.sessions.get_mut(ix) {
                        s.terminated = true;
                    }
                });
                if ix == 0 {
                    let this = self.clone();
                    self.spawn(async move { this.shutdown(None).await });
                } else {
                    self.shared.with_run(self.generation, |run| {
                        if let Some(s) = run.sessions.get_mut(ix) {
                            s.terminated = true;
                        }
                        run.threads.retain(|t| split_gid(t.id).0 != ix);
                    });
                    self.shared.broadcast(DebugEvent::ThreadsChanged);
                }
            }
            "capabilities" => {
                if let Some(update) = body.get("capabilities") {
                    self.shared.with_run(self.generation, |run| {
                        if let Some(s) = run.sessions.get_mut(ix) {
                            s.caps.merge(update);
                        }
                    });
                }
            }
            "invalidated" => {
                let paused = self.shared.with_run(self.generation, |run| {
                    run.threads
                        .iter()
                        .filter(|t| t.paused && split_gid(t.id).0 == ix)
                        .map(|t| t.id)
                        .collect::<Vec<_>>()
                });
                for thread in paused.unwrap_or_default() {
                    let this = self.clone();
                    self.spawn(async move {
                        let _ = this.load_frames(thread).await;
                    });
                }
            }
            _ => tracing::trace!("ignoring DAP event `{event}`"),
        }
    }

    async fn load_frames(&self, thread: u64) -> Result<()> {
        let (ix, local) = split_gid(thread);
        let frames = self.fetch_stack(ix, local).await?;
        self.shared.with_run(self.generation, |run| {
            if let Some(t) = run.threads.iter_mut().find(|t| t.id == thread) {
                t.frames = frames;
            }
        });
        self.shared.broadcast(DebugEvent::ThreadsChanged);
        Ok(())
    }

    fn handle_request(self: &Rc<Self>, ix: usize, seq: i64, command: String, arguments: Value) {
        let Some((conn, _, _)) = self.session(ix) else {
            return;
        };
        match command.as_str() {
            "runInTerminal" => {
                let request: protocol::RunInTerminalRequest = decode(arguments);
                match self.run_in_console(request) {
                    Ok(()) => conn.respond(seq, &command, Ok(json!({}))),
                    Err(err) => conn.respond(seq, &command, Err(format!("{err:#}"))),
                }
            }
            "startDebugging" => {
                let request: protocol::StartDebuggingRequest = decode(arguments);
                conn.respond(seq, &command, Ok(json!({})));
                let this = self.clone();
                self.spawn(async move {
                    if let Err(err) = this.clone().start_child(ix, request).await {
                        this.shared.say(
                            ConsoleKind::Error,
                            format!("cannot start a child session: {err:#}"),
                        );
                    }
                });
            }
            _ => conn.respond(
                seq,
                &command,
                Err(format!("FerroIDE does not support `{command}`")),
            ),
        }
    }

    /// `runInTerminal`: start the debuggee with its output in the console.
    fn run_in_console(&self, request: protocol::RunInTerminalRequest) -> Result<()> {
        let Some((program, args)) = request.args.split_first() else {
            bail!("nothing to run");
        };
        let env: Vec<(String, String)> = request
            .env
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(k, v)| v.as_str().map(|v| (k, v.to_string())))
            .collect();
        let cwd = if request.cwd.is_empty() {
            self.plan_cwd.clone()
        } else {
            PathBuf::from(&request.cwd)
        };
        let launch = Launch {
            program: which::which(program).unwrap_or_else(|_| PathBuf::from(program)),
            args: args.to_vec(),
            cwd,
            env,
        };
        let control = ProcessControl::new();
        self.shared
            .with_run(self.generation, |run| run.processes.push(control.clone()))
            .context("the run ended")?;
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("dap-debuggee".into())
            .spawn(move || {
                let result = ferro_tasks::process::run(&launch, &control, |line, stderr| {
                    let kind = if stderr {
                        ConsoleKind::Stderr
                    } else {
                        ConsoleKind::Stdout
                    };
                    shared.say(kind, strip_ansi(&line));
                });
                if let Err(err) = result {
                    shared.say(
                        ConsoleKind::Error,
                        format!("cannot start the program: {err}"),
                    );
                }
            })
            .context("cannot start a thread")?;
        Ok(())
    }

    async fn start_child(
        self: Rc<Self>,
        parent: usize,
        request: protocol::StartDebuggingRequest,
    ) -> Result<()> {
        let (link, adapter) = {
            let inner = lock(&self.shared.inner);
            let run = inner
                .run
                .as_ref()
                .filter(|r| r.generation == self.generation)
                .context("the run ended")?;
            let s = run.sessions.get(parent).context("no parent session")?;
            (s.link.clone(), s.adapter)
        };
        let (reader, writer) = link.connect_child()?;
        let ix = lock(&self.shared.inner)
            .run
            .as_ref()
            .map(|r| r.sessions.len())
            .unwrap_or(0);
        let conn = connect(self.tx.clone(), ix, adapter, reader, writer);
        let added = self.shared.with_run(self.generation, |run| {
            run.sessions.push(Session {
                conn: conn.clone(),
                link,
                adapter,
                caps: Capabilities::default(),
                request: "launch",
                configured: false,
                terminated: false,
                breakpoint_ids: HashMap::new(),
            });
        });
        if added.is_none() {
            conn.close();
            bail!("the run ended");
        }
        let kind: &'static str = if request.request == "attach" {
            "attach"
        } else {
            "launch"
        };
        self.start_session(conn, kind, request.configuration).await
    }

    async fn command(self: Rc<Self>, command: Command) {
        let result: Result<()> = match command {
            Command::Resume(thread) => self.clone().flow(thread, "continue").await,
            Command::Pause(thread) => {
                let (ix, local) = split_gid(thread);
                match self.session(ix) {
                    Some((conn, _, _)) => conn
                        .request("pause", json!({ "threadId": local }), self.timeout())
                        .await
                        .map(|_| ())
                        .map_err(map_err),
                    None => Err(anyhow!("the session ended")),
                }
            }
            Command::Step(thread, kind) => {
                let command = match kind {
                    StepKind::Over => "next",
                    StepKind::Into => "stepIn",
                    StepKind::Out => "stepOut",
                };
                self.flow(thread, command).await
            }
            Command::RunTo(thread) => {
                let path = lock(&self.shared.inner)
                    .run
                    .as_ref()
                    .and_then(|r| r.temporary.as_ref().map(|(p, _)| p.clone()));
                if let Some(path) = path {
                    for s in self.live_sessions() {
                        self.sync_file(s, &path).await;
                    }
                }
                self.flow(thread, "continue").await
            }
            Command::Stop => {
                self.shutdown(None).await;
                Ok(())
            }
            Command::SyncBreakpoints(path) => {
                let files: Vec<PathBuf> = match path {
                    Some(path) => vec![path],
                    None => {
                        let inner = lock(&self.shared.inner);
                        let mut files: Vec<PathBuf> = Vec::new();
                        for b in &inner.breakpoints {
                            if !files.iter().any(|f| same_path(f, &b.path)) {
                                files.push(b.path.clone());
                            }
                        }
                        files
                    }
                };
                for s in self.live_sessions() {
                    for file in &files {
                        self.sync_file(s, file).await;
                    }
                }
                Ok(())
            }
            Command::SyncExceptions => {
                for s in self.live_sessions() {
                    self.sync_exceptions(s).await;
                }
                Ok(())
            }
        };
        if let Err(err) = result {
            self.shared.say(ConsoleKind::Error, format!("{err:#}"));
        }
    }

    /// `continue`, `next`, `stepIn` or `stepOut` on `thread`; the threads
    /// run until the next `stopped` event.
    ///
    /// The run is marked running *before* the request goes out: the
    /// adapter may answer and report the next stop at once, and that stop
    /// must not be taken for an outdated one.
    async fn flow(self: &Rc<Self>, thread: u64, command: &str) -> Result<()> {
        let (ix, local) = split_gid(thread);
        let (conn, caps, _) = self.session(ix).context("the session ended")?;
        let mut arguments = json!({ "threadId": local });
        if command != "continue" && caps.supports_single_thread_execution_requests {
            arguments["singleThread"] = json!(false);
        }
        self.on_continued(ix, true, local);
        if let Err(err) = conn.request(command, arguments, self.timeout()).await {
            // Still where it was: show the stop again.
            let epoch = self
                .shared
                .with_run(self.generation, |run| {
                    run.epoch += 1;
                    run.epoch
                })
                .unwrap_or(0);
            let stopped = protocol::StoppedEvent {
                reason: "step".into(),
                thread_id: Some(local),
                all_threads_stopped: true,
                ..Default::default()
            };
            self.clone().on_stopped(ix, stopped, epoch).await;
            return Err(map_err(err));
        }
        Ok(())
    }

    /// End the debuggee and the adapter, then the run.
    async fn shutdown(&self, message: Option<String>) {
        let sessions: Vec<(Arc<Connection>, Capabilities, &'static str, bool)> = {
            let mut inner = lock(&self.shared.inner);
            let Some(run) = inner
                .run
                .as_mut()
                .filter(|r| r.generation == self.generation)
            else {
                return;
            };
            if run.stopping {
                return;
            }
            run.stopping = true;
            run.ending = message.clone();
            run.sessions
                .iter()
                .rev()
                .map(|s| (s.conn.clone(), s.caps.clone(), s.request, s.terminated))
                .collect()
        };
        let short = Duration::from_secs(3);
        for (conn, caps, request, terminated) in sessions {
            if conn.is_closed() {
                continue;
            }
            if !terminated && request == "launch" && caps.supports_terminate_request {
                let _ = conn.request("terminate", json!({}), short).await;
            }
            let _ = conn
                .request(
                    "disconnect",
                    json!({ "restart": false, "terminateDebuggee": request == "launch" }),
                    short,
                )
                .await;
        }
        self.shared.finish(self.generation, message);
    }
}

/// Connect `reader`/`writer` as session `ix`: events and reverse requests
/// go to the driver, the end of the stream too.
fn connect(
    tx: async_channel::Sender<Msg>,
    ix: usize,
    adapter: &'static AdapterInfo,
    reader: crate::launcher::Reader,
    writer: crate::launcher::Writer,
) -> Arc<Connection> {
    let events = tx.clone();
    Connection::start(
        &format!("{}-{ix}", adapter.id),
        reader,
        writer,
        Arc::new(move |_, incoming| {
            let msg = match incoming {
                Incoming::Event { event, body } => Msg::Event {
                    session: ix,
                    event,
                    body,
                },
                Incoming::Request {
                    seq,
                    command,
                    arguments,
                } => Msg::Request {
                    session: ix,
                    seq,
                    command,
                    arguments,
                },
            };
            let _ = events.try_send(msg);
        }),
        Box::new(move || {
            let _ = tx.try_send(Msg::Closed { session: ix });
        }),
    )
}

/// Build what `plan` needs; returns the program to debug.
fn build(
    shared: &Arc<Shared>,
    generation: u64,
    build: &Build,
    env: &[(String, String)],
) -> Result<Option<PathBuf>> {
    let control = ProcessControl::new();
    shared
        .with_run(generation, |run| run.processes.push(control.clone()))
        .context("the run was stopped")?;
    shared.say(ConsoleKind::Info, build.display());
    let (program, args, cwd) = match build {
        Build::Cargo { args, cwd, .. } => ("cargo", args, cwd),
        Build::Dotnet { args, cwd } => ("dotnet", args, cwd),
    };
    let launch = Launch {
        program: which::which(program).unwrap_or_else(|_| PathBuf::from(program)),
        args: args.clone(),
        cwd: cwd.clone(),
        env: env.to_vec(),
    };
    let mut stdout = String::new();
    let code = ferro_tasks::process::run(&launch, &control, |line, is_stderr| {
        let json = matches!(build, Build::Cargo { .. }) && !is_stderr;
        if json {
            stdout.push_str(&line);
            stdout.push('\n');
        } else {
            if !is_stderr {
                stdout.push_str(&line);
                stdout.push('\n');
            }
            shared.say(ConsoleKind::Stdout, strip_ansi(&line));
        }
    })
    .with_context(|| format!("cannot run {program}"))?;
    if control.is_stopped() {
        bail!("the build was stopped");
    }
    if code != 0 {
        bail!("the build failed (exit code {code})");
    }
    Ok(match build {
        Build::Cargo { tests, .. } => {
            let found = launch::cargo_executables(&stdout, *tests);
            if found.len() > 1 {
                shared.say(
                    ConsoleKind::Info,
                    format!(
                        "{} test executables were built; debugging {}",
                        found.len(),
                        found[0].display()
                    ),
                );
            }
            Some(
                found
                    .into_iter()
                    .next()
                    .context("cargo built no executable to debug")?,
            )
        }
        Build::Dotnet { .. } => Some(
            launch::dotnet_assembly(&stdout).context("cannot find the assembly dotnet built")?,
        ),
    })
}

/// The driver thread's body: build, start the adapter, then handle
/// messages until the run ends.
fn drive(
    shared: Arc<Shared>,
    generation: u64,
    plan: LaunchPlan,
    rx: async_channel::Receiver<Msg>,
    tx: async_channel::Sender<Msg>,
) {
    let env = plan
        .arguments
        .get("env")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let cwd = plan
        .arguments
        .get("cwd")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .or_else(|| shared.options.roots.first().cloned())
        .unwrap_or_else(|| PathBuf::from("."));

    // 1. Build.
    let mut arguments = plan.arguments.clone();
    if let Some(step) = &plan.build {
        match build(&shared, generation, step, &env) {
            Ok(Some(program)) => {
                arguments["program"] = json!(program.to_string_lossy());
            }
            Ok(None) => {}
            Err(err) => {
                shared.finish(generation, Some(format!("{err:#}")));
                return;
            }
        }
    }

    // 2. The adapter.
    let candidates: Vec<String> = if plan.adapter == launch::NATIVE {
        adapters::NATIVE.iter().map(|s| s.to_string()).collect()
    } else {
        vec![plan.adapter.clone()]
    };
    let mut overrides = shared.options.overrides.clone();
    if let Some(provider) = &shared.options.provider {
        let root = shared.options.roots.first().cloned().unwrap_or_default();
        for id in &candidates {
            if overrides.contains_key(id) {
                continue;
            }
            match (provider.0)(id, &root) {
                Some(Ok(command)) => {
                    overrides.insert(id.clone(), command);
                }
                Some(Err(err)) => {
                    shared.finish(generation, Some(err));
                    return;
                }
                None => {}
            }
        }
    }
    let cx = ResolveContext {
        install_dir: shared.options.install_dir.as_deref(),
        overrides: Some(&overrides),
        python: plan.python.as_deref(),
    };
    let mut errors = Vec::new();
    let mut resolved = None;
    for id in &candidates {
        match adapters::resolve(id, &cx) {
            Ok(command) => {
                resolved = Some(command);
                break;
            }
            Err(err) => errors.push(format!("{err:#}")),
        }
    }
    let Some(command) = resolved else {
        let message = if candidates.len() > 1 {
            format!("no native debugger found:\n{}", errors.join("\n"))
        } else {
            errors.join("\n")
        };
        shared.finish(generation, Some(message));
        return;
    };
    launch::adapt_arguments(command.adapter.id, plan.request, &mut arguments);
    if shared.with_run(generation, |_| ()).is_none() {
        return; // Stopped while building.
    }
    let started = match shared.launcher.launch(&command, &cwd) {
        Ok(started) => started,
        Err(err) => {
            shared.finish(generation, Some(format!("{err:#}")));
            return;
        }
    };
    let conn = connect(
        tx.clone(),
        0,
        command.adapter,
        started.reader,
        started.writer,
    );
    let link = started.link.clone();
    let added = shared.with_run(generation, |run| {
        run.sessions.push(Session {
            conn: conn.clone(),
            link: started.link,
            adapter: command.adapter,
            caps: Capabilities::default(),
            request: plan.request,
            configured: false,
            terminated: false,
            breakpoint_ids: HashMap::new(),
        });
    });
    if added.is_none() {
        conn.close();
        link.kill();
        return;
    }

    // 3. Messages.
    let executor = Rc::new(smol::LocalExecutor::new());
    let driver = Rc::new(Driver {
        shared: shared.clone(),
        generation,
        tx,
        executor: executor.clone(),
        plan_cwd: cwd,
    });
    let first = driver.clone();
    let request = plan.request;
    executor
        .spawn(async move {
            if let Err(err) = first.clone().start_session(conn, request, arguments).await {
                first.shutdown(Some(format!("{err:#}"))).await;
            }
        })
        .detach();
    let main = {
        let driver = driver.clone();
        async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    Msg::Event {
                        session,
                        event,
                        body,
                    } => driver.handle_event(session, &event, body),
                    Msg::Request {
                        session,
                        seq,
                        command,
                        arguments,
                    } => driver.handle_request(session, seq, command, arguments),
                    Msg::Closed { session } => {
                        let (stopping, link) = {
                            let inner = lock(&driver.shared.inner);
                            match inner.run.as_ref().filter(|r| r.generation == generation) {
                                Some(run) => (
                                    run.stopping
                                        || run.sessions.get(session).is_some_and(|s| s.terminated),
                                    run.sessions.get(session).map(|s| s.link.clone()),
                                ),
                                None => break,
                            }
                        };
                        if session != 0 || stopping {
                            if session == 0 {
                                driver.shared.finish(generation, None);
                                break;
                            }
                            continue;
                        }
                        // The adapter went away without `terminated`.
                        let mut message = String::from("The debug adapter stopped unexpectedly");
                        if let Some(link) = &link {
                            // Give the process a moment to be reaped.
                            for _ in 0..20 {
                                if link.exit_code().is_some() {
                                    break;
                                }
                                smol::Timer::after(Duration::from_millis(25)).await;
                            }
                            if let Some(code) = link.exit_code() {
                                message.push_str(&format!(" (exit code {code})"));
                            }
                            let tail = link.stderr_tail();
                            if !tail.is_empty() {
                                let last: Vec<&String> = tail
                                    .iter()
                                    .rev()
                                    .take(5)
                                    .collect::<Vec<_>>()
                                    .into_iter()
                                    .rev()
                                    .collect();
                                message.push_str(":\n");
                                message.push_str(
                                    &last
                                        .iter()
                                        .map(|s| s.as_str())
                                        .collect::<Vec<_>>()
                                        .join("\n"),
                                );
                            }
                        }
                        driver.shared.finish(generation, Some(message));
                        break;
                    }
                    Msg::Command(command) => {
                        let d = driver.clone();
                        driver.spawn(async move { d.command(command).await });
                    }
                    Msg::Shutdown => break,
                }
            }
        }
    };
    smol::block_on(executor.run(main));
}

// ---------------------------------------------------------------------------
// DebugService
// ---------------------------------------------------------------------------

impl DebugService for DapDebugService {
    fn state(&self) -> DebugState {
        lock(&self.shared.inner)
            .run
            .as_ref()
            .map(|r| r.state)
            .unwrap_or(DebugState::NotStarted)
    }

    fn session_name(&self) -> Option<String> {
        lock(&self.shared.inner)
            .run
            .as_ref()
            .map(|r| r.name.clone())
    }

    fn start(&self, request: DebugRequest) -> Result<()> {
        if self.state().is_active() {
            bail!("a debug session is already running; stop it first");
        }
        let root = self
            .shared
            .options
            .roots
            .first()
            .cloned()
            .context("no project folder")?;
        let plan = launch::plan(&request.config, &root, &self.shared.options.extra_env)?;
        let (tx, rx) = async_channel::unbounded();
        let generation = {
            let mut inner = lock(&self.shared.inner);
            let generation = inner.next_generation;
            inner.next_generation += 1;
            inner.console.clear();
            push_console(
                &mut inner.console,
                ConsoleEntry::new(
                    ConsoleKind::Info,
                    format!("{}: {}", request.config.name, plan.display),
                ),
            );
            inner.run = Some(Run {
                generation,
                name: request.config.name.clone(),
                state: DebugState::Starting,
                sessions: Vec::new(),
                threads: Vec::new(),
                stop: None,
                selected: None,
                epoch: 0,
                tx: tx.clone(),
                processes: Vec::new(),
                temporary: request.run_to.clone(),
                stopping: false,
                ending: None,
            });
            generation
        };
        self.shared.broadcast(DebugEvent::Output);
        self.shared
            .broadcast(DebugEvent::StateChanged(DebugState::Starting));
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("dap-driver-{generation}"))
            .spawn(move || {
                let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drive(shared.clone(), generation, plan, rx, tx)
                }));
                if crashed.is_err() {
                    shared.finish(
                        generation,
                        Some("The debugger crashed; the session was ended".into()),
                    );
                }
            });
        if let Err(err) = spawned {
            self.shared.finish(generation, Some(err.to_string()));
        }
        Ok(())
    }

    fn stop(&self) {
        let (generation, building) = {
            let inner = lock(&self.shared.inner);
            match &inner.run {
                Some(run) => (run.generation, run.sessions.is_empty()),
                None => return,
            }
        };
        if building || !self.shared.send(Command::Stop) {
            self.shared.finish(generation, None);
        }
    }

    fn resume(&self, thread: u64) -> Result<()> {
        self.begin_running()?;
        self.shared.send(Command::Resume(thread));
        Ok(())
    }

    fn pause(&self, thread: u64) -> Result<()> {
        if self.state() != DebugState::Running {
            bail!("the program is not running");
        }
        // Pause the first thread when none is chosen.
        let thread = if thread == 0 {
            lock(&self.shared.inner)
                .run
                .as_ref()
                .and_then(|r| r.threads.first().map(|t| t.id))
                .unwrap_or(1)
        } else {
            thread
        };
        self.shared.send(Command::Pause(thread));
        Ok(())
    }

    fn step(&self, thread: u64, kind: StepKind) -> Result<()> {
        self.begin_running()?;
        self.shared.send(Command::Step(thread, kind));
        Ok(())
    }

    fn run_to_cursor(&self, thread: u64, path: &Path, line: u32) -> Result<()> {
        if let Some(run) = lock(&self.shared.inner).run.as_mut() {
            run.temporary = Some((path.to_path_buf(), line));
        }
        self.begin_running()?;
        self.shared.send(Command::RunTo(thread));
        Ok(())
    }

    fn stop_info(&self) -> Option<StopInfo> {
        let inner = lock(&self.shared.inner);
        let run = inner.run.as_ref()?;
        (run.state == DebugState::Paused)
            .then(|| run.stop.clone())
            .flatten()
    }

    fn breakpoints(&self) -> Vec<Breakpoint> {
        lock(&self.shared.inner).breakpoints.clone()
    }

    fn breakpoints_in(&self, path: &Path) -> Vec<Breakpoint> {
        lock(&self.shared.inner)
            .breakpoints
            .iter()
            .filter(|b| same_path(&b.path, path))
            .cloned()
            .collect()
    }

    fn toggle_breakpoint(&self, path: &Path, line: u32) {
        {
            let mut inner = lock(&self.shared.inner);
            match inner
                .breakpoints
                .iter()
                .position(|b| b.line == line && same_path(&b.path, path))
            {
                Some(ix) => {
                    inner.breakpoints.remove(ix);
                }
                None => inner.breakpoints.push(Breakpoint::new(path, line)),
            }
        }
        self.changed(Some(path));
    }

    fn set_breakpoint_enabled(&self, path: &Path, line: u32, enabled: bool) {
        let changed = {
            let mut inner = lock(&self.shared.inner);
            match inner
                .breakpoints
                .iter_mut()
                .find(|b| b.line == line && same_path(&b.path, path))
            {
                Some(b) if b.enabled != enabled => {
                    b.enabled = enabled;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.changed(Some(path));
        }
    }

    fn update_breakpoint(&self, breakpoint: Breakpoint) {
        let path = breakpoint.path.clone();
        {
            let mut inner = lock(&self.shared.inner);
            let clean = |s: Option<String>| s.filter(|s| !s.trim().is_empty());
            let updated = Breakpoint {
                condition: clean(breakpoint.condition),
                hit_condition: clean(breakpoint.hit_condition),
                log_message: clean(breakpoint.log_message),
                status: BreakpointStatus::Inactive,
                ..breakpoint
            };
            match inner
                .breakpoints
                .iter_mut()
                .find(|b| b.line == updated.line && same_path(&b.path, &updated.path))
            {
                Some(b) => *b = updated,
                None => inner.breakpoints.push(updated),
            }
        }
        self.changed(Some(&path));
    }

    fn remove_breakpoint(&self, path: &Path, line: u32) {
        let removed = {
            let mut inner = lock(&self.shared.inner);
            let before = inner.breakpoints.len();
            inner
                .breakpoints
                .retain(|b| !(b.line == line && same_path(&b.path, path)));
            inner.breakpoints.len() != before
        };
        if removed {
            self.changed(Some(path));
        }
    }

    fn shift_breakpoints(&self, path: &Path, from_line: u32, delta: i64) {
        if delta == 0 {
            return;
        }
        let changed = {
            let mut inner = lock(&self.shared.inner);
            let mut changed = false;
            for b in inner
                .breakpoints
                .iter_mut()
                .filter(|b| same_path(&b.path, path) && b.line >= from_line)
            {
                let line = (i64::from(b.line) + delta).max(i64::from(from_line)) as u32;
                changed |= line != b.line;
                b.line = line;
            }
            let mut seen = HashSet::new();
            let before = inner.breakpoints.len();
            inner
                .breakpoints
                .retain(|b| seen.insert((b.path.components().collect::<PathBuf>(), b.line)));
            changed || inner.breakpoints.len() != before
        };
        if changed {
            self.changed(Some(path));
        }
    }

    fn set_breakpoints_muted(&self, muted: bool) {
        {
            let mut inner = lock(&self.shared.inner);
            if inner.muted == muted {
                return;
            }
            inner.muted = muted;
        }
        self.changed(None);
        self.shared.send(Command::SyncExceptions);
    }

    fn breakpoints_muted(&self) -> bool {
        lock(&self.shared.inner).muted
    }

    fn exception_breakpoints(&self) -> Vec<ExceptionBreakpoint> {
        lock(&self.shared.inner).exceptions.clone()
    }

    fn set_exception_breakpoint(&self, id: &str, enabled: bool) {
        {
            let mut inner = lock(&self.shared.inner);
            if let Some(filter) = inner.exceptions.iter_mut().find(|f| f.id == id) {
                filter.enabled = enabled;
            }
            inner.exception_choices.insert(id.to_string(), enabled);
        }
        self.shared.save();
        self.shared.broadcast(DebugEvent::BreakpointsChanged);
        self.shared.send(Command::SyncExceptions);
    }

    fn threads(&self) -> Vec<DebugThread> {
        lock(&self.shared.inner)
            .run
            .as_ref()
            .map(|r| r.threads.clone())
            .unwrap_or_default()
    }

    fn load_frames(&self, thread: u64) -> BoxFuture<'static, Result<()>> {
        let shared = self.shared.clone();
        Box::pin(async move {
            let (ix, local) = split_gid(thread);
            let (conn, generation) = {
                let inner = lock(&shared.inner);
                let run = inner.run.as_ref().context("no debug session")?;
                let s = run.sessions.get(ix).context("the session ended")?;
                (s.conn.clone(), run.generation)
            };
            let body = conn
                .request(
                    "stackTrace",
                    json!({ "threadId": local, "startFrame": 0, "levels": STACK_LEVELS }),
                    shared.options.request_timeout,
                )
                .await
                .map_err(map_err)?;
            let trace: protocol::StackTraceResponse = decode(body);
            let frames = convert_frames(&shared.options.roots, ix, trace.stack_frames);
            shared.with_run(generation, |run| {
                if let Some(t) = run.threads.iter_mut().find(|t| t.id == thread) {
                    t.frames = frames;
                }
            });
            shared.broadcast(DebugEvent::ThreadsChanged);
            Ok(())
        })
    }

    fn selected_frame(&self) -> Option<(u64, usize)> {
        let inner = lock(&self.shared.inner);
        let run = inner.run.as_ref()?;
        (run.state == DebugState::Paused)
            .then_some(run.selected)
            .flatten()
    }

    fn select_frame(&self, thread: u64, frame: usize) {
        let changed = {
            let mut inner = lock(&self.shared.inner);
            match inner.run.as_mut() {
                Some(run) if run.selected != Some((thread, frame)) => {
                    run.selected = Some((thread, frame));
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.shared.broadcast(DebugEvent::FrameSelected);
        }
    }

    fn scopes(&self, thread: u64, frame: usize) -> BoxFuture<'static, Result<Vec<Variable>>> {
        let found = self.shared.frame_ref(thread, frame);
        let timeout = self.shared.options.request_timeout;
        Box::pin(async move {
            let (session, frame_id, conn) = found?;
            let body = conn
                .request("scopes", json!({ "frameId": frame_id }), timeout)
                .await
                .map_err(map_err)?;
            let scopes: protocol::ScopesResponse = decode(body);
            Ok(scopes
                .scopes
                .into_iter()
                .map(|s| Variable {
                    name: s.name,
                    reference: if s.variables_reference > 0 {
                        gid(session, s.variables_reference)
                    } else {
                        0
                    },
                    ..Default::default()
                })
                .collect())
        })
    }

    fn children(&self, reference: u64) -> BoxFuture<'static, Result<Vec<Variable>>> {
        let (session, local) = split_gid(reference);
        let conn = self.shared.connection(session);
        let timeout = self.shared.options.request_timeout;
        Box::pin(async move {
            let conn = conn.context("no debug session")?;
            let body = conn
                .request("variables", json!({ "variablesReference": local }), timeout)
                .await
                .map_err(map_err)?;
            let vars: protocol::VariablesResponse = decode(body);
            Ok(vars
                .variables
                .into_iter()
                .map(|v| variable(session, v))
                .collect())
        })
    }

    fn set_variable(
        &self,
        parent: u64,
        name: &str,
        value: &str,
    ) -> BoxFuture<'static, Result<String>> {
        let (session, local) = split_gid(parent);
        let found = {
            let inner = lock(&self.shared.inner);
            inner
                .run
                .as_ref()
                .and_then(|r| r.sessions.get(session))
                .map(|s| (s.conn.clone(), s.caps.supports_set_variable))
        };
        let (name, value) = (name.to_string(), value.to_string());
        let timeout = self.shared.options.request_timeout;
        let shared = self.shared.clone();
        Box::pin(async move {
            let (conn, supported) = found.context("no debug session")?;
            if !supported {
                bail!("this debugger cannot change values");
            }
            let body = conn
                .request(
                    "setVariable",
                    json!({ "variablesReference": local, "name": name, "value": value }),
                    timeout,
                )
                .await
                .map_err(map_err)?;
            let set: protocol::SetVariableResponse = decode(body);
            // Other values may depend on it.
            shared.broadcast(DebugEvent::FrameSelected);
            Ok(set.value)
        })
    }

    fn evaluate(
        &self,
        expression: &str,
        context: EvaluateContext,
    ) -> BoxFuture<'static, Result<Variable>> {
        let expression = expression.trim().to_string();
        let target = {
            let inner = lock(&self.shared.inner);
            inner.run.as_ref().map(|run| {
                let frame = run.selected.and_then(|(t, f)| {
                    run.threads
                        .iter()
                        .find(|x| x.id == t)
                        .and_then(|x| x.frames.get(f))
                        .map(|f| split_gid(f.id as u64))
                });
                let session = frame.map(|(s, _)| s).unwrap_or(0);
                (
                    session,
                    frame.map(|(_, id)| id),
                    run.sessions.get(session).map(|s| s.conn.clone()),
                )
            })
        };
        let timeout = self.shared.options.request_timeout;
        Box::pin(async move {
            if expression.is_empty() {
                bail!("nothing to evaluate");
            }
            let (session, frame, conn) = target.context("no debug session")?;
            let conn = conn.context("the debugger is still starting")?;
            let mut arguments = json!({
                "expression": expression,
                "context": match context {
                    EvaluateContext::Repl => "repl",
                    EvaluateContext::Watch => "watch",
                    EvaluateContext::Hover => "hover",
                },
            });
            if let Some(frame) = frame {
                arguments["frameId"] = json!(frame);
            }
            let body = conn
                .request("evaluate", arguments, timeout)
                .await
                .map_err(map_err)?;
            let result: protocol::EvaluateResponse = decode(body);
            Ok(Variable {
                name: expression.clone(),
                value: result.result,
                type_name: result.type_name.unwrap_or_default(),
                children: Vec::new(),
                reference: if result.variables_reference > 0 {
                    gid(session, result.variables_reference)
                } else {
                    0
                },
                evaluate_name: Some(expression),
            })
        })
    }

    fn watches(&self) -> Vec<String> {
        lock(&self.shared.inner).watches.clone()
    }

    fn add_watch(&self, expression: &str) {
        let expression = expression.trim();
        if expression.is_empty() {
            return;
        }
        lock(&self.shared.inner).watches.push(expression.into());
        self.shared.save();
        self.shared.broadcast(DebugEvent::WatchesChanged);
    }

    fn remove_watch(&self, index: usize) {
        {
            let mut inner = lock(&self.shared.inner);
            if index >= inner.watches.len() {
                return;
            }
            inner.watches.remove(index);
        }
        self.shared.save();
        self.shared.broadcast(DebugEvent::WatchesChanged);
    }

    fn console(&self) -> Vec<ConsoleEntry> {
        lock(&self.shared.inner).console.iter().cloned().collect()
    }

    fn append_console(&self, entry: ConsoleEntry) {
        {
            let mut inner = lock(&self.shared.inner);
            push_console(&mut inner.console, entry);
        }
        self.shared.broadcast(DebugEvent::Output);
    }

    fn clear_console(&self) {
        lock(&self.shared.inner).console.clear();
        self.shared.broadcast(DebugEvent::Output);
    }

    fn subscribe(&self) -> async_channel::Receiver<DebugEvent> {
        let (tx, rx) = async_channel::unbounded();
        lock(&self.shared.subscribers).push(tx);
        rx
    }
}

impl DapDebugService {
    /// A resume or step was asked for: the program counts as running from
    /// now on, so a second press before the adapter answers is refused.
    fn begin_running(&self) -> Result<()> {
        {
            let mut inner = lock(&self.shared.inner);
            match inner.run.as_mut() {
                Some(run) if run.state == DebugState::Paused => run.state = DebugState::Running,
                _ => bail!("the program is not paused"),
            }
        }
        self.shared
            .broadcast(DebugEvent::StateChanged(DebugState::Running));
        Ok(())
    }

    /// Breakpoints of `path` (all files for `None`) changed: save them and
    /// tell the running adapter.
    fn changed(&self, path: Option<&Path>) {
        self.shared.save();
        self.shared.broadcast(DebugEvent::BreakpointsChanged);
        self.shared
            .send(Command::SyncBreakpoints(path.map(Path::to_path_buf)));
    }
}

impl Drop for DapDebugService {
    fn drop(&mut self) {
        let generation = lock(&self.shared.inner).run.as_ref().map(|r| r.generation);
        if let Some(generation) = generation {
            self.shared.finish(generation, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_ids_round_trip() {
        assert_eq!(split_gid(gid(0, 7)), (0, 7));
        assert_eq!(split_gid(gid(3, 1_000_000)), (3, 1_000_000));
        assert_ne!(gid(1, 1), gid(0, 1));
    }

    #[test]
    fn ansi_is_stripped() {
        assert_eq!(strip_ansi("\x1b[1;32mok\x1b[0m done"), "ok done");
        assert_eq!(strip_ansi("\x1b]0;title\x07text"), "text");
    }

    #[test]
    fn paths_compare_by_components() {
        assert!(same_path(
            Path::new("a/b/c.rs"),
            &Path::new("a").join("b").join("c.rs")
        ));
    }
}
