//! The Commit tool window: working-tree changes grouped by changelist, with
//! checkboxes, a commit message and the Commit button (IntelliJ's
//! non-modal commit).
//!
//! Stage 9 adds changelists (New, Move to, Delete), partial commits (a
//! modified file expands into its hunks, a hunk into its lines, each with a
//! checkbox), Amend, Rollback, Shelve, Stash and Commit and Push.
//!
//! Keyboard: Up/Down move the selection, Space toggles the checkbox (of a
//! changelist, file, hunk or line), Enter opens the diff (the merge view
//! for a conflicted file), Left/Right collapse and expand, F6 moves the
//! selection to another changelist, Ctrl+Enter in the message commits.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

use ferro_services::{
    ChangeKind, CommitRequest, DEFAULT_CHANGELIST, FileChange, LineChange, LineChangeKind,
    NotificationLevel, PartialFile, Services, UNVERSIONED_CHANGELIST, apply_line_changes,
};
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
        menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    editor::{open_text, reload_open_editors},
    requests::{OpenDiff, OpenMerge},
    vcs::{
        VcsStatusGeneration, change_color,
        operations::{error_text, notify},
        prompts, repository_changed,
    },
};

enum Load {
    Loading,
    Loaded,
    Failed(SharedString),
}

/// A line of a hunk: an offset into its old (`HEAD`) or new lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HunkLine {
    Old(u32),
    New(u32),
}

/// A visible row: a changelist header, a file, one of its hunks, or one
/// line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Group(String),
    /// Index into `changes`.
    File(usize),
    /// File index and hunk index.
    Hunk(usize, usize),
    Line(usize, usize, HunkLine),
}

/// Which lines of one hunk go into the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HunkSelection {
    /// Deleted (old) lines whose deletion is committed.
    pub old: Vec<bool>,
    /// Added (new) lines that are committed.
    pub new: Vec<bool>,
}

impl HunkSelection {
    fn new(change: &LineChange, on: bool) -> Self {
        Self {
            old: vec![on; change.old_lines.len()],
            new: vec![on; change.lines.len()],
        }
    }

    /// `Some(true)` all lines, `Some(false)` none, `None` some.
    pub fn state(&self) -> Option<bool> {
        let all = self.old.iter().chain(&self.new);
        let (on, total) = all.fold((0, 0), |(on, n), &b| (on + usize::from(b), n + 1));
        match on {
            0 => Some(false),
            n if n == total => Some(true),
            _ => None,
        }
    }

    fn set(&mut self, on: bool) {
        self.old
            .iter_mut()
            .chain(self.new.iter_mut())
            .for_each(|b| *b = on);
    }

    fn line(&mut self, line: HunkLine) -> Option<&mut bool> {
        match line {
            HunkLine::Old(i) => self.old.get_mut(i as usize),
            HunkLine::New(i) => self.new.get_mut(i as usize),
        }
    }

    fn is_line_on(&self, line: HunkLine) -> bool {
        match line {
            HunkLine::Old(i) => self.old.get(i as usize).copied().unwrap_or(false),
            HunkLine::New(i) => self.new.get(i as usize).copied().unwrap_or(false),
        }
    }
}

/// The hunks of a modified file and what of them is selected.
#[derive(Debug, Clone)]
pub struct FileHunks {
    pub base: String,
    pub current: String,
    pub changes: Vec<LineChange>,
    pub selection: Vec<HunkSelection>,
}

impl FileHunks {
    /// `Some(true)` everything, `Some(false)` nothing, `None` a part.
    pub fn state(&self) -> Option<bool> {
        let states: Vec<Option<bool>> = self.selection.iter().map(HunkSelection::state).collect();
        if states.iter().all(|s| *s == Some(true)) {
            Some(true)
        } else if states.iter().all(|s| *s == Some(false)) {
            Some(false)
        } else {
            None
        }
    }

    /// The text a partial commit records.
    pub fn content(&self) -> String {
        apply_line_selection(&self.base, &self.current, &self.changes, &self.selection)
    }

    fn old_line(&self, hunk: usize, offset: u32) -> &str {
        let start = self.changes[hunk].old_lines.start + offset;
        self.base
            .split_inclusive('\n')
            .nth(start as usize)
            .unwrap_or_default()
    }

    fn new_line(&self, hunk: usize, offset: u32) -> &str {
        let start = self.changes[hunk].lines.start + offset;
        self.current
            .split_inclusive('\n')
            .nth(start as usize)
            .unwrap_or_default()
    }
}

/// [`apply_line_changes`] with a selection per line: an excluded deleted
/// line stays, an excluded added line is left out. Whole hunks take the
/// contract's own function.
pub fn apply_line_selection(
    base: &str,
    current: &str,
    changes: &[LineChange],
    selection: &[HunkSelection],
) -> String {
    let whole: Option<Vec<bool>> = selection.iter().map(HunkSelection::state).collect();
    if let Some(include) = whole {
        return apply_line_changes(base, current, changes, &include);
    }
    let base_lines: Vec<&str> = base.split_inclusive('\n').collect();
    let current_lines: Vec<&str> = current.split_inclusive('\n').collect();
    let mut out = String::with_capacity(base.len().max(current.len()));
    let push = |out: &mut String, line: &str| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(line);
    };
    let mut at = 0usize;
    for (ix, change) in changes.iter().enumerate() {
        let clamp =
            |r: std::ops::Range<u32>, n: usize| (r.start as usize).min(n)..(r.end as usize).min(n);
        let old = clamp(change.old_lines.clone(), base_lines.len());
        let new = clamp(change.lines.clone(), current_lines.len());
        for line in &base_lines[at.min(old.start)..old.start] {
            push(&mut out, line);
        }
        let sel = selection.get(ix);
        for (k, line) in base_lines[old.clone()].iter().enumerate() {
            let deleted = sel.is_some_and(|s| s.old.get(k).copied().unwrap_or(false));
            if !deleted {
                push(&mut out, line);
            }
        }
        for (k, line) in current_lines[new].iter().enumerate() {
            if sel.is_some_and(|s| s.new.get(k).copied().unwrap_or(false)) {
                push(&mut out, line);
            }
        }
        at = old.end;
    }
    for line in &base_lines[at.min(base_lines.len())..] {
        push(&mut out, line);
    }
    out
}

pub struct CommitView {
    services: Services,
    load: Load,
    changes: Vec<FileChange>,
    /// Changelist names, the default first (empty ones included).
    changelists: Vec<String>,
    checked: HashSet<PathBuf>,
    collapsed: HashSet<String>,
    /// Files shown with their hunks, and hunks shown with their lines.
    expanded: HashSet<PathBuf>,
    expanded_hunks: HashSet<(PathBuf, usize)>,
    hunks: HashMap<PathBuf, FileHunks>,
    rows: Vec<Row>,
    selected: Option<usize>,
    message: Entity<TextareaState>,
    amend: bool,
    /// The message typed before Amend replaced it with the last commit's.
    amend_draft: Option<String>,
    committing: bool,
    /// Stage 13: a commit message being written by the AI Assistant.
    generating: Option<gpui_kit::Task<()>>,
    /// The last commit error, shown under the message.
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl CommitView {
    pub fn new(services: Services, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(tr("vcs-commit-message-placeholder"))
                .auto_grow(3, 10)
        });
        let subscriptions = vec![
            cx.subscribe_in(
                &message,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.error = None;
                        cx.notify();
                    }
                    // Ctrl+Enter commits, as in IntelliJ and VS Code.
                    InputEvent::PressEnter {
                        secondary: true, ..
                    } => this.commit(window, cx),
                    _ => {}
                },
            ),
            cx.observe_global::<VcsStatusGeneration>(|this, cx| this.refresh(cx)),
        ];
        let mut this = Self {
            services,
            load: Load::Loading,
            changes: Vec::new(),
            changelists: Vec::new(),
            checked: HashSet::new(),
            collapsed: HashSet::new(),
            expanded: HashSet::new(),
            expanded_hunks: HashSet::new(),
            hunks: HashMap::new(),
            rows: Vec::new(),
            selected: None,
            message,
            amend: false,
            amend_draft: None,
            committing: false,
            generating: None,
            error: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    /// Reload the changes. Checked files stay checked; new files are
    /// checked (except unversioned ones, as in IntelliJ).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.changes.is_empty() {
            self.load = Load::Loading;
        }
        self.changelists = self.services.vcs.changelists();
        let task = cx.background_spawn(self.services.vcs.changes());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(changes) => {
                        let known: HashSet<PathBuf> =
                            this.changes.iter().map(|c| c.path.clone()).collect();
                        for change in &changes {
                            if !known.contains(&change.path) && change.kind != ChangeKind::Untracked
                            {
                                this.checked.insert(change.path.clone());
                            }
                        }
                        let alive = |p: &PathBuf| changes.iter().any(|c| &c.path == p);
                        this.checked.retain(alive);
                        this.expanded.retain(alive);
                        this.expanded_hunks.retain(|(p, _)| alive(p));
                        this.hunks.retain(|p, _| alive(p));
                        this.changes = changes;
                        this.load = Load::Loaded;
                        // The texts may have changed: reload shown hunks.
                        let shown: Vec<PathBuf> = this.hunks.keys().cloned().collect();
                        for path in shown {
                            this.load_hunks(path, cx);
                        }
                    }
                    Err(err) => this.load = Load::Failed(err.to_string().into()),
                }
                this.rebuild_rows();
                cx.notify();
            });
        })
        .detach();
    }

    /// Changelist name → file indices, every known changelist included.
    fn groups(&self) -> BTreeMap<String, Vec<usize>> {
        let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for name in &self.changelists {
            if name != UNVERSIONED_CHANGELIST {
                groups.entry(name.clone()).or_default();
            }
        }
        for (ix, change) in self.changes.iter().enumerate() {
            groups
                .entry(change.changelist.clone())
                .or_default()
                .push(ix);
        }
        groups
    }

    fn rebuild_rows(&mut self) {
        let mut rows = Vec::new();
        // The default changelist first, then the others by name, the
        // unversioned files last.
        let mut groups: Vec<(String, Vec<usize>)> = self.groups().into_iter().collect();
        groups.sort_by_key(|(name, _)| {
            (
                name == UNVERSIONED_CHANGELIST,
                name != DEFAULT_CHANGELIST,
                name.clone(),
            )
        });
        for (name, files) in groups {
            let collapsed = self.collapsed.contains(&name);
            rows.push(Row::Group(name));
            if collapsed {
                continue;
            }
            for file in files {
                rows.push(Row::File(file));
                let path = &self.changes[file].path;
                if !self.expanded.contains(path) {
                    continue;
                }
                let Some(hunks) = self.hunks.get(path) else {
                    continue;
                };
                for (h, change) in hunks.changes.iter().enumerate() {
                    rows.push(Row::Hunk(file, h));
                    if self.expanded_hunks.contains(&(path.clone(), h)) {
                        rows.extend(
                            (0..change.old_lines.len() as u32)
                                .map(|i| Row::Line(file, h, HunkLine::Old(i))),
                        );
                        rows.extend(
                            (0..change.lines.len() as u32)
                                .map(|i| Row::Line(file, h, HunkLine::New(i))),
                        );
                    }
                }
            }
        }
        self.rows = rows;
        if let Some(sel) = self.selected
            && sel >= self.rows.len()
        {
            self.selected = self.rows.len().checked_sub(1);
        }
    }

    pub fn changes(&self) -> &[FileChange] {
        &self.changes
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn is_loaded(&self) -> bool {
        matches!(self.load, Load::Loaded)
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub fn is_amend(&self) -> bool {
        self.amend
    }

    pub fn message(&self, cx: &App) -> String {
        self.message_text(cx)
    }

    /// The hunks of `path`, once its row was expanded.
    pub fn hunks(&self, path: &Path) -> Option<&FileHunks> {
        self.hunks.get(path)
    }

    pub fn is_checked(&self, path: &Path) -> bool {
        self.checked.contains(path)
    }

    pub fn set_checked(&mut self, path: &Path, checked: bool, cx: &mut Context<Self>) {
        if checked {
            self.checked.insert(path.to_path_buf());
        } else {
            self.checked.remove(path);
        }
        if let Some(hunks) = self.hunks.get_mut(path) {
            hunks.selection.iter_mut().for_each(|s| s.set(checked));
        }
        cx.notify();
    }

    /// Keep the file's checkbox in step with its hunks.
    fn sync_file(&mut self, path: &Path) {
        match self.hunks.get(path).map(FileHunks::state) {
            Some(Some(false)) => {
                self.checked.remove(path);
            }
            Some(_) => {
                self.checked.insert(path.to_path_buf());
            }
            None => {}
        }
    }

    /// Check or uncheck one hunk of an expanded file.
    pub fn set_hunk_checked(
        &mut self,
        path: &Path,
        hunk: usize,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(sel) = self
            .hunks
            .get_mut(path)
            .and_then(|h| h.selection.get_mut(hunk))
        {
            sel.set(checked);
            self.sync_file(path);
            cx.notify();
        }
    }

    /// Check or uncheck one line of a hunk.
    pub fn set_line_checked(
        &mut self,
        path: &Path,
        hunk: usize,
        line: HunkLine,
        checked: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(b) = self
            .hunks
            .get_mut(path)
            .and_then(|h| h.selection.get_mut(hunk))
            .and_then(|s| s.line(line))
        {
            *b = checked;
            self.sync_file(path);
            cx.notify();
        }
    }

    /// `Some(true)` checked, `Some(false)` not, `None` partly (some hunks).
    pub fn file_state(&self, path: &Path) -> Option<bool> {
        if !self.checked.contains(path) {
            return Some(false);
        }
        match self.hunks.get(path).map(FileHunks::state) {
            Some(None) => None,
            _ => Some(true),
        }
    }

    /// Check or uncheck every file of a changelist.
    pub fn set_group_checked(&mut self, group: &str, checked: bool, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .changes
            .iter()
            .filter(|c| c.changelist == group)
            .map(|c| c.path.clone())
            .collect();
        for path in paths {
            self.set_checked(&path, checked, cx);
        }
    }

    /// `Some(true)` all checked, `Some(false)` none, `None` some.
    fn group_state(&self, group: &str) -> Option<bool> {
        let states: Vec<Option<bool>> = self
            .changes
            .iter()
            .filter(|c| c.changelist == group)
            .map(|c| self.file_state(&c.path))
            .collect();
        if states.iter().all(|s| *s == Some(false)) {
            Some(false)
        } else if states.iter().all(|s| *s == Some(true)) {
            Some(true)
        } else {
            None
        }
    }

    pub fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(group) {
            self.collapsed.insert(group.to_string());
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// Whether a file can be split into hunks (a modified text file).
    fn can_expand(change: &FileChange) -> bool {
        matches!(change.kind, ChangeKind::Modified | ChangeKind::Renamed)
    }

    /// Show or hide the hunks of a file (loading them the first time).
    pub fn set_file_expanded(&mut self, path: &Path, expanded: bool, cx: &mut Context<Self>) {
        let Some(change) = self.changes.iter().find(|c| c.path == path) else {
            return;
        };
        if !Self::can_expand(change) {
            return;
        }
        if expanded {
            self.expanded.insert(path.to_path_buf());
            if !self.hunks.contains_key(path) {
                self.load_hunks(path.to_path_buf(), cx);
            }
        } else {
            self.expanded.remove(path);
        }
        self.rebuild_rows();
        cx.notify();
    }

    pub fn set_hunk_expanded(
        &mut self,
        path: &Path,
        hunk: usize,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        let key = (path.to_path_buf(), hunk);
        if expanded {
            self.expanded_hunks.insert(key);
        } else {
            self.expanded_hunks.remove(&key);
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// Read the base and current texts of `path` and split its change into
    /// hunks. The current text is the editor's when the file is open.
    fn load_hunks(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let base = self.services.vcs.base_text(&path);
        let open = open_text(&path, cx);
        let read = open
            .is_none()
            .then(|| self.services.project.read_file(&path));
        let vcs = self.services.vcs.clone();
        let target = path.clone();
        let task = cx.background_spawn(async move {
            let base = base.await.ok().flatten().unwrap_or_default();
            let current = match (open, read) {
                (Some(text), _) => text,
                (None, Some(read)) => read.await.unwrap_or_default(),
                (None, None) => String::new(),
            };
            let changes = vcs.line_changes(&target, &current);
            (base, current, changes)
        });
        cx.spawn(async move |this, cx| {
            let (base, current, changes) = task.await;
            let _ = this.update(cx, |this, cx| {
                if !this.changes.iter().any(|c| c.path == path) {
                    return;
                }
                let on = this.checked.contains(&path);
                let selection = match this.hunks.get(&path) {
                    Some(old) if old.changes == changes => old.selection.clone(),
                    _ => changes.iter().map(|c| HunkSelection::new(c, on)).collect(),
                };
                this.hunks.insert(
                    path.clone(),
                    FileHunks {
                        base,
                        current,
                        changes,
                        selection,
                    },
                );
                this.sync_file(&path);
                this.rebuild_rows();
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the AI Assistant is writing the message.
    pub fn is_generating(&self) -> bool {
        self.generating.is_some()
    }

    /// Stage 13: ask the AI Assistant for a message describing the checked
    /// changes, in the style of the last commits. Excluded files are left
    /// out (only counted); the message streams into the field.
    pub fn generate_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.generating.is_some() {
            return;
        }
        let ai = self.services.ai.clone();
        if let Some(message) = crate::tools::ai::unavailable_message(&*ai) {
            notify(NotificationLevel::Info, message, window, cx);
            return;
        }
        let paths = self.checked_paths();
        if paths.is_empty() {
            notify(
                NotificationLevel::Info,
                tr("ai-commit-nothing").to_string(),
                window,
                cx,
            );
            return;
        }
        let (included, excluded): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|p| !ai.is_excluded(p));
        let skipped = excluded.len();
        let vcs = self.services.vcs.clone();
        let gather = cx.background_spawn(async move {
            let mut patches = Vec::new();
            for path in included.iter().take(100) {
                if let Ok(diff) = vcs.diff(path).await
                    && !diff.patch.trim().is_empty()
                {
                    patches.push((diff.relative, diff.patch));
                }
            }
            let skipped = skipped + included.len().saturating_sub(100);
            let recent: Vec<String> = vcs
                .log(10)
                .await
                .map(|log| log.into_iter().map(|c| c.subject).collect())
                .unwrap_or_default();
            ferro_tools_ai::prompt::commit_request(&patches, &recent, skipped)
        });
        self.generating = Some(cx.spawn_in(window, async move |this, cx| {
            let request = gather.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.generating = None;
                let view = cx.entity().downgrade();
                crate::tools::ai::with_consent(
                    ai,
                    request,
                    window,
                    cx,
                    move |request, window, cx| {
                        let _ =
                            view.update(cx, |this, cx| this.stream_message(request, window, cx));
                    },
                );
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn stream_message(
        &mut self,
        request: ferro_services::AiRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let events = self.services.ai.send(request);
        self.generating = Some(cx.spawn_in(window, async move |this, cx| {
            let mut text = String::new();
            while let Ok(event) = events.recv().await {
                match event {
                    ferro_services::AiEvent::Text(t) => {
                        text.push_str(&t);
                        let message = ferro_tools_ai::prompt::clean_commit_message(&text);
                        if this
                            .update_in(cx, |this, window, cx| {
                                this.set_message(&message, window, cx)
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    ferro_services::AiEvent::Done(_) => break,
                    ferro_services::AiEvent::Error(err) => {
                        let _ = this.update_in(cx, |_, window, cx| {
                            notify(NotificationLevel::Error, err, window, cx)
                        });
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.generating = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn set_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |state, cx| {
            state.set_value(text.to_string(), window, cx)
        });
    }

    /// Put the caret into the commit message (the Commit action).
    pub fn focus_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |state, cx| state.focus(window, cx));
    }

    fn message_text(&self, cx: &App) -> String {
        self.message.read(cx).value().to_string()
    }

    /// Amend the last commit: the message becomes the last commit's; the
    /// typed message comes back when Amend is turned off.
    pub fn set_amend(&mut self, amend: bool, window: &mut Window, cx: &mut Context<Self>) {
        if amend == self.amend {
            return;
        }
        self.amend = amend;
        if amend {
            self.amend_draft = Some(self.message_text(cx));
            let task = cx.background_spawn(self.services.vcs.last_commit_message());
            cx.spawn_in(window, async move |this, cx| {
                let result = task.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if !this.amend {
                        return;
                    }
                    match result {
                        Ok(message) => this.set_message(&message, window, cx),
                        Err(err) => this.error = Some(err.to_string().into()),
                    }
                    cx.notify();
                });
            })
            .detach();
        } else if let Some(draft) = self.amend_draft.take() {
            self.set_message(&draft, window, cx);
        }
        cx.notify();
    }

    fn checked_paths(&self) -> Vec<PathBuf> {
        self.changes
            .iter()
            .filter(|c| self.checked.contains(&c.path))
            .map(|c| c.path.clone())
            .collect()
    }

    /// Whether the Commit button is enabled.
    pub fn can_commit(&self, cx: &App) -> bool {
        !self.committing
            && self.is_loaded()
            && !self.message_text(cx).trim().is_empty()
            && (self.amend || !self.checked_paths().is_empty())
    }

    /// What Commit sends: fully checked files as paths, partly checked
    /// ones with the text of their chosen hunks.
    pub fn commit_request(&self, cx: &App) -> CommitRequest {
        let mut request = CommitRequest {
            message: self.message_text(cx),
            amend: self.amend,
            ..Default::default()
        };
        for path in self.checked_paths() {
            match self.hunks.get(&path) {
                Some(hunks) if hunks.state().is_none() => request.partial.push(PartialFile {
                    content: hunks.content(),
                    path,
                }),
                _ => request.paths.push(path),
            }
        }
        request
    }

    pub fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_impl(false, window, cx);
    }

    /// Commit, then open the Push dialog.
    pub fn commit_and_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_impl(true, window, cx);
    }

    fn commit_impl(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_commit(cx) {
            return;
        }
        let request = self.commit_request(cx);
        let count = request.paths.len() + request.partial.len();
        let committed: Vec<PathBuf> = request
            .paths
            .iter()
            .chain(request.partial.iter().map(|p| &p.path))
            .cloned()
            .collect();
        self.committing = true;
        self.error = None;
        let task = cx.background_spawn(self.services.vcs.commit_with(request));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.committing = false;
                match result {
                    Ok(id) => {
                        let short: String = id.chars().take(8).collect();
                        notify(
                            NotificationLevel::Success,
                            tr_args(
                                "vcs-committed",
                                &[("hash", short.into()), ("count", count.into())],
                            ),
                            window,
                            cx,
                        );
                        this.message
                            .update(cx, |state, cx| state.set_value("", window, cx));
                        this.amend = false;
                        this.amend_draft = None;
                        for path in &committed {
                            this.hunks.remove(path);
                            this.expanded.remove(path);
                        }
                        repository_changed(cx);
                        if push {
                            this.focus_handle.focus(window, cx);
                            window.dispatch_action(Box::new(crate::actions::Push), cx);
                        }
                    }
                    Err(err) => this.error = Some(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The files an action applies to: the checked ones, else the selected
    /// file or changelist.
    pub fn target_paths(&self) -> Vec<PathBuf> {
        let checked = self.checked_paths();
        if !checked.is_empty() {
            return checked;
        }
        match self.selected.and_then(|ix| self.rows.get(ix)) {
            Some(Row::File(f) | Row::Hunk(f, _) | Row::Line(f, ..)) => {
                vec![self.changes[*f].path.clone()]
            }
            Some(Row::Group(name)) => self
                .changes
                .iter()
                .filter(|c| &c.changelist == name)
                .map(|c| c.path.clone())
                .collect(),
            None => Vec::new(),
        }
    }

    fn relative_of(&self, paths: &[PathBuf]) -> Vec<String> {
        self.changes
            .iter()
            .filter(|c| paths.contains(&c.path))
            .map(|c| format!("{}  ({})", c.relative, tr(kind_key(c.kind))))
            .collect()
    }

    /// Rollback…: confirm, then discard the changes of the target files.
    pub fn rollback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.target_paths();
        if paths.is_empty() {
            notify(
                NotificationLevel::Info,
                tr("vcs-nothing-selected"),
                window,
                cx,
            );
            return;
        }
        let items = self.relative_of(&paths);
        let weak = cx.entity().downgrade();
        prompts::confirm(
            tr("vcs-rollback-title"),
            tr_args("vcs-rollback-confirm", &[("count", paths.len().into())]),
            items,
            tr("vcs-rollback"),
            true,
            move |window, cx| {
                let paths = paths.clone();
                let _ = weak.update(cx, |this, cx| this.rollback_now(paths, window, cx));
            },
            window,
            cx,
        );
    }

    /// Discard the changes of `paths` without asking.
    pub fn rollback_now(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let task = cx.background_spawn(self.services.vcs.rollback(&paths));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        for path in &paths {
                            this.hunks.remove(path);
                            this.checked.remove(path);
                        }
                        reload_open_editors(&paths, window, cx);
                        notify(
                            NotificationLevel::Success,
                            tr_args("vcs-rolled-back", &[("count", paths.len().into())]),
                            window,
                            cx,
                        );
                        repository_changed(cx);
                    }
                    Err(err) => notify(NotificationLevel::Error, error_text(&err), window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shelve Changes…: name the shelf, save the target files to it and
    /// roll them back.
    pub fn shelve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.target_paths();
        if paths.is_empty() {
            notify(
                NotificationLevel::Info,
                tr("vcs-nothing-selected"),
                window,
                cx,
            );
            return;
        }
        let name = self
            .changes
            .iter()
            .find(|c| paths.contains(&c.path))
            .map(|c| c.changelist.clone())
            .unwrap_or_else(|| DEFAULT_CHANGELIST.to_string());
        let services = self.services.clone();
        let spec = prompts::PromptSpec::new(
            tr("action-shelve-changes"),
            tr("vcs-shelf-name"),
            tr("vcs-shelve"),
            move |name, _, window, cx| {
                let task = services.vcs.shelve(name.trim(), &paths);
                let paths = paths.clone();
                window
                    .spawn(cx, async move |cx| {
                        let result = task.await;
                        let _ = cx.update(|window, cx| match result {
                            Ok(shelf) => {
                                reload_open_editors(&paths, window, cx);
                                notify(
                                    NotificationLevel::Success,
                                    tr_args(
                                        "vcs-shelved",
                                        &[
                                            ("count", shelf.files.len().into()),
                                            ("name", shelf.name.into()),
                                        ],
                                    ),
                                    window,
                                    cx,
                                );
                                repository_changed(cx);
                            }
                            Err(err) => {
                                notify(NotificationLevel::Error, error_text(&err), window, cx)
                            }
                        });
                    })
                    .detach();
            },
        )
        .value(name)
        .validate(|name, _| name.trim().is_empty().then(|| tr("vcs-name-empty")));
        prompts::prompt(spec, window, cx);
    }

    /// Stash Changes…: a message and whether to include unversioned files.
    pub fn stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.changes.iter().map(|c| c.path.clone()).collect();
        let services = self.services.clone();
        let spec = prompts::PromptSpec::new(
            tr("action-stash-changes"),
            tr("vcs-stash-message"),
            tr("vcs-stash"),
            move |message, untracked, window, cx| {
                let task = services.vcs.stash(message.trim(), untracked);
                let paths = paths.clone();
                window
                    .spawn(cx, async move |cx| {
                        let result = task.await;
                        let _ = cx.update(|window, cx| match result {
                            Ok(()) => {
                                reload_open_editors(&paths, window, cx);
                                notify(NotificationLevel::Success, tr("vcs-stashed"), window, cx);
                                repository_changed(cx);
                            }
                            Err(err) => {
                                notify(NotificationLevel::Error, error_text(&err), window, cx)
                            }
                        });
                    })
                    .detach();
            },
        )
        .placeholder(tr("vcs-stash-message-placeholder"))
        .checkbox(tr("vcs-stash-untracked"), false);
        prompts::prompt(spec, window, cx);
    }

    /// New Changelist…; with `move_paths`, the files move into it.
    pub fn new_changelist(
        &mut self,
        move_paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let spec = prompts::PromptSpec::new(
            tr("vcs-new-changelist"),
            tr("vcs-changelist-name"),
            tr("vcs-create"),
            move |name, _, _, cx| {
                let paths = move_paths.clone();
                let _ = weak.update(cx, |this, cx| {
                    if paths.is_empty() {
                        this.create_changelist(name.trim(), cx)
                    } else {
                        this.move_to_changelist(&paths, name.trim(), cx)
                    }
                });
            },
        )
        .validate(|name, _| name.trim().is_empty().then(|| tr("vcs-name-empty")));
        prompts::prompt(spec, window, cx);
    }

    pub fn create_changelist(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.services.vcs.create_changelist(name) {
            Ok(()) => self.refresh(cx),
            Err(err) => self.error = Some(err.to_string().into()),
        }
        cx.notify();
    }

    pub fn move_to_changelist(&mut self, paths: &[PathBuf], name: &str, cx: &mut Context<Self>) {
        match self.services.vcs.move_to_changelist(paths, name) {
            Ok(()) => self.refresh(cx),
            Err(err) => self.error = Some(err.to_string().into()),
        }
        cx.notify();
    }

    pub fn delete_changelist(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.services.vcs.delete_changelist(name) {
            Ok(()) => self.refresh(cx),
            Err(err) => self.error = Some(err.to_string().into()),
        }
        cx.notify();
    }

    /// Move to Changelist… (F6): ask for the name of an existing or new
    /// changelist.
    fn prompt_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.target_paths();
        if paths.is_empty() {
            return;
        }
        let weak = cx.entity().downgrade();
        let lists = self
            .changelists
            .iter()
            .filter(|l| *l != UNVERSIONED_CHANGELIST)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let spec = prompts::PromptSpec::new(
            tr("vcs-move-to-changelist"),
            tr("vcs-changelist-name"),
            tr("vcs-move"),
            move |name, _, _, cx| {
                let paths = paths.clone();
                let _ = weak.update(cx, |this, cx| {
                    this.move_to_changelist(&paths, name.trim(), cx)
                });
            },
        )
        .note(tr_args(
            "vcs-changelists-existing",
            &[("lists", lists.into())],
        ))
        .validate(|name, _| name.trim().is_empty().then(|| tr("vcs-name-empty")));
        prompts::prompt(spec, window, cx);
    }

    /// Open the selected file: its diff, or the merge view when conflicted.
    fn open_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.get(ix).cloned() {
            Some(Row::File(file) | Row::Hunk(file, _) | Row::Line(file, ..)) => {
                let change = &self.changes[file];
                if change.kind == ChangeKind::Conflicted {
                    window.dispatch_action(
                        Box::new(OpenMerge {
                            path: change.path.clone(),
                        }),
                        cx,
                    );
                } else {
                    window.dispatch_action(
                        Box::new(OpenDiff {
                            path: change.path.clone(),
                        }),
                        cx,
                    );
                }
            }
            Some(Row::Group(name)) => self.toggle_group(&name, cx),
            None => {}
        }
    }

    fn toggle_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        match self.rows.get(ix).cloned() {
            Some(Row::File(file)) => {
                let path = self.changes[file].path.clone();
                let checked = self.file_state(&path) != Some(true);
                self.set_checked(&path, checked, cx);
            }
            Some(Row::Group(name)) => {
                let checked = self.group_state(&name) != Some(true);
                self.set_group_checked(&name, checked, cx);
            }
            Some(Row::Hunk(file, hunk)) => {
                let path = self.changes[file].path.clone();
                let on = self
                    .hunks
                    .get(&path)
                    .and_then(|h| h.selection.get(hunk))
                    .is_some_and(|s| s.state() == Some(true));
                self.set_hunk_checked(&path, hunk, !on, cx);
            }
            Some(Row::Line(file, hunk, line)) => {
                let path = self.changes[file].path.clone();
                let on = self
                    .hunks
                    .get(&path)
                    .and_then(|h| h.selection.get(hunk))
                    .is_some_and(|s| s.is_line_on(line));
                self.set_line_checked(&path, hunk, line, !on, cx);
            }
            None => {}
        }
    }

    /// Left / Right on a row: collapse or expand it.
    fn expand_row(&mut self, ix: usize, expand: bool, cx: &mut Context<Self>) {
        match self.rows.get(ix).cloned() {
            Some(Row::Group(name)) => {
                if expand == self.collapsed.contains(&name) {
                    self.toggle_group(&name, cx);
                }
            }
            Some(Row::File(file)) => {
                let path = self.changes[file].path.clone();
                self.set_file_expanded(&path, expand, cx);
            }
            Some(Row::Hunk(file, hunk)) => {
                let path = self.changes[file].path.clone();
                self.set_hunk_expanded(&path, hunk, expand, cx);
            }
            Some(Row::Line(..)) | None => {}
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let count = self.rows.len();
        if count == 0 {
            return;
        }
        let selected = self.selected.unwrap_or(0);
        match event.keystroke.key.as_str() {
            "down" => self.selected = Some((selected + 1).min(count - 1)),
            "up" => self.selected = Some(selected.saturating_sub(1)),
            "home" => self.selected = Some(0),
            "end" => self.selected = Some(count - 1),
            "space" => self.toggle_row(selected, cx),
            "enter" => self.open_row(selected, window, cx),
            "left" => self.expand_row(selected, false, cx),
            "right" => self.expand_row(selected, true, cx),
            "f6" => self.prompt_move(window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn show_selected_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self
            .selected
            .filter(|ix| !matches!(self.rows.get(*ix), Some(Row::Group(_)) | None))
            .or_else(|| self.rows.iter().position(|r| matches!(r, Row::File(_))));
        if let Some(ix) = ix {
            self.open_row(ix, window, cx);
        }
    }

    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let all_collapsed = self.groups().keys().all(|g| self.collapsed.contains(g));
        h_flex()
            .gap_1()
            .px_1()
            .child(
                components::icon_button(
                    "vcs-commit-refresh",
                    FerroIcon::Refresh,
                    tr("vcs-refresh"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                components::icon_button("vcs-commit-diff", FerroIcon::Diff, tr("vcs-show-diff"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.show_selected_diff(window, cx)),
                    ),
            )
            .child(
                components::icon_button(
                    "vcs-commit-rollback",
                    FerroIcon::Undo,
                    crate::chrome::with_shortcut(tr("vcs-rollback"), "ferro::RollbackChanges", cx),
                )
                .on_click(cx.listener(|this, _, window, cx| this.rollback(window, cx))),
            )
            .child(
                components::icon_button(
                    "vcs-commit-new-changelist",
                    FerroIcon::Add,
                    tr("vcs-new-changelist"),
                )
                .on_click(
                    cx.listener(|this, _, window, cx| this.new_changelist(Vec::new(), window, cx)),
                ),
            )
            .child(
                components::icon_button(
                    "vcs-commit-shelve",
                    FerroIcon::Container,
                    tr("action-shelve-changes"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.shelve(window, cx))),
            )
            .child(
                components::icon_button(
                    "vcs-commit-stash",
                    FerroIcon::Checklist,
                    tr("action-stash-changes"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.stash(window, cx))),
            )
            .child(div().flex_1())
            .child(
                components::icon_button(
                    "vcs-commit-expand",
                    if all_collapsed {
                        FerroIcon::ExpandAll
                    } else {
                        FerroIcon::CollapseAll
                    },
                    if all_collapsed {
                        tr("vcs-expand-all")
                    } else {
                        tr("vcs-collapse-all")
                    },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if all_collapsed {
                        this.collapsed.clear();
                    } else {
                        this.collapsed = this.groups().into_keys().collect();
                    }
                    this.rebuild_rows();
                    cx.notify();
                })),
            )
    }

    /// The context menu of a file (or hunk) row.
    fn file_menu(
        &self,
        path: PathBuf,
        current_list: String,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let weak = cx.entity().downgrade();
        let lists: Vec<String> = self
            .changelists
            .iter()
            .filter(|l| **l != current_list && *l != UNVERSIONED_CHANGELIST)
            .cloned()
            .collect();
        move |menu, window, cx| {
            let diff = path.clone();
            let (w1, w2, w3, w4) = (weak.clone(), weak.clone(), weak.clone(), weak.clone());
            let (p1, p2, p3) = (path.clone(), path.clone(), path.clone());
            let lists = lists.clone();
            menu.item(
                PopupMenuItem::new(tr("vcs-show-diff")).on_click(move |_, window, cx| {
                    window.dispatch_action(Box::new(OpenDiff { path: diff.clone() }), cx)
                }),
            )
            .item(
                PopupMenuItem::new(tr("vcs-rollback")).on_click(move |_, window, cx| {
                    let _ = w1.update(cx, |this, cx| {
                        this.select_path(&p1);
                        this.checked.clear();
                        this.checked.insert(p1.clone());
                        this.rollback(window, cx)
                    });
                }),
            )
            .submenu(
                tr("vcs-move-to-changelist"),
                window,
                cx,
                move |mut sub, _, _| {
                    for list in &lists {
                        let (weak, path, list) = (w2.clone(), p2.clone(), list.clone());
                        sub = sub.item(
                            PopupMenuItem::new(SharedString::from(list.clone())).on_click(
                                move |_, _, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.move_to_changelist(
                                            std::slice::from_ref(&path),
                                            &list,
                                            cx,
                                        )
                                    });
                                },
                            ),
                        );
                    }
                    let (weak, path) = (w3.clone(), p3.clone());
                    sub.separator()
                        .item(PopupMenuItem::new(tr("vcs-new-changelist")).on_click(
                            move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| {
                                    this.new_changelist(vec![path.clone()], window, cx)
                                });
                            },
                        ))
                },
            )
            .separator()
            .item(
                PopupMenuItem::new(tr("action-shelve-changes")).on_click(move |_, window, cx| {
                    let _ = w4.update(cx, |this, cx| this.shelve(window, cx));
                }),
            )
        }
    }

    fn select_path(&mut self, path: &Path) {
        self.selected = self.rows.iter().position(|r| match r {
            Row::File(f) => self.changes[*f].path == path,
            _ => false,
        });
    }

    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg, success, danger) = (
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
            theme.success,
            theme.danger,
        );
        let is_selected = self.selected == Some(ix);
        let base = h_flex()
            .id(("vcs-commit-row", ix))
            .h(px(24.))
            .px_2()
            .gap_1()
            .w_full()
            .text_sm()
            .cursor_pointer()
            .when(is_selected, |el| el.bg(selected_bg))
            .hover(|el| el.bg(hover_bg))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.selected = Some(ix);
                this.focus_handle.focus(window, cx);
                if event.click_count() >= 2 {
                    this.open_row(ix, window, cx);
                }
                cx.notify();
            }));
        let chevron = |open: bool| {
            Icon::from(if open {
                FerroIcon::ChevronDown
            } else {
                FerroIcon::ChevronRight
            })
            .xsmall()
            .text_color(muted)
        };
        match row {
            Row::Group(name) => {
                let open = !self.collapsed.contains(name);
                let count = self
                    .changes
                    .iter()
                    .filter(|c| &c.changelist == name)
                    .count();
                let state = self.group_state(name);
                let group = name.clone();
                let weak = cx.entity().downgrade();
                let deletable = name != DEFAULT_CHANGELIST && name != UNVERSIONED_CHANGELIST;
                let menu_name = name.clone();
                base.aria_label(SharedString::from(format!("{name}, {count}")))
                    .child(chevron(open))
                    .child(
                        Checkbox::new(("vcs-group-check", ix))
                            .checked(state == Some(true) && count > 0)
                            .accessibility_label(SharedString::from(name.clone()))
                            .tab_stop(false)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_group_checked(&group, *checked, cx)
                            })),
                    )
                    .when(state.is_none(), |el| {
                        el.child(div().text_xs().text_color(muted).child("–"))
                    })
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(tr_args("vcs-file-count", &[("count", count.into())])),
                    )
                    .context_menu(move |menu, _, _| {
                        let (w1, w2, name) = (weak.clone(), weak.clone(), menu_name.clone());
                        let menu =
                            menu.item(PopupMenuItem::new(tr("vcs-new-changelist")).on_click(
                                move |_, window, cx| {
                                    let _ = w1.update(cx, |this, cx| {
                                        this.new_changelist(Vec::new(), window, cx)
                                    });
                                },
                            ));
                        if deletable {
                            menu.item(PopupMenuItem::new(tr("vcs-delete-changelist")).on_click(
                                move |_, _, cx| {
                                    let _ =
                                        w2.update(cx, |this, cx| this.delete_changelist(&name, cx));
                                },
                            ))
                        } else {
                            menu
                        }
                    })
                    .into_any_element()
            }
            Row::File(file) => {
                let change = &self.changes[*file];
                let (dir, name) = match change.relative.rsplit_once('/') {
                    Some((dir, name)) => (dir.to_string(), name.to_string()),
                    None => (String::new(), change.relative.clone()),
                };
                let color = change_color(change.kind, cx);
                let path = change.path.clone();
                let expandable = Self::can_expand(change);
                let expanded = self.expanded.contains(&change.path);
                let state = self.file_state(&change.path);
                let toggle = change.path.clone();
                let menu = self.file_menu(change.path.clone(), change.changelist.clone(), cx);
                base.pl(px(14.))
                    .aria_label(SharedString::from(format!(
                        "{} {}",
                        change.relative,
                        tr(kind_key(change.kind))
                    )))
                    .child(
                        div()
                            .id(("vcs-file-expand", ix))
                            .w(px(12.))
                            .when(expandable, |el| {
                                el.child(chevron(expanded)).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let open = !this.expanded.contains(&toggle);
                                        this.set_file_expanded(&toggle, open, cx)
                                    },
                                ))
                            }),
                    )
                    .child(
                        Checkbox::new(("vcs-file-check", ix))
                            .checked(state == Some(true))
                            .accessibility_label(SharedString::from(change.relative.clone()))
                            .tab_stop(false)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_checked(&path, *checked, cx)
                            })),
                    )
                    .when(state.is_none(), |el| {
                        el.child(div().text_xs().text_color(muted).child("–"))
                    })
                    .child(
                        Icon::from(FerroIcon::for_file(&name))
                            .small()
                            .text_color(muted),
                    )
                    .child(div().text_color(color).truncate().child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(dir),
                    )
                    .child(
                        div()
                            .w(px(14.))
                            .text_xs()
                            .text_color(color)
                            .child(change.kind.letter()),
                    )
                    .context_menu(menu)
                    .into_any_element()
            }
            Row::Hunk(file, hunk) => {
                let change = &self.changes[*file];
                let path = change.path.clone();
                let Some(hunks) = self.hunks.get(&path) else {
                    return base.into_any_element();
                };
                let line_change = &hunks.changes[*hunk];
                let state = hunks.selection[*hunk].state();
                let expanded = self.expanded_hunks.contains(&(path.clone(), *hunk));
                let label = hunk_label(line_change);
                let (check, toggle, h) = (path.clone(), path.clone(), *hunk);
                base.pl(px(44.))
                    .aria_label(label.clone())
                    .child(
                        div()
                            .id(("vcs-hunk-expand", ix))
                            .w(px(12.))
                            .child(chevron(expanded))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let open = !this.expanded_hunks.contains(&(toggle.clone(), h));
                                this.set_hunk_expanded(&toggle, h, open, cx)
                            })),
                    )
                    .child(
                        Checkbox::new(("vcs-hunk-check", ix))
                            .checked(state == Some(true))
                            .accessibility_label(label.clone())
                            .tab_stop(false)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_hunk_checked(&check, h, *checked, cx)
                            })),
                    )
                    .when(state.is_none(), |el| {
                        el.child(div().text_xs().text_color(muted).child("–"))
                    })
                    .child(div().text_xs().text_color(muted).child(label))
                    .context_menu(self.file_menu(path, change.changelist.clone(), cx))
                    .into_any_element()
            }
            Row::Line(file, hunk, line) => {
                let path = self.changes[*file].path.clone();
                let Some(hunks) = self.hunks.get(&path) else {
                    return base.into_any_element();
                };
                let on = hunks.selection[*hunk].is_line_on(*line);
                let (sign, text, color) = match line {
                    HunkLine::Old(i) => ("-", hunks.old_line(*hunk, *i), danger),
                    HunkLine::New(i) => ("+", hunks.new_line(*hunk, *i), success),
                };
                let text = text.trim_end_matches(['\n', '\r']).to_string();
                let (h, l) = (*hunk, *line);
                base.pl(px(62.))
                    .aria_label(SharedString::from(format!("{sign} {text}")))
                    .child(
                        Checkbox::new(("vcs-line-check", ix))
                            .checked(on)
                            .tab_stop(false)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.set_line_checked(&path, h, l, *checked, cx)
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(color)
                            .child(format!("{sign} {text}")),
                    )
                    .into_any_element()
            }
        }
    }
}

/// "Lines 12–14 · modified" for a hunk row.
fn hunk_label(change: &LineChange) -> SharedString {
    match change.kind {
        LineChangeKind::Deleted => tr_args(
            "vcs-hunk-deleted",
            &[
                ("line", change.lines.start.into()),
                ("count", change.old_lines.len().into()),
            ],
        ),
        LineChangeKind::Added => tr_args(
            "vcs-hunk-added",
            &[
                ("start", (change.lines.start + 1).into()),
                ("end", change.lines.end.into()),
            ],
        ),
        LineChangeKind::Modified => tr_args(
            "vcs-hunk-modified",
            &[
                ("start", (change.lines.start + 1).into()),
                ("end", change.lines.end.into()),
            ],
        ),
    }
}

/// Message id of a change kind's name.
pub fn kind_key(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Modified => "vcs-kind-modified",
        ChangeKind::Added => "vcs-kind-added",
        ChangeKind::Deleted => "vcs-kind-deleted",
        ChangeKind::Renamed => "vcs-kind-renamed",
        ChangeKind::Untracked => "vcs-kind-untracked",
        ChangeKind::Conflicted => "vcs-kind-conflicted",
    }
}

impl Focusable for CommitView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);

        let list: AnyElement = match &self.load {
            Load::Loading => h_flex()
                .flex_1()
                .justify_center()
                .gap_2()
                .text_sm()
                .text_color(muted)
                .child(Spinner::new().small())
                .child(tr("vcs-loading-changes"))
                .into_any_element(),
            Load::Failed(err) => v_flex()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Error,
                    tr("vcs-changes-failed"),
                    Some(err.clone()),
                    cx,
                ))
                .child(
                    h_flex().justify_center().pb_2().child(
                        Button::new("vcs-commit-retry")
                            .small()
                            .label(tr("vcs-retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
                )
                .into_any_element(),
            Load::Loaded if self.changes.is_empty() && self.rows.len() <= 1 => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Ok,
                    tr("vcs-no-changes"),
                    None,
                    cx,
                ))
                .into_any_element(),
            Load::Loaded => {
                let rows: Vec<AnyElement> = self
                    .rows
                    .clone()
                    .iter()
                    .enumerate()
                    .map(|(ix, row)| self.render_row(ix, row, cx))
                    .collect();
                v_flex()
                    .id("vcs-commit-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_focus(&self.focus_handle)
                    .aria_label(tr("vcs-changes"))
                    .on_key_down(cx.listener(Self::on_key_down))
                    .children(rows)
                    .into_any_element()
            }
        };

        let can_commit = self.can_commit(cx);
        let checked = self.checked_paths().len();
        v_flex()
            .id("vcs-commit")
            .key_context("CommitView")
            .size_full()
            .child(self.render_toolbar(cx))
            .child(list)
            .child(
                v_flex()
                    .gap_2()
                    .p_2()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Checkbox::new("vcs-amend")
                                    .label(tr("vcs-amend"))
                                    .checked(self.amend)
                                    .on_click(cx.listener(|this, checked: &bool, window, cx| {
                                        this.set_amend(*checked, window, cx)
                                    })),
                            )
                            // Stage 13: only while the AI Assistant is on.
                            .when(self.services.ai.is_enabled(), |el| {
                                el.child(
                                    Button::new("vcs-ai-commit-message")
                                        .ghost()
                                        .xsmall()
                                        .icon(Icon::from(FerroIcon::Ai))
                                        .tooltip(tr("action-ai-generate-commit-message"))
                                        .loading(self.generating.is_some())
                                        .disabled(self.generating.is_some() || checked == 0)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.generate_message(window, cx)
                                        })),
                                )
                            })
                            .child(div().flex_1())
                            .child(div().text_xs().text_color(muted).child(tr_args(
                                "vcs-selected-count",
                                &[("count", checked.into())],
                            ))),
                    )
                    .child(
                        Textarea::new(&self.message)
                            .aria_label(tr("vcs-commit-message"))
                            .tab_index(0),
                    )
                    .when_some(self.error.clone(), |el, error| {
                        el.child(
                            h_flex()
                                .id("vcs-commit-error")
                                .gap_1()
                                .text_xs()
                                .text_color(danger)
                                .child(Icon::from(FerroIcon::Error).xsmall())
                                .child(error),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("vcs-commit-button")
                                    .primary()
                                    .small()
                                    .loading(self.committing)
                                    .label(if self.amend {
                                        tr("vcs-amend-commit")
                                    } else {
                                        tr("vcs-commit")
                                    })
                                    .tooltip(crate::chrome::with_shortcut(
                                        tr("vcs-commit"),
                                        "ferro::Commit",
                                        cx,
                                    ))
                                    .disabled(!can_commit)
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.commit(window, cx)),
                                    ),
                            )
                            .child(
                                Button::new("vcs-commit-push-button")
                                    .small()
                                    .label(tr("vcs-commit-and-push"))
                                    .disabled(!can_commit)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.commit_and_push(window, cx)
                                    })),
                            ),
                    ),
            )
    }
}

pub fn build(services: Services, window: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| CommitView::new(services, window, cx)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(lines: std::ops::Range<u32>, old_lines: std::ops::Range<u32>) -> LineChange {
        let kind = match (lines.is_empty(), old_lines.is_empty()) {
            (true, _) => LineChangeKind::Deleted,
            (false, true) => LineChangeKind::Added,
            _ => LineChangeKind::Modified,
        };
        LineChange {
            lines,
            kind,
            old_lines,
        }
    }

    fn sel(old: &[bool], new: &[bool]) -> HunkSelection {
        HunkSelection {
            old: old.to_vec(),
            new: new.to_vec(),
        }
    }

    #[test]
    fn whole_hunks_match_the_contract_and_lines_split_them() {
        let base = "a\nb\nc\nd\n";
        let current = "a\nB1\nB2\nc\nd\nnew\n";
        let changes = vec![change(1..3, 1..2), change(5..6, 4..4)];
        // Whole hunks: the contract's own function.
        let whole = [sel(&[true], &[true, true]), sel(&[], &[false])];
        assert_eq!(
            apply_line_selection(base, current, &changes, &whole),
            apply_line_changes(base, current, &changes, &[true, false])
        );
        // Only the first new line of the modified hunk, deletion kept back.
        let lines = [sel(&[false], &[true, false]), sel(&[], &[true])];
        assert_eq!(
            apply_line_selection(base, current, &changes, &lines),
            "a\nb\nB1\nc\nd\nnew\n"
        );
        // Deletion committed, no new lines: `b` disappears.
        let lines = [sel(&[true], &[false, false]), sel(&[], &[false])];
        assert_eq!(
            apply_line_selection(base, current, &changes, &lines),
            "a\nc\nd\n"
        );
    }

    #[test]
    fn hunk_selection_states() {
        assert_eq!(sel(&[true], &[true]).state(), Some(true));
        assert_eq!(sel(&[false], &[]).state(), Some(false));
        assert_eq!(sel(&[true], &[false]).state(), None);
    }
}
