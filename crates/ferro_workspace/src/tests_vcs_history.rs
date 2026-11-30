//! Headless UI tests for the Stage 9 history views on the mocks: the paged
//! Git log with service-side filters, the details pane and commit diffs,
//! context menu operations, Annotate, file history, Stashes & Shelf and
//! Local History; plus the 100k-commit graph layout budget.

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use ferro_services::{Commit, LogFilter, ResetMode, Services, mock::MockConfig};
use ferro_settings::{Paths, Settings};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Point, TestAppContext, WindowBounds,
    WindowOptions,
    component::dock::{DockAreaState, DockPlacement},
    px, size,
};

use crate::{
    AppState,
    editor::EditorPanel,
    tool_window::ToolWindowKind,
    vcs::{
        annotate,
        diff_view::{DiffPanel, OpenCommitDiff, find_panel_entity},
        git_log::{GitLogView, LogTab},
        graph::{GraphLayout, layout_graph},
        history::{self, FileHistoryPanel},
        local_history::{self, LocalHistoryPanel},
        stash_shelf::StashShelfView,
    },
    workspace::Workspace,
};

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workspace>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        ferro_ui::init(cx);
        let root = std::env::temp_dir().join(format!("ferro-vcs-history-{}", std::process::id()));
        let settings = Settings {
            locale: ferro_i18n::Locale::En,
            ..Settings::default()
        };
        AppState::init(settings, Paths::under(&root), false, cx);
        crate::init(cx);
    });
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

/// Run `f` on a view with the window at hand.
fn in_window<V: 'static, R>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    view: &Entity<V>,
    f: impl FnOnce(&mut V, &mut gpui_kit::Window, &mut gpui_kit::Context<V>) -> R,
) -> R {
    let result = cx
        .update_window(window, |_, window, cx| {
            view.update(cx, |v, cx| f(v, window, cx))
        })
        .expect("window is open");
    cx.run_until_parked();
    result
}

fn redraw(cx: &mut TestAppContext, window: AnyWindowHandle) {
    let _ = cx.update_window(window, |_, w, _| w.refresh());
    cx.run_until_parked();
}

fn log(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    ws: &Entity<Workspace>,
) -> Entity<GitLogView> {
    with(cx, window, ws, |ws, w, cx| {
        ws.show_tool_window(ToolWindowKind::Git, w, cx);
        ws.tool_window_body::<GitLogView>(ToolWindowKind::Git, w, cx)
    })
    .expect("the Git tool window shows the log")
}

fn root(cx: &mut TestAppContext, ws: &Entity<Workspace>) -> PathBuf {
    cx.read(|cx| ws.read(cx).services.project.roots()[0].clone())
}

fn services(cx: &mut TestAppContext, ws: &Entity<Workspace>) -> Services {
    cx.read(|cx| ws.read(cx).services.clone())
}

fn open_editor(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    ws: &Entity<Workspace>,
    path: PathBuf,
) -> Entity<EditorPanel> {
    with(cx, window, ws, |ws, w, cx| ws.open_file(path, w, cx));
    let editor = cx
        .read(|cx| ws.read(cx).active_editor_entity())
        .expect("an active editor");
    assert!(cx.read(|cx| editor.read(cx).is_loaded()));
    editor
}

fn center<T: 'static>(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
    pred: impl Fn(&T) -> bool,
) -> Option<Entity<T>> {
    cx.read(|cx| find_panel_entity::<T>(ws.read(cx), cx, pred))
}

/// Run a service call to completion.
fn run<T: Send + 'static>(
    cx: &mut TestAppContext,
    future: std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>,
) -> T {
    let task = cx.background_executor.spawn(future);
    cx.run_until_parked();
    cx.foreground_executor.block_test(task)
}

// ---------------------------------------------------------------------------
// Git log
// ---------------------------------------------------------------------------

#[gpui_kit::test]
fn the_log_loads_in_pages_as_it_scrolls(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    let services = services(cx, &ws);
    let all = run(
        cx,
        services.vcs.log_filtered(LogFilter::default(), 0, 10_000),
    )
    .unwrap();
    assert!(all.len() > 30, "the mock has a history");

    log.update(cx, |log, cx| log.set_page_size(10, cx));
    cx.run_until_parked();
    let first = cx.read(|cx| log.read(cx).commits().len());
    assert!(first >= 10, "{first}");
    // Scrolling near the end (the list renders its rows) loads the next
    // pages until the history is exhausted.
    for _ in 0..10 {
        log.update(cx, |log, cx| log.load_more(cx));
        cx.run_until_parked();
        redraw(cx, window);
    }
    let (ids, exhausted, graph_rows) = cx.read(|cx| {
        let log = log.read(cx);
        (
            log.commits()
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>(),
            log.is_exhausted(),
            log.graph().len(),
        )
    });
    assert!(exhausted);
    assert_eq!(
        ids,
        all.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
        "pages are appended in order without gaps or duplicates"
    );
    assert_eq!(graph_rows, ids.len(), "the graph follows the pages");
}

#[gpui_kit::test]
fn filters_go_to_the_service_and_narrow_the_list(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    let services = services(cx, &ws);
    let total = cx.read(|cx| log.read(cx).visible_count());

    let filter = LogFilter {
        author: "Grace".into(),
        ..LogFilter::default()
    };
    log.update(cx, |log, cx| log.set_filter(filter.clone(), cx));
    cx.run_until_parked();
    let expected = run(cx, services.vcs.log_filtered(filter.clone(), 0, 10_000)).unwrap();
    let (shown, applied) = cx.read(|cx| {
        let log = log.read(cx);
        (log.commits().to_vec(), log.filter().clone())
    });
    assert_eq!(applied, filter);
    assert_eq!(shown, expected, "the list is the service's answer");
    assert!(!shown.is_empty() && shown.len() < total);
    assert!(shown.iter().all(|c| c.author.contains("Grace")));

    // Text typed in the filter box goes to the service too.
    in_window(cx, window, &log, |log, w, cx| {
        log.set_text_filter("README", w, cx)
    });
    let applied = cx.read(|cx| log.read(cx).filter().clone());
    assert_eq!(applied.text, "README");
    let n = cx.read(|cx| log.read(cx).visible_count());
    assert!(n >= 1 && n < total, "{n}");

    // A branch.
    in_window(cx, window, &log, |log, w, cx| {
        log.set_text_filter("", w, cx)
    });
    log.update(cx, |log, cx| {
        log.set_filter(LogFilter::default(), cx);
        log.set_branch_filter(Some("feature/FERRO-207-jitter".into()), cx)
    });
    cx.run_until_parked();
    let branch = cx.read(|cx| log.read(cx).filter().branch.clone());
    assert_eq!(branch.as_deref(), Some("feature/FERRO-207-jitter"));
    let n = cx.read(|cx| log.read(cx).visible_count());
    assert!(n > 0 && n < total);

    // The branch list comes from the service.
    let branches = cx.read(|cx| log.read(cx).branches().to_vec());
    assert!(branches.iter().any(|b| b == "develop"), "{branches:?}");
}

#[gpui_kit::test]
fn the_details_pane_lists_the_files_of_commit_details(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    let ix = cx.read(|cx| {
        log.read(cx)
            .commits()
            .iter()
            .position(|c| !c.files.is_empty() && c.parents.len() == 1)
            .unwrap()
    });
    log.update(cx, |log, cx| log.select(ix, cx));
    cx.run_until_parked();
    redraw(cx, window);
    let (commit, details) = cx.read(|cx| {
        let log = log.read(cx);
        (
            log.selected_commit().cloned().unwrap(),
            log.details().cloned().expect("details loaded"),
        )
    });
    assert_eq!(details.commit.id, commit.id);
    assert_eq!(
        details
            .files
            .iter()
            .map(|f| f.relative.clone())
            .collect::<Vec<_>>(),
        commit.files
    );
    assert!(details.author_email.contains('@'));

    // Enter on a file opens the commit diff.
    in_window(cx, window, &log, |log, w, cx| log.open_selected_file(w, cx));
    cx.run_until_parked();
    let opened = center::<DiffPanel>(cx, &ws, |p| p.commit().is_some());
    assert!(opened.is_some(), "the commit diff tab opened");
}

#[gpui_kit::test]
fn commit_diff_tabs_open_and_restore(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    let commit: Commit = cx.read(|cx| {
        log.read(cx)
            .commits()
            .iter()
            .find(|c| !c.files.is_empty())
            .cloned()
            .unwrap()
    });
    let relative = commit.files[0].clone();
    cx.dispatch_action(
        window,
        OpenCommitDiff {
            id: commit.id.clone(),
            relative: relative.clone(),
        },
    );
    cx.run_until_parked();
    let panel = center::<DiffPanel>(cx, &ws, |p| p.commit().is_some()).expect("commit diff tab");
    let (title, loaded) = cx.read(|cx| {
        let p = panel.read(cx);
        (p.title_text().to_string(), p.is_loaded())
    });
    assert!(
        loaded,
        "{:?}",
        cx.read(|cx| panel.read(cx).error().cloned())
    );
    assert!(title.contains(&commit.id[..8]), "{title}");
    // Opening it again reuses the tab.
    with(cx, window, &ws, |ws, w, cx| {
        crate::vcs::diff_view::open_commit(ws, commit.id.clone(), relative.clone(), w, cx)
    });
    let count = |cx: &mut TestAppContext| {
        cx.read(|cx| {
            let area = ws.read(cx).dock_area().read(cx);
            area.layout(DockPlacement::Center)
                .map(|t| {
                    t.panels()
                        .filter(|id| {
                            area.panel(*id)
                                .and_then(|p| p.view().downcast::<DiffPanel>().ok())
                                .is_some_and(|p| p.read(cx).commit().is_some())
                        })
                        .count()
                })
                .unwrap_or(0)
        })
    };
    assert_eq!(count(cx), 1);

    // A saved layout restores it as a commit diff.
    let state: DockAreaState = cx.read(|cx| ws.read(cx).dock_area().read(cx).dump(cx));
    let json = serde_json::to_value(&state).unwrap();
    with(cx, window, &ws, |ws, w, cx| {
        let area = ws.dock_area().clone();
        let restored: DockAreaState = serde_json::from_value(json).unwrap();
        area.update(cx, |area, cx| area.load(restored, w, cx))
            .unwrap();
    });
    assert_eq!(count(cx), 1);
    let restored = center::<DiffPanel>(cx, &ws, |p| p.commit().is_some()).unwrap();
    assert_eq!(
        cx.read(|cx| restored
            .read(cx)
            .commit()
            .map(|(i, r)| (i.to_string(), r.to_string()))),
        Some((commit.id.clone(), relative))
    );
}

#[gpui_kit::test]
fn context_menu_operations_update_the_log(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    let picked: Commit = cx.read(|cx| log.read(cx).commits()[5].clone());

    // Cherry-pick.
    in_window(cx, window, &log, |log, w, cx| {
        log.cherry_pick(vec![picked.id.clone()], w, cx)
    });
    cx.run_until_parked();
    let top = cx.read(|cx| log.read(cx).commits()[0].clone());
    assert_eq!(top.subject, picked.subject);
    assert!(top.body.contains("cherry picked"), "{top:?}");

    // Revert two commits (multi-select).
    log.update(cx, |log, cx| {
        log.select(3, cx);
        log.toggle_selected(4, cx);
    });
    let ids = cx.read(|cx| log.read(cx).selected_ids());
    assert_eq!(ids.len(), 2);
    let before = cx.read(|cx| log.read(cx).commits().len());
    in_window(cx, window, &log, |log, w, cx| {
        log.revert(ids.clone(), w, cx)
    });
    cx.run_until_parked();
    let (after, top) = cx.read(|cx| {
        let log = log.read(cx);
        (log.commits().len(), log.commits()[0].clone())
    });
    assert_eq!(after, before + 2);
    assert!(top.subject.starts_with("Revert \""), "{}", top.subject);

    // Reset to an older commit moves HEAD; uncommitted files are
    // snapshotted into Local History first.
    let target: Commit = cx.read(|cx| log.read(cx).commits()[6].clone());
    in_window(cx, window, &log, |log, w, cx| {
        log.reset_to(&target.id, ResetMode::Mixed, w, cx)
    });
    cx.run_until_parked();
    let head = cx.read(|cx| {
        log.read(cx)
            .commits()
            .iter()
            .find(|c| c.refs.iter().any(|r| r.starts_with("HEAD -> ")))
            .map(|c| c.id.clone())
    });
    assert_eq!(head.as_deref(), Some(target.id.as_str()));
    let vcs = services(cx, &ws).vcs.clone();
    let changed = run(cx, vcs.changes()).unwrap();
    let store = cx.update(local_history::store);
    let labeled = changed.iter().any(|c| {
        store
            .list(&c.path)
            .unwrap()
            .iter()
            .any(|s| s.label == "Before cherry-pick")
    });
    // The first operation snapshotted the uncommitted files; later ones
    // found the same contents (identical snapshots are stored once).
    assert!(labeled, "a snapshot was taken before the operations");
    let notices = cx.read(crate::vcs::operations::notices);
    assert!(
        notices.iter().any(|(_, m)| m.contains("Cherry-picked")),
        "{notices:?}"
    );
}

#[gpui_kit::test]
fn show_commit_selects_it_in_the_log(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    let id = cx.read(|cx| log.read(cx).commits()[7].id.clone());
    in_window(cx, window, &log, |log, w, cx| {
        log.set_tab(LogTab::StashShelf, w, cx)
    });
    with(cx, window, &ws, |ws, w, cx| {
        if let Some(log) = history::show_log_tab(ws, LogTab::Log, w, cx) {
            log.update(cx, |log, cx| log.show_commit(&id[..8], cx));
        }
    });
    let (tab, selected) = cx.read(|cx| {
        let log = log.read(cx);
        (log.tab(), log.selected_commit().map(|c| c.id.clone()))
    });
    assert_eq!(tab, LogTab::Log);
    assert_eq!(selected, Some(id));
}

// ---------------------------------------------------------------------------
// Annotate
// ---------------------------------------------------------------------------

#[gpui_kit::test]
fn annotate_shows_one_entry_per_line_with_uncommitted_lines(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let path = root(cx, &ws).join("src").join("main.rs");
    let editor = open_editor(cx, window, &ws, path.clone());
    with(cx, window, &ws, |ws, w, cx| {
        history::toggle_annotate(ws, w, cx)
    });
    redraw(cx, window);
    assert!(cx.read(|cx| annotate::is_annotated(&path, cx)));
    let text = cx.read(|cx| editor.read(cx).text(cx).unwrap());
    let lines = cx
        .read(|cx| annotate::blame_lines(&path, cx))
        .expect("blame loaded");
    assert_eq!(lines.len(), text.lines().count().max(1));
    assert!(
        lines.iter().any(|l| l.is_uncommitted()),
        "main.rs is modified"
    );
    assert!(lines.iter().any(|l| !l.is_uncommitted()));

    // Typing a new line marks it uncommitted after the blame reloads.
    in_window(cx, window, &editor, |e, w, cx| {
        e.set_text(format!("// new first line\n{text}"), w, cx)
    });
    redraw(cx, window);
    redraw(cx, window);
    let lines = cx.read(|cx| annotate::blame_lines(&path, cx)).unwrap();
    assert_eq!(lines.len(), text.lines().count() + 1);
    assert!(lines[0].is_uncommitted());

    // Inline blame renders too; toggling Annotate again hides the column.
    cx.update(|cx| annotate::set_inline_blame(true, cx));
    redraw(cx, window);
    with(cx, window, &ws, |ws, w, cx| {
        history::toggle_annotate(ws, w, cx)
    });
    assert!(!cx.read(|cx| annotate::is_annotated(&path, cx)));
    assert!(
        cx.read(|cx| annotate::blame_lines(&path, cx)).is_some(),
        "kept for inline blame"
    );
}

// ---------------------------------------------------------------------------
// File history
// ---------------------------------------------------------------------------

#[gpui_kit::test]
fn file_history_lists_commits_and_compares_with_local(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let path = root(cx, &ws).join("src").join("config.rs");
    let panel: Entity<FileHistoryPanel> = with(cx, window, &ws, |ws, w, cx| {
        history::open_for(ws, path.clone(), w, cx)
    });
    redraw(cx, window);
    let commits = cx.read(|cx| panel.read(cx).commits().to_vec());
    assert!(!commits.is_empty());
    assert!(
        commits
            .iter()
            .all(|c| c.files.iter().any(|f| f == "src/config.rs"))
    );
    let diff = cx
        .read(|cx| panel.read(cx).diff().cloned())
        .expect("a diff pane");
    assert!(cx.read(|cx| diff.read(cx).is_loaded()));
    assert_eq!(
        cx.read(|cx| diff.read(cx).commit().map(|(id, _)| id.to_string())),
        Some(commits[0].id.clone())
    );

    panel.update(cx, |p, cx| p.compare_with_local(cx));
    cx.run_until_parked();
    assert!(cx.read(|cx| panel.read(cx).is_comparing_local()));
    let diff = cx.read(|cx| panel.read(cx).diff().cloned()).unwrap();
    assert!(cx.read(|cx| diff.read(cx).is_loaded()));

    // Show History again reuses the tab.
    with(cx, window, &ws, |ws, w, cx| {
        history::open_for(ws, path.clone(), w, cx)
    });
    let n = cx.read(|cx| {
        let area = ws.read(cx).dock_area().read(cx);
        area.layout(DockPlacement::Center)
            .map(|t| {
                t.panels()
                    .filter(|id| {
                        area.panel(*id)
                            .is_some_and(|p| p.view().downcast::<FileHistoryPanel>().is_ok())
                    })
                    .count()
            })
            .unwrap_or(0)
    });
    assert_eq!(n, 1);
}

// ---------------------------------------------------------------------------
// Stashes & Shelf
// ---------------------------------------------------------------------------

#[gpui_kit::test]
fn stashes_apply_and_drop_shelves_unshelve_and_delete(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    in_window(cx, window, &log, |log, w, cx| {
        log.set_tab(LogTab::StashShelf, w, cx)
    });
    redraw(cx, window);
    let view: Entity<StashShelfView> = cx
        .read(|cx| log.read(cx).stash_shelf().cloned())
        .expect("the Stashes & Shelf tab");
    assert_eq!(cx.read(|cx| view.read(cx).stashes().len()), 1);

    in_window(cx, window, &view, |v, w, cx| v.apply_stash(0, false, w, cx));
    cx.run_until_parked();
    assert_eq!(
        cx.read(|cx| view.read(cx).stashes().len()),
        1,
        "apply keeps it"
    );
    in_window(cx, window, &view, |v, w, cx| v.drop_stash(0, w, cx));
    cx.run_until_parked();
    assert!(cx.read(|cx| view.read(cx).stashes().is_empty()));

    // Shelve a modified file (as the Commit tool window does).
    let services = services(cx, &ws);
    let config = root(cx, &ws).join("src").join("config.rs");
    run(cx, services.vcs.shelve("Try a smaller dock", &[config])).expect("shelved");
    cx.update(crate::vcs::repository_changed);
    cx.run_until_parked();
    let shelves = cx.read(|cx| view.read(cx).shelves().to_vec());
    assert_eq!(shelves.len(), 1);
    let id = shelves[0].id.clone();

    view.update(cx, |v, cx| v.select_shelf(&id, cx));
    cx.run_until_parked();
    let preview = cx
        .read(|cx| view.read(cx).preview().cloned())
        .expect("a preview");
    assert!(cx.read(|cx| preview.read(cx).stats().is_some()));

    in_window(cx, window, &view, |v, w, cx| v.unshelve(&id, false, w, cx));
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| view.read(cx).shelves().len()), 1, "kept");
    in_window(cx, window, &view, |v, w, cx| v.delete_shelf(&id, w, cx));
    cx.run_until_parked();
    assert!(cx.read(|cx| view.read(cx).shelves().is_empty()));
}

// ---------------------------------------------------------------------------
// Local History
// ---------------------------------------------------------------------------

#[gpui_kit::test]
fn local_history_records_saves_dedupes_and_reverts(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let path = root(cx, &ws).join("src").join("lib.rs");
    let editor = open_editor(cx, window, &ws, path.clone());
    let original = cx.read(|cx| editor.read(cx).text(cx).unwrap());
    let save = |cx: &mut TestAppContext| {
        editor.update(cx, |e, cx| e.save(cx).detach());
        cx.run_until_parked();
    };
    let store = cx.update(local_history::store);

    in_window(cx, window, &editor, |e, w, cx| {
        e.set_text(format!("{original}// first\n"), w, cx)
    });
    save(cx);
    assert_eq!(store.list(&path).unwrap().len(), 1);
    // Saving the same text again stores nothing new.
    save(cx);
    assert_eq!(store.list(&path).unwrap().len(), 1);
    in_window(cx, window, &editor, |e, w, cx| {
        e.set_text(format!("{original}// second\n"), w, cx)
    });
    save(cx);
    assert_eq!(store.list(&path).unwrap().len(), 2);

    let panel: Entity<LocalHistoryPanel> = with(cx, window, &ws, |ws, w, cx| {
        local_history::open_for(ws, path.clone(), w, cx)
    });
    redraw(cx, window);
    assert_eq!(cx.read(|cx| panel.read(cx).snapshots().len()), 2);
    // The older snapshot ("// first") against the current text.
    panel.update(cx, |p, cx| p.select(1, cx));
    cx.run_until_parked();
    let diff = cx
        .read(|cx| panel.read(cx).diff().cloned())
        .expect("a diff");
    assert!(cx.read(|cx| diff.read(cx).stats().is_some()));
    in_window(cx, window, &panel, |p, w, cx| p.revert(w, cx));
    cx.run_until_parked();
    let text = cx.read(|cx| editor.read(cx).text(cx).unwrap());
    assert_eq!(text, format!("{original}// first\n"));
    assert!(
        cx.read(|cx| editor.read(cx).is_dirty()),
        "reverted into the editor, unsaved"
    );
}

#[gpui_kit::test]
fn snapshot_helpers_record_files_before_bulk_operations(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let path = root(cx, &ws).join("README.md");
    let editor = open_editor(cx, window, &ws, path.clone());
    in_window(cx, window, &editor, |e, w, cx| {
        e.set_text("unsaved".into(), w, cx)
    });
    let task = with(cx, window, &ws, |ws, _, cx| {
        local_history::snapshot_open_files(ws, "Before Replace in Files", cx)
    });
    cx.run_until_parked();
    drop(task);
    let store = cx.update(local_history::store);
    let list = store.list(&path).unwrap();
    assert_eq!(list[0].label, "Before Replace in Files");
    assert_eq!(store.content(list[0].id).unwrap().unwrap(), b"unsaved");

    let services = services(cx, &ws);
    // A file no editor shows, so its disk content is new to the store.
    let open: Vec<PathBuf> = cx.read(|cx| {
        ws.read(cx)
            .editors
            .iter()
            .map(|e| e.read(cx).path().to_path_buf())
            .collect()
    });
    let main = ["Cargo.toml", "src/config.rs", "src/lib.rs", "src/main.rs"]
        .iter()
        .map(|rel| crate::vcs::diff_view::absolute(&services, rel))
        .find(|p| !open.contains(p))
        .unwrap();
    let task = cx.update(|cx| {
        local_history::snapshot_paths(&services, vec![main.clone()], "Before pull".into(), cx)
    });
    cx.run_until_parked();
    drop(task);
    assert_eq!(store.list(&main).unwrap()[0].label, "Before pull");
}

// ---------------------------------------------------------------------------
// Scale
// ---------------------------------------------------------------------------

/// A main line with a feature branch merged every seventh commit and a
/// long-lived branch running alongside.
fn synthetic_history(n: usize) -> Vec<Commit> {
    let id = |i: usize| format!("{i:040x}");
    (0..n)
        .map(|i| {
            let mut parents = Vec::new();
            if i + 1 < n {
                parents.push(id(i + 1));
            }
            if i % 7 == 0 && i + 4 < n {
                parents.push(id(i + 4));
            }
            if i % 50 == 0 && i + 37 < n {
                parents.push(id(i + 37));
            }
            Commit {
                id: id(i),
                parents,
                author: format!("Author {}", i % 5),
                timestamp: 1_794_182_400 - i as i64 * 600,
                subject: format!("Change number {i}"),
                body: String::new(),
                refs: if i == 0 {
                    vec!["HEAD -> main".into()]
                } else {
                    Vec::new()
                },
                files: Vec::new(),
            }
        })
        .collect()
}

#[gpui_kit::test]
fn a_log_of_100k_commits_lays_out_and_renders_within_budget(cx: &mut TestAppContext) {
    let history = synthetic_history(100_000);

    let started = Instant::now();
    let rows = layout_graph(&history);
    let layout = started.elapsed();
    assert_eq!(rows.len(), 100_000);
    let widest = rows.iter().map(|r| r.width).max().unwrap();
    assert!(widest <= 8, "{widest} lanes");

    // In pages of 5 000, as the log loads it: the same rows.
    let started = Instant::now();
    let mut paged = GraphLayout::new();
    for (n, page) in history.chunks(5_000).enumerate() {
        if n == 19 {
            let ids: std::collections::HashSet<&str> = page.iter().map(|c| c.id.as_str()).collect();
            paged.extend(page, |p| ids.contains(p));
        } else {
            paged.extend(page, |_| true);
        }
    }
    let paged_time = started.elapsed();
    assert_eq!(paged.rows(), &rows[..]);

    let (window, ws) = open(cx);
    let log = log(cx, window, &ws);
    let started = Instant::now();
    log.update(cx, |log, cx| log.set_commits(history, cx));
    redraw(cx, window);
    let set_and_render = started.elapsed();
    // A frame scrolled to the middle and the end paints only those rows.
    let started = Instant::now();
    log.update(cx, |log, cx| log.select(50_000, cx));
    redraw(cx, window);
    log.update(cx, |log, cx| log.select(99_999, cx));
    redraw(cx, window);
    let frames = started.elapsed() / 2;
    // The same frame with nothing changed: the cost of the workspace itself.
    let started = Instant::now();
    redraw(cx, window);
    let idle = started.elapsed();
    println!("git log: idle frame {idle:?}");
    println!(
        "git log, 100k commits: layout {layout:?}, paged layout {paged_time:?}, \
         set + first render {set_and_render:?}, scrolled frame {frames:?}"
    );
    assert_eq!(cx.read(|cx| log.read(cx).visible_count()), 100_000);
    // Budgets for unoptimized test builds (release is ~10× faster).
    assert!(layout < Duration::from_secs(3), "layout took {layout:?}");
    assert!(
        frames < Duration::from_millis(500),
        "a frame took {frames:?}"
    );
}
