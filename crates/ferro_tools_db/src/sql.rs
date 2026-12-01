//! SQL text: a small lexer aware of each engine's quoting and comments,
//! splitting scripts into statements, the statement at the caret,
//! identifier and literal quoting, and the statements of data edits.

use std::ops::Range;

use ferro_services::{Cell, DbKind, RowEdit, TableRef};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// A keyword or an unquoted identifier.
    Word,
    /// `"x"`, `` `x` ``, `[x]`.
    QuotedIdent,
    /// `'x'`, MySQL `"x"`, PostgreSQL `$tag$x$tag$`.
    String,
    Number,
    Comment,
    Whitespace,
    /// Any other character: `;`, `,`, `.`, `(`, operators.
    Punct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

impl Token {
    pub fn text<'a>(&self, sql: &'a str) -> &'a str {
        &sql[self.range.clone()]
    }

    pub fn is_trivia(&self) -> bool {
        matches!(self.kind, TokenKind::Comment | TokenKind::Whitespace)
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '@' || c == '#'
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$' || c == '@' || c == '#'
}

/// Split `sql` into tokens. Unterminated strings, identifiers and
/// comments run to the end of the text.
pub fn tokenize(sql: &str, dialect: DbKind) -> Vec<Token> {
    let mysql = matches!(dialect, DbKind::MySql | DbKind::MariaDb);
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut chars = sql.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        let rest = &sql[start..];
        let (kind, len) = if c.is_whitespace() {
            let len = rest
                .char_indices()
                .find(|(_, c)| !c.is_whitespace())
                .map_or(rest.len(), |(i, _)| i);
            (TokenKind::Whitespace, len)
        } else if rest.starts_with("--") || (mysql && c == '#') {
            (TokenKind::Comment, rest.find('\n').unwrap_or(rest.len()))
        } else if rest.starts_with("/*") {
            // PostgreSQL nests block comments; the others end at the first
            // `*/`, which nesting handles the same way for unnested ones.
            let mut depth = 0usize;
            let mut i = 0;
            let mut end = rest.len();
            while i < rest.len() {
                if rest[i..].starts_with("/*") {
                    depth += 1;
                    i += 2;
                } else if rest[i..].starts_with("*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 || dialect != DbKind::PostgreSql {
                        end = i;
                        break;
                    }
                } else {
                    i += rest[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            (TokenKind::Comment, end)
        } else if c == '\'' || (mysql && c == '"') {
            (TokenKind::String, quoted_len(rest, c, mysql))
        } else if c == '"' || (mysql && c == '`') {
            (TokenKind::QuotedIdent, quoted_len(rest, c, false))
        } else if c == '[' && dialect == DbKind::SqlServer {
            let len = rest.find(']').map_or(rest.len(), |i| i + 1);
            (TokenKind::QuotedIdent, len)
        } else if c == '$' && dialect == DbKind::PostgreSql && dollar_tag(rest).is_some() {
            let tag = dollar_tag(rest).unwrap_or("$$");
            let len = rest[tag.len()..]
                .find(tag)
                .map_or(rest.len(), |i| tag.len() + i + tag.len());
            (TokenKind::String, len)
        } else if (c == 'N' || c == 'E' || c == 'e' || c == 'X' || c == 'x' || c == 'B' || c == 'b')
            && rest[1..].starts_with('\'')
        {
            (
                TokenKind::String,
                1 + quoted_len(&rest[1..], '\'', mysql || c == 'E' || c == 'e'),
            )
        } else if c.is_ascii_digit()
            || (c == '.' && bytes.get(start + 1).is_some_and(u8::is_ascii_digit))
        {
            let len = rest
                .char_indices()
                .find(|&(i, ch)| {
                    !(ch.is_ascii_alphanumeric()
                        || ch == '.'
                        || ((ch == '+' || ch == '-')
                            && i > 0
                            && matches!(rest.as_bytes()[i - 1], b'e' | b'E')))
                })
                .map_or(rest.len(), |(i, _)| i);
            (TokenKind::Number, len)
        } else if is_ident_start(c) {
            let len = rest
                .char_indices()
                .find(|(_, c)| !is_ident_char(*c))
                .map_or(rest.len(), |(i, _)| i);
            (TokenKind::Word, len)
        } else {
            (TokenKind::Punct, c.len_utf8())
        };
        let len = len.max(c.len_utf8());
        tokens.push(Token {
            kind,
            range: start..start + len,
        });
        while chars.peek().is_some_and(|&(i, _)| i < start + len) {
            chars.next();
        }
    }
    tokens
}

/// Length of a quoted run starting with `quote`, doubled quotes escaping
/// one, and backslashes escaping the next character when `backslash`.
fn quoted_len(rest: &str, quote: char, backslash: bool) -> usize {
    let mut iter = rest.char_indices().skip(1).peekable();
    while let Some((i, c)) = iter.next() {
        if backslash && c == '\\' {
            iter.next();
        } else if c == quote {
            if iter.peek().is_some_and(|&(_, n)| n == quote) {
                iter.next();
            } else {
                return i + c.len_utf8();
            }
        }
    }
    rest.len()
}

/// `$tag$` at the start of `rest` (PostgreSQL dollar quoting).
fn dollar_tag(rest: &str) -> Option<&str> {
    let end = rest[1..].find('$')? + 2;
    let tag = &rest[..end];
    tag[1..end - 1]
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then_some(tag)
        .filter(|t| !t[1..t.len() - 1].starts_with(|c: char| c.is_ascii_digit()))
}

/// A statement of a script: its byte range, without the terminating `;`
/// and surrounding whitespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    pub range: Range<usize>,
}

impl Statement {
    pub fn text<'a>(&self, sql: &'a str) -> &'a str {
        &sql[self.range.clone()]
    }
}

/// Split a script on `;` (and SQL Server's `GO` lines), outside strings,
/// quoted identifiers and comments. Statements that are only comments are
/// dropped; a `BEGIN … END` block of a trigger or procedure is not
/// recognised (end it with a `GO` line on SQL Server).
pub fn split(sql: &str, dialect: DbKind) -> Vec<Statement> {
    let tokens = tokenize(sql, dialect);
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0;
    let flush = |start: &mut Option<usize>, end: usize, out: &mut Vec<Statement>| {
        if let Some(s) = start.take() {
            out.push(Statement { range: s..end });
        }
    };
    for (ix, token) in tokens.iter().enumerate() {
        let text = token.text(sql);
        let is_go = dialect == DbKind::SqlServer
            && token.kind == TokenKind::Word
            && text.eq_ignore_ascii_case("go")
            && line_is_only(sql, &tokens, ix);
        if (token.kind == TokenKind::Punct && text == ";") || is_go {
            flush(&mut start, end, &mut out);
            continue;
        }
        if token.is_trivia() {
            continue;
        }
        start.get_or_insert(token.range.start);
        end = token.range.end;
    }
    flush(&mut start, end, &mut out);
    out
}

/// Whether token `ix` is alone on its line (only whitespace around it).
fn line_is_only(sql: &str, tokens: &[Token], ix: usize) -> bool {
    let token = &tokens[ix];
    let line_start = sql[..token.range.start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = sql[token.range.end..]
        .find('\n')
        .map_or(sql.len(), |i| token.range.end + i);
    sql[line_start..token.range.start].trim().is_empty()
        && sql[token.range.end..line_end].trim().is_empty()
}

/// The statement the caret at `offset` is in or right after (as
/// IntelliJ's "Execute" picks it), or the nearest one before.
pub fn statement_at(sql: &str, offset: usize, dialect: DbKind) -> Option<Statement> {
    let statements = split(sql, dialect);
    statements
        .iter()
        .find(|s| s.range.start <= offset && offset <= s.range.end)
        .or_else(|| {
            // Between statements: the one ending before the caret on the
            // same line, else the next one.
            let before = statements.iter().rev().find(|s| s.range.end <= offset);
            let after = statements.iter().find(|s| s.range.start >= offset);
            match (before, after) {
                (Some(b), _) if !sql[b.range.end..offset].contains('\n') => Some(b),
                (_, Some(a)) => Some(a),
                (b, None) => b,
            }
        })
        .cloned()
}

/// Meaningful tokens (no whitespace or comments).
pub fn words(sql: &str, dialect: DbKind) -> Vec<Token> {
    tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !t.is_trivia())
        .collect()
}

/// The statement's first keyword, upper-case.
pub fn first_keyword(sql: &str, dialect: DbKind) -> String {
    words(sql, dialect)
        .into_iter()
        .find(|t| t.kind == TokenKind::Word)
        .map(|t| t.text(sql).to_ascii_uppercase())
        .unwrap_or_default()
}

/// Whether a statement only reads (allowed on a read-only data source).
pub fn is_read_only(sql: &str, dialect: DbKind) -> bool {
    let keyword = first_keyword(sql, dialect);
    if matches!(
        keyword.as_str(),
        "SELECT" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "VALUES" | "TABLE" | "PRAGMA"
    ) {
        // `SELECT … INTO new_table` writes on SQL Server and PostgreSQL;
        // `PRAGMA x = y` changes settings.
        let upper: Vec<String> = words(sql, dialect)
            .iter()
            .filter(|t| t.kind == TokenKind::Word)
            .map(|t| t.text(sql).to_ascii_uppercase())
            .collect();
        let writes_pragma = keyword == "PRAGMA" && sql.contains('=');
        return !upper.iter().any(|w| w == "INTO") && !writes_pragma;
    }
    if keyword == "WITH" {
        let upper: Vec<String> = words(sql, dialect)
            .iter()
            .filter(|t| t.kind == TokenKind::Word)
            .map(|t| t.text(sql).to_ascii_uppercase())
            .collect();
        return !upper.iter().any(|w| {
            matches!(
                w.as_str(),
                "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "INTO" | "TRUNCATE"
            )
        });
    }
    false
}

/// Whether a statement changes the schema (the explorer reloads after it).
pub fn is_ddl(sql: &str, dialect: DbKind) -> bool {
    matches!(
        first_keyword(sql, dialect).as_str(),
        "CREATE" | "ALTER" | "DROP" | "RENAME" | "TRUNCATE" | "COMMENT" | "ATTACH" | "DETACH"
    )
}

/// The name an identifier token stands for, without quotes.
pub fn unquote(text: &str) -> String {
    let mut chars = text.chars();
    match (chars.next(), text.chars().last()) {
        (Some('"'), Some('"')) if text.len() >= 2 => text[1..text.len() - 1].replace("\"\"", "\""),
        (Some('`'), Some('`')) if text.len() >= 2 => text[1..text.len() - 1].replace("``", "`"),
        (Some('['), Some(']')) if text.len() >= 2 => text[1..text.len() - 1].replace("]]", "]"),
        _ => text.to_string(),
    }
}

fn is_name(token: &Token) -> bool {
    matches!(token.kind, TokenKind::Word | TokenKind::QuotedIdent)
}

/// The table a `SELECT … FROM t [alias] [WHERE …]` statement reads, when
/// it reads exactly one table (no joins, unions, grouping or subqueries in
/// `FROM`): its results can be edited.
pub fn single_table(sql: &str, dialect: DbKind) -> Option<TableRef> {
    let tokens = words(sql, dialect);
    let upper = |t: &Token| t.text(sql).to_ascii_uppercase();
    if tokens.first().map(upper).as_deref() != Some("SELECT") {
        return None;
    }
    let mut depth = 0i32;
    let mut from = None;
    for (ix, token) in tokens.iter().enumerate() {
        match token.text(sql) {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        if depth != 0 || token.kind != TokenKind::Word {
            continue;
        }
        match upper(token).as_str() {
            "FROM" if from.is_none() => from = Some(ix),
            "JOIN" | "UNION" | "INTERSECT" | "EXCEPT" | "GROUP" | "DISTINCT" | "HAVING"
            | "INTO" => return None,
            _ => {}
        }
    }
    let ix = from?;
    let first = tokens.get(ix + 1).filter(|t| is_name(t))?;
    let (schema, name, next) = match (tokens.get(ix + 2), tokens.get(ix + 3)) {
        (Some(dot), Some(second)) if dot.text(sql) == "." && is_name(second) => (
            Some(unquote(first.text(sql))),
            unquote(second.text(sql)),
            ix + 4,
        ),
        _ => (None, unquote(first.text(sql)), ix + 2),
    };
    // Only an alias, WHERE, ORDER BY, LIMIT … may follow, not a list.
    if tokens[next..]
        .iter()
        .take(3)
        .any(|t| t.text(sql) == "," || t.text(sql) == "(")
    {
        return None;
    }
    Some(TableRef { schema, name })
}

/// An identifier quoted for `dialect`.
pub fn quote_ident(dialect: DbKind, name: &str) -> String {
    match dialect {
        DbKind::MySql | DbKind::MariaDb => format!("`{}`", name.replace('`', "``")),
        DbKind::SqlServer => format!("[{}]", name.replace(']', "]]")),
        DbKind::PostgreSql | DbKind::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// `schema.table`, quoted.
pub fn qualified(dialect: DbKind, table: &TableRef) -> String {
    match &table.schema {
        Some(schema) => format!(
            "{}.{}",
            quote_ident(dialect, schema),
            quote_ident(dialect, &table.name)
        ),
        None => quote_ident(dialect, &table.name),
    }
}

/// A string literal for `dialect`. Every engine converts a quoted literal
/// to the column's type, so edits write text for every type.
pub fn literal(dialect: DbKind, value: &str) -> String {
    let mut escaped = value.replace('\'', "''");
    if matches!(dialect, DbKind::MySql | DbKind::MariaDb) {
        escaped = escaped.replace('\\', "\\\\");
    }
    match dialect {
        DbKind::SqlServer => format!("N'{escaped}'"),
        _ => format!("'{escaped}'"),
    }
}

fn cell_literal(dialect: DbKind, cell: &Cell) -> String {
    match cell {
        None => "NULL".into(),
        Some(text) => literal(dialect, text),
    }
}

fn condition(dialect: DbKind, key: &[(String, Cell)]) -> String {
    key.iter()
        .map(|(column, value)| match value {
            None => format!("{} IS NULL", quote_ident(dialect, column)),
            Some(_) => format!(
                "{} = {}",
                quote_ident(dialect, column),
                cell_literal(dialect, value)
            ),
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// The statement applying one data edit.
pub fn edit_statement(dialect: DbKind, table: &TableRef, edit: &RowEdit) -> String {
    let target = qualified(dialect, table);
    match edit {
        RowEdit::Update { key, changes } => format!(
            "UPDATE {target} SET {} WHERE {}",
            changes
                .iter()
                .map(|(c, v)| format!("{} = {}", quote_ident(dialect, c), cell_literal(dialect, v)))
                .collect::<Vec<_>>()
                .join(", "),
            condition(dialect, key)
        ),
        RowEdit::Insert { values } if values.is_empty() => match dialect {
            DbKind::MySql | DbKind::MariaDb => format!("INSERT INTO {target} () VALUES ()"),
            _ => format!("INSERT INTO {target} DEFAULT VALUES"),
        },
        RowEdit::Insert { values } => format!(
            "INSERT INTO {target} ({}) VALUES ({})",
            values
                .iter()
                .map(|(c, _)| quote_ident(dialect, c))
                .collect::<Vec<_>>()
                .join(", "),
            values
                .iter()
                .map(|(_, v)| cell_literal(dialect, v))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        RowEdit::Delete { key } => {
            format!("DELETE FROM {target} WHERE {}", condition(dialect, key))
        }
    }
}

/// Whether an edit must change exactly one row (updates and deletes).
pub fn edit_targets_one_row(edit: &RowEdit) -> bool {
    !matches!(edit, RowEdit::Insert { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str, dialect: DbKind) -> Vec<&str> {
        split(sql, dialect).iter().map(|s| s.text(sql)).collect()
    }

    #[test]
    fn splits_outside_strings_comments_and_identifiers() {
        let sql =
            "select ';' as a; -- x; y\nselect \"a;b\" from t /* ; */;\n\n  update t set a = 1";
        assert_eq!(
            texts(sql, DbKind::PostgreSql),
            vec![
                "select ';' as a",
                "select \"a;b\" from t",
                "update t set a = 1"
            ]
        );
    }

    #[test]
    fn dollar_quotes_and_nested_comments_in_postgresql() {
        let sql = "create function f() returns int as $body$ begin; return 1; end $body$ language plpgsql;\n/* a /* b; */ c; */ select 1;";
        let parts = texts(sql, DbKind::PostgreSql);
        assert_eq!(parts.len(), 2);
        assert!(parts[0].ends_with("plpgsql"));
        assert_eq!(parts[1], "select 1");
    }

    #[test]
    fn mysql_quotes_and_hash_comments() {
        let sql = "select `a;b`, \"x;y\", 'it\\'s;' from t # c;\n; select 2";
        assert_eq!(
            texts(sql, DbKind::MySql),
            vec!["select `a;b`, \"x;y\", 'it\\'s;' from t", "select 2"]
        );
    }

    #[test]
    fn sql_server_go_lines_and_brackets() {
        let sql = "select [a;b] from t\nGO\nselect 2 as go\n go \nselect 3";
        assert_eq!(
            texts(sql, DbKind::SqlServer),
            vec!["select [a;b] from t", "select 2 as go", "select 3"]
        );
    }

    #[test]
    fn statement_at_caret() {
        let sql = "select 1;\nselect 2;\n\nselect 3";
        let at =
            |offset| statement_at(sql, offset, DbKind::Sqlite).map(|s| s.text(sql).to_string());
        assert_eq!(at(3).as_deref(), Some("select 1"));
        assert_eq!(at(9).as_deref(), Some("select 1"));
        assert_eq!(at(10).as_deref(), Some("select 2"));
        assert_eq!(at(20).as_deref(), Some("select 3"));
        assert_eq!(at(sql.len()).as_deref(), Some("select 3"));
    }

    #[test]
    fn read_only_statements() {
        let d = DbKind::PostgreSql;
        assert!(is_read_only("select * from t", d));
        assert!(is_read_only(
            "  -- c\n WITH x AS (select 1) select * from x",
            d
        ));
        assert!(!is_read_only(
            "with x as (delete from t returning *) select * from x",
            d
        ));
        assert!(!is_read_only("select * into t2 from t", d));
        assert!(!is_read_only("update t set a = 1", d));
        assert!(is_read_only("PRAGMA table_info(t)", DbKind::Sqlite));
        assert!(!is_read_only("PRAGMA foreign_keys = ON", DbKind::Sqlite));
        assert!(is_ddl("Create table t (a int)", d));
    }

    #[test]
    fn single_table_of_a_select() {
        let d = DbKind::PostgreSql;
        let t = |s: &str| single_table(s, d);
        assert_eq!(
            t("select * from users u where u.id > 3 order by id limit 10"),
            Some(TableRef {
                schema: None,
                name: "users".into()
            })
        );
        assert_eq!(
            t("SELECT id, name FROM \"public\".\"Users\""),
            Some(TableRef {
                schema: Some("public".into()),
                name: "Users".into()
            })
        );
        assert_eq!(t("select * from a join b on a.id = b.id"), None);
        assert_eq!(t("select * from a, b"), None);
        assert_eq!(t("select count(*) from a group by x"), None);
        assert_eq!(t("select * from (select 1) x"), None);
        assert_eq!(
            t("select (select max(id) from b) from a"),
            Some(TableRef {
                schema: None,
                name: "a".into()
            })
        );
        assert_eq!(t("update a set x = 1"), None);
    }

    #[test]
    fn edit_statements_quote_names_and_values() {
        let table = TableRef {
            schema: Some("app".into()),
            name: "user list".into(),
        };
        let update = RowEdit::Update {
            key: vec![("id".into(), Some("7".into()))],
            changes: vec![
                ("name".into(), Some("O'Brien".into())),
                ("note".into(), None),
            ],
        };
        assert_eq!(
            edit_statement(DbKind::PostgreSql, &table, &update),
            "UPDATE \"app\".\"user list\" SET \"name\" = 'O''Brien', \"note\" = NULL WHERE \"id\" = '7'"
        );
        assert_eq!(
            edit_statement(DbKind::MySql, &table, &update),
            "UPDATE `app`.`user list` SET `name` = 'O''Brien', `note` = NULL WHERE `id` = '7'"
        );
        let delete = RowEdit::Delete {
            key: vec![("a".into(), None), ("b]".into(), Some("x".into()))],
        };
        assert_eq!(
            edit_statement(DbKind::SqlServer, &table, &delete),
            "DELETE FROM [app].[user list] WHERE [a] IS NULL AND [b]]] = N'x'"
        );
        let insert = RowEdit::Insert {
            values: vec![("a".into(), Some("back\\slash".into()))],
        };
        assert_eq!(
            edit_statement(
                DbKind::MariaDb,
                &TableRef {
                    schema: None,
                    name: "t".into()
                },
                &insert
            ),
            "INSERT INTO `t` (`a`) VALUES ('back\\\\slash')"
        );
        assert_eq!(
            edit_statement(
                DbKind::Sqlite,
                &TableRef {
                    schema: None,
                    name: "t".into()
                },
                &RowEdit::Insert { values: vec![] }
            ),
            "INSERT INTO \"t\" DEFAULT VALUES"
        );
    }

    #[test]
    fn unquotes_identifiers() {
        assert_eq!(unquote("\"a\"\"b\""), "a\"b");
        assert_eq!(unquote("`x`"), "x");
        assert_eq!(unquote("[y]]z]"), "y]z");
        assert_eq!(unquote("plain"), "plain");
    }

    #[test]
    fn tokenizes_numbers_and_prefixed_strings() {
        let sql = "select 1.5e-3, N'zażółć', x'00ff' from t";
        let kinds: Vec<_> = words(sql, DbKind::SqlServer)
            .iter()
            .map(|t| (t.kind, t.text(sql).to_string()))
            .collect();
        assert!(kinds.contains(&(TokenKind::Number, "1.5e-3".into())));
        assert!(kinds.contains(&(TokenKind::String, "N'zażółć'".into())));
        assert!(kinds.contains(&(TokenKind::String, "x'00ff'".into())));
    }
}
