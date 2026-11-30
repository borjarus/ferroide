//! A debug session paused at a breakpoint in `greet`. Steps walk through
//! `greet` and back into `main`; Resume runs until Pause, Stop ends the
//! session and Debug starts it again at the breakpoint.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{anyhow, bail};
use futures::future::BoxFuture;

use super::{join_rel, lock, norm};
use crate::{
    Breakpoint, ConsoleEntry, ConsoleKind, DebugEvent, DebugRequest, DebugService, DebugState,
    DebugThread, EvaluateContext, ExceptionBreakpoint, Result, StackFrame, StepKind, StopInfo,
    Variable,
};

/// Lines of `greet` (src/lib.rs) a step visits, 0-based.
const GREET_LINES: &[u32] = &[9, 12, 14];

struct Session {
    state: DebugState,
    /// Index into [`GREET_LINES`]; `None` once stepped out into `main`.
    greet_line: Option<usize>,
    selected: Option<(u64, usize)>,
}

pub struct MockDebugService {
    root: PathBuf,
    breakpoints: Mutex<Vec<Breakpoint>>,
    exceptions: Mutex<Vec<ExceptionBreakpoint>>,
    muted: Mutex<bool>,
    session: Mutex<Session>,
    watches: Mutex<Vec<String>>,
    console: Mutex<Vec<ConsoleEntry>>,
    subscribers: Mutex<Vec<async_channel::Sender<DebugEvent>>>,
}

fn var(name: &str, value: &str, type_name: &str, children: Vec<Variable>) -> Variable {
    Variable {
        name: name.into(),
        value: value.into(),
        type_name: type_name.into(),
        children,
        reference: 0,
        evaluate_name: Some(name.into()),
    }
}

impl MockDebugService {
    pub fn new(root: PathBuf) -> Self {
        let bp = |rel: &str, line| Breakpoint::new(join_rel(&root, rel), line);
        Self {
            breakpoints: Mutex::new(vec![bp("src/main.rs", 4), bp("src/lib.rs", 9)]),
            exceptions: Mutex::new(vec![
                ExceptionBreakpoint {
                    id: "rust_panic".into(),
                    label: "Rust Panics".into(),
                    description: None,
                    enabled: true,
                },
                ExceptionBreakpoint {
                    id: "cpp_throw".into(),
                    label: "C++: on throw".into(),
                    description: None,
                    enabled: false,
                },
            ]),
            muted: Mutex::new(false),
            session: Mutex::new(Session {
                state: DebugState::Paused,
                greet_line: Some(0),
                selected: Some((1, 0)),
            }),
            watches: Mutex::new(vec!["config.retries".into()]),
            console: Mutex::new(vec![
                ConsoleEntry::new(ConsoleKind::Info, "Launching target/debug/demo-app"),
                ConsoleEntry::new(ConsoleKind::Info, "Process 4242 launched"),
                ConsoleEntry::new(
                    ConsoleKind::Info,
                    "Hit breakpoint at src/lib.rs:10 in demo_app::greet",
                ),
            ]),
            subscribers: Mutex::new(Vec::new()),
            root,
        }
    }

    fn broadcast(&self, event: DebugEvent) {
        lock(&self.subscribers).retain(|tx| tx.try_send(event.clone()).is_ok() || !tx.is_closed());
    }

    fn say(&self, kind: ConsoleKind, text: impl Into<String>) {
        lock(&self.console).push(ConsoleEntry::new(kind, text));
        self.broadcast(DebugEvent::Output);
    }

    fn set_state(&self, state: DebugState) {
        lock(&self.session).state = state;
        self.broadcast(DebugEvent::StateChanged(state));
        self.broadcast(DebugEvent::ThreadsChanged);
    }

    fn frame_variables(frame: usize) -> Vec<Variable> {
        let names = var(
            "names",
            "len = 2",
            "Vec<String>",
            vec![
                var("[0]", "\"Ada\"", "String", Vec::new()),
                var("[1]", "\"Grace\"", "String", Vec::new()),
            ],
        );
        let config = var(
            "config",
            "Config { names: [..], retries: 3 }",
            "demo_app::config::Config",
            vec![names, var("retries", "3", "u32", Vec::new())],
        );
        match frame {
            0 => vec![var("name", "\"Ada\"", "&str", Vec::new())],
            1 => vec![config, var("name", "\"Ada\"", "&String", Vec::new())],
            _ => Vec::new(),
        }
    }

    fn paused_frames(&self, greet_line: Option<usize>) -> Vec<StackFrame> {
        let frame = |id, name: &str, rel: Option<&str>, line, is_library| StackFrame {
            id,
            name: name.into(),
            path: rel.map(|r| join_rel(&self.root, r)),
            line,
            column: 4,
            is_library,
        };
        let mut frames = Vec::new();
        if let Some(ix) = greet_line {
            frames.push(frame(
                1,
                "demo_app::greet",
                Some("src/lib.rs"),
                GREET_LINES[ix.min(GREET_LINES.len() - 1)],
                false,
            ));
        }
        frames.extend([
            frame(2, "demo_app::main", Some("src/main.rs"), 6, false),
            frame(3, "core::ops::function::FnOnce::call_once", None, 250, true),
            frame(4, "std::rt::lang_start", None, 199, true),
        ]);
        frames
    }

    fn evaluate_now(&self, expression: &str) -> Result<Variable> {
        let expr = expression.trim();
        if lock(&self.session).state != DebugState::Paused {
            bail!("the program is not paused");
        }
        let value = match expr {
            "" => return Err(anyhow!("nothing to evaluate")),
            "name" => "\"Ada\"".to_string(),
            "config.retries" | "retries" => "3".to_string(),
            "config.names.len()" => "2".to_string(),
            "config" | "config.names" => {
                let vars = Self::frame_variables(1);
                let config = vars.into_iter().next().expect("config");
                let mut found = if expr == "config" {
                    config
                } else {
                    config.children.into_iter().next().expect("names")
                };
                found.name = expr.into();
                return Ok(found);
            }
            _ => arithmetic(expr)
                .map(|n| n.to_string())
                .ok_or_else(|| anyhow!("cannot evaluate `{expr}` in the mock"))?,
        };
        Ok(Variable {
            evaluate_name: Some(expr.into()),
            ..Variable::new(expr, value)
        })
    }
}

/// `a op b` for integers, the only arithmetic the mock console knows.
fn arithmetic(expression: &str) -> Option<i64> {
    let ops = ['+', '-', '*', '/'];
    let ix = expression
        .char_indices()
        .skip(1)
        .find(|(_, c)| ops.contains(c))
        .map(|(i, _)| i);
    let Some(ix) = ix else {
        return expression.trim().parse().ok();
    };
    let (a, b) = (
        expression[..ix].trim().parse::<i64>().ok()?,
        arithmetic(&expression[ix + 1..])?,
    );
    match &expression[ix..ix + 1] {
        "+" => a.checked_add(b),
        "-" => a.checked_sub(b),
        "*" => a.checked_mul(b),
        _ => a.checked_div(b),
    }
}

impl DebugService for MockDebugService {
    fn state(&self) -> DebugState {
        lock(&self.session).state
    }

    fn session_name(&self) -> Option<String> {
        self.state().is_active().then(|| "demo-app".into())
    }

    fn start(&self, request: DebugRequest) -> Result<()> {
        if self.state().is_active() {
            bail!("a debug session is already running");
        }
        {
            let mut session = lock(&self.session);
            session.greet_line = Some(0);
            session.selected = Some((1, 0));
        }
        lock(&self.console).clear();
        self.say(
            ConsoleKind::Info,
            format!("Launching {}", request.config.command_line()),
        );
        self.set_state(DebugState::Paused);
        self.broadcast(DebugEvent::FrameSelected);
        Ok(())
    }

    fn stop(&self) {
        if !self.state().is_active() {
            return;
        }
        lock(&self.session).selected = None;
        self.say(ConsoleKind::Info, "Process finished with exit code 0");
        self.set_state(DebugState::NotStarted);
        self.broadcast(DebugEvent::FrameSelected);
        self.broadcast(DebugEvent::Ended(None));
    }

    fn resume(&self, _thread: u64) -> Result<()> {
        if self.state() != DebugState::Paused {
            bail!("the program is not paused");
        }
        lock(&self.session).selected = None;
        self.set_state(DebugState::Running);
        self.broadcast(DebugEvent::FrameSelected);
        Ok(())
    }

    fn pause(&self, _thread: u64) -> Result<()> {
        if self.state() != DebugState::Running {
            bail!("the program is not running");
        }
        lock(&self.session).selected = Some((1, 0));
        self.set_state(DebugState::Paused);
        self.broadcast(DebugEvent::FrameSelected);
        Ok(())
    }

    fn step(&self, _thread: u64, kind: StepKind) -> Result<()> {
        if self.state() != DebugState::Paused {
            bail!("the program is not paused");
        }
        {
            let mut session = lock(&self.session);
            session.greet_line = match (session.greet_line, kind) {
                (Some(ix), StepKind::Over | StepKind::Into) if ix + 1 < GREET_LINES.len() => {
                    Some(ix + 1)
                }
                (Some(_), _) => None,
                // Back in `main`: the next call to `greet`.
                (None, StepKind::Into) => Some(0),
                (None, _) => None,
            };
            session.selected = Some((1, 0));
        }
        self.broadcast(DebugEvent::ThreadsChanged);
        self.broadcast(DebugEvent::FrameSelected);
        Ok(())
    }

    fn run_to_cursor(&self, thread: u64, path: &Path, line: u32) -> Result<()> {
        let lib = norm(&join_rel(&self.root, "src/lib.rs"));
        match GREET_LINES.iter().position(|l| *l == line) {
            Some(ix) if norm(path) == lib => {
                lock(&self.session).greet_line = Some(ix);
                self.broadcast(DebugEvent::ThreadsChanged);
                self.broadcast(DebugEvent::FrameSelected);
                Ok(())
            }
            _ => self.resume(thread),
        }
    }

    fn stop_info(&self) -> Option<StopInfo> {
        (self.state() == DebugState::Paused).then(|| StopInfo {
            thread: 1,
            reason: "breakpoint".into(),
            description: None,
        })
    }

    fn breakpoints(&self) -> Vec<Breakpoint> {
        lock(&self.breakpoints).clone()
    }

    fn breakpoints_in(&self, path: &Path) -> Vec<Breakpoint> {
        let path = norm(path);
        lock(&self.breakpoints)
            .iter()
            .filter(|b| norm(&b.path) == path)
            .cloned()
            .collect()
    }

    fn toggle_breakpoint(&self, path: &Path, line: u32) {
        {
            let mut bps = lock(&self.breakpoints);
            let n = norm(path);
            match bps
                .iter()
                .position(|b| norm(&b.path) == n && b.line == line)
            {
                Some(ix) => {
                    bps.remove(ix);
                }
                None => bps.push(Breakpoint::new(path, line)),
            }
        }
        self.broadcast(DebugEvent::BreakpointsChanged);
    }

    fn set_breakpoint_enabled(&self, path: &Path, line: u32, enabled: bool) {
        let changed = {
            let n = norm(path);
            let mut bps = lock(&self.breakpoints);
            match bps
                .iter_mut()
                .find(|b| norm(&b.path) == n && b.line == line)
            {
                Some(b) if b.enabled != enabled => {
                    b.enabled = enabled;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.broadcast(DebugEvent::BreakpointsChanged);
        }
    }

    fn update_breakpoint(&self, breakpoint: Breakpoint) {
        {
            let n = norm(&breakpoint.path);
            let mut bps = lock(&self.breakpoints);
            match bps
                .iter_mut()
                .find(|b| norm(&b.path) == n && b.line == breakpoint.line)
            {
                Some(b) => *b = breakpoint,
                None => bps.push(breakpoint),
            }
        }
        self.broadcast(DebugEvent::BreakpointsChanged);
    }

    fn shift_breakpoints(&self, path: &Path, from_line: u32, delta: i64) {
        let changed = {
            let n = norm(path);
            let mut bps = lock(&self.breakpoints);
            let mut changed = false;
            for b in bps.iter_mut().filter(|b| norm(&b.path) == n) {
                if b.line >= from_line {
                    let line = (i64::from(b.line) + delta).max(i64::from(from_line));
                    changed |= line != i64::from(b.line);
                    b.line = line as u32;
                }
            }
            // Lines removed under two breakpoints merge them.
            let before = bps.len();
            let mut seen = std::collections::HashSet::new();
            bps.retain(|b| seen.insert((norm(&b.path), b.line)));
            changed || bps.len() != before
        };
        if changed {
            self.broadcast(DebugEvent::BreakpointsChanged);
        }
    }

    fn set_breakpoints_muted(&self, muted: bool) {
        *lock(&self.muted) = muted;
        self.broadcast(DebugEvent::BreakpointsChanged);
    }

    fn breakpoints_muted(&self) -> bool {
        *lock(&self.muted)
    }

    fn exception_breakpoints(&self) -> Vec<ExceptionBreakpoint> {
        lock(&self.exceptions).clone()
    }

    fn set_exception_breakpoint(&self, id: &str, enabled: bool) {
        if let Some(filter) = lock(&self.exceptions).iter_mut().find(|f| f.id == id) {
            filter.enabled = enabled;
        }
        self.broadcast(DebugEvent::BreakpointsChanged);
    }

    fn threads(&self) -> Vec<DebugThread> {
        let session = lock(&self.session);
        if !session.state.is_active() {
            return Vec::new();
        }
        let paused = session.state == DebugState::Paused;
        vec![
            DebugThread {
                id: 1,
                name: "main".into(),
                paused,
                frames: if paused {
                    self.paused_frames(session.greet_line)
                } else {
                    Vec::new()
                },
            },
            DebugThread {
                id: 2,
                name: "tokio-runtime-worker".into(),
                paused: false,
                frames: Vec::new(),
            },
        ]
    }

    fn selected_frame(&self) -> Option<(u64, usize)> {
        let session = lock(&self.session);
        (session.state == DebugState::Paused)
            .then_some(session.selected)
            .flatten()
    }

    fn select_frame(&self, thread: u64, frame: usize) {
        lock(&self.session).selected = Some((thread, frame));
        self.broadcast(DebugEvent::FrameSelected);
    }

    fn scopes(&self, thread: u64, frame: usize) -> BoxFuture<'static, Result<Vec<Variable>>> {
        let threads = self.threads();
        let result = (|| {
            let t = threads
                .iter()
                .find(|t| t.id == thread)
                .ok_or_else(|| anyhow!("no thread {thread}"))?;
            if !t.paused {
                bail!("thread {} is running", t.name);
            }
            let f = t
                .frames
                .get(frame)
                .ok_or_else(|| anyhow!("no frame {frame}"))?;
            // Frame ids 1 (greet) and 2 (main) have variables.
            let locals = Self::frame_variables(f.id.saturating_sub(1) as usize);
            Ok(vec![Variable {
                name: "Locals".into(),
                children: locals,
                ..Default::default()
            }])
        })();
        Box::pin(async move { result })
    }

    fn set_variable(
        &self,
        _parent: u64,
        name: &str,
        value: &str,
    ) -> BoxFuture<'static, Result<String>> {
        let result = match name {
            "retries" => value
                .trim()
                .parse::<u32>()
                .map(|n| n.to_string())
                .map_err(|_| anyhow!("`{value}` is not a u32")),
            _ => Err(anyhow!("the mock cannot change `{name}`")),
        };
        Box::pin(async move { result })
    }

    fn evaluate(
        &self,
        expression: &str,
        _context: EvaluateContext,
    ) -> BoxFuture<'static, Result<Variable>> {
        let result = self.evaluate_now(expression);
        Box::pin(async move { result })
    }

    fn watches(&self) -> Vec<String> {
        lock(&self.watches).clone()
    }

    fn add_watch(&self, expression: &str) {
        let expression = expression.trim();
        if expression.is_empty() {
            return;
        }
        lock(&self.watches).push(expression.into());
        self.broadcast(DebugEvent::WatchesChanged);
    }

    fn remove_watch(&self, index: usize) {
        let mut watches = lock(&self.watches);
        if index < watches.len() {
            watches.remove(index);
            drop(watches);
            self.broadcast(DebugEvent::WatchesChanged);
        }
    }

    fn console(&self) -> Vec<ConsoleEntry> {
        lock(&self.console).clone()
    }

    fn append_console(&self, entry: ConsoleEntry) {
        lock(&self.console).push(entry);
        self.broadcast(DebugEvent::Output);
    }

    fn clear_console(&self) {
        lock(&self.console).clear();
        self.broadcast(DebugEvent::Output);
    }

    fn subscribe(&self) -> async_channel::Receiver<DebugEvent> {
        let (tx, rx) = async_channel::unbounded();
        lock(&self.subscribers).push(tx);
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunConfiguration;

    fn debug() -> (MockDebugService, PathBuf) {
        let root = PathBuf::from("/p/demo-app");
        (MockDebugService::new(root.clone()), root)
    }

    #[test]
    fn toggling_a_breakpoint_notifies_subscribers() {
        let (debug, root) = debug();
        let events = debug.subscribe();
        let main = root.join("src").join("main.rs");
        assert_eq!(debug.breakpoints_in(&main).len(), 1);
        debug.toggle_breakpoint(&main, 7);
        assert_eq!(events.try_recv(), Ok(DebugEvent::BreakpointsChanged));
        assert_eq!(debug.breakpoints_in(&main).len(), 2);
        debug.toggle_breakpoint(&main, 7);
        assert_eq!(debug.breakpoints_in(&main).len(), 1);

        debug.set_breakpoint_enabled(&main, 4, false);
        assert!(!debug.breakpoints_in(&main)[0].enabled);
        while events.try_recv().is_ok() {}
        debug.set_breakpoint_enabled(&main, 4, false);
        assert!(events.try_recv().is_err(), "no event without a change");
    }

    #[test]
    fn breakpoints_take_conditions_and_follow_line_shifts() {
        let (debug, root) = debug();
        let main = root.join("src").join("main.rs");
        debug.update_breakpoint(Breakpoint {
            condition: Some("name == \"Ada\"".into()),
            ..Breakpoint::new(&main, 4)
        });
        assert!(debug.breakpoints_in(&main)[0].is_conditional());
        debug.shift_breakpoints(&main, 2, 3);
        assert_eq!(debug.breakpoints_in(&main)[0].line, 7);
        debug.shift_breakpoints(&main, 2, -10);
        assert_eq!(debug.breakpoints_in(&main)[0].line, 2);
    }

    #[test]
    fn the_paused_thread_has_frames_and_scopes() {
        let (debug, _) = debug();
        let threads = debug.threads();
        assert!(threads[0].paused && threads[0].frames.len() >= 3);
        assert!(threads[0].frames.iter().any(|f| f.is_library));
        let scopes = smol::block_on(debug.scopes(1, 1)).unwrap();
        let config = scopes[0]
            .children
            .iter()
            .find(|v| v.name == "config")
            .unwrap();
        assert_eq!(config.children[0].children.len(), 2);
        assert!(
            smol::block_on(debug.scopes(2, 0)).is_err(),
            "running thread"
        );
        assert!(smol::block_on(debug.scopes(1, 99)).is_err());
    }

    #[test]
    fn steps_walk_through_greet_and_out() {
        let (debug, _) = debug();
        let line = |d: &MockDebugService| d.threads()[0].frames[0].line;
        assert_eq!(line(&debug), 9);
        debug.step(1, StepKind::Over).unwrap();
        assert_eq!(line(&debug), 12);
        debug.step(1, StepKind::Out).unwrap();
        assert_eq!(debug.threads()[0].frames[0].name, "demo_app::main");
        debug.resume(1).unwrap();
        assert_eq!(debug.state(), DebugState::Running);
        assert!(debug.step(1, StepKind::Over).is_err());
        debug.stop();
        assert_eq!(debug.state(), DebugState::NotStarted);
        assert!(debug.threads().is_empty());
        debug
            .start(DebugRequest {
                config: RunConfiguration::default(),
                run_to: None,
            })
            .unwrap();
        assert_eq!(line(&debug), 9);
    }

    #[test]
    fn evaluation_and_watches() {
        let (debug, _) = debug();
        let eval = |e: &str| smol::block_on(debug.evaluate(e, EvaluateContext::Repl));
        assert_eq!(eval("name").unwrap().value, "\"Ada\"");
        assert_eq!(eval("1 + 2 * 3").unwrap().value, "7");
        assert_eq!(eval("-4+1").unwrap().value, "-3");
        assert!(eval("config").unwrap().is_expandable());
        assert!(eval("launch_missiles()").is_err());
        debug.add_watch("name");
        assert_eq!(debug.watches(), ["config.retries", "name"]);
        debug.remove_watch(0);
        assert_eq!(debug.watches(), ["name"]);
    }
}
