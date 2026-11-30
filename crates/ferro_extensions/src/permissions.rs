//! Per-extension permissions (ADR-005: capabilities, not ambient access).
//!
//! An extension declares what it needs in `[permissions]`; the user approves
//! it (all of it, when the extension is installed or an update asks for
//! more). What an extension may do is what it declared *and* the user
//! approved — [`Permissions::intersect`]. Built-in extensions are trusted.

use serde::{Deserialize, Serialize};

/// Access to the project's files.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum FileAccess {
    #[default]
    None,
    Read,
    Write,
}

impl FileAccess {
    pub fn id(self) -> &'static str {
        match self {
            FileAccess::None => "none",
            FileAccess::Read => "read",
            FileAccess::Write => "write",
        }
    }
}

/// What an extension may do outside its sandbox.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// The project's files.
    #[serde(default)]
    pub filesystem: FileAccess,
    /// Programs it may start (file names without extension, compared
    /// case-insensitively); `*` for any. Language servers and debug
    /// adapters it contributes count as programs it starts.
    #[serde(default)]
    pub process: Vec<String>,
    /// Hosts it may download from; `*` for any.
    #[serde(default)]
    pub network: Vec<String>,
}

/// One permission, for listing them to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Permission {
    ReadFiles,
    WriteFiles,
    /// `None` for any program.
    Process(Option<String>),
    /// `None` for any host.
    Network(Option<String>),
}

impl Permissions {
    /// Every permission, for trusted (built-in) extensions.
    pub fn all() -> Self {
        Self {
            filesystem: FileAccess::Write,
            process: vec!["*".into()],
            network: vec!["*".into()],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.filesystem == FileAccess::None && self.process.is_empty() && self.network.is_empty()
    }

    /// What both allow.
    pub fn intersect(&self, other: &Permissions) -> Permissions {
        let list = |a: &[String], b: &[String]| -> Vec<String> {
            let any = |l: &[String]| l.iter().any(|x| x == "*");
            match (any(a), any(b)) {
                (true, true) => vec!["*".into()],
                (true, false) => b.to_vec(),
                (false, true) => a.to_vec(),
                (false, false) => a
                    .iter()
                    .filter(|x| b.iter().any(|y| y.eq_ignore_ascii_case(x)))
                    .cloned()
                    .collect(),
            }
        };
        Permissions {
            filesystem: self.filesystem.min(other.filesystem),
            process: list(&self.process, &other.process),
            network: list(&self.network, &other.network),
        }
    }

    /// Whether everything `requested` asks for is allowed here.
    pub fn covers(&self, requested: &Permissions) -> bool {
        self.intersect(requested) == requested.normalized()
    }

    fn normalized(&self) -> Permissions {
        self.intersect(self)
    }

    /// The single permissions, for the approval dialog.
    pub fn list(&self) -> Vec<Permission> {
        let mut out = Vec::new();
        match self.filesystem {
            FileAccess::None => {}
            FileAccess::Read => out.push(Permission::ReadFiles),
            FileAccess::Write => out.push(Permission::WriteFiles),
        }
        for p in &self.process {
            out.push(Permission::Process((p != "*").then(|| p.clone())));
        }
        for h in &self.network {
            out.push(Permission::Network((h != "*").then(|| h.clone())));
        }
        out
    }

    pub fn may_read(&self) -> bool {
        self.filesystem >= FileAccess::Read
    }

    pub fn may_write(&self) -> bool {
        self.filesystem >= FileAccess::Write
    }

    /// Whether `program` (a name or a path) may be started.
    pub fn may_run(&self, program: &str) -> bool {
        let name = program_name(program);
        self.process
            .iter()
            .any(|p| p == "*" || p.eq_ignore_ascii_case(&name))
    }

    /// Whether `url` may be downloaded.
    pub fn may_fetch(&self, url: &str) -> bool {
        let Some(host) = url_host(url) else {
            return false;
        };
        self.network.iter().any(|h| {
            h == "*"
                || h.eq_ignore_ascii_case(&host)
                || h.strip_prefix("*.").is_some_and(|suffix| {
                    host.to_lowercase()
                        .ends_with(&format!(".{}", suffix.to_lowercase()))
                })
        })
    }
}

/// A program's file name without directories and a Windows executable
/// extension.
pub fn program_name(program: &str) -> String {
    let file = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = file.to_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".com"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    lower
}

/// The host of an `http(s)` URL.
pub fn url_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn perms(fs: FileAccess, process: &[&str], network: &[&str]) -> Permissions {
        Permissions {
            filesystem: fs,
            process: process.iter().map(|s| s.to_string()).collect(),
            network: network.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn intersection_keeps_only_what_both_allow() {
        let requested = perms(FileAccess::Write, &["cargo", "git"], &["*"]);
        let approved = perms(FileAccess::Read, &["git"], &["example.com"]);
        assert_eq!(
            requested.intersect(&approved),
            perms(FileAccess::Read, &["git"], &["example.com"])
        );
        assert!(!approved.covers(&requested));
        assert!(Permissions::all().covers(&requested));
        assert!(requested.covers(&requested));
    }

    #[test]
    fn programs_match_by_name() {
        let p = perms(FileAccess::None, &["git"], &[]);
        assert!(p.may_run("git"));
        assert!(p.may_run(r"C:\Program Files\Git\cmd\git.EXE"));
        assert!(p.may_run("/usr/bin/git"));
        assert!(!p.may_run("cargo"));
        assert!(perms(FileAccess::None, &["*"], &[]).may_run("anything"));
    }

    #[test]
    fn urls_match_by_host() {
        let p = perms(FileAccess::None, &[], &["api.github.com", "*.example.org"]);
        assert!(p.may_fetch("https://api.github.com/repos"));
        assert!(p.may_fetch("https://user@API.GITHUB.COM:443/x"));
        assert!(p.may_fetch("http://cdn.example.org/a"));
        assert!(!p.may_fetch("https://example.org.evil.com/"));
        assert!(!p.may_fetch("https://github.com/"));
        assert!(!p.may_fetch("file:///etc/passwd"));
        assert_eq!(url_host("https://[::1]:8080/x").as_deref(), Some("::1"));
    }
}
