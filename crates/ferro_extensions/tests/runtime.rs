//! The WebAssembly host against the probe extension: calls, permissions,
//! limits and crash isolation.

mod common;

use std::{path::Path, sync::Arc, time::Duration};

use ferro_extensions::{
    host::HostEnv,
    permissions::{FileAccess, Permissions},
    runtime::{CallError, Context, Limits, Outcome, WasmExtension, WasmSource},
};

fn extension(permissions: Permissions, limits: Limits) -> Option<WasmExtension> {
    let wasm = common::probe()?;
    let mut env = HostEnv::new("probe", permissions);
    env.settings
        .insert("greeting".into(), serde_json::Value::String("hi".into()));
    Some(WasmExtension::new(
        "probe",
        WasmSource::File(wasm),
        Arc::new(env),
        limits,
    ))
}

fn cx(root: Option<&Path>) -> Context {
    Context {
        project_root: root.map(|r| r.to_string_lossy().into_owned()),
        file: None,
        language: Some("rust".into()),
        selection: Some("abc".into()),
        line: Some(0),
    }
}

fn message(outcome: Outcome) -> String {
    outcome.message.map(|(_, m)| m).unwrap_or_default()
}

#[test]
fn actions_run_lazily_and_keep_state() {
    let Some(ext) = extension(Permissions::default(), Limits::default()) else {
        return;
    };
    assert!(!ext.is_loaded(), "nothing is loaded before the first call");
    let outcome = ext.run_action("echo", cx(None)).unwrap();
    assert_eq!(outcome.replace_selection.as_deref(), Some("ABC"));
    assert!(ext.is_loaded());
    assert_eq!(message(ext.run_action("count", cx(None)).unwrap()), "2");
    assert_eq!(
        message(ext.run_action("setting", cx(None)).unwrap()),
        "\"hi\""
    );
    assert_eq!(
        ext.run_action("nope", cx(None)),
        Err(CallError::Failed("unknown action nope".into()))
    );
}

#[test]
fn panels_and_commands() {
    let Some(ext) = extension(Permissions::default(), Limits::default()) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let content = ext.panel_content("stats", cx(Some(dir.path()))).unwrap();
    assert_eq!(content.items.len(), 2);
    assert_eq!(content.items[1].parent.as_deref(), Some("root"));
    assert_eq!(content.items[1].location.as_ref().unwrap().line, 3);
    let outcome = ext.panel_activate("stats", "child", cx(None)).unwrap();
    assert_eq!(message(outcome), "activated child");
    let command = ext.language_server_command("taplo", dir.path()).unwrap();
    assert_eq!(command.program, "taplo-bin");
    assert_eq!(command.args, ["--stdio"]);
    assert_eq!(command.env[0].0, "ROOT");
    let adapter = ext.debug_adapter_command("dlv", dir.path()).unwrap();
    assert_eq!(
        (adapter.program.as_str(), adapter.args[0].as_str()),
        ("dlv", "dap")
    );
}

#[test]
fn the_sandbox_has_no_ambient_access() {
    let Some(ext) = extension(Permissions::default(), Limits::default()) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data.txt"), "secret").unwrap();
    for action in ["read", "list", "write", "process", "network"] {
        match ext.run_action(action, cx(Some(dir.path()))) {
            Err(CallError::Failed(m)) => {
                assert!(m.contains("permission denied"), "{action}: {m}")
            }
            other => panic!("{action}: {other:?}"),
        }
    }
    // No environment variables and no preopened folders through WASI.
    assert_eq!(message(ext.run_action("env", cx(None)).unwrap()), "0");
    assert_eq!(
        message(ext.run_action("wasi-fs", cx(None)).unwrap()),
        "false"
    );
}

#[test]
fn approved_permissions_open_the_project_only() {
    let permissions = Permissions {
        filesystem: FileAccess::Read,
        process: vec!["git".into()],
        network: Vec::new(),
    };
    let Some(ext) = extension(permissions, Limits::default()) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("data.txt"), "contents").unwrap();
    std::fs::write(dir.path().join("outside.txt"), "secret").unwrap();
    assert_eq!(
        message(ext.run_action("read", cx(Some(&root))).unwrap()),
        "contents"
    );
    assert_eq!(
        message(ext.run_action("list", cx(Some(&root))).unwrap()),
        "data.txt"
    );
    match ext.run_action("read-outside", cx(Some(&root))) {
        Err(CallError::Failed(m)) => assert!(m.contains("outside the project"), "{m}"),
        other => panic!("{other:?}"),
    }
    // Read access does not include writing.
    assert!(matches!(
        ext.run_action("write", cx(Some(&root))),
        Err(CallError::Failed(_))
    ));
    if which::which("git").is_ok() {
        let version = message(ext.run_action("process", cx(Some(&root))).unwrap());
        assert!(version.starts_with("git version"), "{version}");
    }
}

#[test]
fn a_crash_is_isolated_and_the_extension_reloads() {
    let Some(ext) = extension(Permissions::default(), Limits::default()) else {
        return;
    };
    assert_eq!(message(ext.run_action("count", cx(None)).unwrap()), "1");
    match ext.run_action("trap", cx(None)) {
        Err(CallError::Crashed(m)) => assert!(m.contains("panicked on purpose"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(ext.last_error().is_some());
    // A fresh instance: its state starts over.
    assert_eq!(message(ext.run_action("count", cx(None)).unwrap()), "1");
}

#[test]
fn endless_loops_hit_the_time_limit() {
    let limits = Limits {
        call_time: Duration::from_millis(300),
        ..Limits::default()
    };
    let Some(ext) = extension(Permissions::default(), limits) else {
        return;
    };
    let started = std::time::Instant::now();
    assert_eq!(
        ext.run_action("loop", cx(None)),
        Err(CallError::Timeout(Duration::from_millis(300)))
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(ext.run_action("echo", cx(None)).is_ok());
}

#[test]
fn memory_hogs_hit_the_memory_limit() {
    let limits = Limits {
        memory: 16 << 20,
        ..Limits::default()
    };
    let Some(ext) = extension(Permissions::default(), limits) else {
        return;
    };
    assert_eq!(
        ext.run_action("hog", cx(None)),
        Err(CallError::OutOfMemory(16 << 20))
    );
    assert!(ext.run_action("echo", cx(None)).is_ok());
}

#[test]
fn repeated_faults_disable_the_extension_until_reset() {
    let Some(ext) = extension(Permissions::default(), Limits::default()) else {
        return;
    };
    for _ in 0..3 {
        assert!(matches!(
            ext.run_action("trap", cx(None)),
            Err(CallError::Crashed(_))
        ));
    }
    assert!(matches!(
        ext.run_action("echo", cx(None)),
        Err(CallError::Disabled(_))
    ));
    assert!(ext.disabled_reason().is_some());
    ext.reset();
    assert!(ext.run_action("echo", cx(None)).is_ok());
}
