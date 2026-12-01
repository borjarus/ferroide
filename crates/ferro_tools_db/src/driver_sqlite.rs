//! SQLite sessions through `rusqlite` (the bundled SQLite `ferro_db`
//! already links), each on its own thread. Cancel interrupts the running
//! statement.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Result, anyhow};
use ferro_services::{DbKind, ResultColumn, Row, RowEdit, TableRef};
use rusqlite::{Connection, OpenFlags, types::ValueRef};

use crate::{
    session::{
        Collector, Command, Item, clean_error, fail_command, failed, hex, is_numeric_type,
        next_result_id,
    },
    sql,
};

/// Interrupts the statement a session is running.
#[derive(Clone, Default)]
pub(crate) struct Interrupt(Arc<Mutex<Option<rusqlite::InterruptHandle>>>);

impl Interrupt {
    pub fn interrupt(&self) {
        if let Some(handle) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            handle.interrupt();
        }
    }
}

fn value_text(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(f.to_string()),
        ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Some(hex(b)),
    }
}

fn open(path: &PathBuf, read_only: bool) -> Result<Connection> {
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_URI
    };
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| anyhow!("cannot open {}: {e}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(conn)
}

/// Start a session on its own thread.
pub(crate) fn spawn(path: PathBuf, read_only: bool) -> (async_channel::Sender<Command>, Interrupt) {
    let (tx, rx) = async_channel::unbounded();
    let interrupt = Interrupt::default();
    let handle = interrupt.clone();
    let spawned = std::thread::Builder::new()
        .name("ferro-sqlite".into())
        .spawn(move || run(path, read_only, rx, handle));
    if let Err(err) = spawned {
        tracing::error!("cannot start a SQLite session: {err}");
    }
    (tx, interrupt)
}

fn run(path: PathBuf, read_only: bool, rx: async_channel::Receiver<Command>, interrupt: Interrupt) {
    let mut conn: Option<Connection> = None;
    let mut pending: Option<Command> = None;
    loop {
        let command = match pending.take() {
            Some(c) => c,
            None => match rx.recv_blocking() {
                Ok(c) => c,
                Err(_) => return,
            },
        };
        if conn.is_none() {
            match open(&path, read_only) {
                Ok(c) => {
                    *interrupt.0.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(c.get_interrupt_handle());
                    conn = Some(c);
                }
                Err(err) => {
                    fail_command(command, err);
                    continue;
                }
            }
        }
        let Some(c) = conn.as_mut() else { continue };
        match command {
            Command::Version { reply } => {
                let version = c
                    .query_row("select sqlite_version()", [], |r| r.get::<_, String>(0))
                    .map_err(|e| anyhow!(e.to_string()));
                let _ = reply.send(version.map(|v| format!("SQLite {v}")));
            }
            Command::Fetch { reply, .. } => {
                let _ = reply.send(Err(anyhow!("the result set is closed")));
            }
            Command::Edits {
                table,
                edits,
                reply,
            } => {
                let _ = reply.send(apply_edits(c, &table, &edits));
            }
            Command::Execute {
                statements,
                page,
                reply,
            } => {
                pending = execute(c, statements, page, reply, &rx);
            }
        }
    }
}

/// Run statements; returns a command that arrived while a result was open.
fn execute(
    conn: &mut Connection,
    statements: Vec<String>,
    page: usize,
    reply: futures::channel::oneshot::Sender<Result<ferro_services::Execution>>,
    rx: &async_channel::Receiver<Command>,
) -> Option<Command> {
    let dialect = DbKind::Sqlite;
    let mut execution = ferro_services::Execution::default();
    let count = statements.len();
    for (ix, statement) in statements.into_iter().enumerate() {
        let last = ix + 1 == count;
        let table = sql::single_table(&statement, dialect);
        let mut collector = Collector::new(statement.clone());
        let mut stmt = match conn.prepare(&statement) {
            Ok(stmt) => stmt,
            Err(err) => {
                let _ = reply.send(Ok(failed(execution, &statement, err)));
                return None;
            }
        };
        if stmt.column_count() == 0 {
            match stmt.raw_execute() {
                Ok(_) => {
                    let affected = conn.changes();
                    collector.push(Item::Done(Some(affected)));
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
                    let _ = reply.send(Ok(failed(execution, &statement, err)));
                    return None;
                }
            }
        }
        let columns: Vec<ResultColumn> = stmt
            .columns()
            .map(|c| {
                let type_name = c.decl_type().unwrap_or("").to_string();
                ResultColumn {
                    name: c.name().to_string(),
                    numeric: is_numeric_type(&type_name),
                    type_name,
                }
            })
            .collect();
        let width = columns.len();
        collector.push(Item::Columns(columns));
        let mut rows = match stmt.query([]) {
            Ok(rows) => rows,
            Err(err) => {
                let _ = reply.send(Ok(failed(execution, &statement, err)));
                return None;
            }
        };
        let read = |rows: &mut rusqlite::Rows<'_>, count: usize| -> Result<(Vec<Row>, bool)> {
            let mut out = Vec::new();
            while out.len() < count {
                match rows.next() {
                    Ok(Some(row)) => out.push(
                        (0..width)
                            .map(|i| row.get_ref(i).ok().and_then(value_text))
                            .collect(),
                    ),
                    Ok(None) => return Ok((out, true)),
                    Err(err) => return Err(anyhow!(clean_error(&err.to_string()))),
                }
            }
            Ok((out, false))
        };
        let (first, finished) = match read(&mut rows, page) {
            Ok(r) => r,
            Err(err) => {
                let _ = reply.send(Ok(failed(execution, &statement, err)));
                return None;
            }
        };
        for row in first {
            collector.push(Item::Row(row));
        }
        if finished {
            collector.push(Item::Done(None));
        }
        if !finished && last {
            let id = next_result_id();
            execution
                .outcomes
                .push(collector.outcome(id, true, false, true, table));
            let _ = reply.send(Ok(execution));
            loop {
                let Ok(command) = rx.recv_blocking() else {
                    return None;
                };
                match command {
                    Command::Fetch {
                        result,
                        count,
                        reply,
                    } if result == id => match read(&mut rows, count) {
                        Ok((rows_read, finished)) => {
                            let _ = reply.send(Ok((rows_read, !finished)));
                            if finished {
                                return None;
                            }
                        }
                        Err(err) => {
                            let _ = reply.send(Err(err));
                            return None;
                        }
                    },
                    Command::Fetch { reply, .. } => {
                        let _ = reply.send(Err(anyhow!("the result set is closed")));
                    }
                    other => return Some(other),
                }
            }
        }
        execution
            .outcomes
            .push(collector.outcome(next_result_id(), false, !finished, true, table));
    }
    let _ = reply.send(Ok(execution));
    None
}

fn apply_edits(conn: &mut Connection, table: &TableRef, edits: &[RowEdit]) -> Result<u64> {
    let tx = conn.transaction()?;
    let mut total = 0;
    for edit in edits {
        let statement = sql::edit_statement(DbKind::Sqlite, table, edit);
        let affected = tx
            .execute(&statement, [])
            .map_err(|e| anyhow!(clean_error(&e.to_string())))? as u64;
        if sql::edit_targets_one_row(edit) && affected != 1 {
            anyhow::bail!(
                "the change would affect {affected} rows instead of one; nothing was saved"
            );
        }
        total += affected;
    }
    tx.commit()?;
    Ok(total)
}
