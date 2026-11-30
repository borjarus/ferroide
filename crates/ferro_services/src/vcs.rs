//! The version control contract (plan §8, Stage 9).
//!
//! Stages 1–2 defined the read side the first views needed (branches,
//! status, log, diffs, gutter markers, conflicts, commit). Stage 9 adds the
//! rest of an IntelliJ-level Git workflow: partial commits and amend,
//! changelists, rollback, blame, commit details and diffs, branch and
//! network operations, cherry-pick / revert / reset, merge and rebase
//! state, stash and shelf, and events for changes made outside the IDE.
//!
//! Every Stage 9 method has a default that reports "not supported", so a
//! partial implementation (or a test double) only overrides what it has.

use std::{
    ops::Range,
    path::{Path, PathBuf},
};

use futures::future::BoxFuture;

use crate::Result;

/// The name of the default changelist.
pub const DEFAULT_CHANGELIST: &str = "Changes";
/// The pseudo changelist that holds untracked files.
pub const UNVERSIONED_CHANGELIST: &str = "Unversioned Files";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Branch {
    /// `main`, `feature/x`; remote branches as `origin/main`.
    pub name: String,
    pub is_remote: bool,
    /// Commits ahead/behind its upstream.
    pub ahead: u32,
    pub behind: u32,
    /// The upstream of a local branch, e.g. `origin/main`.
    pub upstream: Option<String>,
    /// The commit it points at (full hash); empty when unknown.
    pub target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
}

impl ChangeKind {
    /// The one-letter code git and IntelliJ show.
    pub fn letter(self) -> &'static str {
        match self {
            ChangeKind::Modified => "M",
            ChangeKind::Added => "A",
            ChangeKind::Deleted => "D",
            ChangeKind::Renamed => "R",
            ChangeKind::Untracked => "U",
            ChangeKind::Conflicted => "C",
        }
    }
}

/// A changed file in the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    /// Relative to the repository root, `/`-separated.
    pub relative: String,
    pub kind: ChangeKind,
    /// The changelist it belongs to (IntelliJ), e.g. `Changes`.
    pub changelist: String,
    /// For a rename: the old relative path.
    pub old_relative: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Commit {
    /// Full hash; views show the first 7–8 characters.
    pub id: String,
    /// Parent ids, first parent first. Two or more for a merge.
    pub parents: Vec<String>,
    pub author: String,
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    /// First line.
    pub subject: String,
    pub body: String,
    /// Branch and tag names pointing at it, as `git log --decorate` prints
    /// them: `HEAD -> main`, `origin/main`, `tag: v1.0`.
    pub refs: Vec<String>,
    /// Relative paths of the files it changed. May be empty in a log
    /// listing (large histories); [`VcsService::commit_details`] has them.
    pub files: Vec<String>,
}

/// A file changed by a commit, against its first parent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFile {
    pub relative: String,
    pub kind: ChangeKind,
    pub old_relative: Option<String>,
}

/// Everything the log's details pane shows about one commit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitDetails {
    pub commit: Commit,
    pub author_email: String,
    pub committer: String,
    pub committer_timestamp: i64,
    pub files: Vec<CommitFile>,
    /// Local and remote branches that contain the commit.
    pub branches: Vec<String>,
}

/// Filters of the Git log. Empty fields filter nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogFilter {
    /// Matched (case-insensitively) against the subject, body and hash
    /// prefix.
    pub text: String,
    /// Substring of the author name or e-mail.
    pub author: String,
    /// Only commits reachable from this branch (or any revision).
    pub branch: Option<String>,
    /// Only commits that changed this file or folder (relative path).
    pub path: Option<String>,
    /// Unix timestamps, inclusive.
    pub since: Option<i64>,
    pub until: Option<i64>,
}

impl LogFilter {
    pub fn is_empty(&self) -> bool {
        *self == LogFilter::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineChangeKind {
    Added,
    Modified,
    /// Lines were deleted just above `lines.start`.
    Deleted,
}

/// A changed range of the working copy against `HEAD`, for the gutter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineChange {
    /// 0-based, half-open lines of the current text. Empty for deletions.
    pub lines: Range<u32>,
    pub kind: LineChangeKind,
    /// 0-based, half-open lines of the base (`HEAD`) text this range
    /// replaced. Empty for additions. Reverting the hunk puts these lines
    /// of [`VcsService::base_text`] back in place of `lines`.
    pub old_lines: Range<u32>,
}

/// The two sides of a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub relative: String,
    pub old_text: String,
    pub new_text: String,
    /// The same change as a unified patch (`diff --git` format).
    pub patch: String,
}

/// A file with a merge conflict: the common base and both sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConflict {
    pub path: PathBuf,
    pub relative: String,
    pub base: String,
    /// Our side (the current branch).
    pub ours: String,
    /// Their side (the branch being merged).
    pub theirs: String,
    pub ours_label: String,
    pub theirs_label: String,
}

/// One line of `git blame`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    /// Full hash; all zeros for a line not committed yet.
    pub commit: String,
    pub author: String,
    pub timestamp: i64,
    pub subject: String,
    /// The line's 0-based number in that commit's version of the file.
    pub original_line: u32,
}

impl BlameLine {
    pub fn is_uncommitted(&self) -> bool {
        self.commit.bytes().all(|b| b == b'0')
    }
}

/// A file to commit with only some of its changes (a partial commit):
/// `content` is the text to record, usually the `HEAD` text with the
/// chosen hunks or lines applied. The working copy keeps the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialFile {
    pub path: PathBuf,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommitRequest {
    pub message: String,
    /// Files committed with all their changes (also deletions and
    /// untracked files, which become added).
    pub paths: Vec<PathBuf>,
    /// Files committed with only part of their changes.
    pub partial: Vec<PartialFile>,
    /// Replace the last commit instead of adding one. With no files, only
    /// the message changes.
    pub amend: bool,
    /// Override the author (`Name <email>`).
    pub author: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// Move the branch only.
    Soft,
    /// Move the branch and reset the index.
    Mixed,
    /// Move the branch and discard all changes.
    Hard,
    /// Like hard, but keep local changes that do not conflict.
    Keep,
}

/// An operation in progress that stopped (usually for conflicts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepositoryState {
    #[default]
    Clean,
    Merging,
    Rebasing {
        /// 1-based step and total, when known.
        step: u32,
        total: u32,
    },
    CherryPicking,
    Reverting,
    Bisecting,
}

/// What `fetch` / `pull` / `push` / `merge` / … did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OperationOutcome {
    /// A one-line summary for a notification ("Pushed 2 commits to
    /// origin/main", "Already up to date").
    pub summary: String,
    /// The operation stopped with conflicts; the merge view should open.
    pub conflicts: bool,
}

impl OperationOutcome {
    pub fn done(summary: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            conflicts: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PushOptions {
    /// `--force-with-lease`.
    pub force: bool,
    /// Push tags too.
    pub tags: bool,
    /// Remote to push to when the branch has no upstream yet (it is set).
    pub remote: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

/// A `git stash` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    /// `0` is `stash@{0}`, the newest.
    pub index: usize,
    pub message: String,
    pub branch: String,
    pub timestamp: i64,
}

/// A shelved change list (IntelliJ's shelf): a patch kept by the IDE
/// outside git, with the files it touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shelf {
    pub id: String,
    pub name: String,
    pub timestamp: i64,
    /// Relative paths.
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcsOperation {
    Fetch,
    Pull,
    Push,
    Clone,
    Checkout,
    Merge,
    Rebase,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VcsEvent {
    /// The working tree, index, `HEAD` or refs changed (from the IDE or
    /// another program); views reload what they show.
    Changed,
    /// Progress of a long operation (`git fetch --progress` …).
    Progress {
        operation: VcsOperation,
        message: String,
        /// 0.0..=1.0; `None` for indeterminate.
        fraction: Option<f32>,
        done: bool,
    },
}

fn unsupported<T: Send + 'static>(what: &'static str) -> BoxFuture<'static, Result<T>> {
    Box::pin(async move { anyhow::bail!("{what} is not supported here") })
}

pub trait VcsService: Send + Sync + 'static {
    fn current_branch(&self) -> BoxFuture<'static, Result<Branch>>;
    fn branches(&self) -> BoxFuture<'static, Result<Vec<Branch>>>;
    /// Switch to a local branch; a remote branch (`origin/x`) creates and
    /// checks out a local tracking branch `x`.
    fn checkout(&self, name: &str) -> BoxFuture<'static, Result<()>>;
    /// Uncommitted changes.
    fn changes(&self) -> BoxFuture<'static, Result<Vec<FileChange>>>;
    /// Commits reachable from all branches, newest first.
    fn log(&self, limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>>;
    /// The working copy of `path` against `HEAD`.
    fn diff(&self, path: &Path) -> BoxFuture<'static, Result<FileDiff>>;
    /// Changed line ranges of `text` (the editor's current text) against
    /// `HEAD`. Synchronous, for the gutter: implementations cache the
    /// `HEAD` text.
    fn line_changes(&self, path: &Path, text: &str) -> Vec<LineChange>;
    fn conflicts(&self) -> BoxFuture<'static, Result<Vec<MergeConflict>>>;
    /// Mark the conflicts of `path` resolved, with `text` as the merged file.
    fn resolve_conflict(&self, path: &Path, text: &str) -> BoxFuture<'static, Result<()>>;
    /// Commit the given files; returns the new commit id.
    fn commit(&self, message: &str, paths: &[PathBuf]) -> BoxFuture<'static, Result<String>>;
    /// Clone `url` into `directory`; returns the project root.
    fn clone_repository(&self, url: &str, directory: &Path) -> BoxFuture<'static, Result<PathBuf>>;

    // --- Stage 9 -----------------------------------------------------------

    /// The working tree root, or `None` when the project is not in a
    /// repository (views then show "not under version control").
    fn repository_root(&self) -> Option<PathBuf> {
        None
    }

    /// Changes made in or outside the IDE, and progress of long operations.
    fn subscribe(&self) -> Option<async_channel::Receiver<VcsEvent>> {
        None
    }

    /// The `HEAD` version of `path`; `None` when it is not in `HEAD`
    /// (new or untracked).
    fn base_text(&self, path: &Path) -> BoxFuture<'static, Result<Option<String>>> {
        let diff = self.diff(path);
        Box::pin(async move {
            let diff = diff.await?;
            Ok((!diff.patch.contains("--- /dev/null")).then_some(diff.old_text))
        })
    }

    /// Commit with full control: partial files, amend, author.
    fn commit_with(&self, request: CommitRequest) -> BoxFuture<'static, Result<String>> {
        if request.partial.is_empty() && !request.amend && request.author.is_none() {
            self.commit(&request.message, &request.paths)
        } else {
            unsupported("partial commits and amend")
        }
    }

    /// The full message of the last commit (to amend it).
    fn last_commit_message(&self) -> BoxFuture<'static, Result<String>> {
        unsupported("reading the last commit")
    }

    /// Discard the changes of `paths`: modified and deleted files return to
    /// `HEAD`, added files are unstaged and deleted, untracked files are
    /// deleted.
    fn rollback(&self, paths: &[PathBuf]) -> BoxFuture<'static, Result<()>> {
        let _ = paths;
        unsupported("rollback")
    }

    /// Changelist names, the default first.
    fn changelists(&self) -> Vec<String> {
        vec![DEFAULT_CHANGELIST.to_string()]
    }
    /// Create a changelist (no-op when it exists).
    fn create_changelist(&self, name: &str) -> Result<()> {
        let _ = name;
        anyhow::bail!("changelists are not supported here")
    }
    /// Delete a changelist; its files move to the default one.
    fn delete_changelist(&self, name: &str) -> Result<()> {
        let _ = name;
        anyhow::bail!("changelists are not supported here")
    }
    /// Move files to a changelist (created when missing).
    fn move_to_changelist(&self, paths: &[PathBuf], name: &str) -> Result<()> {
        let _ = (paths, name);
        anyhow::bail!("changelists are not supported here")
    }

    /// A page of the log with filters, newest first, skipping `skip`
    /// commits. The default filters [`VcsService::log`] in memory.
    fn log_filtered(
        &self,
        filter: LogFilter,
        skip: usize,
        limit: usize,
    ) -> BoxFuture<'static, Result<Vec<Commit>>> {
        let all = self.log(skip.saturating_add(limit).saturating_mul(4).max(1_000));
        Box::pin(async move {
            Ok(all
                .await?
                .into_iter()
                .filter(|c| matches_filter(c, &filter))
                .skip(skip)
                .take(limit)
                .collect())
        })
    }

    fn commit_details(&self, id: &str) -> BoxFuture<'static, Result<CommitDetails>> {
        let _ = id;
        unsupported("commit details")
    }

    /// `relative` as changed by commit `id`, against its first parent.
    fn commit_diff(&self, id: &str, relative: &str) -> BoxFuture<'static, Result<FileDiff>> {
        let _ = (id, relative);
        unsupported("commit diffs")
    }

    /// The text of `relative` at revision `id` (`None`: not in it).
    fn file_at(&self, id: &str, relative: &str) -> BoxFuture<'static, Result<Option<String>>> {
        let _ = (id, relative);
        unsupported("reading old revisions")
    }

    /// One entry per line of `text` (the editor's current text): lines
    /// changed since `HEAD` are uncommitted.
    fn blame(&self, path: &Path, text: &str) -> BoxFuture<'static, Result<Vec<BlameLine>>> {
        let _ = (path, text);
        unsupported("annotate")
    }

    /// Commits that changed `path`, newest first (Show History).
    fn file_history(&self, path: &Path, limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>> {
        let _ = (path, limit);
        unsupported("file history")
    }

    fn create_branch(
        &self,
        name: &str,
        start: Option<&str>,
        checkout: bool,
    ) -> BoxFuture<'static, Result<()>> {
        let _ = (name, start, checkout);
        unsupported("creating branches")
    }
    fn delete_branch(&self, name: &str, force: bool) -> BoxFuture<'static, Result<()>> {
        let _ = (name, force);
        unsupported("deleting branches")
    }
    fn rename_branch(&self, old: &str, new: &str) -> BoxFuture<'static, Result<()>> {
        let _ = (old, new);
        unsupported("renaming branches")
    }
    /// Check out a revision (detached `HEAD`).
    fn checkout_revision(&self, id: &str) -> BoxFuture<'static, Result<()>> {
        let _ = id;
        unsupported("checking out revisions")
    }
    fn create_tag(&self, name: &str, id: &str) -> BoxFuture<'static, Result<()>> {
        let _ = (name, id);
        unsupported("tags")
    }

    /// Merge `branch` into the current branch.
    fn merge(&self, branch: &str) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = branch;
        unsupported("merging")
    }
    /// Rebase the current branch onto `onto`.
    fn rebase(&self, onto: &str) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = onto;
        unsupported("rebasing")
    }
    fn cherry_pick(&self, ids: &[String]) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = ids;
        unsupported("cherry-pick")
    }
    fn revert_commits(&self, ids: &[String]) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = ids;
        unsupported("reverting commits")
    }
    /// Reset the current branch to `id`.
    fn reset(&self, id: &str, mode: ResetMode) -> BoxFuture<'static, Result<()>> {
        let _ = (id, mode);
        unsupported("reset")
    }

    fn repository_state(&self) -> BoxFuture<'static, Result<RepositoryState>> {
        Box::pin(async { Ok(RepositoryState::Clean) })
    }
    /// Continue the stopped merge / rebase / cherry-pick / revert after
    /// its conflicts were resolved.
    fn continue_operation(&self) -> BoxFuture<'static, Result<OperationOutcome>> {
        unsupported("continuing an operation")
    }
    fn abort_operation(&self) -> BoxFuture<'static, Result<()>> {
        unsupported("aborting an operation")
    }

    fn remotes(&self) -> BoxFuture<'static, Result<Vec<Remote>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Fetch all remotes (and prune).
    fn fetch(&self) -> BoxFuture<'static, Result<OperationOutcome>> {
        unsupported("fetch")
    }
    /// Update the current branch from its upstream (merge, or rebase when
    /// `rebase`).
    fn pull(&self, rebase: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = rebase;
        unsupported("pull")
    }
    fn push(&self, options: PushOptions) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = options;
        unsupported("push")
    }

    fn stashes(&self) -> BoxFuture<'static, Result<Vec<Stash>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Stash the uncommitted changes.
    fn stash(&self, message: &str, include_untracked: bool) -> BoxFuture<'static, Result<()>> {
        let _ = (message, include_untracked);
        unsupported("stash")
    }
    /// Apply `stash@{index}`; `pop` also drops it.
    fn unstash(&self, index: usize, pop: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = (index, pop);
        unsupported("unstash")
    }
    fn drop_stash(&self, index: usize) -> BoxFuture<'static, Result<()>> {
        let _ = index;
        unsupported("dropping a stash")
    }

    fn shelves(&self) -> BoxFuture<'static, Result<Vec<Shelf>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Save the changes of `paths` to the shelf and roll them back.
    fn shelve(&self, name: &str, paths: &[PathBuf]) -> BoxFuture<'static, Result<Shelf>> {
        let _ = (name, paths);
        unsupported("shelve")
    }
    /// Apply a shelf to the working tree; `remove` deletes it afterwards.
    fn unshelve(&self, id: &str, remove: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        let _ = (id, remove);
        unsupported("unshelve")
    }
    fn delete_shelf(&self, id: &str) -> BoxFuture<'static, Result<()>> {
        let _ = id;
        unsupported("deleting a shelf")
    }
    /// The shelved patch (`diff --git` format), for previewing.
    fn shelf_patch(&self, id: &str) -> BoxFuture<'static, Result<String>> {
        let _ = id;
        unsupported("reading a shelf")
    }
}

/// Whether `commit` passes `filter` (the in-memory filter of
/// [`VcsService::log_filtered`]'s default; `branch` and `path` need the
/// graph and the trees, so they are ignored here).
pub fn matches_filter(commit: &Commit, filter: &LogFilter) -> bool {
    let text = filter.text.trim().to_lowercase();
    if !text.is_empty()
        && !commit.subject.to_lowercase().contains(&text)
        && !commit.body.to_lowercase().contains(&text)
        && !commit.id.starts_with(&text)
    {
        return false;
    }
    let author = filter.author.trim().to_lowercase();
    if !author.is_empty() && !commit.author.to_lowercase().contains(&author) {
        return false;
    }
    if filter.since.is_some_and(|t| commit.timestamp < t)
        || filter.until.is_some_and(|t| commit.timestamp > t)
    {
        return false;
    }
    if let Some(path) = &filter.path {
        let path = path.trim_end_matches('/');
        if !commit.files.is_empty()
            && !commit
                .files
                .iter()
                .any(|f| f == path || f.starts_with(&format!("{path}/")))
        {
            return false;
        }
    }
    true
}

/// Apply the chosen hunks of a change to the base text: the text a partial
/// commit records. `base` is the `HEAD` text, `current` the working copy,
/// `changes` its [`LineChange`]s against `base`, and `include[i]` whether
/// `changes[i]` goes into the commit. Line endings of `current` are kept
/// for included lines.
pub fn apply_line_changes(
    base: &str,
    current: &str,
    changes: &[LineChange],
    include: &[bool],
) -> String {
    let base_lines: Vec<&str> = base.split_inclusive('\n').collect();
    let current_lines: Vec<&str> = current.split_inclusive('\n').collect();
    let mut out = String::with_capacity(base.len().max(current.len()));
    let mut at = 0usize; // next base line to copy
    for (ix, change) in changes.iter().enumerate() {
        let old = change.old_lines.start as usize..change.old_lines.end as usize;
        let old = old.start.min(base_lines.len())..old.end.min(base_lines.len());
        for line in &base_lines[at.min(old.start)..old.start] {
            out.push_str(line);
        }
        if include.get(ix).copied().unwrap_or(false) {
            let new = change.lines.start as usize..change.lines.end as usize;
            let new = new.start.min(current_lines.len())..new.end.min(current_lines.len());
            for line in &current_lines[new] {
                // A line taken from the end of `current` may lack its
                // newline while base lines follow it.
                out.push_str(line);
                if !line.ends_with('\n') && old.end < base_lines.len() {
                    out.push('\n');
                }
            }
        } else {
            for line in &base_lines[old.clone()] {
                out.push_str(line);
            }
        }
        at = old.end;
    }
    for line in &base_lines[at.min(base_lines.len())..] {
        out.push_str(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(lines: Range<u32>, old_lines: Range<u32>) -> LineChange {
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

    #[test]
    fn partial_texts_take_only_the_chosen_hunks() {
        let base = "a\nb\nc\nd\ne\n";
        // b → B (modified), new line after d, e deleted.
        let current = "a\nB\nc\nd\nnew\n";
        let changes = vec![change(1..2, 1..2), change(4..5, 4..5)];
        assert_eq!(
            apply_line_changes(base, current, &changes, &[true, true]),
            current
        );
        assert_eq!(
            apply_line_changes(base, current, &changes, &[false, false]),
            base
        );
        assert_eq!(
            apply_line_changes(base, current, &changes, &[true, false]),
            "a\nB\nc\nd\ne\n"
        );
        assert_eq!(
            apply_line_changes(base, current, &changes, &[false, true]),
            "a\nb\nc\nd\nnew\n"
        );
    }

    #[test]
    fn partial_texts_handle_additions_and_deletions() {
        let base = "one\ntwo\nthree\n";
        let current = "zero\none\nthree\n";
        let changes = vec![change(0..1, 0..0), change(2..2, 1..2)];
        assert_eq!(
            apply_line_changes(base, current, &changes, &[true, false]),
            "zero\none\ntwo\nthree\n"
        );
        assert_eq!(
            apply_line_changes(base, current, &changes, &[false, true]),
            "one\nthree\n"
        );
        // A last line without a newline followed by base lines.
        let current = "one\ntwo\nthree\nfour";
        let changes = vec![change(3..4, 3..3)];
        assert_eq!(
            apply_line_changes(base, current, &changes, &[true]),
            current
        );
    }

    #[test]
    fn the_default_filter_matches_text_author_and_time() {
        let commit = Commit {
            id: "abc123".into(),
            author: "Ada Lovelace".into(),
            timestamp: 100,
            subject: "Fix the parser".into(),
            files: vec!["src/parser.rs".into()],
            ..Default::default()
        };
        let f = |filter: LogFilter| matches_filter(&commit, &filter);
        assert!(f(LogFilter::default()));
        assert!(f(LogFilter {
            text: "PARSER".into(),
            ..Default::default()
        }));
        assert!(f(LogFilter {
            text: "abc".into(),
            ..Default::default()
        }));
        assert!(!f(LogFilter {
            text: "lexer".into(),
            ..Default::default()
        }));
        assert!(f(LogFilter {
            author: "ada".into(),
            ..Default::default()
        }));
        assert!(!f(LogFilter {
            since: Some(101),
            ..Default::default()
        }));
        assert!(f(LogFilter {
            path: Some("src".into()),
            ..Default::default()
        }));
        assert!(!f(LogFilter {
            path: Some("tests".into()),
            ..Default::default()
        }));
    }
}
