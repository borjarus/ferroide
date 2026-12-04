//! Headless tests for Stage 13: the AI Assistant is free while off (the
//! Definition of Done), and while on: the chat carries the active file
//! (never an excluded one), nothing is sent before consent, Explain and
//! Transform work on the selection, inline completions come back as ghost
//! text, the Commit tool window writes a message, and Settings turn the
//! assistant on and off.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use ferro_services::{AiFeature, AiMessage, AiRequest, AiService, ScriptedAi, Services};
use ferro_settings::{Paths, Settings};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, TestAppContext,
    component::input::{CompletionProvider as _, Rope},
};

use crate::{
    AppState,
    editor::{EditorPanel, providers::LanguageProviders},
    settings_window::{self, SettingKey, SettingValue, SettingsPage},
    tool_window::ToolWindowKind,
    tools::{
        ToolServices,
        ai::{
            AiChatView,
            chat::EntryState,
            dialogs::{self, TransformState},
        },
    },
    workspace::Workspace,
};

fn setup(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        ferro_ui::init(cx);
        let root = std::env::temp_dir().join(format!(
            "ferro-ai-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        AppState::init(
            Settings {
                locale: ferro_i18n::Locale::En,
                ..Settings::default()
            },
            Paths::under(&root),
            false,
            cx,
        );
        crate::init(cx);
    });
}

fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = PathBuf::from(
        dir.path()
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .trim_start_matches(r"\\?\"),
    );
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    (dir, root)
}

struct Opened {
    window: AnyWindowHandle,
    ws: Entity<Workspace>,
    tools: ToolServices,
}

/// Open a project from disk; `ai` replaces the real assistant.
fn open(cx: &mut TestAppContext, root: &Path, ai: Option<Arc<ScriptedAi>>) -> Opened {
    let root = root.to_path_buf();
    let (window, ws, tools) = cx.update(|cx| {
        let (mut services, _) = crate::projects::project_services(
            vec![root],
            crate::lsp::options(cx),
            ferro_index::IndexOptions::default(),
        )
        .unwrap();
        let tools = crate::tools::install_from_app(&mut services, cx);
        if let Some(ai) = ai {
            services.ai = ai;
        }
        let (window, ws) = crate::open_workspace(services, cx).unwrap();
        (window, ws, tools)
    });
    cx.run_until_parked();
    Opened { window, ws, tools }
}

fn with<R>(
    cx: &mut TestAppContext,
    o: &Opened,
    f: impl FnOnce(&mut Workspace, &mut gpui_kit::Window, &mut gpui_kit::Context<Workspace>) -> R,
) -> R {
    let result = cx
        .update_window(o.window, |_, window, cx| {
            o.ws.update(cx, |ws, cx| f(ws, window, cx))
        })
        .expect("window is open");
    cx.run_until_parked();
    result
}

fn update<T: 'static, R>(
    cx: &mut TestAppContext,
    o: &Opened,
    entity: &Entity<T>,
    f: impl FnOnce(&mut T, &mut gpui_kit::Window, &mut gpui_kit::Context<T>) -> R,
) -> R {
    let result = cx
        .update_window(o.window, |_, window, cx| {
            entity.update(cx, |e, cx| f(e, window, cx))
        })
        .expect("window is open");
    cx.run_until_parked();
    result
}

fn draw(cx: &mut TestAppContext, o: &Opened) {
    let _ = cx.update_window(o.window, |_, window, _| window.refresh());
    cx.run_until_parked();
}

fn editor(cx: &mut TestAppContext, o: &Opened, path: PathBuf) -> Entity<EditorPanel> {
    let expected = std::fs::read_to_string(&path).unwrap();
    with(cx, o, |ws, w, cx| ws.open_file(path, w, cx));
    draw(cx, o);
    let editor = cx.read(|cx| o.ws.read(cx).active_editor_entity()).unwrap();
    // The project service reads the file on its own thread, which
    // `run_until_parked` does not wait for: wait for the text to arrive.
    let started = std::time::Instant::now();
    while cx.read(|cx| editor.read(cx).text(cx)).as_deref() != Some(expected.as_str()) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "timed out waiting for the editor to load"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        draw(cx, o);
    }
    editor
}

/// Wait until `ai` has received `count` requests. The chat's first question
/// waits for the project overview, read on the project service's own
/// thread, which `run_until_parked` does not wait for.
fn wait_for_requests(cx: &mut TestAppContext, o: &Opened, ai: &ScriptedAi, count: usize) {
    let started = std::time::Instant::now();
    while ai.requests().len() < count {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "timed out waiting for request {count}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        draw(cx, o);
    }
}

fn chat(cx: &mut TestAppContext, o: &Opened) -> Entity<AiChatView> {
    with(cx, o, |ws, w, cx| ws.ai_chat(w, cx)).expect("the chat exists while the assistant is on")
}

fn trigger() -> lsp_types::InlineCompletionContext {
    lsp_types::InlineCompletionContext {
        trigger_kind: lsp_types::InlineCompletionTriggerKind::Automatic,
        selected_completion_info: None,
    }
}

const MAIN: &str = "fn main() {\n    let total = add(2, 3);\n    println!(\"{total}\");\n}\n";

#[gpui_kit::test]
fn a_disabled_assistant_costs_nothing(cx: &mut TestAppContext) {
    setup(cx);
    let (_dir, root) = project(&[("src/main.rs", MAIN), (".env", "TOKEN=secret\n")]);
    let o = open(cx, &root, None);
    assert!(
        !cx.read(|cx| AppState::settings(cx).ai.enabled),
        "off by default"
    );

    // A working session: files opened, tool windows toggled, frames drawn,
    // typing in the editor.
    let e = editor(cx, &o, root.join("src/main.rs"));
    for kind in [ToolWindowKind::Terminal, ToolWindowKind::Project] {
        with(cx, &o, |ws, w, cx| ws.toggle_tool_window(kind, w, cx));
        draw(cx, &o);
    }
    update(cx, &o, &e, |e, w, cx| {
        e.replace_selection("// a comment\n".into(), w, cx)
    });
    draw(cx, &o);

    // No AI tool window, no status-bar toggle, nothing read or sent.
    let services = cx.read(|cx| o.ws.read(cx).services.clone());
    assert!(!ToolWindowKind::Ai.is_available(&services));
    assert!(cx.read(|cx| !o.ws.read(cx).tool_windows.contains_key(&ToolWindowKind::Ai)));
    assert!(o.tools.ai.is_idle(), "the assistant read and sent nothing");

    // The editor's inline completion answers at once, without a request.
    let providers = LanguageProviders::for_editor(root.join("src/main.rs"), &services, "rust");
    let rope = Rope::from(MAIN);
    let task = cx
        .update_window(o.window, |_, w, cx| {
            providers.inline_completion(&rope, 10, trigger(), w, cx)
        })
        .unwrap();
    let response = cx.foreground_executor().block_test(task).unwrap();
    assert_eq!(
        response,
        lsp_types::InlineCompletionResponse::Array(Vec::new())
    );
    assert!(o.tools.ai.is_idle());

    // The actions explain how to turn it on, and build nothing.
    with(cx, &o, |ws, w, cx| ws.toggle_ai_assistant(w, cx));
    with(cx, &o, |ws, w, cx| ws.ai_explain_selection(w, cx));
    draw(cx, &o);
    assert!(cx.read(|cx| !o.ws.read(cx).tool_windows.contains_key(&ToolWindowKind::Ai)));
    assert!(o.tools.ai.is_idle());
}

#[gpui_kit::test]
fn the_chat_sends_the_active_file_but_never_an_excluded_one(cx: &mut TestAppContext) {
    setup(cx);
    let (_dir, root) = project(&[("src/main.rs", MAIN), (".env", "TOKEN=secret\n")]);
    let ai = Arc::new(ScriptedAi::new());
    ai.set_reply("`main` adds **2** and **3**.");
    ai.exclude(".env");
    let o = open(cx, &root, Some(ai.clone()));
    let services = cx.read(|cx| o.ws.read(cx).services.clone());
    assert!(ToolWindowKind::Ai.is_available(&services));

    editor(cx, &o, root.join("src/main.rs"));
    let chat = chat(cx, &o);
    update(cx, &o, &chat, |c, w, cx| {
        c.set_input("What does main do?", w, cx);
        c.send_input(w, cx);
    });
    wait_for_requests(cx, &o, &ai, 1);
    let requests = ai.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.feature, AiFeature::Chat);
    assert_eq!(request.context[0].label, "src/main.rs");
    let sent = &request.messages.last().unwrap().content;
    assert!(sent.contains("let total = add(2, 3);"), "{sent}");
    assert!(sent.ends_with("What does main do?"));
    // The project's top level, without the excluded file.
    assert!(request.system.contains("src/"), "{}", request.system);
    assert!(!request.system.contains(".env"));

    let entries = cx.read(|cx| chat.read(cx).entries().to_vec());
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].text, "`main` adds **2** and **3**.");
    assert!(matches!(entries[1].state, EntryState::Done(_)));

    // A second question carries the first turn.
    update(cx, &o, &chat, |c, w, cx| {
        c.set_input("And then?", w, cx);
        c.send_input(w, cx);
    });
    wait_for_requests(cx, &o, &ai, 2);
    let second = ai.requests()[1].clone();
    assert_eq!(second.messages.len(), 3);
    assert_eq!(
        second.messages[1],
        AiMessage::assistant("`main` adds **2** and **3**.")
    );

    // With `.env` active, its text is not attached.
    editor(cx, &o, root.join(".env"));
    update(cx, &o, &chat, |c, w, cx| {
        c.new_chat(cx);
        c.set_input("Anything wrong here?", w, cx);
        c.send_input(w, cx);
    });
    wait_for_requests(cx, &o, &ai, 3);
    let third = ai.requests()[2].clone();
    assert!(third.context.is_empty());
    assert!(!third.messages.last().unwrap().content.contains("secret"));
}

#[gpui_kit::test]
fn nothing_is_sent_before_consent(cx: &mut TestAppContext) {
    setup(cx);
    let (_dir, root) = project(&[("src/main.rs", MAIN)]);
    let ai = Arc::new(ScriptedAi::new());
    ai.set_confirm(true);
    let o = open(cx, &root, Some(ai.clone()));
    editor(cx, &o, root.join("src/main.rs"));
    let chat = chat(cx, &o);
    update(cx, &o, &chat, |c, w, cx| {
        c.set_input("Hi", w, cx);
        c.send_input(w, cx);
    });
    assert!(
        ai.requests().is_empty(),
        "the consent dialog is open, nothing sent"
    );
    assert!(cx.read(|cx| chat.read(cx).entries().is_empty()));

    // The dialog shows what would go out, and sends on Send.
    let request = AiRequest::new(AiFeature::Chat, "sys", vec![AiMessage::user("Hello")]);
    let preview = ai.preview(&request).unwrap();
    let sent = Arc::new(std::sync::Mutex::new(None));
    let flag = sent.clone();
    let dialog = cx
        .update_window(o.window, |_, w, cx| {
            dialogs::show_consent(preview, request, w, cx, move |request, _, _| {
                *flag.lock().unwrap() = Some(request);
            })
        })
        .unwrap();
    assert!(cx.read(|cx| dialog.read(cx).preview().body.contains("Hello")));
    update(cx, &o, &dialog, |d, w, cx| {
        d.set_dont_ask(true, cx);
        d.accept(w, cx)
    });
    assert_eq!(
        sent.lock()
            .unwrap()
            .as_ref()
            .map(|r| r.messages[0].content.clone()),
        Some("Hello".into())
    );
    assert!(
        !cx.read(|cx| AppState::settings(cx).ai.confirm_before_sending),
        "Don't ask again turns the confirmation off"
    );
}

/// Select `needle` in the editor.
fn select(cx: &mut TestAppContext, o: &Opened, e: &Entity<EditorPanel>, needle: &str) {
    let start = MAIN.find(needle).unwrap();
    update(cx, o, e, |e, w, cx| {
        e.select(start..start + needle.len(), w, cx)
    });
}

#[gpui_kit::test]
fn explain_and_transform_work_on_the_selection(cx: &mut TestAppContext) {
    setup(cx);
    let (_dir, root) = project(&[("src/main.rs", MAIN)]);
    let ai = Arc::new(ScriptedAi::new());
    ai.set_reply_for(AiFeature::Explain, "It adds two numbers.");
    ai.set_reply_for(
        AiFeature::Transform,
        "```rust\nlet total = add(2, 3) * 10;\n```",
    );
    let o = open(cx, &root, Some(ai.clone()));
    let e = editor(cx, &o, root.join("src/main.rs"));

    // Explain: answered in the chat.
    select(cx, &o, &e, "let total = add(2, 3);");
    with(cx, &o, |ws, w, cx| ws.ai_explain_selection(w, cx));
    let request = ai.requests().last().cloned().unwrap();
    assert_eq!(request.feature, AiFeature::Explain);
    assert_eq!(request.context[0].label, "selection in src/main.rs:2");
    let chat = cx
        .update_window(o.window, |_, w, cx| {
            o.ws.update(cx, |ws, cx| {
                ws.tool_window_body::<AiChatView>(ToolWindowKind::Ai, w, cx)
            })
        })
        .unwrap()
        .unwrap();
    let entries = cx.read(|cx| chat.read(cx).entries().to_vec());
    assert_eq!(entries.last().unwrap().text, "It adds two numbers.");

    // Transform: the rewrite replaces the selection.
    select(cx, &o, &e, "let total = add(2, 3);");
    let services = cx.read(|cx| o.ws.read(cx).services.clone());
    let start = MAIN.find("let total").unwrap();
    let dialog = cx
        .update_window(o.window, |_, w, cx| {
            dialogs::show_transform(
                services.clone(),
                e.clone(),
                start..start + "let total = add(2, 3);".len(),
                w,
                cx,
            )
        })
        .unwrap();
    update(cx, &o, &dialog, |d, w, cx| {
        d.set_instruction("multiply by ten", w, cx);
        d.generate(w, cx);
    });
    assert_eq!(
        cx.read(|cx| dialog.read(cx).state().clone()),
        TransformState::Done
    );
    assert_eq!(
        cx.read(|cx| dialog.read(cx).result().to_string()),
        "let total = add(2, 3) * 10;"
    );
    let request = ai.requests().last().cloned().unwrap();
    assert!(
        request.messages[0]
            .content
            .ends_with("Instruction: multiply by ten")
    );
    update(cx, &o, &dialog, |d, w, cx| d.replace(w, cx));
    let text = cx.read(|cx| e.read(cx).text(cx)).unwrap();
    assert!(text.contains("    let total = add(2, 3) * 10;\n"), "{text}");
}

#[gpui_kit::test]
fn inline_completions_become_ghost_text(cx: &mut TestAppContext) {
    setup(cx);
    let (_dir, root) = project(&[
        ("src/main.rs", MAIN),
        ("secrets/keys.rs", "const K: &str = \"\";\n"),
    ]);
    let ai = Arc::new(ScriptedAi::new());
    ai.set_reply_for(AiFeature::InlineCompletion, "add(2, 3);");
    ai.exclude("keys.rs");
    let o = open(cx, &root, Some(ai.clone()));
    let services = cx.read(|cx| o.ws.read(cx).services.clone());
    let source = "fn main() {\n    let total = \n}\n";
    let offset = source.find("= ").unwrap() + 2;

    let ask = |cx: &mut TestAppContext, path: PathBuf| {
        let providers = LanguageProviders::for_editor(path, &services, "rust");
        let rope = Rope::from(source);
        let task = cx
            .update_window(o.window, |_, w, cx| {
                providers.inline_completion(&rope, offset, trigger(), w, cx)
            })
            .unwrap();
        cx.run_until_parked();
        cx.foreground_executor().block_test(task).unwrap()
    };
    let lsp_types::InlineCompletionResponse::Array(items) = ask(cx, root.join("src/main.rs"))
    else {
        panic!("expected an array");
    };
    assert_eq!(items[0].insert_text, "add(2, 3);");
    let request = ai.requests()[0].clone();
    assert_eq!(request.feature, AiFeature::InlineCompletion);
    assert!(
        request.messages[0]
            .content
            .contains("let total = <|cursor|>\n}")
    );

    // An excluded file gets none, and nothing is sent.
    let response = ask(cx, root.join("secrets/keys.rs"));
    assert_eq!(
        response,
        lsp_types::InlineCompletionResponse::Array(Vec::new())
    );
    assert_eq!(ai.requests().len(), 1);

    // Turned off: none either.
    ai.set_inline_completion(false);
    let response = ask(cx, root.join("src/main.rs"));
    assert_eq!(
        response,
        lsp_types::InlineCompletionResponse::Array(Vec::new())
    );
    assert_eq!(ai.requests().len(), 1);
}

#[gpui_kit::test]
fn the_commit_tool_window_writes_a_message(cx: &mut TestAppContext) {
    setup(cx);
    let ai = Arc::new(ScriptedAi::new());
    ai.set_reply_for(AiFeature::CommitMessage, "```\nfeat: greet by name\n```");
    let (window, ws) = cx.update(|cx| {
        let mut services = Services::mock(ferro_services::mock::MockConfig::instant());
        services.ai = ai.clone();
        crate::open_workspace(services, cx).unwrap()
    });
    cx.run_until_parked();
    let commit = cx
        .update_window(window, |_, w, cx| {
            ws.update(cx, |ws, cx| {
                ws.show_tool_window(ToolWindowKind::Commit, w, cx);
                ws.tool_window_body::<crate::vcs::commit::CommitView>(ToolWindowKind::Commit, w, cx)
            })
        })
        .unwrap()
        .unwrap();
    cx.run_until_parked();
    assert!(
        cx.read(|cx| !commit.read(cx).changes().is_empty()),
        "mock changes"
    );
    cx.update_window(window, |_, w, cx| {
        ws.update(cx, |ws, cx| ws.ai_generate_commit_message(w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let request = ai.requests().last().cloned().expect("a request");
    assert_eq!(request.feature, AiFeature::CommitMessage);
    assert!(request.messages[0].content.contains("Diff:"));
    assert_eq!(
        cx.read(|cx| commit.read(cx).message(cx)),
        "feat: greet by name"
    );
    assert!(cx.read(|cx| !commit.read(cx).is_generating()));
}

#[gpui_kit::test]
fn settings_turn_the_assistant_on_and_off(cx: &mut TestAppContext) {
    setup(cx);
    let (_dir, root) = project(&[("src/main.rs", MAIN)]);
    let o = open(cx, &root, None);
    let services = cx.read(|cx| o.ws.read(cx).services.clone());
    assert!(!services.ai.is_enabled());

    let view = with(cx, &o, |_, w, cx| {
        settings_window::show(SettingsPage::Ai, w, cx)
    });
    update(cx, &o, &view, |v, _, cx| {
        v.set(SettingKey::AiEnabled, SettingValue::Bool(true), cx);
        v.set(
            SettingKey::AiProvider,
            SettingValue::Choice("ollama".into()),
            cx,
        );
        v.apply(cx);
    });
    draw(cx, &o);
    assert!(
        services.ai.is_enabled(),
        "the open project's assistant follows Settings"
    );
    // Ollama without a model: on, but not set up yet.
    assert!(!services.ai.status().is_ready());
    assert!(ToolWindowKind::Ai.is_available(&services));
    with(cx, &o, |ws, w, cx| ws.toggle_ai_assistant(w, cx));
    draw(cx, &o);
    assert!(cx.read(|cx| o.ws.read(cx).is_tool_window_visible(ToolWindowKind::Ai, cx)));

    let view = with(cx, &o, |_, w, cx| {
        settings_window::show(SettingsPage::Ai, w, cx)
    });
    update(cx, &o, &view, |v, _, cx| {
        v.set(SettingKey::AiEnabled, SettingValue::Bool(false), cx);
        v.apply(cx);
    });
    draw(cx, &o);
    draw(cx, &o);
    assert!(!services.ai.is_enabled());
    assert!(
        cx.read(|cx| !o.ws.read(cx).tool_windows.contains_key(&ToolWindowKind::Ai)),
        "turning it off takes the tool window away"
    );
}
