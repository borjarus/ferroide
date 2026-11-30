//! Version control on mock data: branches, working-tree changes, a commit
//! graph with merges, diffs against a fictional `HEAD`, and a merge conflict.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{anyhow, bail};
use futures::{FutureExt as _, future::BoxFuture};

use super::{Dice, MOCK_NOW, MockConfig, MockProjectService, diff, lock, mix, simulate};
use crate::{
    BlameLine, Branch, ChangeKind, Commit, CommitDetails, CommitFile, CommitRequest,
    DEFAULT_CHANGELIST, FileChange, FileDiff, LineChange, LogFilter, MergeConflict,
    OperationOutcome, PushOptions, Remote, RepositoryState, ResetMode, Result, Shelf, Stash,
    UNVERSIONED_CHANGELIST, VcsEvent, VcsOperation, VcsService, matches_filter,
};

const CONFLICT_FILE: &str = "src/merge_me.rs";
const OURS_LABEL: &str = "HEAD";
const THEIRS_LABEL: &str = "feature/FERRO-207-jitter";

const CONFLICT_BASE: &str = "use std::time::Duration;

/// How long to wait before the next attempt.
pub fn retry_delay(attempt: u32) -> Duration {
    Duration::from_millis(100 * attempt as u64)
}

/// Attempts before giving up.
pub const MAX_RETRIES: u32 = 3;

/// Whether another attempt is allowed.
pub fn should_retry(attempt: u32) -> bool {
    attempt < MAX_RETRIES
}
";

const CONFLICT_OURS: &str = "use std::time::Duration;

/// How long to wait before the next attempt: exponential backoff.
pub fn retry_delay(attempt: u32) -> Duration {
    Duration::from_millis(100 * 2u64.pow(attempt))
}

/// Attempts before giving up.
pub const MAX_RETRIES: u32 = 5;

/// Whether another attempt is allowed.
pub fn should_retry(attempt: u32) -> bool {
    attempt < MAX_RETRIES
}
";

const CONFLICT_THEIRS: &str = "use std::time::Duration;

/// How long to wait before the next attempt.
pub fn retry_delay(attempt: u32) -> Duration {
    Duration::from_millis(100 * attempt as u64 + jitter(attempt))
}

/// Attempts before giving up.
pub const MAX_RETRIES: u32 = 3;

/// Whether another attempt is allowed.
pub fn should_retry(attempt: u32) -> bool {
    attempt < MAX_RETRIES
}

/// Up to 50 ms of deterministic jitter.
fn jitter(attempt: u32) -> u64 {
    (attempt as u64 * 7919) % 50
}
";

const NOTES: &str = "# Notes

- Ask Grace about the retry policy.
- The web front end needs a dark theme.
";

/// The diff3-style text git leaves in a conflicted file.
pub fn conflict_markers(conflict: &MergeConflict) -> String {
    diff::merge3(
        &conflict.base,
        &conflict.ours,
        &conflict.theirs,
        &conflict.ours_label,
        &conflict.theirs_label,
    )
}

fn demo_conflict(root: &Path) -> MergeConflict {
    MergeConflict {
        path: super::join_rel(root, CONFLICT_FILE),
        relative: CONFLICT_FILE.into(),
        base: CONFLICT_BASE.into(),
        ours: CONFLICT_OURS.into(),
        theirs: CONFLICT_THEIRS.into(),
        ours_label: OURS_LABEL.into(),
        theirs_label: THEIRS_LABEL.into(),
    }
}

/// Files the project mock adds to the demo so the VCS data is consistent:
/// an untracked note and the conflicted file (with markers).
pub(super) fn extra_demo_files(root: &Path) -> Vec<(String, String)> {
    vec![
        ("docs/notes.md".into(), NOTES.into()),
        (CONFLICT_FILE.into(), conflict_markers(&demo_conflict(root))),
    ]
}

/// The initial working-tree changes.
const CHANGES: &[(&str, ChangeKind, &str)] = &[
    ("src/config.rs", ChangeKind::Modified, "Changes"),
    ("src/main.rs", ChangeKind::Modified, "Changes"),
    ("README.md", ChangeKind::Modified, "Changes"),
    ("web/src/app.ts", ChangeKind::Added, "Changes"),
    (CONFLICT_FILE, ChangeKind::Conflicted, "Changes"),
    ("docs/notes.md", ChangeKind::Untracked, "Unversioned Files"),
];

/// A believable `HEAD` version of a modified file: one line the working
/// copy added is missing, one line differs and one line the working copy
/// deleted is still there.
fn head_version(text: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let n = lines.len();
    if n < 6 {
        return lines.join("\n") + "\n";
    }
    // Deleted in the working copy: an extra line in HEAD.
    let at = n * 3 / 4;
    let indent: String = lines[at]
        .chars()
        .take_while(|c| c.is_whitespace())
        .collect();
    lines.insert(at, format!("{indent}// Removed in the working copy."));
    // Modified: the first non-blank line after a quarter.
    if let Some(ix) = (n / 4..n).find(|&i| !lines[i].trim().is_empty()) {
        lines[ix] = lines[ix].replacen("    ", "  ", 1);
        if !lines[ix].contains("  ") {
            lines[ix].push_str(" // old");
        }
    }
    // Added in the working copy: missing in HEAD.
    lines.remove(n / 2);
    lines.join("\n") + "\n"
}

/// A shelved change: its metadata and the shelved texts by relative path.
struct MockShelf {
    shelf: Shelf,
    files: Vec<(String, String)>,
    patch: String,
}

pub struct MockVcsService {
    current: Mutex<String>,
    branches: Mutex<Vec<Branch>>,
    config: MockConfig,
    dice: Dice,
    project: Arc<MockProjectService>,
    /// `HEAD` text of tracked demo files, by relative path.
    head: HashMap<String, String>,
    changes: Mutex<Vec<FileChange>>,
    commits: Mutex<Vec<Commit>>,
    /// Merged text of files whose conflicts were resolved, by relative path.
    resolved: Mutex<HashMap<String, String>>,
    /// Changelist names; the default first.
    changelists: Mutex<Vec<String>>,
    stashes: Mutex<Vec<Stash>>,
    shelves: Mutex<Vec<MockShelf>>,
    state: Mutex<RepositoryState>,
    events: (
        async_channel::Sender<VcsEvent>,
        async_channel::Receiver<VcsEvent>,
    ),
}

impl MockVcsService {
    pub fn new(config: MockConfig, project: Arc<MockProjectService>) -> Self {
        let local = |name: &str, ahead, behind| Branch {
            name: name.into(),
            is_remote: false,
            ahead,
            behind,
            ..Default::default()
        };
        let remote = |name: &str| Branch {
            name: name.into(),
            is_remote: true,
            ahead: 0,
            behind: 0,
            ..Default::default()
        };

        let mut head = HashMap::new();
        for (path, text) in project.demo_files() {
            let Some(rel) = project.relative(&path) else {
                continue;
            };
            let kind = CHANGES.iter().find(|(r, ..)| *r == rel).map(|(_, k, _)| *k);
            match kind {
                Some(ChangeKind::Modified) => {
                    head.insert(rel, head_version(&text));
                }
                Some(ChangeKind::Added) => {
                    head.insert(rel, String::new());
                }
                Some(ChangeKind::Conflicted) => {
                    head.insert(rel, CONFLICT_OURS.to_string());
                }
                Some(_) => {}
                None => {
                    head.insert(rel, text);
                }
            }
        }
        let changes = CHANGES
            .iter()
            .map(|(rel, kind, list)| FileChange {
                path: project.absolute(rel),
                relative: rel.to_string(),
                kind: *kind,
                changelist: list.to_string(),
                old_relative: None,
            })
            .collect();

        Self {
            current: Mutex::new("main".into()),
            branches: Mutex::new(vec![
                local("main", 0, 2),
                local("develop", 3, 0),
                local("feature/FERRO-101-dock-layout", 5, 1),
                local("feature/FERRO-207-jitter", 2, 4),
                local("fix/crash-on-empty-workspace", 1, 0),
                remote("origin/main"),
                remote("origin/develop"),
                remote("origin/release/1.0"),
            ]),
            dice: Dice::new(config.seed ^ 0xbeef),
            commits: Mutex::new(build_log(config.seed)),
            config,
            project,
            head,
            changes: Mutex::new(changes),
            resolved: Mutex::new(HashMap::new()),
            changelists: Mutex::new(vec![
                DEFAULT_CHANGELIST.to_string(),
                UNVERSIONED_CHANGELIST.to_string(),
            ]),
            stashes: Mutex::new(vec![Stash {
                index: 0,
                message: "WIP on develop: try a smaller dock".into(),
                branch: "develop".into(),
                timestamp: MOCK_NOW - 3 * 86_400,
            }]),
            shelves: Mutex::new(Vec::new()),
            state: Mutex::new(RepositoryState::Clean),
            events: async_channel::unbounded(),
        }
    }

    fn changed(&self) {
        let _ = self.events.0.try_send(VcsEvent::Changed);
    }

    fn head_text(&self, rel: &str) -> Option<String> {
        self.head.get(rel).cloned()
    }

    fn find_commit(&self, id: &str) -> Result<Commit> {
        lock(&self.commits)
            .iter()
            .find(|c| c.id.starts_with(id))
            .cloned()
            .ok_or_else(|| anyhow!("no commit {id}"))
    }

    fn should_fail(&self) -> bool {
        self.config.failure_rate > 0.0 && self.dice.roll() < self.config.failure_rate
    }

    fn diff_now(&self, path: &Path) -> Result<FileDiff> {
        let rel = self
            .project
            .relative(path)
            .ok_or_else(|| anyhow!("{} is outside the repository", path.display()))?;
        let resolved = lock(&self.resolved).get(&rel).cloned();
        let new_text = resolved
            .or_else(|| self.project.file_text(path))
            .ok_or_else(|| anyhow!("no such file: {rel}"))?;
        let old_text = self.head.get(&rel).cloned().unwrap_or_default();
        Ok(FileDiff {
            patch: diff::unified_patch(&rel, &old_text, &new_text),
            relative: rel,
            old_text,
            new_text,
        })
    }

    /// Write `text` through the project mock (rollback, shelve).
    fn project_write(&self, path: &Path, text: String) -> BoxFuture<'static, Result<()>> {
        crate::ProjectService::write_file(&*self.project, path, text.into_bytes())
    }

    /// A commit on the current branch without touching the changes.
    fn record_commit(&self, message: &str, files: Vec<String>) -> String {
        let mut commits = lock(&self.commits);
        let parent = commits
            .iter()
            .find(|c| c.refs.iter().any(|r| r.starts_with("HEAD -> ")))
            .map(|c| c.id.clone());
        let head_ref = format!("HEAD -> {}", lock(&self.current));
        for c in commits.iter_mut() {
            c.refs.retain(|r| !r.starts_with("HEAD -> "));
        }
        let id = hash(mix(self.config.seed ^ 0xfeed ^ commits.len() as u64));
        let mut lines = message.trim().lines();
        commits.insert(
            0,
            Commit {
                id: id.clone(),
                parents: parent.into_iter().collect(),
                author: "You".into(),
                timestamp: MOCK_NOW,
                subject: lines.next().unwrap_or_default().to_string(),
                body: lines.collect::<Vec<_>>().join("\n").trim().to_string(),
                refs: vec![head_ref],
                files,
            },
        );
        id
    }

    fn progress(&self, operation: VcsOperation) {
        let _ = self.events.0.try_send(VcsEvent::Progress {
            operation,
            message: String::new(),
            fraction: None,
            done: true,
        });
    }

    fn is_selected(paths: &[PathBuf], path: &Path) -> bool {
        paths.iter().any(|p| super::norm(p) == super::norm(path))
    }

    fn commit_now(&self, message: &str, paths: &[PathBuf]) -> Result<String> {
        if message.trim().is_empty() {
            bail!("the commit message is empty");
        }
        if paths.is_empty() {
            bail!("no files selected to commit");
        }
        let mut changes = lock(&self.changes);
        let selected: Vec<FileChange> = changes
            .iter()
            .filter(|c| paths.iter().any(|p| super::norm(p) == super::norm(&c.path)))
            .cloned()
            .collect();
        if selected.is_empty() {
            bail!("none of the selected files has changes");
        }
        if let Some(c) = selected.iter().find(|c| c.kind == ChangeKind::Conflicted) {
            bail!("{} still has merge conflicts", c.relative);
        }
        changes.retain(|c| !selected.contains(c));

        let mut commits = lock(&self.commits);
        let parent = commits
            .iter()
            .find(|c| c.refs.iter().any(|r| r == "HEAD -> main"))
            .map(|c| c.id.clone());
        for c in commits.iter_mut() {
            c.refs.retain(|r| r != "HEAD -> main");
        }
        let n = commits.len() as u64;
        let id = hash(mix(self.config.seed ^ 0xc0ffee ^ n));
        let mut lines = message.trim().lines();
        commits.insert(
            0,
            Commit {
                id: id.clone(),
                parents: parent.into_iter().collect(),
                author: "You".into(),
                timestamp: MOCK_NOW,
                subject: lines.next().unwrap_or_default().to_string(),
                body: lines.collect::<Vec<_>>().join("\n").trim().to_string(),
                refs: vec!["HEAD -> main".into()],
                files: selected.iter().map(|c| c.relative.clone()).collect(),
            },
        );
        drop(commits);
        self.changed();
        Ok(id)
    }

    fn answer<T: Send + 'static>(
        &self,
        result: Result<T>,
        fail: bool,
        latency_factor: u32,
        what: &'static str,
    ) -> BoxFuture<'static, Result<T>> {
        let latency = self.config.latency * latency_factor;
        async move {
            simulate(latency, fail, what).await?;
            result
        }
        .boxed()
    }
}

impl VcsService for MockVcsService {
    fn current_branch(&self) -> BoxFuture<'static, Result<Branch>> {
        let name = lock(&self.current).clone();
        let branch = lock(&self.branches)
            .iter()
            .find(|b| b.name == name)
            .cloned()
            .ok_or_else(|| anyhow!("branch {name} vanished"));
        self.answer(branch, false, 1, "")
    }

    fn branches(&self) -> BoxFuture<'static, Result<Vec<Branch>>> {
        let fail = self.should_fail();
        let branches = lock(&self.branches).clone();
        self.answer(Ok(branches), fail, 1, "listing branches")
    }

    fn checkout(&self, name: &str) -> BoxFuture<'static, Result<()>> {
        // A remote branch checks out a local tracking branch.
        let local = name
            .strip_prefix("origin/")
            .filter(|_| {
                lock(&self.branches)
                    .iter()
                    .any(|b| b.name == name && b.is_remote)
            })
            .map(str::to_string);
        if let Some(local) = &local {
            let mut branches = lock(&self.branches);
            if !branches.iter().any(|b| &b.name == local) {
                branches.push(Branch {
                    name: local.clone(),
                    upstream: Some(name.to_string()),
                    ..Default::default()
                });
            }
        }
        let name = local.as_deref().unwrap_or(name);
        let exists = lock(&self.branches)
            .iter()
            .any(|b| b.name == name && !b.is_remote);
        if exists {
            *lock(&self.current) = name.to_string();
            self.changed();
        }
        let result = if exists {
            Ok(())
        } else {
            Err(anyhow!("no local branch {name}"))
        };
        self.answer(result, false, 3, "")
    }

    fn changes(&self) -> BoxFuture<'static, Result<Vec<FileChange>>> {
        let fail = self.should_fail();
        self.answer(
            Ok(lock(&self.changes).clone()),
            fail,
            1,
            "reading git status",
        )
    }

    fn log(&self, limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>> {
        let fail = self.should_fail();
        let commits = lock(&self.commits).iter().take(limit).cloned().collect();
        self.answer(Ok(commits), fail, 2, "reading the log")
    }

    fn diff(&self, path: &Path) -> BoxFuture<'static, Result<FileDiff>> {
        let fail = self.should_fail();
        let result = self.diff_now(path);
        self.answer(result, fail, 1, "computing a diff")
    }

    fn line_changes(&self, path: &Path, text: &str) -> Vec<LineChange> {
        match self
            .project
            .relative(path)
            .and_then(|rel| self.head.get(&rel))
        {
            Some(head) => diff::line_changes(head, text),
            None => Vec::new(),
        }
    }

    fn conflicts(&self) -> BoxFuture<'static, Result<Vec<MergeConflict>>> {
        let unresolved = lock(&self.changes)
            .iter()
            .any(|c| c.kind == ChangeKind::Conflicted);
        let conflicts = if unresolved {
            vec![demo_conflict(self.project.root())]
        } else {
            Vec::new()
        };
        self.answer(Ok(conflicts), false, 1, "")
    }

    fn resolve_conflict(&self, path: &Path, text: &str) -> BoxFuture<'static, Result<()>> {
        let mut changes = lock(&self.changes);
        let result = match changes
            .iter_mut()
            .find(|c| super::norm(&c.path) == super::norm(path) && c.kind == ChangeKind::Conflicted)
        {
            Some(change) if !text.contains("<<<<<<<") => {
                change.kind = ChangeKind::Modified;
                lock(&self.resolved).insert(change.relative.clone(), text.to_string());
                let _ = self.events.0.try_send(VcsEvent::Changed);
                Ok(())
            }
            Some(_) => Err(anyhow!("the merged text still has conflict markers")),
            None => Err(anyhow!("{} has no conflicts", path.display())),
        };
        self.answer(result, false, 1, "")
    }

    fn commit(&self, message: &str, paths: &[PathBuf]) -> BoxFuture<'static, Result<String>> {
        let fail = self.should_fail();
        let result = self.commit_now(message, paths);
        self.answer(result, fail, 4, "committing")
    }

    fn clone_repository(&self, url: &str, directory: &Path) -> BoxFuture<'static, Result<PathBuf>> {
        let fail = self.should_fail();
        let url = url.trim();
        let looks_like_git = ["https://", "http://", "ssh://", "git://", "file://", "git@"]
            .iter()
            .any(|p| url.starts_with(p));
        let name = url
            .trim_end_matches('/')
            .rsplit(['/', ':'])
            .next()
            .unwrap_or_default()
            .trim_end_matches(".git")
            .to_string();
        let result = if !looks_like_git {
            Err(anyhow!("{url} is not a git repository URL"))
        } else if name.is_empty() {
            Err(anyhow!("cannot tell the repository name from {url}"))
        } else {
            Ok(directory.join(name))
        };
        self.answer(result, fail, 20, "cloning")
    }

    // --- Stage 9 -----------------------------------------------------------

    fn repository_root(&self) -> Option<PathBuf> {
        Some(self.project.root().to_path_buf())
    }

    fn subscribe(&self) -> Option<async_channel::Receiver<VcsEvent>> {
        Some(self.events.1.clone())
    }

    fn base_text(&self, path: &Path) -> BoxFuture<'static, Result<Option<String>>> {
        let text = self
            .project
            .relative(path)
            .and_then(|rel| self.head_text(&rel))
            .filter(|t| !t.is_empty());
        self.answer(Ok(text), false, 1, "")
    }

    fn commit_with(&self, request: CommitRequest) -> BoxFuture<'static, Result<String>> {
        let fail = self.should_fail();
        let partial: Vec<PathBuf> = request.partial.iter().map(|p| p.path.clone()).collect();
        let all: Vec<PathBuf> = request
            .paths
            .iter()
            .cloned()
            .chain(partial.clone())
            .collect();
        let result = if request.amend {
            let mut commits = lock(&self.commits);
            match commits.first_mut() {
                Some(_) if request.message.trim().is_empty() => {
                    Err(anyhow!("the commit message is empty"))
                }
                Some(top) => {
                    let mut lines = request.message.trim().lines();
                    top.subject = lines.next().unwrap_or_default().to_string();
                    top.body = lines.collect::<Vec<_>>().join("\n").trim().to_string();
                    let id = top.id.clone();
                    drop(commits);
                    lock(&self.changes).retain(|c| !Self::is_selected(&request.paths, &c.path));
                    self.changed();
                    Ok(id)
                }
                None => Err(anyhow!("there is no commit to amend")),
            }
        } else {
            // Partially committed files keep a modified working copy.
            let kept: Vec<FileChange> = lock(&self.changes)
                .iter()
                .filter(|c| Self::is_selected(&partial, &c.path))
                .cloned()
                .collect();
            let result = self.commit_now(&request.message, &all);
            if result.is_ok() {
                lock(&self.changes).extend(kept);
                self.changed();
            }
            result
        };
        self.answer(result, fail, 4, "committing")
    }

    fn last_commit_message(&self) -> BoxFuture<'static, Result<String>> {
        let message = lock(&self.commits)
            .first()
            .map(|c| {
                if c.body.is_empty() {
                    c.subject.clone()
                } else {
                    format!("{}\n\n{}", c.subject, c.body)
                }
            })
            .ok_or_else(|| anyhow!("there are no commits"));
        self.answer(message, false, 1, "")
    }

    fn rollback(&self, paths: &[PathBuf]) -> BoxFuture<'static, Result<()>> {
        let mut writes = Vec::new();
        lock(&self.changes).retain(|c| {
            let selected = Self::is_selected(paths, &c.path);
            if selected && let Some(text) = self.head.get(&c.relative) {
                writes.push(self.project_write(&c.path, text.clone()));
            }
            !selected
        });
        self.changed();
        let latency = self.config.latency;
        async move {
            simulate(latency, false, "").await?;
            for write in writes {
                write.await?;
            }
            Ok(())
        }
        .boxed()
    }

    fn changelists(&self) -> Vec<String> {
        lock(&self.changelists).clone()
    }

    fn create_changelist(&self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("the changelist name is empty");
        }
        let mut lists = lock(&self.changelists);
        if !lists.iter().any(|l| l == name) {
            lists.push(name.to_string());
        }
        Ok(())
    }

    fn delete_changelist(&self, name: &str) -> Result<()> {
        if name == DEFAULT_CHANGELIST || name == UNVERSIONED_CHANGELIST {
            bail!("{name} cannot be deleted");
        }
        lock(&self.changelists).retain(|l| l != name);
        for change in lock(&self.changes).iter_mut() {
            if change.changelist == name {
                change.changelist = DEFAULT_CHANGELIST.to_string();
            }
        }
        self.changed();
        Ok(())
    }

    fn move_to_changelist(&self, paths: &[PathBuf], name: &str) -> Result<()> {
        self.create_changelist(name)?;
        for change in lock(&self.changes).iter_mut() {
            if change.kind != ChangeKind::Untracked && Self::is_selected(paths, &change.path) {
                change.changelist = name.trim().to_string();
            }
        }
        self.changed();
        Ok(())
    }

    fn log_filtered(
        &self,
        filter: LogFilter,
        skip: usize,
        limit: usize,
    ) -> BoxFuture<'static, Result<Vec<Commit>>> {
        let fail = self.should_fail();
        let commits = lock(&self.commits).clone();
        // Branch filter: commits reachable from the branch's tip.
        let reachable = filter.branch.as_ref().map(|branch| {
            let tip = commits.iter().find(|c| {
                c.refs
                    .iter()
                    .any(|r| r == branch || r.strip_prefix("HEAD -> ") == Some(branch))
            });
            let mut seen = std::collections::HashSet::new();
            let mut stack: Vec<String> = tip.map(|c| c.id.clone()).into_iter().collect();
            while let Some(id) = stack.pop() {
                if seen.insert(id.clone())
                    && let Some(c) = commits.iter().find(|c| c.id == id)
                {
                    stack.extend(c.parents.iter().cloned());
                }
            }
            seen
        });
        let page = commits
            .into_iter()
            .filter(|c| reachable.as_ref().is_none_or(|r| r.contains(&c.id)))
            .filter(|c| matches_filter(c, &filter))
            .skip(skip)
            .take(limit)
            .collect();
        self.answer(Ok(page), fail, 2, "reading the log")
    }

    fn commit_details(&self, id: &str) -> BoxFuture<'static, Result<CommitDetails>> {
        let result = self.find_commit(id).map(|commit| CommitDetails {
            author_email: format!(
                "{}@example.com",
                commit.author.to_lowercase().replace(' ', ".")
            ),
            committer: commit.author.clone(),
            committer_timestamp: commit.timestamp,
            files: commit
                .files
                .iter()
                .map(|f| CommitFile {
                    relative: f.clone(),
                    kind: ChangeKind::Modified,
                    old_relative: None,
                })
                .collect(),
            branches: commit
                .refs
                .iter()
                .filter(|r| !r.starts_with("tag: "))
                .map(|r| r.trim_start_matches("HEAD -> ").to_string())
                .collect(),
            commit,
        });
        self.answer(result, false, 1, "")
    }

    fn commit_diff(&self, id: &str, relative: &str) -> BoxFuture<'static, Result<FileDiff>> {
        let result = self.find_commit(id).and_then(|commit| {
            if !commit.files.iter().any(|f| f == relative) {
                bail!("{relative} is not changed by {}", &commit.id[..8]);
            }
            let new_text = self
                .head_text(relative)
                .or_else(|| self.project.file_text(&self.project.absolute(relative)))
                .unwrap_or_default();
            let old_text = head_version(&new_text);
            Ok(FileDiff {
                patch: diff::unified_patch(relative, &old_text, &new_text),
                relative: relative.to_string(),
                old_text,
                new_text,
            })
        });
        self.answer(result, false, 1, "")
    }

    fn file_at(&self, id: &str, relative: &str) -> BoxFuture<'static, Result<Option<String>>> {
        let result = self.find_commit(id).map(|_| self.head_text(relative));
        self.answer(result, false, 1, "")
    }

    fn blame(&self, path: &Path, text: &str) -> BoxFuture<'static, Result<Vec<BlameLine>>> {
        let fail = self.should_fail();
        let result = self
            .project
            .relative(path)
            .ok_or_else(|| anyhow!("{} is outside the repository", path.display()))
            .map(|rel| {
                let commits = lock(&self.commits);
                let mut touching: Vec<&Commit> =
                    commits.iter().filter(|c| c.files.contains(&rel)).collect();
                if touching.is_empty() {
                    touching = commits.iter().rev().take(1).collect();
                }
                let changed: Vec<std::ops::Range<u32>> = match self.head.get(&rel) {
                    Some(head) => diff::line_changes(head, text)
                        .into_iter()
                        .map(|c| c.lines)
                        .collect(),
                    // Not in HEAD: every line is uncommitted.
                    None => std::iter::once(0..u32::MAX).collect(),
                };
                (0..text.lines().count().max(1) as u32)
                    .map(|line| {
                        if changed.iter().any(|r| r.contains(&line)) || touching.is_empty() {
                            return BlameLine {
                                commit: "0".repeat(40),
                                author: "You".into(),
                                timestamp: MOCK_NOW,
                                subject: String::new(),
                                original_line: line,
                            };
                        }
                        // Runs of lines from the same commit, as real blame.
                        let pick =
                            mix(self.config.seed ^ u64::from(line / 6)) as usize % touching.len();
                        let c = touching[pick];
                        BlameLine {
                            commit: c.id.clone(),
                            author: c.author.clone(),
                            timestamp: c.timestamp,
                            subject: c.subject.clone(),
                            original_line: line,
                        }
                    })
                    .collect()
            });
        self.answer(result, fail, 2, "annotating")
    }

    fn file_history(&self, path: &Path, limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>> {
        let result = self
            .project
            .relative(path)
            .ok_or_else(|| anyhow!("{} is outside the repository", path.display()))
            .map(|rel| {
                lock(&self.commits)
                    .iter()
                    .filter(|c| c.files.contains(&rel))
                    .take(limit)
                    .cloned()
                    .collect()
            });
        self.answer(result, false, 1, "")
    }

    fn create_branch(
        &self,
        name: &str,
        start: Option<&str>,
        checkout: bool,
    ) -> BoxFuture<'static, Result<()>> {
        let name = name.trim().to_string();
        let result = (|| {
            if name.is_empty() || name.contains(' ') || name.contains("..") {
                bail!("'{name}' is not a valid branch name");
            }
            let mut branches = lock(&self.branches);
            if branches.iter().any(|b| b.name == name) {
                bail!("a branch named '{name}' already exists");
            }
            branches.push(Branch {
                name: name.clone(),
                target: start.map(str::to_string).unwrap_or_default(),
                ..Default::default()
            });
            drop(branches);
            if checkout {
                *lock(&self.current) = name.clone();
            }
            self.changed();
            Ok(())
        })();
        self.answer(result, false, 1, "")
    }

    fn delete_branch(&self, name: &str, force: bool) -> BoxFuture<'static, Result<()>> {
        let result = (|| {
            if *lock(&self.current) == name {
                bail!("cannot delete the current branch {name}");
            }
            let mut branches = lock(&self.branches);
            let Some(ix) = branches.iter().position(|b| b.name == name && !b.is_remote) else {
                bail!("no local branch {name}");
            };
            if branches[ix].ahead > 0 && !force {
                bail!("the branch '{name}' is not fully merged");
            }
            branches.remove(ix);
            drop(branches);
            self.changed();
            Ok(())
        })();
        self.answer(result, false, 1, "")
    }

    fn rename_branch(&self, old: &str, new: &str) -> BoxFuture<'static, Result<()>> {
        let result = (|| {
            let mut branches = lock(&self.branches);
            if branches.iter().any(|b| b.name == new) {
                bail!("a branch named '{new}' already exists");
            }
            let branch = branches
                .iter_mut()
                .find(|b| b.name == old && !b.is_remote)
                .ok_or_else(|| anyhow!("no local branch {old}"))?;
            branch.name = new.to_string();
            drop(branches);
            let mut current = lock(&self.current);
            if *current == old {
                *current = new.to_string();
            }
            drop(current);
            self.changed();
            Ok(())
        })();
        self.answer(result, false, 1, "")
    }

    fn checkout_revision(&self, id: &str) -> BoxFuture<'static, Result<()>> {
        let result = self.find_commit(id).map(|c| {
            let short = c.id[..8].to_string();
            *lock(&self.current) = short.clone();
            let mut branches = lock(&self.branches);
            if !branches.iter().any(|b| b.name == short) {
                branches.push(Branch {
                    name: short,
                    target: c.id.clone(),
                    ..Default::default()
                });
            }
            drop(branches);
            self.changed();
        });
        self.answer(result, false, 2, "")
    }

    fn create_tag(&self, name: &str, id: &str) -> BoxFuture<'static, Result<()>> {
        let result = (|| {
            let mut commits = lock(&self.commits);
            let tag = format!("tag: {name}");
            if commits.iter().any(|c| c.refs.contains(&tag)) {
                bail!("the tag '{name}' already exists");
            }
            let commit = commits
                .iter_mut()
                .find(|c| c.id.starts_with(id))
                .ok_or_else(|| anyhow!("no commit {id}"))?;
            commit.refs.push(tag);
            drop(commits);
            self.changed();
            Ok(())
        })();
        self.answer(result, false, 1, "")
    }

    fn merge(&self, branch: &str) -> BoxFuture<'static, Result<OperationOutcome>> {
        let current = lock(&self.current).clone();
        let result = if branch == current {
            Err(anyhow!("cannot merge {branch} into itself"))
        } else if branch == THEIRS_LABEL {
            // The demo conflict.
            *lock(&self.state) = RepositoryState::Merging;
            self.changed();
            Ok(OperationOutcome {
                summary: format!("Merging {branch} into {current} stopped with conflicts"),
                conflicts: true,
            })
        } else {
            self.changed();
            Ok(OperationOutcome::done(format!(
                "Merged {branch} into {current}"
            )))
        };
        self.answer(result, false, 4, "")
    }

    fn rebase(&self, onto: &str) -> BoxFuture<'static, Result<OperationOutcome>> {
        let current = lock(&self.current).clone();
        let result = if onto == current {
            Err(anyhow!("cannot rebase {onto} onto itself"))
        } else {
            self.changed();
            Ok(OperationOutcome::done(format!(
                "Rebased {current} onto {onto}"
            )))
        };
        self.answer(result, false, 4, "")
    }

    fn cherry_pick(&self, ids: &[String]) -> BoxFuture<'static, Result<OperationOutcome>> {
        let result = ids
            .iter()
            .map(|id| self.find_commit(id))
            .collect::<Result<Vec<Commit>>>()
            .map(|picked| {
                for c in &picked {
                    self.record_commit(
                        &format!("{}\n\n(cherry picked from commit {})", c.subject, c.id),
                        c.files.clone(),
                    );
                }
                self.changed();
                OperationOutcome::done(format!("Cherry-picked {} commit(s)", picked.len()))
            });
        self.answer(result, false, 3, "")
    }

    fn revert_commits(&self, ids: &[String]) -> BoxFuture<'static, Result<OperationOutcome>> {
        let result = ids
            .iter()
            .map(|id| self.find_commit(id))
            .collect::<Result<Vec<Commit>>>()
            .map(|reverted| {
                for c in &reverted {
                    self.record_commit(&format!("Revert \"{}\"", c.subject), c.files.clone());
                }
                self.changed();
                OperationOutcome::done(format!("Reverted {} commit(s)", reverted.len()))
            });
        self.answer(result, false, 3, "")
    }

    fn reset(&self, id: &str, mode: ResetMode) -> BoxFuture<'static, Result<()>> {
        let result = self.find_commit(id).map(|target| {
            let mut commits = lock(&self.commits);
            if let Some(head) = commits
                .iter()
                .position(|c| c.refs.iter().any(|r| r.starts_with("HEAD -> ")))
            {
                let refs: Vec<String> = commits[head]
                    .refs
                    .iter()
                    .filter(|r| r.starts_with("HEAD -> "))
                    .cloned()
                    .collect();
                commits[head].refs.retain(|r| !r.starts_with("HEAD -> "));
                if let Some(t) = commits.iter_mut().find(|c| c.id == target.id) {
                    t.refs.splice(0..0, refs);
                }
            }
            drop(commits);
            if mode == ResetMode::Hard {
                lock(&self.changes).retain(|c| c.kind == ChangeKind::Untracked);
            }
            self.changed();
        });
        self.answer(result, false, 2, "")
    }

    fn repository_state(&self) -> BoxFuture<'static, Result<RepositoryState>> {
        let state = *lock(&self.state);
        self.answer(Ok(state), false, 1, "")
    }

    fn continue_operation(&self) -> BoxFuture<'static, Result<OperationOutcome>> {
        let unresolved = lock(&self.changes)
            .iter()
            .any(|c| c.kind == ChangeKind::Conflicted);
        let mut state = lock(&self.state);
        let result = match *state {
            RepositoryState::Clean => Err(anyhow!("no operation is in progress")),
            _ if unresolved => Err(anyhow!("resolve all conflicts first")),
            _ => {
                *state = RepositoryState::Clean;
                Ok(OperationOutcome::done("Merge completed"))
            }
        };
        drop(state);
        self.changed();
        self.answer(result, false, 2, "")
    }

    fn abort_operation(&self) -> BoxFuture<'static, Result<()>> {
        let mut state = lock(&self.state);
        let result = if *state == RepositoryState::Clean {
            Err(anyhow!("no operation is in progress"))
        } else {
            *state = RepositoryState::Clean;
            Ok(())
        };
        drop(state);
        self.changed();
        self.answer(result, false, 2, "")
    }

    fn remotes(&self) -> BoxFuture<'static, Result<Vec<Remote>>> {
        let remotes = vec![Remote {
            name: "origin".into(),
            url: "https://github.com/ferroide/demo.git".into(),
        }];
        self.answer(Ok(remotes), false, 1, "")
    }

    fn fetch(&self) -> BoxFuture<'static, Result<OperationOutcome>> {
        let fail = self.should_fail();
        self.progress(VcsOperation::Fetch);
        let outcome = OperationOutcome::done("Fetched from origin");
        self.answer(Ok(outcome), fail, 10, "fetching")
    }

    fn pull(&self, rebase: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        let fail = self.should_fail();
        let current = lock(&self.current).clone();
        let summary = match lock(&self.branches).iter_mut().find(|b| b.name == current) {
            Some(b) if b.behind > 0 => {
                let n = std::mem::take(&mut b.behind);
                let how = if rebase { "Rebased onto" } else { "Merged" };
                format!("{how} {n} commit(s) from origin/{current}")
            }
            _ => "Already up to date".to_string(),
        };
        self.progress(VcsOperation::Pull);
        self.changed();
        self.answer(Ok(OperationOutcome::done(summary)), fail, 10, "pulling")
    }

    fn push(&self, options: PushOptions) -> BoxFuture<'static, Result<OperationOutcome>> {
        let fail = self.should_fail();
        let current = lock(&self.current).clone();
        let result = match lock(&self.branches)
            .iter_mut()
            .find(|b| b.name == current && !b.is_remote)
        {
            Some(b) if b.behind > 0 && !options.force => Err(anyhow!(
                "push to origin/{current} was rejected: the remote has {} new commit(s); pull first",
                b.behind
            )),
            Some(b) => {
                let n = std::mem::take(&mut b.ahead);
                b.behind = 0;
                if b.upstream.is_none() {
                    let remote = options.remote.clone().unwrap_or_else(|| "origin".into());
                    b.upstream = Some(format!("{remote}/{current}"));
                }
                Ok(OperationOutcome::done(format!(
                    "Pushed {n} commit(s) to origin/{current}"
                )))
            }
            None => Err(anyhow!("HEAD is detached; check out a branch to push")),
        };
        self.progress(VcsOperation::Push);
        self.changed();
        self.answer(result, fail, 10, "pushing")
    }

    fn stashes(&self) -> BoxFuture<'static, Result<Vec<Stash>>> {
        let stashes = lock(&self.stashes).clone();
        self.answer(Ok(stashes), false, 1, "")
    }

    fn stash(&self, message: &str, include_untracked: bool) -> BoxFuture<'static, Result<()>> {
        let result = (|| {
            let mut changes = lock(&self.changes);
            let before = changes.len();
            changes.retain(|c| {
                c.kind == ChangeKind::Conflicted
                    || (c.kind == ChangeKind::Untracked && !include_untracked)
            });
            if changes.len() == before {
                bail!("there are no local changes to stash");
            }
            drop(changes);
            let branch = lock(&self.current).clone();
            let message = if message.trim().is_empty() {
                format!("WIP on {branch}")
            } else {
                format!("On {branch}: {}", message.trim())
            };
            let mut stashes = lock(&self.stashes);
            stashes.insert(
                0,
                Stash {
                    index: 0,
                    message,
                    branch,
                    timestamp: MOCK_NOW,
                },
            );
            renumber(&mut stashes);
            drop(stashes);
            self.changed();
            Ok(())
        })();
        self.answer(result, false, 2, "")
    }

    fn unstash(&self, index: usize, pop: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        let result = (|| {
            let mut stashes = lock(&self.stashes);
            if index >= stashes.len() {
                bail!("no stash@{{{index}}}");
            }
            let message = stashes[index].message.clone();
            if pop {
                stashes.remove(index);
                renumber(&mut stashes);
            }
            drop(stashes);
            self.changed();
            Ok(OperationOutcome::done(format!("Applied '{message}'")))
        })();
        self.answer(result, false, 2, "")
    }

    fn drop_stash(&self, index: usize) -> BoxFuture<'static, Result<()>> {
        let result = (|| {
            let mut stashes = lock(&self.stashes);
            if index >= stashes.len() {
                bail!("no stash@{{{index}}}");
            }
            stashes.remove(index);
            renumber(&mut stashes);
            drop(stashes);
            self.changed();
            Ok(())
        })();
        self.answer(result, false, 1, "")
    }

    fn shelves(&self) -> BoxFuture<'static, Result<Vec<Shelf>>> {
        let shelves = lock(&self.shelves)
            .iter()
            .map(|s| s.shelf.clone())
            .collect();
        self.answer(Ok(shelves), false, 1, "")
    }

    fn shelve(&self, name: &str, paths: &[PathBuf]) -> BoxFuture<'static, Result<Shelf>> {
        let mut writes = Vec::new();
        let result = (|| {
            let name = name.trim();
            if name.is_empty() {
                bail!("the shelf name is empty");
            }
            let mut files = Vec::new();
            let mut patch = String::new();
            lock(&self.changes).retain(|c| {
                let selected =
                    Self::is_selected(paths, &c.path) && c.kind != ChangeKind::Conflicted;
                if selected {
                    let text = self.project.file_text(&c.path).unwrap_or_default();
                    let head = self.head.get(&c.relative).cloned().unwrap_or_default();
                    patch.push_str(&diff::unified_patch(&c.relative, &head, &text));
                    files.push((c.relative.clone(), text));
                    if self.head.contains_key(&c.relative) {
                        writes.push(self.project_write(&c.path, head));
                    }
                }
                !selected
            });
            if files.is_empty() {
                bail!("none of the selected files has changes to shelve");
            }
            let mut shelves = lock(&self.shelves);
            let shelf = Shelf {
                id: format!("shelf-{}", shelves.len() + 1),
                name: name.to_string(),
                timestamp: MOCK_NOW,
                files: files.iter().map(|(rel, _)| rel.clone()).collect(),
            };
            shelves.push(MockShelf {
                shelf: shelf.clone(),
                files,
                patch,
            });
            drop(shelves);
            self.changed();
            Ok(shelf)
        })();
        let latency = self.config.latency;
        async move {
            simulate(latency, false, "").await?;
            for write in writes {
                write.await?;
            }
            result
        }
        .boxed()
    }

    fn unshelve(&self, id: &str, remove: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        let mut writes = Vec::new();
        let result = (|| {
            let mut shelves = lock(&self.shelves);
            let ix = shelves
                .iter()
                .position(|s| s.shelf.id == id)
                .ok_or_else(|| anyhow!("no shelf {id}"))?;
            let (name, files) = (shelves[ix].shelf.name.clone(), shelves[ix].files.clone());
            if remove {
                shelves.remove(ix);
            }
            drop(shelves);
            let mut changes = lock(&self.changes);
            for (rel, text) in files {
                let path = self.project.absolute(&rel);
                writes.push(self.project_write(&path, text));
                if !changes.iter().any(|c| c.relative == rel) {
                    changes.push(FileChange {
                        path,
                        relative: rel,
                        kind: ChangeKind::Modified,
                        changelist: DEFAULT_CHANGELIST.to_string(),
                        old_relative: None,
                    });
                }
            }
            drop(changes);
            self.changed();
            Ok(OperationOutcome::done(format!("Unshelved '{name}'")))
        })();
        let latency = self.config.latency;
        async move {
            simulate(latency, false, "").await?;
            for write in writes {
                write.await?;
            }
            result
        }
        .boxed()
    }

    fn delete_shelf(&self, id: &str) -> BoxFuture<'static, Result<()>> {
        let mut shelves = lock(&self.shelves);
        let before = shelves.len();
        shelves.retain(|s| s.shelf.id != id);
        let result = if shelves.len() == before {
            Err(anyhow!("no shelf {id}"))
        } else {
            Ok(())
        };
        drop(shelves);
        self.changed();
        self.answer(result, false, 1, "")
    }

    fn shelf_patch(&self, id: &str) -> BoxFuture<'static, Result<String>> {
        let result = lock(&self.shelves)
            .iter()
            .find(|s| s.shelf.id == id)
            .map(|s| s.patch.clone())
            .ok_or_else(|| anyhow!("no shelf {id}"));
        self.answer(result, false, 1, "")
    }
}

fn renumber(stashes: &mut [Stash]) {
    for (ix, s) in stashes.iter_mut().enumerate() {
        s.index = ix;
    }
}

fn hash(seed: u64) -> String {
    format!(
        "{:016x}{:016x}{:08x}",
        mix(seed),
        mix(seed ^ 1),
        mix(seed ^ 2) as u32
    )
}

/// Builds a commit graph oldest-first, then returns it newest-first.
struct LogBuilder {
    seed: u64,
    commits: Vec<Commit>,
    tips: HashMap<&'static str, String>,
    time: i64,
}

impl LogBuilder {
    fn next_id(&mut self) -> (String, i64) {
        let n = self.commits.len() as u64;
        self.time += 1800 + (mix(self.seed ^ n) % 6) as i64 * 2400;
        (hash(self.seed ^ (n << 8)), self.time)
    }

    fn commit(&mut self, branch: &'static str, author: &str, subject: &str, files: &[&str]) {
        let (id, timestamp) = self.next_id();
        let parents = self.tips.get(branch).cloned().into_iter().collect();
        self.commits.push(Commit {
            id: id.clone(),
            parents,
            author: author.into(),
            timestamp,
            subject: subject.into(),
            body: String::new(),
            refs: Vec::new(),
            files: files.iter().map(|f| f.to_string()).collect(),
        });
        self.tips.insert(branch, id);
    }

    fn branch(&mut self, new: &'static str, from: &'static str) {
        let tip = self.tips[from].clone();
        self.tips.insert(new, tip);
    }

    fn merge(&mut self, into: &'static str, from: &'static str, author: &str) {
        let (id, timestamp) = self.next_id();
        let subject = if into == "main" {
            format!("Merge branch '{from}'")
        } else {
            format!("Merge branch '{from}' into {into}")
        };
        let files = self
            .commits
            .iter()
            .rev()
            .find(|c| Some(&c.id) == self.tips.get(from))
            .map(|c| c.files.clone())
            .unwrap_or_default();
        self.commits.push(Commit {
            id: id.clone(),
            parents: vec![self.tips[into].clone(), self.tips[from].clone()],
            author: author.into(),
            timestamp,
            subject,
            body: String::new(),
            refs: Vec::new(),
            files,
        });
        self.tips.insert(into, id);
    }

    fn tag(&mut self, name: &str) {
        if let Some(last) = self.commits.last_mut() {
            last.refs.push(format!("tag: {name}"));
        }
    }
}

fn build_log(seed: u64) -> Vec<Commit> {
    const ADA: &str = "Ada Lovelace";
    const LINUS: &str = "Linus Torvalds";
    const GRACE: &str = "Grace Hopper";
    const MARGARET: &str = "Margaret Hamilton";
    const KEN: &str = "Ken Thompson";
    const BARBARA: &str = "Barbara Liskov";
    const F_WEB: &str = "feature/web";
    const F42: &str = "feature/FERRO-42-config-errors";
    const FIX: &str = "fix/crash-on-empty-workspace";
    const F101: &str = "feature/FERRO-101-dock-layout";
    const F207: &str = "feature/FERRO-207-jitter";

    let mut b = LogBuilder {
        seed,
        commits: Vec::new(),
        tips: HashMap::new(),
        time: MOCK_NOW - 60 * 24 * 3600,
    };
    b.commit(
        "main",
        ADA,
        "Initial commit",
        &["Cargo.toml", "src/main.rs"],
    );
    b.commit("main", ADA, "Add README", &["README.md"]);
    b.commit("main", LINUS, "Add greeting library", &["src/lib.rs"]);
    b.branch("develop", "main");
    b.commit(
        "develop",
        GRACE,
        "Load names from demo.toml",
        &["src/config.rs", "src/main.rs"],
    );
    b.commit("develop", GRACE, "Default retries to 3", &["src/config.rs"]);
    b.branch(F_WEB, "develop");
    b.commit(
        F_WEB,
        MARGARET,
        "Scaffold web front end",
        &["web/package.json"],
    );
    b.commit(
        "develop",
        LINUS,
        "Greet strangers politely",
        &["src/lib.rs"],
    );
    b.commit(
        F_WEB,
        MARGARET,
        "Render greeting in the page",
        &["web/src/app.ts"],
    );
    b.commit(F_WEB, MARGARET, "Add excited flag", &["web/src/app.ts"]);
    b.merge("develop", F_WEB, MARGARET);
    b.commit("develop", ADA, "Add smoke test", &["tests/smoke.rs"]);
    b.commit("main", ADA, "Fix typo in README", &["README.md"]);
    b.merge("main", "develop", ADA);
    b.tag("v0.1.0");
    b.branch(F42, "develop");
    b.commit(
        F42,
        GRACE,
        "Report the config path on read errors",
        &["src/config.rs"],
    );
    b.commit("develop", LINUS, "Bump toml to 0.9", &["Cargo.toml"]);
    b.commit(
        F42,
        GRACE,
        "Test a missing config file",
        &["tests/smoke.rs"],
    );
    b.merge("develop", F42, GRACE);
    b.branch(FIX, "main");
    b.commit(
        FIX,
        KEN,
        "Do not panic on an empty workspace",
        &["src/main.rs"],
    );
    b.merge("main", FIX, KEN);
    b.merge("develop", "main", LINUS);
    b.branch(F101, "develop");
    b.commit(F101, BARBARA, "Sketch the dock layout", &["web/src/app.ts"]);
    b.commit("develop", ADA, "Document the web front end", &["README.md"]);
    b.commit(F101, BARBARA, "Persist dock sizes", &["web/src/app.ts"]);
    b.commit(
        "develop",
        LINUS,
        "Use anyhow context everywhere",
        &["src/config.rs", "src/main.rs"],
    );
    b.commit(F101, BARBARA, "Animate dock toggles", &["web/src/app.ts"]);
    b.commit("develop", GRACE, "Add vitest", &["web/package.json"]);
    b.commit(F101, BARBARA, "Respect reduced motion", &["web/src/app.ts"]);
    b.commit(
        F101,
        BARBARA,
        "Keyboard shortcuts for docks",
        &["web/src/app.ts"],
    );
    b.merge("main", "develop", ADA);
    b.tag("v0.2.0");
    b.branch(F207, "main");
    b.commit(F207, KEN, "Add jitter to retry delays", &[CONFLICT_FILE]);
    b.commit(
        "main",
        ADA,
        "Exponential backoff for retries",
        &[CONFLICT_FILE],
    );
    b.commit(F207, KEN, "Tune the jitter range", &[CONFLICT_FILE]);
    b.commit("main", LINUS, "Raise MAX_RETRIES to 5", &[CONFLICT_FILE]);
    b.commit(
        "develop",
        GRACE,
        "Prepare the 0.3 changelog",
        &["README.md"],
    );
    b.commit(
        "develop",
        MARGARET,
        "Dark mode for the web page",
        &["web/src/app.ts"],
    );
    b.commit("main", ADA, "Update dependencies", &["Cargo.toml"]);
    b.commit("develop", LINUS, "Speed up greeting", &["src/lib.rs"]);
    b.commit("main", KEN, "CI: cache the cargo registry", &["Cargo.toml"]);
    b.commit(
        "main",
        ADA,
        "Log the config path at startup",
        &["src/main.rs"],
    );
    b.commit(
        "develop",
        GRACE,
        "Retry the flaky smoke test",
        &["tests/smoke.rs"],
    );

    let refs: [(&str, &[&str]); 4] = [
        ("main", &["HEAD -> main", "origin/main"]),
        ("develop", &["develop", "origin/develop"]),
        (F101, &[F101]),
        (F207, &[F207]),
    ];
    for (branch, names) in refs {
        let tip = b.tips[branch].clone();
        if let Some(c) = b.commits.iter_mut().find(|c| c.id == tip) {
            c.refs.splice(0..0, names.iter().map(|n| n.to_string()));
        }
    }
    for (ix, c) in b.commits.iter_mut().enumerate() {
        if c.parents.len() < 2 && mix(seed ^ ix as u64).is_multiple_of(3) {
            c.body = format!(
                "{}\n\nRefs: FERRO-{}",
                "Keeps behavior the same for existing configurations.",
                100 + ix
            );
        }
    }
    let mut commits = b.commits;
    commits.reverse();
    commits
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::LineChangeKind;

    fn block<T>(f: BoxFuture<'static, T>) -> T {
        smol::block_on(f)
    }

    fn vcs() -> (MockVcsService, Arc<MockProjectService>) {
        let project = Arc::new(MockProjectService::demo(MockConfig::instant()));
        (
            MockVcsService::new(MockConfig::instant(), project.clone()),
            project,
        )
    }

    #[test]
    fn checkout_switches_branch() {
        let (vcs, _) = vcs();
        assert_eq!(block(vcs.current_branch()).unwrap().name, "main");
        block(vcs.checkout("develop")).unwrap();
        assert_eq!(block(vcs.current_branch()).unwrap().name, "develop");
        // A remote branch checks out its local branch.
        block(vcs.checkout("origin/main")).unwrap();
        assert_eq!(block(vcs.current_branch()).unwrap().name, "main");
        assert!(block(vcs.checkout("origin/nope")).is_err());
    }

    #[test]
    fn the_log_is_a_consistent_graph() {
        let (vcs, _) = vcs();
        let log = block(vcs.log(1000)).unwrap();
        assert!(log.len() >= 40, "{}", log.len());
        assert!(log.windows(2).all(|w| w[0].timestamp >= w[1].timestamp));
        let ids: HashSet<&str> = log.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids.len(), log.len(), "unique ids");
        for (ix, c) in log.iter().enumerate() {
            for p in &c.parents {
                let parent_ix = log.iter().position(|x| &x.id == p).expect("parent exists");
                assert!(parent_ix > ix, "parents are older");
            }
        }
        assert!(log.iter().filter(|c| c.parents.len() == 2).count() >= 5);
        assert!(
            log.iter()
                .any(|c| c.refs.contains(&"HEAD -> main".to_string()))
        );
        assert!(
            log.iter()
                .any(|c| c.refs.contains(&"tag: v0.1.0".to_string()))
        );
        assert_eq!(log.iter().filter(|c| c.parents.is_empty()).count(), 1);
        assert_eq!(block(vcs.log(5)).unwrap().len(), 5);
        assert_eq!(build_log(42), build_log(42), "deterministic");
    }

    #[test]
    fn diffs_and_line_changes_agree() {
        let (vcs, project) = vcs();
        let main = project.absolute("src/main.rs");
        let diff = block(vcs.diff(&main)).unwrap();
        assert_ne!(diff.old_text, diff.new_text);
        assert!(
            diff.patch
                .starts_with("diff --git a/src/main.rs b/src/main.rs\n")
        );
        assert!(diff.patch.contains("\n@@ -"));
        let changes = vcs.line_changes(&main, &diff.new_text);
        assert!(!changes.is_empty());
        // The HEAD text against itself has no changes; an inserted line is
        // reported as added.
        assert!(vcs.line_changes(&main, &diff.old_text).is_empty());
        let mut lines: Vec<&str> = diff.old_text.lines().collect();
        lines.insert(1, "// new line");
        let edited = lines.join("\n") + "\n";
        assert_eq!(
            vcs.line_changes(&main, &edited),
            vec![LineChange {
                lines: 1..2,
                kind: LineChangeKind::Added,
                old_lines: 1..1,
            }]
        );

        // Unchanged tracked files have empty patches; added files diff
        // against /dev/null.
        let lib = project.absolute("src/lib.rs");
        let text = project.file_text(&lib).unwrap();
        assert!(vcs.line_changes(&lib, &text).is_empty());
        let app = block(vcs.diff(&project.absolute("web/src/app.ts"))).unwrap();
        assert!(app.patch.contains("--- /dev/null"));
        assert!(block(vcs.diff(&project.absolute("nope.rs"))).is_err());
    }

    #[test]
    fn the_conflicted_file_has_markers() {
        let (vcs, project) = vcs();
        let conflicts = block(vcs.conflicts()).unwrap();
        assert_eq!(conflicts.len(), 1);
        let text = project.file_text(&conflicts[0].path).unwrap();
        assert_eq!(text, conflict_markers(&conflicts[0]));
        assert!(text.contains("<<<<<<< HEAD"));
        assert!(text.contains("||||||| base"));
        assert!(text.contains(">>>>>>> feature/FERRO-207-jitter"));
        // Only theirs added `jitter`: it merges cleanly, outside markers.
        let tail = text.rsplit(">>>>>>>").next().unwrap();
        assert!(tail.contains("fn jitter"), "{text}");
    }

    #[test]
    fn resolving_a_conflict_marks_the_file_modified() {
        let project = Arc::new(MockProjectService::demo(MockConfig::instant()));
        let vcs = MockVcsService::new(MockConfig::instant(), project.clone());
        let path = project.absolute(CONFLICT_FILE);
        assert!(
            smol::block_on(vcs.resolve_conflict(
                &path,
                "<<<<<<< x
"
            ))
            .is_err()
        );
        smol::block_on(vcs.resolve_conflict(
            &path, "merged
",
        ))
        .unwrap();
        assert!(smol::block_on(vcs.conflicts()).unwrap().is_empty());
        let changes = smol::block_on(vcs.changes()).unwrap();
        let change = changes
            .iter()
            .find(|c| c.relative == CONFLICT_FILE)
            .unwrap();
        assert_eq!(change.kind, ChangeKind::Modified);
        assert!(
            smol::block_on(vcs.resolve_conflict(
                &path, "again
"
            ))
            .is_err()
        );
    }

    #[test]
    fn commit_validates_and_removes_changes() {
        let (vcs, project) = vcs();
        let main = project.absolute("src/main.rs");
        assert!(block(vcs.commit("", std::slice::from_ref(&main))).is_err());
        assert!(block(vcs.commit("msg", &[])).is_err());
        assert!(
            block(vcs.commit("msg", &[project.absolute("src/merge_me.rs")])).is_err(),
            "conflicts block commits"
        );
        let before = block(vcs.changes()).unwrap().len();
        let id = block(vcs.commit("Fix main\n\nDetails.", &[main])).unwrap();
        assert_eq!(block(vcs.changes()).unwrap().len(), before - 1);
        let log = block(vcs.log(1)).unwrap();
        assert_eq!(log[0].id, id);
        assert_eq!(log[0].subject, "Fix main");
        assert_eq!(log[0].body, "Details.");
        assert!(log[0].refs.contains(&"HEAD -> main".to_string()));
    }

    #[test]
    fn stage9_operations_change_the_mock_state() {
        let (vcs, project) = vcs();
        let events = vcs.subscribe().unwrap();
        // Branches.
        block(vcs.create_branch("topic", None, true)).unwrap();
        assert_eq!(block(vcs.current_branch()).unwrap().name, "topic");
        assert!(block(vcs.create_branch("topic", None, false)).is_err());
        block(vcs.rename_branch("topic", "topic2")).unwrap();
        assert!(
            block(vcs.delete_branch("topic2", false)).is_err(),
            "current"
        );
        block(vcs.checkout("origin/release/1.0")).unwrap();
        assert_eq!(block(vcs.current_branch()).unwrap().name, "release/1.0");
        block(vcs.delete_branch("topic2", false)).unwrap();
        assert!(events.try_recv().is_ok(), "changes are announced");

        // Changelists and partial commits.
        let main = project.absolute("src/main.rs");
        let config = project.absolute("src/config.rs");
        vcs.move_to_changelist(std::slice::from_ref(&config), "Later")
            .unwrap();
        assert!(vcs.changelists().contains(&"Later".to_string()));
        let changes = block(vcs.changes()).unwrap();
        assert_eq!(
            changes
                .iter()
                .find(|c| c.path == config)
                .unwrap()
                .changelist,
            "Later"
        );
        let id = block(vcs.commit_with(CommitRequest {
            message: "Part of main".into(),
            partial: vec![crate::PartialFile {
                path: main.clone(),
                content: String::new(),
            }],
            ..Default::default()
        }))
        .unwrap();
        assert_eq!(block(vcs.log(1)).unwrap()[0].id, id);
        assert!(
            block(vcs.changes()).unwrap().iter().any(|c| c.path == main),
            "a partially committed file stays changed"
        );
        block(vcs.commit_with(CommitRequest {
            message: "All of main".into(),
            amend: true,
            paths: vec![main.clone()],
            ..Default::default()
        }))
        .unwrap();
        assert_eq!(block(vcs.last_commit_message()).unwrap(), "All of main");

        // Shelf and stash.
        let shelf = block(vcs.shelve("later", std::slice::from_ref(&config))).unwrap();
        assert!(
            !block(vcs.changes())
                .unwrap()
                .iter()
                .any(|c| c.path == config)
        );
        assert!(
            block(vcs.shelf_patch(&shelf.id))
                .unwrap()
                .contains("src/config.rs")
        );
        block(vcs.unshelve(&shelf.id, true)).unwrap();
        assert!(
            block(vcs.changes())
                .unwrap()
                .iter()
                .any(|c| c.path == config)
        );
        assert!(block(vcs.shelves()).unwrap().is_empty());
        block(vcs.stash("wip", false)).unwrap();
        let stashes = block(vcs.stashes()).unwrap();
        assert_eq!(stashes.len(), 2);
        assert!(stashes[0].message.ends_with("wip"));
        block(vcs.unstash(0, true)).unwrap();
        assert_eq!(block(vcs.stashes()).unwrap().len(), 1);

        // Merge with conflicts, then continue.
        let outcome = block(vcs.merge(THEIRS_LABEL)).unwrap();
        assert!(outcome.conflicts);
        assert_eq!(
            block(vcs.repository_state()).unwrap(),
            RepositoryState::Merging
        );
        block(vcs.abort_operation()).unwrap();
        assert_eq!(
            block(vcs.repository_state()).unwrap(),
            RepositoryState::Clean
        );
    }

    #[test]
    fn blame_history_and_filters() {
        let (vcs, project) = vcs();
        let main = project.absolute("src/main.rs");
        let text = project.file_text(&main).unwrap();
        let blame = block(vcs.blame(&main, &text)).unwrap();
        assert_eq!(blame.len(), text.lines().count());
        assert!(blame.iter().any(BlameLine::is_uncommitted));
        assert!(blame.iter().any(|l| !l.is_uncommitted()));
        let history = block(vcs.file_history(&main, 100)).unwrap();
        assert!(!history.is_empty());
        assert!(
            history
                .iter()
                .all(|c| c.files.contains(&"src/main.rs".to_string()))
        );
        let details = block(vcs.commit_details(&history[0].id)).unwrap();
        assert!(details.files.iter().any(|f| f.relative == "src/main.rs"));
        assert!(
            block(vcs.commit_diff(&history[0].id, "src/main.rs"))
                .unwrap()
                .patch
                .contains("@@")
        );
        let by_ken = block(vcs.log_filtered(
            LogFilter {
                author: "ken".into(),
                ..Default::default()
            },
            0,
            100,
        ))
        .unwrap();
        assert!(!by_ken.is_empty() && by_ken.iter().all(|c| c.author == "Ken Thompson"));
        let on_branch = block(vcs.log_filtered(
            LogFilter {
                branch: Some("feature/FERRO-207-jitter".into()),
                ..Default::default()
            },
            0,
            1000,
        ))
        .unwrap();
        let all = block(vcs.log(1000)).unwrap();
        assert!(on_branch.len() < all.len());
        assert!(
            on_branch
                .iter()
                .any(|c| c.subject == "Tune the jitter range")
        );
        assert!(
            !on_branch
                .iter()
                .any(|c| c.subject == "Raise MAX_RETRIES to 5")
        );
    }

    #[test]
    fn clone_checks_the_url() {
        let (vcs, _) = vcs();
        let dir = Path::new("/tmp/clones");
        assert_eq!(
            block(vcs.clone_repository("https://github.com/ferroide/ferroide.git", dir)).unwrap(),
            dir.join("ferroide")
        );
        assert_eq!(
            block(vcs.clone_repository("git@github.com:me/dotfiles.git", dir)).unwrap(),
            dir.join("dotfiles")
        );
        assert!(block(vcs.clone_repository("not a url", dir)).is_err());
    }
}
