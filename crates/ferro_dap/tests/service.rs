//! `DapDebugService` against the in-process fake adapter
//! (`ferro_dap::testing`): sessions, breakpoints, stepping, variables,
//! evaluation, child sessions and adapter crashes.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use ferro_dap::{
    DapDebugService,
    testing::{FakeLauncher, fake_options},
};
use ferro_services::{
    Breakpoint, BreakpointStatus, ConsoleKind, DebugEvent, DebugRequest, DebugService,
    DebugSettings, DebugState, EvaluateContext, RunConfiguration, StepKind,
};

const PROGRAM: &str = "\
# A test program for the fake adapter.
let x = 1
let p = {a=1, b=2}
print x is {x}
call twice
let x = x + 10
print done {x}

fn twice
  let y = x + x
  print twice {y}
end
";

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    program: PathBuf,
    service: DapDebugService,
    events: async_channel::Receiver<DebugEvent>,
    launcher: Arc<FakeLauncher>,
}

fn fixture(program: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let path = root.join("prog.fake");
    std::fs::write(&path, program).unwrap();
    let launcher = Arc::new(FakeLauncher::default());
    let mut options = fake_options(vec![root.clone()]);
    options.state_file = Some(root.join("state").join("debugger.json"));
    let service = DapDebugService::with_launcher(options, launcher.clone());
    let events = service.subscribe();
    Fixture {
        _dir: dir,
        root,
        program: path,
        service,
        events,
        launcher,
    }
}

fn config(arguments: &str) -> RunConfiguration {
    RunConfiguration {
        id: "prog".into(),
        name: "prog".into(),
        kind: "fake".into(),
        command: "prog.fake".into(),
        debug: DebugSettings {
            adapter: "fake".into(),
            attach: false,
            arguments: arguments.into(),
        },
        ..Default::default()
    }
}

impl Fixture {
    fn start(&self, arguments: &str) {
        self.service
            .start(DebugRequest {
                config: config(arguments),
                run_to: None,
            })
            .unwrap();
    }

    /// Wait (up to 10 s) until `done` holds, then return the events seen.
    fn wait(&self, what: &str, done: impl Fn(&DapDebugService) -> bool) -> Vec<DebugEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        loop {
            while let Ok(event) = self.events.try_recv() {
                seen.push(event);
            }
            if done(&self.service) {
                return seen;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {what}; state {:?}, console:\n{}",
                    self.service.state(),
                    self.console_text()
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_paused_at(&self, line: u32) {
        self.wait(&format!("a stop at line {line}"), |s| {
            s.state() == DebugState::Paused
                && s.selected_frame().is_some_and(|(t, f)| {
                    s.threads()
                        .iter()
                        .find(|x| x.id == t)
                        .and_then(|x| x.frames.get(f))
                        .is_some_and(|fr| fr.line == line)
                })
        });
    }

    /// After a resume or step: wait until the program ran (so a later
    /// stop at the same line is a new one).
    fn wait_running(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(event) = self.events.try_recv() {
                if event == DebugEvent::StateChanged(DebugState::Running) {
                    return;
                }
                continue;
            }
            assert!(Instant::now() < deadline, "the program never ran");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_ended(&self) -> Vec<DebugEvent> {
        self.wait("the end of the session", |s| {
            s.state() == DebugState::NotStarted
        })
    }

    fn console_text(&self) -> String {
        self.service
            .console()
            .iter()
            .map(|e| format!("{:?}: {}", e.kind, e.text))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn thread(&self) -> u64 {
        self.service.selected_frame().unwrap().0
    }

    fn top_line(&self) -> u32 {
        let (t, f) = self.service.selected_frame().unwrap();
        let threads = self.service.threads();
        threads.iter().find(|x| x.id == t).unwrap().frames[f].line
    }
}

fn block<T>(f: impl Future<Output = T>) -> T {
    smol::block_on(f)
}

#[test]
fn breakpoints_steps_variables_and_the_end_of_the_program() {
    let f = fixture(PROGRAM);
    // `let p = …` (line 2), and `let y = …` inside `twice` (line 9).
    f.service.toggle_breakpoint(&f.program, 2);
    f.start("");
    f.wait_paused_at(2);
    assert_eq!(
        f.service.breakpoints_in(&f.program)[0].status,
        BreakpointStatus::Verified
    );
    let threads = f.service.threads();
    assert_eq!(threads.len(), 2, "main and worker");
    let main = threads.iter().find(|t| t.name == "main").unwrap();
    assert!(main.paused);
    assert!(
        main.frames.last().unwrap().is_library,
        "runtime::start has no source"
    );
    assert_eq!(f.service.stop_info().unwrap().reason, "breakpoint");

    // Variables: the Locals scope, then its children.
    let scopes = block(f.service.scopes(main.id, 0)).unwrap();
    assert_eq!(scopes[0].name, "Locals");
    let locals = block(f.service.children(scopes[0].reference)).unwrap();
    assert_eq!(locals.len(), 1);
    assert_eq!(
        (locals[0].name.as_str(), locals[0].value.as_str()),
        ("x", "1")
    );

    // Step over `let p`, then the struct can be expanded.
    f.service.step(f.thread(), StepKind::Over).unwrap();
    f.wait_paused_at(3);
    let scopes = block(f.service.scopes(f.thread(), 0)).unwrap();
    let locals = block(f.service.children(scopes[0].reference)).unwrap();
    let p = locals.iter().find(|v| v.name == "p").unwrap();
    assert!(p.is_expandable());
    let fields = block(f.service.children(p.reference)).unwrap();
    assert_eq!(
        fields.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );

    // Evaluate in the console and as a watch.
    let value = block(f.service.evaluate("x + 41", EvaluateContext::Repl)).unwrap();
    assert_eq!(value.value, "42");
    let err = block(f.service.evaluate("nope", EvaluateContext::Watch)).unwrap_err();
    assert!(err.to_string().contains("not defined"), "{err}");

    // Over `print`, into `twice`, out again.
    f.service.step(f.thread(), StepKind::Over).unwrap();
    f.wait_paused_at(4);
    assert!(
        f.console_text().contains("Stdout: x is 1"),
        "{}",
        f.console_text()
    );
    f.service.step(f.thread(), StepKind::Into).unwrap();
    f.wait_paused_at(9);
    let frames = &f.service.threads()[0].frames;
    assert_eq!(frames[0].name, "twice");
    assert_eq!(frames[1].name, "main");
    f.service.step(f.thread(), StepKind::Out).unwrap();
    f.wait_paused_at(5);

    // Set Value on a local, then run to the end.
    let scopes = block(f.service.scopes(f.thread(), 0)).unwrap();
    assert_eq!(
        block(f.service.set_variable(scopes[0].reference, "x", "5")).unwrap(),
        "5"
    );
    f.service.resume(f.thread()).unwrap();
    let events = f.wait_ended();
    assert!(events.contains(&DebugEvent::Ended(None)), "{events:?}");
    let console = f.console_text();
    assert!(console.contains("Stdout: done 15"), "{console}");
    assert!(console.contains("exit code 0"), "{console}");
    assert!(f.service.threads().is_empty());
    assert_eq!(
        f.service.breakpoints_in(&f.program)[0].status,
        BreakpointStatus::Inactive
    );
}

#[test]
fn conditions_hit_counts_and_logpoints() {
    let program = "\
let i = 0
call tick
call tick
call tick
call tick
call tick
call tick
print end
fn tick
  let i = i + 1
  print tick {i}
end
";
    let f = fixture(program);
    // A logpoint on `print tick` and a conditional stop on `let i`.
    f.service.update_breakpoint(Breakpoint {
        log_message: Some("log i={i}".into()),
        ..Breakpoint::new(&f.program, 10)
    });
    f.service.update_breakpoint(Breakpoint {
        condition: Some("i == 2".into()),
        ..Breakpoint::new(&f.program, 9)
    });
    f.start("");
    f.wait_paused_at(9);
    let i = block(f.service.evaluate("i", EvaluateContext::Repl)).unwrap();
    assert_eq!(
        i.value, "2",
        "stops when the condition holds before the line runs"
    );
    assert_eq!(
        f.console_text().matches("log i=").count(),
        2,
        "{}",
        f.console_text()
    );

    // A hit condition replaces the condition: the 2nd hit from now.
    f.service.update_breakpoint(Breakpoint {
        hit_condition: Some("2".into()),
        ..Breakpoint::new(&f.program, 9)
    });
    // The adapter got the new breakpoints while paused.
    f.wait("the breakpoints re-sent", |s| {
        s.breakpoints_in(&f.program)
            .iter()
            .all(|b| b.status == BreakpointStatus::Verified)
    });
    f.service.resume(f.thread()).unwrap();
    f.wait_running();
    f.wait_paused_at(9);
    let i = block(f.service.evaluate("i", EvaluateContext::Repl)).unwrap();
    assert_eq!(i.value, "4", "the second hit after the change");

    // Muted: nothing stops, logpoints are quiet.
    f.service.set_breakpoints_muted(true);
    let logs = f.console_text().matches("log i=").count();
    f.service.resume(f.thread()).unwrap();
    f.wait_ended();
    assert_eq!(f.console_text().matches("log i=").count(), logs);
}

#[test]
fn unverified_breakpoints_and_run_to_cursor() {
    let f = fixture(PROGRAM);
    // Line 0 is a comment, line 7 is blank: the adapter refuses them.
    f.service.toggle_breakpoint(&f.program, 0);
    f.service.toggle_breakpoint(&f.program, 1);
    f.start("");
    f.wait_paused_at(1);
    let statuses: Vec<_> = f
        .service
        .breakpoints_in(&f.program)
        .into_iter()
        .map(|b| (b.line, b.status))
        .collect();
    assert!(
        matches!(&statuses[0], (0, BreakpointStatus::Unverified(Some(m))) if m.contains("no code"))
    );
    assert_eq!(statuses[1], (1, BreakpointStatus::Verified));

    f.service.run_to_cursor(f.thread(), &f.program, 5).unwrap();
    f.wait_paused_at(5);
    assert_eq!(f.top_line(), 5);
    // The one-shot breakpoint is gone: the program runs to its end.
    f.service.resume(f.thread()).unwrap();
    f.wait_ended();
}

#[test]
fn exceptions_stop_with_the_raised_filter() {
    let f = fixture("let a = 1\nthrow bad things\nprint never\n");
    f.start("");
    f.wait("the exception filters", |s| {
        !s.exception_breakpoints().is_empty()
    });
    // Without "raised" the exception ends the program with exit code 1.
    f.wait_ended();
    assert!(f.console_text().contains("Unhandled exception: bad things"));
    assert!(f.console_text().contains("exit code 1"));
    let filters = f.service.exception_breakpoints();
    assert!(filters.iter().any(|e| e.id == "uncaught" && e.enabled));
    assert!(filters.iter().any(|e| e.id == "raised" && !e.enabled));

    f.service.set_exception_breakpoint("raised", true);
    f.start("");
    f.wait_paused_at(1);
    let stop = f.service.stop_info().unwrap();
    assert_eq!(stop.reason, "exception");
    assert_eq!(stop.description.as_deref(), Some("bad things"));
    assert!(
        f.service
            .console()
            .iter()
            .any(|e| e.kind == ConsoleKind::Error && e.text == "bad things")
    );
    f.service.resume(f.thread()).unwrap();
    f.wait_ended();
}

#[test]
fn pause_and_stop_a_running_program() {
    let f = fixture("let a = 1\nspin\nprint never\n");
    f.start("");
    f.wait("running", |s| s.state() == DebugState::Running);
    f.service.pause(0).unwrap();
    f.wait_paused_at(1);
    assert_eq!(f.service.stop_info().unwrap().reason, "pause");
    f.service.resume(f.thread()).unwrap();
    f.wait("running again", |s| s.state() == DebugState::Running);
    f.service.stop();
    let events = f.wait_ended();
    assert!(events.contains(&DebugEvent::Ended(None)), "{events:?}");
    assert!(!f.console_text().contains("never"));
}

#[test]
fn stop_on_entry_and_a_second_session() {
    let f = fixture(PROGRAM);
    f.start(r#"{"stopOnEntry": true}"#);
    f.wait_paused_at(1);
    assert_eq!(f.service.stop_info().unwrap().reason, "entry");
    assert!(
        f.service
            .start(DebugRequest {
                config: config(""),
                run_to: None
            })
            .is_err(),
        "one session at a time"
    );
    f.service.stop();
    f.wait_ended();
    f.start("");
    f.wait_ended();
    assert_eq!(
        f.launcher
            .launched
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
}

#[test]
fn an_adapter_crash_ends_the_session_with_an_explanation() {
    let f = fixture("let a = 1\ncrash\n");
    f.service.toggle_breakpoint(&f.program, 1);
    f.start("");
    f.wait_paused_at(1);
    f.service.step(f.thread(), StepKind::Over).unwrap();
    let events = f.wait_ended();
    let message = events
        .iter()
        .find_map(|e| match e {
            DebugEvent::Ended(Some(m)) => Some(m.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("an explanation in {events:?}"));
    assert!(message.contains("stopped unexpectedly"), "{message}");
    assert!(message.contains("exit code 101"), "{message}");
    assert!(message.contains("crashed on purpose"), "{message}");
    // Requests after the crash fail instead of hanging.
    assert!(block(f.service.evaluate("a", EvaluateContext::Repl)).is_err());
    // The service still works.
    std::fs::write(&f.program, "print again\n").unwrap();
    f.start("");
    f.wait_ended();
    assert!(f.console_text().contains("again"));
}

#[test]
fn a_launch_error_is_reported() {
    let f = fixture(PROGRAM);
    std::fs::remove_file(&f.program).unwrap();
    f.start("");
    let events = f.wait_ended();
    assert!(
        events.iter().any(
            |e| matches!(e, DebugEvent::Ended(Some(m)) if m.contains("cannot read the program"))
        ),
        "{events:?}"
    );
}

#[test]
fn child_sessions_from_start_debugging() {
    let f = fixture(PROGRAM);
    f.service.toggle_breakpoint(&f.program, 3);
    f.start(r#"{"spawnChild": true}"#);
    f.wait_paused_at(3);
    let thread = f.thread();
    assert_ne!(thread >> 40, 0, "the stop is in the child session");
    assert_eq!(
        f.launcher
            .launched
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let x = block(f.service.evaluate("x", EvaluateContext::Hover)).unwrap();
    assert_eq!(x.value, "1");
    f.service.resume(thread).unwrap();
    f.wait("the child to finish", |s| {
        s.threads().is_empty() || s.state() == DebugState::NotStarted
    });
    f.service.stop();
    f.wait_ended();
    assert!(f.console_text().contains("done 11"), "{}", f.console_text());
}

#[test]
fn breakpoints_and_watches_are_kept_between_sessions() {
    let f = fixture(PROGRAM);
    f.service.update_breakpoint(Breakpoint {
        condition: Some("x > 0".into()),
        enabled: false,
        ..Breakpoint::new(&f.program, 3)
    });
    f.service.add_watch("x + 1");
    f.service.set_exception_breakpoint("raised", true);
    let state = f.root.join("state").join("debugger.json");
    assert!(state.is_file());

    let launcher = Arc::new(FakeLauncher::default());
    let mut options = fake_options(vec![f.root.clone()]);
    options.state_file = Some(state);
    let again = DapDebugService::with_launcher(options, launcher);
    let bp = &again.breakpoints_in(&f.program)[0];
    assert!(!bp.enabled);
    assert_eq!(bp.condition.as_deref(), Some("x > 0"));
    assert_eq!(again.watches(), ["x + 1"]);

    // Lines inserted above move the breakpoint.
    again.shift_breakpoints(&f.program, 1, 2);
    assert_eq!(again.breakpoints_in(&f.program)[0].line, 5);
    again.remove_watch(0);
    assert!(again.watches().is_empty());
}

#[test]
fn starting_refuses_bad_configurations_up_front() {
    let f = fixture(PROGRAM);
    let mut c = config("");
    c.debug.arguments = "not json".into();
    assert!(
        f.service
            .start(DebugRequest {
                config: c,
                run_to: None
            })
            .is_err()
    );
    assert_eq!(f.service.state(), DebugState::NotStarted);
    let _ = Path::new("");
}
