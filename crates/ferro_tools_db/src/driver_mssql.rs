//! SQL Server sessions through `tiberius`, on the background Tokio
//! runtime. Batches run with `simple_query` (so `USE db` sticks); data
//! changes run through `execute` to learn the rows affected.

use std::time::Duration;

use anyhow::{Result, anyhow};
use ferro_services::{DataSource, DbKind, ResultColumn, Row, RowEdit, TableRef};
use futures::{StreamExt as _, TryStreamExt as _};
use tiberius::{
    AuthMethod, Client, ColumnData, ColumnType, Config, EncryptionLevel, FromSql, QueryItem,
    time::chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime},
};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

use crate::{
    session::{Collector, Command, Item, clean_error, fail_command, failed, hex, next_result_id},
    sql,
};

type Conn = Client<Compat<TcpStream>>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) fn config(source: &DataSource, password: Option<&str>) -> Result<Config> {
    let mut config = if source.url.is_empty() {
        let mut c = Config::new();
        c.host(if source.host.is_empty() {
            "localhost"
        } else {
            &source.host
        });
        c.port(source.port_or_default());
        if !source.database.is_empty() {
            c.database(&source.database);
        }
        c
    } else if source.url.starts_with("jdbc:") {
        Config::from_jdbc_string(&source.url)
            .map_err(|e| anyhow!("invalid connection string: {e}"))?
    } else {
        Config::from_ado_string(&source.url)
            .map_err(|e| anyhow!("invalid connection string: {e}"))?
    };
    config.application_name("FerroIDE");
    if !source.user.is_empty() {
        config.authentication(AuthMethod::sql_server(&source.user, password.unwrap_or("")));
    } else if source.url.is_empty() {
        // No user and no connection string: Windows authentication. A
        // connection string keeps whatever credentials it carries.
        #[cfg(windows)]
        config.authentication(AuthMethod::Integrated);
    }
    let option = |name: &str| source.options.get(name).map(|v| v.to_ascii_lowercase());
    match option("encrypt").as_deref() {
        Some("false" | "no" | "off") => config.encryption(EncryptionLevel::NotSupported),
        Some("login") => config.encryption(EncryptionLevel::Off),
        Some("strict") => config.encryption(EncryptionLevel::Strict),
        Some("true" | "yes" | "on" | "required") => config.encryption(EncryptionLevel::Required),
        _ => {}
    }
    if matches!(
        option("trust_server_certificate").as_deref(),
        Some("true" | "yes" | "1")
    ) {
        config.trust_cert();
    }
    Ok(config)
}

async fn connect(config: Config) -> Result<Conn> {
    let attempt = async {
        let tcp = TcpStream::connect(config.get_addr())
            .await
            .map_err(|e| anyhow!("cannot reach {}: {e}", config.get_addr()))?;
        tcp.set_nodelay(true)?;
        Client::connect(config, tcp.compat_write())
            .await
            .map_err(|e| anyhow!(clean_error(&e.to_string())))
    };
    tokio::time::timeout(CONNECT_TIMEOUT, attempt)
        .await
        .map_err(|_| anyhow!("connecting timed out"))?
}

fn type_name(ty: ColumnType) -> (&'static str, bool) {
    use ColumnType::*;
    match ty {
        Null => ("null", false),
        Bit | Bitn => ("bit", false),
        Int1 => ("tinyint", true),
        Int2 => ("smallint", true),
        Int4 => ("int", true),
        Int8 => ("bigint", true),
        Intn => ("int", true),
        Float4 => ("real", true),
        Float8 | Floatn => ("float", true),
        Money | Money4 => ("money", true),
        Decimaln | Numericn => ("decimal", true),
        Guid => ("uniqueidentifier", false),
        Datetime | Datetime4 | Datetimen => ("datetime", false),
        Daten => ("date", false),
        Timen => ("time", false),
        Datetime2 => ("datetime2", false),
        DatetimeOffsetn => ("datetimeoffset", false),
        BigVarBin | BigBinary | Image => ("varbinary", false),
        BigVarChar | BigChar | Text => ("varchar", false),
        NVarchar | NChar | NText => ("nvarchar", false),
        Xml => ("xml", false),
        Udt => ("udt", false),
        SSVariant => ("sql_variant", false),
    }
}

fn text(data: &ColumnData<'static>) -> Option<String> {
    fn chrono<'a, T: FromSql<'a> + ToString>(data: &'a ColumnData<'static>) -> Option<String> {
        T::from_sql(data).ok().flatten().map(|v| v.to_string())
    }
    match data {
        ColumnData::U8(v) => v.map(|v| v.to_string()),
        ColumnData::I16(v) => v.map(|v| v.to_string()),
        ColumnData::I32(v) => v.map(|v| v.to_string()),
        ColumnData::I64(v) => v.map(|v| v.to_string()),
        ColumnData::F32(v) => v.map(|v| v.to_string()),
        ColumnData::F64(v) => v.map(|v| v.to_string()),
        ColumnData::Bit(v) => v.map(|v| if v { "1".into() } else { "0".into() }),
        ColumnData::String(v) => v.as_ref().map(|v| v.to_string()),
        ColumnData::Guid(v) => v.map(|v| v.to_string().to_uppercase()),
        ColumnData::Binary(v) => v.as_ref().map(|v| hex(v)),
        ColumnData::Numeric(v) => v.map(|v| v.to_string()),
        ColumnData::Xml(v) => v.as_ref().map(|v| v.to_string()),
        ColumnData::DateTime(None)
        | ColumnData::SmallDateTime(None)
        | ColumnData::DateTime2(None)
        | ColumnData::Date(None)
        | ColumnData::Time(None)
        | ColumnData::DateTimeOffset(None) => None,
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            chrono::<NaiveDateTime>(data)
        }
        ColumnData::Date(_) => chrono::<NaiveDate>(data),
        ColumnData::Time(_) => chrono::<NaiveTime>(data),
        ColumnData::DateTimeOffset(_) => chrono::<DateTime<FixedOffset>>(data),
    }
}

fn columns(meta: &[tiberius::Column]) -> Vec<ResultColumn> {
    meta.iter()
        .map(|c| {
            let (name, numeric) = type_name(c.column_type());
            ResultColumn {
                name: c.name().to_string(),
                type_name: name.to_string(),
                numeric,
            }
        })
        .collect()
}

/// Statements whose rows-affected count matters (run with `execute`).
fn is_data_change(statement: &str) -> bool {
    matches!(
        sql::first_keyword(statement, DbKind::SqlServer).as_str(),
        "INSERT" | "UPDATE" | "DELETE" | "MERGE"
    )
}

/// Spawn a SQL Server session on the runtime.
pub(crate) fn spawn(
    source: &DataSource,
    password: Option<String>,
) -> Result<(async_channel::Sender<Command>, tokio::task::AbortHandle)> {
    let config = config(source, password.as_deref())?;
    let (tx, rx) = async_channel::unbounded();
    let task = ferro_runtime::handle().spawn(run(config, rx));
    Ok((tx, task.abort_handle()))
}

async fn run(config: Config, rx: async_channel::Receiver<Command>) {
    let dialect = DbKind::SqlServer;
    let mut conn: Option<Conn> = None;
    let mut pending: Option<Command> = None;
    loop {
        let command = match pending.take() {
            Some(c) => c,
            None => match rx.recv().await {
                Ok(c) => c,
                Err(_) => break,
            },
        };
        if conn.is_none() {
            match connect(config.clone()).await {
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
                let result = async {
                    let row = c.simple_query("SELECT @@VERSION").await?.into_row().await?;
                    Ok::<_, tiberius::error::Error>(
                        row.and_then(|r| r.cells().next().and_then(|(_, d)| text(d)))
                            .unwrap_or_default(),
                    )
                }
                .await
                .map(|v| v.lines().next().unwrap_or_default().trim().to_string())
                .map_err(|e| {
                    lost = matches!(e, tiberius::error::Error::Io { .. });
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
                let _ = reply.send(apply_edits(c, &table, &edits).await);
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
                    if is_data_change(&statement) {
                        match c.execute(statement.as_str(), &[]).await {
                            Ok(result) => {
                                collector.push(Item::Done(Some(result.total())));
                                execution.outcomes.push(collector.outcome(
                                    next_result_id(),
                                    false,
                                    false,
                                    false,
                                    None,
                                ));
                                continue;
                            }
                            Err(err) => {
                                lost = matches!(err, tiberius::error::Error::Io { .. });
                                execution = failed(execution, &statement, err);
                                break;
                            }
                        }
                    }
                    let mut error = None;
                    let mut second_result = false;
                    {
                        let mut stream = match c.simple_query(statement.as_str()).await {
                            Ok(stream) => stream,
                            Err(err) => {
                                lost = matches!(err, tiberius::error::Error::Io { .. });
                                execution = failed(execution, &statement, err);
                                break;
                            }
                        };
                        while collector.rows.len() < page {
                            match stream.try_next().await {
                                Ok(None) => {
                                    collector.done = true;
                                    break;
                                }
                                Ok(Some(QueryItem::Metadata(meta))) => {
                                    if collector.columns.is_some() {
                                        second_result = true;
                                        collector.done = true;
                                        break;
                                    }
                                    collector.push(Item::Columns(columns(meta.columns())));
                                }
                                Ok(Some(QueryItem::Row(row))) => {
                                    collector.push(Item::Row(
                                        row.cells().map(|(_, d)| text(d)).collect(),
                                    ));
                                }
                                Err(err) => {
                                    lost = matches!(err, tiberius::error::Error::Io { .. });
                                    error = Some(err);
                                    break;
                                }
                            }
                        }
                        if error.is_none() && !collector.done && last {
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
                                        let mut rows: Vec<Row> = Vec::new();
                                        let mut finished = false;
                                        let mut fetch_error = None;
                                        while rows.len() < count {
                                            match stream.next().await {
                                                None | Some(Ok(QueryItem::Metadata(_))) => {
                                                    finished = true;
                                                    break;
                                                }
                                                Some(Ok(QueryItem::Row(row))) => rows.push(
                                                    row.cells().map(|(_, d)| text(d)).collect(),
                                                ),
                                                Some(Err(err)) => {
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
                    }
                    if let Some(err) = error {
                        execution = failed(execution, &statement, err);
                        break;
                    }
                    let truncated = !collector.done || second_result;
                    execution.outcomes.push(collector.outcome(
                        next_result_id(),
                        false,
                        truncated,
                        query_like,
                        table,
                    ));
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

async fn apply_edits(conn: &mut Conn, table: &TableRef, edits: &[RowEdit]) -> Result<u64> {
    conn.simple_query("BEGIN TRANSACTION")
        .await?
        .into_results()
        .await?;
    let mut total = 0;
    for edit in edits {
        let statement = sql::edit_statement(DbKind::SqlServer, table, edit);
        let result = conn.execute(statement.as_str(), &[]).await;
        let affected = match result {
            Ok(r) => r.total(),
            Err(err) => {
                let _ = conn.simple_query("ROLLBACK TRANSACTION").await;
                return Err(anyhow!(clean_error(&err.to_string())));
            }
        };
        if sql::edit_targets_one_row(edit) && affected != 1 {
            conn.simple_query("ROLLBACK TRANSACTION")
                .await?
                .into_results()
                .await?;
            anyhow::bail!(
                "the change would affect {affected} rows instead of one; nothing was saved"
            );
        }
        total += affected;
    }
    conn.simple_query("COMMIT TRANSACTION")
        .await?
        .into_results()
        .await?;
    Ok(total)
}
