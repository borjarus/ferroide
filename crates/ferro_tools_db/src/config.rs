//! Where data sources and passwords are kept.
//!
//! Data sources belong to the project: `.ferroide/databases.toml`, which a
//! team can commit (it never holds a password). Passwords are kept for the
//! session, or saved in `<data>/databases/credentials.toml`, a file only
//! the user may read (on Unix; on Windows the user's profile folder
//! already is).

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use ferro_services::{DataSource, DbKind};
use serde::{Deserialize, Serialize};

/// The project file, relative to the project root.
pub const SOURCES_FILE: &str = ".ferroide/databases.toml";

#[derive(Debug, Default, Serialize, Deserialize)]
struct SourcesFile {
    #[serde(default, rename = "source")]
    sources: Vec<SourceEntry>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct SourceEntry {
    id: String,
    name: String,
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    host: String,
    #[serde(skip_serializing_if = "is_zero")]
    port: u16,
    #[serde(skip_serializing_if = "String::is_empty")]
    database: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    user: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    file: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    url: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    read_only: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    options: BTreeMap<String, String>,
}

fn is_zero(port: &u16) -> bool {
    *port == 0
}

impl From<SourceEntry> for DataSource {
    fn from(e: SourceEntry) -> Self {
        DataSource {
            kind: DbKind::from_id(&e.kind).unwrap_or_default(),
            id: e.id,
            name: e.name,
            host: e.host,
            port: e.port,
            database: e.database,
            user: e.user,
            file: e.file,
            url: ferro_services::strip_password(&e.url),
            options: e.options,
            read_only: e.read_only,
        }
    }
}

impl From<&DataSource> for SourceEntry {
    fn from(s: &DataSource) -> Self {
        SourceEntry {
            id: s.id.clone(),
            name: s.name.clone(),
            kind: s.kind.id().into(),
            host: s.host.clone(),
            port: s.port,
            database: s.database.clone(),
            user: s.user.clone(),
            file: s.file.clone(),
            // A password typed into a URL is never written to the project.
            url: ferro_services::strip_password(&s.url),
            read_only: s.read_only,
            options: s.options.clone(),
        }
    }
}

/// Read the project's data sources; a missing file is none.
pub fn load_sources(root: &Path) -> Result<Vec<DataSource>> {
    let path = root.join(SOURCES_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("cannot read {}", path.display())),
    };
    let file: SourcesFile =
        toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))?;
    let mut out: Vec<DataSource> = Vec::new();
    for entry in file.sources {
        let mut source = DataSource::from(entry);
        if source.id.is_empty() {
            source.id = new_id(&source.name, &out);
        }
        if source.name.is_empty() {
            source.name = source.id.clone();
        }
        out.push(source);
    }
    Ok(out)
}

/// Write the project's data sources.
pub fn save_sources(root: &Path, sources: &[DataSource]) -> Result<()> {
    let path = root.join(SOURCES_FILE);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = SourcesFile {
        sources: sources.iter().map(SourceEntry::from).collect(),
    };
    let text = format!(
        "# Data sources of the Database tool window (FerroIDE). Passwords are\n# never stored here.\n{}",
        toml::to_string_pretty(&file)?
    );
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// A new id from a name: lower-case words joined by `-`, made unique.
pub fn new_id(name: &str, existing: &[DataSource]) -> String {
    let mut base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while base.contains("--") {
        base = base.replace("--", "-");
    }
    let base = base.trim_matches('-');
    let base = if base.is_empty() { "source" } else { base };
    let mut id = base.to_string();
    let mut n = 2;
    while existing.iter().any(|s| s.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// Saved passwords, by data source id (and project, so two projects may
/// have sources of the same id).
pub struct Credentials {
    path: Option<PathBuf>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CredentialsFile {
    #[serde(default)]
    passwords: BTreeMap<String, String>,
}

impl Credentials {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self { path }
    }

    fn read(&self) -> CredentialsFile {
        self.path
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.read().passwords.get(key).cloned()
    }

    pub fn set(&self, key: &str, password: Option<&str>) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut file = self.read();
        match password {
            Some(p) => file.passwords.insert(key.to_string(), p.to_string()),
            None => file.passwords.remove(key),
        };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, toml::to_string_pretty(&file)?)?;
        restrict(path);
        Ok(())
    }
}

#[cfg(unix)]
fn restrict(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_round_trip_without_passwords() {
        let dir = tempfile::tempdir().unwrap();
        let sources = vec![
            DataSource {
                id: "pg".into(),
                name: "Local PG".into(),
                kind: DbKind::PostgreSql,
                host: "localhost".into(),
                database: "app".into(),
                user: "app".into(),
                url: "postgres://app:secret@localhost/app".into(),
                options: [("sslmode".to_string(), "disable".to_string())].into(),
                ..Default::default()
            },
            DataSource {
                id: "lite".into(),
                name: "Data".into(),
                kind: DbKind::Sqlite,
                file: "data/app.db".into(),
                read_only: true,
                ..Default::default()
            },
        ];
        save_sources(dir.path(), &sources).unwrap();
        let text = fs::read_to_string(dir.path().join(SOURCES_FILE)).unwrap();
        assert!(!text.contains("secret"));
        let loaded = load_sources(dir.path()).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].url, "postgres://app@localhost/app");
        assert_eq!(loaded[1], sources[1]);
    }

    #[test]
    fn hand_written_files_get_ids() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".ferroide")).unwrap();
        fs::write(
            dir.path().join(SOURCES_FILE),
            "[[source]]\nname = \"Main DB\"\nkind = \"postgres\"\n\n[[source]]\nname = \"Main DB\"\nkind = \"mssql\"\n",
        )
        .unwrap();
        let loaded = load_sources(dir.path()).unwrap();
        assert_eq!(loaded[0].id, "main-db");
        assert_eq!(loaded[1].id, "main-db-2");
        assert_eq!(loaded[1].kind, DbKind::SqlServer);
    }

    #[test]
    fn credentials_are_saved_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let creds = Credentials::new(Some(dir.path().join("databases/credentials.toml")));
        creds.set("p:pg", Some("pw")).unwrap();
        assert_eq!(creds.get("p:pg").as_deref(), Some("pw"));
        creds.set("p:pg", None).unwrap();
        assert_eq!(creds.get("p:pg"), None);
    }
}
