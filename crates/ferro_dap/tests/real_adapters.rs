//! Debugging with real adapters, when they are installed.
//!
//! Each test looks for its adapter and is skipped (with a note) when it is
//! missing, unless `FERRO_DAP_REQUIRE` names it (`debugpy`, `js-debug`,
//! `delve`, `codelldb`, `lldb-dap`, `gdb`, `netcoredbg`, or `all`), which CI
//! sets where it installs them. `FERRO_DAP_INSTALL_DIR` points at a folder
//! laid out like `<data>/debuggers`; `FERRO_DAP_PYTHON` at an interpreter
//! with debugpy.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use ferro_dap::{DapDebugService, DapOptions, adapters};
use ferro_services::{
    DebugEvent, DebugRequest, DebugService, DebugSettings, DebugState, EvaluateContext,
    RunConfiguration, StepKind,
};

fn required(adapter: &str) -> bool {
    std::env::var("FERRO_DAP_REQUIRE")
        .map(|v| {
            v.split(',')
                .any(|x| x.trim() == adapter || x.trim() == "all")
        })
        .unwrap_or(false)
}

fn install_dir() -> Option<PathBuf> {
    std::env::var_os("FERRO_DAP_INSTALL_DIR").map(PathBuf::from)
}

/// Skip unless `adapter` resolves.
fn available(adapter: &str, python: Option<&str>) -> bool {
    let dir = install_dir();
    let cx = adapters::ResolveContext {
        install_dir: dir.as_deref(),
        python,
        ..Default::default()
    };
    match adapters::resolve(adapter, &cx) {
        Ok(_) => true,
        Err(err) => {
            assert!(!required(adapter), "{adapter} is required: {err:#}");
            eprintln!("skipping: {err:#}");
            false
        }
    }
}

fn service(root: &Path) -> DapDebugService {
    DapDebugService::new(DapOptions {
        roots: vec![root.to_path_buf()],
        install_dir: install_dir(),
        request_timeout: Duration::from_secs(30),
        ..Default::default()
    })
}

fn wait(service: &DapDebugService, what: &str, done: impl Fn(&DapDebugService) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done(service) {
        if Instant::now() > deadline {
            let console: Vec<String> = service.console().into_iter().map(|e| e.text).collect();
            panic!("timed out waiting for {what}:\n{}", console.join("\n"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn top(service: &DapDebugService) -> (u64, u32, String) {
    let (thread, frame) = service.selected_frame().expect("a selected frame");
    let threads = service.threads();
    let f = &threads.iter().find(|t| t.id == thread).unwrap().frames[frame];
    (thread, f.line, f.name.clone())
}

fn wait_stop(service: &DapDebugService, events: &async_channel::Receiver<DebugEvent>, line: u32) {
    // A new stop: the program ran since the last one.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match events.try_recv() {
            Ok(DebugEvent::StateChanged(DebugState::Running | DebugState::Starting)) => break,
            Ok(_) => {}
            Err(_) => {
                assert!(Instant::now() < deadline, "the program never ran");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    wait(service, &format!("a stop at line {line}"), |s| {
        s.state() == DebugState::Paused && s.selected_frame().is_some() && top(s).1 == line
    });
}

#[test]
fn debugpy_breakpoints_steps_variables_and_evaluation() {
    let python = std::env::var("FERRO_DAP_PYTHON").ok();
    if !available("debugpy", python.as_deref()) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dunce(dir.path());
    let script = root.join("app.py");
    std::fs::write(
        &script,
        "\
def greet(name):
    message = 'Hello, ' + name
    return message


people = {'first': 'Ada', 'second': 'Grace'}
for key in people:
    text = greet(people[key])
    print(text)
print('done')
",
    )
    .unwrap();
    let service = service(&root);
    let events = service.subscribe();
    service.toggle_breakpoint(&script, 7); // text = greet(...)
    let config = RunConfiguration {
        id: "app".into(),
        name: "app".into(),
        kind: "python".into(),
        command: format!(
            "{} app.py",
            python.clone().unwrap_or_else(|| "python".into())
        ),
        debug: DebugSettings::default(),
        ..Default::default()
    };
    service
        .start(DebugRequest {
            config,
            run_to: None,
        })
        .unwrap();
    wait_stop(&service, &events, 7);
    assert!(
        service.breakpoints_in(&script)[0].status == ferro_services::BreakpointStatus::Verified
    );

    // Locals hold the dictionary, which expands.
    let (thread, _, _) = top(&service);
    let scopes = smol::block_on(service.scopes(thread, 0)).unwrap();
    assert!(
        scopes.iter().any(|s| s.name.contains("Locals")),
        "{scopes:?}"
    );
    let locals = smol::block_on(service.children(scopes[0].reference)).unwrap();
    let people = locals.iter().find(|v| v.name == "people").expect("people");
    assert!(people.is_expandable());
    let entries = smol::block_on(service.children(people.reference)).unwrap();
    assert!(
        entries.iter().any(|v| v.value.contains("Ada")),
        "{entries:?}"
    );

    // Evaluation in the frame.
    let value =
        smol::block_on(service.evaluate("people[key] + '!'", EvaluateContext::Repl)).unwrap();
    assert_eq!(value.value, "'Ada!'");
    assert!(smol::block_on(service.evaluate("nope", EvaluateContext::Repl)).is_err());

    // Into greet, over a line, out.
    service.step(thread, StepKind::Into).unwrap();
    wait_stop(&service, &events, 1);
    assert_eq!(top(&service).2, "greet");
    service.step(thread, StepKind::Over).unwrap();
    wait_stop(&service, &events, 2);
    service.step(thread, StepKind::Out).unwrap();
    wait(&service, "back in the loop", |s| {
        s.state() == DebugState::Paused && s.selected_frame().is_some() && top(s).2 == "<module>"
    });

    // A conditional breakpoint only for Grace, then the end.
    service.update_breakpoint(ferro_services::Breakpoint {
        condition: Some("key == 'second'".into()),
        ..ferro_services::Breakpoint::new(&script, 8)
    });
    service.remove_breakpoint(&script, 7);
    service.resume(thread).unwrap();
    wait_stop(&service, &events, 8);
    let text = smol::block_on(service.evaluate("text", EvaluateContext::Hover)).unwrap();
    assert_eq!(text.value, "'Hello, Grace'");
    service.resume(top(&service).0).unwrap();
    wait(&service, "the end", |s| s.state() == DebugState::NotStarted);
    let console: Vec<String> = service.console().into_iter().map(|e| e.text).collect();
    assert!(console.iter().any(|l| l == "Hello, Ada"), "{console:?}");
    assert!(console.iter().any(|l| l == "done"), "{console:?}");
}

#[test]
fn debugpy_exceptions_and_a_killed_adapter() {
    let python = std::env::var("FERRO_DAP_PYTHON").ok();
    if !available("debugpy", python.as_deref()) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dunce(dir.path());
    std::fs::write(
        root.join("boom.py"),
        "import time\nx = 1\nraise ValueError('boom')\n",
    )
    .unwrap();
    let service = service(&root);
    let events = service.subscribe();
    let config = RunConfiguration {
        id: "boom".into(),
        name: "boom".into(),
        kind: "python".into(),
        command: format!("{} boom.py", python.unwrap_or_else(|| "python".into())),
        ..Default::default()
    };
    service
        .start(DebugRequest {
            config: config.clone(),
            run_to: None,
        })
        .unwrap();
    // debugpy stops on uncaught exceptions by default.
    wait(&service, "the exception", |s| {
        s.stop_info().is_some_and(|i| i.reason == "exception")
    });
    let filters = service.exception_breakpoints();
    assert!(filters.iter().any(|f| f.id == "uncaught"), "{filters:?}");
    service.stop();
    wait(&service, "the end", |s| s.state() == DebugState::NotStarted);
    let ended: Vec<DebugEvent> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    assert!(ended.contains(&DebugEvent::Ended(None)), "{ended:?}");
}

/// Temp folders on Windows may come as 8.3 short names; debuggers report
/// long ones.
fn dunce(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text).to_string())
}
