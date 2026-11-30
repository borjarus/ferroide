//! Toolbox: a sample FerroIDE extension with code.
//!
//! - Text actions on the selection: sort lines, change case, Base64,
//!   insert the date.
//! - A Project Statistics panel: files and lines per file type, the largest
//!   files of each (needs `filesystem = "read"`).

use std::collections::BTreeMap;

use ferro_extension_api::{
    self as ferro, Context, Extension, Level, Outcome, PanelContent, PanelItem, host,
};

/// Folders the statistics skip.
const SKIP: &[&str] = &[
    ".git/", "target/", "node_modules/", ".venv/", "venv/", "build/", "dist/", "__pycache__/",
    ".idea/", ".ferroide/",
];
/// At most this many files are read, so a huge tree stays within the call's
/// time limit.
const MAX_FILES: usize = 5000;

#[derive(Default)]
struct Toolbox;

impl Extension for Toolbox {
    fn run_action(&mut self, id: &str, cx: Context) -> ferro::Result<Outcome> {
        let selection = cx.selection.unwrap_or_default();
        let needs_selection = || -> ferro::Result<()> {
            if selection.is_empty() {
                Err("select some text first".into())
            } else {
                Ok(())
            }
        };
        let text = match id {
            "sort-lines" => {
                needs_selection()?;
                sort_lines(&selection)
            }
            "upper-case" => {
                needs_selection()?;
                selection.to_uppercase()
            }
            "lower-case" => {
                needs_selection()?;
                selection.to_lowercase()
            }
            "snake-case" => {
                needs_selection()?;
                snake_case(&selection)
            }
            "camel-case" => {
                needs_selection()?;
                camel_case(&selection)
            }
            "base64-encode" => {
                needs_selection()?;
                base64_encode(selection.as_bytes())
            }
            "base64-decode" => {
                needs_selection()?;
                let bytes = base64_decode(selection.trim()).ok_or("not valid Base64")?;
                String::from_utf8(bytes).map_err(|_| "the decoded bytes are not UTF-8 text")?
            }
            "insert-date" => today(),
            other => return Err(format!("unknown action {other}")),
        };
        Ok(Outcome::replace_selection(text))
    }

    fn panel_content(&mut self, panel: &str, cx: Context) -> ferro::Result<PanelContent> {
        if panel != "stats" {
            return Err(format!("unknown panel {panel}"));
        }
        if cx.project_root.is_none() {
            return Ok(PanelContent {
                items: Vec::new(),
                empty_text: Some("Open a project to see its statistics.".into()),
            });
        }
        let stats = scan()?;
        host::log(
            Level::Info,
            &format!("{} files in {} types", stats.files, stats.by_type.len()),
        );
        Ok(render(&stats))
    }
}

ferro::register_extension!(Toolbox);

// ----- text actions ----------------------------------------------------------

fn sort_lines(text: &str) -> String {
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_by_key(|l| l.to_lowercase());
    let mut out = lines.join("\n");
    if trailing_newline {
        out.push('\n');
    }
    out
}

/// Words of an identifier or phrase: split at non-alphanumerics and at
/// lower-to-upper case changes.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in text.chars() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn snake_case(text: &str) -> String {
    words(text).join("_")
}

fn camel_case(text: &str) -> String {
    words(text)
        .into_iter()
        .enumerate()
        .map(|(i, w)| {
            if i == 0 {
                w
            } else {
                let mut chars = w.chars();
                chars
                    .next()
                    .map(|c| c.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
        })
        .collect()
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let mut n = 0u32;
        let mut pad = 0;
        for &c in chunk {
            let v = match c {
                b'=' => {
                    pad += 1;
                    0
                }
                _ if pad > 0 => return None,
                _ => ALPHABET.iter().position(|&a| a == c)? as u32,
            };
            n = n << 6 | v;
        }
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad.min(2)]);
    }
    Some(out)
}

/// Today's date (UTC) as `YYYY-MM-DD`, from the WASI clock.
fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ----- project statistics ----------------------------------------------------

#[derive(Default)]
struct TypeStats {
    files: usize,
    lines: usize,
    /// (lines, path), the largest files.
    largest: Vec<(usize, String)>,
}

#[derive(Default)]
struct Stats {
    files: usize,
    lines: usize,
    truncated: bool,
    by_type: BTreeMap<String, TypeStats>,
}

fn scan() -> ferro::Result<Stats> {
    let mut stats = Stats::default();
    let mut queue = vec![String::new()];
    while let Some(dir) = queue.pop() {
        let listing = if dir.is_empty() { "." } else { dir.as_str() };
        for entry in host::list_dir(listing)? {
            if entry.ends_with('/') {
                if !entry.starts_with('.') || entry == ".github/" {
                    if !SKIP.contains(&entry.as_str()) {
                        queue.push(format!("{dir}{entry}"));
                    }
                }
                continue;
            }
            if stats.files >= MAX_FILES {
                stats.truncated = true;
                return Ok(stats);
            }
            let path = format!("{dir}{entry}");
            // Binary and unreadable files count as files without lines.
            let lines = host::read_file(&path).map(|t| t.lines().count()).unwrap_or(0);
            let kind = match entry.rsplit_once('.') {
                Some((stem, ext)) if !stem.is_empty() => ext.to_lowercase(),
                _ => "(none)".to_string(),
            };
            let t = stats.by_type.entry(kind).or_default();
            t.files += 1;
            t.lines += lines;
            t.largest.push((lines, path));
            t.largest.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            t.largest.truncate(5);
            stats.files += 1;
            stats.lines += lines;
        }
    }
    Ok(stats)
}

fn render(stats: &Stats) -> PanelContent {
    let mut items = vec![
        PanelItem::new(
            "total",
            format!("{} files, {} lines", stats.files, stats.lines),
        )
        .icon("chart")
        .detail(if stats.truncated {
            format!("first {MAX_FILES} files")
        } else {
            String::new()
        }),
    ];
    let mut types: Vec<(&String, &TypeStats)> = stats.by_type.iter().collect();
    types.sort_by(|a, b| b.1.lines.cmp(&a.1.lines).then(a.0.cmp(b.0)));
    for (kind, t) in types {
        let id = format!("type:{kind}");
        items.push(
            PanelItem::new(&id, format!(".{kind}"))
                .icon("code")
                .detail(format!("{} files · {} lines", t.files, t.lines)),
        );
        for (lines, path) in &t.largest {
            items.push(
                PanelItem::new(format!("{id}:{path}"), path.clone())
                    .parent(&id)
                    .icon("file")
                    .detail(format!("{lines} lines"))
                    .location(path.clone(), 0),
            );
        }
    }
    PanelContent {
        items,
        empty_text: Some("No files.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_actions() {
        assert_eq!(sort_lines("b\na\nC\n"), "a\nb\nC\n");
        assert_eq!(snake_case("parseHTTPResponse code"), "parse_httpresponse_code");
        assert_eq!(snake_case("myVariableName"), "my_variable_name");
        assert_eq!(camel_case("my_variable-name"), "myVariableName");
        for text in ["", "f", "fo", "foo", "foob", "fooba", "foobar", "zażółć"] {
            assert_eq!(base64_decode(&base64_encode(text.as_bytes())).unwrap(), text.as_bytes());
        }
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert!(base64_decode("Zm9=v").is_none());
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_787), (2026, 11, 30));
    }
}
