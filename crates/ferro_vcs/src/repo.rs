//! Reading the repository with `gix`: `HEAD`, refs and their decorations,
//! commits, blobs and trees, ahead/behind counts and tree diffs.

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet},
};

use anyhow::{Context as _, Result, anyhow};
use ferro_services::{ChangeKind, Commit, CommitFile};
use gix::{
    ObjectId,
    bstr::{BStr, ByteSlice as _},
    objs::FindExt as _,
};

/// Where `HEAD` points.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HeadState {
    /// The commit, `None` on an unborn branch.
    pub id: Option<ObjectId>,
    /// The short branch name, `None` when detached.
    pub branch: Option<String>,
}

pub(crate) fn head_state(repo: &gix::Repository) -> Result<HeadState> {
    let head = repo.head()?;
    let branch = head
        .referent_name()
        .map(|n| n.shorten().to_str_lossy().into_owned());
    let id = head.id().map(|id| id.detach());
    Ok(HeadState { id, branch })
}

/// A ref pointing at a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RefKind {
    Local,
    Remote,
    Tag,
}

#[derive(Debug, Clone)]
pub(crate) struct RefInfo {
    /// `main`, `origin/main`, `v1.0`.
    pub name: String,
    pub kind: RefKind,
    /// The peeled commit.
    pub target: ObjectId,
}

/// All branches and tags (peeled to commits), without symbolic refs such
/// as `origin/HEAD` and without the stash.
pub(crate) fn read_refs(repo: &gix::Repository) -> Result<Vec<RefInfo>> {
    let mut out = Vec::new();
    let platform = repo.references()?;
    for r in platform.all()? {
        let mut r = r.map_err(|e| anyhow!("cannot read a ref: {e}"))?;
        if matches!(r.target(), gix::refs::TargetRef::Symbolic(_)) {
            continue;
        }
        let full = r.name().as_bstr().to_str_lossy().into_owned();
        let (kind, name) = if let Some(n) = full.strip_prefix("refs/heads/") {
            (RefKind::Local, n.to_string())
        } else if let Some(n) = full.strip_prefix("refs/remotes/") {
            (RefKind::Remote, n.to_string())
        } else if let Some(n) = full.strip_prefix("refs/tags/") {
            (RefKind::Tag, n.to_string())
        } else {
            continue;
        };
        let Ok(id) = r.peel_to_id() else { continue };
        let id = id.detach();
        // Tags of trees or blobs are not in the graph.
        let is_commit = repo
            .find_header(id)
            .map(|h| h.kind() == gix::object::Kind::Commit)
            .unwrap_or(false);
        if !is_commit {
            continue;
        }
        out.push(RefInfo {
            name,
            kind,
            target: id,
        });
    }
    Ok(out)
}

/// `git log --decorate` labels by commit.
pub(crate) fn decorations(refs: &[RefInfo], head: &HeadState) -> HashMap<ObjectId, Vec<String>> {
    let mut map: HashMap<ObjectId, Vec<String>> = HashMap::new();
    if let (Some(id), None) = (head.id, &head.branch) {
        map.entry(id).or_default().push("HEAD".into());
    }
    let order = [RefKind::Local, RefKind::Tag, RefKind::Remote];
    for kind in order {
        for r in refs.iter().filter(|r| r.kind == kind) {
            let label = match kind {
                RefKind::Local if head.branch.as_deref() == Some(&r.name) => {
                    format!("HEAD -> {}", r.name)
                }
                RefKind::Tag => format!("tag: {}", r.name),
                _ => r.name.clone(),
            };
            let labels = map.entry(r.target).or_default();
            if label.starts_with("HEAD -> ") {
                labels.insert(0, label);
            } else {
                labels.push(label);
            }
        }
    }
    map
}

/// Parse a full or abbreviated id, or any revision (`main`, `HEAD~2`).
pub(crate) fn resolve(repo: &gix::Repository, rev: &str) -> Result<ObjectId> {
    let rev = rev.trim();
    if rev.is_empty() {
        anyhow::bail!("no revision given");
    }
    let spec = repo
        .rev_parse_single(rev)
        .map_err(|e| anyhow!("unknown revision {rev}: {e}"))?;
    let id = spec
        .object()
        .map_err(|e| anyhow!("unknown revision {rev}: {e}"))?
        .peel_tags_to_end()
        .map_err(|e| anyhow!("unknown revision {rev}: {e}"))?
        .id;
    Ok(id)
}

/// Header data of a commit for the graph: parents and committer time.
pub(crate) fn graph_node(
    repo: &gix::Repository,
    id: &ObjectId,
    buf: &mut Vec<u8>,
) -> Result<(Vec<ObjectId>, i64)> {
    let iter = repo
        .objects
        .find_commit_iter(id, buf)
        .with_context(|| format!("cannot read commit {id}"))?;
    let mut parents = Vec::with_capacity(1);
    let mut time = 0;
    for token in iter {
        match token {
            Ok(gix::objs::commit::ref_iter::Token::Parent { id }) => parents.push(id),
            Ok(gix::objs::commit::ref_iter::Token::Committer { signature }) => {
                time = signature.seconds();
                break;
            }
            Ok(_) => {}
            Err(e) => return Err(anyhow!("cannot parse commit {id}: {e}")),
        }
    }
    Ok((parents, time))
}

/// Parents and committer times for graph walks: from the commit-graph file
/// when the repository has one (as git does), else from the objects.
pub(crate) struct GraphReader<'r> {
    repo: &'r gix::Repository,
    graph: Option<gix::commitgraph::Graph>,
    buf: Vec<u8>,
}

impl<'r> GraphReader<'r> {
    pub fn new(repo: &'r gix::Repository) -> Self {
        Self {
            repo,
            graph: repo.commit_graph_if_enabled().ok().flatten(),
            buf: Vec::new(),
        }
    }

    pub fn node(&mut self, id: &ObjectId) -> Result<(Vec<ObjectId>, i64)> {
        if let Some(graph) = &self.graph
            && let Some(commit) = graph.commit_by_id(id)
        {
            let parents: Option<Vec<ObjectId>> = commit
                .iter_parents()
                .map(|p| p.ok().map(|pos| graph.id_at(pos).to_owned()))
                .collect();
            if let Some(parents) = parents {
                return Ok((parents, commit.committer_timestamp() as i64));
            }
        }
        graph_node(self.repo, id, &mut self.buf)
    }
}

/// Everything about a commit except refs and files.
pub(crate) struct CommitData {
    pub commit: Commit,
    pub author_email: String,
    pub committer: String,
    pub committer_timestamp: i64,
    pub tree: ObjectId,
}

pub(crate) fn commit_data(
    repo: &gix::Repository,
    id: &ObjectId,
    buf: &mut Vec<u8>,
) -> Result<CommitData> {
    let c = repo
        .objects
        .find_commit(id, buf)
        .with_context(|| format!("cannot read commit {id}"))?;
    let message = c.message.to_str_lossy();
    let message = message.trim();
    let (subject, body) = match message.split_once('\n') {
        Some((s, b)) => (s.trim().to_string(), b.trim().to_string()),
        None => (message.to_string(), String::new()),
    };
    let author = c.author().map_err(|e| anyhow!("{e}"))?;
    let committer = c.committer().map_err(|e| anyhow!("{e}"))?;
    Ok(CommitData {
        commit: Commit {
            id: id.to_string(),
            parents: c.parents().map(|p| p.to_string()).collect(),
            author: author.name.to_str_lossy().trim().to_string(),
            timestamp: author.seconds(),
            subject,
            body,
            refs: Vec::new(),
            files: Vec::new(),
        },
        author_email: author.email.to_str_lossy().trim().to_string(),
        committer: committer.name.to_str_lossy().trim().to_string(),
        committer_timestamp: committer.seconds(),
        tree: c.tree(),
    })
}

pub(crate) fn tree_of(repo: &gix::Repository, commit: ObjectId) -> Result<ObjectId> {
    let mut buf = Vec::new();
    let mut iter = repo.objects.find_commit_iter(&commit, &mut buf)?;
    iter.tree_id().map_err(|e| anyhow!("{e}"))
}

/// The id and mode of `rel` (a file or folder) in `tree`, if present.
pub(crate) fn entry_at(
    repo: &gix::Repository,
    tree: ObjectId,
    rel: &str,
) -> Result<Option<(ObjectId, gix::objs::tree::EntryMode)>> {
    let rel = rel.trim_matches('/');
    if rel.is_empty() {
        return Ok(Some((tree, gix::objs::tree::EntryKind::Tree.into())));
    }
    let tree = repo.find_tree(tree)?;
    let entry = tree.lookup_entry(rel.split('/'))?;
    Ok(entry.map(|e| (e.object_id(), e.mode())))
}

/// The bytes of `rel` at `commit`, `None` when it is not a file there.
pub(crate) fn blob_at(
    repo: &gix::Repository,
    commit: ObjectId,
    rel: &str,
) -> Result<Option<Vec<u8>>> {
    let tree = tree_of(repo, commit)?;
    match entry_at(repo, tree, rel)? {
        Some((id, mode)) if mode.is_blob() || mode.is_link() => {
            Ok(Some(repo.find_blob(id)?.take_data()))
        }
        _ => Ok(None),
    }
}

pub(crate) fn blob(repo: &gix::Repository, id: ObjectId) -> Result<Vec<u8>> {
    Ok(repo.find_blob(id)?.take_data())
}

pub(crate) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Whether `commit` changed `rel` (a file or folder) against its parents:
/// the entry differs from the first parent; for a merge, from every
/// parent (git's default history simplification).
pub(crate) fn touches(
    repo: &gix::Repository,
    commit_tree: ObjectId,
    parent_trees: &[ObjectId],
    rel: &str,
) -> Result<bool> {
    let mine = entry_at(repo, commit_tree, rel)?.map(|e| e.0);
    if parent_trees.is_empty() {
        return Ok(mine.is_some());
    }
    for parent in parent_trees {
        if entry_at(repo, *parent, rel)?.map(|e| e.0) == mine {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Files changed by `commit` against its first parent (or the empty tree),
/// with renames.
pub(crate) fn commit_files(repo: &gix::Repository, commit: ObjectId) -> Result<Vec<CommitFile>> {
    let c = repo.find_commit(commit)?;
    let new_tree = c.tree()?;
    let old_tree = match c.parent_ids().next() {
        Some(p) => repo.find_commit(p)?.tree()?,
        None => repo.empty_tree(),
    };
    let changes = repo.diff_tree_to_tree(&old_tree, &new_tree, None)?;
    let mut out = Vec::new();
    use gix::object::tree::diff::ChangeDetached as C;
    for change in changes {
        let file = match change {
            C::Addition {
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => CommitFile {
                relative: location.to_str_lossy().into_owned(),
                kind: ChangeKind::Added,
                old_relative: None,
            },
            C::Deletion {
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => CommitFile {
                relative: location.to_str_lossy().into_owned(),
                kind: ChangeKind::Deleted,
                old_relative: None,
            },
            C::Modification {
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => CommitFile {
                relative: location.to_str_lossy().into_owned(),
                kind: ChangeKind::Modified,
                old_relative: None,
            },
            C::Rewrite {
                source_location,
                location,
                entry_mode,
                copy,
                ..
            } if !entry_mode.is_tree() => CommitFile {
                relative: location.to_str_lossy().into_owned(),
                kind: if copy {
                    ChangeKind::Added
                } else {
                    ChangeKind::Renamed
                },
                old_relative: (!copy).then(|| source_location.to_str_lossy().into_owned()),
            },
            _ => continue,
        };
        out.push(file);
    }
    out.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(out)
}

/// Commits in `a` but not `b` and in `b` but not `a` (`git rev-list
/// --left-right --count a...b`), walking both by commit time until only
/// common history is left.
pub(crate) fn ahead_behind(repo: &gix::Repository, a: ObjectId, b: ObjectId) -> Result<(u32, u32)> {
    if a == b {
        return Ok((0, 0));
    }
    const LEFT: u8 = 1;
    const RIGHT: u8 = 2;
    const BOTH: u8 = 3;
    let mut flags: HashMap<ObjectId, u8> = HashMap::new();
    let mut counted: HashMap<ObjectId, u8> = HashMap::new();
    let mut heap: BinaryHeap<(i64, ObjectId)> = BinaryHeap::new();
    let mut reader = GraphReader::new(repo);
    let mut times: HashMap<ObjectId, (Vec<ObjectId>, i64)> = HashMap::new();
    let mut node = |id: ObjectId| -> Result<(Vec<ObjectId>, i64)> {
        if let Some(n) = times.get(&id) {
            return Ok(n.clone());
        }
        let n = reader.node(&id)?;
        times.insert(id, n.clone());
        Ok(n)
    };
    for (id, f) in [(a, LEFT), (b, RIGHT)] {
        let (_, t) = node(id)?;
        *flags.entry(id).or_default() |= f;
        heap.push((t, id));
    }
    let mut queued: HashSet<ObjectId> = [a, b].into_iter().collect();
    while let Some((_, id)) = heap.pop() {
        queued.remove(&id);
        let f = flags[&id];
        if f != BOTH {
            counted.insert(id, f);
        } else {
            counted.remove(&id);
        }
        let (parents, _) = node(id)?;
        for p in parents {
            let pf = flags.entry(p).or_default();
            let before = *pf;
            *pf |= f;
            if *pf != before {
                if *pf == BOTH {
                    counted.remove(&p);
                }
                if queued.insert(p) {
                    let (_, t) = node(p)?;
                    heap.push((t, p));
                }
            }
        }
        // Stop when everything left to walk is common history.
        if queued.iter().all(|q| flags.get(q) == Some(&BOTH)) {
            break;
        }
    }
    let ahead = counted.values().filter(|&&f| f == LEFT).count() as u32;
    let behind = counted.values().filter(|&&f| f == RIGHT).count() as u32;
    Ok((ahead, behind))
}

/// Order commits oldest first by committer time (for cherry-picking a
/// selection from the log).
pub(crate) fn oldest_first(repo: &gix::Repository, ids: &[String]) -> Result<Vec<String>> {
    let mut buf = Vec::new();
    let mut timed = Vec::new();
    for (ix, id) in ids.iter().enumerate() {
        let oid = resolve(repo, id)?;
        let (_, t) = graph_node(repo, &oid, &mut buf)?;
        timed.push((t, Reverse(ix), oid.to_string()));
    }
    // Ties keep the reverse of the given (newest-first) order.
    timed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    Ok(timed.into_iter().map(|t| t.2).collect())
}

pub(crate) fn as_bstr(s: &str) -> &BStr {
    s.as_bytes().as_bstr()
}
