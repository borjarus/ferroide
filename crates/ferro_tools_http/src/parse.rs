//! `.http` / `.rest` files, in the format JetBrains' HTTP Client and the
//! VS Code REST Client share:
//!
//! ```text
//! @host = https://api.example.com        # a file variable
//!
//! ### Log in                              # `###` separates requests
//! # @name login                           # names the request
//! POST {{host}}/login HTTP/1.1
//! Content-Type: application/json
//!
//! {"user": "{{user}}", "password": "{{password}}"}
//!
//! ###
//! GET {{host}}/me
//!     ?verbose=true                       # query continuation lines
//! Authorization: Bearer {{login.response.body.$.token}}
//! ```
//!
//! A body line `< ./file.json` sends a file; a response handler
//! (`> {% … %}` or `> script.js`) is skipped (there is no JavaScript
//! engine); `>> file` saves the response body.

/// A request as written in the file, before variables are substituted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RequestBlock {
    /// `# @name x` / `// @name x`, else the `### title`.
    pub name: Option<String>,
    pub title: Option<String>,
    /// 0-based line of the request line (where the ▶ icon goes).
    pub line: u32,
    /// 0-based lines the block spans, for "the request at the caret".
    pub first_line: u32,
    pub last_line: u32,
    pub method: String,
    pub url: String,
    pub version: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Option<Body>,
    /// `>> path` (`>>!` overwrites): save the response body there.
    pub output: Option<(String, bool)>,
    /// `# @no-redirect`, `# @no-cookie-jar`, `# @timeout 30`, … — names
    /// lower-case, values as written.
    pub directives: Vec<(String, String)>,
}

impl RequestBlock {
    pub fn directive(&self, name: &str) -> Option<&str> {
        self.directives
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Inline(String),
    /// `< path`, relative to the `.http` file; variables are substituted
    /// in the file's text when written `<@ path`.
    File {
        path: String,
        substitute: bool,
    },
}

/// A parsed file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HttpFile {
    /// `@name = value`, in order.
    pub variables: Vec<(String, String)>,
    pub requests: Vec<RequestBlock>,
}

impl HttpFile {
    /// The request whose block contains 0-based `line`.
    pub fn request_at(&self, line: u32) -> Option<&RequestBlock> {
        self.requests
            .iter()
            .find(|r| r.first_line <= line && line <= r.last_line)
    }
}

const METHODS: &[&str] = &[
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT",
];

fn is_separator(line: &str) -> bool {
    line.trim_start().starts_with("###")
}

fn is_comment(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('#') || t.starts_with("//")
}

/// `@name = value` (or `@name value`).
fn file_variable(line: &str) -> Option<(String, String)> {
    let rest = line.trim().strip_prefix('@')?;
    let name_end = rest
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(rest.len());
    let name = &rest[..name_end];
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return None;
    }
    let value = rest[name_end..].trim_start();
    let value = value.strip_prefix('=').unwrap_or(value).trim();
    Some((name.to_string(), value.to_string()))
}

/// `# @name value` in a comment.
fn comment_directive(line: &str) -> Option<(String, String)> {
    let t = line.trim_start();
    let rest = t
        .strip_prefix("//")
        .or_else(|| t.strip_prefix('#'))?
        .trim_start();
    let rest = rest.strip_prefix('@')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = rest[..end].trim_end_matches('=').to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    let value = rest[end..].trim_start();
    let value = value.strip_prefix('=').unwrap_or(value).trim();
    Some((name, value.to_string()))
}

/// Parse a request line: `METHOD URL [HTTP/x]`, or a bare URL (GET).
fn request_line(line: &str) -> Option<(String, String, Option<String>)> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    let mut parts = t.splitn(2, char::is_whitespace);
    let first = parts.next()?;
    let (method, rest) = if METHODS.contains(&first.to_ascii_uppercase().as_str())
        && first.chars().all(|c| c.is_ascii_alphabetic())
    {
        (
            first.to_ascii_uppercase(),
            parts.next().unwrap_or("").trim(),
        )
    } else if t.contains("://")
        || t.starts_with("{{")
        || t.starts_with('/')
        || t.starts_with("localhost")
    {
        ("GET".to_string(), t)
    } else {
        return None;
    };
    if rest.is_empty() {
        return None;
    }
    let (url, version) = match rest.rsplit_once(char::is_whitespace) {
        Some((url, v)) if v.to_ascii_uppercase().starts_with("HTTP/") => {
            (url.trim().to_string(), Some(v.to_string()))
        }
        _ => (rest.to_string(), None),
    };
    Some((method, url, version))
}

/// Parse a whole file.
pub fn parse(text: &str) -> HttpFile {
    let lines: Vec<&str> = text.lines().collect();
    let mut file = HttpFile::default();
    // Split into blocks at `###` lines.
    let mut blocks: Vec<(usize, usize, Option<String>)> = Vec::new();
    let mut start = 0;
    let mut title: Option<String> = None;
    for (ix, line) in lines.iter().enumerate() {
        if is_separator(line) {
            if ix > start || start == 0 {
                blocks.push((start, ix, title.take()));
            }
            let t = line.trim_start().trim_start_matches('#').trim();
            title = (!t.is_empty()).then(|| t.to_string());
            start = ix + 1;
        }
    }
    blocks.push((start, lines.len(), title));

    for (first, end, title) in blocks {
        if let Some(request) = parse_block(&lines, first, end, title, &mut file.variables) {
            file.requests.push(request);
        }
    }
    file
}

fn parse_block(
    lines: &[&str],
    first: usize,
    end: usize,
    title: Option<String>,
    variables: &mut Vec<(String, String)>,
) -> Option<RequestBlock> {
    let mut ix = first;
    let mut directives = Vec::new();
    // Comments, directives and file variables before the request line.
    let request = loop {
        if ix >= end {
            return None;
        }
        let line = lines[ix];
        if line.trim().is_empty() {
            ix += 1;
            continue;
        }
        if is_comment(line) {
            if let Some(d) = comment_directive(line) {
                directives.push(d);
            }
            ix += 1;
            continue;
        }
        if let Some(variable) = file_variable(line) {
            variables.push(variable);
            ix += 1;
            continue;
        }
        match request_line(line) {
            Some(r) => break r,
            None => {
                ix += 1;
                continue;
            }
        }
    };
    let line = ix as u32;
    let (method, mut url, version) = request;
    ix += 1;
    // Query continuation lines (`  ?a=1`, `  &b=2`) and indented URL parts.
    while ix < end {
        let t = lines[ix].trim();
        if (t.starts_with('?') || t.starts_with('&')) && lines[ix].starts_with(char::is_whitespace)
        {
            url.push_str(t);
            ix += 1;
        } else {
            break;
        }
    }
    let mut headers = Vec::new();
    while ix < end {
        let raw = lines[ix];
        if raw.trim().is_empty() {
            ix += 1;
            break;
        }
        if is_comment(raw) {
            if let Some(d) = comment_directive(raw) {
                directives.push(d);
            }
            ix += 1;
            continue;
        }
        if let Some((name, value)) = raw.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
            ix += 1;
        } else {
            // Not a header: the body starts without a blank line.
            break;
        }
    }
    // The body runs to the response handler, the output redirect or the
    // end of the block; trailing blank lines are dropped.
    let mut body_lines: Vec<&str> = Vec::new();
    let mut output = None;
    let mut in_handler = false;
    while ix < end {
        let raw = lines[ix];
        let t = raw.trim_start();
        ix += 1;
        if in_handler {
            if t.contains("%}") {
                in_handler = false;
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix(">>") {
            let (overwrite, path) = match rest.strip_prefix('!') {
                Some(path) => (true, path),
                None => (false, rest),
            };
            output = Some((path.trim().to_string(), overwrite));
            continue;
        }
        if t.starts_with("> {%") {
            in_handler = !t.contains("%}");
            continue;
        }
        if t.starts_with("> ") || t.starts_with("<> ") {
            continue;
        }
        body_lines.push(raw);
    }
    while body_lines.last().is_some_and(|l| l.trim().is_empty()) {
        body_lines.pop();
    }
    let body = if body_lines.is_empty() {
        None
    } else if body_lines.len() == 1
        && let Some(path) = body_lines[0].trim_start().strip_prefix('<')
        && (path.starts_with(' ') || path.starts_with('@'))
    {
        let (substitute, path) = match path.strip_prefix('@') {
            Some(p) => (true, p),
            None => (false, path),
        };
        Some(Body::File {
            path: path.trim().to_string(),
            substitute,
        })
    } else {
        Some(Body::Inline(body_lines.join("\n")))
    };
    let name = directives
        .iter()
        .find(|(n, _)| n == "name")
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty());
    Some(RequestBlock {
        name,
        title,
        line,
        first_line: first as u32,
        last_line: end.saturating_sub(1).max(first) as u32,
        method,
        url,
        version,
        headers,
        body,
        output,
        directives,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "@host = https://api.example.com\n@user = ana\n\n### Log in\n# @name login\nPOST {{host}}/login HTTP/1.1\nContent-Type: application/json\n\n{\n  \"user\": \"{{user}}\"\n}\n\n> {%\n  client.global.set(\"t\", response.body.token);\n%}\n\n###\n// a comment\nGET {{host}}/items\n    ?page=2\n    &size=10\nAccept: application/json\n\n>> ./out/items.json\n\n### Upload\nPUT {{host}}/file\n\n< ./data.bin\n\n###\nhttps://example.com/plain\n";

    #[test]
    fn parses_requests_variables_and_bodies() {
        let file = parse(SAMPLE);
        assert_eq!(
            file.variables,
            vec![
                ("host".into(), "https://api.example.com".into()),
                ("user".into(), "ana".into())
            ]
        );
        assert_eq!(file.requests.len(), 4);
        let login = &file.requests[0];
        assert_eq!(login.name.as_deref(), Some("login"));
        assert_eq!(login.title.as_deref(), Some("Log in"));
        assert_eq!(login.method, "POST");
        assert_eq!(login.url, "{{host}}/login");
        assert_eq!(login.version.as_deref(), Some("HTTP/1.1"));
        assert_eq!(login.line, 5);
        assert_eq!(
            login.headers,
            vec![("Content-Type".into(), "application/json".into())]
        );
        assert_eq!(
            login.body,
            Some(Body::Inline("{\n  \"user\": \"{{user}}\"\n}".into()))
        );

        let items = &file.requests[1];
        assert_eq!(items.method, "GET");
        assert_eq!(items.url, "{{host}}/items?page=2&size=10");
        assert_eq!(items.body, None);
        assert_eq!(items.output, Some(("./out/items.json".into(), false)));

        let upload = &file.requests[2];
        assert_eq!(
            upload.body,
            Some(Body::File {
                path: "./data.bin".into(),
                substitute: false
            })
        );
        let plain = &file.requests[3];
        assert_eq!(
            (plain.method.as_str(), plain.url.as_str()),
            ("GET", "https://example.com/plain")
        );
    }

    #[test]
    fn request_at_a_line() {
        let file = parse(SAMPLE);
        assert_eq!(file.request_at(9).map(|r| r.method.as_str()), Some("POST"));
        assert_eq!(
            file.request_at(20).map(|r| r.url.as_str()),
            Some("{{host}}/items?page=2&size=10")
        );
        assert!(file.request_at(0).is_none());
    }

    #[test]
    fn single_request_without_separators() {
        let file = parse("GET https://x.test/a\nX-A: 1\n");
        assert_eq!(file.requests.len(), 1);
        assert_eq!(file.requests[0].line, 0);
        assert_eq!(file.requests[0].headers, vec![("X-A".into(), "1".into())]);
    }

    #[test]
    fn directives_are_read() {
        let file = parse("# @no-redirect\n# @timeout 5\nGET https://x.test\n");
        let r = &file.requests[0];
        assert_eq!(r.directive("no-redirect"), Some(""));
        assert_eq!(r.directive("timeout"), Some("5"));
    }
}
