//! Working-tree status with `gix`: `HEAD` against the index and the index
//! against the working tree, merged into one change per file.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow};
use ferro_services::ChangeKind;
use gix::bstr::ByteSlice as _;

/// A changed file before changelists are assigned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawChange {
    pub relative: String,
    pub kind: ChangeKind,
    pub old_relative: Option<String>,
}

#[derive(Default)]
struct Sides {
    /// `HEAD` → index.
    staged: Option<ChangeKind>,
    renamed_from: Option<String>,
    /// Index → working tree.
    unstaged: Option<ChangeKind>,
    conflicted: bool,
    untracked: bool,
}

pub(crate) fn status(repo: &gix::Repository) -> Result<Vec<RawChange>> {
    use gix::status::{
        Item,
        index_worktree::Item as Wt,
        plumbing::index_as_worktree::{Change, EntryStatus},
    };

    let mut files: BTreeMap<String, Sides> = BTreeMap::new();
    let iter = repo
        .status(gix::progress::Discard)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_submodules(gix::status::Submodule::Given {
            ignore: gix::submodule::config::Ignore::All,
            check_dirty: false,
        })
        .into_iter(None)?;
    for item in iter {
        let item = item.map_err(|e| anyhow!("git status failed: {e}"))?;
        match item {
            Item::TreeIndex(change) => {
                use gix::diff::index::Change as Ti;
                match change {
                    Ti::Addition {
                        location,
                        entry_mode,
                        ..
                    } if !is_dir(entry_mode) => {
                        files
                            .entry(location.to_str_lossy().into_owned())
                            .or_default()
                            .staged = Some(ChangeKind::Added);
                    }
                    Ti::Deletion { location, .. } => {
                        files
                            .entry(location.to_str_lossy().into_owned())
                            .or_default()
                            .staged = Some(ChangeKind::Deleted);
                    }
                    Ti::Modification { location, .. } => {
                        files
                            .entry(location.to_str_lossy().into_owned())
                            .or_default()
                            .staged = Some(ChangeKind::Modified);
                    }
                    Ti::Rewrite {
                        source_location,
                        location,
                        copy,
                        ..
                    } => {
                        let s = files
                            .entry(location.to_str_lossy().into_owned())
                            .or_default();
                        if copy {
                            s.staged = Some(ChangeKind::Added);
                        } else {
                            s.staged = Some(ChangeKind::Renamed);
                            s.renamed_from = Some(source_location.to_str_lossy().into_owned());
                        }
                    }
                    _ => {}
                }
            }
            Item::IndexWorktree(change) => match change {
                Wt::Modification {
                    rela_path, status, ..
                } => {
                    let s = files
                        .entry(rela_path.to_str_lossy().into_owned())
                        .or_default();
                    match status {
                        EntryStatus::Conflict { .. } => s.conflicted = true,
                        EntryStatus::Change(Change::Removed) => {
                            s.unstaged = Some(ChangeKind::Deleted)
                        }
                        EntryStatus::Change(Change::Modification { .. } | Change::Type { .. }) => {
                            s.unstaged = Some(ChangeKind::Modified)
                        }
                        EntryStatus::Change(Change::SubmoduleModification(_)) => {
                            s.unstaged = Some(ChangeKind::Modified)
                        }
                        EntryStatus::IntentToAdd => s.staged = Some(ChangeKind::Added),
                        EntryStatus::NeedsUpdate(_) => {}
                    }
                }
                Wt::DirectoryContents { entry, .. } => {
                    if entry.status == gix::dir::entry::Status::Untracked
                        && !matches!(entry.disk_kind, Some(gix::dir::entry::Kind::Directory))
                    {
                        files
                            .entry(entry.rela_path.to_str_lossy().into_owned())
                            .or_default()
                            .untracked = true;
                    }
                }
                Wt::Rewrite { dirwalk_entry, .. } => {
                    files
                        .entry(dirwalk_entry.rela_path.to_str_lossy().into_owned())
                        .or_default()
                        .untracked = true;
                }
            },
        }
    }

    // A file staged as renamed whose source is also listed as deleted in
    // the index is just the rename.
    let renamed_sources: Vec<String> = files
        .values()
        .filter_map(|s| s.renamed_from.clone())
        .collect();
    let mut out = Vec::new();
    for (relative, s) in files {
        let kind = if s.conflicted {
            ChangeKind::Conflicted
        } else if s.staged == Some(ChangeKind::Added) {
            ChangeKind::Added
        } else if s.staged == Some(ChangeKind::Renamed) {
            ChangeKind::Renamed
        } else if s.staged == Some(ChangeKind::Deleted) {
            if s.untracked {
                // Deleted from the index but still on disk: `git rm --cached`.
                ChangeKind::Deleted
            } else if renamed_sources.contains(&relative) {
                continue;
            } else {
                ChangeKind::Deleted
            }
        } else if s.staged == Some(ChangeKind::Modified) || s.unstaged == Some(ChangeKind::Modified)
        {
            ChangeKind::Modified
        } else if s.unstaged == Some(ChangeKind::Deleted) {
            ChangeKind::Deleted
        } else if s.untracked {
            ChangeKind::Untracked
        } else {
            continue;
        };
        out.push(RawChange {
            relative,
            kind,
            old_relative: if kind == ChangeKind::Renamed {
                s.renamed_from
            } else {
                None
            },
        });
    }
    Ok(out)
}

fn is_dir(mode: gix::index::entry::Mode) -> bool {
    mode == gix::index::entry::Mode::DIR
}
