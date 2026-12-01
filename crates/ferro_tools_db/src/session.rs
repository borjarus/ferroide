//! SQL sessions: one connection each, owned by a task (or, for SQLite, a
//! thread) that runs the session's commands one after another and keeps
//! the last result set open, so the data table pages through it without
//! reading the whole result.

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use anyhow::Result;
use ferro_services::{
    Execution, ResultColumn, Row, RowEdit, StatementError, StatementOutcome, StatementResult,
    TableRef,
};
use futures::channel::oneshot;

/// A command for a session's task.
pub(crate) enum Command {
    /// Run statements one after another; result sets hold `page` rows.
    Execute {
        statements: Vec<String>,
        page: usize,
        reply: oneshot::Sender<Result<Execution>>,
    },
    /// The next rows of the open result set `result`.
    Fetch {
        result: u64,
        count: usize,
        reply: oneshot::Sender<Result<(Vec<Row>, bool)>>,
    },
    /// Apply data edits in one transaction.
    Edits {
        table: TableRef,
        edits: Vec<RowEdit>,
        reply: oneshot::Sender<Result<u64>>,
    },
    /// The server's version (connects).
    Version {
        reply: oneshot::Sender<Result<String>>,
    },
}

static NEXT_RESULT: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_result_id() -> u64 {
    NEXT_RESULT.fetch_add(1, Ordering::SeqCst)
}

/// What a driver reads from a running statement.
pub(crate) enum Item {
    Columns(Vec<ResultColumn>),
    Row(Row),
    /// The statement finished; rows affected when known.
    Done(Option<u64>),
}

/// Collects one statement's outcome while its items are read.
pub(crate) struct Collector {
    pub sql: String,
    pub started: Instant,
    pub columns: Option<Vec<ResultColumn>>,
    pub rows: Vec<Row>,
    pub affected: Option<u64>,
    pub done: bool,
}

impl Collector {
    pub fn new(sql: String) -> Self {
        Self {
            sql,
            started: Instant::now(),
            columns: None,
            rows: Vec::new(),
            affected: None,
            done: false,
        }
    }

    /// Take one item; returns false once the statement is done.
    pub fn push(&mut self, item: Item) -> bool {
        match item {
            Item::Columns(columns) => {
                self.columns.get_or_insert(columns);
            }
            Item::Row(row) => self.rows.push(row),
            Item::Done(affected) => {
                self.affected = affected;
                self.done = true;
            }
        }
        !self.done
    }

    /// The outcome; a statement that produced columns is a result set.
    /// `query_like` makes an empty result of a `SELECT` a result set too.
    pub fn outcome(
        self,
        id: u64,
        has_more: bool,
        truncated: bool,
        query_like: bool,
        table: Option<TableRef>,
    ) -> StatementOutcome {
        let elapsed_ms = self.started.elapsed().as_millis() as u64;
        let result = match self.columns {
            Some(columns) => StatementResult::Rows {
                id,
                columns,
                rows: self.rows,
                has_more,
                truncated,
                table,
            },
            None if !self.rows.is_empty() || query_like => StatementResult::Rows {
                id,
                columns: Vec::new(),
                rows: self.rows,
                has_more,
                truncated,
                table,
            },
            None => StatementResult::Done {
                affected: self.affected,
            },
        };
        StatementOutcome {
            sql: self.sql,
            result,
            elapsed_ms,
        }
    }
}

/// An execution stopped by an error.
pub(crate) fn failed(
    mut execution: Execution,
    sql: &str,
    error: impl std::fmt::Display,
) -> Execution {
    execution.error = Some(StatementError {
        sql: sql.to_string(),
        message: clean_error(&error.to_string()),
    });
    execution
}

/// Drivers' messages without their library's prefixes.
pub(crate) fn clean_error(message: &str) -> String {
    let mut text = message.trim();
    for prefix in [
        "error returned from database: ",
        "Token error: ",
        "error communicating with database: ",
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            text = rest;
        }
    }
    text.to_string()
}

/// Whether a type name is a number (right-aligned, unquoted in JSON).
pub(crate) fn is_numeric_type(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let n = n.trim_end_matches(" unsigned");
    matches!(
        n,
        "int"
            | "int2"
            | "int4"
            | "int8"
            | "integer"
            | "smallint"
            | "bigint"
            | "tinyint"
            | "mediumint"
            | "float"
            | "float4"
            | "float8"
            | "double"
            | "double precision"
            | "real"
            | "numeric"
            | "decimal"
            | "oid"
            | "money"
            | "smallmoney"
            | "serial"
            | "bigserial"
            | "number"
            | "year"
    ) || n.starts_with("decimal")
        || n.starts_with("numeric")
        || n.starts_with("intn")
        || n.starts_with("floatn")
}

/// Bytes as `0x…` (the first 64 bytes, then `…`).
pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(2 + bytes.len().min(64) * 2);
    out.push_str("0x");
    for b in bytes.iter().take(64) {
        out.push_str(&format!("{b:02X}"));
    }
    if bytes.len() > 64 {
        out.push('…');
    }
    out
}

/// Answer a command that cannot run (the connection failed).
pub(crate) fn fail_command(command: Command, err: anyhow::Error) {
    let message = format!("{err:#}");
    let err = || anyhow::anyhow!(message.clone());
    match command {
        Command::Execute { reply, .. } => {
            let _ = reply.send(Err(err()));
        }
        Command::Fetch { reply, .. } => {
            let _ = reply.send(Err(err()));
        }
        Command::Edits { reply, .. } => {
            let _ = reply.send(Err(err()));
        }
        Command::Version { reply } => {
            let _ = reply.send(Err(err()));
        }
    }
}
