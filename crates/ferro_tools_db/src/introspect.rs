//! The schema explorer's catalog queries, one set per engine, and how
//! their rows become explorer nodes and completion's schema.
//!
//! Every query returns text columns in a fixed order, so the same code
//! reads PostgreSQL's `information_schema`, MySQL's, SQLite's pragmas and
//! SQL Server's catalog views.

use ferro_services::{DbKind, DbObject, DbObjectKind, DbObjectPath, Row};

use crate::sql::{literal, quote_ident};

fn lit(kind: DbKind, value: &str) -> String {
    literal(kind, value)
}

/// The schema unqualified names resolve in.
pub fn default_schema_sql(kind: DbKind) -> &'static str {
    match kind {
        DbKind::PostgreSql => "SELECT current_schema()",
        DbKind::MySql | DbKind::MariaDb => "SELECT DATABASE()",
        DbKind::SqlServer => "SELECT SCHEMA_NAME()",
        DbKind::Sqlite => "SELECT 'main'",
    }
}

/// Rows: (name).
pub fn schemas_sql(kind: DbKind) -> &'static str {
    match kind {
        DbKind::PostgreSql => {
            "SELECT schema_name FROM information_schema.schemata \
             WHERE schema_name NOT IN ('pg_catalog', 'information_schema') \
             AND schema_name NOT LIKE 'pg\\_toast%' AND schema_name NOT LIKE 'pg\\_temp%' \
             ORDER BY 1"
        }
        DbKind::MySql | DbKind::MariaDb => {
            "SELECT schema_name FROM information_schema.schemata \
             WHERE schema_name NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
             ORDER BY 1"
        }
        DbKind::SqlServer => {
            "SELECT s.name FROM sys.schemas s \
             WHERE s.name NOT IN ('sys', 'INFORMATION_SCHEMA', 'guest') AND s.name NOT LIKE 'db[_]%' \
             ORDER BY 1"
        }
        DbKind::Sqlite => "SELECT name FROM pragma_database_list WHERE name <> 'temp' ORDER BY seq",
    }
}

/// Rows: (name, `table` | `view`).
pub fn tables_sql(kind: DbKind, schema: &str) -> String {
    match kind {
        DbKind::PostgreSql => format!(
            "SELECT table_name, CASE WHEN table_type = 'VIEW' THEN 'view' ELSE 'table' END \
             FROM information_schema.tables WHERE table_schema = {} ORDER BY 1",
            lit(kind, schema)
        ),
        DbKind::MySql | DbKind::MariaDb => format!(
            "SELECT table_name, IF(table_type = 'VIEW', 'view', 'table') \
             FROM information_schema.tables WHERE table_schema = {} ORDER BY 1",
            lit(kind, schema)
        ),
        DbKind::SqlServer => format!(
            "SELECT TABLE_NAME, CASE WHEN TABLE_TYPE = 'VIEW' THEN 'view' ELSE 'table' END \
             FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = {} ORDER BY 1",
            lit(kind, schema)
        ),
        DbKind::Sqlite => format!(
            "SELECT name, type FROM {}.sqlite_master \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
            quote_ident(kind, schema)
        ),
    }
}

/// Rows: (name, type, nullable `YES`/`NO`, default, primary key `1`/`0`).
pub fn columns_sql(kind: DbKind, schema: &str, table: &str) -> String {
    let (s, t) = (lit(kind, schema), lit(kind, table));
    match kind {
        DbKind::PostgreSql => format!(
            "SELECT c.column_name, \
               CASE WHEN c.data_type IN ('USER-DEFINED', 'ARRAY') THEN c.udt_name ELSE c.data_type END \
               || COALESCE('(' || c.character_maximum_length || ')', ''), \
               c.is_nullable, c.column_default, \
               CASE WHEN EXISTS (SELECT 1 FROM information_schema.table_constraints tc \
                 JOIN information_schema.key_column_usage k ON k.constraint_name = tc.constraint_name \
                   AND k.table_schema = tc.table_schema AND k.table_name = tc.table_name \
                 WHERE tc.constraint_type = 'PRIMARY KEY' AND tc.table_schema = c.table_schema \
                   AND tc.table_name = c.table_name AND k.column_name = c.column_name) \
               THEN '1' ELSE '0' END \
             FROM information_schema.columns c \
             WHERE c.table_schema = {s} AND c.table_name = {t} ORDER BY c.ordinal_position"
        ),
        DbKind::MySql | DbKind::MariaDb => format!(
            "SELECT column_name, column_type, is_nullable, column_default, \
               IF(column_key = 'PRI', '1', '0') \
             FROM information_schema.columns WHERE table_schema = {s} AND table_name = {t} \
             ORDER BY ordinal_position"
        ),
        DbKind::SqlServer => format!(
            "SELECT c.COLUMN_NAME, c.DATA_TYPE + CASE WHEN c.CHARACTER_MAXIMUM_LENGTH = -1 THEN '(max)' \
               WHEN c.CHARACTER_MAXIMUM_LENGTH IS NOT NULL \
               THEN '(' + CAST(c.CHARACTER_MAXIMUM_LENGTH AS varchar(10)) + ')' ELSE '' END, \
               c.IS_NULLABLE, c.COLUMN_DEFAULT, \
               CASE WHEN EXISTS (SELECT 1 FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
                 JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k ON k.CONSTRAINT_NAME = tc.CONSTRAINT_NAME \
                   AND k.TABLE_SCHEMA = tc.TABLE_SCHEMA AND k.TABLE_NAME = tc.TABLE_NAME \
                 WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA \
                   AND tc.TABLE_NAME = c.TABLE_NAME AND k.COLUMN_NAME = c.COLUMN_NAME) \
               THEN '1' ELSE '0' END \
             FROM INFORMATION_SCHEMA.COLUMNS c \
             WHERE c.TABLE_SCHEMA = {s} AND c.TABLE_NAME = {t} ORDER BY c.ORDINAL_POSITION"
        ),
        DbKind::Sqlite => format!(
            "SELECT name, type, CASE WHEN \"notnull\" = 0 THEN 'YES' ELSE 'NO' END, dflt_value, \
               CASE WHEN pk > 0 THEN '1' ELSE '0' END \
             FROM pragma_table_info({t}, {s}) ORDER BY cid"
        ),
    }
}

/// Rows: (name, columns, unique `1`/`0`).
pub fn indexes_sql(kind: DbKind, schema: &str, table: &str) -> String {
    let (s, t) = (lit(kind, schema), lit(kind, table));
    match kind {
        DbKind::PostgreSql => format!(
            "SELECT i.relname, \
               (SELECT string_agg(a.attname, ', ' ORDER BY array_position(ix.indkey::int2[], a.attnum)) \
                FROM pg_attribute a WHERE a.attrelid = t.oid AND a.attnum = ANY(ix.indkey)), \
               CASE WHEN ix.indisunique THEN '1' ELSE '0' END \
             FROM pg_index ix JOIN pg_class i ON i.oid = ix.indexrelid \
             JOIN pg_class t ON t.oid = ix.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace \
             WHERE n.nspname = {s} AND t.relname = {t} ORDER BY 1"
        ),
        DbKind::MySql | DbKind::MariaDb => format!(
            "SELECT index_name, GROUP_CONCAT(column_name ORDER BY seq_in_index SEPARATOR ', '), \
               IF(MIN(non_unique) = 0, '1', '0') \
             FROM information_schema.statistics WHERE table_schema = {s} AND table_name = {t} \
             GROUP BY index_name ORDER BY 1"
        ),
        DbKind::SqlServer => format!(
            "SELECT i.name, STRING_AGG(col.name, ', ') WITHIN GROUP (ORDER BY ic.key_ordinal), \
               CASE WHEN i.is_unique = 1 THEN '1' ELSE '0' END \
             FROM sys.indexes i \
             JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
             JOIN sys.columns col ON col.object_id = ic.object_id AND col.column_id = ic.column_id \
             WHERE i.object_id = OBJECT_ID({}) AND i.name IS NOT NULL \
             GROUP BY i.name, i.is_unique ORDER BY 1",
            lit(
                kind,
                &format!("{}.{}", quote_ident(kind, schema), quote_ident(kind, table))
            )
        ),
        DbKind::Sqlite => format!(
            "SELECT il.name, (SELECT group_concat(ii.name, ', ') FROM pragma_index_info(il.name, {s}) ii), \
               CASE WHEN il.\"unique\" THEN '1' ELSE '0' END \
             FROM pragma_index_list({t}, {s}) il ORDER BY 1"
        ),
    }
}

/// Rows: (name, `PRIMARY KEY` | `FOREIGN KEY`, columns, referenced table).
pub fn keys_sql(kind: DbKind, schema: &str, table: &str) -> String {
    let (s, t) = (lit(kind, schema), lit(kind, table));
    match kind {
        DbKind::PostgreSql => format!(
            "SELECT tc.constraint_name, tc.constraint_type, \
               string_agg(DISTINCT kcu.column_name, ', '), \
               COALESCE(MAX(ccu.table_schema || '.' || ccu.table_name) \
                 FILTER (WHERE tc.constraint_type = 'FOREIGN KEY'), '') \
             FROM information_schema.table_constraints tc \
             JOIN information_schema.key_column_usage kcu ON kcu.constraint_name = tc.constraint_name \
               AND kcu.table_schema = tc.table_schema AND kcu.table_name = tc.table_name \
             LEFT JOIN information_schema.constraint_column_usage ccu \
               ON ccu.constraint_name = tc.constraint_name AND ccu.constraint_schema = tc.table_schema \
             WHERE tc.table_schema = {s} AND tc.table_name = {t} \
               AND tc.constraint_type IN ('PRIMARY KEY', 'FOREIGN KEY') \
             GROUP BY tc.constraint_name, tc.constraint_type ORDER BY 2 DESC, 1"
        ),
        DbKind::MySql | DbKind::MariaDb => format!(
            "SELECT constraint_name, IF(constraint_name = 'PRIMARY', 'PRIMARY KEY', 'FOREIGN KEY'), \
               GROUP_CONCAT(column_name ORDER BY ordinal_position SEPARATOR ', '), \
               IFNULL(CONCAT(MAX(referenced_table_schema), '.', MAX(referenced_table_name)), '') \
             FROM information_schema.key_column_usage \
             WHERE table_schema = {s} AND table_name = {t} \
               AND (constraint_name = 'PRIMARY' OR referenced_table_name IS NOT NULL) \
             GROUP BY constraint_name ORDER BY 2 DESC, 1"
        ),
        DbKind::SqlServer => format!(
            "SELECT tc.CONSTRAINT_NAME, tc.CONSTRAINT_TYPE, STRING_AGG(k.COLUMN_NAME, ', '), \
               ISNULL(MAX(rt.TABLE_SCHEMA + '.' + rt.TABLE_NAME), '') \
             FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
             JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k ON k.CONSTRAINT_NAME = tc.CONSTRAINT_NAME \
               AND k.TABLE_SCHEMA = tc.TABLE_SCHEMA \
             LEFT JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS rc \
               ON rc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME AND rc.CONSTRAINT_SCHEMA = tc.TABLE_SCHEMA \
             LEFT JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS rt \
               ON rt.CONSTRAINT_NAME = rc.UNIQUE_CONSTRAINT_NAME AND rt.TABLE_SCHEMA = rc.UNIQUE_CONSTRAINT_SCHEMA \
             WHERE tc.TABLE_SCHEMA = {s} AND tc.TABLE_NAME = {t} \
               AND tc.CONSTRAINT_TYPE IN ('PRIMARY KEY', 'FOREIGN KEY') \
             GROUP BY tc.CONSTRAINT_NAME, tc.CONSTRAINT_TYPE ORDER BY 2 DESC, 1"
        ),
        DbKind::Sqlite => format!(
            "SELECT 'PRIMARY', 'PRIMARY KEY', group_concat(name, ', '), '' \
               FROM (SELECT name FROM pragma_table_info({t}, {s}) WHERE pk > 0 ORDER BY pk) \
               HAVING count(*) > 0 \
             UNION ALL \
             SELECT 'fk_' || id, 'FOREIGN KEY', group_concat(\"from\", ', '), \"table\" \
               FROM pragma_foreign_key_list({t}, {s}) GROUP BY id"
        ),
    }
}

/// Rows: (table, column, type, `table` | `view`) of one schema, for
/// completion.
pub fn all_columns_sql(kind: DbKind, schema: &str) -> String {
    let s = lit(kind, schema);
    match kind {
        DbKind::PostgreSql => format!(
            "SELECT c.table_name, c.column_name, c.data_type, \
               CASE WHEN t.table_type = 'VIEW' THEN 'view' ELSE 'table' END \
             FROM information_schema.columns c JOIN information_schema.tables t \
               ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
             WHERE c.table_schema = {s} ORDER BY c.table_name, c.ordinal_position"
        ),
        DbKind::MySql | DbKind::MariaDb => format!(
            "SELECT c.table_name, c.column_name, c.data_type, IF(t.table_type = 'VIEW', 'view', 'table') \
             FROM information_schema.columns c JOIN information_schema.tables t \
               ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
             WHERE c.table_schema = {s} ORDER BY c.table_name, c.ordinal_position"
        ),
        DbKind::SqlServer => format!(
            "SELECT c.TABLE_NAME, c.COLUMN_NAME, c.DATA_TYPE, \
               CASE WHEN t.TABLE_TYPE = 'VIEW' THEN 'view' ELSE 'table' END \
             FROM INFORMATION_SCHEMA.COLUMNS c JOIN INFORMATION_SCHEMA.TABLES t \
               ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
             WHERE c.TABLE_SCHEMA = {s} ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION"
        ),
        DbKind::Sqlite => format!(
            "SELECT m.name, p.name, p.type, m.type FROM {}.sqlite_master m \
             JOIN pragma_table_info(m.name, {s}) p \
             WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\' \
             ORDER BY m.name, p.cid",
            quote_ident(kind, schema)
        ),
    }
}

fn cell(row: &Row, ix: usize) -> String {
    row.get(ix).cloned().flatten().unwrap_or_default()
}

fn object(kind: DbObjectKind, name: String, detail: String, path: DbObjectPath) -> DbObject {
    DbObject {
        kind,
        name,
        detail,
        path,
        primary_key: false,
    }
}

pub fn schemas(rows: &[Row]) -> Vec<DbObject> {
    rows.iter()
        .map(|row| {
            let name = cell(row, 0);
            object(
                DbObjectKind::Schema,
                name.clone(),
                String::new(),
                DbObjectPath {
                    schema: Some(name),
                    ..Default::default()
                },
            )
        })
        .collect()
}

/// The two folders under a schema.
pub fn schema_folders(schema: &str) -> Vec<DbObject> {
    let path = DbObjectPath {
        schema: Some(schema.to_string()),
        ..Default::default()
    };
    vec![
        object(
            DbObjectKind::TablesFolder,
            "tables".into(),
            String::new(),
            path.clone(),
        ),
        object(
            DbObjectKind::ViewsFolder,
            "views".into(),
            String::new(),
            path,
        ),
    ]
}

/// Tables or views of a schema.
pub fn tables(rows: &[Row], schema: &str, views: bool) -> Vec<DbObject> {
    rows.iter()
        .filter(|row| (cell(row, 1) == "view") == views)
        .map(|row| {
            let name = cell(row, 0);
            object(
                if views {
                    DbObjectKind::View
                } else {
                    DbObjectKind::Table
                },
                name.clone(),
                String::new(),
                DbObjectPath {
                    schema: Some(schema.to_string()),
                    table: Some(name),
                    name: None,
                },
            )
        })
        .collect()
}

/// The folders under a table.
pub fn table_folders(path: &DbObjectPath) -> Vec<DbObject> {
    vec![
        object(
            DbObjectKind::ColumnsFolder,
            "columns".into(),
            String::new(),
            path.clone(),
        ),
        object(
            DbObjectKind::KeysFolder,
            "keys".into(),
            String::new(),
            path.clone(),
        ),
        object(
            DbObjectKind::IndexesFolder,
            "indexes".into(),
            String::new(),
            path.clone(),
        ),
    ]
}

pub fn columns(rows: &[Row], path: &DbObjectPath) -> Vec<DbObject> {
    rows.iter()
        .map(|row| {
            let name = cell(row, 0);
            let mut detail = cell(row, 1);
            if cell(row, 2).eq_ignore_ascii_case("NO") {
                detail.push_str(" NOT NULL");
            }
            let default = cell(row, 3);
            if !default.is_empty() {
                detail.push_str(" = ");
                detail.push_str(&default);
            }
            DbObject {
                kind: DbObjectKind::Column,
                name: name.clone(),
                detail,
                path: DbObjectPath {
                    name: Some(name),
                    ..path.clone()
                },
                primary_key: cell(row, 4) == "1",
            }
        })
        .collect()
}

pub fn indexes(rows: &[Row], path: &DbObjectPath) -> Vec<DbObject> {
    rows.iter()
        .map(|row| {
            let name = cell(row, 0);
            let mut detail = format!("({})", cell(row, 1));
            if cell(row, 2) == "1" {
                detail.push_str(" UNIQUE");
            }
            object(
                DbObjectKind::Index,
                name.clone(),
                detail,
                DbObjectPath {
                    name: Some(name),
                    ..path.clone()
                },
            )
        })
        .collect()
}

pub fn keys(rows: &[Row], path: &DbObjectPath) -> Vec<DbObject> {
    rows.iter()
        .map(|row| {
            let name = cell(row, 0);
            let primary = cell(row, 1).eq_ignore_ascii_case("PRIMARY KEY");
            let target = cell(row, 3);
            let detail = if primary || target.is_empty() {
                format!("({})", cell(row, 2))
            } else {
                format!("({}) → {target}", cell(row, 2))
            };
            DbObject {
                kind: if primary {
                    DbObjectKind::PrimaryKey
                } else {
                    DbObjectKind::ForeignKey
                },
                name: name.clone(),
                detail,
                path: DbObjectPath {
                    name: Some(name),
                    ..path.clone()
                },
                primary_key: primary,
            }
        })
        .collect()
}

/// Completion's tables, from [`all_columns_sql`] rows.
pub fn completion_tables(rows: &[Row], schema: &str) -> Vec<crate::complete::TableInfo> {
    let mut out: Vec<crate::complete::TableInfo> = Vec::new();
    for row in rows {
        let table = cell(row, 0);
        if out.last().is_none_or(|t| t.name != table) {
            out.push(crate::complete::TableInfo {
                schema: Some(schema.to_string()),
                name: table,
                view: cell(row, 3) == "view",
                columns: Vec::new(),
            });
        }
        if let Some(last) = out.last_mut() {
            last.columns.push((cell(row, 1), cell(row, 2)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> Row {
        cells.iter().map(|c| Some(c.to_string())).collect()
    }

    #[test]
    fn columns_describe_type_nullability_and_default() {
        let path = DbObjectPath {
            schema: Some("public".into()),
            table: Some("t".into()),
            name: None,
        };
        let cols = columns(
            &[
                row(&["id", "integer", "NO", "nextval('t_id_seq')", "1"]),
                row(&["note", "text", "YES", "", "0"]),
            ],
            &path,
        );
        assert_eq!(cols[0].detail, "integer NOT NULL = nextval('t_id_seq')");
        assert!(cols[0].primary_key);
        assert_eq!(cols[1].detail, "text");
        assert_eq!(cols[1].path.name.as_deref(), Some("note"));
    }

    #[test]
    fn keys_show_targets() {
        let path = DbObjectPath::default();
        let k = keys(
            &[
                row(&["t_pkey", "PRIMARY KEY", "id", ""]),
                row(&["t_user_fk", "FOREIGN KEY", "user_id", "public.users"]),
            ],
            &path,
        );
        assert_eq!(k[0].kind, DbObjectKind::PrimaryKey);
        assert_eq!(k[1].detail, "(user_id) → public.users");
    }

    #[test]
    fn completion_tables_group_columns() {
        let tables = completion_tables(
            &[
                row(&["a", "x", "int", "table"]),
                row(&["a", "y", "text", "table"]),
                row(&["v", "z", "int", "view"]),
            ],
            "public",
        );
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].columns.len(), 2);
        assert!(tables[1].view);
    }

    #[test]
    fn literals_in_catalog_queries_are_escaped() {
        let q = tables_sql(DbKind::PostgreSql, "o'brien");
        assert!(q.contains("'o''brien'"));
        let q = columns_sql(DbKind::SqlServer, "dbo", "x");
        assert!(q.contains("N'dbo'"));
    }
}
