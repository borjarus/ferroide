//! `ferro_tools_db`: Database Tools (plan §8, Stage 12).
//!
//! [`DbToolsService`] is the project's
//! [`DatabaseService`](ferro_services::DatabaseService):
//!
//! - [`config`]: data sources in `.ferroide/databases.toml`, passwords;
//! - drivers: PostgreSQL and MySQL/MariaDB through `sqlx`, SQL Server
//!   through `tiberius` (both on `ferro_runtime`'s Tokio runtime), SQLite
//!   through `rusqlite` on its own threads — one connection per session,
//!   result sets read page by page;
//! - [`introspect`]: the schema explorer's catalog queries;
//! - [`sql`]: splitting scripts, quoting, the statements of data edits;
//! - [`complete`]: schema-based completion for the SQL console;
//! - [`export`]: CSV and JSON.
//!
//! GUI-free. Nothing connects, and no runtime starts, before a view asks.

pub mod complete;
pub mod config;
mod driver_mssql;
mod driver_sqlite;
mod driver_sqlx;
pub mod export;
pub mod introspect;
mod service;
mod session;
pub mod sql;

pub use service::{DbOptions, DbToolsService};
