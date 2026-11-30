//! The Git tool window: the Log tab — a virtualized commit list with the
//! commit graph, ref badges, filters and a details pane — and the Stashes
//! & Shelf tab ([`super::stash_shelf`]).
//!
//! The log loads in pages through `VcsService::log_filtered` (2 000
//! commits, then 5 000 more whenever the list scrolls near the end, up to
//! [`MAX_COMMITS`]); the graph is laid out incrementally per page
//! ([`GraphLayout`]) and only the rows on screen are painted, so a history
//! of 100k commits scrolls like a short one.
//!
//! Filters (text, author, path, branch, since) go to the service: typing
//! is debounced, and the loaded commits are narrowed in memory at once
//! while the service answers. The details pane loads
//! `VcsService::commit_details` for the selected commit (in real
//! repositories log listings carry no files).
//!
//! Selection: click, Ctrl/Cmd+click toggles, Shift+click selects a range
//! (cherry-pick and revert take several commits). The context menu offers
//! Copy Revision Number, Show Changes, Checkout Revision, New Branch…, New
//! Tag…, Cherry-Pick, Revert Commit and Reset Current Branch to Here….
//!
//! Keyboard: Up/Down/PageUp/PageDown/Home/End move the selection; Enter
//! opens the diff of the selected file of the details pane.

use std::{collections::HashSet, ops::Range, rc::Rc, time::Duration};

use ferro_services::{
    Commit, CommitDetails, LogFilter, OperationOutcome, ResetMode, Services, matches_filter,
};
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    Action, AnyElement, AnyView, App, AppContext as _, Bounds, ClipboardItem, Context, Entity,
    FocusHandle, Focusable, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ParentElement as _, PathBuilder, Pixels, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    WeakEntity, Window, canvas,
    component::{
        ActiveTheme as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonGroup, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
        radio::Radio,
        spinner::Spinner,
        v_flex,
    },
    div, fill, point,
    prelude::FluentBuilder as _,
    px, size, uniform_list,
};

use crate::vcs::{
    VcsGeneration, change_color,
    diff_view::{OpenCommitDiff, short_id},
    graph::{GraphLayout, GraphRow},
    history::run_operation,
    now, relative_time,
    stash_shelf::StashShelfView,
};

/// The first page of the log.
pub const FIRST_PAGE: usize = 2_000;
/// Every further page.
pub const PAGE: usize = 5_000;
/// The most commits the log loads.
pub const MAX_COMMITS: usize = 200_000;
/// Load the next page when the list shows a row this close to the end.
pub const PREFETCH_ROWS: usize = 300;
/// How long typing in a filter pauses before the service is asked.
pub const FILTER_DEBOUNCE: Duration = Duration::from_millis(300);
const ROW_HEIGHT: f32 = 24.;
const LANE_WIDTH: f32 = 14.;

/// A command of the commit context menu.
type LogCommand = dyn Fn(&mut GitLogView, &mut Window, &mut Context<GitLogView>);

/// Select a commit in the Git log (from Annotate, file history, …).
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct ShowCommitInLog {
    pub id: String,
}

/// Open a tab with every change of a commit.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct ShowCommitChanges {
    pub id: String,
}

/// The tabs of the Git tool window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogTab {
    #[default]
    Log,
    StashShelf,
}

/// The "since" filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Since {
    #[default]
    Any,
    Day,
    Week,
    Month,
    Year,
}

impl Since {
    pub const ALL: [Since; 5] = [
        Since::Any,
        Since::Day,
        Since::Week,
        Since::Month,
        Since::Year,
    ];

    fn seconds(self) -> Option<i64> {
        match self {
            Since::Any => None,
            Since::Day => Some(86_400),
            Since::Week => Some(7 * 86_400),
            Since::Month => Some(30 * 86_400),
            Since::Year => Some(365 * 86_400),
        }
    }

    fn label(self) -> SharedString {
        tr(match self {
            Since::Any => "vcs-log-since-any",
            Since::Day => "vcs-log-since-day",
            Since::Week => "vcs-log-since-week",
            Since::Month => "vcs-log-since-month",
            Since::Year => "vcs-log-since-year",
        })
    }
}

enum Load {
    Loading,
    Loaded,
    Failed(SharedString),
}

enum Details {
    None,
    Loading(String),
    Loaded(Box<CommitDetails>),
    Failed(SharedString),
}

/// A ref badge on a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefBadge {
    Head,
    Local(String),
    Remote(String),
    Tag(String),
}

/// Split git's decoration list (`HEAD -> main`, `origin/main`,
/// `tag: v0.1.0`) into badges.
pub fn ref_badges(refs: &[String]) -> Vec<RefBadge> {
    let mut out = Vec::new();
    for r in refs {
        if let Some(branch) = r.strip_prefix("HEAD -> ") {
            out.push(RefBadge::Head);
            out.push(RefBadge::Local(branch.to_string()));
        } else if r == "HEAD" {
            out.push(RefBadge::Head);
        } else if let Some(tag) = r.strip_prefix("tag: ") {
            out.push(RefBadge::Tag(tag.to_string()));
        } else if r.starts_with("origin/") || r.starts_with("upstream/") {
            out.push(RefBadge::Remote(r.clone()));
        } else {
            out.push(RefBadge::Local(r.clone()));
        }
    }
    out
}

/// The commits of `commits` reachable from `branch`'s tip (by decoration).
fn reachable_from<'a>(commits: &'a [Commit], branch: &str) -> HashSet<&'a str> {
    let tip = commits.iter().find(|c| {
        ref_badges(&c.refs)
            .iter()
            .any(|b| matches!(b, RefBadge::Local(n) | RefBadge::Remote(n) if n == branch))
    });
    let by_id: std::collections::HashMap<&str, &Commit> =
        commits.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut seen = HashSet::new();
    let mut stack: Vec<&str> = tip.map(|c| c.id.as_str()).into_iter().collect();
    while let Some(id) = stack.pop() {
        if seen.insert(id)
            && let Some(c) = by_id.get(id)
        {
            stack.extend(c.parents.iter().map(String::as_str));
        }
    }
    seen
}

/// Whether a filter keeps the history closed under parents (no filter, or
/// only a branch): then the graph connects commits across pages.
fn keeps_graph(filter: &LogFilter) -> bool {
    filter.text.trim().is_empty()
        && filter.author.trim().is_empty()
        && filter.path.as_deref().is_none_or(|p| p.trim().is_empty())
        && filter.since.is_none()
        && filter.until.is_none()
}

pub struct GitLogView {
    services: Services,
    tab: LogTab,
    stash_shelf: Option<Entity<StashShelfView>>,
    load: Load,
    commits: Vec<Commit>,
    /// Indices into `commits` shown (all of them, or the in-memory
    /// narrowing while the service answers a new filter).
    visible: Vec<usize>,
    graph: GraphLayout,
    text_input: Entity<InputState>,
    author_input: Entity<InputState>,
    path_input: Entity<InputState>,
    branch: Option<String>,
    since: Since,
    branches: Vec<String>,
    /// The filter the loaded commits answer.
    filter: LogFilter,
    page_size: usize,
    /// The service has no more commits for `filter`.
    exhausted: bool,
    loading_more: bool,
    /// Bumped by every new query, so stale answers are dropped.
    query: u64,
    /// A filter query is under way: the list is narrowed in memory.
    pending: bool,
    filter_task: Task<()>,
    /// The cursor (index into `visible`) and the selected commit ids.
    cursor: Option<usize>,
    anchor: Option<usize>,
    marked: Vec<String>,
    details: Details,
    selected_file: Option<usize>,
    /// A commit to select once it is loaded ([`Self::show_commit`]).
    reveal: Option<String>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl GitLogView {
    pub fn new(services: Services, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |key: &str, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = tr(key);
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let text_input = input("vcs-log-filter-placeholder", window, cx);
        let author_input = input("vcs-log-author-placeholder", window, cx);
        let path_input = input("vcs-log-path-placeholder", window, cx);
        let mut subscriptions = Vec::new();
        for input in [&text_input, &author_input, &path_input] {
            subscriptions.push(cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_filter(cx);
                }
            }));
        }
        subscriptions.push(cx.observe_global::<VcsGeneration>(|this, cx| this.refresh(cx)));
        let mut this = Self {
            services,
            tab: LogTab::Log,
            stash_shelf: None,
            load: Load::Loading,
            commits: Vec::new(),
            visible: Vec::new(),
            graph: GraphLayout::new(),
            text_input,
            author_input,
            path_input,
            branch: None,
            since: Since::Any,
            branches: Vec::new(),
            filter: LogFilter::default(),
            page_size: FIRST_PAGE,
            exhausted: false,
            loading_more: false,
            query: 0,
            pending: false,
            filter_task: Task::ready(()),
            cursor: None,
            anchor: None,
            marked: Vec::new(),
            details: Details::None,
            selected_file: None,
            reveal: None,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    // -----------------------------------------------------------------------
    // Loading
    // -----------------------------------------------------------------------

    /// Reload the first page for the current filter, and the branches.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.commits.is_empty() {
            self.load = Load::Loading;
        }
        let branches = cx.background_spawn(self.services.vcs.branches());
        cx.spawn(async move |this, cx| {
            if let Ok(branches) = branches.await {
                let _ = this.update(cx, |this, cx| {
                    let mut names: Vec<String> = branches.into_iter().map(|b| b.name).collect();
                    names.sort();
                    names.dedup();
                    this.branches = names;
                    cx.notify();
                });
            }
        })
        .detach();
        self.query_first_page(cx);
    }

    fn query_first_page(&mut self, cx: &mut Context<Self>) {
        self.query += 1;
        let query = self.query;
        let first = self.page_size;
        let task = cx.background_spawn(self.services.vcs.log_filtered(
            self.filter.clone(),
            0,
            first,
        ));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.query != query {
                    return;
                }
                this.pending = false;
                match result {
                    Ok(commits) => {
                        let exhausted = commits.len() < first;
                        this.replace_commits(commits, exhausted, cx);
                    }
                    Err(err) => this.load = Load::Failed(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Load the next page, unless everything is loaded or a load runs.
    pub fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.exhausted
            || self.loading_more
            || self.pending
            || self.commits.len() >= MAX_COMMITS
            || !matches!(self.load, Load::Loaded)
        {
            return;
        }
        self.loading_more = true;
        let query = self.query;
        let skip = self.commits.len();
        let limit = if self.page_size < FIRST_PAGE {
            self.page_size
        } else {
            PAGE
        }
        .min(MAX_COMMITS - skip);
        let task = cx.background_spawn(self.services.vcs.log_filtered(
            self.filter.clone(),
            skip,
            limit,
        ));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.query != query {
                    return;
                }
                this.loading_more = false;
                match result {
                    Ok(page) => {
                        let exhausted = page.len() < limit;
                        this.append_commits(page, exhausted, cx);
                    }
                    Err(err) => {
                        tracing::warn!("loading more of the log: {err:#}");
                        this.exhausted = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The list shows rows up to `end`: prefetch the next page near the end.
    fn rows_shown(&mut self, end: usize, cx: &mut Context<Self>) {
        if end + PREFETCH_ROWS >= self.visible.len() {
            self.load_more(cx);
        }
    }

    /// Replace the history (also used by tests and the storybook); the
    /// list holds the whole history.
    pub fn set_commits(&mut self, commits: Vec<Commit>, cx: &mut Context<Self>) {
        self.query += 1;
        self.pending = false;
        self.loading_more = false;
        self.replace_commits(commits, true, cx);
    }

    fn replace_commits(&mut self, commits: Vec<Commit>, exhausted: bool, cx: &mut Context<Self>) {
        let selected_id = self.selected_commit().map(|c| c.id.clone());
        self.commits = commits;
        self.exhausted = exhausted;
        self.load = Load::Loaded;
        self.visible = (0..self.commits.len()).collect();
        self.relayout();
        let reveal = self.reveal.take();
        let target = reveal.or(selected_id);
        let ix = target
            .as_deref()
            .and_then(|id| self.position_of(id))
            .or_else(|| (!self.visible.is_empty()).then_some(0));
        match ix {
            Some(ix) => self.select(ix, cx),
            None => {
                self.cursor = None;
                self.marked.clear();
                self.details = Details::None;
            }
        }
        cx.notify();
    }

    fn append_commits(&mut self, page: Vec<Commit>, exhausted: bool, cx: &mut Context<Self>) {
        let start = self.commits.len();
        self.commits.extend(page);
        self.exhausted = exhausted;
        let full = self.visible.len() == start;
        self.visible.extend(start..self.commits.len());
        if full && keeps_graph(&self.filter) {
            // Continue the lanes; on the last page only parents within it
            // can still appear.
            let page = &self.commits[start..];
            if exhausted {
                let ids: HashSet<&str> = page.iter().map(|c| c.id.as_str()).collect();
                self.graph.extend(page, |p| ids.contains(p));
            } else {
                self.graph.extend(page, |_| true);
            }
        } else {
            self.relayout();
        }
        if let Some(id) = self.reveal.clone()
            && let Some(ix) = self.position_of(&id)
        {
            self.reveal = None;
            self.select(ix, cx);
        }
        cx.notify();
    }

    /// Lay the graph of the visible commits out from scratch.
    fn relayout(&mut self) {
        let mut graph = GraphLayout::new();
        let all = self.visible.len() == self.commits.len();
        if all && keeps_graph(&self.filter) && !self.exhausted {
            graph.extend(&self.commits, |_| true);
        } else {
            let present: HashSet<&str> = self
                .visible
                .iter()
                .map(|&ix| self.commits[ix].id.as_str())
                .collect();
            graph.extend(self.visible.iter().map(|&ix| &self.commits[ix]), |p| {
                present.contains(p)
            });
        }
        self.graph = graph;
    }

    fn position_of(&self, id: &str) -> Option<usize> {
        self.visible
            .iter()
            .position(|&ix| self.commits[ix].id == id || self.commits[ix].id.starts_with(id))
    }

    // -----------------------------------------------------------------------
    // Filters
    // -----------------------------------------------------------------------

    /// The filter the inputs, branch and "since" choices describe.
    pub fn current_filter(&self, cx: &App) -> LogFilter {
        let path = self.path_input.read(cx).value().trim().to_string();
        LogFilter {
            text: self.text_input.read(cx).value().trim().to_string(),
            author: self.author_input.read(cx).value().trim().to_string(),
            branch: self.branch.clone(),
            path: (!path.is_empty()).then_some(path),
            since: self.since.seconds().map(|s| now() - s),
            until: None,
        }
    }

    /// The filter the loaded commits answer.
    pub fn filter(&self) -> &LogFilter {
        &self.filter
    }

    fn schedule_filter(&mut self, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(FILTER_DEBOUNCE);
        self.filter_task = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                let filter = this.current_filter(cx);
                this.set_filter(filter, cx);
            });
        });
    }

    /// Apply a filter: narrow the loaded commits at once, and ask the
    /// service for the filtered history.
    pub fn set_filter(&mut self, filter: LogFilter, cx: &mut Context<Self>) {
        if filter == self.filter && !self.pending {
            return;
        }
        self.filter = filter;
        self.narrow_in_memory();
        self.pending = true;
        self.loading_more = false;
        self.query_first_page(cx);
        cx.notify();
    }

    fn narrow_in_memory(&mut self) {
        let filter = self.filter.clone();
        let reachable = filter
            .branch
            .as_deref()
            .map(|b| reachable_from(&self.commits, b));
        let text = filter.text.to_lowercase();
        self.visible = self
            .commits
            .iter()
            .enumerate()
            .filter(|(_, c)| reachable.as_ref().is_none_or(|r| r.contains(c.id.as_str())))
            // Text also matches the author in memory, as the old filter did.
            .filter(|(_, c)| {
                matches_filter(
                    c,
                    &LogFilter {
                        text: String::new(),
                        ..filter.clone()
                    },
                ) && (text.is_empty()
                    || c.subject.to_lowercase().contains(&text)
                    || c.body.to_lowercase().contains(&text)
                    || c.author.to_lowercase().contains(&text)
                    || c.id.starts_with(&text))
            })
            .map(|(ix, _)| ix)
            .collect();
        self.relayout();
        if self.cursor.is_some_and(|s| s >= self.visible.len()) {
            self.cursor = (!self.visible.is_empty()).then_some(0);
        }
    }

    pub fn set_branch_filter(&mut self, branch: Option<String>, cx: &mut Context<Self>) {
        self.branch = branch;
        let filter = self.current_filter(cx);
        self.set_filter(filter, cx);
    }

    pub fn set_since(&mut self, since: Since, cx: &mut Context<Self>) {
        self.since = since;
        let filter = self.current_filter(cx);
        self.set_filter(filter, cx);
    }

    /// Set the text filter input (and apply it without the debounce).
    pub fn set_text_filter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.text_input
            .update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
        let filter = self.current_filter(cx);
        self.set_filter(filter, cx);
    }

    /// Page size of the first page (and of every page when smaller than
    /// [`FIRST_PAGE`]; tests use small pages).
    pub fn set_page_size(&mut self, size: usize, cx: &mut Context<Self>) {
        self.page_size = size.max(1);
        self.refresh(cx);
    }

    // -----------------------------------------------------------------------
    // Accessors
    // -----------------------------------------------------------------------

    pub fn commits(&self) -> &[Commit] {
        &self.commits
    }

    pub fn visible_count(&self) -> usize {
        self.visible.len()
    }

    pub fn graph(&self) -> &[GraphRow] {
        self.graph.rows()
    }

    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    pub fn is_loading_more(&self) -> bool {
        self.loading_more
    }

    pub fn branches(&self) -> &[String] {
        &self.branches
    }

    pub fn tab(&self) -> LogTab {
        self.tab
    }

    pub fn stash_shelf(&self) -> Option<&Entity<StashShelfView>> {
        self.stash_shelf.as_ref()
    }

    pub fn selected_commit(&self) -> Option<&Commit> {
        self.cursor
            .and_then(|ix| self.visible.get(ix))
            .map(|&ix| &self.commits[ix])
    }

    /// The selected commits' ids, newest first.
    pub fn selected_ids(&self) -> Vec<String> {
        let mut ids: Vec<(usize, String)> = self
            .marked
            .iter()
            .filter_map(|id| Some((self.position_of(id)?, id.clone())))
            .collect();
        ids.sort();
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// The details of the selected commit, once loaded.
    pub fn details(&self) -> Option<&CommitDetails> {
        match &self.details {
            Details::Loaded(d) => Some(d),
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Selection
    // -----------------------------------------------------------------------

    pub fn set_tab(&mut self, tab: LogTab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == LogTab::StashShelf && self.stash_shelf.is_none() {
            let services = self.services.clone();
            self.stash_shelf = Some(cx.new(|cx| StashShelfView::new(services, cx)));
        }
        if tab == LogTab::Log {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    /// Select one commit (index into the visible list).
    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let ix = ix.min(self.visible.len() - 1);
        self.cursor = Some(ix);
        self.anchor = Some(ix);
        self.marked = vec![self.commits[self.visible[ix]].id.clone()];
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        self.load_details(cx);
        cx.notify();
    }

    /// Ctrl/Cmd+click: add or remove a commit from the selection.
    pub fn toggle_selected(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(&cix) = self.visible.get(ix) else {
            return;
        };
        let id = self.commits[cix].id.clone();
        if let Some(pos) = self.marked.iter().position(|m| *m == id) {
            if self.marked.len() > 1 {
                self.marked.remove(pos);
            }
        } else {
            self.marked.push(id);
        }
        self.cursor = Some(ix);
        self.anchor = Some(ix);
        self.load_details(cx);
        cx.notify();
    }

    /// Shift+click: select the range from the anchor to `ix`.
    pub fn select_range(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.visible.len() {
            return;
        }
        let anchor = self.anchor.unwrap_or(ix);
        let (a, b) = (anchor.min(ix), anchor.max(ix));
        self.marked = (a..=b)
            .map(|i| self.commits[self.visible[i]].id.clone())
            .collect();
        self.cursor = Some(ix);
        self.load_details(cx);
        cx.notify();
    }

    /// Select commit `id` (a prefix will do), switching to the Log tab;
    /// when it is not loaded, filter the log by it.
    pub fn show_commit(&mut self, id: &str, cx: &mut Context<Self>) {
        self.tab = LogTab::Log;
        if let Some(ix) = self.position_of(id) {
            self.select(ix, cx);
            return;
        }
        self.reveal = Some(id.to_string());
        if self.exhausted {
            let filter = LogFilter {
                text: id.chars().take(12).collect(),
                ..LogFilter::default()
            };
            self.set_filter(filter, cx);
        } else {
            self.load_more(cx);
        }
        cx.notify();
    }

    fn load_details(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_commit().map(|c| c.id.clone()) else {
            self.details = Details::None;
            return;
        };
        if matches!(&self.details, Details::Loaded(d) if d.commit.id == id)
            || matches!(&self.details, Details::Loading(l) if *l == id)
        {
            return;
        }
        self.details = Details::Loading(id.clone());
        self.selected_file = None;
        let task = cx.background_spawn(self.services.vcs.commit_details(&id));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if !matches!(&this.details, Details::Loading(l) if *l == id) {
                    return;
                }
                this.details = match result {
                    Ok(details) => {
                        this.selected_file = (!details.files.is_empty()).then_some(0);
                        Details::Loaded(Box::new(details))
                    }
                    Err(err) => Details::Failed(err.to_string().into()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub fn select_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected_file = Some(ix);
        cx.notify();
    }

    /// Open the diff of the details pane's selected file in this commit.
    pub fn open_selected_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(details) = self.details() else {
            return;
        };
        let Some(file) = self
            .selected_file
            .and_then(|ix| details.files.get(ix))
            .or_else(|| details.files.first())
        else {
            return;
        };
        window.dispatch_action(
            Box::new(OpenCommitDiff {
                id: details.commit.id.clone(),
                relative: file.relative.clone(),
            }),
            cx,
        );
    }

    // -----------------------------------------------------------------------
    // Operations (the context menu)
    // -----------------------------------------------------------------------

    pub fn copy_revisions(&self, ids: &[String], cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(ids.join(" ")));
    }

    pub fn checkout_revision(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let id = id.to_string();
        let short = short_id(&id).to_string();
        run_operation(
            &self.services,
            Some(tr("vcs-local-history-before-checkout").to_string()),
            move |s: &Services| s.vcs.checkout_revision(&id),
            move |()| {
                OperationOutcome::done(tr_args(
                    "vcs-log-checked-out",
                    &[("revision", short.into())],
                ))
            },
            |_, _, _, _| {},
            window,
            cx,
        );
    }

    pub fn create_branch_at(
        &mut self,
        name: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, id) = (name.trim().to_string(), id.to_string());
        let label = name.clone();
        run_operation(
            &self.services,
            None,
            move |s: &Services| s.vcs.create_branch(&name, Some(&id), true),
            move |()| {
                OperationOutcome::done(tr_args(
                    "vcs-log-branch-created",
                    &[("branch", label.into())],
                ))
            },
            |_, _, _, _| {},
            window,
            cx,
        );
    }

    pub fn create_tag_at(
        &mut self,
        name: &str,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (name, id) = (name.trim().to_string(), id.to_string());
        let label = name.clone();
        run_operation(
            &self.services,
            None,
            move |s: &Services| s.vcs.create_tag(&name, &id),
            move |()| {
                OperationOutcome::done(tr_args("vcs-log-tag-created", &[("tag", label.into())]))
            },
            |_, _, _, _| {},
            window,
            cx,
        );
    }

    /// Cherry-pick `ids` (oldest first, as IntelliJ applies them).
    pub fn cherry_pick(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let mut ids = ids;
        ids.reverse();
        run_operation(
            &self.services,
            Some(tr("vcs-local-history-before-cherry-pick").to_string()),
            move |s: &Services| s.vcs.cherry_pick(&ids),
            |outcome| outcome,
            |_, _, _, _| {},
            window,
            cx,
        );
    }

    /// Revert `ids` (newest first).
    pub fn revert(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        run_operation(
            &self.services,
            Some(tr("vcs-local-history-before-revert-commit").to_string()),
            move |s: &Services| s.vcs.revert_commits(&ids),
            |outcome| outcome,
            |_, _, _, _| {},
            window,
            cx,
        );
    }

    /// Reset the current branch to `id`.
    pub fn reset_to(
        &mut self,
        id: &str,
        mode: ResetMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = id.to_string();
        let short = short_id(&id).to_string();
        run_operation(
            &self.services,
            Some(tr("vcs-local-history-before-reset").to_string()),
            move |s: &Services| s.vcs.reset(&id, mode),
            move |()| {
                OperationOutcome::done(tr_args("vcs-log-reset-done", &[("revision", short.into())]))
            },
            |_, _, _, _| {},
            window,
            cx,
        );
    }

    fn prompt_name(
        this: WeakEntity<Self>,
        tag: bool,
        id: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        use crate::vcs::prompts::{PromptSpec, prompt};
        let (title, label, ok) = if tag {
            (
                tr("vcs-log-new-tag"),
                tr("vcs-log-tag-name"),
                tr("vcs-log-create"),
            )
        } else {
            (
                tr("vcs-log-new-branch"),
                tr("vcs-log-branch-name"),
                tr("vcs-log-create"),
            )
        };
        let spec = PromptSpec::new(title, label, ok, move |name, _, window, cx| {
            let id = id.clone();
            let _ = this.update(cx, |log, cx| {
                if tag {
                    log.create_tag_at(&name, &id, window, cx)
                } else {
                    log.create_branch_at(&name, &id, window, cx)
                }
            });
        })
        .validate(|name, _| {
            crate::vcs::prompts::validate_branch_name(name.trim())
                .err()
                .map(tr)
        });
        prompt(spec, window, cx);
    }

    fn prompt_reset(this: WeakEntity<Self>, id: String, window: &mut Window, cx: &mut App) {
        let dialog = cx.new(|cx| ResetDialog {
            log: this,
            id,
            mode: ResetMode::Mixed,
            focus_handle: cx.focus_handle(),
        });
        let content = dialog.clone();
        window.open_dialog(cx, move |d, _, _| {
            d.title(tr("vcs-log-reset-title"))
                .w(px(480.))
                .child(content.clone())
        });
    }

    fn commit_menu(this: WeakEntity<Self>, ids: Vec<String>, menu: PopupMenu) -> PopupMenu {
        let single = ids.len() == 1;
        let first = ids.first().cloned().unwrap_or_default();
        let item = |label: SharedString, enabled: bool, f: Rc<LogCommand>| {
            let this = this.clone();
            PopupMenuItem::new(label)
                .disabled(!enabled)
                .on_click(move |_, window, cx| {
                    let f = f.clone();
                    let _ = this.update(cx, |log, cx| f(log, window, cx));
                })
        };
        let copy_ids = ids.clone();
        let pick_ids = ids.clone();
        let revert_ids = ids.clone();
        let (checkout_id, reset_id, branch_id, tag_id) =
            (first.clone(), first.clone(), first.clone(), first.clone());
        let (this_branch, this_tag, this_reset) = (this.clone(), this.clone(), this.clone());
        menu.item(item(
            tr("vcs-log-copy-revision"),
            true,
            Rc::new(move |log, _, cx| log.copy_revisions(&copy_ids, cx)),
        ))
        .menu_with_disabled(
            tr("vcs-log-show-changes"),
            Box::new(ShowCommitChanges { id: first.clone() }),
            !single,
        )
        .separator()
        .item(item(
            tr("vcs-log-checkout-revision"),
            single,
            Rc::new(move |log, window, cx| log.checkout_revision(&checkout_id, window, cx)),
        ))
        .item(
            PopupMenuItem::new(tr("vcs-log-new-branch-menu"))
                .disabled(!single)
                .on_click(move |_, window, cx| {
                    Self::prompt_name(this_branch.clone(), false, branch_id.clone(), window, cx)
                }),
        )
        .item(
            PopupMenuItem::new(tr("vcs-log-new-tag-menu"))
                .disabled(!single)
                .on_click(move |_, window, cx| {
                    Self::prompt_name(this_tag.clone(), true, tag_id.clone(), window, cx)
                }),
        )
        .separator()
        .item(item(
            tr("vcs-log-cherry-pick"),
            true,
            Rc::new(move |log, window, cx| log.cherry_pick(pick_ids.clone(), window, cx)),
        ))
        .item(item(
            tr("vcs-log-revert-commit"),
            true,
            Rc::new(move |log, window, cx| log.revert(revert_ids.clone(), window, cx)),
        ))
        .item(
            PopupMenuItem::new(tr("vcs-log-reset-menu"))
                .disabled(!single)
                .on_click(move |_, window, cx| {
                    Self::prompt_reset(this_reset.clone(), reset_id.clone(), window, cx)
                }),
        )
    }

    // -----------------------------------------------------------------------
    // Rendering
    // -----------------------------------------------------------------------

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || self.visible.is_empty() {
            return;
        }
        let current = self.cursor.unwrap_or(0);
        let page = 20;
        let target = match event.keystroke.key.as_str() {
            "down" => current + 1,
            "up" => current.saturating_sub(1),
            "pagedown" => current + page,
            "pageup" => current.saturating_sub(page),
            "home" => 0,
            "end" => self.visible.len() - 1,
            "enter" => {
                self.open_selected_file(window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        self.select(target, cx);
        cx.stop_propagation();
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.rows_shown(range.end, cx);
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg, marked_bg) = (
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
            theme.list_active.opacity(0.6),
        );
        let palette = graph_palette(cx);
        let lanes = self.graph.max_width().clamp(1, 12);
        let now = now();
        let marked: HashSet<&str> = self.marked.iter().map(String::as_str).collect();
        let menu_ids = self.selected_ids();
        let this = cx.entity().downgrade();
        range
            .filter_map(|ix| {
                let commit = self.commits.get(*self.visible.get(ix)?)?;
                let row = self.graph.rows().get(ix)?.clone();
                let palette = palette.clone();
                let badges = ref_badges(&commit.refs);
                let is_marked = marked.contains(commit.id.as_str());
                let ids = if is_marked {
                    menu_ids.clone()
                } else {
                    vec![commit.id.clone()]
                };
                let this = this.clone();
                Some(
                    h_flex()
                        .id(("vcs-log-row", ix))
                        .h(px(ROW_HEIGHT))
                        .w_full()
                        .pr_2()
                        .gap_2()
                        .text_sm()
                        .cursor_pointer()
                        .when(is_marked, |el| el.bg(marked_bg))
                        .when(self.cursor == Some(ix), |el| el.bg(selected_bg))
                        .hover(|el| el.bg(hover_bg))
                        .aria_label(SharedString::from(format!(
                            "{}, {}",
                            commit.subject, commit.author
                        )))
                        .on_click(cx.listener(
                            move |this, event: &gpui_kit::ClickEvent, window, cx| {
                                this.focus_handle.focus(window, cx);
                                let m = event.modifiers();
                                if m.shift {
                                    this.select_range(ix, cx);
                                } else if m.control || m.platform {
                                    this.toggle_selected(ix, cx);
                                } else {
                                    this.select(ix, cx);
                                }
                            },
                        ))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, _, cx| {
                                if this.cursor != Some(ix) && !is_marked {
                                    this.select(ix, cx);
                                }
                            }),
                        )
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    paint_graph_row(&row, &palette, bounds, window)
                                },
                            )
                            .w(px(LANE_WIDTH * lanes as f32 + 4.))
                            .h_full()
                            .flex_none(),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .children(badges.into_iter().map(|b| badge(b, cx)))
                                .child(div().truncate().child(commit.subject.clone())),
                        )
                        .child(
                            div()
                                .w(px(120.))
                                .flex_none()
                                .truncate()
                                .text_color(muted)
                                .child(commit.author.clone()),
                        )
                        .child(
                            div()
                                .w(px(90.))
                                .flex_none()
                                .truncate()
                                .text_color(muted)
                                .child(relative_time(commit.timestamp, now)),
                        )
                        .context_menu(move |menu, _, _| {
                            Self::commit_menu(this.clone(), ids.clone(), menu)
                        })
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn render_details(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme();
        let (muted, border, hover, active) = (
            theme.muted_foreground,
            theme.border,
            theme.list_hover,
            theme.list_active,
        );
        let pane = || {
            v_flex()
                .id("vcs-log-details")
                .w(px(320.))
                .flex_none()
                .h_full()
                .p_2()
                .gap_2()
                .border_l_1()
                .border_color(border)
                .overflow_y_scroll()
                .aria_label(tr("vcs-log-details"))
        };
        let details = match &self.details {
            Details::None => return None,
            Details::Loading(_) => {
                return Some(
                    pane()
                        .child(
                            h_flex()
                                .gap_2()
                                .text_sm()
                                .text_color(muted)
                                .child(Spinner::new().small())
                                .child(tr("vcs-log-details-loading")),
                        )
                        .into_any_element(),
                );
            }
            Details::Failed(err) => {
                let commit = self.selected_commit()?;
                return Some(
                    pane()
                        .child(
                            div()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(commit.subject.clone()),
                        )
                        .child(div().text_xs().text_color(muted).child(err.clone()))
                        .into_any_element(),
                );
            }
            Details::Loaded(d) => d,
        };
        let commit = &details.commit;
        let files = details.files.iter().enumerate().map(|(ix, file)| {
            let id = commit.id.clone();
            let relative = file.relative.clone();
            let color = change_color(file.kind, cx);
            h_flex()
                .id(("vcs-log-file", ix))
                .gap_1()
                .px_1()
                .text_sm()
                .cursor_pointer()
                .when(self.selected_file == Some(ix), |el| el.bg(active))
                .hover(|el| el.bg(hover))
                .aria_label(SharedString::from(file.relative.clone()))
                .child(
                    div()
                        .w(px(12.))
                        .text_xs()
                        .text_color(color)
                        .child(file.kind.letter()),
                )
                .child(
                    Icon::from(FerroIcon::for_file(&file.relative))
                        .xsmall()
                        .text_color(muted),
                )
                .child(
                    div()
                        .truncate()
                        .text_color(color)
                        .child(file.relative.clone()),
                )
                .when_some(file.old_relative.clone(), |el, old| {
                    el.child(div().text_xs().text_color(muted).child(format!("← {old}")))
                })
                .on_click(
                    cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                        this.select_file(ix, cx);
                        if event.click_count() >= 2 {
                            window.dispatch_action(
                                Box::new(OpenCommitDiff {
                                    id: id.clone(),
                                    relative: relative.clone(),
                                }),
                                cx,
                            );
                        }
                    }),
                )
        });
        let committed_differently =
            details.committer != commit.author || details.committer_timestamp != commit.timestamp;
        Some(
            pane()
                .child(
                    div()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(commit.subject.clone()),
                )
                .when(!commit.body.is_empty(), |el| {
                    el.child(div().text_sm().child(commit.body.clone()))
                })
                .child(
                    v_flex()
                        .text_xs()
                        .text_color(muted)
                        .child(commit.id.clone())
                        .child(tr_args(
                            "vcs-log-authored-by",
                            &[
                                ("author", commit.author.clone().into()),
                                ("email", details.author_email.clone().into()),
                                ("date", crate::vcs::date(commit.timestamp).into()),
                            ],
                        ))
                        .when(committed_differently, |el| {
                            el.child(tr_args(
                                "vcs-log-committed-by",
                                &[
                                    ("committer", details.committer.clone().into()),
                                    ("date", crate::vcs::date(details.committer_timestamp).into()),
                                ],
                            ))
                        })
                        .when(commit.parents.len() > 1, |el| {
                            el.child(tr_args(
                                "vcs-log-merge-of",
                                &[("count", commit.parents.len().into())],
                            ))
                        })
                        .when(!details.branches.is_empty(), |el| {
                            el.child(tr_args(
                                "vcs-log-in-branches",
                                &[
                                    ("count", details.branches.len().into()),
                                    ("branches", details.branches.join(", ").into()),
                                ],
                            ))
                        }),
                )
                .child(div().text_xs().text_color(muted).child(tr_args(
                    "vcs-file-count",
                    &[("count", details.files.len().into())],
                )))
                .children(files)
                .into_any_element(),
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let branches = self.branches.clone();
        let current = self.branch.clone();
        let this = cx.entity().downgrade();
        let this_since = this.clone();
        let since = self.since;
        let branch_label: SharedString = self
            .branch
            .clone()
            .map(Into::into)
            .unwrap_or_else(|| tr("vcs-log-all-branches"));
        h_flex()
            .gap_1()
            .p_1()
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .child(Input::new(&self.text_input).small().cleanable(true)),
            )
            .child(
                div()
                    .w(px(110.))
                    .child(Input::new(&self.author_input).small().cleanable(true)),
            )
            .child(
                div()
                    .w(px(110.))
                    .child(Input::new(&self.path_input).small().cleanable(true)),
            )
            .child(
                components::toolbar_widget("vcs-log-branch", Some(FerroIcon::Branch), branch_label)
                    .tooltip(tr("vcs-log-branch-filter"))
                    .dropdown_menu(move |mut menu, _, _| {
                        let this2 = this.clone();
                        menu = menu.item(
                            PopupMenuItem::new(tr("vcs-log-all-branches"))
                                .checked(current.is_none())
                                .on_click(move |_, _, cx| {
                                    let _ = this2.update(cx, |v, cx| v.set_branch_filter(None, cx));
                                }),
                        );
                        for name in &branches {
                            let this = this.clone();
                            let branch = name.clone();
                            menu = menu.item(
                                PopupMenuItem::new(SharedString::from(name.clone()))
                                    .checked(current.as_deref() == Some(name.as_str()))
                                    .on_click(move |_, _, cx| {
                                        let branch = branch.clone();
                                        let _ = this.update(cx, |v, cx| {
                                            v.set_branch_filter(Some(branch), cx)
                                        });
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .child(
                components::toolbar_widget("vcs-log-since", Some(FerroIcon::Recent), since.label())
                    .tooltip(tr("vcs-log-since-filter"))
                    .dropdown_menu(move |mut menu, _, _| {
                        for option in Since::ALL {
                            let this = this_since.clone();
                            menu = menu.item(
                                PopupMenuItem::new(option.label())
                                    .checked(option == since)
                                    .on_click(move |_, _, cx| {
                                        let _ = this.update(cx, |v, cx| v.set_since(option, cx));
                                    }),
                            );
                        }
                        menu
                    }),
            )
            .when(self.pending || self.loading_more, |el| {
                el.child(Spinner::new().small())
            })
            .child(
                components::icon_button("vcs-log-refresh", FerroIcon::Refresh, tr("vcs-refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    fn render_log(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let body: AnyElement = match &self.load {
            Load::Loading => h_flex()
                .flex_1()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(Spinner::new().small())
                .child(tr("vcs-log-loading"))
                .into_any_element(),
            Load::Failed(err) => v_flex()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Error,
                    tr("vcs-log-failed"),
                    Some(err.clone()),
                    cx,
                ))
                .child(
                    h_flex().justify_center().pb_2().child(
                        Button::new("vcs-log-retry")
                            .small()
                            .label(tr("vcs-retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
                )
                .into_any_element(),
            Load::Loaded if self.visible.is_empty() => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Git,
                    if self.commits.is_empty() && self.filter.is_empty() {
                        tr("vcs-log-empty")
                    } else {
                        tr("vcs-log-no-match")
                    },
                    None,
                    cx,
                ))
                .into_any_element(),
            Load::Loaded => h_flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("vcs-log-list")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .track_focus(&self.focus_handle)
                        .aria_label(tr("vcs-log"))
                        .on_key_down(cx.listener(Self::on_key_down))
                        .child(
                            uniform_list(
                                "vcs-log-rows",
                                self.visible.len(),
                                cx.processor(|this, range: Range<usize>, _, cx| {
                                    this.render_rows(range, cx)
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .size_full(),
                        ),
                )
                .children(self.render_details(cx))
                .into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(self.render_toolbar(cx))
            .child(body)
            .into_any_element()
    }
}

/// Reset Current Branch to Here…: the mode, with what each one does.
struct ResetDialog {
    log: WeakEntity<GitLogView>,
    id: String,
    mode: ResetMode,
    focus_handle: FocusHandle,
}

impl Render for ResetDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let modes = [
            (
                ResetMode::Soft,
                "vcs-log-reset-soft",
                "vcs-log-reset-soft-note",
            ),
            (
                ResetMode::Mixed,
                "vcs-log-reset-mixed",
                "vcs-log-reset-mixed-note",
            ),
            (
                ResetMode::Hard,
                "vcs-log-reset-hard",
                "vcs-log-reset-hard-note",
            ),
            (
                ResetMode::Keep,
                "vcs-log-reset-keep",
                "vcs-log-reset-keep-note",
            ),
        ];
        v_flex()
            .track_focus(&self.focus_handle)
            .gap_2()
            .child(div().text_sm().child(tr_args(
                "vcs-log-reset-message",
                &[("revision", short_id(&self.id).to_string().into())],
            )))
            .children(
                modes
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (mode, label, note))| {
                        v_flex()
                            .child(
                                Radio::new(("vcs-reset-mode", ix))
                                    .label(tr(label))
                                    .checked(self.mode == mode)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.mode = mode;
                                        cx.notify();
                                    })),
                            )
                            .child(div().pl_6().text_xs().text_color(muted).child(tr(note)))
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("vcs-reset-cancel")
                            .small()
                            .label(tr("settings-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("vcs-reset-ok")
                            .small()
                            .primary()
                            .label(tr("vcs-log-reset-ok"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                window.close_dialog(cx);
                                let (id, mode) = (this.id.clone(), this.mode);
                                let _ = this
                                    .log
                                    .update(cx, |log, cx| log.reset_to(&id, mode, window, cx));
                            })),
                    ),
            )
    }
}

fn badge(badge: RefBadge, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (text, color) = match badge {
        RefBadge::Head => ("HEAD".to_string(), theme.warning),
        RefBadge::Local(n) => (n, theme.success),
        RefBadge::Remote(n) => (n, theme.info),
        RefBadge::Tag(n) => (n, theme.magenta),
    };
    div()
        .flex_none()
        .px_1()
        .rounded_sm()
        .text_xs()
        .border_1()
        .border_color(color)
        .text_color(color)
        .child(text)
}

fn graph_palette(cx: &App) -> Rc<Vec<Hsla>> {
    let t = cx.theme();
    Rc::new(vec![
        t.blue, t.green, t.magenta, t.yellow, t.cyan, t.red, t.chart_1, t.chart_2, t.chart_3,
        t.chart_4,
    ])
}

/// Lanes wider than the column are not drawn.
const MAX_DRAWN_LANES: usize = 12;

fn paint_graph_row(row: &GraphRow, palette: &[Hsla], bounds: Bounds<Pixels>, window: &mut Window) {
    let color = |ix: usize| palette[ix % palette.len()];
    let x = |lane: usize| {
        bounds.left() + px(2. + LANE_WIDTH * (lane.min(MAX_DRAWN_LANES) as f32 + 0.5))
    };
    let (top, bottom) = (bounds.top(), bounds.bottom());
    let mid = top + (bottom - top) / 2.;
    let mut line = |from: (Pixels, Pixels), to: (Pixels, Pixels), c: Hsla| {
        let mut path = PathBuilder::stroke(px(1.5));
        path.move_to(point(from.0, from.1));
        path.line_to(point(to.0, to.1));
        if let Ok(path) = path.build() {
            window.paint_path(path, c);
        }
    };
    for e in &row.upper {
        line((x(e.from), top), (x(e.to), mid), color(e.color));
    }
    for e in &row.lower {
        line((x(e.from), mid), (x(e.to), bottom), color(e.color));
    }
    let r = px(3.5);
    let center = point(x(row.node), mid);
    window.paint_quad(
        fill(
            Bounds::new(point(center.x - r, center.y - r), size(r * 2., r * 2.)),
            color(row.node_color),
        )
        .corner_radii(r),
    );
}

impl Focusable for GitLogView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for GitLogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        let tab = self.tab;
        let tabs = h_flex()
            .px_1()
            .pt_1()
            .border_b_1()
            .border_color(border)
            .child(
                ButtonGroup::new("vcs-git-tabs")
                    .small()
                    .child(
                        Button::new("vcs-git-tab-log")
                            .ghost()
                            .label(tr("vcs-log-tab"))
                            .selected(tab == LogTab::Log),
                    )
                    .child(
                        Button::new("vcs-git-tab-stash")
                            .ghost()
                            .label(tr("vcs-stash-shelf"))
                            .selected(tab == LogTab::StashShelf),
                    )
                    .on_click(cx.listener(|this, selected: &Vec<usize>, window, cx| {
                        let tab = if selected.first() == Some(&1) {
                            LogTab::StashShelf
                        } else {
                            LogTab::Log
                        };
                        this.set_tab(tab, window, cx);
                    })),
            );
        let content: AnyElement = match (tab, &self.stash_shelf) {
            (LogTab::StashShelf, Some(view)) => div()
                .flex_1()
                .min_h_0()
                .child(view.clone())
                .into_any_element(),
            _ => self.render_log(cx),
        };
        v_flex()
            .id("vcs-git-log")
            .key_context("GitLog")
            .size_full()
            .child(tabs)
            .child(content)
    }
}

pub fn build(services: Services, window: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| GitLogView::new(services, window, cx)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decorations_become_badges() {
        let refs = vec![
            "HEAD -> main".to_string(),
            "origin/main".to_string(),
            "tag: v0.1.0".to_string(),
            "develop".to_string(),
        ];
        assert_eq!(
            ref_badges(&refs),
            vec![
                RefBadge::Head,
                RefBadge::Local("main".into()),
                RefBadge::Remote("origin/main".into()),
                RefBadge::Tag("v0.1.0".into()),
                RefBadge::Local("develop".into()),
            ]
        );
    }

    #[test]
    fn only_branch_filters_keep_the_graph() {
        assert!(keeps_graph(&LogFilter::default()));
        assert!(keeps_graph(&LogFilter {
            branch: Some("main".into()),
            ..Default::default()
        }));
        assert!(!keeps_graph(&LogFilter {
            text: "fix".into(),
            ..Default::default()
        }));
        assert!(!keeps_graph(&LogFilter {
            since: Some(1),
            ..Default::default()
        }));
    }
}
