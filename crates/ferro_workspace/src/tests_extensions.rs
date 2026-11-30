//! Headless tests for Stage 11 in the window: Language Packs of built-in
//! extensions, an extension action from the Command Palette list run on
//! the editor's selection, the Extensions tool window, snippets in
//! completion, the Settings page, and run templates.

use std::path::{Path, PathBuf};

use ferro_services::{Services, mock::MockConfig};
use ferro_settings::{Paths, Settings};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Point, TestAppContext, WindowBounds,
    WindowOptions, px, size,
};

use crate::{
    AppState,
    extensions::{self, RunExtensionAction},
    panels::extensions::{ExtensionPanelsView, PanelState},
    tool_window::ToolWindowKind,
    workspace::Workspace,
};

fn setup(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        ferro_ui::init(cx);
        let root = std::env::temp_dir().join(format!("ferro-ext-test-{}", std::process::id()));
        let settings = Settings {
            locale: ferro_i18n::Locale::En,
            ..Settings::default()
        };
        AppState::init(settings, Paths::under(&root), false, cx);
        crate::init(cx);
    });
}

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workspace>) {
    setup(cx);
    let services = Services::mock(MockConfig::instant());
    let opened = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1400.), px(900.)),
                })),
                ..Default::default()
            },
            cx,
            move |window, cx| Workspace::build(services, window, cx),
        )
        .expect("open workspace window")
    });
    cx.run_until_parked();
    opened
}

fn with<R>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    ws: &Entity<Workspace>,
    f: impl FnOnce(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>) -> R,
) -> R {
    let result = cx
        .update_window(window, |_, window, cx| {
            ws.update(cx, |ws, cx| f(ws, window, cx))
        })
        .expect("window is open");
    cx.run_until_parked();
    result
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Build the toolbox sample and install it as a development extension
/// (approved). `false` when `wasm32-wasip2` is not available.
fn install_toolbox() -> bool {
    let sample = repo().join("extensions/samples/toolbox");
    let target = repo().join("target/extensions");
    let built = std::process::Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", "wasm32-wasip2", "--quiet"])
        .env("CARGO_TARGET_DIR", &target)
        .env_remove("RUSTFLAGS")
        .current_dir(&sample)
        .status()
        .is_ok_and(|s| s.success());
    if !built {
        assert!(
            std::env::var_os("FERRO_EXT_REQUIRE").is_none(),
            "cannot build the toolbox sample"
        );
        eprintln!("skipped: wasm32-wasip2 is not installed");
        return false;
    }
    let dir = std::env::temp_dir().join(format!("ferro-ext-toolbox-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(sample.join("extension.toml"), dir.join("extension.toml")).unwrap();
    std::fs::copy(
        target.join("wasm32-wasip2/release/toolbox.wasm"),
        dir.join("extension.wasm"),
    )
    .unwrap();
    extensions::manager().install_dev(&dir, true).unwrap();
    true
}

/// Wait for background work (extension calls run on other threads).
fn settle(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let started = std::time::Instant::now();
    while !done(cx) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "timed out"
        );
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[gpui_kit::test]
fn builtin_extensions_provide_language_packs(cx: &mut TestAppContext) {
    let _ = open(cx);
    for (file, id) in [
        ("init.lua", "lua"),
        ("app.rb", "ruby"),
        ("run.sh", "bash"),
        ("q.sql", "sql"),
        ("ci.yaml", "yaml"),
    ] {
        assert_eq!(crate::languages::language_for(Path::new(file)), id);
    }
    let rows = crate::extensions_page::summary();
    for id in [
        "lang-lua",
        "lang-ruby",
        "lang-bash",
        "lang-sql",
        "lang-yaml",
    ] {
        let row = rows.iter().find(|r| r.0 == id).expect(id);
        assert!(row.1, "{id} enabled");
        assert!(!row.2, "{id} needs no approval (built in)");
    }
}

#[gpui_kit::test]
fn an_extension_action_replaces_the_selection(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    if !install_toolbox() {
        return;
    }
    cx.update(extensions::apply_changes);
    // Listed in the Command Palette, with its extension as category.
    let items = crate::quick_open::command_items("sort lines", &[], &[]);
    assert!(
        items.iter().any(|i| matches!(
            i,
            crate::quick_open::QuickOpenItem::Command { id, category, .. }
                if *id == "ext:toolbox/sort-lines" && category.as_ref() == "Toolbox"
        )),
        "command palette lists the action"
    );

    let root = cx.read(|cx| ws.read(cx).services.project.roots()[0].clone());
    with(cx, window, &ws, |ws, w, cx| {
        ws.open_file(root.join("README.md"), w, cx)
    });
    let editor = cx
        .read(|cx| ws.read(cx).active_editor_entity())
        .expect("editor");
    let text = cx.read(|cx| editor.read(cx).text(cx).unwrap());
    let first_line = text.lines().next().unwrap().to_string();
    cx.update_window(window, |_, w, cx| {
        editor.update(cx, |e, cx| e.select(0..first_line.len(), w, cx))
    })
    .unwrap();
    with(cx, window, &ws, |ws, w, cx| {
        ws.run_extension_action(
            &RunExtensionAction {
                extension: "toolbox".into(),
                action: "upper-case".into(),
            },
            w,
            cx,
        )
    });
    let upper = first_line.to_uppercase();
    settle(cx, |cx| {
        cx.read(|cx| editor.read(cx).text(cx).unwrap())
            .starts_with(&upper)
    });
}

#[gpui_kit::test]
fn the_extensions_tool_window_shows_panels(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    if !install_toolbox() {
        return;
    }
    cx.update(extensions::apply_changes);
    let view = with(cx, window, &ws, |ws, w, cx| {
        ws.toggle_tool_window(ToolWindowKind::Extensions, w, cx);
        ws.tool_window_body::<ExtensionPanelsView>(ToolWindowKind::Extensions, w, cx)
    })
    .expect("extensions tool window");
    let panels = cx.read(|cx| view.read(cx).panels());
    assert!(
        panels
            .iter()
            .any(|(e, p, t)| e == "toolbox" && p == "stats" && t == "Project Statistics")
    );
    let ix = panels.iter().position(|(e, _, _)| e == "toolbox").unwrap();
    view.update(cx, |v, cx| v.select_panel(ix, cx));
    // The mock project's root is not on disk: the extension reports it.
    settle(cx, |cx| {
        !matches!(
            cx.read(|cx| view.read(cx).state().clone()),
            PanelState::Loading
        )
    });
    match cx.read(|cx| view.read(cx).state().clone()) {
        PanelState::Failed(_) | PanelState::Loaded(_) => {}
        PanelState::Loading => unreachable!(),
    }
}

#[gpui_kit::test]
fn snippets_of_extensions_complete_by_prefix(cx: &mut TestAppContext) {
    let _ = open(cx);
    extensions::manager()
        .install_dev(&repo().join("extensions/samples/lang-vue"), true)
        .unwrap();
    cx.update(extensions::apply_changes);
    assert_eq!(crate::languages::language_for(Path::new("App.vue")), "vue");
    let content = "vb";
    let items = crate::editor::providers::snippet_items(
        Path::new("App.vue"),
        content,
        ferro_services::TextPos::new(0, 0),
        ferro_services::TextPos::new(0, 2),
    );
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "vbase");
    assert!(
        items[0]
            .insert_text
            .as_deref()
            .unwrap()
            .contains("<script setup lang=\"ts\">")
    );
    // Run templates from extensions are offered for matching projects.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("vite.config.ts"), "").unwrap();
    let templates = extensions::run_templates(dir.path());
    assert!(templates.iter().any(|t| t.command == "npm run dev"));
}

#[gpui_kit::test]
fn the_settings_window_has_an_extensions_page(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let view = with(cx, window, &ws, |_, w, cx| {
        crate::settings_window::show(crate::settings_window::SettingsPage::Extensions, w, cx)
    });
    assert_eq!(
        cx.read(|cx| view.read(cx).page()),
        crate::settings_window::SettingsPage::Extensions
    );
    let page = cx.read(|cx| view.read(cx).extensions_page().clone());
    page.update(cx, |p, cx| {
        p.set_tab(crate::extensions_page::Tab::Registry, cx)
    });
    cx.run_until_parked();
    // No registry is configured in tests.
    assert!(matches!(
        cx.read(|cx| page.read(cx).registry_state().clone()),
        crate::extensions_page::RegistryState::Failed(_)
    ));
}
