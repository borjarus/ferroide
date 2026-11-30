//! Git for FerroIDE (plan §8, Stage 9): [`GitVcsService`] implements
//! [`VcsService`] on a real repository.
//!
//! - **Reading** uses `gix` in-process: status, the log graph and its
//!   decorations, refs and branches with ahead/behind counts, blobs at any
//!   revision, commit details (tree diffs), blame, and the index stages of
//!   conflicts.
//! - **Writing and network operations** run the `git` CLI with the user's
//!   own configuration, so credential helpers, ssh-agent and hooks work as
//!   in a terminal: commit (also partial commits and amend), checkout,
//!   branches and tags, merge, rebase, cherry-pick, revert, reset, stash,
//!   fetch, pull, push and clone. Git never prompts
//!   (`GIT_TERMINAL_PROMPT=0`, null stdin, `GIT_EDITOR=true`) and never
//!   opens a console window on Windows; authentication failures come back
//!   as clear errors. Long operations report `--progress` lines as
//!   [`VcsEvent::Progress`].
//! - **Changelists and the shelf** are the IDE's own data, kept in
//!   `<git-dir>/ferroide/`.
//! - **Events**: [`VcsEvent::Changed`] after every write operation of the
//!   service and when the git directory changes from outside (a debounced
//!   watcher on `HEAD`, the index, refs …). Working-tree edits are the
//!   project watcher's business.
//!
//! [`NoRepository`] is the service of a project that is not in a
//! repository: empty answers, `repository_root() == None`, but cloning
//! works.

mod changelists;
mod cli;
mod log;
mod repo;
mod status;
mod textdiff;
mod watch;

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, anyhow, bail};
use ferro_services::{
    BlameLine, Branch, ChangeKind, Commit, CommitDetails, CommitRequest, FileChange, FileDiff,
    LineChange, LogFilter, MergeConflict, OperationOutcome, PushOptions, Remote, RepositoryState,
    ResetMode, Shelf, Stash, UNVERSIONED_CHANGELIST, VcsEvent, VcsOperation, VcsService,
};
use futures::future::BoxFuture;
use gix::{ObjectId, bstr::ByteSlice as _};

use crate::{
    changelists::Changelists,
    cli::Git,
    log::GraphCache,
    repo::{RefKind, as_bstr},
    status::RawChange,
};

/// The empty tree's id (SHA-1).
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const ZERO_ID: &str = "0000000000000000000000000000000000000000";

/// How to run git.
#[derive(Debug, Clone)]
pub struct GitOptions {
    /// The `git` executable (`git` on `PATH` by default).
    pub git: PathBuf,
    /// Watch the git directory for changes made outside the IDE.
    pub watch: bool,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self {
            git: PathBuf::from("git"),
            watch: true,
        }
    }
}

/// [`VcsService`] on a git repository.
#[derive(Clone)]
pub struct GitVcsService {
    inner: Arc<Inner>,
}

struct BaseCache {
    generation: u64,
    head: Option<ObjectId>,
    /// `HEAD` text by relative path; `None`: not in `HEAD`.
    texts: HashMap<String, Option<Arc<String>>>,
}

struct Inner {
    workdir: PathBuf,
    /// `workdir`, canonicalized, to relate other spellings of paths.
    canonical_workdir: Option<PathBuf>,
    git_dir: PathBuf,
    git: Git,
    repo: Mutex<(gix::ThreadSafeRepository, Option<SystemTime>)>,
    graph: GraphCache,
    changelists: Mutex<Changelists>,
    bases: Mutex<BaseCache>,
    generation: AtomicU64,
    subscribers: Mutex<Vec<async_channel::Sender<VcsEvent>>>,
    /// Serializes write operations (one `index.lock` at a time).
    write: Mutex<()>,
    watcher: Mutex<Option<watch::GitDirWatcher>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn config_mtime(git_dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(git_dir.join("config"))
        .and_then(|m| m.modified())
        .ok()
}

impl GitVcsService {
    /// Open the repository containing the first of `roots`; `None` when it
    /// is not in a repository (or is a bare one).
    pub fn open(roots: &[PathBuf]) -> Result<Option<Self>> {
        Self::open_with(roots, GitOptions::default())
    }

    pub fn open_with(roots: &[PathBuf], options: GitOptions) -> Result<Option<Self>> {
        let Some(root) = roots.first() else {
            return Ok(None);
        };
        if gix::discover::upwards(root).is_err() {
            return Ok(None);
        }
        let repo = gix::ThreadSafeRepository::discover(root)
            .map_err(|e| anyhow!("cannot open the git repository at {}: {e}", root.display()))?;
        let local = repo.to_thread_local();
        let Some(workdir) = local.workdir().map(Path::to_path_buf) else {
            return Ok(None);
        };
        let workdir = if workdir.is_absolute() {
            workdir
        } else {
            std::env::current_dir()?.join(workdir)
        };
        let workdir = clean(&workdir);
        let git_dir = clean(&absolute(local.git_dir())?);
        let common_dir = clean(&absolute(local.common_dir())?);
        drop(local);
        let inner = Arc::new(Inner {
            canonical_workdir: std::fs::canonicalize(&workdir).ok(),
            git: Git {
                exe: options.git.clone(),
                workdir: workdir.clone(),
            },
            repo: Mutex::new((repo, config_mtime(&common_dir))),
            graph: GraphCache::default(),
            changelists: Mutex::new(Changelists::load(changelists::path_in(&git_dir))),
            bases: Mutex::new(BaseCache {
                generation: u64::MAX,
                head: None,
                texts: HashMap::new(),
            }),
            generation: AtomicU64::new(0),
            subscribers: Mutex::new(Vec::new()),
            write: Mutex::new(()),
            watcher: Mutex::new(None),
            workdir,
            git_dir: git_dir.clone(),
        });
        if options.watch {
            let mut dirs = vec![git_dir.clone()];
            if common_dir != git_dir {
                dirs.push(common_dir);
            }
            let weak = Arc::downgrade(&inner);
            match watch::watch(dirs, move || match weak.upgrade() {
                Some(inner) => {
                    inner.changed();
                    true
                }
                None => false,
            }) {
                Ok(w) => *lock(&inner.watcher) = Some(w),
                Err(err) => tracing::warn!("cannot watch {}: {err}", git_dir.display()),
            }
        }
        Ok(Some(Self { inner }))
    }

    /// The working tree root.
    pub fn workdir(&self) -> &Path {
        &self.inner.workdir
    }

    /// The `.git` directory (of this worktree).
    pub fn git_dir(&self) -> &Path {
        &self.inner.git_dir
    }

    fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Inner) -> Result<T> + Send + 'static,
    ) -> BoxFuture<'static, Result<T>> {
        let inner = self.inner.clone();
        Box::pin(smol::unblock(move || f(&inner)))
    }

    /// A write operation: serialized, and followed by `Changed`.
    fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Inner) -> Result<T> + Send + 'static,
    ) -> BoxFuture<'static, Result<T>> {
        let inner = self.inner.clone();
        Box::pin(smol::unblock(move || {
            let result = {
                let _guard = lock(&inner.write);
                f(&inner)
            };
            inner.changed();
            result
        }))
    }
}

fn absolute(p: &Path) -> Result<PathBuf> {
    Ok(if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()?.join(p)
    })
}

/// Drop `.` components and a Windows verbatim prefix.
fn clean(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    let p = match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => p.to_path_buf(),
    };
    p.components().filter(|c| *c != Component::CurDir).collect()
}

/// A relative path from `/`-separated components.
fn rel_components(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

struct Labels {
    ours: String,
    theirs: String,
}

impl Inner {
    // --- plumbing -----------------------------------------------------------

    fn repo(&self) -> Result<gix::Repository> {
        let mut guard = lock(&self.repo);
        let common = guard.0.to_thread_local().common_dir().to_path_buf();
        let mtime = config_mtime(&common);
        if mtime != guard.1 {
            // The configuration changed (a new remote, upstream …).
            let fresh = gix::ThreadSafeRepository::open(&self.git_dir)
                .map_err(|e| anyhow!("cannot reopen the repository: {e}"))?;
            *guard = (fresh, mtime);
        }
        Ok(guard.0.to_thread_local())
    }

    fn emit(&self, event: VcsEvent) {
        lock(&self.subscribers).retain(|tx| tx.try_send(event.clone()).is_ok());
    }

    fn changed(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.emit(VcsEvent::Changed);
    }

    fn relative(&self, path: &Path) -> Option<String> {
        if !path.is_absolute() {
            return rel_components(path);
        }
        let path = clean(path);
        if let Ok(rel) = path.strip_prefix(&self.workdir) {
            return rel_components(rel);
        }
        // Another spelling (case on Windows, symlinks, 8.3 names): resolve
        // the nearest existing ancestor.
        let canonical = self.canonical_workdir.as_ref()?;
        let mut existing = path.as_path();
        let mut rest = Vec::new();
        while !existing.exists() {
            rest.push(existing.file_name()?.to_os_string());
            existing = existing.parent()?;
        }
        let mut full = std::fs::canonicalize(existing).ok()?;
        for part in rest.iter().rev() {
            full.push(part);
        }
        let rel = full.strip_prefix(canonical).ok()?;
        rel_components(rel)
    }

    fn rel_or_err(&self, path: &Path) -> Result<String> {
        self.relative(path)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| anyhow!("{} is outside the repository", path.display()))
    }

    fn absolute(&self, rel: &str) -> PathBuf {
        let mut p = self.workdir.clone();
        for part in rel.split('/') {
            p.push(part);
        }
        p
    }

    fn head_id(&self, repo: &gix::Repository) -> Result<Option<ObjectId>> {
        Ok(repo::head_state(repo)?.id)
    }

    fn read_worktree(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.absolute(rel)).ok()
    }

    fn temp_file(&self, name: &str) -> Result<PathBuf> {
        let dir = self.git_dir.join("ferroide").join("tmp");
        std::fs::create_dir_all(&dir)?;
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        Ok(dir.join(format!("{name}-{}-{n}", std::process::id())))
    }

    fn has_conflicts(&self, repo: &gix::Repository) -> Result<bool> {
        let index = match repo.open_index() {
            Ok(index) => index,
            Err(_) => return Ok(false),
        };
        Ok(index.entries().iter().any(|e| e.stage_raw() != 0))
    }

    fn report(&self) -> impl Fn(VcsEvent) + '_ {
        move |event| self.emit(event)
    }

    // --- reading ------------------------------------------------------------

    fn branch_list(&self, repo: &gix::Repository) -> Result<Vec<Branch>> {
        let refs = repo::read_refs(repo)?;
        let config = repo.config_snapshot();
        let mut out = Vec::new();
        for r in refs.iter().filter(|r| r.kind == RefKind::Local) {
            let upstream = upstream_of(&config, &r.name);
            let up_target = upstream.as_ref().and_then(|u| {
                refs.iter()
                    .find(|x| x.kind != RefKind::Tag && &x.name == u)
                    .map(|x| x.target)
            });
            let (ahead, behind) = match up_target {
                Some(t) => repo::ahead_behind(repo, r.target, t)?,
                None => (0, 0),
            };
            out.push(Branch {
                name: r.name.clone(),
                is_remote: false,
                ahead,
                behind,
                upstream: upstream.map(|u| u.to_string()),
                target: r.target.to_string(),
            });
        }
        for r in refs.iter().filter(|r| r.kind == RefKind::Remote) {
            out.push(Branch {
                name: r.name.clone(),
                is_remote: true,
                target: r.target.to_string(),
                ..Default::default()
            });
        }
        out.sort_by(|a, b| a.is_remote.cmp(&b.is_remote).then(a.name.cmp(&b.name)));
        Ok(out)
    }

    fn current_branch(&self) -> Result<Branch> {
        let repo = self.repo()?;
        let head = repo::head_state(&repo)?;
        match (&head.branch, head.id) {
            (Some(name), Some(_)) => self
                .branch_list(&repo)?
                .into_iter()
                .find(|b| !b.is_remote && &b.name == name)
                .ok_or_else(|| anyhow!("branch {name} vanished")),
            (Some(name), None) => Ok(Branch {
                name: name.clone(),
                ..Default::default()
            }),
            (None, Some(id)) => Ok(Branch {
                name: id.to_string()[..8].to_string(),
                target: id.to_string(),
                ..Default::default()
            }),
            (None, None) => bail!("HEAD points nowhere"),
        }
    }

    fn changes(&self) -> Result<Vec<FileChange>> {
        let repo = self.repo()?;
        let raw = status::status(&repo)?;
        let mut lists = lock(&self.changelists);
        let tracked: HashSet<&str> = raw
            .iter()
            .filter(|c| c.kind != ChangeKind::Untracked)
            .map(|c| c.relative.as_str())
            .collect();
        if let Err(err) = lists.prune(&tracked) {
            tracing::warn!("cannot save changelists: {err:#}");
        }
        Ok(raw
            .into_iter()
            .map(|c| FileChange {
                path: self.absolute(&c.relative),
                changelist: if c.kind == ChangeKind::Untracked {
                    UNVERSIONED_CHANGELIST.to_string()
                } else {
                    lists.list_of(&c.relative).to_string()
                },
                relative: c.relative,
                kind: c.kind,
                old_relative: c.old_relative,
            })
            .collect())
    }

    fn head_blob(&self, repo: &gix::Repository, rel: &str) -> Result<Option<Vec<u8>>> {
        match self.head_id(repo)? {
            Some(head) => repo::blob_at(repo, head, rel),
            None => Ok(None),
        }
    }

    fn diff(&self, path: &Path) -> Result<FileDiff> {
        let rel = self.rel_or_err(path)?;
        let repo = self.repo()?;
        let old = self.head_blob(&repo, &rel)?;
        let new = self.read_worktree(&rel);
        Ok(file_diff(rel, old, new))
    }

    /// The cached `HEAD` text of `rel` for the gutter.
    fn base_for_gutter(&self, rel: &str) -> Option<Arc<String>> {
        let generation = self.generation.load(Ordering::SeqCst);
        let mut cache = lock(&self.bases);
        if cache.generation != generation {
            let head = self
                .repo()
                .ok()
                .and_then(|r| self.head_id(&r).ok().flatten());
            if head != cache.head || cache.generation == u64::MAX {
                cache.texts.clear();
                cache.head = head;
            }
            cache.generation = generation;
        }
        if let Some(text) = cache.texts.get(rel) {
            return text.clone();
        }
        let head = cache.head?;
        let text = self
            .repo()
            .ok()
            .and_then(|repo| repo::blob_at(&repo, head, rel).ok().flatten())
            .filter(|b| !textdiff::is_binary(b))
            .map(|b| Arc::new(repo::text(&b)));
        if cache.texts.len() > 512 {
            cache.texts.clear();
        }
        cache.texts.insert(rel.to_string(), text.clone());
        text
    }

    fn line_changes(&self, path: &Path, text: &str) -> Vec<LineChange> {
        let Some(rel) = self.relative(path).filter(|r| !r.is_empty()) else {
            return Vec::new();
        };
        match self.base_for_gutter(&rel) {
            Some(base) => textdiff::line_changes(&base, text),
            None => Vec::new(),
        }
    }

    fn conflict_labels(&self, repo: &gix::Repository) -> Labels {
        let read = |name: &str| std::fs::read_to_string(self.git_dir.join(name)).ok();
        let describe = |id: &str| -> String {
            let id = id.trim();
            let Ok(oid) = ObjectId::from_hex(id.as_bytes()) else {
                return id.to_string();
            };
            let mut buf = Vec::new();
            match repo::commit_data(repo, &oid, &mut buf) {
                Ok(d) => format!("{} {}", &id[..id.len().min(8)], d.commit.subject),
                Err(_) => id[..id.len().min(8)].to_string(),
            }
        };
        let theirs = if let Some(id) = read("MERGE_HEAD") {
            let id = id.lines().next().unwrap_or_default().trim().to_string();
            let oid = ObjectId::from_hex(id.as_bytes()).ok();
            let refs = repo::read_refs(repo).unwrap_or_default();
            let mut names: Vec<&repo::RefInfo> = refs
                .iter()
                .filter(|r| r.kind != RefKind::Tag && Some(r.target) == oid)
                .collect();
            names.sort_by_key(|r| r.kind != RefKind::Local);
            match names.first() {
                Some(r) => r.name.clone(),
                None => read("MERGE_MSG")
                    .and_then(|m| {
                        let first = m.lines().next()?.to_string();
                        let start = first.find('\'')? + 1;
                        let end = start + first[start..].find('\'')?;
                        Some(first[start..end].to_string())
                    })
                    .unwrap_or_else(|| describe(&id)),
            }
        } else if let Some(id) = read("CHERRY_PICK_HEAD") {
            describe(&id)
        } else if let Some(id) = read("REVERT_HEAD") {
            format!("parent of {}", describe(&id))
        } else if let Some(id) = read("REBASE_HEAD").or_else(|| read("rebase-merge/stopped-sha")) {
            describe(&id)
        } else {
            "theirs".to_string()
        };
        Labels {
            ours: "HEAD".into(),
            theirs,
        }
    }

    fn conflicts(&self) -> Result<Vec<MergeConflict>> {
        let repo = self.repo()?;
        let index = match repo.open_index() {
            Ok(index) => index,
            Err(_) => return Ok(Vec::new()),
        };
        let mut by_path: Vec<(String, [Option<ObjectId>; 3])> = Vec::new();
        for e in index.entries() {
            let stage = e.stage_raw();
            if stage == 0 || stage > 3 {
                continue;
            }
            let path = e.path(&index).to_str_lossy().into_owned();
            if by_path.last().is_none_or(|(p, _)| *p != path) {
                by_path.push((path, [None; 3]));
            }
            if let Some(last) = by_path.last_mut() {
                last.1[stage as usize - 1] = Some(e.id);
            }
        }
        if by_path.is_empty() {
            return Ok(Vec::new());
        }
        let labels = self.conflict_labels(&repo);
        let text_of = |id: Option<ObjectId>| -> Result<String> {
            Ok(match id {
                Some(id) => repo::text(&repo::blob(&repo, id)?),
                None => String::new(),
            })
        };
        by_path
            .into_iter()
            .map(|(rel, [base, ours, theirs])| {
                Ok(MergeConflict {
                    path: self.absolute(&rel),
                    base: text_of(base)?,
                    ours: text_of(ours)?,
                    theirs: text_of(theirs)?,
                    ours_label: labels.ours.clone(),
                    theirs_label: labels.theirs.clone(),
                    relative: rel,
                })
            })
            .collect()
    }

    fn commit_details(&self, id: &str) -> Result<CommitDetails> {
        let repo = self.repo()?;
        let oid = repo::resolve(&repo, id)?;
        let mut buf = Vec::new();
        let data = repo::commit_data(&repo, &oid, &mut buf)?;
        let files = repo::commit_files(&repo, oid)?;
        let head = repo::head_state(&repo)?;
        let refs = repo::read_refs(&repo)?;
        let mut commit = data.commit;
        commit.refs = repo::decorations(&refs, &head)
            .remove(&oid)
            .unwrap_or_default();
        commit.files = files.iter().map(|f| f.relative.clone()).collect();
        let mut branches = Vec::new();
        for r in refs.iter().filter(|r| r.kind != RefKind::Tag) {
            let contained = r.target == oid || repo::ahead_behind(&repo, r.target, oid)?.1 == 0;
            if contained {
                branches.push(r.name.clone());
            }
        }
        Ok(CommitDetails {
            commit,
            author_email: data.author_email,
            committer: data.committer,
            committer_timestamp: data.committer_timestamp,
            files,
            branches,
        })
    }

    fn commit_diff(&self, id: &str, rel: &str) -> Result<FileDiff> {
        let repo = self.repo()?;
        let oid = repo::resolve(&repo, id)?;
        let commit = repo.find_commit(oid)?;
        let parent = commit.parent_ids().next().map(|p| p.detach());
        let old_rel = repo::commit_files(&repo, oid)?
            .into_iter()
            .find(|f| f.relative == rel)
            .and_then(|f| f.old_relative)
            .unwrap_or_else(|| rel.to_string());
        let old = match parent {
            Some(p) => repo::blob_at(&repo, p, &old_rel)?,
            None => None,
        };
        let new = repo::blob_at(&repo, oid, rel)?;
        Ok(file_diff(rel.to_string(), old, new))
    }

    fn blame(&self, path: &Path, text: &str) -> Result<Vec<BlameLine>> {
        let rel = self.rel_or_err(path)?;
        let repo = self.repo()?;
        let lines = text.lines().count().max(1);
        let uncommitted = |line: u32| BlameLine {
            commit: ZERO_ID.to_string(),
            author: "You".into(),
            timestamp: unix_now(),
            subject: String::new(),
            original_line: line,
        };
        let head = self.head_id(&repo)?;
        let head_text = match head {
            Some(h) => repo::blob_at(&repo, h, &rel)?,
            None => None,
        };
        let (Some(head), Some(head_text)) = (head, head_text) else {
            return Ok((0..lines as u32).map(uncommitted).collect());
        };
        let outcome = repo
            .blame_file(as_bstr(&rel), head, Default::default())
            .map_err(|e| anyhow!("cannot annotate {rel}: {e}"))?;
        // HEAD line → (commit, line in that commit).
        let head_lines = repo::text(&head_text);
        let mut by_line: Vec<Option<(ObjectId, u32)>> = vec![None; head_lines.lines().count() + 1];
        for e in &outcome.entries {
            for i in 0..e.len.get() {
                let at = (e.start_in_blamed_file + i) as usize;
                if at < by_line.len() {
                    by_line[at] = Some((e.commit_id, e.start_in_source_file + i));
                }
            }
        }
        let map = textdiff::unchanged_map(&head_lines, text);
        let mut info: HashMap<ObjectId, (String, i64, String)> = HashMap::new();
        let mut buf = Vec::new();
        let mut out = Vec::with_capacity(lines);
        for line in 0..lines {
            let source = map
                .get(line)
                .copied()
                .flatten()
                .and_then(|old| by_line.get(old as usize).copied().flatten());
            let Some((commit, original_line)) = source else {
                out.push(uncommitted(line as u32));
                continue;
            };
            if let std::collections::hash_map::Entry::Vacant(slot) = info.entry(commit) {
                let d = repo::commit_data(&repo, &commit, &mut buf)?;
                slot.insert((d.commit.author, d.commit.timestamp, d.commit.subject));
            }
            let (author, timestamp, subject) = info[&commit].clone();
            out.push(BlameLine {
                commit: commit.to_string(),
                author,
                timestamp,
                subject,
                original_line,
            });
        }
        Ok(out)
    }

    fn remotes(&self) -> Result<Vec<Remote>> {
        let repo = self.repo()?;
        let config = repo.config_snapshot();
        Ok(repo
            .remote_names()
            .into_iter()
            .map(|name| {
                let name = name.to_str_lossy().into_owned();
                let url = config
                    .string(format!("remote.{name}.url").as_str())
                    .map(|u| u.to_str_lossy().into_owned())
                    .unwrap_or_default();
                Remote { name, url }
            })
            .collect())
    }

    fn repository_state(&self) -> RepositoryState {
        let at = |p: &str| self.git_dir.join(p);
        let num = |p: &str| -> u32 {
            std::fs::read_to_string(at(p))
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0)
        };
        if at("rebase-merge").is_dir() {
            RepositoryState::Rebasing {
                step: num("rebase-merge/msgnum"),
                total: num("rebase-merge/end"),
            }
        } else if at("rebase-apply").is_dir() {
            RepositoryState::Rebasing {
                step: num("rebase-apply/next"),
                total: num("rebase-apply/last"),
            }
        } else if at("MERGE_HEAD").is_file() {
            RepositoryState::Merging
        } else if at("CHERRY_PICK_HEAD").is_file() {
            RepositoryState::CherryPicking
        } else if at("REVERT_HEAD").is_file() {
            RepositoryState::Reverting
        } else if at("BISECT_LOG").is_file() {
            RepositoryState::Bisecting
        } else {
            RepositoryState::Clean
        }
    }

    fn stashes(&self) -> Result<Vec<Stash>> {
        let out = self
            .git
            .run(["stash", "list", "--format=%gd%x1f%gs%x1f%ct"])?;
        Ok(out
            .stdout
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\x1f');
                let selector = parts.next()?;
                let message = parts.next()?.to_string();
                let timestamp = parts.next()?.trim().parse().unwrap_or(0);
                let index = selector
                    .strip_prefix("stash@{")?
                    .strip_suffix('}')?
                    .parse()
                    .ok()?;
                let branch = message
                    .strip_prefix("WIP on ")
                    .or_else(|| message.strip_prefix("On "))
                    .and_then(|rest| rest.split_once(':'))
                    .map(|(b, _)| b.to_string())
                    .unwrap_or_default();
                Some(Stash {
                    index,
                    message,
                    branch,
                    timestamp,
                })
            })
            .collect())
    }

    // --- writing ------------------------------------------------------------

    fn commit_with(&self, request: CommitRequest) -> Result<String> {
        if request.message.trim().is_empty() {
            bail!("the commit message is empty");
        }
        let full: Vec<String> = request
            .paths
            .iter()
            .map(|p| self.rel_or_err(p))
            .collect::<Result<_>>()?;
        let partial: Vec<(String, &str)> = request
            .partial
            .iter()
            .map(|p| Ok((self.rel_or_err(&p.path)?, p.content.as_str())))
            .collect::<Result<_>>()?;
        if full.is_empty() && partial.is_empty() && !request.amend {
            bail!("no files selected to commit");
        }
        let repo = self.repo()?;
        let head = self.head_id(&repo)?;
        if request.amend && head.is_none() {
            bail!("there is no commit to amend");
        }
        let changes = status::status(&repo)?;
        let selected: HashSet<&str> = full
            .iter()
            .chain(partial.iter().map(|(r, _)| r))
            .map(String::as_str)
            .collect();
        let mut add_paths: Vec<String> = Vec::new();
        for c in changes
            .iter()
            .filter(|c| selected.contains(c.relative.as_str()))
        {
            if c.kind == ChangeKind::Conflicted {
                bail!("{} still has merge conflicts", c.relative);
            }
            if full.contains(&c.relative) {
                add_paths.push(c.relative.clone());
                if let Some(old) = &c.old_relative {
                    add_paths.push(old.clone());
                }
            }
        }
        if add_paths.is_empty() && partial.is_empty() && !request.amend {
            bail!("none of the selected files has changes");
        }

        let index = self.temp_file("commit-index")?;
        let message = self.temp_file("commit-message")?;
        let _cleanup = Cleanup(vec![index.clone(), message.clone()]);
        std::fs::write(&message, request.message.trim_end().as_bytes())?;
        let env_index = [("GIT_INDEX_FILE", index.as_os_str())];
        if head.is_some() {
            self.git.run_env(["read-tree", "HEAD"], &env_index)?;
        }
        if !add_paths.is_empty() {
            let mut args: Vec<&OsStr> = vec!["add".as_ref(), "-A".as_ref(), "--".as_ref()];
            args.extend(add_paths.iter().map(|p| OsStr::new(p.as_str())));
            self.git.run_env(args, &env_index)?;
        }
        for (rel, content) in &partial {
            let mode = self.file_mode(&repo, head, rel);
            let id = self
                .git
                .run_with_input(
                    ["hash-object", "-w", "--stdin", &format!("--path={rel}")],
                    content.as_bytes(),
                )?
                .stdout
                .trim()
                .to_string();
            self.git.run_env(
                [
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("{mode},{id},{rel}"),
                ],
                &env_index,
            )?;
        }
        let mut args: Vec<String> = vec![
            "commit".into(),
            "-q".into(),
            "-F".into(),
            message.to_string_lossy().into_owned(),
        ];
        if request.amend {
            args.push("--amend".into());
            args.push("--allow-empty".into());
        }
        if let Some(author) = request
            .author
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            args.push(format!("--author={author}"));
        }
        self.git.run_env(&args, &env_index)?;
        let new_id = self
            .git
            .run(["rev-parse", "HEAD"])?
            .stdout
            .trim()
            .to_string();
        // The real index takes the committed state of those files, so what
        // was left out shows as unstaged changes.
        let mut synced: Vec<&str> = add_paths.iter().map(String::as_str).collect();
        synced.extend(partial.iter().map(|(r, _)| r.as_str()));
        if !synced.is_empty() {
            let mut args = vec!["reset", "-q", "--"];
            args.extend(synced);
            self.git.run(args)?;
        }
        // Fully committed files leave their changelist.
        if !add_paths.is_empty()
            && let Err(err) =
                lock(&self.changelists).assign(&add_paths, ferro_services::DEFAULT_CHANGELIST)
        {
            tracing::warn!("cannot save changelists: {err:#}");
        }
        Ok(new_id)
    }

    /// The git file mode of `rel`: from `HEAD`, the index, or a regular
    /// file.
    fn file_mode(&self, repo: &gix::Repository, head: Option<ObjectId>, rel: &str) -> String {
        if let Some(head) = head
            && let Ok(tree) = repo::tree_of(repo, head)
            && let Ok(Some((_, mode))) = repo::entry_at(repo, tree, rel)
        {
            return format!("{:o}", mode.value());
        }
        if let Ok(index) = repo.open_index()
            && let Some(e) = index.entry_by_path(as_bstr(rel))
        {
            return format!("{:o}", e.mode.bits());
        }
        "100644".into()
    }

    fn rollback(&self, paths: &[PathBuf]) -> Result<()> {
        let rels: Vec<String> = paths
            .iter()
            .map(|p| self.rel_or_err(p))
            .collect::<Result<_>>()?;
        let repo = self.repo()?;
        let changes = status::status(&repo)?;
        self.rollback_changes(&changes, &rels)
    }

    fn rollback_changes(&self, changes: &[RawChange], rels: &[String]) -> Result<()> {
        let mut restore: Vec<String> = Vec::new();
        let mut unstage: Vec<String> = Vec::new();
        let mut delete: Vec<String> = Vec::new();
        for rel in rels {
            let Some(c) = changes.iter().find(|c| &c.relative == rel) else {
                continue;
            };
            match c.kind {
                ChangeKind::Untracked => delete.push(rel.clone()),
                ChangeKind::Added => {
                    unstage.push(rel.clone());
                    delete.push(rel.clone());
                }
                ChangeKind::Renamed => {
                    unstage.push(rel.clone());
                    delete.push(rel.clone());
                    if let Some(old) = &c.old_relative {
                        restore.push(old.clone());
                    }
                }
                ChangeKind::Modified | ChangeKind::Deleted | ChangeKind::Conflicted => {
                    restore.push(rel.clone())
                }
            }
        }
        if !unstage.is_empty() {
            let mut args = vec!["rm", "-q", "--cached", "-f", "--ignore-unmatch", "--"];
            args.extend(unstage.iter().map(String::as_str));
            self.git.run(args)?;
        }
        for rel in &delete {
            let p = self.absolute(rel);
            if p.is_dir() {
                std::fs::remove_dir_all(&p)?;
            } else if p.exists() {
                std::fs::remove_file(&p).with_context(|| format!("cannot delete {rel}"))?;
            }
        }
        if !restore.is_empty() {
            let mut args = vec!["checkout", "-q", "HEAD", "--"];
            args.extend(restore.iter().map(String::as_str));
            self.git.run(args)?;
        }
        Ok(())
    }

    fn checkout(&self, name: &str) -> Result<()> {
        let name = name.trim();
        let repo = self.repo()?;
        let refs = repo::read_refs(&repo)?;
        if refs
            .iter()
            .any(|r| r.kind == RefKind::Local && r.name == name)
        {
            self.git.run(["switch", name])?;
            return Ok(());
        }
        if refs
            .iter()
            .any(|r| r.kind == RefKind::Remote && r.name == name)
        {
            let local = name.split_once('/').map(|(_, b)| b).unwrap_or(name);
            if refs
                .iter()
                .any(|r| r.kind == RefKind::Local && r.name == local)
            {
                self.git.run(["switch", local])?;
            } else {
                self.git.run(["switch", "-c", local, "--track", name])?;
            }
            return Ok(());
        }
        bail!("no branch named {name}")
    }

    /// Run an operation that may stop with conflicts.
    fn run_conflicting(
        &self,
        args: &[&str],
        progress: Option<VcsOperation>,
        summary: impl FnOnce(&cli::Finished) -> String,
        stopped: &str,
    ) -> Result<OperationOutcome> {
        let out = match progress {
            Some(op) => self.git.run_progress(args, op, &self.report())?,
            None => self.git.try_run(args)?,
        };
        if out.success {
            return Ok(OperationOutcome::done(summary(&out)));
        }
        let repo = self.repo()?;
        if self.has_conflicts(&repo)? || out.text().contains("CONFLICT") {
            return Ok(OperationOutcome {
                summary: stopped.to_string(),
                conflicts: true,
            });
        }
        Err(anyhow!("{}", cli::message(args[0], &out)))
    }

    fn current_name(&self) -> Result<String> {
        let repo = self.repo()?;
        let head = repo::head_state(&repo)?;
        Ok(head
            .branch
            .or_else(|| head.id.map(|id| id.to_string()[..8].to_string()))
            .unwrap_or_else(|| "HEAD".into()))
    }

    fn merge(&self, branch: &str) -> Result<OperationOutcome> {
        let current = self.current_name()?;
        if branch == current {
            bail!("cannot merge {branch} into itself");
        }
        self.run_conflicting(
            &["merge", "--no-edit", branch],
            Some(VcsOperation::Merge),
            |out| {
                let t = out.text();
                if t.contains("Already up to date") {
                    "Already up to date".to_string()
                } else if t.contains("Fast-forward") {
                    format!("Fast-forwarded {current} to {branch}")
                } else {
                    format!("Merged {branch} into {current}")
                }
            },
            &format!(
                "Merging {branch} into {} stopped with conflicts",
                self.current_name()?
            ),
        )
    }

    fn rebase(&self, onto: &str) -> Result<OperationOutcome> {
        let current = self.current_name()?;
        if onto == current {
            bail!("cannot rebase {onto} onto itself");
        }
        self.run_conflicting(
            &["rebase", onto],
            Some(VcsOperation::Rebase),
            |out| {
                if out.text().contains("is up to date") {
                    format!("{current} is up to date with {onto}")
                } else {
                    format!("Rebased {current} onto {onto}")
                }
            },
            &format!("Rebasing {current} onto {onto} stopped with conflicts"),
        )
    }

    fn cherry_pick(&self, ids: &[String]) -> Result<OperationOutcome> {
        if ids.is_empty() {
            bail!("no commits to cherry-pick");
        }
        let ordered = repo::oldest_first(&self.repo()?, ids)?;
        let mut args = vec!["cherry-pick", "-x"];
        args.extend(ordered.iter().map(String::as_str));
        let n = ordered.len();
        self.run_conflicting(
            &args,
            None,
            |_| format!("Cherry-picked {n} commit(s)"),
            "Cherry-pick stopped with conflicts",
        )
    }

    fn revert_commits(&self, ids: &[String]) -> Result<OperationOutcome> {
        if ids.is_empty() {
            bail!("no commits to revert");
        }
        let mut ordered = repo::oldest_first(&self.repo()?, ids)?;
        ordered.reverse();
        let mut args = vec!["revert", "--no-edit"];
        args.extend(ordered.iter().map(String::as_str));
        let n = ordered.len();
        self.run_conflicting(
            &args,
            None,
            |_| format!("Reverted {n} commit(s)"),
            "Revert stopped with conflicts",
        )
    }

    fn continue_operation(&self) -> Result<OperationOutcome> {
        let state = self.repository_state();
        let repo = self.repo()?;
        if state != RepositoryState::Clean && self.has_conflicts(&repo)? {
            bail!("resolve all conflicts first");
        }
        let (args, done): (&[&str], &str) = match state {
            RepositoryState::Clean => bail!("no operation is in progress"),
            RepositoryState::Merging => (&["commit", "--no-edit"], "Merge completed"),
            RepositoryState::Rebasing { .. } => (&["rebase", "--continue"], "Rebase completed"),
            RepositoryState::CherryPicking => {
                (&["cherry-pick", "--continue"], "Cherry-pick completed")
            }
            RepositoryState::Reverting => (&["revert", "--continue"], "Revert completed"),
            RepositoryState::Bisecting => bail!("bisecting has nothing to continue"),
        };
        let outcome = self.run_conflicting(
            args,
            None,
            |_| done.to_string(),
            "Stopped with conflicts again",
        )?;
        if !outcome.conflicts
            && self.repository_state() != RepositoryState::Clean
            && self.has_conflicts(&self.repo()?)?
        {
            return Ok(OperationOutcome {
                summary: "Stopped with conflicts again".into(),
                conflicts: true,
            });
        }
        Ok(outcome)
    }

    fn abort_operation(&self) -> Result<()> {
        let args: &[&str] = match self.repository_state() {
            RepositoryState::Clean => bail!("no operation is in progress"),
            RepositoryState::Merging => &["merge", "--abort"],
            RepositoryState::Rebasing { .. } => &["rebase", "--abort"],
            RepositoryState::CherryPicking => &["cherry-pick", "--abort"],
            RepositoryState::Reverting => &["revert", "--abort"],
            RepositoryState::Bisecting => &["bisect", "reset"],
        };
        self.git.run(args)?;
        Ok(())
    }

    fn fetch(&self) -> Result<OperationOutcome> {
        let remotes = self.remotes()?;
        if remotes.is_empty() {
            bail!("the repository has no remotes");
        }
        let out = self.git.run_progress(
            ["fetch", "--all", "--prune", "--progress"],
            VcsOperation::Fetch,
            &self.report(),
        )?;
        if !out.success {
            bail!("{}", cli::message("fetch", &out));
        }
        let updates = out.stderr.lines().filter(|l| l.contains(" -> ")).count();
        let names: Vec<&str> = remotes.iter().map(|r| r.name.as_str()).collect();
        Ok(OperationOutcome::done(if updates == 0 {
            "Everything is up to date".to_string()
        } else {
            format!("Fetched {updates} update(s) from {}", names.join(", "))
        }))
    }

    fn pull(&self, rebase: bool) -> Result<OperationOutcome> {
        let repo = self.repo()?;
        let head = repo::head_state(&repo)?;
        let Some(branch) = head.branch.clone() else {
            bail!("HEAD is detached; check out a branch to pull");
        };
        let config = repo.config_snapshot();
        let Some(upstream) = upstream_of(&config, &branch) else {
            bail!("the branch {branch} has no upstream branch; push it first or set one");
        };
        let before = head.id;
        let mode = if rebase { "--rebase" } else { "--no-rebase" };
        let outcome = self.run_conflicting(
            &["pull", "--progress", "--no-edit", mode],
            Some(VcsOperation::Pull),
            |_| String::new(),
            &format!("Updating {branch} from {upstream} stopped with conflicts"),
        )?;
        if outcome.conflicts {
            return Ok(outcome);
        }
        let repo = self.repo()?;
        let after = self.head_id(&repo)?;
        let summary = match (before, after) {
            (b, a) if b == a => "Already up to date".to_string(),
            (Some(b), Some(a)) => {
                let (new, _) = repo::ahead_behind(&repo, a, b)?;
                if rebase {
                    format!("Rebased {branch} onto {upstream} ({new} new commit(s))")
                } else {
                    format!("Pulled {new} commit(s) from {upstream}")
                }
            }
            _ => format!("Updated {branch} from {upstream}"),
        };
        Ok(OperationOutcome::done(summary))
    }

    fn push(&self, options: PushOptions) -> Result<OperationOutcome> {
        let repo = self.repo()?;
        let head = repo::head_state(&repo)?;
        let Some(branch) = head.branch.clone() else {
            bail!("HEAD is detached; check out a branch to push");
        };
        let config = repo.config_snapshot();
        let remote_cfg = config
            .string(format!("branch.{branch}.remote").as_str())
            .map(|s| s.to_str_lossy().into_owned());
        let merge_cfg = config
            .string(format!("branch.{branch}.merge").as_str())
            .map(|s| s.to_str_lossy().into_owned());
        let mut args: Vec<String> = vec!["push".into(), "--progress".into()];
        if options.force {
            args.push("--force-with-lease".into());
        }
        if options.tags {
            args.push("--tags".into());
        }
        let (remote, target, ahead) = match (remote_cfg, merge_cfg) {
            (Some(remote), Some(merge)) if remote != "." => {
                let short = merge
                    .strip_prefix("refs/heads/")
                    .unwrap_or(&merge)
                    .to_string();
                let ahead = self
                    .branch_list(&repo)?
                    .into_iter()
                    .find(|b| !b.is_remote && b.name == branch)
                    .map(|b| b.ahead);
                args.push(remote.clone());
                args.push(format!("{branch}:{merge}"));
                (remote, short, ahead)
            }
            _ => {
                let remotes = self.remotes()?;
                let remote = options
                    .remote
                    .clone()
                    .or_else(|| {
                        remotes
                            .iter()
                            .find(|r| r.name == "origin")
                            .map(|r| r.name.clone())
                    })
                    .or_else(|| (remotes.len() == 1).then(|| remotes[0].name.clone()))
                    .ok_or_else(|| anyhow!("choose a remote to push {branch} to"))?;
                args.push("-u".into());
                args.push(remote.clone());
                args.push(branch.clone());
                (remote, branch.clone(), None)
            }
        };
        let out = self
            .git
            .run_progress(&args, VcsOperation::Push, &self.report())?;
        if !out.success {
            let text = out.text();
            if text.contains("[rejected]")
                || text.contains("non-fast-forward")
                || text.contains("fetch first")
                || text.contains("stale info")
            {
                bail!(
                    "push to {remote}/{target} was rejected: the remote has commits you do not have; pull first\n{}",
                    cli::meaningful(&out.stderr)
                );
            }
            bail!("{}", cli::message("push", &out));
        }
        let summary = if out.text().contains("Everything up-to-date") {
            "Everything is up to date".to_string()
        } else {
            match ahead {
                Some(n) => format!("Pushed {n} commit(s) to {remote}/{target}"),
                None => format!("Pushed {branch} to {remote}/{target}"),
            }
        };
        Ok(OperationOutcome::done(summary))
    }

    fn stash(&self, message: &str, include_untracked: bool) -> Result<()> {
        let mut args = vec!["stash", "push"];
        if include_untracked {
            args.push("--include-untracked");
        }
        let message = message.trim();
        if !message.is_empty() {
            args.push("-m");
            args.push(message);
        }
        let out = self.git.run(args)?;
        if out.text().contains("No local changes to save") {
            bail!("there are no local changes to stash");
        }
        Ok(())
    }

    fn unstash(&self, index: usize, pop: bool) -> Result<OperationOutcome> {
        let selector = format!("stash@{{{index}}}");
        let verb = if pop { "pop" } else { "apply" };
        self.run_conflicting(
            &["stash", verb, &selector],
            None,
            |_| format!("Applied {selector}"),
            &format!("Applying {selector} stopped with conflicts"),
        )
    }

    // --- shelf ----------------------------------------------------------------

    fn shelf_dir(&self) -> PathBuf {
        self.git_dir.join("ferroide").join("shelf")
    }

    fn shelves(&self) -> Result<Vec<Shelf>> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(self.shelf_dir()) else {
            return Ok(out);
        };
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            if let Some(shelf) = read_shelf(&entry.path(), &id) {
                out.push(shelf);
            }
        }
        out.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.id.cmp(&a.id)));
        Ok(out)
    }

    fn shelve(&self, name: &str, paths: &[PathBuf]) -> Result<Shelf> {
        let rels: Vec<String> = paths
            .iter()
            .map(|p| self.rel_or_err(p))
            .collect::<Result<_>>()?;
        let repo = self.repo()?;
        let changes = status::status(&repo)?;
        let mut files: Vec<String> = Vec::new();
        for c in changes.iter().filter(|c| rels.contains(&c.relative)) {
            if c.kind == ChangeKind::Conflicted {
                bail!("{} has merge conflicts", c.relative);
            }
            files.push(c.relative.clone());
            if let Some(old) = &c.old_relative {
                files.push(old.clone());
            }
        }
        if files.is_empty() {
            bail!("the selected files have no changes to shelve");
        }
        let base = match self.head_id(&repo)? {
            Some(id) => id.to_string(),
            None => EMPTY_TREE.to_string(),
        };
        // Stage everything of those files in a copy of the index, so new
        // files are in the patch too.
        let index = self.temp_file("shelf-index")?;
        let _cleanup = Cleanup(vec![index.clone()]);
        let real_index = repo.index_path();
        if real_index.exists() {
            std::fs::copy(&real_index, &index)?;
        }
        let env_index = [("GIT_INDEX_FILE", index.as_os_str())];
        let mut add = vec!["add", "-A", "--"];
        add.extend(files.iter().map(String::as_str));
        self.git.run_env(add, &env_index)?;
        let mut diff = vec![
            "diff",
            "--cached",
            "--binary",
            "--no-ext-diff",
            "--full-index",
            base.as_str(),
            "--",
        ];
        diff.extend(files.iter().map(String::as_str));
        let patch = self.git.run_env(diff, &env_index)?.stdout;

        let timestamp = unix_now();
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut id = format!("{millis}");
        let mut n = 1;
        while self.shelf_dir().join(&id).exists() {
            id = format!("{millis}-{n}");
            n += 1;
        }
        let dir = self.shelf_dir().join(&id);
        std::fs::create_dir_all(&dir)?;
        let name = if name.trim().is_empty() {
            format!("Shelved {}", files.len())
        } else {
            name.trim().to_string()
        };
        let shelf = Shelf {
            id,
            name,
            timestamp,
            files: files.clone(),
        };
        std::fs::write(dir.join("patch.diff"), patch.as_bytes())?;
        std::fs::write(
            dir.join("shelf.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "name": shelf.name,
                "timestamp": shelf.timestamp,
                "files": shelf.files,
            }))?,
        )?;
        self.rollback_changes(&changes, &rels)?;
        Ok(shelf)
    }

    fn unshelve(&self, id: &str, remove: bool) -> Result<OperationOutcome> {
        let dir = self.shelf_dir().join(id);
        let shelf = read_shelf(&dir, id).ok_or_else(|| anyhow!("no shelf {id}"))?;
        let patch = dir.join("patch.diff");
        let patch_arg = patch.to_string_lossy().into_owned();
        let three_way =
            self.git
                .try_run(["apply", "--3way", "--whitespace=nowarn", patch_arg.as_str()])?;
        let mut conflicts = false;
        if three_way.success {
            // Applied through the index: leave modifications unstaged,
            // new files added.
            let repo = self.repo()?;
            let head = self.head_id(&repo)?;
            let in_head: Vec<&str> = shelf
                .files
                .iter()
                .filter(|f| {
                    head.is_some_and(|h| repo::blob_at(&repo, h, f).ok().flatten().is_some())
                })
                .map(String::as_str)
                .collect();
            if !in_head.is_empty() {
                let mut args = vec!["reset", "-q", "--"];
                args.extend(in_head);
                self.git.run(args)?;
            }
        } else if self.has_conflicts(&self.repo()?)? {
            conflicts = true;
        } else {
            let plain = self
                .git
                .try_run(["apply", "--whitespace=nowarn", patch_arg.as_str()])?;
            if !plain.success {
                bail!(
                    "the shelf does not apply: {}",
                    cli::message("apply", &plain)
                );
            }
        }
        if remove && !conflicts {
            std::fs::remove_dir_all(&dir)?;
        }
        Ok(if conflicts {
            OperationOutcome {
                summary: format!("Unshelving {} stopped with conflicts", shelf.name),
                conflicts: true,
            }
        } else {
            OperationOutcome::done(format!("Unshelved {}", shelf.name))
        })
    }
}

/// Removes temporary files when dropped.
struct Cleanup(Vec<PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn read_shelf(dir: &Path, id: &str) -> Option<Shelf> {
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("shelf.json")).ok()?).ok()?;
    Some(Shelf {
        id: id.to_string(),
        name: meta.get("name")?.as_str()?.to_string(),
        timestamp: meta.get("timestamp").and_then(|t| t.as_i64()).unwrap_or(0),
        files: meta
            .get("files")
            .and_then(|f| f.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|f| f.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
    })
}

/// The upstream of a local branch as a short name (`origin/main`, or a
/// local branch for `remote = .`).
fn upstream_of(config: &gix::config::Snapshot<'_>, branch: &str) -> Option<String> {
    let remote = config.string(format!("branch.{branch}.remote").as_str())?;
    let merge = config.string(format!("branch.{branch}.merge").as_str())?;
    let remote = remote.to_str_lossy();
    let merge = merge.to_str_lossy();
    let short = merge.strip_prefix("refs/heads/").unwrap_or(&merge);
    Some(if remote == "." {
        short.to_string()
    } else {
        format!("{remote}/{short}")
    })
}

fn file_diff(relative: String, old: Option<Vec<u8>>, new: Option<Vec<u8>>) -> FileDiff {
    let binary = old.as_deref().is_some_and(textdiff::is_binary)
        || new.as_deref().is_some_and(textdiff::is_binary);
    let old_text = old.as_deref().map(repo::text);
    let new_text = new.as_deref().map(repo::text);
    let patch = if binary {
        let mut p = format!("diff --git a/{relative} b/{relative}\n");
        if old.is_none() {
            p.push_str("new file mode 100644\n");
        } else if new.is_none() {
            p.push_str("deleted file mode 100644\n");
        }
        p.push_str(&format!(
            "Binary files {} and {} differ\n",
            if old.is_some() {
                format!("a/{relative}")
            } else {
                "/dev/null".into()
            },
            if new.is_some() {
                format!("b/{relative}")
            } else {
                "/dev/null".into()
            },
        ));
        p
    } else {
        textdiff::unified_patch(&relative, old_text.as_deref(), new_text.as_deref())
    };
    FileDiff {
        relative,
        old_text: old_text.unwrap_or_default(),
        new_text: new_text.unwrap_or_default(),
        patch,
    }
}

/// Clone `url` into `directory/<name>` (the name comes from the URL) and
/// return that folder. Works without a repository.
pub fn clone_repository(
    git: &Path,
    url: &str,
    directory: &Path,
    report: &dyn Fn(VcsEvent),
) -> Result<PathBuf> {
    let url = url.trim();
    let name = url
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', ':', '\\'])
        .next()
        .unwrap_or_default()
        .trim_end_matches(".git")
        .to_string();
    if url.is_empty() {
        bail!("no repository URL given");
    }
    if name.is_empty() {
        bail!("cannot tell the repository name from {url}");
    }
    let target = directory.join(&name);
    if target.exists()
        && std::fs::read_dir(&target)
            .map(|mut d| d.next().is_some())
            .unwrap_or(true)
    {
        bail!("{} already exists and is not empty", target.display());
    }
    std::fs::create_dir_all(directory)
        .with_context(|| format!("cannot create {}", directory.display()))?;
    let mut cmd = cli::command(git, Some(directory));
    cmd.args(["clone", "--progress", "--", url]).arg(&target);
    let out = cli::run_progress(cmd, git, VcsOperation::Clone, report)?;
    if !out.success {
        bail!("{}", cli::message("clone", &out));
    }
    Ok(target)
}

impl VcsService for GitVcsService {
    fn current_branch(&self) -> BoxFuture<'static, Result<Branch>> {
        self.read(|inner| inner.current_branch())
    }

    fn branches(&self) -> BoxFuture<'static, Result<Vec<Branch>>> {
        self.read(|inner| inner.branch_list(&inner.repo()?))
    }

    fn checkout(&self, name: &str) -> BoxFuture<'static, Result<()>> {
        let name = name.to_string();
        self.write(move |inner| inner.checkout(&name))
    }

    fn changes(&self) -> BoxFuture<'static, Result<Vec<FileChange>>> {
        self.read(|inner| inner.changes())
    }

    fn log(&self, limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>> {
        self.read(move |inner| {
            log::page(
                &inner.repo()?,
                &inner.graph,
                &LogFilter::default(),
                0,
                limit,
            )
        })
    }

    fn diff(&self, path: &Path) -> BoxFuture<'static, Result<FileDiff>> {
        let path = path.to_path_buf();
        self.read(move |inner| inner.diff(&path))
    }

    fn line_changes(&self, path: &Path, text: &str) -> Vec<LineChange> {
        self.inner.line_changes(path, text)
    }

    fn conflicts(&self) -> BoxFuture<'static, Result<Vec<MergeConflict>>> {
        self.read(|inner| inner.conflicts())
    }

    fn resolve_conflict(&self, path: &Path, text: &str) -> BoxFuture<'static, Result<()>> {
        let path = path.to_path_buf();
        let text = text.to_string();
        self.write(move |inner| {
            let rel = inner.rel_or_err(&path)?;
            if text.lines().any(|l| l.starts_with("<<<<<<<"))
                && text.lines().any(|l| l.starts_with(">>>>>>>"))
            {
                bail!("the merged text still has conflict markers");
            }
            std::fs::write(inner.absolute(&rel), text.as_bytes())?;
            inner.git.run(["add", "--", rel.as_str()])?;
            Ok(())
        })
    }

    fn commit(&self, message: &str, paths: &[PathBuf]) -> BoxFuture<'static, Result<String>> {
        self.commit_with(CommitRequest {
            message: message.to_string(),
            paths: paths.to_vec(),
            ..Default::default()
        })
    }

    fn clone_repository(&self, url: &str, directory: &Path) -> BoxFuture<'static, Result<PathBuf>> {
        let url = url.to_string();
        let directory = directory.to_path_buf();
        self.read(move |inner| clone_repository(&inner.git.exe, &url, &directory, &inner.report()))
    }

    // --- Stage 9 -----------------------------------------------------------

    fn repository_root(&self) -> Option<PathBuf> {
        Some(self.inner.workdir.clone())
    }

    fn subscribe(&self) -> Option<async_channel::Receiver<VcsEvent>> {
        let (tx, rx) = async_channel::unbounded();
        lock(&self.inner.subscribers).push(tx);
        Some(rx)
    }

    fn base_text(&self, path: &Path) -> BoxFuture<'static, Result<Option<String>>> {
        let path = path.to_path_buf();
        self.read(move |inner| {
            let rel = inner.rel_or_err(&path)?;
            let repo = inner.repo()?;
            Ok(inner.head_blob(&repo, &rel)?.map(|b| repo::text(&b)))
        })
    }

    fn commit_with(&self, request: CommitRequest) -> BoxFuture<'static, Result<String>> {
        self.write(move |inner| inner.commit_with(request))
    }

    fn last_commit_message(&self) -> BoxFuture<'static, Result<String>> {
        self.read(|inner| {
            let repo = inner.repo()?;
            let head = inner
                .head_id(&repo)?
                .ok_or_else(|| anyhow!("there are no commits"))?;
            let commit = repo.find_commit(head)?;
            Ok(commit.message_raw()?.to_str_lossy().trim().to_string())
        })
    }

    fn rollback(&self, paths: &[PathBuf]) -> BoxFuture<'static, Result<()>> {
        let paths = paths.to_vec();
        self.write(move |inner| inner.rollback(&paths))
    }

    fn changelists(&self) -> Vec<String> {
        lock(&self.inner.changelists).names()
    }

    fn create_changelist(&self, name: &str) -> Result<()> {
        lock(&self.inner.changelists).create(name)?;
        self.inner.changed();
        Ok(())
    }

    fn delete_changelist(&self, name: &str) -> Result<()> {
        lock(&self.inner.changelists).delete(name)?;
        self.inner.changed();
        Ok(())
    }

    fn move_to_changelist(&self, paths: &[PathBuf], name: &str) -> Result<()> {
        let rels: Vec<String> = paths
            .iter()
            .map(|p| self.inner.rel_or_err(p))
            .collect::<Result<_>>()?;
        lock(&self.inner.changelists).assign(&rels, name)?;
        self.inner.changed();
        Ok(())
    }

    fn log_filtered(
        &self,
        filter: LogFilter,
        skip: usize,
        limit: usize,
    ) -> BoxFuture<'static, Result<Vec<Commit>>> {
        self.read(move |inner| log::page(&inner.repo()?, &inner.graph, &filter, skip, limit))
    }

    fn commit_details(&self, id: &str) -> BoxFuture<'static, Result<CommitDetails>> {
        let id = id.to_string();
        self.read(move |inner| inner.commit_details(&id))
    }

    fn commit_diff(&self, id: &str, relative: &str) -> BoxFuture<'static, Result<FileDiff>> {
        let (id, relative) = (id.to_string(), relative.to_string());
        self.read(move |inner| inner.commit_diff(&id, &relative))
    }

    fn file_at(&self, id: &str, relative: &str) -> BoxFuture<'static, Result<Option<String>>> {
        let (id, relative) = (id.to_string(), relative.to_string());
        self.read(move |inner| {
            let repo = inner.repo()?;
            let oid = repo::resolve(&repo, &id)?;
            Ok(repo::blob_at(&repo, oid, &relative)?.map(|b| repo::text(&b)))
        })
    }

    fn blame(&self, path: &Path, text: &str) -> BoxFuture<'static, Result<Vec<BlameLine>>> {
        let path = path.to_path_buf();
        let text = text.to_string();
        self.read(move |inner| inner.blame(&path, &text))
    }

    fn file_history(&self, path: &Path, limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>> {
        let path = path.to_path_buf();
        self.read(move |inner| {
            let rel = inner.rel_or_err(&path)?;
            let repo = inner.repo()?;
            if inner.head_id(&repo)?.is_none() {
                return Ok(Vec::new());
            }
            let filter = LogFilter {
                branch: Some("HEAD".into()),
                path: Some(rel),
                ..Default::default()
            };
            log::page(&repo, &inner.graph, &filter, 0, limit)
        })
    }

    fn create_branch(
        &self,
        name: &str,
        start: Option<&str>,
        checkout: bool,
    ) -> BoxFuture<'static, Result<()>> {
        let name = name.trim().to_string();
        let start = start.map(str::to_string);
        self.write(move |inner| {
            let mut args: Vec<&str> = if checkout {
                vec!["switch", "-c", &name]
            } else {
                vec!["branch", &name]
            };
            if let Some(start) = &start {
                if checkout
                    && inner
                        .repo()
                        .ok()
                        .and_then(|r| repo::read_refs(&r).ok())
                        .is_some_and(|refs| {
                            refs.iter()
                                .any(|r| r.kind == RefKind::Remote && &r.name == start)
                        })
                {
                    args.push("--no-track");
                }
                args.push(start);
            }
            inner.git.run(args)?;
            Ok(())
        })
    }

    fn delete_branch(&self, name: &str, force: bool) -> BoxFuture<'static, Result<()>> {
        let name = name.trim().to_string();
        self.write(move |inner| {
            let refs = repo::read_refs(&inner.repo()?)?;
            let is_local = refs
                .iter()
                .any(|r| r.kind == RefKind::Local && r.name == name);
            let remote = refs
                .iter()
                .find(|r| r.kind == RefKind::Remote && r.name == name);
            if !is_local && let Some(remote) = remote {
                // A remote branch is deleted on the remote.
                let (remote_name, branch) = remote
                    .name
                    .split_once('/')
                    .ok_or_else(|| anyhow!("bad remote branch {name}"))?;
                let out = inner.git.run_progress(
                    ["push", "--progress", remote_name, "--delete", branch],
                    VcsOperation::Push,
                    &inner.report(),
                )?;
                if !out.success {
                    bail!("{}", cli::message("push", &out));
                }
                return Ok(());
            }
            inner
                .git
                .run(["branch", if force { "-D" } else { "-d" }, name.as_str()])?;
            Ok(())
        })
    }

    fn rename_branch(&self, old: &str, new: &str) -> BoxFuture<'static, Result<()>> {
        let (old, new) = (old.trim().to_string(), new.trim().to_string());
        self.write(move |inner| {
            inner
                .git
                .run(["branch", "-m", old.as_str(), new.as_str()])?;
            Ok(())
        })
    }

    fn checkout_revision(&self, id: &str) -> BoxFuture<'static, Result<()>> {
        let id = id.trim().to_string();
        self.write(move |inner| {
            inner.git.run(["switch", "--detach", id.as_str()])?;
            Ok(())
        })
    }

    fn create_tag(&self, name: &str, id: &str) -> BoxFuture<'static, Result<()>> {
        let (name, id) = (name.trim().to_string(), id.trim().to_string());
        self.write(move |inner| {
            inner.git.run(["tag", name.as_str(), id.as_str()])?;
            Ok(())
        })
    }

    fn merge(&self, branch: &str) -> BoxFuture<'static, Result<OperationOutcome>> {
        let branch = branch.trim().to_string();
        self.write(move |inner| inner.merge(&branch))
    }

    fn rebase(&self, onto: &str) -> BoxFuture<'static, Result<OperationOutcome>> {
        let onto = onto.trim().to_string();
        self.write(move |inner| inner.rebase(&onto))
    }

    fn cherry_pick(&self, ids: &[String]) -> BoxFuture<'static, Result<OperationOutcome>> {
        let ids = ids.to_vec();
        self.write(move |inner| inner.cherry_pick(&ids))
    }

    fn revert_commits(&self, ids: &[String]) -> BoxFuture<'static, Result<OperationOutcome>> {
        let ids = ids.to_vec();
        self.write(move |inner| inner.revert_commits(&ids))
    }

    fn reset(&self, id: &str, mode: ResetMode) -> BoxFuture<'static, Result<()>> {
        let id = id.trim().to_string();
        self.write(move |inner| {
            let mode = match mode {
                ResetMode::Soft => "--soft",
                ResetMode::Mixed => "--mixed",
                ResetMode::Hard => "--hard",
                ResetMode::Keep => "--keep",
            };
            inner.git.run(["reset", "-q", mode, id.as_str()])?;
            Ok(())
        })
    }

    fn repository_state(&self) -> BoxFuture<'static, Result<RepositoryState>> {
        self.read(|inner| Ok(inner.repository_state()))
    }

    fn continue_operation(&self) -> BoxFuture<'static, Result<OperationOutcome>> {
        self.write(|inner| inner.continue_operation())
    }

    fn abort_operation(&self) -> BoxFuture<'static, Result<()>> {
        self.write(|inner| inner.abort_operation())
    }

    fn remotes(&self) -> BoxFuture<'static, Result<Vec<Remote>>> {
        self.read(|inner| inner.remotes())
    }

    fn fetch(&self) -> BoxFuture<'static, Result<OperationOutcome>> {
        self.write(|inner| inner.fetch())
    }

    fn pull(&self, rebase: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        self.write(move |inner| inner.pull(rebase))
    }

    fn push(&self, options: PushOptions) -> BoxFuture<'static, Result<OperationOutcome>> {
        self.write(move |inner| inner.push(options))
    }

    fn stashes(&self) -> BoxFuture<'static, Result<Vec<Stash>>> {
        self.read(|inner| inner.stashes())
    }

    fn stash(&self, message: &str, include_untracked: bool) -> BoxFuture<'static, Result<()>> {
        let message = message.to_string();
        self.write(move |inner| inner.stash(&message, include_untracked))
    }

    fn unstash(&self, index: usize, pop: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        self.write(move |inner| inner.unstash(index, pop))
    }

    fn drop_stash(&self, index: usize) -> BoxFuture<'static, Result<()>> {
        self.write(move |inner| {
            inner
                .git
                .run(["stash", "drop", "-q", &format!("stash@{{{index}}}")])?;
            Ok(())
        })
    }

    fn shelves(&self) -> BoxFuture<'static, Result<Vec<Shelf>>> {
        self.read(|inner| inner.shelves())
    }

    fn shelve(&self, name: &str, paths: &[PathBuf]) -> BoxFuture<'static, Result<Shelf>> {
        let name = name.to_string();
        let paths = paths.to_vec();
        self.write(move |inner| inner.shelve(&name, &paths))
    }

    fn unshelve(&self, id: &str, remove: bool) -> BoxFuture<'static, Result<OperationOutcome>> {
        let id = id.to_string();
        self.write(move |inner| inner.unshelve(&id, remove))
    }

    fn delete_shelf(&self, id: &str) -> BoxFuture<'static, Result<()>> {
        let id = id.to_string();
        self.write(move |inner| {
            let dir = inner.shelf_dir().join(&id);
            if !dir.join("shelf.json").exists() || id.contains(['/', '\\', '.']) {
                bail!("no shelf {id}");
            }
            std::fs::remove_dir_all(dir)?;
            Ok(())
        })
    }

    fn shelf_patch(&self, id: &str) -> BoxFuture<'static, Result<String>> {
        let id = id.to_string();
        self.read(move |inner| {
            if id.contains(['/', '\\', '.']) {
                bail!("no shelf {id}");
            }
            std::fs::read_to_string(inner.shelf_dir().join(&id).join("patch.diff"))
                .map_err(|_| anyhow!("no shelf {id}"))
        })
    }
}

/// The VCS service of a project that is not under version control: empty
/// answers and no repository root, so views show their "not under version
/// control" state. Cloning still works.
#[derive(Debug, Clone, Default)]
pub struct NoRepository {
    pub git: Option<PathBuf>,
}

impl NoRepository {
    fn none<T: Send + 'static>(&self) -> BoxFuture<'static, Result<T>> {
        Box::pin(async { bail!("the project is not under version control") })
    }
}

impl VcsService for NoRepository {
    fn current_branch(&self) -> BoxFuture<'static, Result<Branch>> {
        self.none()
    }

    fn branches(&self) -> BoxFuture<'static, Result<Vec<Branch>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn checkout(&self, _name: &str) -> BoxFuture<'static, Result<()>> {
        self.none()
    }

    fn changes(&self) -> BoxFuture<'static, Result<Vec<FileChange>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn log(&self, _limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn diff(&self, _path: &Path) -> BoxFuture<'static, Result<FileDiff>> {
        self.none()
    }

    fn line_changes(&self, _path: &Path, _text: &str) -> Vec<LineChange> {
        Vec::new()
    }

    fn conflicts(&self) -> BoxFuture<'static, Result<Vec<MergeConflict>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn resolve_conflict(&self, _path: &Path, _text: &str) -> BoxFuture<'static, Result<()>> {
        self.none()
    }

    fn commit(&self, _message: &str, _paths: &[PathBuf]) -> BoxFuture<'static, Result<String>> {
        self.none()
    }

    fn clone_repository(&self, url: &str, directory: &Path) -> BoxFuture<'static, Result<PathBuf>> {
        let git = self.git.clone().unwrap_or_else(|| PathBuf::from("git"));
        let url = url.to_string();
        let directory = directory.to_path_buf();
        Box::pin(smol::unblock(move || {
            clone_repository(&git, &url, &directory, &|_| {})
        }))
    }

    fn base_text(&self, _path: &Path) -> BoxFuture<'static, Result<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn log_filtered(
        &self,
        _filter: LogFilter,
        _skip: usize,
        _limit: usize,
    ) -> BoxFuture<'static, Result<Vec<Commit>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn file_history(&self, _path: &Path, _limit: usize) -> BoxFuture<'static, Result<Vec<Commit>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn blame(&self, _path: &Path, _text: &str) -> BoxFuture<'static, Result<Vec<BlameLine>>> {
        self.none()
    }
}
