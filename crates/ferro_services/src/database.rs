//! Database Tools (Stage 12): data sources, the schema explorer, SQL
//! sessions with paged results, data editing and export.
//!
//! The real implementation is `ferro_tools_db::DbToolsService`; nothing in
//! it connects, starts a runtime or reads a file before a view asks
//! (the stage's "loads lazily" Definition of Done).

use std::{collections::BTreeMap, path::PathBuf};

use futures::future::BoxFuture;

use crate::Result;

/// A database engine FerroIDE can connect to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub enum DbKind {
    #[default]
    PostgreSql,
    MySql,
    MariaDb,
    Sqlite,
    SqlServer,
}

impl DbKind {
    pub const ALL: [DbKind; 5] = [
        DbKind::PostgreSql,
        DbKind::MySql,
        DbKind::MariaDb,
        DbKind::Sqlite,
        DbKind::SqlServer,
    ];

    /// Stable id, as written in `.ferroide/databases.toml`.
    pub fn id(self) -> &'static str {
        match self {
            DbKind::PostgreSql => "postgresql",
            DbKind::MySql => "mysql",
            DbKind::MariaDb => "mariadb",
            DbKind::Sqlite => "sqlite",
            DbKind::SqlServer => "sqlserver",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let id = id.to_ascii_lowercase();
        match id.as_str() {
            "postgres" | "pg" => Some(DbKind::PostgreSql),
            "mssql" => Some(DbKind::SqlServer),
            _ => Self::ALL.into_iter().find(|k| k.id() == id),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            DbKind::PostgreSql => "PostgreSQL",
            DbKind::MySql => "MySQL",
            DbKind::MariaDb => "MariaDB",
            DbKind::Sqlite => "SQLite",
            DbKind::SqlServer => "SQL Server",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            DbKind::PostgreSql => 5432,
            DbKind::MySql | DbKind::MariaDb => 3306,
            DbKind::Sqlite => 0,
            DbKind::SqlServer => 1433,
        }
    }

    /// Whether the source is a file rather than a server.
    pub fn is_file(self) -> bool {
        self == DbKind::Sqlite
    }
}

/// A connection the Database tool window lists. Stored without its
/// password in the project's `.ferroide/databases.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DataSource {
    pub id: String,
    pub name: String,
    pub kind: DbKind,
    pub host: String,
    /// 0 is the engine's default port.
    pub port: u16,
    pub database: String,
    pub user: String,
    /// SQLite: the database file, relative to the project root or absolute.
    pub file: String,
    /// A connection URL used instead of host, port, database and user
    /// (`postgres://…`, `mysql://…`). Empty is none.
    pub url: String,
    /// Driver options: `sslmode` (`disable`, `prefer`, `require`),
    /// `encrypt` / `trust_server_certificate` (SQL Server), …
    pub options: BTreeMap<String, String>,
    /// Refuse statements other than queries (`SELECT`, `SHOW`, …) and data
    /// editing.
    pub read_only: bool,
}

impl DataSource {
    pub fn port_or_default(&self) -> u16 {
        if self.port == 0 {
            self.kind.default_port()
        } else {
            self.port
        }
    }

    /// `user@host:port/database`, or the file, for the explorer.
    pub fn summary(&self) -> String {
        if self.kind.is_file() {
            return self.file.clone();
        }
        if !self.url.is_empty() {
            return strip_password(&self.url);
        }
        let mut out = String::new();
        if !self.user.is_empty() {
            out.push_str(&self.user);
            out.push('@');
        }
        out.push_str(if self.host.is_empty() {
            "localhost"
        } else {
            &self.host
        });
        out.push(':');
        out.push_str(&self.port_or_default().to_string());
        if !self.database.is_empty() {
            out.push('/');
            out.push_str(&self.database);
        }
        out
    }
}

/// A URL without the password of its user info.
pub fn strip_password(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let rest = &url[scheme_end + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    match authority.rfind('@') {
        Some(at) => {
            let user_info = &authority[..at];
            let user = user_info.split(':').next().unwrap_or("");
            format!(
                "{}://{}@{}{}",
                &url[..scheme_end],
                user,
                &authority[at + 1..],
                &rest[authority_end..]
            )
        }
        None => url.to_string(),
    }
}

/// How a password is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PasswordStorage {
    /// Until FerroIDE exits.
    #[default]
    Session,
    /// In FerroIDE's data directory, readable only by the user.
    Saved,
}

/// What a node of the schema explorer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DbObjectKind {
    Schema,
    /// The "Tables" / "Views" folders under a schema.
    TablesFolder,
    ViewsFolder,
    Table,
    View,
    /// The "Columns" / "Indexes" / "Keys" folders under a table.
    ColumnsFolder,
    IndexesFolder,
    KeysFolder,
    Column,
    Index,
    PrimaryKey,
    ForeignKey,
}

impl DbObjectKind {
    /// Whether the explorer can expand it.
    pub fn has_children(self) -> bool {
        matches!(
            self,
            DbObjectKind::Schema
                | DbObjectKind::TablesFolder
                | DbObjectKind::ViewsFolder
                | DbObjectKind::Table
                | DbObjectKind::View
                | DbObjectKind::ColumnsFolder
                | DbObjectKind::IndexesFolder
                | DbObjectKind::KeysFolder
        )
    }
}

/// Where an object is: the schema, the table and the object's own name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct DbObjectPath {
    pub schema: Option<String>,
    pub table: Option<String>,
    pub name: Option<String>,
}

/// A node of the schema explorer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbObject {
    pub kind: DbObjectKind,
    pub name: String,
    /// A column's type and nullability, an index's columns, a key's target.
    pub detail: String,
    pub path: DbObjectPath,
    /// A column of the primary key.
    pub primary_key: bool,
}

/// A table or view, as a statement names it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct TableRef {
    pub schema: Option<String>,
    pub name: String,
}

/// A column of a result set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResultColumn {
    pub name: String,
    /// The engine's type name (`int4`, `VARCHAR`, …), when known.
    pub type_name: String,
    /// Numbers are right-aligned and exported unquoted to JSON.
    pub numeric: bool,
}

/// One cell: text, or `None` for SQL NULL. Binary values are hex
/// (`0x…`).
pub type Cell = Option<String>;
pub type Row = Vec<Cell>;

/// The outcome of one statement.
#[derive(Debug, Clone, PartialEq)]
pub enum StatementResult {
    /// A statement that returns rows. `id` names the result for
    /// [`DatabaseService::fetch_more`] while `has_more` is true.
    Rows {
        id: u64,
        columns: Vec<ResultColumn>,
        rows: Vec<Row>,
        has_more: bool,
        /// Only the first page was read: a later statement of the same
        /// script ran, which closed this result.
        truncated: bool,
        /// The table the rows come from, when the statement reads one
        /// table (results of `SELECT … FROM t` can be edited when `t` has
        /// a primary key among the columns).
        table: Option<TableRef>,
    },
    /// Anything else: rows affected, when the engine says.
    Done { affected: Option<u64> },
}

/// One executed statement.
#[derive(Debug, Clone, PartialEq)]
pub struct StatementOutcome {
    /// The statement text, as split from the script.
    pub sql: String,
    pub result: StatementResult,
    pub elapsed_ms: u64,
}

/// What an execution returns: the outcomes of the statements that ran,
/// and the error that stopped the script, if one did.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Execution {
    pub outcomes: Vec<StatementOutcome>,
    pub error: Option<StatementError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementError {
    pub sql: String,
    pub message: String,
}

/// A change made in a data editor, applied by
/// [`DatabaseService::apply_edits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowEdit {
    /// `key` identifies the row (primary key columns, or every original
    /// value when the table has none); `changes` are the new values.
    Update {
        key: Vec<(String, Cell)>,
        changes: Vec<(String, Cell)>,
    },
    Insert {
        values: Vec<(String, Cell)>,
    },
    Delete {
        key: Vec<(String, Cell)>,
    },
}

/// File formats of Export Data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportFormat {
    Csv,
    Json,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Json => "json",
        }
    }
}

/// A suggestion of the SQL console's completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlCompletion {
    pub label: String,
    pub kind: SqlCompletionKind,
    /// A column's table and type, a table's schema.
    pub detail: String,
    /// What replaces the identifier before the caret.
    pub insert: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SqlCompletionKind {
    Keyword,
    Function,
    Schema,
    Table,
    View,
    Column,
}

/// Whether a data source is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    /// With the server's version.
    Connected(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseEvent {
    /// Data sources were added, edited or removed (also on disk).
    SourcesChanged,
    /// A data source connected, disconnected or failed.
    StateChanged(String),
    /// The schema of a data source should be loaded again (after DDL or
    /// Refresh).
    SchemaChanged(String),
}

/// A SQL session: one connection of one data source, where statements run
/// one after another and result sets stay open for paging.
pub type SessionId = u64;

pub trait DatabaseService: Send + Sync + 'static {
    /// The data sources of the project. Reads `.ferroide/databases.toml`
    /// the first time.
    fn sources(&self) -> Vec<DataSource>;
    /// Add or replace (by id) a data source; an empty id gets a new one,
    /// which is returned.
    fn save_source(&self, source: DataSource) -> Result<String>;
    fn delete_source(&self, id: &str) -> Result<()>;
    /// Set the password of a data source (`None` forgets it).
    fn set_password(&self, id: &str, password: Option<String>, storage: PasswordStorage);
    /// Whether a password is known for the source (asked once otherwise).
    fn has_password(&self, id: &str) -> bool;
    /// Connect to `source` with `password` without saving anything;
    /// returns the server's version.
    fn test_connection(
        &self,
        source: DataSource,
        password: Option<String>,
    ) -> BoxFuture<'static, Result<String>>;
    fn state(&self, id: &str) -> ConnectionState;
    /// Close every session and cached schema of the source.
    fn disconnect(&self, id: &str);
    fn subscribe(&self) -> async_channel::Receiver<DatabaseEvent>;

    /// Children of an explorer node; `parent` `None` lists the schemas.
    fn objects(
        &self,
        source: &str,
        parent: Option<(DbObjectKind, DbObjectPath)>,
    ) -> BoxFuture<'static, Result<Vec<DbObject>>>;
    /// Forget the cached schema so the explorer and completion load it
    /// again.
    fn refresh(&self, source: &str);

    /// Open a session (it connects on its first statement).
    fn open_session(&self, source: &str) -> Result<SessionId>;
    fn close_session(&self, session: SessionId);
    /// Run a script: its statements one after another, stopping at the
    /// first error. Each result set holds its first page; the last one
    /// stays open for [`DatabaseService::fetch_more`].
    fn execute(&self, session: SessionId, script: String) -> BoxFuture<'static, Result<Execution>>;
    /// The next `count` rows of an open result set, and whether more
    /// remain.
    fn fetch_more(
        &self,
        session: SessionId,
        result: u64,
        count: usize,
    ) -> BoxFuture<'static, Result<(Vec<Row>, bool)>>;
    /// Stop the running statement (the session's connection is dropped;
    /// the next statement reconnects).
    fn cancel(&self, session: SessionId);

    /// Apply data edits to `table` in one transaction; returns the rows
    /// changed.
    fn apply_edits(
        &self,
        source: &str,
        table: TableRef,
        edits: Vec<RowEdit>,
    ) -> BoxFuture<'static, Result<u64>>;
    /// Run `sql` again in its own session and write every row to `path`;
    /// returns the number of rows written.
    fn export(
        &self,
        source: &str,
        sql: String,
        format: ExportFormat,
        path: PathBuf,
    ) -> BoxFuture<'static, Result<u64>>;
    /// Suggestions for the SQL console at byte `offset` of `text`, from
    /// the source's schema (loaded once and cached).
    fn complete(
        &self,
        source: &str,
        text: String,
        offset: usize,
    ) -> BoxFuture<'static, Result<Vec<SqlCompletion>>>;
    /// The primary key columns of a table (data editing).
    fn primary_key(&self, source: &str, table: TableRef)
    -> BoxFuture<'static, Result<Vec<String>>>;
}

/// A project without Database Tools (the mocks' default): no sources.
#[derive(Default)]
pub struct NoDatabases {
    events: std::sync::OnceLock<(
        async_channel::Sender<DatabaseEvent>,
        async_channel::Receiver<DatabaseEvent>,
    )>,
}

impl DatabaseService for NoDatabases {
    fn sources(&self) -> Vec<DataSource> {
        Vec::new()
    }
    fn save_source(&self, _: DataSource) -> Result<String> {
        anyhow::bail!("Database Tools are not available here")
    }
    fn delete_source(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn set_password(&self, _: &str, _: Option<String>, _: PasswordStorage) {}
    fn has_password(&self, _: &str) -> bool {
        false
    }
    fn test_connection(
        &self,
        _: DataSource,
        _: Option<String>,
    ) -> BoxFuture<'static, Result<String>> {
        Box::pin(async { anyhow::bail!("Database Tools are not available here") })
    }
    fn state(&self, _: &str) -> ConnectionState {
        ConnectionState::Disconnected
    }
    fn disconnect(&self, _: &str) {}
    fn subscribe(&self) -> async_channel::Receiver<DatabaseEvent> {
        self.events.get_or_init(async_channel::unbounded).1.clone()
    }
    fn objects(
        &self,
        _: &str,
        _: Option<(DbObjectKind, DbObjectPath)>,
    ) -> BoxFuture<'static, Result<Vec<DbObject>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn refresh(&self, _: &str) {}
    fn open_session(&self, _: &str) -> Result<SessionId> {
        anyhow::bail!("Database Tools are not available here")
    }
    fn close_session(&self, _: SessionId) {}
    fn execute(&self, _: SessionId, _: String) -> BoxFuture<'static, Result<Execution>> {
        Box::pin(async { anyhow::bail!("Database Tools are not available here") })
    }
    fn fetch_more(
        &self,
        _: SessionId,
        _: u64,
        _: usize,
    ) -> BoxFuture<'static, Result<(Vec<Row>, bool)>> {
        Box::pin(async { Ok((Vec::new(), false)) })
    }
    fn cancel(&self, _: SessionId) {}
    fn apply_edits(
        &self,
        _: &str,
        _: TableRef,
        _: Vec<RowEdit>,
    ) -> BoxFuture<'static, Result<u64>> {
        Box::pin(async { anyhow::bail!("Database Tools are not available here") })
    }
    fn export(
        &self,
        _: &str,
        _: String,
        _: ExportFormat,
        _: PathBuf,
    ) -> BoxFuture<'static, Result<u64>> {
        Box::pin(async { anyhow::bail!("Database Tools are not available here") })
    }
    fn complete(
        &self,
        _: &str,
        _: String,
        _: usize,
    ) -> BoxFuture<'static, Result<Vec<SqlCompletion>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn primary_key(&self, _: &str, _: TableRef) -> BoxFuture<'static, Result<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_removed_from_urls() {
        assert_eq!(
            strip_password("postgres://app:secret@db:5432/app?sslmode=require"),
            "postgres://app@db:5432/app?sslmode=require"
        );
        assert_eq!(strip_password("mysql://db/app"), "mysql://db/app");
        assert_eq!(strip_password("plain"), "plain");
    }

    #[test]
    fn kinds_round_trip() {
        for kind in DbKind::ALL {
            assert_eq!(DbKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(DbKind::from_id("postgres"), Some(DbKind::PostgreSql));
        assert_eq!(DbKind::from_id("MSSQL"), Some(DbKind::SqlServer));
    }
}
