//! Debugging: sessions, breakpoints, threads, call stacks, variables,
//! watches and the debug console.
//!
//! Stage 10 backs this with the Debug Adapter Protocol (`ferro_dap`); the
//! mock serves a paused demo session whose steps move through `greet`.
//!
//! Ids handed out by a service (thread ids, [`StackFrame::id`],
//! [`Variable::reference`]) are opaque: they are only valid until the
//! debuggee runs again, and only for the service that returned them.

use std::path::{Path, PathBuf};

use futures::future::BoxFuture;

use crate::{Result, RunConfiguration};

/// Whether a breakpoint was accepted by the running debugger.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum BreakpointStatus {
    /// No session is running.
    #[default]
    Inactive,
    /// The debugger bound it to code.
    Verified,
    /// The debugger could not bind it (yet), with its reason.
    Unverified(Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Breakpoint {
    pub path: PathBuf,
    /// 0-based.
    pub line: u32,
    pub enabled: bool,
    /// Stop only when this expression is true.
    pub condition: Option<String>,
    /// Stop only when the hit count satisfies this (e.g. `5`, `>= 3`,
    /// `% 2`; the adapter decides the syntax).
    pub hit_condition: Option<String>,
    /// A logpoint: print this message (`{expression}` is interpolated)
    /// instead of stopping.
    pub log_message: Option<String>,
    pub status: BreakpointStatus,
}

impl Breakpoint {
    /// An enabled line breakpoint without conditions.
    pub fn new(path: impl Into<PathBuf>, line: u32) -> Self {
        Self {
            path: path.into(),
            line,
            enabled: true,
            condition: None,
            hit_condition: None,
            log_message: None,
            status: BreakpointStatus::Inactive,
        }
    }

    pub fn is_logpoint(&self) -> bool {
        self.log_message.as_deref().is_some_and(|m| !m.is_empty())
    }

    pub fn is_conditional(&self) -> bool {
        self.condition
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty())
            || self
                .hit_condition
                .as_deref()
                .is_some_and(|c| !c.trim().is_empty())
    }
}

/// "Break on exceptions" filters offered by the adapter (e.g. "Raised
/// Exceptions", "Uncaught Exceptions").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionBreakpoint {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    /// The service's id of this frame (see the module docs).
    pub id: i64,
    /// e.g. `demo_app::greet`.
    pub name: String,
    pub path: Option<PathBuf>,
    /// 0-based.
    pub line: u32,
    /// 0-based.
    pub column: u32,
    /// Library frames are dimmed and collapsed by default.
    pub is_library: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugThread {
    pub id: u64,
    pub name: String,
    pub paused: bool,
    /// The call stack, innermost first; empty while running or not loaded.
    pub frames: Vec<StackFrame>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: String,
    /// Children known up front (the mock, small results).
    pub children: Vec<Variable>,
    /// Non-zero when the children are loaded on demand through
    /// [`DebugService::children`].
    pub reference: u64,
    /// An expression that evaluates to this variable (for watches and
    /// "Copy as expression").
    pub evaluate_name: Option<String>,
}

impl Variable {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            ..Default::default()
        }
    }

    pub fn is_expandable(&self) -> bool {
        self.reference != 0 || !self.children.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugState {
    NotStarted,
    /// The adapter is starting, building or connecting.
    Starting,
    Running,
    Paused,
}

impl DebugState {
    pub fn is_active(self) -> bool {
        self != DebugState::NotStarted
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Over,
    Into,
    Out,
}

/// Where and why the debuggee stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopInfo {
    pub thread: u64,
    /// `breakpoint`, `step`, `exception`, `pause`, `entry`, …
    pub reason: String,
    /// Extra text, e.g. the exception message.
    pub description: Option<String>,
}

/// Where an evaluation comes from: adapters format results differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvaluateContext {
    /// The debug console and Evaluate Expression.
    Repl,
    Watch,
    Hover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleKind {
    /// The debuggee's standard output.
    Stdout,
    /// The debuggee's standard error.
    Stderr,
    /// Messages of the IDE and the adapter (launching, exit code, …).
    Info,
    /// An expression typed into the console.
    Input,
    /// The result of an evaluation.
    Result,
    /// A failed evaluation or a launch error.
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleEntry {
    pub kind: ConsoleKind,
    pub text: String,
}

impl ConsoleEntry {
    pub fn new(kind: ConsoleKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

/// What to debug: a run configuration, launched (or attached, per its
/// [`DebugSettings`](crate::DebugSettings)) through a debug adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugRequest {
    pub config: RunConfiguration,
    /// Stop at this location once, then remove it (Run to Cursor before
    /// a session runs). 0-based line.
    pub run_to: Option<(PathBuf, u32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebugEvent {
    BreakpointsChanged,
    StateChanged(DebugState),
    /// Threads or frames changed (a stop, a new thread, frames loaded).
    ThreadsChanged,
    /// New console output.
    Output,
    /// The selected frame (and so the execution point shown in editors)
    /// changed.
    FrameSelected,
    /// The session ended; `Some` explains an abnormal end (a crash of the
    /// adapter, a launch error).
    Ended(Option<String>),
    WatchesChanged,
}

pub trait DebugService: Send + Sync + 'static {
    fn state(&self) -> DebugState;
    /// The name of the running session, e.g. the configuration's.
    fn session_name(&self) -> Option<String> {
        None
    }

    // -- Sessions ----------------------------------------------------------

    /// Start a debug session; progress and failures arrive as events and
    /// console output. Errors are problems found before anything started.
    fn start(&self, request: DebugRequest) -> Result<()> {
        let _ = request;
        anyhow::bail!("debugging is not supported here")
    }
    /// Terminate the session (and the debuggee it launched).
    fn stop(&self) {}
    fn resume(&self, thread: u64) -> Result<()> {
        let _ = thread;
        anyhow::bail!("no debug session")
    }
    fn pause(&self, thread: u64) -> Result<()> {
        let _ = thread;
        anyhow::bail!("no debug session")
    }
    fn step(&self, thread: u64, kind: StepKind) -> Result<()> {
        let _ = (thread, kind);
        anyhow::bail!("no debug session")
    }
    /// Continue until `line` of `path` (0-based) is reached.
    fn run_to_cursor(&self, thread: u64, path: &Path, line: u32) -> Result<()> {
        let _ = (thread, path, line);
        anyhow::bail!("no debug session")
    }
    /// The last stop, while paused.
    fn stop_info(&self) -> Option<StopInfo> {
        None
    }

    // -- Breakpoints -------------------------------------------------------

    fn breakpoints(&self) -> Vec<Breakpoint>;
    fn breakpoints_in(&self, path: &Path) -> Vec<Breakpoint> {
        self.breakpoints()
            .into_iter()
            .filter(|b| b.path == path)
            .collect()
    }
    /// Add a breakpoint at `line`, or remove the one there.
    fn toggle_breakpoint(&self, path: &Path, line: u32);
    fn set_breakpoint_enabled(&self, path: &Path, line: u32, enabled: bool);
    /// Replace the condition, hit condition, log message and enabled flag
    /// of the breakpoint at `breakpoint.path:line`, adding it if missing.
    fn update_breakpoint(&self, breakpoint: Breakpoint) {
        let _ = breakpoint;
    }
    fn remove_breakpoint(&self, path: &Path, line: u32) {
        if self.breakpoints_in(path).iter().any(|b| b.line == line) {
            self.toggle_breakpoint(path, line);
        }
    }
    /// Move the breakpoints of `path` after lines were inserted (positive
    /// `delta`) or removed at `from_line`.
    fn shift_breakpoints(&self, path: &Path, from_line: u32, delta: i64) {
        let _ = (path, from_line, delta);
    }
    /// Mute Breakpoints: keep them, but do not stop at any.
    fn set_breakpoints_muted(&self, muted: bool) {
        let _ = muted;
    }
    fn breakpoints_muted(&self) -> bool {
        false
    }
    /// The exception filters of the running adapter (or the last one).
    fn exception_breakpoints(&self) -> Vec<ExceptionBreakpoint> {
        Vec::new()
    }
    fn set_exception_breakpoint(&self, id: &str, enabled: bool) {
        let _ = (id, enabled);
    }

    // -- Threads, frames and variables --------------------------------------

    fn threads(&self) -> Vec<DebugThread>;
    /// Load the call stack of `thread` (when it is not loaded yet).
    fn load_frames(&self, thread: u64) -> BoxFuture<'static, Result<()>> {
        let _ = thread;
        Box::pin(async { Ok(()) })
    }
    /// The selected thread and frame index, which editors show as the
    /// execution point.
    fn selected_frame(&self) -> Option<(u64, usize)> {
        None
    }
    fn select_frame(&self, thread: u64, frame: usize) {
        let _ = (thread, frame);
    }
    /// The scopes of frame `frame` of `thread` (Locals, Globals,
    /// Registers…), as variables to expand. The first is expanded by
    /// default.
    fn scopes(&self, thread: u64, frame: usize) -> BoxFuture<'static, Result<Vec<Variable>>>;
    /// The children of a variable with a non-zero `reference`.
    fn children(&self, reference: u64) -> BoxFuture<'static, Result<Vec<Variable>>> {
        let _ = reference;
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Set Value: assign `value` to `name`, a child of the variable (or
    /// scope) `parent`; returns the new value as the debugger shows it.
    fn set_variable(
        &self,
        parent: u64,
        name: &str,
        value: &str,
    ) -> BoxFuture<'static, Result<String>> {
        let _ = (parent, name, value);
        Box::pin(async { anyhow::bail!("this debugger cannot change values") })
    }

    // -- Evaluation, watches and the console ---------------------------------

    /// Evaluate `expression` in the selected frame. The result's `name` is
    /// the expression; it may be expandable.
    fn evaluate(
        &self,
        expression: &str,
        context: EvaluateContext,
    ) -> BoxFuture<'static, Result<Variable>>;
    fn watches(&self) -> Vec<String> {
        Vec::new()
    }
    fn add_watch(&self, expression: &str) {
        let _ = expression;
    }
    fn remove_watch(&self, index: usize) {
        let _ = index;
    }
    /// Debug console output so far (the last session's, once it ended).
    fn console(&self) -> Vec<ConsoleEntry>;
    /// Append `entry` to the console (echoed input, evaluation results).
    fn append_console(&self, entry: ConsoleEntry) {
        let _ = entry;
    }
    fn clear_console(&self) {}
    fn subscribe(&self) -> async_channel::Receiver<DebugEvent>;
}
