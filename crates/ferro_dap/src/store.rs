//! Breakpoints, watches and exception choices kept between sessions, in a
//! small JSON file per project (under FerroIDE's data directory, so it
//! never shows up in the project's version control).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use ferro_services::Breakpoint;
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub breakpoints: Vec<SavedBreakpoint>,
    pub watches: Vec<String>,
    pub muted: bool,
    /// Exception filter id → enabled, where the user changed the default.
    pub exceptions: BTreeMap<String, bool>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedBreakpoint {
    pub path: PathBuf,
    pub line: u32,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
}

impl From<&Breakpoint> for SavedBreakpoint {
    fn from(b: &Breakpoint) -> Self {
        Self {
            path: b.path.clone(),
            line: b.line,
            enabled: b.enabled,
            condition: b.condition.clone(),
            hit_condition: b.hit_condition.clone(),
            log_message: b.log_message.clone(),
        }
    }
}

impl From<SavedBreakpoint> for Breakpoint {
    fn from(b: SavedBreakpoint) -> Self {
        Self {
            enabled: b.enabled,
            condition: b.condition,
            hit_condition: b.hit_condition,
            log_message: b.log_message,
            ..Breakpoint::new(b.path, b.line)
        }
    }
}

pub fn load(path: &Path) -> Saved {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
            tracing::warn!("ignoring {}: {err}", path.display());
            Saved::default()
        }),
        Err(_) => Saved::default(),
    }
}

/// Write atomically (a temporary file renamed over the old one).
pub fn save(path: &Path, saved: &Saved) {
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(saved)?)?;
        std::fs::rename(&tmp, path)
    };
    if let Err(err) = write() {
        tracing::warn!("cannot save {}: {err}", path.display());
    }
}

/// The state file of a project: `<data>/debugger/<name>-<hash>.json`.
pub fn state_file(data_dir: &Path, roots: &[PathBuf]) -> PathBuf {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    roots.hash(&mut hasher);
    let name = roots
        .first()
        .and_then(|r| r.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into());
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    data_dir
        .join("debugger")
        .join(format!("{name}-{:016x}.json", hasher.finish()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = state_file(dir.path(), &[dir.path().join("my app")]);
        assert!(
            file.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("my_app-")
        );
        let saved = Saved {
            breakpoints: vec![SavedBreakpoint {
                path: "a.py".into(),
                line: 3,
                enabled: true,
                log_message: Some("x={x}".into()),
                ..Default::default()
            }],
            watches: vec!["x + 1".into()],
            muted: true,
            exceptions: BTreeMap::from([("raised".into(), true)]),
        };
        save(&file, &saved);
        assert_eq!(load(&file), saved);
        assert_eq!(load(&dir.path().join("missing.json")), Saved::default());
    }
}
