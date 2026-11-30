//! Stashes & Shelf: a tab of the Git tool window next to the Log, listing
//! `git stash` entries (Apply, Pop, Drop) and IntelliJ-style shelved
//! changes (Unshelve, Unshelve and keep, Delete, a preview of the patch).
//! Stashes and shelves are created from the Commit tool window.
//!
//! The lists reload whenever the repository changes ([`VcsGeneration`]).
//! Applying a stash or a shelf first snapshots the uncommitted files into
//! Local History.

use ferro_services::{OperationOutcome, Services, Shelf, Stash};
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::vcs::{
    VcsGeneration,
    diff_view::{DiffPanel, DiffSource},
    history::run_operation,
    now, relative_time,
};

/// The selected row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StashSelection {
    Stash(usize),
    Shelf(String),
}

pub struct StashShelfView {
    services: Services,
    loading: bool,
    error: Option<SharedString>,
    stashes: Vec<Stash>,
    shelves: Vec<Shelf>,
    selected: Option<StashSelection>,
    preview: Option<Entity<DiffPanel>>,
    busy: bool,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl StashShelfView {
    pub fn new(services: Services, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe_global::<VcsGeneration>(|this, cx| this.refresh(cx));
        let mut this = Self {
            services,
            loading: true,
            error: None,
            stashes: Vec::new(),
            shelves: Vec::new(),
            selected: None,
            preview: None,
            busy: false,
            focus_handle: cx.focus_handle(),
            _subscription: subscription,
        };
        this.refresh(cx);
        this
    }

    pub fn stashes(&self) -> &[Stash] {
        &self.stashes
    }

    pub fn shelves(&self) -> &[Shelf] {
        &self.shelves
    }

    pub fn selected(&self) -> Option<&StashSelection> {
        self.selected.as_ref()
    }

    pub fn preview(&self) -> Option<&Entity<DiffPanel>> {
        self.preview.as_ref()
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let stashes = cx.background_spawn(self.services.vcs.stashes());
        let shelves = cx.background_spawn(self.services.vcs.shelves());
        cx.spawn(async move |this, cx| {
            let (stashes, shelves) = (stashes.await, shelves.await);
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                this.error = None;
                match stashes {
                    Ok(s) => this.stashes = s,
                    Err(err) => this.error = Some(err.to_string().into()),
                }
                match shelves {
                    Ok(s) => this.shelves = s,
                    Err(err) => this.error = Some(err.to_string().into()),
                }
                // Drop a selection that no longer exists.
                let keep = match &this.selected {
                    Some(StashSelection::Stash(ix)) => *ix < this.stashes.len(),
                    Some(StashSelection::Shelf(id)) => this.shelves.iter().any(|s| &s.id == id),
                    None => true,
                };
                if !keep {
                    this.selected = None;
                    this.preview = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_stash(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(StashSelection::Stash(index));
        self.preview = None;
        cx.notify();
    }

    /// Select a shelf and preview its patch.
    pub fn select_shelf(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(shelf) = self.shelves.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        self.selected = Some(StashSelection::Shelf(shelf.id.clone()));
        let task = cx.background_spawn(self.services.vcs.shelf_patch(&shelf.id));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.selected != Some(StashSelection::Shelf(shelf.id.clone())) {
                    return;
                }
                let patch = match result {
                    Ok(patch) => patch,
                    Err(err) => {
                        this.error = Some(err.to_string().into());
                        return;
                    }
                };
                let root = this
                    .services
                    .project
                    .roots()
                    .first()
                    .cloned()
                    .unwrap_or_default();
                let path = shelf
                    .files
                    .first()
                    .map(|f| crate::vcs::diff_view::absolute(&this.services, f))
                    .unwrap_or(root);
                this.preview = Some(DiffPanel::open_source(
                    path,
                    DiffSource::Patch {
                        patch,
                        label: shelf.name.clone(),
                    },
                    false,
                    this.services.clone(),
                    cx,
                ));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn finish(this: &mut Self, _: bool, _: &mut Window, cx: &mut Context<Self>) {
        this.busy = false;
        cx.notify();
    }

    /// Apply `stash@{index}`; `pop` also drops it.
    pub fn apply_stash(
        &mut self,
        index: usize,
        pop: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        run_operation(
            &self.services,
            Some(tr("vcs-local-history-before-unstash").to_string()),
            move |s: &Services| s.vcs.unstash(index, pop),
            |outcome| outcome,
            Self::finish,
            window,
            cx,
        );
    }

    pub fn drop_stash(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let message = self
            .stashes
            .get(index)
            .map(|s| s.message.clone())
            .unwrap_or_default();
        self.busy = true;
        run_operation(
            &self.services,
            None,
            move |s: &Services| s.vcs.drop_stash(index),
            move |()| {
                OperationOutcome::done(tr_args("vcs-stash-dropped", &[("stash", message.into())]))
            },
            Self::finish,
            window,
            cx,
        );
    }

    /// Apply a shelf; `remove` deletes it afterwards (Unshelve), otherwise
    /// it stays (Unshelve and keep).
    pub fn unshelve(
        &mut self,
        id: &str,
        remove: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = id.to_string();
        self.busy = true;
        run_operation(
            &self.services,
            Some(tr("vcs-local-history-before-unshelve").to_string()),
            move |s: &Services| s.vcs.unshelve(&id, remove),
            |outcome| outcome,
            Self::finish,
            window,
            cx,
        );
    }

    pub fn delete_shelf(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .shelves
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let id = id.to_string();
        self.busy = true;
        run_operation(
            &self.services,
            None,
            move |s: &Services| s.vcs.delete_shelf(&id),
            move |()| {
                OperationOutcome::done(tr_args("vcs-shelf-deleted", &[("shelf", name.into())]))
            },
            Self::finish,
            window,
            cx,
        );
    }

    fn header(label: SharedString, count: usize, cx: &App) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .px_2()
            .pt_2()
            .pb_1()
            .gap_1()
            .text_xs()
            .text_color(muted)
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .child(label)
            .child(format!("({count})"))
            .into_any_element()
    }

    fn render_stash(&self, ix: usize, stash: &Stash, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, selected_bg, hover) =
            (theme.muted_foreground, theme.list_active, theme.list_hover);
        let busy = self.busy;
        let index = stash.index;
        h_flex()
            .id(("vcs-stash-row", ix))
            .px_2()
            .py_1()
            .gap_2()
            .text_sm()
            .cursor_pointer()
            .when(self.selected == Some(StashSelection::Stash(index)), |el| {
                el.bg(selected_bg)
            })
            .hover(|el| el.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| this.select_stash(index, cx)))
            .child(Icon::from(FerroIcon::Container).small().text_color(muted))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(stash.message.clone()))
                    .child(div().text_xs().text_color(muted).child(format!(
                        "stash@{{{}}} · {} · {}",
                        stash.index,
                        stash.branch,
                        relative_time(stash.timestamp, now())
                    ))),
            )
            .child(
                Button::new(("vcs-stash-apply", ix))
                    .xsmall()
                    .label(tr("vcs-stash-apply"))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_stash(index, false, window, cx)
                    })),
            )
            .child(
                Button::new(("vcs-stash-pop", ix))
                    .xsmall()
                    .label(tr("vcs-stash-pop"))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.apply_stash(index, true, window, cx)
                    })),
            )
            .child(
                Button::new(("vcs-stash-drop", ix))
                    .xsmall()
                    .ghost()
                    .label(tr("vcs-stash-drop"))
                    .disabled(busy)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.drop_stash(index, window, cx)),
                    ),
            )
            .into_any_element()
    }

    fn render_shelf(&self, ix: usize, shelf: &Shelf, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, selected_bg, hover) =
            (theme.muted_foreground, theme.list_active, theme.list_hover);
        let busy = self.busy;
        let id = shelf.id.clone();
        let selected = self.selected == Some(StashSelection::Shelf(id.clone()));
        let (a, b, c, d) = (id.clone(), id.clone(), id.clone(), id);
        h_flex()
            .id(("vcs-shelf-row", ix))
            .px_2()
            .py_1()
            .gap_2()
            .text_sm()
            .cursor_pointer()
            .when(selected, |el| el.bg(selected_bg))
            .hover(|el| el.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| this.select_shelf(&a, cx)))
            .child(Icon::from(FerroIcon::Checklist).small().text_color(muted))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(shelf.name.clone()))
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} · {}",
                        tr_args("vcs-file-count", &[("count", shelf.files.len().into())]),
                        relative_time(shelf.timestamp, now())
                    ))),
            )
            .child(
                Button::new(("vcs-shelf-unshelve", ix))
                    .xsmall()
                    .label(tr("vcs-shelf-unshelve"))
                    .disabled(busy)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.unshelve(&b, true, window, cx)),
                    ),
            )
            .child(
                Button::new(("vcs-shelf-keep", ix))
                    .xsmall()
                    .label(tr("vcs-shelf-unshelve-keep"))
                    .disabled(busy)
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.unshelve(&c, false, window, cx)
                        }),
                    ),
            )
            .child(
                Button::new(("vcs-shelf-delete", ix))
                    .xsmall()
                    .ghost()
                    .label(tr("vcs-shelf-delete"))
                    .disabled(busy)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.delete_shelf(&d, window, cx)),
                    ),
            )
            .into_any_element()
    }
}

impl Focusable for StashShelfView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StashShelfView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, danger) = (theme.muted_foreground, theme.border, theme.danger);
        if self.loading {
            return h_flex()
                .size_full()
                .justify_center()
                .gap_2()
                .text_color(muted)
                .child(Spinner::new().small())
                .into_any_element();
        }
        let stash_rows: Vec<AnyElement> = self
            .stashes
            .clone()
            .iter()
            .enumerate()
            .map(|(ix, s)| self.render_stash(ix, s, cx))
            .collect();
        let shelf_rows: Vec<AnyElement> = self
            .shelves
            .clone()
            .iter()
            .enumerate()
            .map(|(ix, s)| self.render_shelf(ix, s, cx))
            .collect();
        let empty = |key: &str| {
            div()
                .px_3()
                .py_1()
                .text_xs()
                .text_color(muted)
                .child(tr(key))
                .into_any_element()
        };
        let list = v_flex()
            .id("vcs-stash-shelf-list")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .track_focus(&self.focus_handle)
            .aria_label(tr("vcs-stash-shelf"))
            .child(
                h_flex()
                    .px_1()
                    .py_1()
                    .child(div().flex_1())
                    .when(self.busy, |el| el.child(Spinner::new().small()))
                    .child(
                        components::icon_button(
                            "vcs-stash-refresh",
                            FerroIcon::Refresh,
                            tr("vcs-refresh"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .when_some(self.error.clone(), |el, err| {
                el.child(div().px_2().text_sm().text_color(danger).child(err))
            })
            .child(Self::header(tr("vcs-stashes"), self.stashes.len(), cx))
            .children(stash_rows)
            .when(self.stashes.is_empty(), |el| {
                el.child(empty("vcs-stashes-empty"))
            })
            .child(Self::header(tr("vcs-shelf"), self.shelves.len(), cx))
            .children(shelf_rows)
            .when(self.shelves.is_empty(), |el| {
                el.child(empty("vcs-shelf-empty"))
            });
        h_flex()
            .size_full()
            .child(list)
            .when_some(self.preview.clone(), |el, preview| {
                el.child(
                    div()
                        .w(px(420.))
                        .flex_none()
                        .h_full()
                        .border_l_1()
                        .border_color(border)
                        .child(preview),
                )
            })
            .into_any_element()
    }
}
