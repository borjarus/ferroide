//! PostgreSQL and MySQL/MariaDB sessions through `sqlx`, on the background
//! Tokio runtime.
//!
//! Statements run as "raw SQL" (PostgreSQL's simple query protocol,
//! MySQL's text protocol), so every value arrives as the server's own text
//! (dates, numerics, arrays, JSON as `psql` / `mysql` print them) and no
//! type mapping is needed. Rows are read from the socket only as the data
//! table asks for them.

use std::time::Duration;

use anyhow::{Result, anyhow};
use ferro_services::{DataSource, DbKind, ResultColumn, Row, RowEdit, TableRef};
use futures::{StreamExt as _, future::BoxFuture};
use sqlx::{
    AssertSqlSafe, Column as _, Connection, Database, Either, Executor, Row as _, SqlSafeStr as _,
    Statement as _, TypeInfo as _,
    mysql::{MySql, MySqlConnectOptions, MySqlConnection, MySqlSslMode},
    postgres::{PgConnectOptions, PgConnection, PgSslMode, Postgres},
};

use crate::{
    session::{
        Collector, Command, Item, clean_error, fail_command, failed, hex, is_numeric_type,
        next_result_id,
    },
    sql,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Rows affected, which sqlx has no trait for.
pub(crate) trait Affected {
    fn affected(&self) -> u64;
}

impl Affected for sqlx::postgres::PgQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

impl Affected for sqlx::mysql::MySqlQueryResult {
    fn affected(&self) -> u64 {
        self.rows_affected()
    }
}

fn option<'a>(source: &'a DataSource, name: &str) -> Option<&'a str> {
    source
        .options
        .get(name)
        .map(String::as_str)
        .filter(|v| !v.is_empty())
}

pub(crate) fn pg_options(source: &DataSource, password: Option<&str>) -> Result<PgConnectOptions> {
    let mut options = if source.url.is_empty() {
        let mut o = PgConnectOptions::new_without_pgpass()
            .host(if source.host.is_empty() {
                "localhost"
            } else {
                &source.host
            })
            .port(source.port_or_default());
        if !source.user.is_empty() {
            o = o.username(&source.user);
        }
        if !source.database.is_empty() {
            o = o.database(&source.database);
        }
        o
    } else {
        source
            .url
            .parse::<PgConnectOptions>()
            .map_err(|e| anyhow!("invalid connection URL: {e}"))?
    };
    if let Some(password) = password {
        options = options.password(password);
    }
    if let Some(mode) = option(source, "sslmode") {
        options = options.ssl_mode(
            mode.parse::<PgSslMode>()
                .map_err(|e| anyhow!("invalid sslmode {mode}: {e}"))?,
        );
    }
    Ok(options.application_name("FerroIDE"))
}

pub(crate) fn mysql_options(
    source: &DataSource,
    password: Option<&str>,
) -> Result<MySqlConnectOptions> {
    let mut options = if source.url.is_empty() {
        let mut o = MySqlConnectOptions::new()
            .host(if source.host.is_empty() {
                "localhost"
            } else {
                &source.host
            })
            .port(source.port_or_default());
        if !source.user.is_empty() {
            o = o.username(&source.user);
        }
        if !source.database.is_empty() {
            o = o.database(&source.database);
        }
        o
    } else {
        source
            .url
            .parse::<MySqlConnectOptions>()
            .map_err(|e| anyhow!("invalid connection URL: {e}"))?
    };
    if let Some(password) = password {
        options = options.password(password);
    }
    if let Some(mode) = option(source, "sslmode").or_else(|| option(source, "ssl-mode")) {
        options = options.ssl_mode(
            mode.parse::<MySqlSslMode>()
                .map_err(|e| anyhow!("invalid ssl mode {mode}: {e}"))?,
        );
    }
    Ok(options)
}

/// Connects a session's connection.
pub(crate) type Connector<C> = Box<dyn Fn() -> BoxFuture<'static, Result<C>> + Send + Sync>;

pub(crate) fn pg_connector(
    source: &DataSource,
    password: Option<String>,
) -> Result<Connector<PgConnection>> {
    let options = pg_options(source, password.as_deref())?;
    Ok(Box::new(move || {
        let options = options.clone();
        Box::pin(async move {
            tokio::time::timeout(CONNECT_TIMEOUT, PgConnection::connect_with(&options))
                .await
                .map_err(|_| anyhow!("connecting timed out"))?
                .map_err(|e| anyhow!(clean_error(&e.to_string())))
        })
    }))
}

pub(crate) fn mysql_connector(
    source: &DataSource,
    password: Option<String>,
) -> Result<Connector<MySqlConnection>> {
    let options = mysql_options(source, password.as_deref())?;
    Ok(Box::new(move || {
        let options = options.clone();
        Box::pin(async move {
            tokio::time::timeout(CONNECT_TIMEOUT, MySqlConnection::connect_with(&options))
                .await
                .map_err(|_| anyhow!("connecting timed out"))?
                .map_err(|e| anyhow!(clean_error(&e.to_string())))
        })
    }))
}

fn columns<DB: Database>(columns: &[DB::Column]) -> Vec<ResultColumn> {
    columns
        .iter()
        .map(|c| {
            let type_name = c.type_info().name().to_string();
            ResultColumn {
                name: c.name().to_string(),
                numeric: is_numeric_type(&type_name),
                type_name,
            }
        })
        .collect()
}

fn cells<DB>(row: &DB::Row) -> Row
where
    DB: Database,
    for<'r> String: sqlx::Decode<'r, DB>,
    for<'r> Vec<u8>: sqlx::Decode<'r, DB>,
    usize: sqlx::ColumnIndex<DB::Row>,
{
    (0..row.len())
        .map(
            |i| match row.try_get_unchecked::<Option<String>, usize>(i) {
                Ok(value) => value,
                Err(_) => match row.try_get_unchecked::<Option<Vec<u8>>, usize>(i) {
                    Ok(value) => value.map(|b| hex(&b)),
                    Err(_) => Some("?".into()),
                },
            },
        )
        .collect()
}

/// Whether an error means the connection is gone (the next command
/// reconnects).
fn is_fatal(err: &sqlx::Error) -> bool {
    matches!(
        err,
        sqlx::Error::Io(_)
            | sqlx::Error::Protocol(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::WorkerCrashed
    )
}

/// Run a session: commands from `rx` until it closes.
pub(crate) async fn run<DB>(
    dialect: DbKind,
    connect: Connector<DB::Connection>,
    rx: async_channel::Receiver<Command>,
    version_sql: &'static str,
) where
    DB: Database,
    for<'c> &'c mut DB::Connection: Executor<'c, Database = DB>,
    for<'r> String: sqlx::Decode<'r, DB>,
    for<'r> Vec<u8>: sqlx::Decode<'r, DB>,
    usize: sqlx::ColumnIndex<DB::Row>,
    DB::QueryResult: Affected,
{
    let mut conn: Option<DB::Connection> = None;
    let mut pending: Option<Command> = None;
    loop {
        let command = match pending.take() {
            Some(command) => command,
            None => match rx.recv().await {
                Ok(command) => command,
                Err(_) => break,
            },
        };
        if conn.is_none() {
            match connect().await {
                Ok(c) => conn = Some(c),
                Err(err) => {
                    fail_command(command, err);
                    continue;
                }
            }
        }
        let Some(c) = conn.as_mut() else { continue };
        let mut lost = false;
        match command {
            Command::Version { reply } => {
                let result = sqlx::raw_sql(version_sql)
                    .fetch_one(&mut *c)
                    .await
                    .map(|row| {
                        cells::<DB>(&row)
                            .into_iter()
                            .next()
                            .flatten()
                            .unwrap_or_default()
                    })
                    .map_err(|e| {
                        lost = is_fatal(&e);
                        anyhow!(clean_error(&e.to_string()))
                    });
                let _ = reply.send(result);
            }
            Command::Fetch { reply, .. } => {
                let _ = reply.send(Err(anyhow!("the result set is closed")));
            }
            Command::Edits {
                table,
                edits,
                reply,
            } => {
                let result = apply_edits::<DB>(c, dialect, &table, &edits).await;
                if let Err(err) = &result {
                    lost = err.downcast_ref::<sqlx::Error>().is_some_and(is_fatal);
                }
                let _ = reply.send(result.map_err(|e| anyhow!(clean_error(&e.to_string()))));
            }
            Command::Execute {
                statements,
                page,
                reply,
            } => {
                let mut execution = ferro_services::Execution::default();
                let count = statements.len();
                let mut reply = Some(reply);
                for (ix, statement) in statements.into_iter().enumerate() {
                    let last = ix + 1 == count;
                    let query_like = sql::is_read_only(&statement, dialect);
                    let table = sql::single_table(&statement, dialect);
                    let mut collector = Collector::new(statement.clone());
                    let mut error = None;
                    {
                        let mut stream =
                            sqlx::raw_sql(AssertSqlSafe(statement.clone())).fetch_many(&mut *c);
                        while collector.rows.len() < page {
                            match stream.next().await {
                                None => {
                                    collector.done = true;
                                    break;
                                }
                                Some(Ok(Either::Left(result))) => {
                                    collector.push(Item::Done(Some(result.affected())));
                                }
                                Some(Ok(Either::Right(row))) => {
                                    if collector.columns.is_none() {
                                        collector.push(Item::Columns(columns::<DB>(row.columns())));
                                    }
                                    collector.push(Item::Row(cells::<DB>(&row)));
                                }
                                Some(Err(err)) => {
                                    lost = is_fatal(&err);
                                    error = Some(err);
                                    break;
                                }
                            }
                        }
                        if error.is_none() && !collector.done && last {
                            // Keep the result open for paging.
                            let id = next_result_id();
                            execution
                                .outcomes
                                .push(collector.outcome(id, true, false, query_like, table));
                            if let Some(reply) = reply.take() {
                                let _ = reply.send(Ok(execution));
                            }
                            execution = ferro_services::Execution::default();
                            loop {
                                let Ok(command) = rx.recv().await else { return };
                                match command {
                                    Command::Fetch {
                                        result,
                                        count,
                                        reply,
                                    } if result == id => {
                                        let mut rows = Vec::new();
                                        let mut finished = false;
                                        let mut fetch_error = None;
                                        while rows.len() < count {
                                            match stream.next().await {
                                                None => {
                                                    finished = true;
                                                    break;
                                                }
                                                Some(Ok(Either::Left(_))) => {}
                                                Some(Ok(Either::Right(row))) => {
                                                    rows.push(cells::<DB>(&row))
                                                }
                                                Some(Err(err)) => {
                                                    lost = is_fatal(&err);
                                                    fetch_error = Some(err);
                                                    break;
                                                }
                                            }
                                        }
                                        match fetch_error {
                                            Some(err) => {
                                                let _ = reply.send(Err(anyhow!(clean_error(
                                                    &err.to_string()
                                                ))));
                                                break;
                                            }
                                            None => {
                                                let _ = reply.send(Ok((rows, !finished)));
                                                if finished {
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    Command::Fetch { reply, .. } => {
                                        let _ =
                                            reply.send(Err(anyhow!("the result set is closed")));
                                    }
                                    other => {
                                        pending = Some(other);
                                        break;
                                    }
                                }
                            }
                            break;
                        }
                        // Not the last statement: the rest of its rows are
                        // skipped when the stream is dropped.
                    }
                    if let Some(err) = error {
                        execution = failed(execution, &statement, err);
                        break;
                    }
                    let truncated = !collector.done;
                    let empty_query = collector.columns.is_none() && query_like;
                    let mut outcome =
                        collector.outcome(next_result_id(), false, truncated, query_like, table);
                    if empty_query
                        && let ferro_services::StatementResult::Rows { columns: cols, .. } =
                            &mut outcome.result
                        && let Ok(prepared) = (&mut *c)
                            .prepare(AssertSqlSafe(statement.clone()).into_sql_str())
                            .await
                    {
                        *cols = columns::<DB>(prepared.columns());
                    }
                    execution.outcomes.push(outcome);
                }
                if let Some(reply) = reply.take() {
                    let _ = reply.send(Ok(execution));
                }
            }
        }
        if lost {
            conn = None;
        }
    }
    if let Some(c) = conn {
        let _ = c.close().await;
    }
}

async fn apply_edits<DB>(
    conn: &mut DB::Connection,
    dialect: DbKind,
    table: &TableRef,
    edits: &[RowEdit],
) -> Result<u64>
where
    DB: Database,
    for<'c> &'c mut DB::Connection: Executor<'c, Database = DB>,
    DB::QueryResult: Affected,
{
    let mut tx = conn.begin().await?;
    let mut total = 0;
    for edit in edits {
        let statement = sql::edit_statement(dialect, table, edit);
        let affected = sqlx::raw_sql(AssertSqlSafe(statement))
            .execute(&mut *tx)
            .await?
            .affected();
        if sql::edit_targets_one_row(edit) && affected != 1 {
            tx.rollback().await?;
            anyhow::bail!(
                "the change would affect {affected} rows instead of one; nothing was saved"
            );
        }
        total += affected;
    }
    tx.commit().await?;
    Ok(total)
}

/// Spawn a PostgreSQL session on the runtime.
pub(crate) fn spawn_pg(
    source: &DataSource,
    password: Option<String>,
) -> Result<(async_channel::Sender<Command>, tokio::task::AbortHandle)> {
    let connector = pg_connector(source, password)?;
    let (tx, rx) = async_channel::unbounded();
    let task = ferro_runtime::handle().spawn(run::<Postgres>(
        DbKind::PostgreSql,
        connector,
        rx,
        "SELECT version()",
    ));
    Ok((tx, task.abort_handle()))
}

/// Spawn a MySQL / MariaDB session on the runtime.
pub(crate) fn spawn_mysql(
    kind: DbKind,
    source: &DataSource,
    password: Option<String>,
) -> Result<(async_channel::Sender<Command>, tokio::task::AbortHandle)> {
    let connector = mysql_connector(source, password)?;
    let (tx, rx) = async_channel::unbounded();
    let task = ferro_runtime::handle().spawn(run::<MySql>(kind, connector, rx, "SELECT VERSION()"));
    Ok((tx, task.abort_handle()))
}
