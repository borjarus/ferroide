//! Schema-based completion for the SQL console.
//!
//! The statement around the caret is tokenized; the words before the
//! caret decide what fits: after `FROM` / `JOIN` / `INTO` / `UPDATE`
//! tables, after `alias.` the columns of that table (or the tables of a
//! schema), in a select list or a condition the columns of the tables the
//! statement names, keywords and functions elsewhere.

use std::collections::BTreeMap;

use ferro_services::{DbKind, SqlCompletion, SqlCompletionKind};

use crate::sql::{self, Token, TokenKind};

/// What completion knows about a data source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaInfo {
    /// The schema unqualified names resolve in (`public`, the database).
    pub default_schema: Option<String>,
    pub schemas: Vec<String>,
    pub tables: Vec<TableInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableInfo {
    pub schema: Option<String>,
    pub name: String,
    pub view: bool,
    /// (name, type)
    pub columns: Vec<(String, String)>,
}

impl SchemaInfo {
    fn find_table(&self, schema: Option<&str>, name: &str) -> Option<&TableInfo> {
        let matches = |t: &&TableInfo| t.name.eq_ignore_ascii_case(name);
        match schema {
            Some(schema) => self.tables.iter().filter(matches).find(|t| {
                t.schema
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(schema))
            }),
            None => {
                let default = self.default_schema.as_deref();
                self.tables
                    .iter()
                    .filter(matches)
                    .find(|t| t.schema.as_deref() == default)
                    .or_else(|| self.tables.iter().find(matches))
            }
        }
    }
}

const KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "AND",
    "OR",
    "NOT",
    "NULL",
    "IS",
    "IN",
    "LIKE",
    "BETWEEN",
    "EXISTS",
    "AS",
    "ON",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "OUTER",
    "CROSS",
    "GROUP",
    "BY",
    "ORDER",
    "ASC",
    "DESC",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "DISTINCT",
    "UNION",
    "ALL",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "CREATE",
    "TABLE",
    "VIEW",
    "INDEX",
    "ALTER",
    "DROP",
    "ADD",
    "COLUMN",
    "PRIMARY",
    "KEY",
    "FOREIGN",
    "REFERENCES",
    "DEFAULT",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "WITH",
    "RETURNING",
    "TRUNCATE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "EXPLAIN",
    "TRUE",
    "FALSE",
];

const FUNCTIONS: &[&str] = &[
    "COUNT",
    "SUM",
    "AVG",
    "MIN",
    "MAX",
    "COALESCE",
    "NULLIF",
    "CAST",
    "LOWER",
    "UPPER",
    "LENGTH",
    "SUBSTRING",
    "TRIM",
    "REPLACE",
    "ROUND",
    "ABS",
    "NOW",
    "CURRENT_TIMESTAMP",
    "CURRENT_DATE",
    "CONCAT",
];

/// Where the caret is, for choosing suggestions.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Context {
    /// After `FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE`: tables.
    Table,
    /// After `qualifier.`: its columns, or a schema's tables.
    Member(String),
    /// A select list, condition, `SET`, `ORDER BY`: columns and more.
    Expression,
    Other,
}

/// Completions at byte `offset` of `text` (the whole console; only the
/// statement around the caret is read).
pub fn complete(
    text: &str,
    offset: usize,
    dialect: DbKind,
    schema: &SchemaInfo,
) -> Vec<SqlCompletion> {
    let offset = offset.min(text.len());
    let statement = sql::statement_at(text, offset, dialect)
        .map(|s| s.range.start.min(offset)..s.range.end.max(offset))
        .unwrap_or(0..text.len());
    // From the statement's start up to the end of its line or text, so
    // aliases defined after the caret (`select u.| from users u`) count.
    let sql = &text[statement.clone()];
    let caret = offset - statement.start;
    let tokens: Vec<Token> = sql::tokenize(sql, dialect);

    // The identifier being typed.
    let prefix_start = sql[..caret]
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '$')
        .last()
        .map_or(caret, |(i, _)| i);
    let prefix = &sql[prefix_start..caret];
    // Inside a string or comment: nothing.
    let inside = |t: &Token| {
        let text = &sql[t.range.clone()];
        match t.kind {
            TokenKind::String => t.range.start < caret && caret < t.range.end,
            // A line comment runs to the end of its line, caret included.
            TokenKind::Comment if !text.starts_with("/*") => {
                t.range.start < caret && caret <= t.range.end
            }
            TokenKind::Comment => t.range.start < caret && caret < t.range.end,
            _ => false,
        }
    };
    if tokens.iter().any(inside) {
        return Vec::new();
    }

    let before: Vec<&Token> = tokens
        .iter()
        .filter(|t| t.range.end <= prefix_start && !t.is_trivia())
        .collect();
    let context = context(sql, &before);
    let aliases = aliases(sql, &tokens, dialect, schema);

    let mut out: Vec<SqlCompletion> = Vec::new();
    let mut push = |label: String, kind: SqlCompletionKind, detail: String| {
        out.push(SqlCompletion {
            insert: label.clone(),
            label,
            kind,
            detail,
        });
    };
    match &context {
        Context::Member(qualifier) => {
            if let Some(table) = aliases
                .get(&qualifier.to_lowercase())
                .and_then(|(schema_name, name)| schema.find_table(schema_name.as_deref(), name))
                .or_else(|| schema.find_table(None, qualifier))
            {
                for (column, ty) in &table.columns {
                    push(
                        column.clone(),
                        SqlCompletionKind::Column,
                        format!("{}: {ty}", table.name),
                    );
                }
            } else {
                for table in schema.tables.iter().filter(|t| {
                    t.schema
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(qualifier))
                }) {
                    push(table.name.clone(), table_kind(table), qualifier.clone());
                }
            }
        }
        Context::Table => {
            for table in &schema.tables {
                let visible = table.schema.is_none() || table.schema == schema.default_schema;
                let label = if visible {
                    table.name.clone()
                } else {
                    format!(
                        "{}.{}",
                        table.schema.as_deref().unwrap_or_default(),
                        table.name
                    )
                };
                push(
                    label,
                    table_kind(table),
                    table.schema.clone().unwrap_or_default(),
                );
            }
            for name in &schema.schemas {
                push(name.clone(), SqlCompletionKind::Schema, String::new());
            }
        }
        Context::Expression | Context::Other => {
            if context == Context::Expression {
                let mut seen = Vec::new();
                for (alias, (schema_name, name)) in &aliases {
                    if let Some(table) = schema.find_table(schema_name.as_deref(), name) {
                        if seen.contains(&table.name) {
                            continue;
                        }
                        seen.push(table.name.clone());
                        for (column, ty) in &table.columns {
                            push(
                                column.clone(),
                                SqlCompletionKind::Column,
                                format!("{}: {ty}", table.name),
                            );
                        }
                        if alias != &table.name.to_lowercase() {
                            push(alias.clone(), table_kind(table), table.name.clone());
                        }
                    }
                }
            }
            for keyword in KEYWORDS {
                push(
                    (*keyword).to_string(),
                    SqlCompletionKind::Keyword,
                    String::new(),
                );
            }
            for function in FUNCTIONS {
                push(
                    (*function).to_string(),
                    SqlCompletionKind::Function,
                    String::new(),
                );
            }
            if context == Context::Other {
                for table in schema
                    .tables
                    .iter()
                    .filter(|t| t.schema == schema.default_schema)
                {
                    push(table.name.clone(), table_kind(table), String::new());
                }
            }
        }
    }

    // Keywords follow the case being typed.
    let lower = prefix.chars().next().is_some_and(char::is_lowercase);
    for item in &mut out {
        if lower
            && matches!(
                item.kind,
                SqlCompletionKind::Keyword | SqlCompletionKind::Function
            )
        {
            item.label = item.label.to_lowercase();
            item.insert = item.label.clone();
        }
        if matches!(
            item.kind,
            SqlCompletionKind::Column | SqlCompletionKind::Table | SqlCompletionKind::View
        ) && needs_quotes(&item.insert)
        {
            item.insert = item
                .insert
                .split('.')
                .map(|part| {
                    if needs_quotes(part) {
                        sql::quote_ident(dialect, part)
                    } else {
                        part.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(".");
        }
    }
    rank(out, prefix)
}

fn table_kind(table: &TableInfo) -> SqlCompletionKind {
    if table.view {
        SqlCompletionKind::View
    } else {
        SqlCompletionKind::Table
    }
}

fn needs_quotes(name: &str) -> bool {
    name.is_empty()
        || name.starts_with(|c: char| c.is_ascii_digit())
        || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn context(sql: &str, before: &[&Token]) -> Context {
    if let [.., qualifier, dot] = before
        && dot.text(sql) == "."
        && matches!(qualifier.kind, TokenKind::Word | TokenKind::QuotedIdent)
    {
        return Context::Member(sql::unquote(qualifier.text(sql)));
    }
    // The nearest keyword that decides, skipping names and commas of a
    // list (`FROM a, b, |`).
    for token in before.iter().rev() {
        if token.kind != TokenKind::Word {
            if matches!(token.text(sql), "," | ".") || token.kind == TokenKind::QuotedIdent {
                continue;
            }
            if matches!(
                token.text(sql),
                "=" | "<" | ">" | "(" | "+" | "-" | "*" | "/"
            ) {
                return Context::Expression;
            }
            continue;
        }
        match token.text(sql).to_ascii_uppercase().as_str() {
            "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" => return Context::Table,
            "SELECT" | "WHERE" | "AND" | "OR" | "ON" | "BY" | "SET" | "HAVING" | "WHEN"
            | "THEN" | "ELSE" | "NOT" | "RETURNING" | "DISTINCT" | "IN" | "LIKE" | "IS" => {
                return Context::Expression;
            }
            "AS" | "VALUES" => return Context::Other,
            _ => {}
        }
    }
    Context::Other
}

/// Tables the statement names, by alias (and by name), lower-case keys.
fn aliases(
    sql: &str,
    tokens: &[Token],
    dialect: DbKind,
    schema: &SchemaInfo,
) -> BTreeMap<String, (Option<String>, String)> {
    let _ = dialect;
    let words: Vec<&Token> = tokens.iter().filter(|t| !t.is_trivia()).collect();
    let mut out = BTreeMap::new();
    let mut ix = 0;
    while ix < words.len() {
        let keyword = words[ix].text(sql).to_ascii_uppercase();
        let introduces = words[ix].kind == TokenKind::Word
            && matches!(keyword.as_str(), "FROM" | "JOIN" | "UPDATE" | "INTO");
        ix += 1;
        if !introduces {
            continue;
        }
        // A list: `FROM a x, b y`.
        while let Some(first) = words.get(ix).filter(|t| is_name(t, sql)) {
            let (schema_name, name) = match (words.get(ix + 1), words.get(ix + 2)) {
                (Some(dot), Some(second)) if dot.text(sql) == "." && is_name(second, sql) => {
                    ix += 3;
                    (
                        Some(sql::unquote(first.text(sql))),
                        sql::unquote(second.text(sql)),
                    )
                }
                _ => {
                    ix += 1;
                    (None, sql::unquote(first.text(sql)))
                }
            };
            out.insert(name.to_lowercase(), (schema_name.clone(), name.clone()));
            // `AS alias` or `alias`.
            if words
                .get(ix)
                .is_some_and(|t| t.text(sql).eq_ignore_ascii_case("AS"))
            {
                ix += 1;
            }
            if let Some(alias) = words.get(ix).filter(|t| is_name(t, sql)) {
                out.insert(
                    sql::unquote(alias.text(sql)).to_lowercase(),
                    (schema_name, name),
                );
                ix += 1;
            }
            if words.get(ix).is_some_and(|t| t.text(sql) == ",") {
                ix += 1;
                continue;
            }
            break;
        }
    }
    // Names nobody declared, in case the schema did not load yet.
    let _ = schema;
    out
}

/// A name, not a keyword that ends a table reference.
fn is_name(token: &Token, sql: &str) -> bool {
    match token.kind {
        TokenKind::QuotedIdent => true,
        TokenKind::Word => !matches!(
            token.text(sql).to_ascii_uppercase().as_str(),
            "WHERE"
                | "ON"
                | "JOIN"
                | "INNER"
                | "LEFT"
                | "RIGHT"
                | "FULL"
                | "CROSS"
                | "OUTER"
                | "GROUP"
                | "ORDER"
                | "LIMIT"
                | "SET"
                | "VALUES"
                | "USING"
                | "HAVING"
                | "UNION"
                | "SELECT"
                | "AS"
                | "OFFSET"
                | "RETURNING"
                | "WINDOW"
                | "NATURAL"
                | "DEFAULT"
        ),
        _ => false,
    }
}

/// Keep suggestions matching `prefix` (case-insensitive): those starting
/// with it first, then those containing it; columns before tables before
/// keywords; duplicates removed.
fn rank(items: Vec<SqlCompletion>, prefix: &str) -> Vec<SqlCompletion> {
    let needle = prefix.to_lowercase();
    let order = |kind: SqlCompletionKind| match kind {
        SqlCompletionKind::Column => 0,
        SqlCompletionKind::Table | SqlCompletionKind::View => 1,
        SqlCompletionKind::Schema => 2,
        SqlCompletionKind::Function => 3,
        SqlCompletionKind::Keyword => 4,
    };
    let mut scored: Vec<(u8, u8, SqlCompletion)> = items
        .into_iter()
        .filter_map(|item| {
            let label = item.label.to_lowercase();
            let score = if needle.is_empty() || label.starts_with(&needle) {
                0
            } else if label.contains(&needle) {
                1
            } else {
                return None;
            };
            Some((score, order(item.kind), item))
        })
        .collect();
    scored.sort_by(|a, b| {
        (a.0, a.1)
            .cmp(&(b.0, b.1))
            .then_with(|| a.2.label.to_lowercase().cmp(&b.2.label.to_lowercase()))
    });
    let mut out: Vec<SqlCompletion> = Vec::new();
    for (_, _, item) in scored {
        if !out
            .iter()
            .any(|o| o.label == item.label && o.kind == item.kind)
        {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> SchemaInfo {
        let table = |schema: &str, name: &str, columns: &[&str]| TableInfo {
            schema: Some(schema.into()),
            name: name.into(),
            view: false,
            columns: columns
                .iter()
                .map(|c| (c.to_string(), "text".to_string()))
                .collect(),
        };
        SchemaInfo {
            default_schema: Some("public".into()),
            schemas: vec!["public".into(), "audit".into()],
            tables: vec![
                table("public", "users", &["id", "name", "email"]),
                table("public", "orders", &["id", "user_id", "total"]),
                table("audit", "log", &["at", "message"]),
                table("public", "Odd Name", &["x"]),
            ],
        }
    }

    fn labels(text: &str, dialect: DbKind) -> Vec<String> {
        let offset = text.find('|').expect("caret");
        let text = text.replace('|', "");
        complete(&text, offset, dialect, &schema())
            .into_iter()
            .map(|c| c.label)
            .collect()
    }

    #[test]
    fn tables_after_from_and_join() {
        let items = labels("select * from us|", DbKind::PostgreSql);
        assert_eq!(items.first().map(String::as_str), Some("users"));
        let items = labels("select * from users u join |", DbKind::PostgreSql);
        assert!(items.contains(&"orders".to_string()));
        assert!(items.contains(&"audit.log".to_string()));
        assert!(items.contains(&"audit".to_string()));
    }

    #[test]
    fn columns_of_an_alias() {
        let items = labels("select u.| from users u", DbKind::PostgreSql);
        assert_eq!(items, vec!["email", "id", "name"]);
        let items = labels(
            "select * from users u join orders o on o.us| = u.id",
            DbKind::PostgreSql,
        );
        assert_eq!(items, vec!["user_id"]);
    }

    #[test]
    fn tables_of_a_schema() {
        let items = labels("select * from audit.|", DbKind::PostgreSql);
        assert_eq!(items, vec!["log"]);
    }

    #[test]
    fn columns_and_keywords_in_conditions() {
        let items = labels("select * from orders where to|", DbKind::PostgreSql);
        assert_eq!(items.first().map(String::as_str), Some("total"));
        let items = labels("select na| from users", DbKind::PostgreSql);
        assert_eq!(items.first().map(String::as_str), Some("name"));
        let items = labels("sel|", DbKind::PostgreSql);
        assert_eq!(items.first().map(String::as_str), Some("select"));
        let items = labels("SEL|", DbKind::PostgreSql);
        assert_eq!(items.first().map(String::as_str), Some("SELECT"));
    }

    #[test]
    fn only_the_current_statement_counts() {
        let items = labels(
            "select * from orders;\nselect u.| from users u",
            DbKind::Sqlite,
        );
        assert_eq!(items, vec!["email", "id", "name"]);
    }

    #[test]
    fn names_that_need_quotes_are_quoted_on_insert() {
        let offset = "select * from Od".len();
        let items = complete("select * from Od", offset, DbKind::MySql, &schema());
        let odd = items.iter().find(|c| c.label == "Odd Name").unwrap();
        assert_eq!(odd.insert, "`Odd Name`");
    }

    #[test]
    fn nothing_inside_strings() {
        assert!(labels("select 'us|' from users", DbKind::PostgreSql).is_empty());
    }
}
