//! Database Tools against real engines.
//!
//! SQLite always runs (a file in a temporary folder). PostgreSQL, MySQL /
//! MariaDB and SQL Server run when a server is given:
//!
//! - `FERRO_DB_PG_URL` — `postgres://user:password@host:port/db`
//! - `FERRO_DB_MYSQL_URL` — `mysql://user:password@host:port/db`
//! - `FERRO_DB_MSSQL` — an ADO string, `server=tcp:host,1433;user=sa;password=…;TrustServerCertificate=true`
//!
//! Each test creates its own tables (named per engine run) and drops them.

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use ferro_services::{
    ConnectionState, DataSource, DatabaseService, DbKind, DbObjectKind, ExportFormat, RowEdit,
    SqlCompletionKind, StatementResult, TableRef,
};
use ferro_tools_db::{DbOptions, DbToolsService};

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    smol::block_on(async { futures_timeout(f, Duration::from_secs(60)).await })
}

async fn futures_timeout<T>(f: impl std::future::Future<Output = T>, d: Duration) -> T {
    use futures::FutureExt as _;
    let timer = smol::Timer::after(d).fuse();
    let f = f.fuse();
    futures::pin_mut!(timer, f);
    futures::select! {
        v = f => v,
        _ = timer => panic!("timed out"),
    }
}

struct Engine {
    service: DbToolsService,
    source: String,
    kind: DbKind,
    schema: String,
    _dir: tempfile::TempDir,
}

fn engine(source: DataSource, password: Option<String>, schema: &str) -> Engine {
    let dir = tempfile::tempdir().unwrap();
    let service = DbToolsService::new(DbOptions {
        root: Some(dir.path().to_path_buf()),
        credentials_file: Some(dir.path().join("credentials.toml")),
        page_size: 50,
    });
    let kind = source.kind;
    let id = service.save_source(source).unwrap();
    if let Some(password) = password {
        service.set_password(
            &id,
            Some(password),
            ferro_services::PasswordStorage::Session,
        );
    }
    Engine {
        service,
        source: id,
        kind,
        schema: schema.to_string(),
        _dir: dir,
    }
}

fn sqlite() -> Engine {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("app.db");
    let mut e = engine(
        DataSource {
            name: "Local SQLite".into(),
            kind: DbKind::Sqlite,
            file: file.to_string_lossy().into_owned(),
            ..Default::default()
        },
        None,
        "main",
    );
    // Keep the database folder alive with the engine.
    e._dir = dir;
    e
}

/// `scheme://user:password@host:port/db` → its parts.
fn from_url(url: &str, kind: DbKind) -> (DataSource, Option<String>) {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (auth, hostpart) = rest.rsplit_once('@').unwrap_or(("", rest));
    let (user, password) = match auth.split_once(':') {
        Some((u, p)) => (u.to_string(), Some(p.to_string())),
        None => (auth.to_string(), None),
    };
    let (hostport, database) = hostpart.split_once('/').unwrap_or((hostpart, ""));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().unwrap_or(0)),
        None => (hostport.to_string(), 0),
    };
    let database = database.split('?').next().unwrap_or_default().to_string();
    (
        DataSource {
            name: format!("{} test", kind.display_name()),
            kind,
            host,
            port,
            user,
            database,
            options: BTreeMap::from([("sslmode".to_string(), "disable".to_string())]),
            ..Default::default()
        },
        password,
    )
}

fn engines() -> Vec<Engine> {
    let mut out = vec![sqlite()];
    if let Ok(url) = std::env::var("FERRO_DB_PG_URL") {
        let (source, password) = from_url(&url, DbKind::PostgreSql);
        out.push(engine(source, password, "public"));
    }
    if let Ok(url) = std::env::var("FERRO_DB_MYSQL_URL") {
        let (mut source, password) = from_url(&url, DbKind::MySql);
        source.options.insert("sslmode".into(), "disabled".into());
        let schema = source.database.clone();
        out.push(engine(source, password, &schema));
    }
    if let Ok(ado) = std::env::var("FERRO_DB_MSSQL") {
        out.push(engine(
            DataSource {
                name: "SQL Server test".into(),
                kind: DbKind::SqlServer,
                url: ado,
                ..Default::default()
            },
            None,
            "dbo",
        ));
    }
    out
}

fn int_type(kind: DbKind) -> &'static str {
    match kind {
        DbKind::Sqlite => "INTEGER",
        _ => "INT",
    }
}

fn text_type(kind: DbKind) -> &'static str {
    match kind {
        DbKind::SqlServer => "NVARCHAR(100)",
        DbKind::MySql | DbKind::MariaDb => "VARCHAR(100)",
        _ => "TEXT",
    }
}

/// `CREATE TABLE` + inserts of `n` rows, as one script.
fn setup(e: &Engine, table: &str, n: usize) -> String {
    let k = e.kind;
    let mut script = format!(
        "DROP TABLE IF EXISTS {table};\nCREATE TABLE {table} (id {} PRIMARY KEY, name {}, score {});\n",
        int_type(k),
        text_type(k),
        int_type(k)
    );
    // Batches of inserts (SQL Server allows 1000 rows per VALUES).
    let mut ix = 1;
    while ix <= n {
        let end = (ix + 499).min(n);
        let values: Vec<String> = (ix..=end)
            .map(|i| {
                let name = if i % 10 == 0 {
                    "NULL".to_string()
                } else {
                    format!("'name {i}'")
                };
                format!("({i}, {name}, {})", i * 2)
            })
            .collect();
        script.push_str(&format!(
            "INSERT INTO {table} (id, name, score) VALUES {};\n",
            values.join(", ")
        ));
        ix = end + 1;
    }
    script
}

#[test]
fn scripts_page_through_results() {
    for e in engines() {
        let table = "ferro_paging";
        let session = e.service.open_session(&e.source).unwrap();
        let execution = block(e.service.execute(session, setup(&e, table, 120))).unwrap();
        assert!(
            execution.error.is_none(),
            "{:?}: {:?}",
            e.kind,
            execution.error
        );
        assert!(matches!(
            e.service.state(&e.source),
            ConnectionState::Connected(_)
        ));

        let execution = block(e.service.execute(
            session,
            format!("select id, name, score from {table} order by id"),
        ))
        .unwrap();
        let StatementResult::Rows {
            id,
            columns,
            rows,
            has_more,
            table: from,
            ..
        } = &execution.outcomes[0].result
        else {
            panic!("{:?}: expected rows", e.kind)
        };
        assert_eq!(columns.len(), 3, "{:?}", e.kind);
        assert_eq!(columns[0].name.to_lowercase(), "id");
        assert!(columns[0].numeric, "{:?}: {:?}", e.kind, columns[0]);
        assert_eq!(rows.len(), 50);
        assert!(has_more);
        assert_eq!(
            rows[0],
            vec![Some("1".into()), Some("name 1".into()), Some("2".into())]
        );
        assert_eq!(rows[9][1], None, "NULL stays NULL");
        assert_eq!(from.as_ref().map(|t| t.name.as_str()), Some(table));

        let (more, still) = block(e.service.fetch_more(session, *id, 50)).unwrap();
        assert_eq!(more.len(), 50);
        assert!(still);
        assert_eq!(more[0][0].as_deref(), Some("51"));
        let (last, still) = block(e.service.fetch_more(session, *id, 50)).unwrap();
        assert_eq!(last.len(), 20);
        assert!(!still, "{:?}", e.kind);

        // A new statement closes the open result.
        let execution = block(e.service.execute(
            session,
            format!("select count(*) from {table}; update {table} set score = 0 where id <= 3"),
        ))
        .unwrap();
        assert_eq!(execution.outcomes.len(), 2);
        match &execution.outcomes[0].result {
            StatementResult::Rows { rows, .. } => assert_eq!(rows[0][0].as_deref(), Some("120")),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            execution.outcomes[1].result,
            StatementResult::Done { affected: Some(3) },
            "{:?}",
            e.kind
        );
        block(e.service.execute(session, format!("drop table {table}"))).unwrap();
        e.service.close_session(session);
    }
}

#[test]
fn errors_stop_the_script() {
    for e in engines() {
        let session = e.service.open_session(&e.source).unwrap();
        let execution = block(e.service.execute(
            session,
            "select 1; select * from no_such_table_here; select 2".into(),
        ))
        .unwrap();
        assert_eq!(execution.outcomes.len(), 1, "{:?}", e.kind);
        let error = execution.error.expect("an error");
        assert!(error.sql.contains("no_such_table_here"));
        assert!(
            error.message.to_lowercase().contains("no_such_table_here")
                || error.message.to_lowercase().contains("does not exist")
                || error.message.to_lowercase().contains("invalid object"),
            "{:?}: {}",
            e.kind,
            error.message
        );
        // The session still works.
        let execution = block(e.service.execute(session, "select 3".into())).unwrap();
        assert!(execution.error.is_none());
    }
}

#[test]
fn explorer_lists_schema_tables_columns_and_keys() {
    for e in engines() {
        let session = e.service.open_session(&e.source).unwrap();
        let k = e.kind;
        let script = format!(
            "DROP TABLE IF EXISTS ferro_orders;\nDROP TABLE IF EXISTS ferro_users;\n\
             CREATE TABLE ferro_users (id {int} PRIMARY KEY, email {text} NOT NULL);\n\
             CREATE TABLE ferro_orders (id {int} PRIMARY KEY, user_id {int}, total {int}, FOREIGN KEY (user_id) REFERENCES ferro_users(id));\n\
             CREATE INDEX ferro_orders_user ON ferro_orders (user_id)",
            int = int_type(k),
            text = text_type(k)
        );
        let execution = block(e.service.execute(session, script)).unwrap();
        assert!(execution.error.is_none(), "{:?}: {:?}", k, execution.error);

        let schemas = block(e.service.objects(&e.source, None)).unwrap();
        let schema = schemas
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(&e.schema))
            .unwrap_or_else(|| panic!("{k:?}: {} not in {schemas:?}", e.schema));
        let folders = block(
            e.service
                .objects(&e.source, Some((schema.kind, schema.path.clone()))),
        )
        .unwrap();
        let tables_folder = folders
            .iter()
            .find(|f| f.kind == DbObjectKind::TablesFolder)
            .unwrap();
        let tables = block(e.service.objects(
            &e.source,
            Some((tables_folder.kind, tables_folder.path.clone())),
        ))
        .unwrap();
        let orders = tables
            .iter()
            .find(|t| t.name == "ferro_orders")
            .expect("orders");
        let parts = block(
            e.service
                .objects(&e.source, Some((orders.kind, orders.path.clone()))),
        )
        .unwrap();
        let cols_folder = parts
            .iter()
            .find(|p| p.kind == DbObjectKind::ColumnsFolder)
            .unwrap();
        let cols = block(e.service.objects(
            &e.source,
            Some((cols_folder.kind, cols_folder.path.clone())),
        ))
        .unwrap();
        let names: Vec<_> = cols.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["id", "user_id", "total"], "{k:?}");
        assert!(cols[0].primary_key);
        let keys_folder = parts
            .iter()
            .find(|p| p.kind == DbObjectKind::KeysFolder)
            .unwrap();
        let keys = block(e.service.objects(
            &e.source,
            Some((keys_folder.kind, keys_folder.path.clone())),
        ))
        .unwrap();
        assert!(
            keys.iter().any(|k| k.kind == DbObjectKind::PrimaryKey),
            "{k:?}: {keys:?}"
        );
        let fk = keys
            .iter()
            .find(|k| k.kind == DbObjectKind::ForeignKey)
            .unwrap_or_else(|| panic!("{k:?}: no foreign key in {keys:?}"));
        assert!(
            fk.detail.contains("user_id") && fk.detail.contains("ferro_users"),
            "{k:?}: {fk:?}"
        );
        let idx_folder = parts
            .iter()
            .find(|p| p.kind == DbObjectKind::IndexesFolder)
            .unwrap();
        let idx = block(
            e.service
                .objects(&e.source, Some((idx_folder.kind, idx_folder.path.clone()))),
        )
        .unwrap();
        assert!(
            idx.iter().any(|i| i.name == "ferro_orders_user"),
            "{k:?}: {idx:?}"
        );

        // Completion from the schema.
        let text = "select o. from ferro_orders o".to_string();
        let items = block(e.service.complete(&e.source, text, "select o.".len())).unwrap();
        let labels: Vec<_> = items.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, vec!["id", "total", "user_id"], "{k:?}");
        let items = block(
            e.service
                .complete(&e.source, "select * from ferro_u".into(), 21),
        )
        .unwrap();
        assert_eq!(items[0].label, "ferro_users");
        assert_eq!(items[0].kind, SqlCompletionKind::Table);

        let pk = block(e.service.primary_key(
            &e.source,
            TableRef {
                schema: None,
                name: "ferro_orders".into(),
            },
        ))
        .unwrap();
        assert_eq!(pk, vec!["id"]);

        block(e.service.execute(
            session,
            "drop table ferro_orders; drop table ferro_users".into(),
        ))
        .unwrap();
    }
}

#[test]
fn edits_apply_in_a_transaction() {
    for e in engines() {
        let table = "ferro_edits";
        let session = e.service.open_session(&e.source).unwrap();
        let execution = block(e.service.execute(session, setup(&e, table, 5))).unwrap();
        assert!(execution.error.is_none());
        let t = TableRef {
            schema: None,
            name: table.into(),
        };
        let changed = block(e.service.apply_edits(
            &e.source,
            t.clone(),
            vec![
                RowEdit::Update {
                    key: vec![("id".into(), Some("1".into()))],
                    changes: vec![
                        ("name".into(), Some("O'Brien".into())),
                        ("score".into(), None),
                    ],
                },
                RowEdit::Insert {
                    values: vec![
                        ("id".into(), Some("6".into())),
                        ("name".into(), Some("new".into())),
                    ],
                },
                RowEdit::Delete {
                    key: vec![("id".into(), Some("2".into()))],
                },
            ],
        ))
        .unwrap();
        assert_eq!(changed, 3, "{:?}", e.kind);
        let execution = block(e.service.execute(
            session,
            format!("select id, name, score from {table} order by id"),
        ))
        .unwrap();
        let StatementResult::Rows { rows, .. } = &execution.outcomes[0].result else {
            panic!()
        };
        let ids: Vec<_> = rows.iter().map(|r| r[0].clone().unwrap()).collect();
        assert_eq!(ids, vec!["1", "3", "4", "5", "6"]);
        assert_eq!(rows[0][1].as_deref(), Some("O'Brien"));
        assert_eq!(rows[0][2], None);

        // A key matching no row rolls everything back.
        let err = block(e.service.apply_edits(
            &e.source,
            t,
            vec![
                RowEdit::Update {
                    key: vec![("id".into(), Some("3".into()))],
                    changes: vec![("name".into(), Some("changed".into()))],
                },
                RowEdit::Delete {
                    key: vec![("id".into(), Some("999".into()))],
                },
            ],
        ))
        .unwrap_err();
        assert!(err.to_string().contains("0 rows"), "{err}");
        let execution = block(
            e.service
                .execute(session, format!("select name from {table} where id = 3")),
        )
        .unwrap();
        let StatementResult::Rows { rows, .. } = &execution.outcomes[0].result else {
            panic!()
        };
        assert_eq!(
            rows[0][0].as_deref(),
            Some("name 3"),
            "{:?}: rolled back",
            e.kind
        );
        block(e.service.execute(session, format!("drop table {table}"))).unwrap();
    }
}

#[test]
fn export_writes_every_row() {
    for e in engines() {
        let table = "ferro_export";
        let session = e.service.open_session(&e.source).unwrap();
        block(e.service.execute(session, setup(&e, table, 1234))).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let csv: PathBuf = dir.path().join("out.csv");
        let n = block(e.service.export(
            &e.source,
            format!("select id, name from {table} order by id"),
            ExportFormat::Csv,
            csv.clone(),
        ))
        .unwrap();
        assert_eq!(n, 1234);
        let text = std::fs::read_to_string(&csv).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0].to_lowercase(), "id,name");
        assert_eq!(lines[1], "1,name 1");
        assert_eq!(lines[10], "10,");
        assert_eq!(lines.len(), 1235);
        let json = dir.path().join("out.json");
        block(e.service.export(
            &e.source,
            format!("select id, name from {table} where id <= 2 order by id"),
            ExportFormat::Json,
            json.clone(),
        ))
        .unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
        assert_eq!(
            value[0]["id"],
            serde_json::json!(1),
            "{:?}: {value}",
            e.kind
        );
        assert_eq!(value[1]["name"], serde_json::json!("name 2"));
        block(e.service.execute(session, format!("drop table {table}"))).unwrap();
    }
}

#[test]
fn read_only_sources_refuse_changes() {
    let e = sqlite();
    let mut source = e.service.sources()[0].clone();
    let session = e.service.open_session(&e.source).unwrap();
    block(e.service.execute(session, "create table t (a int)".into())).unwrap();
    source.read_only = true;
    e.service.save_source(source).unwrap();
    let session = e.service.open_session(&e.source).unwrap();
    let err = block(
        e.service
            .execute(session, "insert into t values (1)".into()),
    )
    .unwrap_err();
    assert!(err.to_string().contains("read-only"), "{err}");
    let ok = block(e.service.execute(session, "select * from t".into())).unwrap();
    assert!(ok.error.is_none());
}

#[test]
fn cancel_interrupts_a_long_statement() {
    let e = sqlite();
    let session = e.service.open_session(&e.source).unwrap();
    let service = e.service.clone();
    let running = std::thread::spawn(move || {
        block(service.execute(
            session,
            "with recursive c(x) as (select 1 union all select x + 1 from c) select count(*) from c".into(),
        ))
    });
    std::thread::sleep(Duration::from_millis(300));
    e.service.cancel(session);
    let execution = running.join().unwrap().unwrap();
    let error = execution.error.expect("interrupted");
    assert!(error.message.contains("interrupt"), "{}", error.message);
}

#[test]
fn bad_connections_report_errors_without_hanging() {
    let e = engine(
        DataSource {
            name: "Nowhere".into(),
            kind: DbKind::PostgreSql,
            host: "127.0.0.1".into(),
            port: 1,
            user: "x".into(),
            ..Default::default()
        },
        None,
        "public",
    );
    let source = e.service.sources()[0].clone();
    let err = block(e.service.test_connection(source, None)).unwrap_err();
    assert!(!err.to_string().is_empty());
    let session = e.service.open_session(&e.source).unwrap();
    assert!(block(e.service.execute(session, "select 1".into())).is_err());
    assert!(matches!(
        e.service.state(&e.source),
        ConnectionState::Failed(_)
    ));
}

#[test]
fn nothing_starts_until_used() {
    // Creating the service reads no file and starts no runtime.
    let dir = tempfile::tempdir().unwrap();
    let _service = DbToolsService::new(DbOptions {
        root: Some(dir.path().to_path_buf()),
        ..Default::default()
    });
    assert!(!dir.path().join(".ferroide").exists());
}
