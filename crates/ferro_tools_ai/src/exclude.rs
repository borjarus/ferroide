//! Files the assistant never sends.
//!
//! Two sources, both checked for every file a request would carry:
//!
//! - `[ai] exclude`: glob patterns matched against the path relative to the
//!   project root (with `/`) and against the file name, so `.env` excludes
//!   every `.env`, `*.pem` every certificate and `**/secrets/**` a folder
//!   anywhere;
//! - `<root>/.aiignore` in gitignore syntax (as JetBrains AI Assistant
//!   reads it), re-read when it changes.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// The project's ignore file.
pub const AIIGNORE_FILE: &str = ".aiignore";

pub struct Exclusions {
    root: Option<PathBuf>,
    patterns: Vec<String>,
    globs: GlobSet,
    /// `.aiignore` and the modification time it was read at.
    aiignore: Mutex<Option<(Option<SystemTime>, Option<Gitignore>)>>,
}

impl Exclusions {
    pub fn new(root: Option<PathBuf>, patterns: &[String]) -> Self {
        Self {
            root,
            patterns: patterns.to_vec(),
            globs: compile(patterns),
            aiignore: Mutex::new(None),
        }
    }

    pub fn patterns(&self) -> &[String] {
        &self.patterns
    }

    /// Whether `path` must not be sent.
    pub fn is_excluded(&self, path: &Path) -> bool {
        let relative = self
            .root
            .as_deref()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path);
        let relative_text = relative.to_string_lossy().replace('\\', "/");
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if self.globs.is_match(&relative_text) || (!name.is_empty() && self.globs.is_match(&name)) {
            return true;
        }
        if self.root.is_some()
            && relative.is_relative()
            && let Some(ignore) = self.aiignore()
        {
            return ignore
                .matched_path_or_any_parents(relative, false)
                .is_ignore();
        }
        false
    }

    /// `.aiignore`, read again when its modification time changed.
    fn aiignore(&self) -> Option<Gitignore> {
        let root = self.root.as_deref()?;
        let file = root.join(AIIGNORE_FILE);
        let modified = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
        let mut cached = self.aiignore.lock().unwrap_or_else(|e| e.into_inner());
        match &*cached {
            Some((time, ignore)) if *time == modified => ignore.clone(),
            _ => {
                let ignore = modified.and_then(|_| {
                    let mut builder = GitignoreBuilder::new(root);
                    if let Some(err) = builder.add(&file) {
                        tracing::warn!("{}: {err}", file.display());
                    }
                    builder.build().ok()
                });
                *cached = Some((modified, ignore.clone()));
                ignore
            }
        }
    }
}

fn compile(patterns: &[String]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            continue;
        }
        match Glob::new(pattern) {
            Ok(glob) => {
                builder.add(glob);
            }
            Err(err) => tracing::warn!("[ai] exclude: {pattern}: {err}"),
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterns(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn patterns_match_paths_and_names() {
        let root = PathBuf::from("/work/shop");
        let ex = Exclusions::new(
            Some(root.clone()),
            &patterns(&[".env", ".env.*", "*.pem", "**/secrets/**", "", "[broken"]),
        );
        assert!(ex.is_excluded(&root.join(".env")));
        assert!(ex.is_excluded(&root.join("api/.env")));
        assert!(ex.is_excluded(&root.join(".env.local")));
        assert!(ex.is_excluded(&root.join("certs/server.pem")));
        assert!(ex.is_excluded(&root.join("deploy/secrets/db.txt")));
        assert!(!ex.is_excluded(&root.join("src/main.rs")));
        assert!(!ex.is_excluded(&root.join("src/environment.rs")));
        // Outside the project: by name.
        assert!(ex.is_excluded(Path::new("/tmp/.env")));
    }

    #[test]
    fn aiignore_is_read_and_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let ex = Exclusions::new(Some(root.clone()), &[]);
        assert!(!ex.is_excluded(&root.join("internal/keys.rs")));
        std::fs::write(root.join(AIIGNORE_FILE), "internal/\n*.sql\n!schema.sql\n").unwrap();
        // A new modification time (some file systems keep seconds only).
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        let file = std::fs::File::options()
            .write(true)
            .open(root.join(AIIGNORE_FILE))
            .unwrap();
        file.set_modified(later).unwrap();
        assert!(ex.is_excluded(&root.join("internal/keys.rs")));
        assert!(ex.is_excluded(&root.join("db/dump.sql")));
        assert!(!ex.is_excluded(&root.join("db/schema.sql")));
        assert!(!ex.is_excluded(&root.join("src/main.rs")));
    }
}
