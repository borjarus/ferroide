//! The Git Branches popup (IntelliJ), opened from the title bar's branch
//! widget or Show Branches: a search field, repository actions at the top
//! (Update Project, Commit…, Push…, Fetch, New Branch…, Checkout Tag or
//! Revision…), then the local and remote branches with ahead/behind counts
//! and upstreams. The selected branch's actions — IntelliJ's submenu — show
//! in a second column.
//!
//! Keyboard: type to filter, Up/Down select, Enter runs the action or checks
//! out the branch, Right moves into the branch's actions (Up/Down, Enter),
//! Left goes back, Escape closes.

use ferro_services::Branch;
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    vcs::operations::{self, with_commit_view},
    workspace::Workspace,
};

/// The repository actions at the top of the popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopAction {
    UpdateProject,
    Commit,
    Push,
    Fetch,
    NewBranch,
    CheckoutRevision,
}

impl TopAction {
    pub const ALL: [TopAction; 6] = [
        TopAction::UpdateProject,
        TopAction::Commit,
        TopAction::Push,
        TopAction::Fetch,
        TopAction::NewBranch,
        TopAction::CheckoutRevision,
    ];

    fn label(self) -> SharedString {
        tr(match self {
            TopAction::UpdateProject => "action-update-project",
            TopAction::Commit => "action-commit",
            TopAction::Push => "action-push",
            TopAction::Fetch => "action-fetch",
            TopAction::NewBranch => "action-new-branch",
            TopAction::CheckoutRevision => "vcs-checkout-revision",
        })
    }

    fn icon(self) -> FerroIcon {
        match self {
            TopAction::UpdateProject => FerroIcon::ArrowDown,
            TopAction::Commit => FerroIcon::Commit,
            TopAction::Push => FerroIcon::ArrowUp,
            TopAction::Fetch => FerroIcon::Refresh,
            TopAction::NewBranch => FerroIcon::Add,
            TopAction::CheckoutRevision => FerroIcon::Branch,
        }
    }
}

/// What can be done with one branch (the popup's submenu).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchAction {
    Checkout,
    NewBranchFrom,
    CheckoutAndRebase,
    RebaseCurrentOnto,
    MergeIntoCurrent,
    Push,
    Rename,
    Delete,
}

/// The actions of `branch`, IntelliJ's order.
pub fn branch_actions(branch: &Branch, current: Option<&str>) -> Vec<BranchAction> {
    use BranchAction::*;
    if branch.is_remote {
        vec![
            Checkout,
            NewBranchFrom,
            CheckoutAndRebase,
            RebaseCurrentOnto,
            MergeIntoCurrent,
        ]
    } else if current == Some(branch.name.as_str()) {
        vec![NewBranchFrom, Push, Rename]
    } else {
        vec![
            Checkout,
            NewBranchFrom,
            CheckoutAndRebase,
            RebaseCurrentOnto,
            MergeIntoCurrent,
            Rename,
            Delete,
        ]
    }
}

fn action_label(action: BranchAction, branch: &str, current: &str) -> SharedString {
    let args = [
        ("branch", branch.to_string().into()),
        ("current", current.to_string().into()),
    ];
    let key = match action {
        BranchAction::Checkout => "vcs-branch-checkout",
        BranchAction::NewBranchFrom => "vcs-branch-new-from",
        BranchAction::CheckoutAndRebase => "vcs-branch-checkout-rebase",
        BranchAction::RebaseCurrentOnto => "vcs-branch-rebase-onto",
        BranchAction::MergeIntoCurrent => "vcs-branch-merge-into",
        BranchAction::Push => "vcs-branch-push",
        BranchAction::Rename => "vcs-branch-rename",
        BranchAction::Delete => "vcs-branch-delete",
    };
    tr_args(key, &args)
}

/// A row of the popup's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Action(TopAction),
    /// The Local / Remote section titles (not selectable).
    Header(bool),
    /// Index into the branches.
    Branch(usize),
}

pub struct BranchPopup {
    workspace: WeakEntity<Workspace>,
    query: Entity<InputState>,
    branches: Vec<Branch>,
    current: Option<String>,
    items: Vec<Item>,
    selected: usize,
    /// The highlighted action of the selected branch, while the keyboard is
    /// in the submenu.
    submenu: Option<usize>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl BranchPopup {
    fn new(
        workspace: WeakEntity<Workspace>,
        branches: Vec<Branch>,
        current: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("vcs-branches-search-placeholder"))
        });
        let subscriptions = vec![cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.rebuild(cx);
            }
        })];
        let mut this = Self {
            workspace,
            query,
            branches,
            current,
            items: Vec::new(),
            selected: 0,
            submenu: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.rebuild(cx);
        this
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().trim().to_lowercase();
        let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
        let mut items: Vec<Item> = TopAction::ALL
            .into_iter()
            .filter(|a| matches(&a.label()))
            .map(Item::Action)
            .collect();
        for remote in [false, true] {
            let branches: Vec<Item> = self
                .branches
                .iter()
                .enumerate()
                .filter(|(_, b)| b.is_remote == remote && matches(&b.name))
                .map(|(ix, _)| Item::Branch(ix))
                .collect();
            if !branches.is_empty() {
                items.push(Item::Header(remote));
                items.extend(branches);
            }
        }
        self.items = items;
        self.submenu = None;
        // Filtering selects the first branch, as IntelliJ does.
        self.selected = if query.is_empty() {
            self.first_selectable(0).unwrap_or(0)
        } else {
            self.items
                .iter()
                .position(|i| matches!(i, Item::Branch(_)))
                .or_else(|| self.first_selectable(0))
                .unwrap_or(0)
        };
        cx.notify();
    }

    fn first_selectable(&self, from: usize) -> Option<usize> {
        (from..self.items.len()).find(|&i| !matches!(self.items[i], Item::Header(_)))
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn branches(&self) -> &[Branch] {
        &self.branches
    }

    pub fn selected(&self) -> Option<&Item> {
        self.items.get(self.selected)
    }

    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query
            .update(cx, |q, cx| q.set_value(text.to_string(), window, cx));
        self.rebuild(cx);
    }

    fn selected_branch(&self) -> Option<&Branch> {
        match self.items.get(self.selected) {
            Some(Item::Branch(ix)) => self.branches.get(*ix),
            _ => None,
        }
    }

    fn actions_of_selected(&self) -> Vec<BranchAction> {
        self.selected_branch()
            .map(|b| branch_actions(b, self.current.as_deref()))
            .unwrap_or_default()
    }

    fn move_selection(&mut self, down: bool) {
        if let Some(sub) = self.submenu {
            let n = self.actions_of_selected().len();
            if n > 0 {
                self.submenu = Some(if down {
                    (sub + 1).min(n - 1)
                } else {
                    sub.saturating_sub(1)
                });
            }
            return;
        }
        let mut ix = self.selected;
        loop {
            let next = if down {
                ix + 1
            } else {
                match ix.checked_sub(1) {
                    Some(i) => i,
                    None => return,
                }
            };
            if next >= self.items.len() {
                return;
            }
            ix = next;
            if !matches!(self.items[ix], Item::Header(_)) {
                self.selected = ix;
                return;
            }
        }
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(sub) = self.submenu {
            let (Some(branch), Some(action)) = (
                self.selected_branch().map(|b| b.name.clone()),
                self.actions_of_selected().get(sub).copied(),
            ) else {
                return;
            };
            self.run_branch_action(&branch, action, window, cx);
            return;
        }
        match self.items.get(self.selected).cloned() {
            Some(Item::Action(action)) => self.run_top_action(action, window, cx),
            Some(Item::Branch(ix)) => {
                let branch = self.branches[ix].clone();
                let action = branch_actions(&branch, self.current.as_deref())[0];
                self.run_branch_action(&branch.name, action, window, cx);
            }
            _ => {}
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => self.move_selection(true),
            "up" => self.move_selection(false),
            "enter" => self.activate(window, cx),
            "right" if self.submenu.is_none() && self.selected_branch().is_some() => {
                self.submenu = Some(0)
            }
            "left" if self.submenu.is_some() => self.submenu = None,
            "escape" => window.close_dialog(cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Run a repository action (closes the popup).
    pub fn run_top_action(
        &mut self,
        action: TopAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.close_dialog(cx);
        let _ = self.workspace.update(cx, |ws, cx| match action {
            TopAction::UpdateProject => {
                operations::show_update_project(ws, window, cx);
            }
            TopAction::Commit => {
                with_commit_view(ws, window, cx, |v, window, cx| v.focus_message(window, cx))
            }
            TopAction::Push => {
                operations::show_push(ws, window, cx);
            }
            TopAction::Fetch => operations::fetch(ws, window, cx),
            TopAction::NewBranch => {
                operations::show_new_branch(ws, None, window, cx);
            }
            TopAction::CheckoutRevision => {
                operations::show_checkout_revision(ws, window, cx);
            }
        });
    }

    /// Run an action on `branch` (closes the popup).
    pub fn run_branch_action(
        &mut self,
        branch: &str,
        action: BranchAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.close_dialog(cx);
        let branch = branch.to_string();
        let _ = self.workspace.update(cx, |ws, cx| {
            run_branch_action(ws, &branch, action, window, cx)
        });
    }

    fn render_item(&self, ix: usize, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg, success, info) = (
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
            theme.success,
            theme.info,
        );
        let is_selected = ix == self.selected;
        match item {
            Item::Header(remote) => div()
                .px_2()
                .pt_2()
                .pb_1()
                .text_xs()
                .text_color(muted)
                .child(if *remote {
                    tr("vcs-remote-branches")
                } else {
                    tr("vcs-local-branches")
                })
                .into_any_element(),
            Item::Action(action) => {
                let action = *action;
                h_flex()
                    .id(("vcs-branches-action", ix))
                    .h(px(24.))
                    .px_2()
                    .gap_2()
                    .text_sm()
                    .cursor_pointer()
                    .when(is_selected, |el| el.bg(selected_bg))
                    .hover(|el| el.bg(hover_bg))
                    .child(Icon::from(action.icon()).small().text_color(muted))
                    .child(action.label())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run_top_action(action, window, cx)
                    }))
                    .into_any_element()
            }
            Item::Branch(b) => {
                let branch = &self.branches[*b];
                let is_current = self.current.as_deref() == Some(branch.name.as_str());
                h_flex()
                    .id(("vcs-branches-branch", ix))
                    .h(px(24.))
                    .px_2()
                    .gap_2()
                    .text_sm()
                    .cursor_pointer()
                    .when(is_selected, |el| el.bg(selected_bg))
                    .hover(|el| el.bg(hover_bg))
                    .child(
                        Icon::from(if is_current {
                            FerroIcon::Ok
                        } else {
                            FerroIcon::Branch
                        })
                        .small()
                        .text_color(if is_current {
                            success
                        } else {
                            muted
                        }),
                    )
                    .child(
                        div()
                            .truncate()
                            .when(is_current, |el| {
                                el.font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            })
                            .child(branch.name.clone()),
                    )
                    .when(branch.ahead > 0, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(info)
                                .child(format!("↑{}", branch.ahead)),
                        )
                    })
                    .when(branch.behind > 0, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(info)
                                .child(format!("↓{}", branch.behind)),
                        )
                    })
                    .child(div().flex_1())
                    .when_some(branch.upstream.clone(), |el, upstream| {
                        el.child(div().text_xs().text_color(muted).truncate().child(upstream))
                    })
                    .child(
                        Icon::from(FerroIcon::ChevronRight)
                            .xsmall()
                            .text_color(muted),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = ix;
                        this.submenu = None;
                        cx.notify();
                    }))
                    .into_any_element()
            }
        }
    }

    fn render_submenu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let branch = self.selected_branch()?.clone();
        let current = self.current.clone().unwrap_or_else(|| "HEAD".into());
        let theme = cx.theme();
        let (selected_bg, hover_bg, border, muted) = (
            theme.list_active,
            theme.list_hover,
            theme.border,
            theme.muted_foreground,
        );
        let actions = branch_actions(&branch, self.current.as_deref());
        Some(
            v_flex()
                .id("vcs-branch-actions")
                .w(px(300.))
                .flex_none()
                .border_l_1()
                .border_color(border)
                .py_1()
                .child(
                    div()
                        .px_2()
                        .pb_1()
                        .text_xs()
                        .text_color(muted)
                        .truncate()
                        .child(branch.name.clone()),
                )
                .children(actions.into_iter().enumerate().map(|(ix, action)| {
                    let name = branch.name.clone();
                    h_flex()
                        .id(("vcs-branch-action", ix))
                        .h(px(24.))
                        .px_2()
                        .text_sm()
                        .cursor_pointer()
                        .when(self.submenu == Some(ix), |el| el.bg(selected_bg))
                        .hover(|el| el.bg(hover_bg))
                        .child(
                            div()
                                .truncate()
                                .child(action_label(action, &name, &current)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.run_branch_action(&name, action, window, cx)
                        }))
                }))
                .into_any_element(),
        )
    }
}

/// Run a branch action from the popup (or a test).
pub fn run_branch_action(
    ws: &mut Workspace,
    branch: &str,
    action: BranchAction,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    match action {
        BranchAction::Checkout => operations::checkout(ws, branch, window, cx),
        BranchAction::NewBranchFrom => {
            operations::show_new_branch(ws, Some(branch.to_string()), window, cx);
        }
        BranchAction::CheckoutAndRebase => operations::checkout_and_rebase(ws, branch, window, cx),
        BranchAction::RebaseCurrentOnto => operations::rebase(ws, branch, window, cx),
        BranchAction::MergeIntoCurrent => operations::merge(ws, branch, window, cx),
        BranchAction::Push => {
            operations::show_push(ws, window, cx);
        }
        BranchAction::Rename => {
            operations::show_rename_branch(ws, branch, window, cx);
        }
        BranchAction::Delete => operations::delete_branch(ws, branch, false, window, cx),
    }
}

impl Focusable for BranchPopup {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for BranchPopup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items: Vec<AnyElement> = self
            .items
            .clone()
            .iter()
            .enumerate()
            .map(|(ix, item)| self.render_item(ix, item, cx))
            .collect();
        let submenu = self.render_submenu(cx);
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("vcs-branch-popup")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_key_down))
            .gap_2()
            .child(Input::new(&self.query).aria_label(tr("vcs-branches-search-placeholder")))
            .child(
                h_flex()
                    .h(px(380.))
                    .items_start()
                    .child(
                        v_flex()
                            .id("vcs-branch-list")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .aria_label(tr("action-show-branches"))
                            .children(items)
                            .when(self.items.is_empty(), |el| {
                                el.child(
                                    div()
                                        .p_2()
                                        .text_sm()
                                        .text_color(muted)
                                        .child(tr("vcs-branches-no-match")),
                                )
                            }),
                    )
                    .children(submenu),
            )
    }
}

/// Open the Git Branches popup.
pub fn open(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<BranchPopup> {
    let weak = cx.entity().downgrade();
    let branches = ws.status.branches.clone();
    let current = ws.status.branch.as_ref().map(|b| b.name.clone());
    let view = cx.new(|cx| BranchPopup::new(weak, branches, current, window, cx));
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("vcs-branches-title"))
            .w(px(720.))
            .child(content.clone())
    });
    let query = view.read(cx).query.clone();
    query.update(cx, |q, cx| q.focus(window, cx));
    // The branch list may be stale; the workspace reloads it.
    operations::reload(ws, cx);
    view
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_actions_depend_on_the_kind_of_branch() {
        let local = Branch {
            name: "develop".into(),
            ..Default::default()
        };
        let remote = Branch {
            name: "origin/main".into(),
            is_remote: true,
            ..Default::default()
        };
        let current = Some("main");
        assert!(branch_actions(&local, current).contains(&BranchAction::Delete));
        assert_eq!(branch_actions(&local, current)[0], BranchAction::Checkout);
        assert!(!branch_actions(&remote, current).contains(&BranchAction::Delete));
        let main = Branch {
            name: "main".into(),
            ..Default::default()
        };
        assert_eq!(
            branch_actions(&main, current),
            vec![
                BranchAction::NewBranchFrom,
                BranchAction::Push,
                BranchAction::Rename
            ]
        );
    }
}
