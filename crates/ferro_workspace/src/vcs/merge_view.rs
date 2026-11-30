//! The 3-way merge view: ours (left), the result (center) and theirs
//! (right), with the common base on demand, for a file with conflicts.
//!
//! Each conflict is resolved with Accept Left / Accept Both / Accept Right /
//! Ignore (keep the base); Apply writes the result once nothing is left.
//! Keyboard: F7 / Shift+F7 move to the next / previous conflict; every
//! button is reachable with Tab.

use std::path::{Path, PathBuf};

use ferro_services::Services;
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    WeakEntity, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dock::{
            BasePanel, Panel, PanelControl, PanelEvent, PanelInfo, PanelState, panel_handle,
            register_panel,
        },
        h_flex,
        notification::Notification,
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use serde::{Deserialize, Serialize};

use crate::{
    vcs::{
        diff_view::find_panel,
        merge_model::{Conflict, MergeModel, Resolution, Segment},
        repository_changed,
    },
    workspace::Workspace,
};

pub const MERGE_PANEL_NAME: &str = "ferro.merge";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MergeTabState {
    path: PathBuf,
}

enum Content {
    Loading,
    Loaded(MergeModel),
    /// The file has no (more) conflicts.
    NoConflict,
    Failed(SharedString),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Ours,
    Base,
    Result,
    Theirs,
}

pub struct MergePanel {
    path: PathBuf,
    services: Services,
    content: Content,
    /// The current conflict.
    current: usize,
    show_base: bool,
    applying: bool,
    applied: bool,
    error: Option<SharedString>,
    scrolls: [ScrollHandle; 4],
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl MergePanel {
    pub fn open(path: PathBuf, services: Services, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let mut this = Self {
                path,
                services,
                content: Content::Loading,
                current: 0,
                show_base: false,
                applying: false,
                applied: false,
                error: None,
                scrolls: Default::default(),
                focus_handle: cx.focus_handle(),
                _subscriptions: Vec::new(),
            };
            // Resolved elsewhere (Accept Yours / Theirs in Resolve
            // Conflicts): the tab says so instead of offering stale chunks.
            this._subscriptions
                .push(
                    cx.observe_global::<crate::vcs::VcsGeneration>(|this: &mut Self, cx| {
                        this.check_still_conflicted(cx)
                    }),
                );
            this.reload(cx);
            this
        })
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.content = Content::Loading;
        let task = cx.background_spawn(self.services.vcs.conflicts());
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.content = match result {
                    Err(err) => Content::Failed(err.to_string().into()),
                    Ok(conflicts) => match conflicts.iter().find(|c| c.path == path) {
                        None => Content::NoConflict,
                        Some(conflict) => {
                            match MergeModel::parse(&ferro_services::mock::conflict_markers(
                                conflict,
                            )) {
                                Ok(mut model) => {
                                    if model.ours_label.is_empty() {
                                        model.ours_label = conflict.ours_label.clone();
                                    }
                                    if model.theirs_label.is_empty() {
                                        model.theirs_label = conflict.theirs_label.clone();
                                    }
                                    Content::Loaded(model)
                                }
                                Err(err) => Content::Failed(err.to_string().into()),
                            }
                        }
                    },
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Show "no conflicts" once the file was resolved outside this tab.
    fn check_still_conflicted(&mut self, cx: &mut Context<Self>) {
        if self.applied || !matches!(self.content, Content::Loaded(_)) {
            return;
        }
        let task = cx.background_spawn(self.services.vcs.conflicts());
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let Ok(conflicts) = task.await else { return };
            if conflicts.iter().any(|c| c.path == path) {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if !this.applied {
                    this.content = Content::NoConflict;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn model(&self) -> Option<&MergeModel> {
        match &self.content {
            Content::Loaded(model) => Some(model),
            _ => None,
        }
    }

    pub fn is_applied(&self) -> bool {
        self.applied
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub fn current(&self) -> usize {
        self.current
    }

    /// Resolve the current conflict and move to the next unresolved one.
    pub fn resolve(&mut self, ix: usize, resolution: Option<Resolution>, cx: &mut Context<Self>) {
        if let Content::Loaded(model) = &mut self.content {
            model.resolve(ix, resolution);
            self.error = None;
            if resolution.is_some()
                && let Some(next) = model.next_unresolved(ix)
            {
                self.go_to(next, cx);
            }
        }
        cx.notify();
    }

    pub fn go_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(count) = self.model().map(MergeModel::conflict_count) else {
            return;
        };
        if count == 0 {
            return;
        }
        self.current = ix.min(count - 1);
        if let Some(seg) = self.model().and_then(|m| m.segment_of(self.current)) {
            for scroll in &self.scrolls {
                scroll.scroll_to_item(seg);
            }
        }
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(count) = self.model().map(MergeModel::conflict_count) else {
            return;
        };
        if count == 0 {
            return;
        }
        let next = if forward {
            (self.current + 1) % count
        } else {
            (self.current + count - 1) % count
        };
        self.go_to(next, cx);
    }

    pub fn set_show_base(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_base = show;
        cx.notify();
    }

    /// Write the merged result and mark the file resolved.
    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.model().and_then(MergeModel::result_text) else {
            return;
        };
        self.applying = true;
        let task = cx.background_spawn(self.services.vcs.resolve_conflict(&self.path, &text));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.applying = false;
                match result {
                    Ok(()) => {
                        this.applied = true;
                        window.push_notification(
                            Notification::success(tr_args(
                                "vcs-merge-applied",
                                &[("file", this.file_name().into())],
                            )),
                            cx,
                        );
                        repository_changed(cx);
                        offer_continue(this.services.clone(), window, cx);
                    }
                    Err(err) => this.error = Some(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if event.keystroke.key == "f7" && !m.control && !m.alt && !m.platform {
            self.step(!m.shift, cx);
            cx.stop_propagation();
        }
    }

    fn render_pane(&self, pane: Pane, model: &MergeModel, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, warning, success, accent) = (
            theme.muted_foreground,
            theme.border,
            theme.warning,
            theme.success,
            theme.accent,
        );
        let mono = theme.mono_font_family.clone();
        let mono_size = theme.mono_font_size;
        let title: SharedString = match pane {
            Pane::Ours => tr_args(
                "vcs-merge-ours",
                &[("label", model.ours_label.clone().into())],
            ),
            Pane::Theirs => tr_args(
                "vcs-merge-theirs",
                &[("label", model.theirs_label.clone().into())],
            ),
            Pane::Base => tr("vcs-merge-base"),
            Pane::Result => tr("vcs-merge-result"),
        };
        let scroll_ix = match pane {
            Pane::Ours => 0,
            Pane::Base => 1,
            Pane::Result => 2,
            Pane::Theirs => 3,
        };
        let lines = |lines: &[String]| {
            v_flex().children(
                lines
                    .iter()
                    .map(|l| div().min_h(px(18.)).whitespace_nowrap().child(l.clone())),
            )
        };
        let mut conflict_ix = 0;
        let segments: Vec<AnyElement> = model
            .segments
            .iter()
            .enumerate()
            .map(|(seg, segment)| match segment {
                Segment::Common(common) => div()
                    .id(("vcs-merge-seg", seg))
                    .child(lines(common))
                    .into_any_element(),
                Segment::Conflict(conflict) => {
                    let ix = conflict_ix;
                    conflict_ix += 1;
                    let resolved = conflict.resolution.is_some();
                    let color = if resolved { success } else { warning };
                    let body = match pane {
                        Pane::Ours => lines(&conflict.ours).into_any_element(),
                        Pane::Theirs => lines(&conflict.theirs).into_any_element(),
                        Pane::Base => lines(&conflict.base).into_any_element(),
                        Pane::Result => match conflict.resolved_lines() {
                            Some(resolved) => lines(&resolved).into_any_element(),
                            None => div()
                                .italic()
                                .text_color(muted)
                                .child(tr("vcs-merge-unresolved"))
                                .into_any_element(),
                        },
                    };
                    v_flex()
                        .id(("vcs-merge-seg", seg))
                        .my_1()
                        .border_l_2()
                        .border_color(color)
                        .bg(color.opacity(0.12))
                        .when(ix == self.current, |el| {
                            el.border_1().border_l_2().border_color(accent)
                        })
                        .when(pane == Pane::Result, |el| {
                            el.child(self.render_conflict_actions(ix, conflict, cx))
                        })
                        .child(div().pl_1().child(body))
                        .on_click(cx.listener(move |this, _, _, cx| this.go_to(ix, cx)))
                        .into_any_element()
                }
            })
            .collect();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .border_r_1()
            .border_color(border)
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(muted)
                    .border_b_1()
                    .border_color(border)
                    .truncate()
                    .child(title.clone()),
            )
            .child(
                v_flex()
                    .id(("vcs-merge-pane", scroll_ix))
                    .flex_1()
                    .min_h_0()
                    .p_1()
                    .overflow_scroll()
                    .track_scroll(&self.scrolls[scroll_ix])
                    .aria_label(title)
                    .font_family(mono)
                    .text_size(mono_size)
                    .children(segments),
            )
            .into_any_element()
    }

    fn render_conflict_actions(
        &self,
        ix: usize,
        conflict: &Conflict,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let current = conflict.resolution;
        let button = |id: &'static str,
                      key: &'static str,
                      resolution: Resolution,
                      cx: &mut Context<Self>| {
            Button::new((id, ix))
                .xsmall()
                .ghost()
                .label(tr(key))
                .selected(current == Some(resolution))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = (current != Some(resolution)).then_some(resolution);
                    this.resolve(ix, next, cx)
                }))
        };
        h_flex()
            .gap_1()
            .font_family(cx.theme().font_family.clone())
            .child(button(
                "vcs-merge-accept-left",
                "vcs-merge-accept-left",
                Resolution::Ours,
                cx,
            ))
            .child(button(
                "vcs-merge-accept-both",
                "vcs-merge-accept-both",
                Resolution::Both,
                cx,
            ))
            .child(button(
                "vcs-merge-accept-right",
                "vcs-merge-accept-right",
                Resolution::Theirs,
                cx,
            ))
            .child(button(
                "vcs-merge-ignore",
                "vcs-merge-ignore",
                Resolution::Base,
                cx,
            ))
    }
}

/// Register the builder that restores merge tabs from a saved layout.
pub(super) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, MERGE_PANEL_NAME, move |ctx, _, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        let path = match ctx.info() {
            PanelInfo::Panel(value) => serde_json::from_value::<MergeTabState>(value.clone())
                .ok()
                .map(|s| s.path),
            _ => None,
        }
        .unwrap_or_default();
        panel_handle(MergePanel::open(path, services, cx))
    });
}

/// Open the merge view for `path`; `None` opens the first conflicted file
/// or reports that there are no conflicts.
pub fn open(
    workspace: &mut Workspace,
    path: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(path) = path else {
        let task = cx.background_spawn(workspace.services.vcs.conflicts());
        cx.spawn_in(window, async move |this, cx| {
            let conflicts = task.await;
            let _ = this.update_in(cx, |this, window, cx| match conflicts {
                Ok(conflicts) => match conflicts.first() {
                    Some(first) => open(this, Some(first.path.clone()), window, cx),
                    None => this.notify_info("vcs-merge-no-conflicts", window, cx),
                },
                Err(err) => window.push_notification(Notification::error(err.to_string()), cx),
            });
        })
        .detach();
        return;
    };
    if let Some(id) = find_panel::<MergePanel>(workspace, cx, |p| p.path == path) {
        workspace
            .dock_area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
        return;
    }
    let panel = MergePanel::open(path, workspace.services.clone(), cx);
    workspace.add_center_panel(panel.clone(), window, cx);
    panel.focus_handle(cx).focus(window, cx);
}

impl BasePanel for MergePanel {
    fn panel_name(&self) -> &'static str {
        MERGE_PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        PanelState {
            panel_name: MERGE_PANEL_NAME.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(
                serde_json::to_value(MergeTabState {
                    path: self.path.clone(),
                })
                .unwrap_or_default(),
            ),
        }
    }
}

impl Panel for MergePanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr_args(
            "vcs-merge-tab",
            &[("file", self.file_name().into())],
        ))
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Merge).small().text_color(muted))
            .child(tr_args(
                "vcs-merge-tab",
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

impl EventEmitter<PanelEvent> for MergePanel {}

impl Focusable for MergePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn status_color(unresolved: usize, cx: &App) -> Hsla {
    if unresolved == 0 {
        cx.theme().success
    } else {
        cx.theme().warning
    }
}

impl Render for MergePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, danger, background) = (
            theme.muted_foreground,
            theme.border,
            theme.danger,
            theme.background,
        );

        let body: AnyElement = match &self.content {
            Content::Loading => h_flex()
                .flex_1()
                .justify_center()
                .gap_2()
                .text_color(muted)
                .child(Spinner::new().small())
                .child(tr("vcs-merge-loading"))
                .into_any_element(),
            Content::Failed(err) => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Error,
                    tr("vcs-merge-failed"),
                    Some(err.clone()),
                    cx,
                ))
                .into_any_element(),
            Content::NoConflict => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Ok,
                    tr("vcs-merge-no-conflicts-in-file"),
                    None,
                    cx,
                ))
                .into_any_element(),
            Content::Loaded(model) => {
                let model = model.clone();
                let total = model.conflict_count();
                let unresolved = model.unresolved_count();
                let can_apply = unresolved == 0 && !self.applying && !self.applied;
                let toolbar = h_flex()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .text_sm()
                    .child(
                        components::icon_button(
                            "vcs-merge-prev",
                            FerroIcon::ArrowUp,
                            tr("vcs-merge-previous-conflict"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.step(false, cx))),
                    )
                    .child(
                        components::icon_button(
                            "vcs-merge-next",
                            FerroIcon::ArrowDown,
                            tr("vcs-merge-next-conflict"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.step(true, cx))),
                    )
                    .child(
                        div()
                            .id("vcs-merge-counter")
                            .text_color(status_color(unresolved, cx))
                            .child(tr_args(
                                "vcs-merge-counter",
                                &[
                                    ("current", (self.current + 1).min(total).into()),
                                    ("total", total.into()),
                                    ("unresolved", unresolved.into()),
                                ],
                            )),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("vcs-merge-show-base")
                            .small()
                            .ghost()
                            .label(tr("vcs-merge-show-base"))
                            .selected(self.show_base)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let show = !this.show_base;
                                this.set_show_base(show, cx)
                            })),
                    )
                    .child(
                        Button::new("vcs-merge-apply")
                            .small()
                            .primary()
                            .loading(self.applying)
                            .label(if self.applied {
                                tr("vcs-merge-done")
                            } else {
                                tr("vcs-merge-apply")
                            })
                            .disabled(!can_apply)
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    );
                let panes = h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_pane(Pane::Ours, &model, cx))
                    .when(self.show_base, |el| {
                        el.child(self.render_pane(Pane::Base, &model, cx))
                    })
                    .child(self.render_pane(Pane::Result, &model, cx))
                    .child(self.render_pane(Pane::Theirs, &model, cx));
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(toolbar)
                    .when_some(self.error.clone(), |el, err| {
                        el.child(
                            h_flex()
                                .px_2()
                                .gap_1()
                                .text_xs()
                                .text_color(danger)
                                .child(Icon::from(FerroIcon::Error).xsmall())
                                .child(err),
                        )
                    })
                    .child(panes)
                    .into_any_element()
            }
        };

        v_flex()
            .id("vcs-merge-panel")
            .key_context("MergePanel")
            .track_focus(&self.focus_handle)
            .aria_label(tr("vcs-merge"))
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .bg(background)
            .child(body)
    }
}

// ---------------------------------------------------------------------------
// Stage 9: Resolve Conflicts dialog
// ---------------------------------------------------------------------------

/// After the last conflict of a stopped merge / rebase was resolved, say
/// that it can continue now.
fn offer_continue(services: Services, window: &mut Window, cx: &mut App) {
    let conflicts = services.vcs.conflicts();
    let state = services.vcs.repository_state();
    window
        .spawn(cx, async move |cx| {
            let (Ok(conflicts), Ok(state)) = (conflicts.await, state.await) else {
                return;
            };
            if conflicts.is_empty() && state != ferro_services::RepositoryState::Clean {
                let _ = cx.update(|window, cx| {
                    crate::vcs::operations::notify(
                        ferro_services::NotificationLevel::Info,
                        tr("vcs-conflicts-all-resolved"),
                        window,
                        cx,
                    )
                });
            }
        })
        .detach();
}

/// The conflicted files of a stopped merge / rebase, each with Accept
/// Yours, Accept Theirs and Merge…; once none is left, Continue.
pub struct ConflictsDialog {
    workspace: WeakEntity<Workspace>,
    services: Services,
    conflicts: Option<Vec<ferro_services::MergeConflict>>,
    state: ferro_services::RepositoryState,
    busy: bool,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl ConflictsDialog {
    fn new(workspace: WeakEntity<Workspace>, services: Services, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            workspace,
            services,
            conflicts: None,
            state: Default::default(),
            busy: false,
            error: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![
                cx.observe_global::<crate::vcs::VcsGeneration>(|this, cx| this.reload(cx)),
            ],
        };
        this.reload(cx);
        this
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let conflicts = cx.background_spawn(self.services.vcs.conflicts());
        let state = cx.background_spawn(self.services.vcs.repository_state());
        cx.spawn(async move |this, cx| {
            let conflicts = conflicts.await;
            let state = state.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                match conflicts {
                    Ok(conflicts) => this.conflicts = Some(conflicts),
                    Err(err) => this.error = Some(err.to_string().into()),
                }
                this.state = state;
                cx.notify();
            });
        })
        .detach();
    }

    /// The conflicted files, once loaded.
    pub fn conflicts(&self) -> Option<&[ferro_services::MergeConflict]> {
        self.conflicts.as_deref()
    }

    /// Nothing is left to resolve and an operation waits to continue.
    pub fn can_continue(&self) -> bool {
        self.conflicts.as_ref().is_some_and(Vec::is_empty)
            && self.state != ferro_services::RepositoryState::Clean
    }

    /// Resolve `path` with one side as a whole.
    pub fn accept(&mut self, path: &Path, ours: bool, cx: &mut Context<Self>) {
        let Some(conflict) = self
            .conflicts
            .as_ref()
            .and_then(|c| c.iter().find(|c| c.path == path))
        else {
            return;
        };
        let text = if ours {
            conflict.ours.clone()
        } else {
            conflict.theirs.clone()
        };
        let task = cx.background_spawn(self.services.vcs.resolve_conflict(path, &text));
        let path = path.to_path_buf();
        self.busy = true;
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        if let Some(conflicts) = &mut this.conflicts {
                            conflicts.retain(|c| c.path != path);
                        }
                        repository_changed(cx);
                    }
                    Err(err) => this.error = Some(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Open the 3-way merge view of `path` (closes the dialog).
    pub fn merge(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_path_buf();
        window.close_dialog(cx);
        let _ = self
            .workspace
            .update(cx, |ws, cx| open(ws, Some(path), window, cx));
    }

    /// Continue the stopped operation (closes the dialog).
    pub fn continue_operation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        let _ = self.workspace.update(cx, |ws, cx| {
            crate::vcs::operations::continue_operation(ws, window, cx)
        });
    }
}

impl Focusable for ConflictsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ConflictsDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, danger, success) = (
            theme.muted_foreground,
            theme.border,
            theme.danger,
            theme.success,
        );
        let can_continue = self.can_continue();
        let body: AnyElement = match &self.conflicts {
            None => h_flex()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(Spinner::new().small())
                .child(tr("vcs-merge-loading"))
                .into_any_element(),
            Some(conflicts) if conflicts.is_empty() => h_flex()
                .gap_2()
                .text_sm()
                .child(Icon::from(FerroIcon::Ok).small().text_color(success))
                .child(if can_continue {
                    tr("vcs-conflicts-all-resolved")
                } else {
                    tr("vcs-merge-no-conflicts")
                })
                .into_any_element(),
            Some(conflicts) => {
                let rows: Vec<AnyElement> = conflicts
                    .iter()
                    .enumerate()
                    .map(|(ix, conflict)| {
                        let (yours, theirs, merge) = (
                            conflict.path.clone(),
                            conflict.path.clone(),
                            conflict.path.clone(),
                        );
                        h_flex()
                            .id(("vcs-conflict-row", ix))
                            .gap_1()
                            .px_2()
                            .py_1()
                            .text_sm()
                            .child(
                                Icon::from(FerroIcon::for_file(&conflict.relative))
                                    .small()
                                    .text_color(muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(conflict.relative.clone()),
                            )
                            .child(
                                Button::new(("vcs-accept-yours", ix))
                                    .xsmall()
                                    .label(tr("vcs-accept-yours"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.accept(&yours, true, cx)
                                    })),
                            )
                            .child(
                                Button::new(("vcs-accept-theirs", ix))
                                    .xsmall()
                                    .label(tr("vcs-accept-theirs"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.accept(&theirs, false, cx)
                                    })),
                            )
                            .child(
                                Button::new(("vcs-merge-file", ix))
                                    .xsmall()
                                    .primary()
                                    .label(tr("vcs-merge-file"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.merge(&merge, window, cx)
                                    })),
                            )
                            .into_any_element()
                    })
                    .collect();
                v_flex()
                    .id("vcs-conflict-list")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(border)
                    .rounded_md()
                    .children(rows)
                    .into_any_element()
            }
        };
        v_flex()
            .id("vcs-conflicts-dialog")
            .track_focus(&self.focus_handle)
            .gap_3()
            .child(body)
            .when_some(self.error.clone(), |el, err| {
                el.child(div().text_xs().text_color(danger).child(err))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("vcs-conflicts-close")
                            .small()
                            .label(tr("vcs-close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .when(can_continue, |el| {
                        el.child(
                            Button::new("vcs-conflicts-continue")
                                .small()
                                .primary()
                                .label(tr("vcs-continue"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.continue_operation(window, cx)
                                })),
                        )
                    }),
            )
    }
}

/// Resolve Conflicts…: the dialog listing every conflicted file.
pub fn show_conflicts(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<ConflictsDialog> {
    let weak = cx.entity().downgrade();
    let services = workspace.services.clone();
    let view = cx.new(|cx| ConflictsDialog::new(weak, services, cx));
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("action-resolve-conflicts"))
            .w(px(620.))
            .child(content.clone())
    });
    let handle = view.read(cx).focus_handle.clone();
    handle.focus(window, cx);
    view
}
