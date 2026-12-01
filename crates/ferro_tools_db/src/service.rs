//! [`DbToolsService`]: the project's [`DatabaseService`].

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context as _, Result, anyhow, bail};
use ferro_services::{
    ConnectionState, DataSource, DatabaseEvent, DatabaseService, DbKind, DbObject, DbObjectKind,
    DbObjectPath, ExportFormat, PasswordStorage, Row, RowEdit, SessionId, SqlCompletion,
    StatementResult, TableRef,
};
use futures::{channel::oneshot, future::BoxFuture};

use crate::{
    complete::{self, SchemaInfo},
    config::{self, Credentials},
    driver_sqlite::Interrupt,
    export::Exporter,
    introspect,
    session::Command,
    sql,
};

/// `[database]` settings, as the service uses them.
#[derive(Debug, Clone)]
pub struct DbOptions {
    /// The project root (`.ferroide/databases.toml`, relative SQLite
    /// files). `None`: no project file.
    pub root: Option<PathBuf>,
    /// The saved-passwords file; `None` keeps passwords for the session.
    pub credentials_file: Option<PathBuf>,
    /// Rows a result set shows before the table asks for more.
    pub page_size: usize,
}

impl Default for DbOptions {
    fn default() -> Self {
        Self {
            root: None,
            credentials_file: None,
            page_size: 500,
        }
    }
}

/// A running session's handle.
struct Session {
    source: String,
    tx: async_channel::Sender<Command>,
    /// SQLite's interrupt; Tokio sessions are aborted instead.
    interrupt: Option<Interrupt>,
    abort: Option<tokio::task::AbortHandle>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Closing the channel ends the task once it waits for a command.
        self.tx.close();
    }
}

type ObjectKey = (String, Option<(DbObjectKind, DbObjectPath)>);

struct Inner {
    options: DbOptions,
    credentials: Credentials,
    sources: Mutex<Option<Vec<DataSource>>>,
    passwords: Mutex<HashMap<String, String>>,
    states: Mutex<HashMap<String, ConnectionState>>,
    sessions: Mutex<HashMap<SessionId, Session>>,
    /// One session per source for the explorer and completion.
    meta: Mutex<HashMap<String, SessionId>>,
    objects: Mutex<HashMap<ObjectKey, Vec<DbObject>>>,
    schemas: Mutex<HashMap<String, SchemaInfo>>,
    events: (
        async_channel::Sender<DatabaseEvent>,
        async_channel::Receiver<DatabaseEvent>,
    ),
    next_session: AtomicU64,
}

/// Database Tools for one project. Nothing happens until a view asks: the
/// project file is read on the first [`DatabaseService::sources`], and a
/// connection opens on a session's first statement.
#[derive(Clone)]
pub struct DbToolsService {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl DbToolsService {
    pub fn new(options: DbOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                credentials: Credentials::new(options.credentials_file.clone()),
                options,
                sources: Mutex::new(None),
                passwords: Default::default(),
                states: Default::default(),
                sessions: Default::default(),
                meta: Default::default(),
                objects: Default::default(),
                schemas: Default::default(),
                events: async_channel::unbounded(),
                next_session: AtomicU64::new(1),
            }),
        }
    }

    /// Whether nothing has happened yet: the project file not read, no
    /// session open (the lazy-loading checks).
    pub fn is_idle(&self) -> bool {
        lock(&self.inner.sources).is_none() && lock(&self.inner.sessions).is_empty()
    }

    /// Open sessions (connections, once used).
    pub fn session_count(&self) -> usize {
        lock(&self.inner.sessions).len()
    }

    /// Re-read `.ferroide/databases.toml` (it changed on disk).
    pub fn reload_sources(&self) {
        *lock(&self.inner.sources) = None;
        let _ = self.inner.events.0.try_send(DatabaseEvent::SourcesChanged);
    }

    /// The file data sources are stored in, if the project has a root.
    pub fn sources_file(&self) -> Option<PathBuf> {
        self.inner
            .options
            .root
            .as_ref()
            .map(|r| r.join(config::SOURCES_FILE))
    }

    fn source(&self, id: &str) -> Result<DataSource> {
        self.sources()
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow!("unknown data source {id}"))
    }

    fn credentials_key(&self, id: &str) -> String {
        let root = self
            .inner
            .options
            .root
            .as_ref()
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!("{root}#{id}")
    }

    fn password(&self, id: &str) -> Option<String> {
        if let Some(p) = lock(&self.inner.passwords).get(id) {
            return Some(p.clone());
        }
        let saved = self.inner.credentials.get(&self.credentials_key(id));
        if let Some(p) = &saved {
            lock(&self.inner.passwords).insert(id.to_string(), p.clone());
        }
        saved
    }

    fn set_state(&self, id: &str, state: ConnectionState) {
        let changed = lock(&self.inner.states).insert(id.to_string(), state.clone()) != Some(state);
        if changed {
            let _ = self
                .inner
                .events
                .0
                .try_send(DatabaseEvent::StateChanged(id.to_string()));
        }
    }

    /// Where a SQLite source's file is.
    fn sqlite_path(&self, source: &DataSource) -> Result<PathBuf> {
        let file = if source.file.is_empty() {
            source
                .url
                .trim_start_matches("sqlite://")
                .trim_start_matches("sqlite:")
        } else {
            source.file.as_str()
        };
        if file.is_empty() {
            bail!("the data source has no database file");
        }
        let path = Path::new(file);
        Ok(match &self.inner.options.root {
            Some(root) if path.is_relative() => root.join(path),
            _ => path.to_path_buf(),
        })
    }

    /// Start a session's task for `source`.
    fn spawn(&self, source: &DataSource, password: Option<String>) -> Result<Session> {
        let (tx, interrupt, abort) = match source.kind {
            DbKind::Sqlite => {
                let (tx, interrupt) =
                    crate::driver_sqlite::spawn(self.sqlite_path(source)?, source.read_only);
                (tx, Some(interrupt), None)
            }
            DbKind::PostgreSql => {
                let (tx, abort) = crate::driver_sqlx::spawn_pg(source, password)?;
                (tx, None, Some(abort))
            }
            DbKind::MySql | DbKind::MariaDb => {
                let (tx, abort) = crate::driver_sqlx::spawn_mysql(source.kind, source, password)?;
                (tx, None, Some(abort))
            }
            DbKind::SqlServer => {
                let (tx, abort) = crate::driver_mssql::spawn(source, password)?;
                (tx, None, Some(abort))
            }
        };
        Ok(Session {
            source: source.id.clone(),
            tx,
            interrupt,
            abort,
        })
    }

    fn sender(&self, session: SessionId) -> Result<(String, async_channel::Sender<Command>)> {
        let sessions = lock(&self.inner.sessions);
        let s = sessions
            .get(&session)
            .ok_or_else(|| anyhow!("the session is closed"))?;
        Ok((s.source.clone(), s.tx.clone()))
    }

    /// The explorer's session of a source.
    fn meta_session(&self, source: &str) -> Result<SessionId> {
        if let Some(id) = lock(&self.inner.meta).get(source).copied()
            && lock(&self.inner.sessions).contains_key(&id)
        {
            return Ok(id);
        }
        let id = self.open_session(source)?;
        lock(&self.inner.meta).insert(source.to_string(), id);
        Ok(id)
    }

    /// Run one catalog query on the explorer's session; all its rows.
    fn query_rows(&self, source: &str, query: String) -> BoxFuture<'static, Result<Vec<Row>>> {
        let session = self.meta_session(source);
        let this = self.clone();
        Box::pin(async move {
            let session = session?;
            let execution = this.run(session, vec![query], usize::MAX).await?;
            if let Some(error) = execution.error {
                bail!(error.message);
            }
            Ok(execution
                .outcomes
                .into_iter()
                .find_map(|o| match o.result {
                    StatementResult::Rows { rows, .. } => Some(rows),
                    StatementResult::Done { .. } => None,
                })
                .unwrap_or_default())
        })
    }

    fn run(
        &self,
        session: SessionId,
        statements: Vec<String>,
        page: usize,
    ) -> BoxFuture<'static, Result<ferro_services::Execution>> {
        let sender = self.sender(session);
        let this = self.clone();
        Box::pin(async move {
            let (source, tx) = sender?;
            if lock(&this.inner.states)
                .get(&source)
                .is_none_or(|s| !matches!(s, ConnectionState::Connected(_)))
            {
                this.set_state(&source, ConnectionState::Connecting);
            }
            let (reply, rx) = oneshot::channel();
            tx.send(Command::Execute {
                statements,
                page,
                reply,
            })
            .await
            .map_err(|_| anyhow!("the session is closed"))?;
            let result = rx
                .await
                .map_err(|_| anyhow!("the statement was cancelled"))?;
            match &result {
                Ok(_) => {
                    if !matches!(
                        lock(&this.inner.states).get(&source),
                        Some(ConnectionState::Connected(_))
                    ) {
                        this.set_state(&source, ConnectionState::Connected(String::new()));
                    }
                }
                Err(err) => this.set_state(&source, ConnectionState::Failed(format!("{err:#}"))),
            }
            result
        })
    }

    async fn load_schema_info(&self, source: &DataSource) -> Result<SchemaInfo> {
        if let Some(info) = lock(&self.inner.schemas).get(&source.id) {
            return Ok(info.clone());
        }
        let kind = source.kind;
        let default = self
            .query_rows(&source.id, introspect::default_schema_sql(kind).into())
            .await?
            .first()
            .and_then(|r| r.first().cloned().flatten());
        let schemas: Vec<String> = self
            .query_rows(&source.id, introspect::schemas_sql(kind).into())
            .await?
            .into_iter()
            .filter_map(|r| r.into_iter().next().flatten())
            .collect();
        let tables = match &default {
            Some(schema) => introspect::completion_tables(
                &self
                    .query_rows(&source.id, introspect::all_columns_sql(kind, schema))
                    .await?,
                schema,
            ),
            None => Vec::new(),
        };
        let info = SchemaInfo {
            default_schema: default,
            schemas,
            tables,
        };
        lock(&self.inner.schemas).insert(source.id.clone(), info.clone());
        Ok(info)
    }

    fn forget_schema(&self, source: &str) {
        lock(&self.inner.objects).retain(|(s, _), _| s != source);
        lock(&self.inner.schemas).remove(source);
    }
}

impl DatabaseService for DbToolsService {
    fn sources(&self) -> Vec<DataSource> {
        let mut sources = lock(&self.inner.sources);
        sources
            .get_or_insert_with(|| match &self.inner.options.root {
                Some(root) => config::load_sources(root).unwrap_or_else(|err| {
                    tracing::warn!("cannot read the data sources: {err:#}");
                    Vec::new()
                }),
                None => Vec::new(),
            })
            .clone()
    }

    fn save_source(&self, mut source: DataSource) -> Result<String> {
        let mut sources = self.sources();
        if source.id.is_empty() {
            source.id = config::new_id(&source.name, &sources);
        }
        if source.name.trim().is_empty() {
            source.name = source.id.clone();
        }
        let id = source.id.clone();
        match sources.iter_mut().find(|s| s.id == id) {
            Some(existing) => *existing = source,
            None => sources.push(source),
        }
        if let Some(root) = &self.inner.options.root {
            config::save_sources(root, &sources)?;
        }
        *lock(&self.inner.sources) = Some(sources);
        // Sessions of an edited source reconnect with the new settings.
        self.disconnect(&id);
        let _ = self.inner.events.0.try_send(DatabaseEvent::SourcesChanged);
        Ok(id)
    }

    fn delete_source(&self, id: &str) -> Result<()> {
        let mut sources = self.sources();
        sources.retain(|s| s.id != id);
        if let Some(root) = &self.inner.options.root {
            config::save_sources(root, &sources)?;
        }
        *lock(&self.inner.sources) = Some(sources);
        self.disconnect(id);
        self.set_password(id, None, PasswordStorage::Saved);
        let _ = self.inner.events.0.try_send(DatabaseEvent::SourcesChanged);
        Ok(())
    }

    fn set_password(&self, id: &str, password: Option<String>, storage: PasswordStorage) {
        match &password {
            Some(p) => {
                lock(&self.inner.passwords).insert(id.to_string(), p.clone());
            }
            None => {
                lock(&self.inner.passwords).remove(id);
            }
        }
        let saved = match storage {
            PasswordStorage::Saved => password.as_deref(),
            PasswordStorage::Session => None,
        };
        if let Err(err) = self.inner.credentials.set(&self.credentials_key(id), saved) {
            tracing::warn!("cannot save the password: {err:#}");
        }
        // Sessions reconnect with the new password.
        self.disconnect(id);
    }

    fn has_password(&self, id: &str) -> bool {
        self.password(id).is_some()
    }

    fn test_connection(
        &self,
        source: DataSource,
        password: Option<String>,
    ) -> BoxFuture<'static, Result<String>> {
        let password = password.or_else(|| {
            (!source.id.is_empty())
                .then(|| self.password(&source.id))
                .flatten()
        });
        let session = self.spawn(&source, password);
        Box::pin(async move {
            let session = session?;
            let (reply, rx) = oneshot::channel();
            session
                .tx
                .send(Command::Version { reply })
                .await
                .map_err(|_| anyhow!("the connection could not be started"))?;
            let version = rx.await.map_err(|_| anyhow!("the connection was closed"))?;
            drop(session);
            version
        })
    }

    fn state(&self, id: &str) -> ConnectionState {
        lock(&self.inner.states)
            .get(id)
            .cloned()
            .unwrap_or(ConnectionState::Disconnected)
    }

    fn disconnect(&self, id: &str) {
        let closed: Vec<Session> = {
            let mut sessions = lock(&self.inner.sessions);
            let ids: Vec<SessionId> = sessions
                .iter()
                .filter(|(_, s)| s.source == id)
                .map(|(k, _)| *k)
                .collect();
            ids.into_iter()
                .filter_map(|k| sessions.remove(&k))
                .collect()
        };
        for session in &closed {
            if let Some(abort) = &session.abort {
                abort.abort();
            }
            if let Some(interrupt) = &session.interrupt {
                interrupt.interrupt();
            }
        }
        lock(&self.inner.meta).remove(id);
        self.forget_schema(id);
        if !closed.is_empty() || lock(&self.inner.states).contains_key(id) {
            lock(&self.inner.states).remove(id);
            let _ = self
                .inner
                .events
                .0
                .try_send(DatabaseEvent::StateChanged(id.to_string()));
        }
    }

    fn subscribe(&self) -> async_channel::Receiver<DatabaseEvent> {
        self.inner.events.1.clone()
    }

    fn objects(
        &self,
        source: &str,
        parent: Option<(DbObjectKind, DbObjectPath)>,
    ) -> BoxFuture<'static, Result<Vec<DbObject>>> {
        let key: ObjectKey = (source.to_string(), parent.clone());
        if let Some(cached) = lock(&self.inner.objects).get(&key) {
            let cached = cached.clone();
            return Box::pin(async move { Ok(cached) });
        }
        let this = self.clone();
        let source = self.source(source);
        Box::pin(async move {
            let source = source?;
            let kind = source.kind;
            let objects = match &parent {
                None => introspect::schemas(
                    &this
                        .query_rows(&source.id, introspect::schemas_sql(kind).into())
                        .await?,
                ),
                Some((DbObjectKind::Schema, path)) => {
                    introspect::schema_folders(path.schema.as_deref().unwrap_or_default())
                }
                Some((folder @ (DbObjectKind::TablesFolder | DbObjectKind::ViewsFolder), path)) => {
                    let schema = path.schema.clone().unwrap_or_default();
                    let rows = this
                        .query_rows(&source.id, introspect::tables_sql(kind, &schema))
                        .await?;
                    introspect::tables(&rows, &schema, *folder == DbObjectKind::ViewsFolder)
                }
                Some((DbObjectKind::Table, path)) => introspect::table_folders(path),
                Some((DbObjectKind::View | DbObjectKind::ColumnsFolder, path)) => {
                    let (schema, table) = (
                        path.schema.clone().unwrap_or_default(),
                        path.table.clone().unwrap_or_default(),
                    );
                    let rows = this
                        .query_rows(&source.id, introspect::columns_sql(kind, &schema, &table))
                        .await?;
                    introspect::columns(&rows, path)
                }
                Some((DbObjectKind::IndexesFolder, path)) => {
                    let (schema, table) = (
                        path.schema.clone().unwrap_or_default(),
                        path.table.clone().unwrap_or_default(),
                    );
                    let rows = this
                        .query_rows(&source.id, introspect::indexes_sql(kind, &schema, &table))
                        .await?;
                    introspect::indexes(&rows, path)
                }
                Some((DbObjectKind::KeysFolder, path)) => {
                    let (schema, table) = (
                        path.schema.clone().unwrap_or_default(),
                        path.table.clone().unwrap_or_default(),
                    );
                    let rows = this
                        .query_rows(&source.id, introspect::keys_sql(kind, &schema, &table))
                        .await?;
                    introspect::keys(&rows, path)
                }
                Some(_) => Vec::new(),
            };
            lock(&this.inner.objects).insert(key, objects.clone());
            Ok(objects)
        })
    }

    fn refresh(&self, source: &str) {
        self.forget_schema(source);
        let _ = self
            .inner
            .events
            .0
            .try_send(DatabaseEvent::SchemaChanged(source.to_string()));
    }

    fn open_session(&self, source: &str) -> Result<SessionId> {
        let data_source = self.source(source)?;
        let session = self.spawn(&data_source, self.password(source))?;
        let id = self.inner.next_session.fetch_add(1, Ordering::SeqCst);
        lock(&self.inner.sessions).insert(id, session);
        Ok(id)
    }

    fn close_session(&self, session: SessionId) {
        let removed = lock(&self.inner.sessions).remove(&session);
        if let Some(session) = removed
            && let Some(abort) = &session.abort
        {
            abort.abort();
        }
    }

    fn execute(
        &self,
        session: SessionId,
        script: String,
    ) -> BoxFuture<'static, Result<ferro_services::Execution>> {
        let source = self
            .sender(session)
            .and_then(|(source, _)| self.source(&source));
        let this = self.clone();
        Box::pin(async move {
            let source = source?;
            let statements: Vec<String> = sql::split(&script, source.kind)
                .iter()
                .map(|s| s.text(&script).to_string())
                .collect();
            if statements.is_empty() {
                bail!("there is no statement to run");
            }
            if source.read_only
                && let Some(writing) = statements
                    .iter()
                    .find(|s| !sql::is_read_only(s, source.kind))
            {
                bail!(
                    "{} is read-only; this statement would change it: {}",
                    source.name,
                    writing.lines().next().unwrap_or_default()
                );
            }
            let ddl = statements.iter().any(|s| sql::is_ddl(s, source.kind));
            let page = this.inner.options.page_size.max(1);
            let result = this.run(session, statements, page).await;
            if ddl {
                this.refresh(&source.id);
            }
            result
        })
    }

    fn fetch_more(
        &self,
        session: SessionId,
        result: u64,
        count: usize,
    ) -> BoxFuture<'static, Result<(Vec<Row>, bool)>> {
        let sender = self.sender(session);
        Box::pin(async move {
            let (_, tx) = sender?;
            let (reply, rx) = oneshot::channel();
            tx.send(Command::Fetch {
                result,
                count,
                reply,
            })
            .await
            .map_err(|_| anyhow!("the session is closed"))?;
            rx.await
                .map_err(|_| anyhow!("the statement was cancelled"))?
        })
    }

    fn cancel(&self, session: SessionId) {
        let (source, interrupt, abort) = {
            let sessions = lock(&self.inner.sessions);
            let Some(s) = sessions.get(&session) else {
                return;
            };
            (s.source.clone(), s.interrupt.clone(), s.abort.clone())
        };
        if let Some(interrupt) = interrupt {
            interrupt.interrupt();
            return;
        }
        if let Some(abort) = abort {
            // The task and its connection go; the session gets a new one.
            abort.abort();
            if let Ok(data_source) = self.source(&source)
                && let Ok(fresh) = self.spawn(&data_source, self.password(&source))
            {
                lock(&self.inner.sessions).insert(session, fresh);
            }
        }
    }

    fn apply_edits(
        &self,
        source: &str,
        table: TableRef,
        edits: Vec<RowEdit>,
    ) -> BoxFuture<'static, Result<u64>> {
        let data_source = self.source(source);
        let session = self.meta_session(source);
        let sender = session.and_then(|s| self.sender(s));
        Box::pin(async move {
            let data_source = data_source?;
            if data_source.read_only {
                bail!("{} is read-only", data_source.name);
            }
            if edits.is_empty() {
                return Ok(0);
            }
            let (_, tx) = sender?;
            let (reply, rx) = oneshot::channel();
            tx.send(Command::Edits {
                table,
                edits,
                reply,
            })
            .await
            .map_err(|_| anyhow!("the session is closed"))?;
            rx.await.map_err(|_| anyhow!("the change was cancelled"))?
        })
    }

    fn export(
        &self,
        source: &str,
        sql_text: String,
        format: ExportFormat,
        path: PathBuf,
    ) -> BoxFuture<'static, Result<u64>> {
        let session = self.open_session(source);
        let this = self.clone();
        Box::pin(async move {
            let session = session?;
            let result = async {
                let execution = this.run(session, vec![sql_text], 1000).await?;
                if let Some(error) = execution.error {
                    bail!(error.message);
                }
                let Some((id, columns, rows, mut more)) =
                    execution.outcomes.into_iter().find_map(|o| match o.result {
                        StatementResult::Rows {
                            id,
                            columns,
                            rows,
                            has_more,
                            ..
                        } => Some((id, columns, rows, has_more)),
                        StatementResult::Done { .. } => None,
                    })
                else {
                    bail!("the statement returns no rows");
                };
                let file = fs::File::create(&path)
                    .with_context(|| format!("cannot create {}", path.display()))?;
                let mut exporter = Exporter::new(std::io::BufWriter::new(file), format, columns)?;
                for row in &rows {
                    exporter.row(row)?;
                }
                while more {
                    let (rows, has_more) = this.fetch_more(session, id, 5000).await?;
                    for row in &rows {
                        exporter.row(row)?;
                    }
                    more = has_more;
                }
                Ok(exporter.finish()?)
            }
            .await;
            this.close_session(session);
            result
        })
    }

    fn complete(
        &self,
        source: &str,
        text: String,
        offset: usize,
    ) -> BoxFuture<'static, Result<Vec<SqlCompletion>>> {
        let data_source = self.source(source);
        let this = self.clone();
        Box::pin(async move {
            let data_source = data_source?;
            let info = this
                .load_schema_info(&data_source)
                .await
                .unwrap_or_default();
            Ok(complete::complete(&text, offset, data_source.kind, &info))
        })
    }

    fn primary_key(
        &self,
        source: &str,
        table: TableRef,
    ) -> BoxFuture<'static, Result<Vec<String>>> {
        let data_source = self.source(source);
        let this = self.clone();
        Box::pin(async move {
            let data_source = data_source?;
            let schema = match table.schema.clone() {
                Some(s) => s,
                None => this
                    .load_schema_info(&data_source)
                    .await?
                    .default_schema
                    .unwrap_or_else(|| "main".into()),
            };
            let rows = this
                .query_rows(
                    &data_source.id,
                    introspect::columns_sql(data_source.kind, &schema, &table.name),
                )
                .await?;
            Ok(rows
                .into_iter()
                .filter(|r| r.get(4).cloned().flatten().as_deref() == Some("1"))
                .filter_map(|r| r.into_iter().next().flatten())
                .collect())
        })
    }
}
