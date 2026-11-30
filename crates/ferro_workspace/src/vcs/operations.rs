//! Running version control operations from the UI (Stage 9): Fetch, Update
//! Project (pull with merge or rebase), Push (with force-with-lease),
//! checkout, branch operations, merge and rebase, Continue and Abort.
//!
//! An operation shows its progress in the status bar (fed by
//! `VcsEvent::Progress`) and ends with a success or error notification.
//! When it stops with conflicts, the merge view opens for each conflicted
//! file and the repository state bar ("Merge in progress…") offers
//! Resolve Conflicts…, Continue and Abort.
//!
//! The workspace also follows the repository: `VcsService::subscribe`
//! events and project file events reload every VCS view (debounced), the
//! branch widget and the gutter markers.

use std::{path::Path, time::Duration};

use ferro_services::{
    Branch, NotificationLevel, OperationOutcome, PushOptions, RepositoryState, VcsEvent,
    VcsOperation,
};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Stateful,
    Styled as _, Subscription, Task, WeakEntity, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        notification::Notification,
        radio::Radio,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    actions::*,
    editor::{EditorCommand, reload_all_open_editors},
    tool_window::ToolWindowKind,
    vcs::{
        VcsGeneration, VcsStatusGeneration, commit::CommitView, prompts, repository_changed,
        status_changed,
    },
    workspace::Workspace,
};

/// The futures the service traits return.
type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'static>>;

/// How long the workspace waits after a repository or file event before
/// reloading, so a burst of events reloads once.
pub const REFRESH_DEBOUNCE: Duration = Duration::from_millis(150);

/// A long operation shown in the status bar.
#[derive(Debug, Clone, PartialEq)]
pub struct VcsProgress {
    pub title: SharedString,
    pub message: SharedString,
    /// 0.0..=1.0; `None` for indeterminate.
    pub fraction: Option<f32>,
}

/// The workspace's view of the repository.
#[derive(Default)]
pub struct VcsState {
    /// A merge / rebase / … stopped in the middle (the state bar).
    pub repo_state: RepositoryState,
    /// Files with unresolved conflicts.
    pub conflicted: usize,
    pub progress: Option<VcsProgress>,
    /// Operations started from the UI and not finished yet.
    running: usize,
    refresh: Option<Task<()>>,
    status_refresh: Option<Task<()>>,
    /// How often the workspace reloaded the repository data (tests).
    pub reloads: u64,
    _subscriptions: Vec<Subscription>,
}

/// Every VCS notification shown, oldest first (tests read it).
#[derive(Default)]
pub struct VcsNotices(pub Vec<(NotificationLevel, String)>);
impl Global for VcsNotices {}

/// The VCS notifications shown so far in this application.
pub fn notices(cx: &App) -> Vec<(NotificationLevel, String)> {
    cx.try_global::<VcsNotices>()
        .map(|n| n.0.clone())
        .unwrap_or_default()
}

/// Show a notification and remember it.
pub fn notify(
    level: NotificationLevel,
    message: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let message: SharedString = message.into();
    cx.default_global::<VcsNotices>()
        .0
        .push((level, message.to_string()));
    let notification = match level {
        NotificationLevel::Info => Notification::info(message),
        NotificationLevel::Success => Notification::success(message),
        NotificationLevel::Warning => Notification::warning(message),
        NotificationLevel::Error => Notification::error(message),
    };
    window.push_notification(notification, cx);
}

/// An error as one readable line (the root cause of a chain).
pub fn error_text(err: &anyhow::Error) -> String {
    format!("{err:#}")
}

fn operation_title(op: VcsOperation) -> SharedString {
    tr(match op {
        VcsOperation::Fetch => "vcs-op-fetch",
        VcsOperation::Pull => "vcs-op-pull",
        VcsOperation::Push => "vcs-op-push",
        VcsOperation::Clone => "vcs-op-clone",
        VcsOperation::Checkout => "vcs-op-checkout",
        VcsOperation::Merge => "vcs-op-merge",
        VcsOperation::Rebase => "vcs-op-rebase",
        VcsOperation::Other => "vcs-op-other",
    })
}

// ---------------------------------------------------------------------------
// Following the repository
// ---------------------------------------------------------------------------

/// Subscribe to repository events and reload the branch widget, the
/// repository state and the gutter markers when the repository changes.
pub(crate) fn start(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    if let Some(events) = ws.services.vcs.subscribe() {
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |ws, cx| on_event(ws, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    let subscriptions = [
        cx.observe_global::<VcsGeneration>(reload),
        cx.observe_global::<VcsStatusGeneration>(|ws, cx| {
            for editor in ws.editors.clone() {
                editor.update(cx, |e, cx| e.refresh_vcs(cx));
            }
        }),
    ];
    ws.vcs._subscriptions.extend(subscriptions);
    reload(ws, cx);
}

fn on_event(ws: &mut Workspace, event: VcsEvent, cx: &mut Context<Workspace>) {
    match event {
        VcsEvent::Changed => schedule_refresh(ws, cx),
        VcsEvent::Progress {
            operation,
            message,
            fraction,
            done,
        } => {
            if done {
                if ws.vcs.running == 0 {
                    ws.vcs.progress = None;
                }
            } else {
                ws.vcs.progress = Some(VcsProgress {
                    title: operation_title(operation),
                    message: message.into(),
                    fraction,
                });
            }
            cx.notify();
        }
    }
}

/// Reload every VCS view soon (a repository event).
pub fn schedule_refresh(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    ws.vcs.refresh = Some(cx.spawn(async move |_, cx| {
        cx.background_executor().timer(REFRESH_DEBOUNCE).await;
        cx.update(repository_changed);
    }));
}

/// A project file was added, changed or removed: refresh the working-tree
/// status (Commit view, gutter markers) soon.
pub(crate) fn project_file_changed(ws: &mut Workspace, path: &Path, cx: &mut Context<Workspace>) {
    // Changes inside `.git` come as repository events.
    if path.components().any(|c| c.as_os_str() == ".git") {
        return;
    }
    ws.vcs.status_refresh = Some(cx.spawn(async move |_, cx| {
        cx.background_executor().timer(REFRESH_DEBOUNCE).await;
        cx.update(status_changed);
    }));
}

/// Reload the current branch, the branch list and the repository state.
pub(crate) fn reload(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let vcs = ws.services.vcs.clone();
    let current = cx.background_spawn(vcs.current_branch());
    let all = cx.background_spawn(vcs.branches());
    let state = cx.background_spawn(vcs.repository_state());
    let conflicts = cx.background_spawn(vcs.conflicts());
    cx.spawn(async move |this, cx| {
        let current = current.await.ok();
        let all = all.await;
        let state = state.await.unwrap_or_default();
        let conflicted = conflicts.await.map(|c| c.len()).unwrap_or(0);
        let _ = this.update(cx, |ws, cx| {
            ws.status.branch = current;
            if let Ok(all) = all {
                ws.status.branches = all;
            }
            ws.vcs.repo_state = state;
            ws.vcs.conflicted = conflicted;
            ws.vcs.reloads += 1;
            cx.notify();
        });
    })
    .detach();
}

// ---------------------------------------------------------------------------
// Running operations
// ---------------------------------------------------------------------------

/// Run `task` in the background with progress in the status bar; `done`
/// gets the result, then every VCS view reloads.
fn run<T: Send + 'static>(
    ws: &mut Workspace,
    op: VcsOperation,
    task: BoxFuture<anyhow::Result<T>>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    done: impl FnOnce(&mut Workspace, anyhow::Result<T>, &mut Window, &mut Context<Workspace>) + 'static,
) {
    ws.vcs.running += 1;
    ws.vcs.progress = Some(VcsProgress {
        title: operation_title(op),
        message: SharedString::default(),
        fraction: None,
    });
    cx.notify();
    let task = cx.background_spawn(task);
    cx.spawn_in(window, async move |this, cx| {
        let result = task.await;
        let _ = this.update_in(cx, |ws, window, cx| {
            ws.vcs.running = ws.vcs.running.saturating_sub(1);
            if ws.vcs.running == 0 {
                ws.vcs.progress = None;
            }
            done(ws, result, window, cx);
            repository_changed(cx);
            cx.notify();
        });
    })
    .detach();
}

/// Report what an operation did; open the conflicts when it stopped.
fn finish(
    ws: &mut Workspace,
    result: anyhow::Result<OperationOutcome>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    match result {
        Ok(outcome) if outcome.conflicts => {
            notify(NotificationLevel::Warning, outcome.summary, window, cx);
            open_conflicts(ws, window, cx);
        }
        Ok(outcome) => {
            let summary = if outcome.summary.is_empty() {
                tr("vcs-op-done").to_string()
            } else {
                outcome.summary
            };
            notify(NotificationLevel::Success, summary, window, cx);
        }
        Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
    }
}

/// Open the merge view of every conflicted file.
pub fn open_conflicts(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = cx.background_spawn(ws.services.vcs.conflicts());
    cx.spawn_in(window, async move |this, cx| {
        let Ok(conflicts) = task.await else { return };
        let _ = this.update_in(cx, |ws, window, cx| {
            ws.vcs.conflicted = conflicts.len();
            for conflict in conflicts {
                crate::vcs::merge_view::open(ws, Some(conflict.path), window, cx);
            }
            cx.notify();
        });
    })
    .detach();
}

pub fn fetch(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.fetch();
    run(ws, VcsOperation::Fetch, task, window, cx, finish);
}

/// Update Project: pull the current branch with a merge or a rebase.
pub fn pull(ws: &mut Workspace, rebase: bool, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.pull(rebase);
    run(
        ws,
        VcsOperation::Pull,
        task,
        window,
        cx,
        |ws, result, window, cx| {
            let ok = result.is_ok();
            finish(ws, result, window, cx);
            if ok {
                reload_all_open_editors(window, cx);
            }
        },
    );
}

pub fn push(ws: &mut Workspace, force: bool, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.push(PushOptions {
        force,
        ..Default::default()
    });
    run(ws, VcsOperation::Push, task, window, cx, finish);
}

/// Merge `branch` into the current branch.
pub fn merge(ws: &mut Workspace, branch: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.merge(branch);
    run(
        ws,
        VcsOperation::Merge,
        task,
        window,
        cx,
        |ws, result, window, cx| {
            finish(ws, result, window, cx);
            reload_all_open_editors(window, cx);
        },
    );
}

/// Rebase the current branch onto `onto`.
pub fn rebase(ws: &mut Workspace, onto: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.rebase(onto);
    run(
        ws,
        VcsOperation::Rebase,
        task,
        window,
        cx,
        |ws, result, window, cx| {
            finish(ws, result, window, cx);
            reload_all_open_editors(window, cx);
        },
    );
}

pub fn checkout(ws: &mut Workspace, name: &str, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.checkout(name);
    let name = name.to_string();
    run(
        ws,
        VcsOperation::Checkout,
        task,
        window,
        cx,
        move |_, result, window, cx| match result {
            Ok(()) => {
                notify(
                    NotificationLevel::Success,
                    tr_args("vcs-checked-out", &[("branch", name.into())]),
                    window,
                    cx,
                );
                reload_all_open_editors(window, cx);
            }
            Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
        },
    );
}

/// Check out `branch`, then rebase it onto the branch that was current.
pub fn checkout_and_rebase(
    ws: &mut Workspace,
    branch: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(onto) = ws.status.branch.as_ref().map(|b| b.name.clone()) else {
        return;
    };
    // A remote branch is checked out as its local tracking branch.
    let local = branch
        .strip_prefix("origin/")
        .filter(|_| is_remote(&ws.status.branches, branch))
        .unwrap_or(branch)
        .to_string();
    let task = ws.services.vcs.checkout(branch);
    run(
        ws,
        VcsOperation::Checkout,
        task,
        window,
        cx,
        move |ws, result, window, cx| match result {
            Ok(()) => {
                ws.status.branch = Some(Branch {
                    name: local,
                    ..Default::default()
                });
                rebase(ws, &onto, window, cx);
            }
            Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
        },
    );
}

fn is_remote(branches: &[Branch], name: &str) -> bool {
    branches.iter().any(|b| b.name == name && b.is_remote)
}

/// Check out a tag or revision (detached `HEAD`).
pub fn checkout_revision(
    ws: &mut Workspace,
    revision: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let task = ws.services.vcs.checkout_revision(revision);
    let revision = revision.to_string();
    run(
        ws,
        VcsOperation::Checkout,
        task,
        window,
        cx,
        move |_, result, window, cx| match result {
            Ok(()) => {
                notify(
                    NotificationLevel::Success,
                    tr_args("vcs-checked-out", &[("branch", revision.into())]),
                    window,
                    cx,
                );
                reload_all_open_editors(window, cx);
            }
            Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
        },
    );
}

pub fn create_branch(
    ws: &mut Workspace,
    name: &str,
    start: Option<String>,
    checkout: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let task = ws
        .services
        .vcs
        .create_branch(name, start.as_deref(), checkout);
    let name = name.to_string();
    run(
        ws,
        VcsOperation::Other,
        task,
        window,
        cx,
        move |_, result, window, cx| match result {
            Ok(()) => notify(
                NotificationLevel::Success,
                tr_args("vcs-branch-created", &[("branch", name.into())]),
                window,
                cx,
            ),
            Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
        },
    );
}

/// Delete a local branch; a branch that is not fully merged asks before
/// forcing the deletion.
pub fn delete_branch(
    ws: &mut Workspace,
    name: &str,
    force: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let task = ws.services.vcs.delete_branch(name, force);
    let name = name.to_string();
    let weak = cx.entity().downgrade();
    run(
        ws,
        VcsOperation::Other,
        task,
        window,
        cx,
        move |_, result, window, cx| match result {
            Ok(()) => notify(
                NotificationLevel::Success,
                tr_args("vcs-branch-deleted", &[("branch", name.into())]),
                window,
                cx,
            ),
            Err(err) if !force && error_text(&err).contains("not fully merged") => {
                let again = name.clone();
                prompts::confirm(
                    tr("vcs-branch-delete-title"),
                    tr_args("vcs-branch-not-merged", &[("branch", name.into())]),
                    Vec::new(),
                    tr("vcs-branch-force-delete"),
                    true,
                    move |window, cx| {
                        let _ =
                            weak.update(cx, |ws, cx| delete_branch(ws, &again, true, window, cx));
                    },
                    window,
                    cx,
                );
            }
            Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
        },
    );
}

pub fn rename_branch(
    ws: &mut Workspace,
    old: &str,
    new: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let task = ws.services.vcs.rename_branch(old, new);
    let new = new.to_string();
    run(
        ws,
        VcsOperation::Other,
        task,
        window,
        cx,
        move |_, result, window, cx| match result {
            Ok(()) => notify(
                NotificationLevel::Success,
                tr_args("vcs-branch-renamed", &[("branch", new.into())]),
                window,
                cx,
            ),
            Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
        },
    );
}

/// Continue the stopped merge / rebase after its conflicts were resolved.
pub fn continue_operation(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.continue_operation();
    run(
        ws,
        VcsOperation::Merge,
        task,
        window,
        cx,
        |ws, result, window, cx| {
            finish(ws, result, window, cx);
            reload_all_open_editors(window, cx);
        },
    );
}

/// Abort the stopped operation, without asking.
pub fn abort_operation(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let task = ws.services.vcs.abort_operation();
    run(
        ws,
        VcsOperation::Merge,
        task,
        window,
        cx,
        |_, result, window, cx| match result {
            Ok(()) => {
                notify(NotificationLevel::Info, tr("vcs-op-aborted"), window, cx);
                reload_all_open_editors(window, cx);
            }
            Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
        },
    );
}

/// Ask, then abort the stopped operation.
pub fn confirm_abort(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let weak = cx.entity().downgrade();
    prompts::confirm(
        tr("action-abort-operation"),
        tr("vcs-abort-confirm"),
        Vec::new(),
        tr("vcs-abort"),
        true,
        move |window, cx| {
            let _ = weak.update(cx, |ws, cx| abort_operation(ws, window, cx));
        },
        window,
        cx,
    );
    let _ = ws;
}

// ---------------------------------------------------------------------------
// Dialogs
// ---------------------------------------------------------------------------

/// The name of the current branch, or `HEAD`.
fn current_name(ws: &Workspace) -> String {
    ws.status
        .branch
        .as_ref()
        .map(|b| b.name.clone())
        .unwrap_or_else(|| "HEAD".into())
}

/// Where a push of the current branch goes: its upstream or `origin/<name>`.
pub fn push_target(ws: &Workspace) -> String {
    match &ws.status.branch {
        Some(Branch {
            upstream: Some(upstream),
            ..
        }) => upstream.clone(),
        Some(branch) => format!("origin/{}", branch.name),
        None => "origin".into(),
    }
}

/// New Branch…: from `start` (or `HEAD`), checked out by default.
pub fn show_new_branch(
    ws: &mut Workspace,
    start: Option<String>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<prompts::InputDialog> {
    let weak = cx.entity().downgrade();
    let existing: Vec<String> = ws.status.branches.iter().map(|b| b.name.clone()).collect();
    let note = start
        .as_ref()
        .map(|s| tr_args("vcs-new-branch-from", &[("branch", s.clone().into())]));
    let mut spec = prompts::PromptSpec::new(
        tr("action-new-branch"),
        tr("vcs-new-branch-name"),
        tr("vcs-create"),
        move |name, checkout, window, cx| {
            let start = start.clone();
            let _ = weak.update(cx, |ws, cx| {
                create_branch(ws, name.trim(), start, checkout, window, cx)
            });
        },
    )
    .checkbox(tr("vcs-new-branch-checkout"), true)
    .validate(move |name, _| validate_new_branch(name, &existing));
    if let Some(note) = note {
        spec = spec.note(note);
    }
    prompts::prompt(spec, window, cx)
}

fn validate_new_branch(name: &str, existing: &[String]) -> Option<SharedString> {
    let name = name.trim();
    if let Err(key) = prompts::validate_branch_name(name) {
        return Some(tr(key));
    }
    existing
        .iter()
        .any(|b| b == name)
        .then(|| tr_args("vcs-branch-exists", &[("branch", name.to_string().into())]))
}

pub fn show_rename_branch(
    ws: &mut Workspace,
    name: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<prompts::InputDialog> {
    let weak = cx.entity().downgrade();
    let existing: Vec<String> = ws.status.branches.iter().map(|b| b.name.clone()).collect();
    let old = name.to_string();
    let spec = prompts::PromptSpec::new(
        tr("vcs-branch-rename-title"),
        tr("vcs-new-branch-name"),
        tr("vcs-rename"),
        move |new, _, window, cx| {
            let old = old.clone();
            let _ = weak.update(cx, |ws, cx| rename_branch(ws, &old, new.trim(), window, cx));
        },
    )
    .value(name)
    .validate(move |new, _| validate_new_branch(new, &existing));
    prompts::prompt(spec, window, cx)
}

pub fn show_checkout_revision(
    _: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<prompts::InputDialog> {
    let weak = cx.entity().downgrade();
    let spec = prompts::PromptSpec::new(
        tr("vcs-checkout-revision"),
        tr("vcs-checkout-revision-label"),
        tr("vcs-checkout"),
        move |revision, _, window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                checkout_revision(ws, revision.trim(), window, cx)
            });
        },
    )
    .placeholder(tr("vcs-checkout-revision-placeholder"))
    .validate(|text, _| text.trim().is_empty().then(|| tr("vcs-revision-empty")));
    prompts::prompt(spec, window, cx)
}

/// Update Project: merge or rebase the incoming commits.
pub struct UpdateProjectDialog {
    workspace: WeakEntity<Workspace>,
    rebase: bool,
    target: String,
    focus_handle: FocusHandle,
}

impl UpdateProjectDialog {
    pub fn set_rebase(&mut self, rebase: bool, cx: &mut Context<Self>) {
        self.rebase = rebase;
        cx.notify();
    }

    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rebase = self.rebase;
        window.close_dialog(cx);
        let _ = self
            .workspace
            .update(cx, |ws, cx| pull(ws, rebase, window, cx));
    }
}

impl Focusable for UpdateProjectDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for UpdateProjectDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("vcs-update-dialog")
            .track_focus(&self.focus_handle)
            .gap_3()
            .child(div().text_sm().text_color(muted).child(tr_args(
                "vcs-update-from",
                &[("target", self.target.clone().into())],
            )))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        Radio::new("vcs-update-merge")
                            .label(tr("vcs-update-merge"))
                            .checked(!self.rebase)
                            .on_click(cx.listener(|this, _, _, cx| this.set_rebase(false, cx))),
                    )
                    .child(
                        Radio::new("vcs-update-rebase")
                            .label(tr("vcs-update-rebase"))
                            .checked(self.rebase)
                            .on_click(cx.listener(|this, _, _, cx| this.set_rebase(true, cx))),
                    ),
            )
            .child(dialog_buttons(
                "vcs-update",
                tr("action-update-project"),
                cx.listener(|this, _, window, cx| this.confirm(window, cx)),
            ))
    }
}

/// Cancel and OK buttons, right-aligned.
fn dialog_buttons(
    id: &'static str,
    ok: SharedString,
    on_ok: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    h_flex()
        .gap_2()
        .justify_end()
        .child(
            Button::new((id, 0usize))
                .small()
                .label(tr("settings-cancel"))
                .on_click(|_, window, cx| window.close_dialog(cx)),
        )
        .child(
            Button::new((id, 1usize))
                .small()
                .primary()
                .label(ok)
                .on_click(on_ok),
        )
}

pub fn show_update_project(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<UpdateProjectDialog> {
    let target = push_target(ws);
    let workspace = cx.entity().downgrade();
    let view = cx.new(|cx| UpdateProjectDialog {
        workspace,
        rebase: false,
        target,
        focus_handle: cx.focus_handle(),
    });
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("action-update-project"))
            .w(px(420.))
            .child(content.clone())
    });
    let handle = view.read(cx).focus_handle.clone();
    handle.focus(window, cx);
    view
}

/// Push: the current branch to its upstream, optionally with
/// `--force-with-lease`.
pub struct PushDialog {
    workspace: WeakEntity<Workspace>,
    branch: String,
    target: String,
    ahead: u32,
    force: bool,
    focus_handle: FocusHandle,
}

impl PushDialog {
    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn set_force(&mut self, force: bool, cx: &mut Context<Self>) {
        self.force = force;
        cx.notify();
    }

    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let force = self.force;
        window.close_dialog(cx);
        let _ = self
            .workspace
            .update(cx, |ws, cx| push(ws, force, window, cx));
    }
}

impl Focusable for PushDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PushDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        v_flex()
            .id("vcs-push-dialog")
            .track_focus(&self.focus_handle)
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .p_2()
                    .border_1()
                    .border_color(border)
                    .rounded_md()
                    .text_sm()
                    .child(Icon::from(FerroIcon::Branch).small().text_color(muted))
                    .child(self.branch.clone())
                    .child(div().text_color(muted).child("→"))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(self.target.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(tr_args("vcs-push-commits", &[("count", self.ahead.into())])),
                    ),
            )
            .child(
                Checkbox::new("vcs-push-force")
                    .label(tr("vcs-push-force"))
                    .checked(self.force)
                    .on_click(
                        cx.listener(|this, checked: &bool, _, cx| this.set_force(*checked, cx)),
                    ),
            )
            .child(dialog_buttons(
                "vcs-push",
                tr("vcs-push"),
                cx.listener(|this, _, window, cx| this.confirm(window, cx)),
            ))
    }
}

pub fn show_push(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<PushDialog> {
    let target = push_target(ws);
    let branch = current_name(ws);
    let ahead = ws.status.branch.as_ref().map_or(0, |b| b.ahead);
    let workspace = cx.entity().downgrade();
    let view = cx.new(|cx| PushDialog {
        workspace,
        branch,
        target,
        ahead,
        force: false,
        focus_handle: cx.focus_handle(),
    });
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("action-push"))
            .w(px(460.))
            .child(content.clone())
    });
    let handle = view.read(cx).focus_handle.clone();
    handle.focus(window, cx);
    view
}

// ---------------------------------------------------------------------------
// Workspace integration: actions, state bar, status bar
// ---------------------------------------------------------------------------

/// Run `f` on the Commit tool window's view, showing it first.
pub fn with_commit_view(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
    f: impl FnOnce(&mut CommitView, &mut Window, &mut Context<CommitView>),
) {
    ws.show_tool_window(ToolWindowKind::Commit, window, cx);
    if let Some(view) = ws.tool_window_body::<CommitView>(ToolWindowKind::Commit, window, cx) {
        view.update(cx, |view, cx| f(view, window, cx));
    }
}

/// The Stage 9 version control actions of the workspace.
pub(crate) fn bind_actions(
    root: Stateful<gpui_kit::Div>,
    cx: &mut Context<Workspace>,
) -> Stateful<gpui_kit::Div> {
    root.on_action(cx.listener(|ws, _: &Commit, window, cx| {
        with_commit_view(ws, window, cx, |v, window, cx| v.focus_message(window, cx))
    }))
    .on_action(cx.listener(|ws, _: &Push, window, cx| {
        show_push(ws, window, cx);
    }))
    .on_action(cx.listener(|ws, _: &UpdateProject, window, cx| {
        show_update_project(ws, window, cx);
    }))
    .on_action(cx.listener(|ws, _: &Fetch, window, cx| fetch(ws, window, cx)))
    .on_action(cx.listener(|ws, _: &NewBranch, window, cx| {
        show_new_branch(ws, None, window, cx);
    }))
    .on_action(cx.listener(|ws, _: &ShowBranches, window, cx| {
        crate::vcs::branches::open(ws, window, cx);
    }))
    .on_action(cx.listener(|ws, _: &RollbackChanges, window, cx| {
        with_commit_view(ws, window, cx, |v, window, cx| v.rollback(window, cx))
    }))
    .on_action(cx.listener(|ws, _: &ShelveChanges, window, cx| {
        with_commit_view(ws, window, cx, |v, window, cx| v.shelve(window, cx))
    }))
    .on_action(cx.listener(|ws, _: &StashChanges, window, cx| {
        with_commit_view(ws, window, cx, |v, window, cx| v.stash(window, cx))
    }))
    .on_action(
        cx.listener(|ws, _: &ContinueOperation, window, cx| continue_operation(ws, window, cx)),
    )
    .on_action(cx.listener(|ws, _: &AbortOperation, window, cx| confirm_abort(ws, window, cx)))
    .on_action(cx.listener(|ws, _: &NextChange, window, cx| {
        ws.editor_command(EditorCommand::NextChange, window, cx)
    }))
    .on_action(cx.listener(|ws, _: &PreviousChange, window, cx| {
        ws.editor_command(EditorCommand::PreviousChange, window, cx)
    }))
    .on_action(cx.listener(|ws, _: &RevertHunk, window, cx| {
        ws.editor_command(EditorCommand::RevertHunk, window, cx)
    }))
}

/// The message of the repository state bar, when an operation stopped.
pub fn state_message(state: RepositoryState, conflicted: usize) -> Option<SharedString> {
    let base = match state {
        RepositoryState::Clean => return None,
        RepositoryState::Merging => tr("vcs-state-merging"),
        RepositoryState::Rebasing { step, total } if total > 0 => tr_args(
            "vcs-state-rebasing-step",
            &[("step", step.into()), ("total", total.into())],
        ),
        RepositoryState::Rebasing { .. } => tr("vcs-state-rebasing"),
        RepositoryState::CherryPicking => tr("vcs-state-cherry-picking"),
        RepositoryState::Reverting => tr("vcs-state-reverting"),
        RepositoryState::Bisecting => tr("vcs-state-bisecting"),
    };
    Some(if conflicted > 0 {
        format!(
            "{base} · {}",
            tr_args("vcs-state-conflicts", &[("count", conflicted.into())])
        )
        .into()
    } else {
        base
    })
}

/// The bar under the title bar while a merge / rebase / … is stopped.
pub fn render_state_bar(ws: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let message = state_message(ws.vcs.repo_state, ws.vcs.conflicted)?;
    let theme = cx.theme();
    let (warning, border, bg) = (theme.warning, theme.border, theme.secondary);
    let conflicted = ws.vcs.conflicted;
    let bisecting = ws.vcs.repo_state == RepositoryState::Bisecting;
    Some(
        h_flex()
            .id("vcs-state-bar")
            .gap_2()
            .px_2()
            .py_1()
            .text_xs()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .child(Icon::from(FerroIcon::Merge).small().text_color(warning))
            .child(div().flex_1().min_w_0().child(message))
            .when(conflicted > 0, |el| {
                el.child(
                    Button::new("vcs-state-resolve")
                        .xsmall()
                        .primary()
                        .label(tr("action-resolve-conflicts"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ResolveConflicts), cx)
                        }),
                )
            })
            .when(!bisecting, |el| {
                el.child(
                    Button::new("vcs-state-continue")
                        .xsmall()
                        .label(tr("vcs-continue"))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ContinueOperation), cx)
                        }),
                )
            })
            .child(
                Button::new("vcs-state-abort")
                    .xsmall()
                    .ghost()
                    .label(tr("vcs-abort"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(AbortOperation), cx)),
            )
            .into_any_element(),
    )
}

/// The status bar item of a running VCS operation.
pub fn render_progress(ws: &Workspace, cx: &App) -> Option<AnyElement> {
    let progress = ws.vcs.progress.clone()?;
    let label: SharedString = if progress.message.is_empty() {
        progress.title.clone()
    } else {
        format!("{}: {}", progress.title, progress.message).into()
    };
    Some(
        h_flex()
            .id("vcs-progress")
            .gap_2()
            .child(label)
            .child(match progress.fraction {
                Some(fraction) => {
                    ferro_ui::components::progress_bar(fraction, px(80.), cx).into_any_element()
                }
                None => gpui_kit::component::spinner::Spinner::new()
                    .xsmall()
                    .into_any_element(),
            })
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_messages_name_the_operation() {
        ferro_i18n::set_locale(ferro_i18n::Locale::En);
        assert_eq!(state_message(RepositoryState::Clean, 0), None);
        assert_eq!(
            state_message(RepositoryState::Rebasing { step: 2, total: 5 }, 0).unwrap(),
            "Rebasing 2/5"
        );
        let merging = state_message(RepositoryState::Merging, 1).unwrap();
        assert!(merging.starts_with("Merge in progress"), "{merging}");
        assert!(merging.contains("1 conflicted file"), "{merging}");
    }
}
