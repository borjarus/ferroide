//! File history (Show History): the commits that changed a file, newest
//! first, as a tab in the editor area; the selected commit's change to the
//! file shows next to the list, and "Compare with Local" compares the
//! file at that commit with its current text.
//!
//! This module also holds the workspace side of the Stage 9 history views
//! ([`register_workspace_actions`]): Show Git Log, Annotate, Show History,
//! Local History, Stashes & Shelf, and the requests the views dispatch
//! (open a commit diff, show a commit in the log, show a commit's
//! changes), and [`run_operation`], which runs a VCS operation from a view
//! with a Local History snapshot first and a notification after.

use std::{
    ops::Range,
    path::{Path, PathBuf},
};

use ferro_services::{Commit, NotificationLevel, OperationOutcome, Services};
use ferro_ui::{FerroIcon, components, tr, tr_args};
/// The boxed future type the services return.
type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'static>>;
use gpui_kit::{
    Action, AnyElement, App, AppContext as _, Context, Div, Entity, EntityId, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    Render, ScrollStrategy, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
    UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::Button,
        dock::{
            BasePanel, Panel, PanelControl, PanelEvent, PanelInfo, PanelState, panel_handle,
            register_panel,
        },
        h_flex,
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use serde::{Deserialize, Serialize};

use crate::{
    actions::{
        AnnotateWithGitBlame, ResolveConflicts, ShowFileHistory, ShowGitLog, ShowLocalHistory,
        ShowStashesAndShelf, ToggleInlineBlame,
    },
    tool_window::ToolWindowKind,
    vcs::{
        VcsGeneration,
        diff_view::{
            DiffPanel, DiffSource, OpenCommitDiff, find_panel_entity, relative_path, short_id,
        },
        git_log::{GitLogView, LogTab, ShowCommitChanges, ShowCommitInLog},
        now, relative_time, repository_changed,
    },
    workspace::Workspace,
};

pub const FILE_HISTORY_PANEL_NAME: &str = "ferro.file-history";
/// How many commits Show History lists.
pub const HISTORY_LIMIT: usize = 5_000;
const ROW_HEIGHT: f32 = 24.;

/// Show the history of a file (the Project tree's context menu).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct ShowFileHistoryFor {
    pub path: PathBuf,
}

// ---------------------------------------------------------------------------
// Running operations from views
// ---------------------------------------------------------------------------

/// Run a VCS operation from a view: snapshot the uncommitted files into
/// Local History first (when `snapshot` names a label), run `start` on a
/// background thread, then notify with `done`'s summary, open the merge
/// view when it stopped with conflicts, and tell every VCS view the
/// repository changed. `after` runs last, with whether it succeeded.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_operation<V: 'static, T: Send + 'static>(
    services: &Services,
    snapshot: Option<String>,
    start: impl FnOnce(&Services) -> BoxFuture<anyhow::Result<T>> + 'static,
    done: impl FnOnce(T) -> OperationOutcome + 'static,
    after: impl FnOnce(&mut V, bool, &mut Window, &mut Context<V>) + 'static,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let services = services.clone();
    let snapshot = snapshot
        .map(|label| crate::vcs::local_history::snapshot_changed_files(&services, label, cx));
    cx.spawn_in(window, async move |this, cx| {
        if let Some(snapshot) = snapshot {
            snapshot.await;
        }
        let task = start(&services);
        let result = cx.background_spawn(task).await;
        let _ = this.update_in(cx, |this, window, cx| {
            let ok = result.is_ok();
            match result {
                Ok(value) => {
                    let outcome = done(value);
                    let level = if outcome.conflicts {
                        NotificationLevel::Warning
                    } else {
                        NotificationLevel::Success
                    };
                    if !outcome.summary.is_empty() {
                        crate::vcs::operations::notify(level, outcome.summary, window, cx);
                    }
                    if outcome.conflicts {
                        window.dispatch_action(Box::new(ResolveConflicts), cx);
                    }
                    crate::editor::reload_all_open_editors(window, cx);
                }
                Err(err) => crate::vcs::operations::notify(
                    NotificationLevel::Error,
                    crate::vcs::operations::error_text(&err),
                    window,
                    cx,
                ),
            }
            repository_changed(cx);
            after(this, ok, window, cx);
        });
    })
    .detach();
}

// ---------------------------------------------------------------------------
// Workspace actions
// ---------------------------------------------------------------------------

/// Install the workspace handlers of the history views' actions and
/// requests on the workspace's root element.
pub(crate) fn register_workspace_actions(
    root: Stateful<Div>,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    root.on_action(cx.listener(|this, _: &ShowGitLog, window, cx| {
        show_log_tab(this, LogTab::Log, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowStashesAndShelf, window, cx| {
        show_log_tab(this, LogTab::StashShelf, window, cx);
    }))
    .on_action(cx.listener(|this, _: &AnnotateWithGitBlame, window, cx| {
        toggle_annotate(this, window, cx);
    }))
    .on_action(cx.listener(|_, _: &ToggleInlineBlame, _, cx| {
        let on = !crate::vcs::annotate::inline_enabled(cx);
        crate::vcs::annotate::set_inline_blame(on, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowFileHistory, window, cx| {
        open(this, window, cx);
    }))
    .on_action(
        cx.listener(|this, request: &ShowFileHistoryFor, window, cx| {
            open_for(this, request.path.clone(), window, cx);
        }),
    )
    .on_action(cx.listener(|this, _: &ShowLocalHistory, window, cx| {
        crate::vcs::local_history::open(this, window, cx);
    }))
    .on_action(cx.listener(|this, request: &OpenCommitDiff, window, cx| {
        crate::vcs::diff_view::open_commit(
            this,
            request.id.clone(),
            request.relative.clone(),
            window,
            cx,
        );
    }))
    .on_action(cx.listener(|this, request: &ShowCommitInLog, window, cx| {
        if let Some(log) = show_log_tab(this, LogTab::Log, window, cx) {
            log.update(cx, |log, cx| log.show_commit(&request.id, cx));
        }
    }))
    .on_action(
        cx.listener(|this, request: &ShowCommitChanges, window, cx| {
            open_commit_changes(this, request.id.clone(), window, cx);
        }),
    )
}

/// Show the Git tool window on `tab`; returns its log view.
pub fn show_log_tab(
    workspace: &mut Workspace,
    tab: LogTab,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<GitLogView>> {
    workspace.show_tool_window(ToolWindowKind::Git, window, cx);
    let log = workspace.tool_window_body::<GitLogView>(ToolWindowKind::Git, window, cx)?;
    log.update(cx, |log, cx| log.set_tab(tab, window, cx));
    Some(log)
}

/// Annotate with Git Blame for the active editor (a toggle).
pub fn toggle_annotate(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(editor) = workspace.active_editor_entity() else {
        workspace.notify_info("vcs-no-active-file", window, cx);
        return;
    };
    let (path, text) = {
        let e = editor.read(cx);
        (e.path().to_path_buf(), e.text(cx).unwrap_or_default())
    };
    let services = workspace.services.clone();
    crate::vcs::annotate::toggle_annotate(&path, &text, &services, cx);
    editor.update(cx, |_, cx| cx.notify());
}

/// Open a tab with every change of commit `id` (Show Changes).
pub fn open_commit_changes(
    workspace: &mut Workspace,
    id: String,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let services = workspace.services.clone();
    let details = services.vcs.commit_details(&id);
    cx.spawn_in(window, async move |this, cx| {
        let vcs = services.vcs.clone();
        let patch = async move {
            let details = details.await?;
            let mut patch = String::new();
            for file in &details.files {
                let diff = vcs.commit_diff(&details.commit.id, &file.relative);
                if let Ok(diff) = diff.await {
                    patch.push_str(&diff.patch);
                    if !patch.ends_with('\n') {
                        patch.push('\n');
                    }
                }
            }
            anyhow::Ok((details, patch))
        };
        let result = cx.background_spawn(patch).await;
        let _ = this.update_in(cx, |ws, window, cx| match result {
            Ok((details, patch)) => {
                let root = ws
                    .services
                    .project
                    .roots()
                    .first()
                    .cloned()
                    .unwrap_or_default();
                let label = short_id(&details.commit.id).to_string();
                let path = root.join(&label);
                let source = DiffSource::Patch { patch, label };
                let panel = DiffPanel::open_source(path, source, false, ws.services.clone(), cx);
                ws.add_center_panel(panel.clone(), window, cx);
                panel.focus_handle(cx).focus(window, cx);
            }
            Err(err) => crate::vcs::operations::notify(
                NotificationLevel::Error,
                crate::vcs::operations::error_text(&err),
                window,
                cx,
            ),
        });
    })
    .detach();
}

// ---------------------------------------------------------------------------
// The file history tab
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FileHistoryTabState {
    path: PathBuf,
}

enum Load {
    Loading,
    Loaded,
    Failed(SharedString),
}

pub struct FileHistoryPanel {
    path: PathBuf,
    relative: String,
    services: Services,
    load: Load,
    commits: Vec<Commit>,
    selected: Option<usize>,
    /// The diff pane: the selected commit's change, or Compare with Local.
    diff: Option<Entity<DiffPanel>>,
    comparing_local: bool,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    _subscription: gpui_kit::Subscription,
}

impl FileHistoryPanel {
    pub fn new(path: PathBuf, services: Services, cx: &mut Context<Self>) -> Self {
        let relative = relative_path(&services, &path).unwrap_or_default();
        let subscription = cx.observe_global::<VcsGeneration>(|this, cx| this.reload(cx));
        let mut this = Self {
            path,
            relative,
            services,
            load: Load::Loading,
            commits: Vec::new(),
            selected: None,
            diff: None,
            comparing_local: false,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        };
        this.reload(cx);
        this
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn commits(&self) -> &[Commit] {
        &self.commits
    }

    pub fn selected_commit(&self) -> Option<&Commit> {
        self.selected.and_then(|ix| self.commits.get(ix))
    }

    pub fn diff(&self) -> Option<&Entity<DiffPanel>> {
        self.diff.as_ref()
    }

    pub fn is_comparing_local(&self) -> bool {
        self.comparing_local
    }

    pub fn is_loaded(&self) -> bool {
        matches!(self.load, Load::Loaded)
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(self.services.vcs.file_history(&self.path, HISTORY_LIMIT));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(commits) => {
                        let selected = this.selected_commit().map(|c| c.id.clone());
                        this.commits = commits;
                        this.load = Load::Loaded;
                        let ix = selected
                            .and_then(|id| this.commits.iter().position(|c| c.id == id))
                            .or_else(|| (!this.commits.is_empty()).then_some(0));
                        match ix {
                            Some(ix) => this.select(ix, cx),
                            None => {
                                this.selected = None;
                                this.diff = None;
                            }
                        }
                    }
                    Err(err) => this.load = Load::Failed(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Select a commit and show its change to the file.
    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(commit) = self.commits.get(ix) else {
            return;
        };
        self.selected = Some(ix);
        self.comparing_local = false;
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        self.diff = Some(DiffPanel::open_commit(
            commit.id.clone(),
            self.relative.clone(),
            false,
            self.services.clone(),
            cx,
        ));
        cx.notify();
    }

    /// Compare the file at the selected commit with its current text (the
    /// open editor's, else the file on disk).
    pub fn compare_with_local(&mut self, cx: &mut Context<Self>) {
        let Some(commit) = self.selected_commit().cloned() else {
            return;
        };
        let old = self.services.vcs.file_at(&commit.id, &self.relative);
        let current: BoxFuture<anyhow::Result<String>> =
            match crate::editor::open_text(&self.path, cx) {
                Some(text) => Box::pin(async move { anyhow::Ok(text) }),
                None => self.services.project.read_file(&self.path),
            };
        let task = cx.background_spawn(async move {
            let old = old.await?.unwrap_or_default();
            let new = current.await?;
            anyhow::Ok((old, new))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Ok((old, new)) = result {
                    let label = tr_args(
                        "vcs-history-vs-local",
                        &[("revision", short_id(&commit.id).to_string().into())],
                    )
                    .to_string();
                    this.diff = Some(DiffPanel::open_source(
                        this.path.clone(),
                        DiffSource::Texts { old, new, label },
                        true,
                        this.services.clone(),
                        cx,
                    ));
                    this.comparing_local = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || self.commits.is_empty() {
            return;
        }
        let current = self.selected.unwrap_or(0);
        let target = match event.keystroke.key.as_str() {
            "down" => current + 1,
            "up" => current.saturating_sub(1),
            "home" => 0,
            "end" => self.commits.len() - 1,
            "enter" => {
                if let Some(commit) = self.selected_commit() {
                    window.dispatch_action(
                        Box::new(OpenCommitDiff {
                            id: commit.id.clone(),
                            relative: self.relative.clone(),
                        }),
                        cx,
                    );
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        self.select(target.min(self.commits.len() - 1), cx);
        cx.stop_propagation();
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg) =
            (theme.muted_foreground, theme.list_active, theme.list_hover);
        let now = now();
        range
            .filter_map(|ix| {
                let c = self.commits.get(ix)?;
                let open = OpenCommitDiff {
                    id: c.id.clone(),
                    relative: self.relative.clone(),
                };
                Some(
                    h_flex()
                        .id(("file-history-row", ix))
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .gap_2()
                        .text_sm()
                        .cursor_pointer()
                        .when(self.selected == Some(ix), |el| el.bg(selected_bg))
                        .hover(|el| el.bg(hover_bg))
                        .on_click(cx.listener(
                            move |this, event: &gpui_kit::ClickEvent, window, cx| {
                                this.focus_handle.focus(window, cx);
                                this.select(ix, cx);
                                if event.click_count() >= 2 {
                                    window.dispatch_action(Box::new(open.clone()), cx);
                                }
                            },
                        ))
                        .child(
                            div()
                                .w(px(70.))
                                .flex_none()
                                .text_color(muted)
                                .child(short_id(&c.id).to_string()),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(c.subject.clone()))
                        .child(
                            div()
                                .w(px(110.))
                                .flex_none()
                                .truncate()
                                .text_color(muted)
                                .child(c.author.clone()),
                        )
                        .child(
                            div()
                                .w(px(80.))
                                .flex_none()
                                .text_color(muted)
                                .child(relative_time(c.timestamp, now)),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Register the builder that restores file history tabs.
pub(crate) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, FILE_HISTORY_PANEL_NAME, move |ctx, _, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        let path = match ctx.info() {
            PanelInfo::Panel(value) => serde_json::from_value::<FileHistoryTabState>(value.clone())
                .ok()
                .map(|s| s.path),
            _ => None,
        }
        .unwrap_or_default();
        panel_handle(cx.new(|cx| FileHistoryPanel::new(path, services, cx)))
    });
}

/// Show History for the active editor's file.
pub fn open(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<FileHistoryPanel>> {
    let Some(path) = workspace
        .active_editor_entity()
        .map(|e| e.read(cx).path().to_path_buf())
    else {
        workspace.notify_info("vcs-no-active-file", window, cx);
        return None;
    };
    Some(open_for(workspace, path, window, cx))
}

/// Show History for `path`, reusing its tab.
pub fn open_for(
    workspace: &mut Workspace,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<FileHistoryPanel> {
    if let Some(panel) = find_panel_entity::<FileHistoryPanel>(workspace, cx, |p| p.path == path) {
        let id = gpui_kit::component::dock::PanelId::from(panel.entity_id());
        workspace
            .dock_area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
        return panel;
    }
    let services = workspace.services.clone();
    let panel = cx.new(|cx| FileHistoryPanel::new(path, services, cx));
    workspace.add_center_panel(panel.clone(), window, cx);
    panel.focus_handle(cx).focus(window, cx);
    panel
}

impl BasePanel for FileHistoryPanel {
    fn panel_name(&self) -> &'static str {
        FILE_HISTORY_PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        let state = FileHistoryTabState {
            path: self.path.clone(),
        };
        PanelState {
            panel_name: FILE_HISTORY_PANEL_NAME.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(serde_json::to_value(state).unwrap_or_default()),
        }
    }
}

impl Panel for FileHistoryPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr_args(
            "vcs-history-tab",
            &[("file", self.file_name().into())],
        ))
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Recent).small().text_color(muted))
            .child(tr_args(
                "vcs-history-tab",
                &[("file", self.file_name().into())],
            ))
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for FileHistoryPanel {}

impl Focusable for FileHistoryPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FileHistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, bg) = (theme.muted_foreground, theme.border, theme.background);
        let toolbar = h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .text_sm()
            .child(div().flex_1().truncate().child(self.relative.clone()))
            .child(
                components::icon_button(
                    "file-history-refresh",
                    FerroIcon::Refresh,
                    tr("vcs-refresh"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(
                Button::new("file-history-compare")
                    .small()
                    .label(tr("vcs-history-compare-with-local"))
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.compare_with_local(cx))),
            );
        let body: AnyElement = match &self.load {
            Load::Loading => h_flex()
                .flex_1()
                .justify_center()
                .gap_2()
                .text_color(muted)
                .child(Spinner::new().small())
                .child(tr("vcs-log-loading"))
                .into_any_element(),
            Load::Failed(err) => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Error,
                    tr("vcs-history-failed"),
                    Some(err.clone()),
                    cx,
                ))
                .into_any_element(),
            Load::Loaded if self.commits.is_empty() => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Git,
                    tr("vcs-history-empty"),
                    None,
                    cx,
                ))
                .into_any_element(),
            Load::Loaded => h_flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("file-history-list")
                        .w(px(420.))
                        .flex_none()
                        .h_full()
                        .border_r_1()
                        .border_color(border)
                        .track_focus(&self.focus_handle)
                        .on_key_down(cx.listener(Self::on_key_down))
                        .aria_label(tr("vcs-history"))
                        .child(
                            uniform_list(
                                "file-history-rows",
                                self.commits.len(),
                                cx.processor(|this, range: Range<usize>, _, cx| {
                                    this.render_rows(range, cx)
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .size_full(),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .children(self.diff.clone()),
                )
                .into_any_element(),
        };
        v_flex()
            .id("file-history-panel")
            .size_full()
            .bg(bg)
            .child(toolbar)
            .child(body)
    }
}
