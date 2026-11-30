//! The commit log with `gix`: every commit reachable from the branches and
//! tags (`git log --all`), newest first by commit time but never a parent
//! before its children (`git log --date-order`), decorated like
//! `git log --decorate`.
//!
//! The order is computed once per set of ref tips and cached, so paging
//! through a long history only decodes the commits of each page.

use std::{
    collections::{BinaryHeap, HashMap},
    sync::{Arc, Mutex},
};

use anyhow::Result;
use ferro_services::{Commit, LogFilter, matches_filter};
use gix::ObjectId;

use crate::repo::{self, HeadState, RefInfo, RefKind};

/// The topologically sorted graph of some tips.
pub(crate) struct Graph {
    tips: Vec<ObjectId>,
    /// Commits in display order.
    pub order: Vec<ObjectId>,
}

/// The last graph, reused while the tips do not change.
#[derive(Default)]
pub(crate) struct GraphCache {
    last: Mutex<Option<Arc<Graph>>>,
}

impl GraphCache {
    pub fn graph(&self, repo: &gix::Repository, mut tips: Vec<ObjectId>) -> Result<Arc<Graph>> {
        tips.sort();
        tips.dedup();
        if let Some(g) = self.last.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
            && g.tips == tips
        {
            return Ok(g.clone());
        }
        let graph = Arc::new(build(repo, tips)?);
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(graph.clone());
        Ok(graph)
    }
}

struct Node {
    parents: Vec<u32>,
    time: i64,
    children: u32,
}

/// Walk everything reachable from `tips`, then emit in date order with
/// parents after all their children (Kahn's algorithm with a max-heap on
/// commit time).
fn build(repo: &gix::Repository, tips: Vec<ObjectId>) -> Result<Graph> {
    let mut index: HashMap<ObjectId, u32> = HashMap::new();
    let mut ids: Vec<ObjectId> = Vec::new();
    let mut nodes: Vec<Node> = Vec::new();
    let mut stack: Vec<u32> = Vec::new();
    let mut reader = repo::GraphReader::new(repo);
    let mut intern =
        |id: ObjectId, ids: &mut Vec<ObjectId>, nodes: &mut Vec<Node>, stack: &mut Vec<u32>| {
            *index.entry(id).or_insert_with(|| {
                let ix = ids.len() as u32;
                ids.push(id);
                nodes.push(Node {
                    parents: Vec::new(),
                    time: 0,
                    children: 0,
                });
                stack.push(ix);
                ix
            })
        };
    for tip in &tips {
        intern(*tip, &mut ids, &mut nodes, &mut stack);
    }
    // A shallow clone ends at commits whose parents are missing.
    let shallow: std::collections::HashSet<ObjectId> = repo
        .shallow_commits()?
        .map(|s| s.iter().copied().collect())
        .unwrap_or_default();
    while let Some(ix) = stack.pop() {
        let id = ids[ix as usize];
        let (mut parents, time) = reader.node(&id)?;
        if shallow.contains(&id) {
            parents.clear();
        }
        let parents: Vec<u32> = parents
            .into_iter()
            .map(|p| intern(p, &mut ids, &mut nodes, &mut stack))
            .collect();
        for &p in &parents {
            nodes[p as usize].children += 1;
        }
        let node = &mut nodes[ix as usize];
        node.parents = parents;
        node.time = time;
    }
    let mut heap: BinaryHeap<(i64, u32)> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.children == 0)
        .map(|(ix, n)| (n.time, ix as u32))
        .collect();
    let mut order = Vec::with_capacity(ids.len());
    while let Some((_, ix)) = heap.pop() {
        order.push(ids[ix as usize]);
        let parents = std::mem::take(&mut nodes[ix as usize].parents);
        for p in parents {
            let n = &mut nodes[p as usize];
            n.children -= 1;
            if n.children == 0 {
                heap.push((n.time, p));
            }
        }
    }
    Ok(Graph { tips, order })
}

/// Tips of `--all`: branches, remote branches, tags and `HEAD`.
pub(crate) fn all_tips(refs: &[RefInfo], head: &HeadState) -> Vec<ObjectId> {
    refs.iter().map(|r| r.target).chain(head.id).collect()
}

/// One page of the log.
pub(crate) fn page(
    repo: &gix::Repository,
    cache: &GraphCache,
    filter: &LogFilter,
    skip: usize,
    limit: usize,
) -> Result<Vec<Commit>> {
    let head = repo::head_state(repo)?;
    let refs = repo::read_refs(repo)?;
    let tips = match filter
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        Some(branch) => {
            let tip = refs
                .iter()
                .find(|r| r.name == branch && r.kind != RefKind::Tag)
                .map(|r| r.target)
                .map_or_else(|| repo::resolve(repo, branch), Ok)?;
            vec![tip]
        }
        None => all_tips(&refs, &head),
    };
    if tips.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let graph = cache.graph(repo, tips)?;
    let decorations = repo::decorations(&refs, &head);
    let path = filter
        .path
        .as_deref()
        .map(|p| p.trim().trim_matches('/').replace('\\', "/"))
        .filter(|p| !p.is_empty());
    // `branch` and `path` are handled here; the rest in memory.
    let text_filter = LogFilter {
        branch: None,
        path: None,
        ..filter.clone()
    };
    let in_memory = !text_filter.is_empty();

    let keep =
        |repo: &gix::Repository, id: &ObjectId, buf: &mut Vec<u8>| -> Result<Option<Commit>> {
            let data = repo::commit_data(repo, id, buf)?;
            let mut commit = data.commit;
            if in_memory && !matches_filter(&commit, &text_filter) {
                return Ok(None);
            }
            if let Some(path) = &path {
                let parents: Vec<ObjectId> = commit
                    .parents
                    .iter()
                    .filter_map(|p| ObjectId::from_hex(p.as_bytes()).ok())
                    .filter(|p| repo.has_object(p))
                    .map(|p| repo::tree_of(repo, p))
                    .collect::<Result<_>>()?;
                if !repo::touches(repo, data.tree, &parents, path)? {
                    return Ok(None);
                }
            }
            if let Some(labels) = decorations.get(id) {
                commit.refs = labels.clone();
            }
            Ok(Some(commit))
        };

    // Without filters a page is a slice of the order.
    if !in_memory && path.is_none() {
        let end = skip.saturating_add(limit).min(graph.order.len());
        let ids = graph.order.get(skip.min(end)..end).unwrap_or_default();
        return Ok(decode(repo, ids, &keep)?.into_iter().flatten().collect());
    }
    // Filtered: decode growing chunks until the page is full.
    let mut out = Vec::with_capacity(limit.min(1024));
    let mut skipped = 0;
    let mut at = 0;
    let mut chunk = (skip + limit).clamp(256, 4096);
    while at < graph.order.len() && out.len() < limit {
        let end = (at + chunk).min(graph.order.len());
        for commit in decode(repo, &graph.order[at..end], &keep)?
            .into_iter()
            .flatten()
        {
            if skipped < skip {
                skipped += 1;
            } else if out.len() < limit {
                out.push(commit);
            }
        }
        at = end;
        chunk = (chunk * 2).min(32_768);
    }
    Ok(out)
}

/// Work on one commit with a reusable buffer.
type DecodeFn<'a, T> = dyn Fn(&gix::Repository, &ObjectId, &mut Vec<u8>) -> Result<T> + Sync + 'a;

/// Run `f` on every id, on several threads for large batches; results in
/// the order of `ids`.
fn decode<T: Send>(
    repo: &gix::Repository,
    ids: &[ObjectId],
    f: &DecodeFn<'_, T>,
) -> Result<Vec<T>> {
    const PER_THREAD: usize = 2048;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8)
        .min(ids.len().div_ceil(PER_THREAD))
        .max(1);
    if threads == 1 {
        let mut buf = Vec::new();
        return ids.iter().map(|id| f(repo, id, &mut buf)).collect();
    }
    let per = ids.len().div_ceil(threads);
    std::thread::scope(|scope| {
        let handles: Vec<_> = ids
            .chunks(per)
            .map(|part| {
                let repo = repo.clone();
                scope.spawn(move || {
                    let mut buf = Vec::new();
                    part.iter()
                        .map(|id| f(&repo, id, &mut buf))
                        .collect::<Result<Vec<T>>>()
                })
            })
            .collect();
        let mut out = Vec::with_capacity(ids.len());
        for h in handles {
            out.extend(
                h.join()
                    .map_err(|_| anyhow::anyhow!("a log worker panicked"))??,
            );
        }
        Ok(out)
    })
}
