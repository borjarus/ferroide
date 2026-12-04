//! Watching the git directory for changes made outside the IDE: `HEAD`,
//! the index, refs, `packed-refs`, `MERGE_HEAD`, rebase state … Bursts of
//! events (a commit touches several files) are debounced into one
//! notification. Objects, reflogs, lock files and the IDE's own
//! `ferroide/` folder are ignored.

use std::{
    path::{Component, Path, PathBuf},
    sync::mpsc,
    time::Duration,
};

use notify::{RecursiveMode, Watcher as _};

const DEBOUNCE: Duration = Duration::from_millis(150);

pub(crate) struct GitDirWatcher {
    _watcher: notify::RecommendedWatcher,
}

/// Start watching `dirs`; `on_change` runs on a background thread after
/// each debounced burst and returns `false` to stop.
pub(crate) fn watch(
    dirs: Vec<PathBuf>,
    on_change: impl Fn() -> bool + Send + 'static,
) -> notify::Result<GitDirWatcher> {
    let (tx, rx) = mpsc::channel::<()>();
    // Events carry resolved paths on some platforms (macOS reports
    // `/private/var/…` for a directory under `/var/…`): match both forms.
    let mut roots = dirs.clone();
    roots.extend(
        dirs.iter()
            .filter_map(|d| std::fs::canonicalize(d).ok())
            .filter(|c| !dirs.contains(c)),
    );
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if matches!(event.kind, notify::EventKind::Access(_)) {
            return;
        }
        if event.paths.iter().any(|p| relevant(&roots, p)) {
            let _ = tx.send(());
        }
    })?;
    for dir in &dirs {
        watcher.watch(dir, RecursiveMode::Recursive)?;
    }
    std::thread::Builder::new()
        .name("ferro-vcs-watch".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                // Wait for the burst to end.
                loop {
                    match rx.recv_timeout(DEBOUNCE) {
                        Ok(()) => continue,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
                if !on_change() {
                    return;
                }
            }
        })
        .map_err(|e| notify::Error::generic(&e.to_string()))?;
    Ok(GitDirWatcher { _watcher: watcher })
}

fn relevant(roots: &[PathBuf], path: &Path) -> bool {
    let Some(rel) = roots.iter().find_map(|r| path.strip_prefix(r).ok()) else {
        return false;
    };
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let Some(first) = parts.first() else {
        return false;
    };
    if matches!(
        first.as_str(),
        "objects" | "logs" | "ferroide" | "hooks" | "info" | "lfs" | "modules" | "worktrees"
    ) {
        return false;
    }
    let last = parts.last().map(String::as_str).unwrap_or_default();
    if last.ends_with(".lock")
        || last.starts_with("tmp")
        || matches!(
            last,
            "FETCH_HEAD" | "COMMIT_EDITMSG" | "gc.pid" | "gc.log" | "description"
        )
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_state_files_are_relevant() {
        let root = PathBuf::from("/r/.git");
        let roots = [root.clone()];
        for (p, yes) in [
            ("HEAD", true),
            ("index", true),
            ("refs/heads/main", true),
            ("packed-refs", true),
            ("MERGE_HEAD", true),
            ("rebase-merge/msgnum", true),
            ("index.lock", false),
            ("refs/heads/main.lock", false),
            ("objects/ab/cdef", false),
            ("logs/HEAD", false),
            ("ferroide/changelists.json", false),
        ] {
            assert_eq!(relevant(&roots, &root.join(p)), yes, "{p}");
        }
    }
}
