//! IntelliJ changelists, kept per repository in
//! `<git-dir>/ferroide/changelists.json`: the list names and which list
//! each changed file belongs to. Files without an entry are in the default
//! list; untracked files are always in "Unversioned Files".

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use ferro_services::{DEFAULT_CHANGELIST, UNVERSIONED_CHANGELIST};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Stored {
    /// User lists (not the default or the unversioned one), in order.
    #[serde(default)]
    lists: Vec<String>,
    /// Relative path → list name.
    #[serde(default)]
    files: BTreeMap<String, String>,
}

pub(crate) struct Changelists {
    file: PathBuf,
    stored: Stored,
}

impl Changelists {
    pub fn load(file: PathBuf) -> Self {
        let stored = std::fs::read(&file)
            .ok()
            .and_then(|bytes| match serde_json::from_slice(&bytes) {
                Ok(s) => Some(s),
                Err(err) => {
                    tracing::warn!("ignoring malformed {}: {err}", file.display());
                    None
                }
            })
            .unwrap_or_default();
        Self { file, stored }
    }

    fn save(&self) -> Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.stored)?)?;
        std::fs::rename(&tmp, &self.file)?;
        Ok(())
    }

    /// The default first, then "Unversioned Files", then user lists.
    pub fn names(&self) -> Vec<String> {
        [DEFAULT_CHANGELIST, UNVERSIONED_CHANGELIST]
            .into_iter()
            .map(str::to_string)
            .chain(self.stored.lists.iter().cloned())
            .collect()
    }

    pub fn list_of(&self, relative: &str) -> &str {
        self.stored
            .files
            .get(relative)
            .map(String::as_str)
            .unwrap_or(DEFAULT_CHANGELIST)
    }

    pub fn create(&mut self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("the changelist name is empty");
        }
        if name == DEFAULT_CHANGELIST || name == UNVERSIONED_CHANGELIST {
            return Ok(());
        }
        if !self.stored.lists.iter().any(|l| l == name) {
            self.stored.lists.push(name.to_string());
            self.save()?;
        }
        Ok(())
    }

    pub fn delete(&mut self, name: &str) -> Result<()> {
        if name == DEFAULT_CHANGELIST || name == UNVERSIONED_CHANGELIST {
            bail!("{name} cannot be deleted");
        }
        self.stored.lists.retain(|l| l != name);
        self.stored.files.retain(|_, l| l != name);
        self.save()
    }

    pub fn assign(&mut self, relatives: &[String], name: &str) -> Result<()> {
        self.create(name)?;
        let name = name.trim();
        for rel in relatives {
            if name == DEFAULT_CHANGELIST {
                self.stored.files.remove(rel);
            } else {
                self.stored.files.insert(rel.clone(), name.to_string());
            }
        }
        self.save()
    }

    /// Forget files that are no longer changed.
    pub fn prune(&mut self, changed: &HashSet<&str>) -> Result<()> {
        let before = self.stored.files.len();
        self.stored
            .files
            .retain(|rel, _| changed.contains(rel.as_str()));
        if self.stored.files.len() != before {
            self.save()?;
        }
        Ok(())
    }
}

pub(crate) fn path_in(git_dir: &Path) -> PathBuf {
    git_dir.join("ferroide").join("changelists.json")
}
