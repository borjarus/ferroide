//! Export Data: CSV (RFC 4180, a header row, NULL as an empty field) and
//! JSON (an array of objects; numbers and NULL unquoted), written row by
//! row so a large result never sits in memory whole.

use std::io::Write;

use ferro_services::{Cell, ExportFormat, ResultColumn};

/// Writes rows to a file in one format.
pub struct Exporter<W: Write> {
    out: W,
    format: ExportFormat,
    columns: Vec<ResultColumn>,
    rows: u64,
}

impl<W: Write> Exporter<W> {
    pub fn new(
        mut out: W,
        format: ExportFormat,
        columns: Vec<ResultColumn>,
    ) -> std::io::Result<Self> {
        match format {
            ExportFormat::Csv => {
                let header: Vec<String> = columns.iter().map(|c| csv_field(&c.name)).collect();
                writeln!(out, "{}", header.join(","))?;
            }
            ExportFormat::Json => write!(out, "[")?,
        }
        Ok(Self {
            out,
            format,
            columns,
            rows: 0,
        })
    }

    pub fn row(&mut self, row: &[Cell]) -> std::io::Result<()> {
        match self.format {
            ExportFormat::Csv => {
                let fields: Vec<String> = row
                    .iter()
                    .map(|cell| cell.as_deref().map(csv_field).unwrap_or_default())
                    .collect();
                writeln!(self.out, "{}", fields.join(","))?;
            }
            ExportFormat::Json => {
                // Written by hand to keep the columns' order.
                let fields: Vec<String> = self
                    .columns
                    .iter()
                    .zip(row)
                    .map(|(column, cell)| {
                        format!(
                            "{}: {}",
                            serde_json::Value::String(column.name.clone()),
                            json_value(column, cell)
                        )
                    })
                    .collect();
                let separator = if self.rows == 0 { "\n  " } else { ",\n  " };
                write!(self.out, "{separator}{{{}}}", fields.join(", "))?;
            }
        }
        self.rows += 1;
        Ok(())
    }

    /// Finish the file; returns the rows written.
    pub fn finish(mut self) -> std::io::Result<u64> {
        if self.format == ExportFormat::Json {
            if self.rows == 0 {
                write!(self.out, "]")?;
            } else {
                write!(self.out, "\n]")?;
            }
            writeln!(self.out)?;
        }
        self.out.flush()?;
        Ok(self.rows)
    }
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) || text.starts_with(' ') || text.ends_with(' ') {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn json_value(column: &ResultColumn, cell: &Cell) -> serde_json::Value {
    let Some(text) = cell else {
        return serde_json::Value::Null;
    };
    if column.numeric
        && let Ok(number) = text.parse::<serde_json::Number>()
    {
        return serde_json::Value::Number(number);
    }
    let lower = column.type_name.to_ascii_lowercase();
    if lower.starts_with("bool") || lower == "bit" {
        match text.as_str() {
            "t" | "true" | "1" => return serde_json::Value::Bool(true),
            "f" | "false" | "0" => return serde_json::Value::Bool(false),
            _ => {}
        }
    }
    if (lower == "json" || lower == "jsonb")
        && let Ok(value) = serde_json::from_str(text)
    {
        return value;
    }
    serde_json::Value::String(text.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns() -> Vec<ResultColumn> {
        vec![
            ResultColumn {
                name: "id".into(),
                type_name: "int4".into(),
                numeric: true,
            },
            ResultColumn {
                name: "name, full".into(),
                type_name: "text".into(),
                numeric: false,
            },
            ResultColumn {
                name: "ok".into(),
                type_name: "bool".into(),
                numeric: false,
            },
        ]
    }

    #[test]
    fn csv_quotes_when_needed() {
        let mut buf = Vec::new();
        let mut e = Exporter::new(&mut buf, ExportFormat::Csv, columns()).unwrap();
        e.row(&[Some("1".into()), Some("a \"b\"\nc".into()), None])
            .unwrap();
        e.row(&[Some("2".into()), Some("plain".into()), Some("t".into())])
            .unwrap();
        assert_eq!(e.finish().unwrap(), 2);
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "id,\"name, full\",ok\n1,\"a \"\"b\"\"\nc\",\n2,plain,t\n"
        );
    }

    #[test]
    fn json_types_numbers_booleans_and_nulls() {
        let mut buf = Vec::new();
        let mut e = Exporter::new(&mut buf, ExportFormat::Json, columns()).unwrap();
        e.row(&[Some("1".into()), None, Some("t".into())]).unwrap();
        e.row(&[Some("x".into()), Some("y".into()), Some("false".into())])
            .unwrap();
        e.finish().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(
            value,
            serde_json::json!([
                {"id": 1, "name, full": null, "ok": true},
                {"id": "x", "name, full": "y", "ok": false}
            ])
        );
    }

    #[test]
    fn empty_json_is_an_empty_array() {
        let mut buf = Vec::new();
        Exporter::new(&mut buf, ExportFormat::Json, columns())
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(String::from_utf8(buf).unwrap().trim(), "[]");
    }
}
