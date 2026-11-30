//! The extension registry: an index in a Git repository.
//!
//! The repository holds `index.toml` — one `[[extension]]` entry per
//! published version with the package's SHA-256, its signature and the
//! publisher's key id — and usually the packages themselves
//! (`packages/<id>-<version>.ferroext`); an entry may instead point at an
//! `https` URL. FerroIDE keeps a shallow clone under
//! `<data>/extensions/registry/` and refreshes it with `git fetch`, so
//! publishing is a pull request to the registry repository and every
//! change is reviewable and signed twice (Git history and the package
//! signature).
//!
//! ```toml
//! version = 1
//!
//! [[extension]]
//! id = "toolbox"
//! name = "Toolbox"
//! version = "0.1.0"
//! api = "0.1"
//! description = "Text tools and project statistics"
//! authors = ["FerroIDE"]
//! categories = ["tool"]
//! archive = "packages/toolbox-0.1.0.ferroext"
//! sha256 = "…"
//! signature = "…"                  # base64 Ed25519 over the SHA-256 digest
//! key = "ferroide-samples"         # the publisher's key id
//! permissions = { filesystem = "read" }
//! ```

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::{manifest::api_compatible, permissions::Permissions};

/// One published version of an extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IndexEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "default_api")]
    pub api: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub repository: Option<String>,
    /// A path inside the registry repository, or an `https` URL.
    pub archive: String,
    pub sha256: String,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    /// Copied from the manifest, to show before installing.
    #[serde(default)]
    pub permissions: Permissions,
}

fn default_api() -> String {
    "0.1".into()
}

impl IndexEntry {
    pub fn semver(&self) -> semver::Version {
        semver::Version::parse(&self.version).unwrap_or(semver::Version::new(0, 0, 0))
    }
}

/// `index.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Index {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub extension: Vec<IndexEntry>,
}

fn one() -> u32 {
    1
}

impl Index {
    pub fn parse(text: &str) -> Result<Self> {
        let index: Index = toml::from_str(text).context("index.toml")?;
        if index.version != 1 {
            bail!("index.toml version {} is not supported", index.version);
        }
        Ok(index)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// The newest version of every extension this FerroIDE can run.
    pub fn latest(&self) -> Vec<&IndexEntry> {
        let mut best: BTreeMap<&str, &IndexEntry> = BTreeMap::new();
        for entry in self.extension.iter().filter(|e| api_compatible(&e.api)) {
            match best.get(entry.id.as_str()) {
                Some(current) if current.semver() >= entry.semver() => {}
                _ => {
                    best.insert(&entry.id, entry);
                }
            }
        }
        best.into_values().collect()
    }

    /// The newest compatible version of `id`.
    pub fn find(&self, id: &str) -> Option<&IndexEntry> {
        self.latest().into_iter().find(|e| e.id == id)
    }

    /// Add or replace an entry (same id and version).
    pub fn upsert(&mut self, entry: IndexEntry) {
        self.extension
            .retain(|e| !(e.id == entry.id && e.version == entry.version));
        self.extension.push(entry);
        self.extension
            .sort_by(|a, b| a.id.cmp(&b.id).then(a.semver().cmp(&b.semver())));
    }
}

/// A local clone of a registry repository.
#[derive(Debug, Clone)]
pub struct RegistryClone {
    /// The repository: a URL or a local path.
    pub url: String,
    /// Where the clone lives.
    pub dir: PathBuf,
}

impl RegistryClone {
    /// The clone of `url` under `cache_dir` (one folder per URL).
    pub fn new(url: &str, cache_dir: &Path) -> Self {
        let name = crate::package::sha256_hex(url.as_bytes());
        Self {
            url: url.to_string(),
            dir: cache_dir.join(&name[..16]),
        }
    }

    /// Clone, or fetch and move to the remote's head. Blocking (network).
    pub fn sync(&self) -> Result<()> {
        if self.dir.join(".git").is_dir() {
            git(&self.dir, &["fetch", "--depth", "1", "--quiet", "origin"])?;
            git(&self.dir, &["reset", "--hard", "--quiet", "FETCH_HEAD"])?;
        } else {
            if self.dir.exists() {
                fs::remove_dir_all(&self.dir)?;
            }
            if let Some(parent) = self.dir.parent() {
                fs::create_dir_all(parent)?;
            }
            let parent = self.dir.parent().unwrap_or(Path::new("."));
            let url = local_url(&self.url);
            git(
                parent,
                &[
                    "clone",
                    "--depth",
                    "1",
                    "--quiet",
                    "--",
                    &url,
                    &self.dir.to_string_lossy(),
                ],
            )?;
        }
        Ok(())
    }

    /// The index of the clone (after [`Self::sync`]).
    pub fn index(&self) -> Result<Index> {
        let path = self.dir.join("index.toml");
        Index::parse(&fs::read_to_string(&path).with_context(|| path.display().to_string())?)
    }

    /// The package bytes of an entry.
    pub fn fetch(&self, entry: &IndexEntry) -> Result<Vec<u8>> {
        if entry.archive.starts_with("https://") {
            return crate::host::download(&entry.archive, true).map_err(anyhow::Error::msg);
        }
        if !crate::manifest::relative_inside(&entry.archive) {
            bail!(
                "{}: archive path {:?} leaves the registry",
                entry.id,
                entry.archive
            );
        }
        let path = self.dir.join(&entry.archive);
        fs::read(&path).with_context(|| path.display().to_string())
    }
}

/// `git clone` wants local repositories as paths; `file://` URLs work on
/// every platform for shallow clones.
fn local_url(url: &str) -> String {
    let path = Path::new(url);
    if path.is_absolute() && path.exists() {
        let text = path.to_string_lossy().replace('\\', "/");
        if text.starts_with('/') {
            format!("file://{text}")
        } else {
            format!("file:///{text}")
        }
    } else {
        url.to_string()
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().context("git")?;
    if !output.status.success() {
        bail!(
            "git {}: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}
