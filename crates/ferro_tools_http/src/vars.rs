//! Variables: `{{name}}` from the file (`@name = value`), the selected
//! environment, dynamic values (`{{$uuid}}`, `{{$timestamp}}`,
//! `{{$isoTimestamp}}`, `{{$randomInt}}`, `{{$random.integer(1, 10)}}`,
//! `{{$processEnv NAME}}` / `{{$env.NAME}}`) and earlier responses
//! (`{{login.response.body.$.token}}`, `{{login.response.headers.Location}}`).

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

/// The environment files next to a `.http` file (JetBrains' format):
/// `http-client.env.json` and `http-client.private.env.json` (which wins),
/// each `{ "<env>": { "<name>": "<value>" }, "$shared": { … } }`.
pub const ENV_FILE: &str = "http-client.env.json";
pub const PRIVATE_ENV_FILE: &str = "http-client.private.env.json";

/// Where environment files are looked for: the `.http` file's folder,
/// then each parent up to (and including) the project root.
pub fn env_dirs(file: &Path, root: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut dir = file.parent();
    while let Some(d) = dir {
        dirs.push(d.to_path_buf());
        if root.is_none_or(|r| d == r) {
            break;
        }
        dir = d.parent();
    }
    dirs
}

fn read_env_file(path: &Path) -> serde_json::Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

/// The names of the environments the files define (without `$shared`).
pub fn environments(dirs: &[PathBuf]) -> Vec<String> {
    let mut names = Vec::new();
    for dir in dirs {
        for file in [ENV_FILE, PRIVATE_ENV_FILE] {
            for name in read_env_file(&dir.join(file)).keys() {
                if !name.starts_with('$') && !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
    }
    names.sort();
    names
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The variables of environment `name` (with `$shared` underneath), the
/// nearest folder's files winning, the private file over the shared one.
pub fn environment(dirs: &[PathBuf], name: Option<&str>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    // Farthest first, so nearer files overwrite.
    for dir in dirs.iter().rev() {
        for file in [ENV_FILE, PRIVATE_ENV_FILE] {
            let map = read_env_file(&dir.join(file));
            for section in ["$shared"].into_iter().chain(name) {
                if let Some(Value::Object(vars)) = map.get(section) {
                    for (k, v) in vars {
                        out.insert(k.clone(), value_text(v));
                    }
                }
            }
        }
    }
    out
}

/// A response an earlier named request got, for `{{name.response.…}}`.
#[derive(Debug, Clone, Default)]
pub struct NamedResponse {
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// Everything substitution reads.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    /// Environment, then file variables on top (the file wins, as in the
    /// VS Code REST Client; JetBrains has no file variables).
    pub variables: HashMap<String, String>,
    pub responses: HashMap<String, NamedResponse>,
}

/// Replace every `{{…}}` in `text`. Unknown names are left as written and
/// reported.
pub fn substitute(text: &str, scope: &Scope) -> (String, Vec<String>) {
    substitute_depth(text, scope, 0)
}

fn substitute_depth(text: &str, scope: &Scope, depth: usize) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut unknown = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let expr = after[..end].trim();
        match resolve(expr, scope) {
            Some(value) if depth < 8 && value.contains("{{") => {
                // A variable defined with other variables.
                let (value, more) = substitute_depth(&value, scope, depth + 1);
                out.push_str(&value);
                unknown.extend(more);
            }
            Some(value) => out.push_str(&value),
            None => {
                out.push_str(&rest[start..start + 2 + end + 2]);
                unknown.push(expr.to_string());
            }
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    (out, unknown)
}

fn resolve(expr: &str, scope: &Scope) -> Option<String> {
    if let Some(dynamic) = expr.strip_prefix('$') {
        return dynamic_value(dynamic);
    }
    if let Some(value) = scope.variables.get(expr) {
        return Some(value.clone());
    }
    // name.response.body.<path> / name.response.headers.<Header>
    let (name, rest) = expr.split_once(".response.")?;
    let response = scope.responses.get(name)?;
    if let Some(header) = rest.strip_prefix("headers.") {
        return response
            .headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(header))
            .map(|(_, v)| v.clone());
    }
    let path = rest.strip_prefix("body")?;
    if path.is_empty() || path == ".*" {
        return Some(response.body.clone());
    }
    let path = path.strip_prefix('.').unwrap_or(path);
    let json: Value = serde_json::from_str(&response.body).ok()?;
    json_path(&json, path).map(value_text)
}

/// A JSONPath subset: `$.a.b[0].c`, `$['a b']`, `$.items[-1]`.
pub fn json_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    let mut path = path.trim();
    path = path.strip_prefix('$').unwrap_or(path);
    let mut current = value;
    let mut chars = path;
    while !chars.is_empty() {
        if let Some(rest) = chars.strip_prefix('.') {
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            let key = &rest[..end];
            current = current.get(key)?;
            chars = &rest[end..];
        } else if let Some(rest) = chars.strip_prefix('[') {
            let end = rest.find(']')?;
            let inner = rest[..end].trim();
            current = if let Some(key) = inner
                .strip_prefix('\'')
                .and_then(|k| k.strip_suffix('\''))
                .or_else(|| inner.strip_prefix('"').and_then(|k| k.strip_suffix('"')))
            {
                current.get(key)?
            } else {
                let index: i64 = inner.parse().ok()?;
                let array = current.as_array()?;
                let ix = if index < 0 {
                    array.len().checked_sub(index.unsigned_abs() as usize)?
                } else {
                    index as usize
                };
                array.get(ix)?
            };
            chars = &rest[end + 1..];
        } else {
            let end = chars.find(['.', '[']).unwrap_or(chars.len());
            current = current.get(&chars[..end])?;
            chars = &chars[end..];
        }
    }
    Some(current)
}

fn dynamic_value(name: &str) -> Option<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (head, args) = match name.find(['(', ' ']) {
        Some(i) => (&name[..i], name[i..].trim()),
        None => (name, ""),
    };
    Some(match head {
        "uuid" | "random.uuid" => uuid_v4(),
        "timestamp" => now.as_secs().to_string(),
        "isoTimestamp" => iso8601(now.as_secs()),
        "randomInt" => (random_u64() % 1000).to_string(),
        "random.integer" => {
            let args: Vec<i64> = args
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(',')
                .filter_map(|a| a.trim().parse().ok())
                .collect();
            let (from, to) = match args.as_slice() {
                [a, b] if b > a => (*a, *b),
                _ => (0, 1000),
            };
            (from + (random_u64() % (to - from) as u64) as i64).to_string()
        }
        "processEnv" => std::env::var(args.trim()).ok()?,
        _ => {
            if let Some(var) = head.strip_prefix("env.") {
                return std::env::var(var).ok();
            }
            return None;
        }
    })
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    hasher.finish()
}

fn uuid_v4() -> String {
    let a = random_u64();
    let b = random_u64();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_le_bytes());
    bytes[8..].copy_from_slice(&b.to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `2026-11-30T12:34:56Z` for Unix seconds.
pub fn iso8601(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's days → civil date.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        let mut scope = Scope::default();
        scope
            .variables
            .insert("host".into(), "https://api.test".into());
        scope.variables.insert("base".into(), "{{host}}/v1".into());
        scope.responses.insert(
            "login".into(),
            NamedResponse {
                headers: vec![("Location".into(), "/me".into())],
                body: r#"{"token":"abc","items":[{"id":1},{"id":2}],"a b":{"c":true}}"#.into(),
            },
        );
        scope
    }

    #[test]
    fn substitutes_variables_and_responses() {
        let (text, unknown) = substitute(
            "{{base}}/x?t={{login.response.body.$.token}}&id={{ login.response.body.$.items[-1].id }}&l={{login.response.headers.location}}&c={{login.response.body.$['a b'].c}}&u={{nope}}",
            &scope(),
        );
        assert_eq!(
            text,
            "https://api.test/v1/x?t=abc&id=2&l=/me&c=true&u={{nope}}"
        );
        assert_eq!(unknown, vec!["nope"]);
    }

    #[test]
    fn dynamic_values() {
        let (text, unknown) = substitute(
            "{{$uuid}} {{$timestamp}} {{$random.integer(5, 6)}}",
            &Scope::default(),
        );
        assert!(unknown.is_empty());
        let parts: Vec<&str> = text.split(' ').collect();
        assert_eq!(parts[0].len(), 36);
        assert_eq!(&parts[0][14..15], "4");
        assert!(parts[1].parse::<u64>().is_ok());
        assert_eq!(parts[2], "5");
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(1_764_504_000), "2025-11-30T12:00:00Z");
    }

    #[test]
    fn environments_merge_private_over_shared() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(ENV_FILE),
            r#"{"$shared":{"v":"1"},"dev":{"host":"http://localhost","token":"public"},"prod":{"host":"https://prod"}}"#,
        )
        .unwrap();
        fs::write(
            dir.path().join(PRIVATE_ENV_FILE),
            r#"{"dev":{"token":"secret"}}"#,
        )
        .unwrap();
        let file = dir.path().join("api.http");
        let dirs = env_dirs(&file, Some(dir.path()));
        assert_eq!(environments(&dirs), vec!["dev", "prod"]);
        let dev = environment(&dirs, Some("dev"));
        assert_eq!(
            dev.get("host").map(String::as_str),
            Some("http://localhost")
        );
        assert_eq!(dev.get("token").map(String::as_str), Some("secret"));
        assert_eq!(dev.get("v").map(String::as_str), Some("1"));
        let none = environment(&dirs, None);
        assert_eq!(none.len(), 1);
    }
}
