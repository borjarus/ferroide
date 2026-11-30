//! Local History (plan §8, Stage 9): snapshots of files taken on save and
//! before bulk operations (Replace in Files, rollback, reset, unshelve …),
//! independent of version control.
//!
//! Snapshots live in their own SQLite file, `<data>/local_history.sqlite`,
//! apart from `state.db`: they are much larger, and losing them must never
//! cost the workspace state. A snapshot identical to the newest one of the
//! same file is not stored again. [`LocalHistory::prune`] keeps the store
//! under a size limit and drops snapshots older than a number of days; it
//! runs whenever the store is opened.

use std::{
    hash::{Hash as _, Hasher as _},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result};
use rusqlite::{Connection, OptionalExtension as _, params};

/// Default size limit of the whole store.
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 200 * 1024 * 1024;
/// Default age limit of a snapshot.
pub const DEFAULT_MAX_AGE_DAYS: u32 = 30;
/// Files larger than this are not snapshotted (generated files, dumps).
pub const MAX_SNAPSHOT_BYTES: usize = 8 * 1024 * 1024;

const DAY_MS: i64 = 86_400_000;

/// Schema migrations; entry `n` upgrades version `n` to `n + 1`.
const MIGRATIONS: &[&str] = &[r#"
    CREATE TABLE snapshots (
        id        INTEGER PRIMARY KEY AUTOINCREMENT,
        path      TEXT NOT NULL,
        timestamp INTEGER NOT NULL,
        label     TEXT NOT NULL,
        size      INTEGER NOT NULL,
        hash      INTEGER NOT NULL,
        content   BLOB NOT NULL
    );
    CREATE INDEX snapshots_by_path ON snapshots (path, timestamp);
    CREATE INDEX snapshots_by_time ON snapshots (timestamp);
"#];

/// One stored version of a file (without its content).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub id: i64,
    pub path: PathBuf,
    /// Milliseconds since the Unix epoch.
    pub timestamp: i64,
    /// Why it was taken: empty for a save, else e.g. "Before reset".
    pub label: String,
    pub size: usize,
}

pub struct LocalHistory {
    conn: Mutex<Connection>,
    /// Timestamps are strictly increasing, so the newest snapshot is
    /// well defined even within one millisecond.
    clock: Mutex<i64>,
}

fn key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn content_hash(bytes: &[u8]) -> i64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish() as i64
}

fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

impl LocalHistory {
    /// Open (or create) the store at `path` and prune it with the default
    /// limits. A broken file is moved aside and replaced by an empty one.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_limits(path, DEFAULT_MAX_TOTAL_BYTES, DEFAULT_MAX_AGE_DAYS)
    }

    pub fn open_with_limits(path: &Path, max_total_bytes: u64, max_age_days: u32) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        }
        let history = match Self::try_open(path) {
            Ok(history) => history,
            Err(err) => {
                tracing::warn!("resetting the local history {}: {err:#}", path.display());
                let aside = path.with_extension("sqlite.broken");
                let _ = std::fs::remove_file(&aside);
                std::fs::rename(path, &aside)
                    .with_context(|| format!("moving {} aside", path.display()))?;
                Self::try_open(path)?
            }
        };
        if let Err(err) = history.prune(max_total_bytes, max_age_days) {
            tracing::warn!("pruning the local history: {err:#}");
        }
        Ok(history)
    }

    fn try_open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| path.display().to_string())?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        Self::with_connection(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::with_connection(Connection::open_in_memory()?)
    }

    fn with_connection(mut conn: Connection) -> Result<Self> {
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let version = version as usize;
        if version > MIGRATIONS.len() {
            anyhow::bail!(
                "the local history has schema version {version}, newer than this FerroIDE"
            );
        }
        for (ix, sql) in MIGRATIONS.iter().enumerate().skip(version) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (ix + 1) as i64)?;
            tx.commit()?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            clock: Mutex::new(0),
        })
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> i64 {
        let mut last = self.clock.lock().unwrap_or_else(|e| e.into_inner());
        *last = wall_ms().max(*last + 1);
        *last
    }

    /// Store `bytes` as the newest version of `path`. Returns the new
    /// snapshot's id, or `None` when the content equals the newest
    /// snapshot of the file (or is too large to keep).
    pub fn record(&self, path: &Path, bytes: &[u8], label: &str) -> Result<Option<i64>> {
        let now = self.now();
        self.record_at(path, bytes, label, now)
    }

    /// [`Self::record`] at a given time (milliseconds since the epoch).
    pub fn record_at(
        &self,
        path: &Path,
        bytes: &[u8],
        label: &str,
        timestamp: i64,
    ) -> Result<Option<i64>> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return Ok(None);
        }
        let hash = content_hash(bytes);
        let path = key(path);
        let conn = self.conn();
        let newest: Option<(i64, i64, Vec<u8>)> = conn
            .query_row(
                "SELECT hash, size, content FROM snapshots WHERE path = ?1
                 ORDER BY timestamp DESC, id DESC LIMIT 1",
                params![path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((h, size, content)) = newest
            && h == hash
            && size as usize == bytes.len()
            && content == bytes
        {
            return Ok(None);
        }
        conn.execute(
            "INSERT INTO snapshots (path, timestamp, label, size, hash, content)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![path, timestamp, label, bytes.len() as i64, hash, bytes],
        )?;
        Ok(Some(conn.last_insert_rowid()))
    }

    /// Snapshots of `path`, newest first.
    pub fn list(&self, path: &Path) -> Result<Vec<Snapshot>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, path, timestamp, label, size FROM snapshots WHERE path = ?1
             ORDER BY timestamp DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![key(path)], |row| {
            Ok(Snapshot {
                id: row.get(0)?,
                path: PathBuf::from(row.get::<_, String>(1)?),
                timestamp: row.get(2)?,
                label: row.get(3)?,
                size: row.get::<_, i64>(4)? as usize,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The content of a snapshot.
    pub fn content(&self, id: i64) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT content FROM snapshots WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The bytes all snapshots take.
    pub fn total_bytes(&self) -> Result<u64> {
        let total: i64 =
            self.conn()
                .query_row("SELECT COALESCE(SUM(size), 0) FROM snapshots", [], |row| {
                    row.get(0)
                })?;
        Ok(total as u64)
    }

    /// Drop snapshots older than `max_age_days`, then the oldest ones until
    /// the store holds at most `max_total_bytes`. Returns how many were
    /// dropped.
    pub fn prune(&self, max_total_bytes: u64, max_age_days: u32) -> Result<usize> {
        self.prune_at(max_total_bytes, max_age_days, wall_ms())
    }

    /// [`Self::prune`] as if it were `now` (milliseconds since the epoch).
    pub fn prune_at(&self, max_total_bytes: u64, max_age_days: u32, now: i64) -> Result<usize> {
        let conn = self.conn();
        let cutoff = now - i64::from(max_age_days) * DAY_MS;
        let old = conn.execute(
            "DELETE FROM snapshots WHERE timestamp < ?1",
            params![cutoff],
        )?;
        let over = conn.execute(
            "DELETE FROM snapshots WHERE id IN (
                SELECT id FROM (
                    SELECT id, SUM(size) OVER (ORDER BY timestamp DESC, id DESC) AS running
                    FROM snapshots
                ) WHERE running > ?1
            )",
            params![max_total_bytes.min(i64::MAX as u64) as i64],
        )?;
        Ok(old + over)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str) -> PathBuf {
        PathBuf::from("/project/src").join(name)
    }

    #[test]
    fn records_lists_and_reads_snapshots() {
        let h = LocalHistory::open_in_memory().unwrap();
        let a = h.record(&p("a.rs"), b"one", "").unwrap().unwrap();
        let b = h
            .record(&p("a.rs"), b"two", "Before reset")
            .unwrap()
            .unwrap();
        h.record(&p("b.rs"), b"other", "").unwrap();
        let list = h.list(&p("a.rs")).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, b, "newest first");
        assert_eq!(list[0].label, "Before reset");
        assert_eq!(list[1].id, a);
        assert_eq!(list[1].size, 3);
        assert!(list[0].timestamp > list[1].timestamp);
        assert_eq!(h.content(a).unwrap().as_deref(), Some(&b"one"[..]));
        assert_eq!(h.content(9999).unwrap(), None);
        assert_eq!(h.total_bytes().unwrap(), 3 + 3 + 5);
    }

    #[test]
    fn identical_consecutive_content_is_stored_once() {
        let h = LocalHistory::open_in_memory().unwrap();
        assert!(h.record(&p("a.rs"), b"same", "").unwrap().is_some());
        assert!(h.record(&p("a.rs"), b"same", "").unwrap().is_none());
        assert!(h.record(&p("a.rs"), b"changed", "").unwrap().is_some());
        // Back to an older content: a new snapshot (only the newest counts).
        assert!(h.record(&p("a.rs"), b"same", "").unwrap().is_some());
        // Another file with the same content is independent.
        assert!(h.record(&p("b.rs"), b"same", "").unwrap().is_some());
        assert_eq!(h.list(&p("a.rs")).unwrap().len(), 3);
    }

    #[test]
    fn huge_files_are_skipped() {
        let h = LocalHistory::open_in_memory().unwrap();
        let big = vec![b'x'; MAX_SNAPSHOT_BYTES + 1];
        assert!(h.record(&p("dump.sql"), &big, "").unwrap().is_none());
        assert!(h.list(&p("dump.sql")).unwrap().is_empty());
    }

    #[test]
    fn pruning_drops_old_snapshots_and_keeps_the_size_limit() {
        let h = LocalHistory::open_in_memory().unwrap();
        let now = 1_800_000_000_000;
        h.record_at(&p("a.rs"), b"ancient", "", now - 40 * DAY_MS)
            .unwrap();
        h.record_at(&p("a.rs"), &[b'1'; 100], "", now - 3 * DAY_MS)
            .unwrap();
        h.record_at(&p("b.rs"), &[b'2'; 100], "", now - 2 * DAY_MS)
            .unwrap();
        h.record_at(&p("a.rs"), &[b'3'; 100], "", now - DAY_MS)
            .unwrap();
        // Age only.
        assert_eq!(h.prune_at(u64::MAX, 30, now).unwrap(), 1);
        assert_eq!(h.total_bytes().unwrap(), 300);
        // Size: keep the newest 250 bytes' worth (two snapshots).
        assert_eq!(h.prune_at(250, 30, now).unwrap(), 1);
        assert_eq!(h.total_bytes().unwrap(), 200);
        let a = h.list(&p("a.rs")).unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(h.content(a[0].id).unwrap().unwrap(), vec![b'3'; 100]);
        assert_eq!(h.list(&p("b.rs")).unwrap().len(), 1);
        // Nothing left to drop.
        assert_eq!(h.prune_at(250, 30, now).unwrap(), 0);
    }

    #[test]
    fn the_store_persists_and_prunes_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("local_history.sqlite");
        {
            let h = LocalHistory::open(&file).unwrap();
            h.record(&p("a.rs"), b"kept", "").unwrap();
            h.record_at(&p("a.rs"), b"stale", "", 1_000).unwrap();
        }
        let h = LocalHistory::open(&file).unwrap();
        let list = h.list(&p("a.rs")).unwrap();
        assert_eq!(list.len(), 1, "the 1970 snapshot was pruned on open");
        assert_eq!(h.content(list[0].id).unwrap().unwrap(), b"kept");
    }

    #[test]
    fn a_broken_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("local_history.sqlite");
        std::fs::write(&file, b"definitely not sqlite").unwrap();
        let h = LocalHistory::open(&file).unwrap();
        assert!(h.record(&p("a.rs"), b"x", "").unwrap().is_some());
    }
}
