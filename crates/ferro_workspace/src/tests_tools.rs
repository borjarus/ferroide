//! Headless tests for Stage 12 in the window: the tools load lazily, the
//! SQL console runs scripts on SQLite and edits rows, table data tabs
//! filter, the Database tool window explores the schema, `.http` requests
//! run from the editor, the Markdown preview follows typing, and the
//! Services tool window connects to Docker only when asked.

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use ferro_services::{
    ContainerAction, ContainerInfo, DockerEvent, DockerService, ImageInfo, LogLine, Runnable,
    RunnableKind, TableRef,
};
use ferro_settings::{Paths, Settings};
use futures::future::BoxFuture;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};

use crate::{
    AppState,
    panels::services::{DockerState, ServicesView},
    requests::RunRunnable,
    tool_window::ToolWindowKind,
    tools::{ToolServices, database::explorer::DatabaseView, markdown::MarkdownPreview},
    workspace::Workspace,
};

fn setup(cx: &mut TestAppContext, settings: Settings) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        ferro_ui::init(cx);
        let root = std::env::temp_dir().join(format!(
            "ferro-tools-test-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        AppState::init(
            Settings {
                locale: ferro_i18n::Locale::En,
                ..settings
            },
            Paths::under(&root),
            false,
            cx,
        );
        crate::init(cx);
    });
}

fn rand_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default()
}

/// A project folder; `root` without Windows' `\\?\` prefix.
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

fn open(cx: &mut TestAppContext, root: &Path, docker: Option<Arc<dyn DockerService>>) -> Opened {
    let root = root.to_path_buf();
    let (window, ws, tools) = cx.update(|cx| {
        let (mut services, _) = crate::projects::project_services(
            vec![root],
            crate::lsp::options(cx),
            ferro_index::IndexOptions::default(),
        )
        .unwrap();
        let tools = crate::tools::install_from_app(&mut services, cx);
        if let Some(docker) = docker {
            services.docker = docker;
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

/// Draw a frame (renders run their first-frame work).
fn draw(cx: &mut TestAppContext, o: &Opened) {
    let _ = cx.update_window(o.window, |_, window, _| window.refresh());
    cx.run_until_parked();
}

fn wait(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    let started = Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

const SOURCES: &str =
    "[[source]]\nid = \"app\"\nname = \"App DB\"\nkind = \"sqlite\"\nfile = \"app.db\"\n";

#[gpui_kit::test]
fn tools_stay_idle_until_used(cx: &mut TestAppContext) {
    setup(cx, Settings::default());
    let (_dir, root) = project(&[
        (".ferroide/databases.toml", SOURCES),
        ("api.http", "GET http://127.0.0.1:1/never\n"),
        ("README.md", "# Hello\n"),
    ]);
    let o = open(cx, &root, None);
    // A working session elsewhere: tool windows toggled, frames drawn.
    for kind in [
        ToolWindowKind::Terminal,
        ToolWindowKind::Problems,
        ToolWindowKind::Project,
    ] {
        with(cx, &o, |ws, w, cx| ws.toggle_tool_window(kind, w, cx));
        draw(cx, &o);
    }
    with(cx, &o, |ws, w, cx| {
        ws.open_file(root.join("api.http"), w, cx)
    });
    draw(cx, &o);
    assert!(o.tools.database.is_idle(), "Database Tools read nothing");
    assert!(o.tools.http.is_idle(), "the HTTP Client built no client");
    assert!(!o.tools.docker.is_connected(), "Docker is not connected");
    assert!(!root.join("app.db").exists(), "no database file was opened");

    // Showing the Database tool window reads the project's sources, but
    // connects to nothing until a source is expanded.
    with(cx, &o, |ws, w, cx| {
        ws.show_tool_window(ToolWindowKind::Database, w, cx)
    });
    draw(cx, &o);
    assert!(!o.tools.database.is_idle());
    assert_eq!(o.tools.database.session_count(), 0);
    let view = with(cx, &o, |ws, w, cx| {
        ws.tool_window_body::<DatabaseView>(ToolWindowKind::Database, w, cx)
    })
    .unwrap();
    assert_eq!(cx.read(|cx| view.read(cx).row_labels()), vec!["App DB"]);
}

#[gpui_kit::test]
fn sql_console_runs_scripts_and_edits_rows(cx: &mut TestAppContext) {
    setup(cx, Settings::default());
    let (_dir, root) = project(&[(".ferroide/databases.toml", SOURCES)]);
    let o = open(cx, &root, None);
    let console = with(cx, &o, |ws, w, cx| ws.open_sql_console("app".into(), w, cx));
    update(cx, &o, &console, |c, w, cx| {
        c.set_text(
            "create table people (id integer primary key, name text, age integer);\n\
             insert into people values (1, 'Ana', 30), (2, 'Bo', 41), (3, 'Cy', null);\n\
             select * from people order by id",
            w,
            cx,
        );
        c.execute_script(w, cx);
    });
    wait(cx, "the script", |cx| {
        cx.read(|cx| !console.read(cx).is_running())
    });
    let (views, output) = cx.read(|cx| {
        let c = console.read(cx);
        (c.result_views(), c.output.clone())
    });
    assert!(
        output.iter().any(|l| l.text.contains("3 rows affected")),
        "{output:?}"
    );
    assert_eq!(views.len(), 1);
    let result = views[0].clone();
    let rows = cx.read(|cx| result.read(cx).grid(cx).rows.len());
    assert_eq!(rows, 3);

    // `select * from people` has the whole primary key: editable.
    wait(cx, "the primary key", |cx| {
        cx.read(|cx| result.read(cx).grid(cx).edit.is_some())
    });
    update(cx, &o, &result, |v, _, cx| {
        v.table.update(cx, |t, cx| {
            t.delegate_mut().set_cell(0, 1, Some("Anna".into()));
            t.delegate_mut().set_cell(2, 2, Some("25".into()));
            t.refresh(cx);
        });
        v.add_row(cx);
        v.table.update(cx, |t, _| {
            let g = t.delegate_mut();
            let last = g.rows.len() - 1;
            g.set_cell(last, 0, Some("4".into()));
            g.set_cell(last, 1, Some("Di".into()));
        });
    });
    update(cx, &o, &result, |v, w, cx| v.submit(w, cx));
    wait(cx, "the submit", |cx| {
        cx.read(|cx| !result.read(cx).grid(cx).has_changes())
    });

    // The statement at the caret: the last one.
    update(cx, &o, &console, |c, w, cx| {
        c.set_text("select name, age from people order by id", w, cx);
        c.execute_statement(w, cx);
    });
    wait(cx, "the query", |cx| {
        cx.read(|cx| !console.read(cx).is_running())
    });
    let rows = cx.read(|cx| {
        let view = console.read(cx).result_views()[0].clone();
        view.read(cx)
            .grid(cx)
            .rows
            .iter()
            .map(|r| r.current.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(rows[0], vec![Some("Anna".into()), Some("30".into())]);
    assert_eq!(rows[2], vec![Some("Cy".into()), Some("25".into())]);
    assert_eq!(rows[3], vec![Some("Di".into()), None]);

    // Errors land in the output log.
    update(cx, &o, &console, |c, w, cx| {
        c.set_text("select * from nowhere", w, cx);
        c.execute_statement(w, cx);
    });
    wait(cx, "the error", |cx| {
        cx.read(|cx| !console.read(cx).is_running())
    });
    let last = cx.read(|cx| console.read(cx).output.last().cloned().unwrap());
    assert!(last.error && last.text.contains("nowhere"), "{last:?}");

    // Export writes every row.
    let csv = root.join("people.csv");
    let sql = cx.read(|cx| result.read(cx).sql().to_string());
    let export = ferro_services::DatabaseService::export(
        &*o.tools.database,
        "app",
        sql,
        ferro_services::ExportFormat::Csv,
        csv.clone(),
    );
    let written = smol::block_on(export).unwrap();
    assert_eq!(written, 4);
    let text = std::fs::read_to_string(&csv).unwrap();
    assert!(text.starts_with("id,name,age\n1,Anna,30\n"), "{text}");
}

#[gpui_kit::test]
fn table_data_tabs_filter_and_explorer_lists_the_schema(cx: &mut TestAppContext) {
    setup(cx, Settings::default());
    let (_dir, root) = project(&[(".ferroide/databases.toml", SOURCES)]);
    let o = open(cx, &root, None);
    let console = with(cx, &o, |ws, w, cx| ws.open_sql_console("app".into(), w, cx));
    update(cx, &o, &console, |c, w, cx| {
        c.set_text(
            "create table items (id integer primary key, label text); \
             insert into items values (1, 'one'), (2, 'two'), (3, 'three'); \
             create view big as select * from items where id > 1",
            w,
            cx,
        );
        c.execute_script(w, cx);
    });
    wait(cx, "the script", |cx| {
        cx.read(|cx| !console.read(cx).is_running())
    });

    let panel = with(cx, &o, |ws, w, cx| {
        ws.open_table_data(
            "app".into(),
            TableRef {
                schema: None,
                name: "items".into(),
            },
            w,
            cx,
        )
    });
    draw(cx, &o);
    wait(cx, "the table's rows", |cx| {
        cx.read(|cx| {
            panel
                .read(cx)
                .view()
                .is_some_and(|v| v.read(cx).grid(cx).rows.len() == 3)
        })
    });
    update(cx, &o, &panel, |p, w, cx| {
        p.set_filter("label LIKE 't%'", w, cx)
    });
    wait(cx, "the filter", |cx| {
        cx.read(|cx| {
            !panel.read(cx).is_loading()
                && panel
                    .read(cx)
                    .view()
                    .is_some_and(|v| v.read(cx).grid(cx).rows.len() == 2)
        })
    });

    with(cx, &o, |ws, w, cx| {
        ws.show_tool_window(ToolWindowKind::Database, w, cx)
    });
    draw(cx, &o);
    let view = with(cx, &o, |ws, w, cx| {
        ws.tool_window_body::<DatabaseView>(ToolWindowKind::Database, w, cx)
    })
    .unwrap();
    for label in ["App DB", "main", "tables", "items", "columns"] {
        let found = update(cx, &o, &view, |v, _, cx| v.expand_label(label, cx));
        assert!(
            found,
            "{label} in {:?}",
            cx.read(|cx| view.read(cx).row_labels())
        );
        wait(cx, label, |cx| cx.read(|cx| !view.read(cx).is_loading()));
    }
    let labels = cx.read(|cx| view.read(cx).row_labels());
    for expected in ["views", "id", "label", "keys", "indexes"] {
        assert!(
            labels.contains(&expected.to_string()),
            "{expected} in {labels:?}"
        );
    }
    let id_row = cx.read(|cx| {
        view.read(cx)
            .rows()
            .iter()
            .find(|r| r.label.as_ref() == "id")
            .cloned()
            .unwrap()
    });
    assert!(id_row.primary_key);
}

/// One-request-per-connection HTTP server answering `/json`.
fn http_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; len];
                let _ = reader.read_exact(&mut body);
                let reply = br#"{"ok":true,"items":[1,2]}"#;
                let _ = stream.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        reply.len()
                    )
                    .as_bytes(),
                );
                let _ = stream.write_all(reply);
            });
        }
    });
    addr
}

#[gpui_kit::test]
fn http_requests_run_from_the_editor(cx: &mut TestAppContext) {
    setup(cx, Settings::default());
    let addr = http_server();
    let (_dir, root) = project(&[
        (
            "http-client.env.json",
            &format!(r#"{{"dev": {{"host": "{addr}"}}}}"#),
        ),
        (
            "api.http",
            "### Items\nGET {{host}}/json\nAccept: application/json\n",
        ),
    ]);
    let o = open(cx, &root, None);
    let file = root.join("api.http");
    with(cx, &o, |ws, w, cx| ws.open_file(file.clone(), w, cx));
    let editor = cx.read(|cx| o.ws.read(cx).active_editor_entity().unwrap());
    wait(cx, "the ▶ icons", |cx| {
        cx.read(|cx| {
            editor
                .read(cx)
                .analysis()
                .runnables
                .iter()
                .any(|r| r.line == 1)
        })
    });
    assert_eq!(cx.read(|cx| editor.read(cx).language().to_string()), "http");

    // Choose the environment, then run the request from its ▶ icon.
    let panel = with(cx, &o, |ws, w, cx| ws.http_responses(w, cx));
    update(cx, &o, &panel, |p, _, cx| {
        p.environment = Some("dev".into());
        cx.notify();
    });
    with(cx, &o, |ws, w, cx| {
        ws.run_runnable(
            &RunRunnable {
                path: file.clone(),
                runnable: Runnable {
                    line: 1,
                    kind: RunnableKind::Main,
                    label: "GET".into(),
                },
                debug: false,
            },
            w,
            cx,
        )
    });
    wait(cx, "the response", |cx| {
        cx.read(|cx| !panel.read(cx).is_sending() && panel.read(cx).selected_exchange().is_some())
    });
    let exchange = cx.read(|cx| panel.read(cx).selected_exchange().cloned().unwrap());
    assert_eq!(exchange.request.url, format!("{addr}/json"));
    let response = exchange.response.clone().unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(exchange.body_language(), "json");
    assert_eq!(exchange.environment.as_deref(), Some("dev"));
    assert!(
        crate::tools::http::display_body(&exchange).contains("\"items\": [\n"),
        "pretty JSON"
    );
    assert!(!o.tools.http.is_idle());
    draw(cx, &o);
}

#[gpui_kit::test]
fn markdown_preview_follows_typing(cx: &mut TestAppContext) {
    setup(
        cx,
        Settings {
            markdown: ferro_settings::MarkdownSettings {
                open_preview: false,
                update_delay_ms: 0,
            },
            ..Settings::default()
        },
    );
    let (_dir, root) = project(&[("README.md", "# Title\n\nSee [the guide](docs/guide.md).\n")]);
    let o = open(cx, &root, None);
    let readme = root.join("README.md");
    with(cx, &o, |ws, w, cx| ws.open_file(readme.clone(), w, cx));
    wait(cx, "the editor", |cx| {
        cx.read(|cx| {
            o.ws.read(cx)
                .active_editor_entity()
                .is_some_and(|e| e.read(cx).is_loaded())
        })
    });
    with(cx, &o, |ws, w, cx| ws.toggle_markdown_preview(w, cx));
    let preview: Entity<MarkdownPreview> = cx.read(|cx| {
        o.ws.read(cx)
            .markdown_preview(&readme, cx)
            .expect("a preview")
    });
    draw(cx, &o);
    assert!(cx.read(|cx| preview.read(cx).text().starts_with("# Title")));

    let editor = cx.read(|cx| o.ws.read(cx).active_editor_entity().unwrap());
    update(cx, &o, &editor, |e, w, cx| {
        e.replace_text("# Changed\n\nNew text.\n".into(), w, cx)
    });
    wait(cx, "the preview to follow", |cx| {
        cx.read(|cx| preview.read(cx).text().starts_with("# Changed"))
    });

    // The toggle closes it.
    with(cx, &o, |ws, w, cx| ws.toggle_markdown_preview(w, cx));
    assert!(cx.read(|cx| o.ws.read(cx).markdown_preview(&readme, cx).is_none()));
}

/// Docker with two containers and an image, in memory.
#[derive(Default)]
struct FakeDocker {
    connected: std::sync::atomic::AtomicBool,
    actions: std::sync::Mutex<Vec<(String, ContainerAction)>>,
    events: std::sync::OnceLock<(
        async_channel::Sender<DockerEvent>,
        async_channel::Receiver<DockerEvent>,
    )>,
}

impl DockerService for FakeDocker {
    fn connect(&self) -> BoxFuture<'static, anyhow::Result<String>> {
        self.connected
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Ok("Docker 27.3.1 (API 1.47)".to_string()) })
    }
    fn is_connected(&self) -> bool {
        self.connected.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn containers(&self) -> BoxFuture<'static, anyhow::Result<Vec<ContainerInfo>>> {
        Box::pin(async {
            Ok(vec![
                ContainerInfo {
                    id: "c1".into(),
                    name: "web".into(),
                    image: "nginx:1.27".into(),
                    state: "running".into(),
                    status: "Up 2 hours".into(),
                    ports: "0.0.0.0:8080->80/tcp".into(),
                    created: 0,
                    compose_project: Some("shop".into()),
                },
                ContainerInfo {
                    id: "c2".into(),
                    name: "batch".into(),
                    image: "alpine".into(),
                    state: "exited".into(),
                    status: "Exited (0) 1 hour ago".into(),
                    ports: String::new(),
                    created: 0,
                    compose_project: None,
                },
            ])
        })
    }
    fn images(&self) -> BoxFuture<'static, anyhow::Result<Vec<ImageInfo>>> {
        Box::pin(async {
            Ok(vec![ImageInfo {
                id: "sha256:1".into(),
                tags: vec!["nginx:1.27".into()],
                size: 187_000_000,
                created: 0,
            }])
        })
    }
    fn container_action(
        &self,
        id: &str,
        action: ContainerAction,
    ) -> BoxFuture<'static, anyhow::Result<()>> {
        self.actions.lock().unwrap().push((id.to_string(), action));
        Box::pin(async { Ok(()) })
    }
    fn remove_image(&self, _: &str, _: bool) -> BoxFuture<'static, anyhow::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn logs(&self, _: &str, _: usize) -> async_channel::Receiver<LogLine> {
        let (tx, rx) = async_channel::unbounded();
        for (text, stderr) in [("listening on :80", false), ("bad request", true)] {
            let _ = tx.try_send(LogLine {
                text: text.into(),
                stderr,
            });
        }
        rx
    }
    fn inspect(&self, _: &str) -> BoxFuture<'static, anyhow::Result<String>> {
        Box::pin(async { Ok("{\"Id\": \"c1\"}".to_string()) })
    }
    fn subscribe(&self) -> async_channel::Receiver<DockerEvent> {
        self.events.get_or_init(async_channel::unbounded).1.clone()
    }
}

#[gpui_kit::test]
fn services_connect_to_docker_only_when_expanded(cx: &mut TestAppContext) {
    setup(cx, Settings::default());
    let (_dir, root) = project(&[("README.md", "x\n")]);
    let docker = Arc::new(FakeDocker::default());
    let o = open(cx, &root, Some(docker.clone()));
    with(cx, &o, |ws, w, cx| {
        ws.show_tool_window(ToolWindowKind::Services, w, cx)
    });
    draw(cx, &o);
    let view = with(cx, &o, |ws, w, cx| {
        ws.tool_window_body::<ServicesView>(ToolWindowKind::Services, w, cx)
    })
    .unwrap();
    assert!(
        cx.read(|cx| view.read(cx).row_names())
            .contains(&"Docker".to_string())
    );
    assert!(
        !docker.is_connected(),
        "showing the tool window does not connect"
    );

    update(cx, &o, &view, |v, _, cx| v.expand_docker(cx));
    wait(cx, "the containers", |cx| {
        cx.read(|cx| matches!(view.read(cx).docker_state(), DockerState::Connected { containers, .. } if containers.len() == 2))
    });
    let names = cx.read(|cx| view.read(cx).row_names());
    for expected in [
        "Containers (2)",
        "shop",
        "web",
        "batch",
        "Images (1)",
        "nginx:1.27",
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "{expected} in {names:?}"
        );
    }
    assert!(update(cx, &o, &view, |v, _, cx| v.select_name("web", cx)));
    wait(cx, "the log", |cx| {
        cx.read(|cx| view.read(cx).log_lines().len() == 2)
    });
    assert!(cx.read(|cx| view.read(cx).log_lines()[1].stderr));
    update(cx, &o, &view, |v, _, cx| {
        v.container_action(ContainerAction::Stop, cx)
    });
    wait(cx, "the action", |_| {
        !docker.actions.lock().unwrap().is_empty()
    });
    assert_eq!(
        docker.actions.lock().unwrap()[0],
        ("c1".to_string(), ContainerAction::Stop)
    );
    update(cx, &o, &view, |v, _, cx| {
        v.set_detail_tab(crate::panels::services::DetailTab::Inspect, cx)
    });
    wait(cx, "inspect", |cx| {
        cx.read(|cx| view.read(cx).inspect_text().is_some())
    });
    draw(cx, &o);
}
