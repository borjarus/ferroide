//! Headless tests for the Stage 9 version control UI on the mocks: partial
//! commits, amend, rollback, changelists, the branch popup, network
//! operations and their notifications, merge conflicts with the state bar,
//! gutter hunk revert, change navigation and repository events.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use ferro_services::{
    Branch, ChangeKind, Commit, CommitRequest, FileChange, FileDiff, LineChange, LineChangeKind,
    MergeConflict, NotificationLevel, OperationOutcome, PushOptions, RepositoryState, Result,
    Services, TextPos, VcsEvent, VcsService, apply_line_changes, mock::MockConfig,
};
use ferro_settings::{Paths, Settings};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, Point, TestAppContext, WindowBounds,
    WindowOptions, px, size,
};

use crate::{
    AppState,
    editor::{EditorCommand, EditorPanel},
    tool_window::ToolWindowKind,
    vcs::{
        branches::{self, BranchAction, Item, TopAction},
        commit::{CommitView, Row},
        diff_view::find_panel,
        merge_view::{self, MergePanel},
        operations, prompts,
    },
    workspace::Workspace,
};

type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'static>>;

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        ferro_ui::init(cx);
        let root = std::env::temp_dir().join(format!("ferro-vcs-ops-test-{}", std::process::id()));
        let settings = Settings {
            locale: ferro_i18n::Locale::En,
            ..Settings::default()
        };
        AppState::init(settings, Paths::under(&root), false, cx);
        crate::init(cx);
    });
}

fn open_with(cx: &mut TestAppContext, services: Services) -> (AnyWindowHandle, Entity<Workspace>) {
    setup(cx);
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

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<Workspace>) {
    open_with(cx, Services::mock(MockConfig::instant()))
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

fn update<T: 'static, R>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    entity: &Entity<T>,
    f: impl FnOnce(&mut T, &mut gpui_kit::Window, &mut gpui_kit::Context<T>) -> R,
) -> R {
    let result = cx
        .update_window(window, |_, window, cx| {
            entity.update(cx, |e, cx| f(e, window, cx))
        })
        .expect("window is open");
    cx.run_until_parked();
    result
}

fn commit_view(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    ws: &Entity<Workspace>,
) -> Entity<CommitView> {
    with(cx, window, ws, |ws, w, cx| {
        ws.show_tool_window(ToolWindowKind::Commit, w, cx);
        ws.tool_window_body::<CommitView>(ToolWindowKind::Commit, w, cx)
    })
    .expect("the Commit tool window")
}

fn change(cx: &mut TestAppContext, view: &Entity<CommitView>, rel: &str) -> FileChange {
    cx.read(|cx| {
        view.read(cx)
            .changes()
            .iter()
            .find(|c| c.relative == rel)
            .cloned()
            .unwrap_or_else(|| panic!("{rel} is changed"))
    })
}

fn last_notice(cx: &mut TestAppContext) -> (NotificationLevel, String) {
    cx.read(|cx| {
        operations::notices(cx)
            .last()
            .cloned()
            .expect("a notification")
    })
}

fn current_branch(cx: &mut TestAppContext, ws: &Entity<Workspace>) -> String {
    cx.read(|cx| ws.read(cx).status.branch.clone().expect("a branch").name)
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

fn text(cx: &mut TestAppContext, editor: &Entity<EditorPanel>) -> String {
    cx.read(|cx| editor.read(cx).text(cx).expect("loaded"))
}

/// The mock VCS, recording every commit request.
struct Recorder {
    inner: Arc<dyn VcsService>,
    requests: Mutex<Vec<CommitRequest>>,
}

impl VcsService for Recorder {
    fn current_branch(&self) -> BoxFuture<Result<Branch>> {
        self.inner.current_branch()
    }
    fn branches(&self) -> BoxFuture<Result<Vec<Branch>>> {
        self.inner.branches()
    }
    fn checkout(&self, name: &str) -> BoxFuture<Result<()>> {
        self.inner.checkout(name)
    }
    fn changes(&self) -> BoxFuture<Result<Vec<FileChange>>> {
        self.inner.changes()
    }
    fn log(&self, limit: usize) -> BoxFuture<Result<Vec<Commit>>> {
        self.inner.log(limit)
    }
    fn diff(&self, path: &Path) -> BoxFuture<Result<FileDiff>> {
        self.inner.diff(path)
    }
    fn line_changes(&self, path: &Path, text: &str) -> Vec<LineChange> {
        self.inner.line_changes(path, text)
    }
    fn conflicts(&self) -> BoxFuture<Result<Vec<MergeConflict>>> {
        self.inner.conflicts()
    }
    fn resolve_conflict(&self, path: &Path, text: &str) -> BoxFuture<Result<()>> {
        self.inner.resolve_conflict(path, text)
    }
    fn commit(&self, message: &str, paths: &[PathBuf]) -> BoxFuture<Result<String>> {
        self.inner.commit(message, paths)
    }
    fn clone_repository(&self, url: &str, directory: &Path) -> BoxFuture<Result<PathBuf>> {
        self.inner.clone_repository(url, directory)
    }
    fn repository_root(&self) -> Option<PathBuf> {
        self.inner.repository_root()
    }
    fn subscribe(&self) -> Option<async_channel::Receiver<VcsEvent>> {
        self.inner.subscribe()
    }
    fn base_text(&self, path: &Path) -> BoxFuture<Result<Option<String>>> {
        self.inner.base_text(path)
    }
    fn commit_with(&self, request: CommitRequest) -> BoxFuture<Result<String>> {
        self.requests.lock().unwrap().push(request.clone());
        self.inner.commit_with(request)
    }
    fn changelists(&self) -> Vec<String> {
        self.inner.changelists()
    }
    fn repository_state(&self) -> BoxFuture<Result<RepositoryState>> {
        self.inner.repository_state()
    }
    fn push(&self, options: PushOptions) -> BoxFuture<Result<OperationOutcome>> {
        self.inner.push(options)
    }
}

#[gpui_kit::test]
fn partial_commit_sends_only_the_chosen_hunk(cx: &mut TestAppContext) {
    let mut services = Services::mock(MockConfig::instant());
    let recorder = Arc::new(Recorder {
        inner: services.vcs.clone(),
        requests: Mutex::new(Vec::new()),
    });
    services.vcs = recorder.clone();
    let (window, ws) = open_with(cx, services.clone());
    let view = commit_view(cx, window, &ws);
    let config = change(cx, &view, "src/config.rs");

    // Only src/config.rs, expanded into its hunks.
    let changes = cx.read(|cx| view.read(cx).changes().to_vec());
    view.update(cx, |v, cx| {
        for c in &changes {
            v.set_checked(&c.path, c.path == config.path, cx);
        }
        v.set_file_expanded(&config.path, true, cx);
    });
    cx.run_until_parked();
    let hunks = cx
        .read(|cx| view.read(cx).hunks(&config.path).cloned())
        .expect("the hunks loaded");
    assert!(hunks.changes.len() >= 2, "{:?}", hunks.changes);
    let rows = cx.read(|cx| view.read(cx).rows().to_vec());
    let hunk_rows = rows.iter().filter(|r| matches!(r, Row::Hunk(..))).count();
    assert_eq!(hunk_rows, hunks.changes.len());

    // Keep only the first hunk: the file becomes partly checked.
    view.update(cx, |v, cx| {
        for h in 1..hunks.changes.len() {
            v.set_hunk_checked(&config.path, h, false, cx);
        }
    });
    assert_eq!(cx.read(|cx| view.read(cx).file_state(&config.path)), None);
    // Expanding a hunk shows its lines.
    view.update(cx, |v, cx| v.set_hunk_expanded(&config.path, 0, true, cx));
    let lines = cx.read(|cx| {
        view.read(cx)
            .rows()
            .iter()
            .filter(|r| matches!(r, Row::Line(_, 0, _)))
            .count()
    });
    let first = &hunks.changes[0];
    assert_eq!(lines, first.lines.len() + first.old_lines.len());

    update(cx, window, &view, |v, w, cx| {
        v.set_message("Only the first hunk", w, cx);
        v.commit(w, cx)
    });
    assert_eq!(cx.read(|cx| view.read(cx).error().cloned()), None);
    let requests = recorder.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(request.paths.is_empty(), "{:?}", request.paths);
    assert_eq!(request.partial.len(), 1);
    assert_eq!(request.partial[0].path, config.path);
    let mut include = vec![false; hunks.changes.len()];
    include[0] = true;
    let expected = apply_line_changes(&hunks.base, &hunks.current, &hunks.changes, &include);
    assert_eq!(request.partial[0].content, expected);
    assert_ne!(expected, hunks.current);
    assert_ne!(expected, hunks.base);
    // The current text the hunks came from is the file's.
    let disk = smol::block_on(services.project.read_file(&config.path)).unwrap();
    assert_eq!(hunks.current, disk);
}

#[gpui_kit::test]
fn partial_commits_use_the_unsaved_editor_text(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let path = cx.read(|cx| ws.read(cx).services.project.roots()[0].join("src/main.rs"));
    let editor = open_editor(cx, window, &ws, path.clone());
    let edited = format!("// unsaved\n{}", text(cx, &editor));
    update(cx, window, &editor, |e, w, cx| {
        e.replace_text(edited.clone(), w, cx)
    });
    let view = commit_view(cx, window, &ws);
    view.update(cx, |v, cx| v.set_file_expanded(&path, true, cx));
    cx.run_until_parked();
    let hunks = cx.read(|cx| view.read(cx).hunks(&path).cloned()).unwrap();
    assert_eq!(hunks.current, edited);
    assert!(hunks.changes.iter().any(|c| c.lines.start == 0));
}

#[gpui_kit::test]
fn amend_prefills_the_last_message_and_restores_the_draft(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let view = commit_view(cx, window, &ws);
    let vcs = cx.read(|cx| ws.read(cx).services.vcs.clone());
    let last = smol::block_on(vcs.last_commit_message()).unwrap();
    update(cx, window, &view, |v, w, cx| {
        v.set_message("my draft", w, cx)
    });
    update(cx, window, &view, |v, w, cx| v.set_amend(true, w, cx));
    assert!(cx.read(|cx| view.read(cx).is_amend()));
    assert_eq!(cx.read(|cx| view.read(cx).message(cx)), last);
    // Amend may change only the message: no file needed.
    let changes = cx.read(|cx| view.read(cx).changes().to_vec());
    view.update(cx, |v, cx| {
        for c in &changes {
            v.set_checked(&c.path, false, cx);
        }
    });
    assert!(cx.read(|cx| view.read(cx).can_commit(cx)));
    assert!(cx.read(|cx| view.read(cx).commit_request(cx).amend));
    update(cx, window, &view, |v, w, cx| v.set_amend(false, w, cx));
    assert_eq!(cx.read(|cx| view.read(cx).message(cx)), "my draft");

    // An amend commit rewrites the top commit's message.
    update(cx, window, &view, |v, w, cx| v.set_amend(true, w, cx));
    update(cx, window, &view, |v, w, cx| {
        v.set_message("Reworded", w, cx);
        v.commit(w, cx)
    });
    let top = smol::block_on(vcs.log(1)).unwrap()[0].clone();
    assert_eq!(top.subject, "Reworded");
    assert!(!cx.read(|cx| view.read(cx).is_amend()));
}

#[gpui_kit::test]
fn rollback_asks_then_restores_head_and_reloads_the_editor(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let view = commit_view(cx, window, &ws);
    let config = change(cx, &view, "src/config.rs");
    let editor = open_editor(cx, window, &ws, config.path.clone());
    let services = cx.read(|cx| ws.read(cx).services.clone());
    let head = smol::block_on(services.vcs.base_text(&config.path))
        .unwrap()
        .unwrap();
    assert_ne!(text(cx, &editor), head);

    let changes = cx.read(|cx| view.read(cx).changes().to_vec());
    view.update(cx, |v, cx| {
        for c in &changes {
            v.set_checked(&c.path, c.path == config.path, cx);
        }
    });
    update(cx, window, &view, |v, w, cx| v.rollback(w, cx));
    let dialog = cx.read(prompts::last_confirm).expect("a confirmation");
    let items = cx.read(|cx| dialog.read(cx).items().to_vec());
    assert_eq!(items.len(), 1);
    assert!(items[0].starts_with("src/config.rs"), "{items:?}");
    // Nothing happened yet.
    assert_eq!(cx.read(|cx| view.read(cx).changes().len()), changes.len());

    update(cx, window, &dialog, |d, w, cx| d.confirm(w, cx));
    cx.run_until_parked();
    assert!(
        !cx.read(|cx| view
            .read(cx)
            .changes()
            .iter()
            .any(|c| c.path == config.path)),
        "the file left the changes"
    );
    let disk = smol::block_on(services.project.read_file(&config.path)).unwrap();
    assert_eq!(disk, head);
    assert_eq!(text(cx, &editor), head, "the open editor was reloaded");
    assert_eq!(last_notice(cx).0, NotificationLevel::Success);
}

#[gpui_kit::test]
fn changelists_are_created_moved_into_and_deleted(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let view = commit_view(cx, window, &ws);
    let main = change(cx, &view, "src/main.rs");

    // An empty changelist shows up as a group.
    view.update(cx, |v, cx| v.create_changelist("Refactoring", cx));
    cx.run_until_parked();
    assert!(cx.read(|cx| {
        view.read(cx)
            .rows()
            .contains(&Row::Group("Refactoring".into()))
    }));

    // Move to Changelist through the New Changelist prompt.
    update(cx, window, &view, |v, w, cx| {
        v.new_changelist(vec![main.path.clone()], w, cx)
    });
    let prompt = cx.read(prompts::last_input).expect("the name prompt");
    update(cx, window, &prompt, |p, w, cx| {
        p.set_value("", w, cx);
        p.confirm(w, cx)
    });
    assert!(
        cx.read(|cx| prompt.read(cx).error().is_some()),
        "empty names are refused"
    );
    update(cx, window, &prompt, |p, w, cx| {
        p.set_value("UI polish", w, cx);
        p.confirm(w, cx)
    });
    assert_eq!(change(cx, &view, "src/main.rs").changelist, "UI polish");
    let rows = cx.read(|cx| view.read(cx).rows().to_vec());
    let group = rows
        .iter()
        .position(|r| *r == Row::Group("UI polish".into()))
        .expect("the new group");
    assert!(matches!(rows[group + 1], Row::File(_)));

    // Deleting it moves the file back to the default changelist.
    view.update(cx, |v, cx| v.delete_changelist("UI polish", cx));
    cx.run_until_parked();
    assert_eq!(change(cx, &view, "src/main.rs").changelist, "Changes");
    assert!(!cx.read(|cx| {
        view.read(cx)
            .rows()
            .contains(&Row::Group("UI polish".into()))
    }));
}

#[gpui_kit::test]
fn branch_popup_creates_checks_out_and_deletes_branches(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    assert_eq!(current_branch(cx, &ws), "main");
    let popup = with(cx, window, &ws, branches::open);
    let items = cx.read(|cx| popup.read(cx).items().to_vec());
    assert_eq!(items[0], Item::Action(TopAction::UpdateProject));
    assert!(items.contains(&Item::Header(false)));
    assert!(items.contains(&Item::Header(true)));
    // Filtering keeps matching branches and selects the first.
    update(cx, window, &popup, |p, w, cx| p.set_query("jitter", w, cx));
    let filtered = cx.read(|cx| {
        let p = popup.read(cx);
        p.items()
            .iter()
            .filter_map(|i| match i {
                Item::Branch(ix) => Some(p.branches()[*ix].name.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(filtered, vec!["feature/FERRO-207-jitter".to_string()]);
    assert!(matches!(
        cx.read(|cx| popup.read(cx).selected().cloned()),
        Some(Item::Branch(_))
    ));

    // New Branch… validates, creates and checks out.
    update(cx, window, &popup, |p, w, cx| {
        p.run_top_action(TopAction::NewBranch, w, cx)
    });
    let prompt = cx.read(prompts::last_input).expect("the New Branch dialog");
    assert!(cx.read(|cx| prompt.read(cx).is_checked()), "checkout is on");
    for bad in ["a b", "develop"] {
        update(cx, window, &prompt, |p, w, cx| {
            p.set_value(bad, w, cx);
            p.confirm(w, cx)
        });
        assert!(cx.read(|cx| prompt.read(cx).error().is_some()), "{bad}");
    }
    update(cx, window, &prompt, |p, w, cx| {
        p.set_value("feature/new-ui", w, cx);
        p.confirm(w, cx)
    });
    assert_eq!(current_branch(cx, &ws), "feature/new-ui");
    assert!(cx.read(|cx| {
        ws.read(cx)
            .status
            .branches
            .iter()
            .any(|b| b.name == "feature/new-ui")
    }));

    // Checkout from the branch's actions.
    with(cx, window, &ws, |ws, w, cx| {
        branches::run_branch_action(ws, "develop", BranchAction::Checkout, w, cx)
    });
    assert_eq!(current_branch(cx, &ws), "develop");
    assert_eq!(last_notice(cx).0, NotificationLevel::Success);

    // A branch that is not fully merged asks before a forced delete.
    let unmerged = "feature/FERRO-101-dock-layout";
    with(cx, window, &ws, |ws, w, cx| {
        branches::run_branch_action(ws, unmerged, BranchAction::Delete, w, cx)
    });
    let confirm = cx.read(prompts::last_confirm).expect("force delete?");
    assert!(cx.read(|cx| confirm.read(cx).message().contains(unmerged)));
    assert!(cx.read(|cx| {
        ws.read(cx)
            .status
            .branches
            .iter()
            .any(|b| b.name == unmerged)
    }));
    update(cx, window, &confirm, |d, w, cx| d.confirm(w, cx));
    assert!(!cx.read(|cx| {
        ws.read(cx)
            .status
            .branches
            .iter()
            .any(|b| b.name == unmerged)
    }));
    let (level, message) = last_notice(cx);
    assert_eq!(level, NotificationLevel::Success, "{message}");
}

#[gpui_kit::test]
fn rejected_push_reports_an_error_and_pull_then_push_succeeds(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    // main is 2 commits behind origin: the push is rejected.
    let dialog = with(cx, window, &ws, operations::show_push);
    assert_eq!(
        cx.read(|cx| dialog.read(cx).target().to_string()),
        "origin/main"
    );
    update(cx, window, &dialog, |d, w, cx| d.confirm(w, cx));
    let (level, message) = last_notice(cx);
    assert_eq!(level, NotificationLevel::Error);
    assert!(message.contains("rejected"), "{message}");
    assert!(cx.read(|cx| ws.read(cx).vcs.progress.is_none()));

    // Update Project with a rebase.
    let update_dialog = with(cx, window, &ws, operations::show_update_project);
    update(cx, window, &update_dialog, |d, _, cx| {
        d.set_rebase(true, cx)
    });
    update(cx, window, &update_dialog, |d, w, cx| d.confirm(w, cx));
    let (level, message) = last_notice(cx);
    assert_eq!(level, NotificationLevel::Success);
    assert!(message.contains("Rebased onto 2 commit(s)"), "{message}");
    assert_eq!(
        cx.read(|cx| ws.read(cx).status.branch.as_ref().unwrap().behind),
        0
    );

    with(cx, window, &ws, |ws, w, cx| {
        operations::push(ws, false, w, cx)
    });
    let (level, message) = last_notice(cx);
    assert_eq!(level, NotificationLevel::Success, "{message}");
    assert!(message.starts_with("Pushed"), "{message}");

    // Fetch reports too.
    with(cx, window, &ws, operations::fetch);
    assert_eq!(last_notice(cx).1, "Fetched from origin");
}

#[gpui_kit::test]
fn merge_conflicts_show_the_state_bar_and_continue_after_resolving(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    assert_eq!(
        cx.read(|cx| ws.read(cx).vcs.repo_state),
        RepositoryState::Clean
    );
    with(cx, window, &ws, |ws, w, cx| {
        operations::merge(ws, "feature/FERRO-207-jitter", w, cx)
    });
    let (level, message) = last_notice(cx);
    assert_eq!(level, NotificationLevel::Warning);
    assert!(message.contains("conflicts"), "{message}");
    assert_eq!(
        cx.read(|cx| ws.read(cx).vcs.repo_state),
        RepositoryState::Merging
    );
    assert_eq!(cx.read(|cx| ws.read(cx).vcs.conflicted), 1);
    let bar = cx.read(|cx| {
        let ws = ws.read(cx);
        operations::state_message(ws.vcs.repo_state, ws.vcs.conflicted)
    });
    assert!(bar.is_some_and(|m| m.contains("Merge in progress")));
    // The merge view opened for the conflicted file.
    let opened = cx.read(|cx| find_panel::<MergePanel>(ws.read(cx), cx, |_| true));
    assert!(opened.is_some(), "a merge tab");

    // Continue is refused while conflicts remain.
    with(cx, window, &ws, operations::continue_operation);
    assert_eq!(last_notice(cx).0, NotificationLevel::Error);

    // Resolve Conflicts…: accept theirs, then continue.
    let dialog = with(cx, window, &ws, merge_view::show_conflicts);
    let conflicts = cx.read(|cx| dialog.read(cx).conflicts().map(<[_]>::to_vec));
    let conflict = conflicts.expect("loaded")[0].clone();
    assert!(!cx.read(|cx| dialog.read(cx).can_continue()));
    dialog.update(cx, |d, cx| d.accept(&conflict.path, false, cx));
    cx.run_until_parked();
    assert_eq!(
        cx.read(|cx| dialog.read(cx).conflicts().map(<[_]>::len)),
        Some(0)
    );
    assert!(cx.read(|cx| dialog.read(cx).can_continue()));
    assert_eq!(cx.read(|cx| ws.read(cx).vcs.conflicted), 0);
    update(cx, window, &dialog, |d, w, cx| d.continue_operation(w, cx));
    assert_eq!(
        cx.read(|cx| ws.read(cx).vcs.repo_state),
        RepositoryState::Clean
    );
    assert_eq!(last_notice(cx).1, "Merge completed");
    let resolved = smol::block_on(
        cx.read(|cx| ws.read(cx).services.vcs.clone())
            .diff(&conflict.path),
    )
    .unwrap();
    assert_eq!(resolved.new_text, conflict.theirs);
}

#[gpui_kit::test]
fn abort_asks_and_returns_to_a_clean_state(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    with(cx, window, &ws, |ws, w, cx| {
        operations::merge(ws, "feature/FERRO-207-jitter", w, cx)
    });
    with(cx, window, &ws, operations::confirm_abort);
    let confirm = cx.read(prompts::last_confirm).expect("abort?");
    assert_eq!(
        cx.read(|cx| ws.read(cx).vcs.repo_state),
        RepositoryState::Merging
    );
    update(cx, window, &confirm, |d, w, cx| d.confirm(w, cx));
    assert_eq!(
        cx.read(|cx| ws.read(cx).vcs.repo_state),
        RepositoryState::Clean
    );
}

/// The first change of the given kind in the editor's markers.
fn marker(
    cx: &mut TestAppContext,
    editor: &Entity<EditorPanel>,
    kind: LineChangeKind,
) -> LineChange {
    cx.read(|cx| {
        editor
            .read(cx)
            .analysis()
            .line_changes
            .iter()
            .find(|c| c.kind == kind)
            .cloned()
            .expect("a change marker")
    })
}

#[gpui_kit::test]
fn gutter_marker_reverts_its_hunk_and_undo_restores_it(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let path = cx.read(|cx| ws.read(cx).services.project.roots()[0].join("src/config.rs"));
    let editor = open_editor(cx, window, &ws, path.clone());
    let before = text(cx, &editor);
    let modified = marker(cx, &editor, LineChangeKind::Modified);
    let line = modified.lines.start;
    let vcs = cx.read(|cx| ws.read(cx).services.vcs.clone());
    let base = smol::block_on(vcs.base_text(&path)).unwrap().unwrap();

    // A click on the marker opens its popup.
    editor.update(cx, |e, cx| e.show_change_popup(line, cx));
    assert_eq!(cx.read(|cx| editor.read(cx).change_popup()), Some(line));

    // Rollback puts the HEAD line back.
    update(cx, window, &editor, |e, w, cx| {
        e.revert_change_at(line, w, cx)
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let after = text(cx, &editor);
    assert_ne!(after, before);
    let old_line = base.lines().nth(modified.old_lines.start as usize).unwrap();
    assert_eq!(after.lines().nth(line as usize), Some(old_line));
    assert_eq!(cx.read(|cx| editor.read(cx).change_popup()), None);
    assert!(
        !cx.read(|cx| editor.read(cx).analysis().line_changes.contains(&modified)),
        "the marker is gone"
    );

    // One undo brings the whole hunk back.
    cx.update_window(window, |_, w, cx| {
        let handle = gpui_kit::Focusable::focus_handle(editor.read(cx), cx);
        handle.focus(w, cx);
        w.dispatch_action(Box::new(gpui_kit::component::input::Undo), cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(text(cx, &editor), before);

    // Rollback Lines at the caret reverts a deletion.
    let deleted = marker(cx, &editor, LineChangeKind::Deleted);
    update(cx, window, &editor, |e, w, cx| {
        e.go_to(TextPos::new(deleted.lines.start, 0), w, cx)
    });
    with(cx, window, &ws, |ws, w, cx| {
        ws.editor_command(EditorCommand::RevertHunk, w, cx)
    });
    let restored = text(cx, &editor);
    assert_eq!(restored.lines().count(), before.lines().count() + 1);
    let removed = base.lines().nth(deleted.old_lines.start as usize).unwrap();
    assert!(restored.contains(removed));
}

#[gpui_kit::test]
fn next_and_previous_change_move_the_caret(cx: &mut TestAppContext) {
    let (window, ws) = open(cx);
    let path = cx.read(|cx| ws.read(cx).services.project.roots()[0].join("src/config.rs"));
    let editor = open_editor(cx, window, &ws, path);
    let mut starts: Vec<u32> = cx.read(|cx| {
        editor
            .read(cx)
            .analysis()
            .line_changes
            .iter()
            .map(|c| c.lines.start)
            .collect()
    });
    starts.sort_unstable();
    starts.dedup();
    assert!(starts.len() >= 2, "{starts:?}");
    update(cx, window, &editor, |e, w, cx| {
        e.go_to(TextPos::new(0, 0), w, cx)
    });
    let caret = |cx: &mut TestAppContext| cx.read(|cx| editor.read(cx).caret(cx).unwrap().line);
    let first_after_zero = starts.iter().copied().find(|&s| s > 0).unwrap();
    with(cx, window, &ws, |ws, w, cx| {
        ws.editor_command(EditorCommand::NextChange, w, cx)
    });
    assert_eq!(caret(cx), first_after_zero);
    with(cx, window, &ws, |ws, w, cx| {
        ws.editor_command(EditorCommand::NextChange, w, cx)
    });
    let second = starts
        .iter()
        .copied()
        .find(|&s| s > first_after_zero)
        .unwrap();
    assert_eq!(caret(cx), second);
    with(cx, window, &ws, |ws, w, cx| {
        ws.editor_command(EditorCommand::PreviousChange, w, cx)
    });
    assert_eq!(caret(cx), first_after_zero);
}

#[gpui_kit::test]
fn repository_and_file_events_reload_the_views(cx: &mut TestAppContext) {
    let (services, project) = Services::mock_with_project(MockConfig::instant());
    let (window, ws) = open_with(cx, services.clone());
    let view = commit_view(cx, window, &ws);
    let main = change(cx, &view, "src/main.rs");
    let reloads = cx.read(|cx| ws.read(cx).vcs.reloads);

    // A change made outside the IDE: the event reloads after the debounce.
    services
        .vcs
        .move_to_changelist(std::slice::from_ref(&main.path), "Outside")
        .unwrap();
    cx.run_until_parked();
    assert_eq!(change(cx, &view, "src/main.rs").changelist, "Changes");
    cx.executor()
        .advance_clock(operations::REFRESH_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(change(cx, &view, "src/main.rs").changelist, "Outside");
    assert!(cx.read(|cx| ws.read(cx).vcs.reloads) > reloads);

    // A branch switched outside the IDE updates the branch widget.
    smol::block_on(services.vcs.checkout("develop")).unwrap();
    cx.executor()
        .advance_clock(operations::REFRESH_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(current_branch(cx, &ws), "develop");

    // A file written behind the editor's back refreshes the gutter.
    let path = project.absolute("src/lib.rs");
    let editor = open_editor(cx, window, &ws, path.clone());
    assert!(cx.read(|cx| editor.read(cx).analysis().line_changes.is_empty()));
    let changed = format!("{}\n// appended\n", text(cx, &editor).trim_end());
    smol::block_on(services.project.write_file(&path, changed.into_bytes())).unwrap();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    let kinds: Vec<LineChangeKind> = cx.read(|cx| {
        editor
            .read(cx)
            .analysis()
            .line_changes
            .iter()
            .map(|c| c.kind)
            .collect()
    });
    assert_eq!(kinds, vec![LineChangeKind::Added]);
    let _ = ChangeKind::Modified;
}
