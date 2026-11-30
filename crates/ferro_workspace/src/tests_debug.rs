//! Headless tests for Stage 10 in the window: a project on disk debugged
//! through `ferro_dap::DapDebugService` and the in-process fake adapter
//! (`ferro_dap::testing`) — Debug from the run selector, the execution
//! point and inline values in the editor, stepping actions, the Debug tool
//! window, Evaluate Expression, watches, an adapter crash, and breakpoints
//! following edits. The mock session (`--demo`) is covered too.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use ferro_dap::testing::{FakeLauncher, fake_options};
use ferro_services::{
    ConsoleKind, DebugSettings, DebugState, RunConfiguration, Services, TextPos, mock::MockConfig,
};
use ferro_settings::{Paths, Settings};
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, Focusable as _, TestAppContext};

use crate::{
    AppState,
    actions::{AddToWatches, Debug, EvaluateExpression, StepInto, StepOut, StepOver, Stop},
    editor::EditorPanel,
    panels::debug::{DebugTab, DebugView},
    projects,
    tool_window::ToolWindowKind,
    workspace::Workspace,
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

fn setup(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        ferro_ui::init(cx);
        let root = std::env::temp_dir().join(format!("ferro-debug-test-{}", std::process::id()));
        let settings = Settings {
            locale: ferro_i18n::Locale::En,
            ..Settings::default()
        };
        AppState::init(settings, Paths::under(&root), false, cx);
        crate::init(cx);
    });
}

fn wait_until(
    cx: &mut TestAppContext,
    what: &str,
    mut done: impl FnMut(&mut TestAppContext) -> bool,
) {
    let started = Instant::now();
    loop {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Opened {
    window: AnyWindowHandle,
    ws: Entity<Workspace>,
    services: Services,
    root: PathBuf,
    program: PathBuf,
    _dir: tempfile::TempDir,
}

fn open(cx: &mut TestAppContext, program: &str) -> Opened {
    setup(cx);
    let dir = tempfile::tempdir().unwrap();
    let root = PathBuf::from(
        dir.path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .trim_start_matches(r"\\?\"),
    );
    let path = root.join("prog.fake");
    fs::write(&path, program).unwrap();
    let (window, ws, services) = cx.update(|cx| {
        let (mut services, _) = projects::project_services_with(
            vec![root.clone()],
            crate::lsp::options(cx),
            ferro_index::IndexOptions::default(),
            Arc::new(ferro_lsp::testing::FakeLauncher {
                state: Arc::new(ferro_lsp::testing::FakeState::default()),
            }),
        )
        .unwrap();
        services.debug = Arc::new(ferro_dap::DapDebugService::with_launcher(
            fake_options(vec![root.clone()]),
            Arc::new(FakeLauncher::default()),
        ));
        // A run configuration debugged by the fake adapter.
        services
            .run
            .save_configuration(RunConfiguration {
                id: "prog".into(),
                name: "prog".into(),
                kind: "fake".into(),
                command: "prog.fake".into(),
                debug: DebugSettings {
                    adapter: "fake".into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .unwrap();
        let (window, ws) = crate::open_workspace(services.clone(), cx).unwrap();
        (window, ws, services)
    });
    cx.run_until_parked();
    cx.update_window(window, |_, _, cx| {
        ws.update(cx, |ws, cx| {
            ws.reload_run_configs(cx);
            ws.selected_run = ws.run_configs.iter().position(|c| c.id == "prog").unwrap();
        })
    })
    .unwrap();
    Opened {
        window,
        ws,
        services,
        root,
        program: path,
        _dir: dir,
    }
}

fn open_file(cx: &mut TestAppContext, o: &Opened, path: &Path) -> Entity<EditorPanel> {
    let path = path.to_path_buf();
    cx.update_window(o.window, |_, w, cx| {
        o.ws.update(cx, |ws, cx| ws.open_file(path, w, cx))
    })
    .unwrap();
    let editor = cx
        .read(|cx| o.ws.read(cx).active_editor_entity())
        .expect("an active editor");
    wait_until(cx, "the file", |cx| {
        cx.read(|cx| editor.read(cx).is_loaded())
    });
    editor
}

fn with_editor<R>(
    cx: &mut TestAppContext,
    o: &Opened,
    editor: &Entity<EditorPanel>,
    f: impl FnOnce(&mut EditorPanel, &mut gpui_kit::Window, &mut gpui_kit::Context<EditorPanel>) -> R,
) -> R {
    let result = cx
        .update_window(o.window, |_, window, cx| {
            editor.update(cx, |e, cx| f(e, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    result
}

fn dispatch(cx: &mut TestAppContext, o: &Opened, action: impl gpui_kit::Action) {
    let ws = o.ws.clone();
    cx.update_window(o.window, |_, window, cx| {
        let handle = ws.read(cx).focus_handle(cx);
        handle.focus(window, cx);
        window.dispatch_action(Box::new(action), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn debug_view(cx: &mut TestAppContext, o: &Opened) -> Entity<DebugView> {
    cx.update_window(o.window, |_, w, cx| {
        o.ws.update(cx, |ws, cx| {
            ws.tool_window_body::<DebugView>(ToolWindowKind::Debug, w, cx)
        })
    })
    .unwrap()
    .expect("the Debug tool window")
}

fn execution_line(cx: &mut TestAppContext, o: &Opened) -> Option<u32> {
    let editor = cx.read(|cx| o.ws.read(cx).active_editor_entity())?;
    cx.read(|cx| editor.read(cx).execution_point().map(|p| p.line))
}

fn wait_paused_at(cx: &mut TestAppContext, o: &Opened, line: u32) {
    wait_until(cx, &format!("a stop at line {line}"), |cx| {
        o.services.debug.state() == DebugState::Paused && execution_line(cx, o) == Some(line)
    });
}

#[gpui_kit::test]
fn debugging_from_the_window(cx: &mut TestAppContext) {
    let o = open(cx, PROGRAM);
    let editor = open_file(cx, &o, &o.program);
    // A breakpoint from the glyph margin on `call twice`.
    with_editor(cx, &o, &editor, |e, _, cx| e.toggle_breakpoint(4, cx));

    dispatch(cx, &o, Debug);
    wait_paused_at(cx, &o, 4);
    assert!(cx.read(|cx| {
        o.ws.read(cx)
            .is_tool_window_visible(ToolWindowKind::Debug, cx)
    }));
    let point = cx.read(|cx| editor.read(cx).execution_point()).unwrap();
    assert!(point.top);

    // Inline values for the lines above the execution point.
    wait_until(cx, "inline values", |cx| {
        cx.read(|cx| {
            editor
                .read(cx)
                .inline_values()
                .iter()
                .any(|h| h.line == 1 && h.label == "x = 1")
        })
    });

    // The Debug tool window shows the stop and the locals.
    let view = debug_view(cx, &o);
    wait_until(cx, "locals", |cx| {
        cx.read(|cx| {
            let v = view.read(cx);
            v.variable_rows().iter().any(|p| {
                v.variable_at(p)
                    .is_some_and(|x| x.name == "x" && x.value == "1")
            })
        })
    });
    assert_eq!(cx.read(|cx| view.read(cx).state()), DebugState::Paused);

    // Step into `twice`, then out again.
    dispatch(cx, &o, StepInto);
    wait_paused_at(cx, &o, 9);
    let frames = cx.read(|cx| view.read(cx).threads()[0].frames.clone());
    assert_eq!(frames[0].name, "twice");
    dispatch(cx, &o, StepOut);
    wait_paused_at(cx, &o, 5);
    dispatch(cx, &o, StepOver);
    wait_paused_at(cx, &o, 6);

    // Evaluate Expression takes the expression at the caret.
    with_editor(cx, &o, &editor, |e, w, cx| {
        e.go_to(TextPos::new(5, 5), w, cx)
    });
    let focus = editor.clone();
    cx.update_window(o.window, |_, w, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(w, cx);
    })
    .unwrap();
    dispatch(cx, &o, EvaluateExpression);
    assert_eq!(cx.read(|cx| view.read(cx).tab()), DebugTab::Console);
    assert_eq!(cx.read(|cx| view.read(cx).console_input(cx)), "x");
    cx.update_window(o.window, |_, _, cx| {
        view.update(cx, |v, cx| v.evaluate("x * 2", cx))
    })
    .unwrap();
    wait_until(cx, "the result", |cx| {
        cx.read(|cx| {
            view.read(cx)
                .console_lines()
                .iter()
                .any(|l| l.kind == ConsoleKind::Result && l.text.starts_with("22"))
        })
    });

    // Add to Watches with the same expression.
    with_editor(cx, &o, &editor, |e, w, cx| {
        e.go_to(TextPos::new(5, 5), w, cx)
    });
    dispatch(cx, &o, AddToWatches);
    assert_eq!(o.services.debug.watches(), ["x"]);
    wait_until(cx, "the watch", |cx| {
        cx.read(|cx| {
            view.read(cx).watches()[0]
                .value
                .as_ref()
                .is_some_and(|v| v.as_ref().is_ok_and(|v| v.value == "11"))
        })
    });

    // Debug again resumes (VS Code's F5); the program ends.
    dispatch(cx, &o, Debug);
    wait_until(cx, "the end", |_| {
        o.services.debug.state() == DebugState::NotStarted
    });
    assert_eq!(execution_line(cx, &o), None);
    assert!(
        o.services
            .debug
            .console()
            .iter()
            .any(|l| l.text == "done 11")
    );
}

#[gpui_kit::test]
fn an_adapter_crash_is_explained_and_the_window_survives(cx: &mut TestAppContext) {
    let o = open(cx, "let a = 1\ncrash\n");
    let editor = open_file(cx, &o, &o.program);
    with_editor(cx, &o, &editor, |e, _, cx| e.toggle_breakpoint(1, cx));
    dispatch(cx, &o, Debug);
    wait_paused_at(cx, &o, 1);
    dispatch(cx, &o, StepOver);
    wait_until(cx, "the crash", |_| {
        o.services.debug.state() == DebugState::NotStarted
    });
    let view = debug_view(cx, &o);
    let message = cx.read(|cx| view.read(cx).message().cloned()).unwrap();
    assert!(message.contains("stopped unexpectedly"), "{message}");
    // The window still works: debug again, stop.
    fs::write(&o.program, "spin\n").unwrap();
    dispatch(cx, &o, Debug);
    wait_until(cx, "running", |_| {
        o.services.debug.state() == DebugState::Running
    });
    dispatch(cx, &o, Stop);
    wait_until(cx, "stopped", |_| {
        o.services.debug.state() == DebugState::NotStarted
    });
}

#[gpui_kit::test]
fn breakpoints_follow_inserted_lines(cx: &mut TestAppContext) {
    let o = open(cx, PROGRAM);
    let editor = open_file(cx, &o, &o.program);
    with_editor(cx, &o, &editor, |e, _, cx| e.toggle_breakpoint(4, cx));
    // A new line at the start of line 2 pushes the breakpoint down.
    with_editor(cx, &o, &editor, |e, w, cx| {
        e.go_to(TextPos::new(2, 0), w, cx)
    });
    let focus = editor.clone();
    cx.update_window(o.window, |_, w, cx| {
        let handle = focus.read(cx).focus_handle(cx);
        handle.focus(w, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(o.window, "enter");
    cx.run_until_parked();
    let lines: Vec<u32> = o
        .services
        .debug
        .breakpoints_in(&o.program)
        .iter()
        .map(|b| b.line)
        .collect();
    assert_eq!(lines, [5]);
    assert!(cx.read(|cx| editor.read(cx).breakpoints().iter().any(|b| b.line == 5)));
    let _ = &o.root;
}

#[gpui_kit::test]
fn the_demo_session_steps_and_resumes(cx: &mut TestAppContext) {
    setup(cx);
    let services = crate::mock_services();
    let _ = MockConfig::instant();
    let for_ws = services.clone();
    let (window, ws) = cx.update(|cx| crate::open_workspace(for_ws, cx).unwrap());
    cx.run_until_parked();
    let o = Opened {
        window,
        ws,
        services: services.clone(),
        root: PathBuf::new(),
        program: PathBuf::new(),
        _dir: tempfile::tempdir().unwrap(),
    };
    // The mock starts paused in `greet`; F10 steps, F5 resumes.
    assert_eq!(services.debug.state(), DebugState::Paused);
    dispatch(cx, &o, StepOver);
    assert_eq!(services.debug.threads()[0].frames[0].line, 12);
    dispatch(cx, &o, Debug);
    assert_eq!(services.debug.state(), DebugState::Running);
    dispatch(cx, &o, Stop);
    assert_eq!(services.debug.state(), DebugState::NotStarted);
}
