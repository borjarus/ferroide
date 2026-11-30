//! An in-process fake debug adapter, for tests of the client, the
//! service and the window.
//!
//! It "debugs" a tiny line-based language, one statement per line:
//!
//! ```text
//! let x = 1            # an integer, a string ("…"), another variable,
//! let p = {a=1, b=2}   # `x + 1`, or a struct with integer fields
//! print x is {x}       # stdout, with `{expression}` interpolated
//! call twice           # enter `fn twice` … `end`
//! fn twice
//!   let x = x + x
//! end                  # (also `return`)
//! throw boom           # an exception (stops with the "raised" filter)
//! spin                 # runs until paused
//! crash                # the adapter dies without a word
//! ```
//!
//! Execution starts at the first top-level line; function bodies are
//! skipped at the top level. Blank lines, `#` comments, `fn` and `end`
//! lines cannot hold a breakpoint. Launch arguments: `program` (the file),
//! `stopOnEntry`, and `spawnChild` (the session asks the client to start
//! a child session through `startDebugging`, which runs the program, as
//! js-debug does).
//!
//! [`FakeLauncher`] starts one per [`Launcher::launch`] and per child
//! connection, whatever command was resolved; point a configuration at it
//! with an adapter override (see [`fake_options`]).

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::{BufReader, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use anyhow::Result;
use serde_json::{Value, json};

use crate::{
    adapters::{AdapterCommand, AdapterOverride},
    launcher::{AdapterLink, Launcher, Reader, Started, Writer},
    pipe::{PipeWriter, pipe},
    transport::{read_message, write_message},
};

/// [`DapOptions`](crate::DapOptions) whose adapter `fake` resolves (the
/// launcher ignores the command).
pub fn fake_options(roots: Vec<PathBuf>) -> crate::DapOptions {
    crate::DapOptions {
        roots,
        overrides: HashMap::from([(
            "fake".to_string(),
            AdapterOverride {
                command: "fake-adapter".into(),
                args: Vec::new(),
            },
        )]),
        request_timeout: std::time::Duration::from_secs(5),
        launch_timeout: std::time::Duration::from_secs(10),
        ..Default::default()
    }
}

/// Starts fake adapters; counts them.
#[derive(Default)]
pub struct FakeLauncher {
    pub launched: AtomicUsize,
}

struct FakeLink {
    exit: Arc<Mutex<Option<i32>>>,
    tail: Arc<Mutex<Vec<String>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type ExitCode = Arc<Mutex<Option<i32>>>;
type Tail = Arc<Mutex<Vec<String>>>;

fn start_fake() -> (Reader, Writer, ExitCode, Tail) {
    let (client_read, adapter_write) = pipe();
    let (adapter_read, client_write) = pipe();
    let exit = Arc::new(Mutex::new(None));
    let tail = Arc::new(Mutex::new(Vec::new()));
    let (exit2, tail2) = (exit.clone(), tail.clone());
    std::thread::Builder::new()
        .name("fake-dap".into())
        .spawn(move || {
            let mut adapter = FakeAdapter::new(adapter_write);
            let mut reader = BufReader::new(adapter_read);
            while let Ok(Some(message)) = read_message(&mut reader) {
                if !adapter.handle(message) {
                    break;
                }
            }
            if adapter.crashed {
                lock(&tail2).push("fake adapter: crashed on purpose".into());
                *lock(&exit2) = Some(101);
            } else {
                *lock(&exit2) = Some(0);
            }
            // Dropping the adapter closes its output: the client sees EOF.
        })
        .expect("spawn the fake adapter");
    (Box::new(client_read), Box::new(client_write), exit, tail)
}

impl Launcher for FakeLauncher {
    fn launch(&self, _command: &AdapterCommand, _cwd: &Path) -> Result<Started> {
        self.launched.fetch_add(1, Ordering::SeqCst);
        let (reader, writer, exit, tail) = start_fake();
        Ok(Started {
            reader,
            writer,
            link: Arc::new(FakeLink { exit, tail }),
        })
    }
}

impl AdapterLink for FakeLink {
    fn connect_child(&self) -> Result<(Reader, Writer)> {
        let (reader, writer, _, _) = start_fake();
        Ok((reader, writer))
    }

    fn kill(&self) {}

    fn exit_code(&self) -> Option<i32> {
        *lock(&self.exit)
    }

    fn stderr_tail(&self) -> Vec<String> {
        lock(&self.tail).clone()
    }
}

// ---------------------------------------------------------------------------
// The interpreter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Val {
    Int(i64),
    Str(String),
    Struct(BTreeMap<String, i64>),
}

impl Val {
    fn show(&self) -> String {
        match self {
            Val::Int(n) => n.to_string(),
            Val::Str(s) => format!("\"{s}\""),
            Val::Struct(fields) => format!(
                "{{{}}}",
                fields
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    fn plain(&self) -> String {
        match self {
            Val::Str(s) => s.clone(),
            other => other.show(),
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            Val::Int(_) => "int",
            Val::Str(_) => "str",
            Val::Struct(_) => "struct",
        }
    }
}

struct Frame {
    name: String,
    line: usize,
    locals: BTreeMap<String, Val>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Continue,
    Into,
    Over(usize),
    Out(usize),
}

enum Outcome {
    Stopped(&'static str, Option<String>),
    Spinning,
    Exited(i64),
    Crashed,
}

#[derive(Default)]
struct SourceBreakpoint {
    line: usize,
    condition: Option<String>,
    hit_condition: Option<String>,
    log_message: Option<String>,
    hits: u32,
}

struct FakeAdapter {
    out: PipeWriter,
    seq: i64,
    lines: Vec<String>,
    program: PathBuf,
    frames: Vec<Frame>,
    breakpoints: HashMap<PathBuf, Vec<SourceBreakpoint>>,
    filters: Vec<String>,
    pending_launch: Option<i64>,
    launch_args: Value,
    /// Variable references handed out since the last stop.
    references: HashMap<i64, VecDeque<(String, Val)>>,
    next_reference: i64,
    spinning: bool,
    exception: Option<String>,
    crashed: bool,
    child_parent: bool,
    ended: bool,
}

/// A breakpoint can sit on statements, not on blank lines, comments,
/// `fn` or `end`.
fn executable(line: &str) -> bool {
    let t = line.trim();
    !(t.is_empty() || t.starts_with('#') || t.starts_with("fn ") || t == "end")
}

impl FakeAdapter {
    fn new(out: PipeWriter) -> Self {
        Self {
            out,
            seq: 1,
            lines: Vec::new(),
            program: PathBuf::new(),
            frames: Vec::new(),
            breakpoints: HashMap::new(),
            filters: Vec::new(),
            pending_launch: None,
            launch_args: Value::Null,
            references: HashMap::new(),
            next_reference: 5000,
            spinning: false,
            exception: None,
            crashed: false,
            child_parent: false,
            ended: false,
        }
    }

    fn send(&mut self, mut message: Value) {
        message["seq"] = json!(self.seq);
        self.seq += 1;
        let _ = write_message(&mut self.out, &message);
        let _ = self.out.flush();
    }

    fn respond(&mut self, request: &Value, body: Result<Value, String>) {
        let mut message = json!({
            "type": "response", "request_seq": request["seq"], "command": request["command"],
        });
        match body {
            Ok(body) => {
                message["success"] = json!(true);
                message["body"] = body;
            }
            Err(error) => {
                message["success"] = json!(false);
                message["message"] = json!(error);
            }
        }
        self.send(message);
    }

    fn event(&mut self, event: &str, body: Value) {
        self.send(json!({ "type": "event", "event": event, "body": body }));
    }

    fn output(&mut self, category: &str, text: &str) {
        self.event(
            "output",
            json!({ "category": category, "output": format!("{text}\n") }),
        );
    }

    /// Handle one message; false ends the adapter.
    fn handle(&mut self, message: Value) -> bool {
        if message["type"] == "response" {
            return true; // The answer to `startDebugging`.
        }
        let command = message["command"].as_str().unwrap_or_default().to_string();
        let args = message.get("arguments").cloned().unwrap_or(Value::Null);
        match command.as_str() {
            "initialize" => self.respond(
                &message,
                Ok(json!({
                    "supportsConfigurationDoneRequest": true,
                    "supportsConditionalBreakpoints": true,
                    "supportsHitConditionalBreakpoints": true,
                    "supportsLogPoints": true,
                    "supportsSetVariable": true,
                    "supportsTerminateRequest": true,
                    "supportsEvaluateForHovers": true,
                    "exceptionBreakpointFilters": [
                        { "filter": "raised", "label": "Raised Exceptions", "default": false },
                        { "filter": "uncaught", "label": "Uncaught Exceptions", "default": true },
                    ],
                })),
            ),
            "launch" | "attach" => {
                let program = args["program"].as_str().map(PathBuf::from);
                let Some(program) = program else {
                    self.respond(&message, Err("no program to debug".into()));
                    return true;
                };
                if args["spawnChild"].as_bool() == Some(true) {
                    self.child_parent = true;
                    self.program = program;
                    self.launch_args = args;
                } else {
                    match std::fs::read_to_string(&program) {
                        Ok(text) => {
                            self.lines = text.lines().map(str::to_string).collect();
                            self.program = program;
                            self.launch_args = args;
                        }
                        Err(err) => {
                            self.respond(&message, Err(format!("cannot read the program: {err}")));
                            return true;
                        }
                    }
                }
                // Answered after configurationDone, like debugpy.
                self.pending_launch = message["seq"].as_i64();
                self.event("initialized", json!({}));
            }
            "setBreakpoints" => {
                let path = PathBuf::from(args["source"]["path"].as_str().unwrap_or_default());
                let requested = args["breakpoints"].as_array().cloned().unwrap_or_default();
                let mut answer = Vec::new();
                let mut stored = Vec::new();
                for (i, bp) in requested.iter().enumerate() {
                    let line = bp["line"].as_u64().unwrap_or(0) as usize;
                    let ok = self.child_parent
                        || line >= 1 && self.lines.get(line - 1).is_some_and(|l| executable(l));
                    answer.push(json!({
                        "id": i + 1, "verified": ok, "line": line,
                        "message": if ok { Value::Null } else { json!("no code at this line") },
                    }));
                    if ok {
                        stored.push(SourceBreakpoint {
                            line: line - 1,
                            condition: bp["condition"].as_str().map(str::to_string),
                            hit_condition: bp["hitCondition"].as_str().map(str::to_string),
                            log_message: bp["logMessage"].as_str().map(str::to_string),
                            hits: 0,
                        });
                    }
                }
                self.breakpoints.insert(norm(&path), stored);
                self.respond(&message, Ok(json!({ "breakpoints": answer })));
            }
            "setExceptionBreakpoints" => {
                self.filters = args["filters"]
                    .as_array()
                    .map(|f| {
                        f.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                self.respond(&message, Ok(json!({})));
            }
            "configurationDone" => {
                self.respond(&message, Ok(json!({})));
                if let Some(seq) = self.pending_launch.take() {
                    let launch = json!({ "seq": seq, "command": "launch" });
                    self.respond(&launch, Ok(json!({})));
                }
                if self.child_parent {
                    let mut configuration = self.launch_args.clone();
                    configuration["spawnChild"] = json!(false);
                    self.send(json!({
                        "type": "request", "command": "startDebugging",
                        "arguments": { "request": "launch", "configuration": configuration },
                    }));
                    return true;
                }
                self.event("thread", json!({ "reason": "started", "threadId": 1 }));
                self.frames = vec![Frame {
                    name: "main".into(),
                    line: 0,
                    locals: BTreeMap::new(),
                }];
                self.skip_to_statement();
                if self.frames.is_empty() {
                    return self.finish(0);
                }
                if self.launch_args["stopOnEntry"].as_bool() == Some(true) {
                    self.stopped("entry", None);
                } else if self.arrive_hits_breakpoint() {
                    self.stopped("breakpoint", None);
                } else {
                    return self.run(Mode::Continue);
                }
            }
            "threads" => {
                let threads = if self.child_parent {
                    json!([])
                } else {
                    json!([{ "id": 1, "name": "main" }, { "id": 2, "name": "worker" }])
                };
                self.respond(&message, Ok(json!({ "threads": threads })));
            }
            "stackTrace" => {
                let path = self.program.to_string_lossy().into_owned();
                let mut frames: Vec<Value> = self
                    .frames
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, f)| {
                        json!({
                            "id": i + 1, "name": f.name, "line": f.line + 1, "column": 1,
                            "source": { "name": "program", "path": path },
                        })
                    })
                    .collect();
                if args["threadId"] == 1 && !frames.is_empty() {
                    frames.push(
                        json!({ "id": 999, "name": "runtime::start", "line": 0, "column": 0 }),
                    );
                } else {
                    frames.clear();
                }
                self.respond(
                    &message,
                    Ok(json!({ "stackFrames": frames, "totalFrames": frames.len() })),
                );
            }
            "scopes" => {
                let frame = args["frameId"].as_i64().unwrap_or(0);
                if frame < 1 || frame as usize > self.frames.len() {
                    self.respond(&message, Err("no such frame".into()));
                } else {
                    self.respond(
                        &message,
                        Ok(json!({ "scopes": [{ "name": "Locals", "variablesReference": 1000 + frame, "expensive": false }] })),
                    );
                }
            }
            "variables" => {
                let reference = args["variablesReference"].as_i64().unwrap_or(0);
                let vars = if (1001..2000).contains(&reference) {
                    let ix = (reference - 1001) as usize;
                    self.frames
                        .get(ix)
                        .map(|f| {
                            f.locals
                                .iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect()
                        })
                        .unwrap_or_default()
                } else {
                    self.references.get(&reference).cloned().unwrap_or_default()
                };
                let vars: Vec<Value> = vars
                    .into_iter()
                    .map(|(name, val)| self.describe(&name, &val))
                    .collect();
                self.respond(&message, Ok(json!({ "variables": vars })));
            }
            "evaluate" => {
                let expression = args["expression"].as_str().unwrap_or_default().to_string();
                let frame = args["frameId"].as_i64().map(|f| f as usize);
                match self.eval(&expression, frame) {
                    Ok(val) => {
                        let described = self.describe(&expression, &val);
                        self.respond(
                            &message,
                            Ok(json!({
                                "result": described["value"], "type": described["type"],
                                "variablesReference": described["variablesReference"],
                            })),
                        );
                    }
                    Err(err) => self.respond(&message, Err(err)),
                }
            }
            "setVariable" => {
                let reference = args["variablesReference"].as_i64().unwrap_or(0);
                let name = args["name"].as_str().unwrap_or_default().to_string();
                let value = args["value"].as_str().unwrap_or_default();
                let ix = (reference - 1001) as usize;
                match (value.trim().parse::<i64>(), self.frames.get_mut(ix)) {
                    (Ok(n), Some(frame)) if frame.locals.contains_key(&name) => {
                        frame.locals.insert(name, Val::Int(n));
                        self.respond(&message, Ok(json!({ "value": n.to_string() })));
                    }
                    _ => self.respond(&message, Err(format!("cannot set {name} to {value}"))),
                }
            }
            "continue" | "next" | "stepIn" | "stepOut" => {
                let body = if command == "continue" {
                    json!({ "allThreadsContinued": true })
                } else {
                    json!({})
                };
                self.respond(&message, Ok(body));
                let depth = self.frames.len();
                let mode = match command.as_str() {
                    "continue" => Mode::Continue,
                    "stepIn" => Mode::Into,
                    "next" => Mode::Over(depth),
                    _ => Mode::Out(depth),
                };
                return self.run(mode);
            }
            "pause" => {
                self.respond(&message, Ok(json!({})));
                if self.spinning {
                    self.spinning = false;
                    self.stopped("pause", None);
                }
            }
            "terminate" => {
                self.respond(&message, Ok(json!({})));
                if !self.ended {
                    self.ended = true;
                    self.event("terminated", json!({}));
                }
            }
            "disconnect" => {
                self.respond(&message, Ok(json!({})));
                return false;
            }
            other => self.respond(&message, Err(format!("unsupported request {other}"))),
        }
        true
    }

    fn describe(&mut self, name: &str, val: &Val) -> Value {
        let reference = match val {
            Val::Struct(fields) => {
                let reference = self.next_reference;
                self.next_reference += 1;
                self.references.insert(
                    reference,
                    fields
                        .iter()
                        .map(|(k, v)| (k.clone(), Val::Int(*v)))
                        .collect(),
                );
                reference
            }
            _ => 0,
        };
        json!({
            "name": name, "value": val.show(), "type": val.type_name(),
            "variablesReference": reference, "evaluateName": name,
        })
    }

    fn stopped(&mut self, reason: &str, text: Option<String>) {
        self.references.clear();
        self.event(
            "stopped",
            json!({
                "reason": reason, "threadId": 1, "allThreadsStopped": true,
                "text": text, "description": text,
            }),
        );
    }

    fn finish(&mut self, code: i64) -> bool {
        if !self.ended {
            self.ended = true;
            self.event("exited", json!({ "exitCode": code }));
            self.event("terminated", json!({}));
        }
        true
    }

    fn line(&self) -> Option<&str> {
        let frame = self.frames.last()?;
        self.lines.get(frame.line).map(String::as_str)
    }

    /// Move the current frame forward to a statement (over blank lines,
    /// comments and, at the top level, function bodies); past the end of
    /// the program, the frame is popped.
    fn skip_to_statement(&mut self) {
        loop {
            let depth = self.frames.len();
            let Some(frame) = self.frames.last_mut() else {
                return;
            };
            let Some(text) = self.lines.get(frame.line) else {
                // Off the end: the top level finishes, a function returns.
                self.frames.pop();
                if depth > 1 {
                    if let Some(caller) = self.frames.last_mut() {
                        caller.line += 1;
                    }
                    continue;
                }
                return;
            };
            let t = text.trim();
            if t.starts_with("fn ") {
                // Skip the definition.
                let end = self.lines[frame.line..]
                    .iter()
                    .position(|l| l.trim() == "end")
                    .map(|i| frame.line + i + 1)
                    .unwrap_or(self.lines.len());
                frame.line = end;
                continue;
            }
            if t == "end" || t == "return" {
                let callee = self.frames.pop();
                if let Some(caller) = self.frames.last_mut() {
                    // Variables the caller has come back changed.
                    for (k, v) in callee.map(|c| c.locals).unwrap_or_default() {
                        if let Some(slot) = caller.locals.get_mut(&k) {
                            *slot = v;
                        }
                    }
                    caller.line += 1;
                    continue;
                }
                return;
            }
            if executable(t) {
                return;
            }
            frame.line += 1;
        }
    }

    fn arrive_hits_breakpoint(&mut self) -> bool {
        let Some(line) = self.frames.last().map(|f| f.line) else {
            return false;
        };
        let key = norm(&self.program);
        let Some(index) = self
            .breakpoints
            .get(&key)
            .and_then(|bps| bps.iter().position(|b| b.line == line))
        else {
            return false;
        };
        let (condition, hit_condition, log) = {
            let bp = &self.breakpoints[&key][index];
            (
                bp.condition.clone(),
                bp.hit_condition.clone(),
                bp.log_message.clone(),
            )
        };
        if let Some(condition) = condition
            && !self.truthy(&condition)
        {
            return false;
        }
        let hits = {
            let bp = &mut self.breakpoints.get_mut(&key).unwrap()[index];
            bp.hits += 1;
            bp.hits
        };
        if let Some(hit) = hit_condition {
            let hit = hit.trim();
            let ok = if let Some(n) = hit.strip_prefix(">=") {
                n.trim().parse::<u32>().is_ok_and(|n| hits >= n)
            } else if let Some(n) = hit.strip_prefix('%') {
                n.trim()
                    .parse::<u32>()
                    .is_ok_and(|n| n > 0 && hits % n == 0)
            } else {
                hit.parse::<u32>().is_ok_and(|n| hits == n)
            };
            if !ok {
                return false;
            }
        }
        if let Some(message) = log {
            let text = self.interpolate(&message);
            self.output("console", &text);
            return false;
        }
        true
    }

    fn run(&mut self, mode: Mode) -> bool {
        match self.execute(mode) {
            Outcome::Stopped(reason, text) => self.stopped(reason, text),
            Outcome::Spinning => {}
            Outcome::Exited(code) => return self.finish(code),
            Outcome::Crashed => {
                self.crashed = true;
                return false;
            }
        }
        true
    }

    fn execute(&mut self, mode: Mode) -> Outcome {
        if let Some(message) = self.exception.take() {
            // Resuming from a raised exception: it is uncaught.
            self.output("stderr", &format!("Unhandled exception: {message}"));
            return Outcome::Exited(1);
        }
        loop {
            let Some(text) = self.line().map(|t| t.trim().to_string()) else {
                return Outcome::Exited(0);
            };
            // Execute the statement.
            let mut entered = false;
            if let Some(rest) = text.strip_prefix("let ") {
                if let Some((name, expr)) = rest.split_once('=') {
                    let value = self
                        .eval(expr.trim(), None)
                        .unwrap_or(Val::Str(expr.trim().into()));
                    if let Some(frame) = self.frames.last_mut() {
                        frame.locals.insert(name.trim().to_string(), value);
                    }
                }
            } else if let Some(rest) = text.strip_prefix("print ") {
                let line = self.interpolate(rest);
                self.output("stdout", &line);
            } else if let Some(name) = text.strip_prefix("call ") {
                let target = self
                    .lines
                    .iter()
                    .position(|l| l.trim() == format!("fn {}", name.trim()));
                if let Some(start) = target {
                    // The callee sees (and may change) the caller's variables.
                    let locals = self
                        .frames
                        .last()
                        .map(|f| f.locals.clone())
                        .unwrap_or_default();
                    self.frames.push(Frame {
                        name: name.trim().to_string(),
                        line: start + 1,
                        locals,
                    });
                    entered = true;
                }
            } else if let Some(message) = text.strip_prefix("throw ") {
                if self.filters.iter().any(|f| f == "raised") {
                    self.exception = Some(message.trim().to_string());
                    return Outcome::Stopped("exception", Some(message.trim().to_string()));
                }
                self.output(
                    "stderr",
                    &format!("Unhandled exception: {}", message.trim()),
                );
                return Outcome::Exited(1);
            } else if text == "spin" {
                self.spinning = true;
                return Outcome::Spinning;
            } else if text == "crash" {
                return Outcome::Crashed;
            }
            if !entered && let Some(frame) = self.frames.last_mut() {
                frame.line += 1;
            }
            self.skip_to_statement();
            if self.frames.is_empty() {
                return Outcome::Exited(0);
            }
            // Arrived at a new statement.
            if self.arrive_hits_breakpoint() {
                return Outcome::Stopped("breakpoint", None);
            }
            let depth = self.frames.len();
            let stop = match mode {
                Mode::Continue => false,
                Mode::Into => true,
                Mode::Over(d) => depth <= d,
                Mode::Out(d) => depth < d,
            };
            if stop {
                return Outcome::Stopped("step", None);
            }
        }
    }

    fn interpolate(&self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let Some(end) = rest[start..].find('}') else {
                out.push_str(&rest[start..]);
                return out;
            };
            let expr = &rest[start + 1..start + end];
            match self.eval(expr, None) {
                Ok(v) => out.push_str(&v.plain()),
                Err(_) => out.push_str(&format!("{{{expr}}}")),
            }
            rest = &rest[start + end + 1..];
        }
        out.push_str(rest);
        out
    }

    fn truthy(&self, condition: &str) -> bool {
        for op in ["==", "!=", ">=", "<=", ">", "<"] {
            if let Some((a, b)) = condition.split_once(op) {
                let (Ok(a), Ok(b)) = (self.eval(a.trim(), None), self.eval(b.trim(), None)) else {
                    return false;
                };
                return match (op, a, b) {
                    ("==", a, b) => a == b,
                    ("!=", a, b) => a != b,
                    (op, Val::Int(a), Val::Int(b)) => match op {
                        ">=" => a >= b,
                        "<=" => a <= b,
                        ">" => a > b,
                        _ => a < b,
                    },
                    _ => false,
                };
            }
        }
        matches!(self.eval(condition.trim(), None), Ok(Val::Int(n)) if n != 0)
    }

    /// Evaluate in frame `frame` (1-based, innermost = len) or the
    /// current one.
    fn eval(&self, expression: &str, frame: Option<usize>) -> Result<Val, String> {
        let e = expression.trim();
        if let Ok(n) = e.parse::<i64>() {
            return Ok(Val::Int(n));
        }
        if e.len() >= 2 && e.starts_with('"') && e.ends_with('"') {
            return Ok(Val::Str(e[1..e.len() - 1].to_string()));
        }
        if e.starts_with('{') && e.ends_with('}') {
            let mut fields = BTreeMap::new();
            for part in e[1..e.len() - 1].split(',') {
                if let Some((k, v)) = part.split_once('=') {
                    fields.insert(
                        k.trim().to_string(),
                        v.trim().parse().map_err(|_| "bad field")?,
                    );
                }
            }
            return Ok(Val::Struct(fields));
        }
        for op in ['+', '-', '*'] {
            if let Some((a, b)) = e.rsplit_once(op)
                && !a.trim().is_empty()
            {
                let (Val::Int(a), Val::Int(b)) = (self.eval(a, frame)?, self.eval(b, frame)?)
                else {
                    return Err(format!("cannot apply {op} here"));
                };
                return Ok(Val::Int(match op {
                    '+' => a + b,
                    '-' => a - b,
                    _ => a * b,
                }));
            }
        }
        let locals = match frame {
            Some(f) if f >= 1 => self.frames.get(f - 1),
            _ => self.frames.last(),
        }
        .map(|f| &f.locals);
        let (name, field) = match e.split_once('.') {
            Some((n, f)) => (n, Some(f)),
            None => (e, None),
        };
        let value = locals
            .and_then(|l| l.get(name))
            .ok_or_else(|| format!("name '{name}' is not defined"))?;
        match (field, value) {
            (None, v) => Ok(v.clone()),
            (Some(f), Val::Struct(fields)) => fields
                .get(f)
                .map(|n| Val::Int(*n))
                .ok_or_else(|| format!("no field {f}")),
            (Some(f), _) => Err(format!("no field {f}")),
        }
    }
}

fn norm(path: &Path) -> PathBuf {
    let p: PathBuf = path.components().collect();
    if cfg!(windows) {
        PathBuf::from(p.to_string_lossy().to_lowercase())
    } else {
        p
    }
}
