//! The HTTP Client against an in-process HTTP/1.1 server.

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use ferro_services::HttpService;
use ferro_tools_http::{HttpClientService, HttpOptions};

/// What the server saw.
#[derive(Debug, Clone, Default)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

/// A tiny server: `/json`, `/login`, `/me` (needs `Bearer abc`),
/// `/redirect` → `/json`, `/latin1`, `/slow`, `/image`.
fn server() -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<Seen>>> = Default::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let mut parts = line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_string();
                    let path = parts.next().unwrap_or_default().to_string();
                    let mut headers = Vec::new();
                    loop {
                        let mut h = String::new();
                        reader.read_line(&mut h).unwrap();
                        let h = h.trim_end();
                        if h.is_empty() {
                            break;
                        }
                        let (n, v) = h.split_once(':').unwrap();
                        headers.push((n.trim().to_ascii_lowercase(), v.trim().to_string()));
                    }
                    let len: usize = headers
                        .iter()
                        .find(|(n, _)| n == "content-length")
                        .map(|(_, v)| v.parse().unwrap())
                        .unwrap_or(0);
                    let mut body = vec![0; len];
                    reader.read_exact(&mut body).unwrap();
                    let seen = Seen {
                        method,
                        path: path.clone(),
                        headers: headers.clone(),
                        body: String::from_utf8_lossy(&body).into_owned(),
                    };
                    log.lock().unwrap().push(seen);
                    let auth = headers
                        .iter()
                        .find(|(n, _)| n == "authorization")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    let (status, ctype, extra, body): (&str, &str, &str, Vec<u8>) =
                        match path.split('?').next().unwrap() {
                            "/json" => (
                                "200 OK",
                                "application/json",
                                "",
                                br#"{"items":[1,2,3],"ok":true}"#.to_vec(),
                            ),
                            "/login" => (
                                "201 Created",
                                "application/json; charset=utf-8",
                                "X-Session: s1\r\n",
                                br#"{"token":"abc"}"#.to_vec(),
                            ),
                            "/me" if auth == "Bearer abc" => {
                                ("200 OK", "text/plain", "", b"hello ana".to_vec())
                            }
                            "/me" => ("401 Unauthorized", "text/plain", "", b"no".to_vec()),
                            "/redirect" => {
                                ("302 Found", "text/plain", "Location: /json\r\n", Vec::new())
                            }
                            "/latin1" => (
                                "200 OK",
                                "text/plain; charset=iso-8859-2",
                                "",
                                vec![0x7a, 0xb1, 0x62],
                            ),
                            "/image" => (
                                "200 OK",
                                "image/png",
                                "",
                                vec![0x89, b'P', b'N', b'G', 0, 1],
                            ),
                            "/slow" => {
                                std::thread::sleep(Duration::from_secs(3));
                                ("200 OK", "text/plain", "", b"late".to_vec())
                            }
                            _ => ("404 Not Found", "text/plain", "", b"missing".to_vec()),
                        };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}\r\n",
                        body.len()
                    );
                    if stream.write_all(head.as_bytes()).is_err()
                        || stream.write_all(&body).is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    (addr, seen)
}

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    smol::block_on(f)
}

fn service(root: &Path) -> HttpClientService {
    HttpClientService::new(HttpOptions {
        root: Some(root.to_path_buf()),
        history_file: Some(root.join("history.json")),
        timeout: Duration::from_secs(10),
        ..Default::default()
    })
}

#[test]
fn sends_with_environment_and_file_variables() {
    let (addr, seen) = server();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("http-client.env.json"),
        format!(r#"{{"dev": {{"host": "{addr}", "accept": "application/json"}}}}"#),
    )
    .unwrap();
    let file = dir.path().join("api.http");
    let text = "@path = /json\n\n### Items\nGET {{host}}{{path}}?q={{nope}}\nAccept: {{accept}}\nX-Id: {{$uuid}}\n";
    let s = service(dir.path());
    assert_eq!(s.environments(&file), vec!["dev"]);
    let requests = s.requests(text);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].line, 3);
    assert_eq!(requests[0].name.as_deref(), Some("Items"));

    let exchange = block(s.send(&file, text.into(), 4, Some("dev".into()))).unwrap();
    let response = exchange.response.as_ref().unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.reason, "OK");
    assert_eq!(response.body, r#"{"items":[1,2,3],"ok":true}"#);
    assert_eq!(exchange.body_language(), "json");
    assert_eq!(exchange.unresolved, vec!["nope"]);
    assert_eq!(exchange.request.url, format!("{addr}/json?q={{{{nope}}}}"));
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].method, "GET");
    assert!(seen[0].path.starts_with("/json?q="));
    assert!(
        seen[0]
            .headers
            .contains(&("accept".into(), "application/json".into()))
    );
    let id = &seen[0].headers.iter().find(|(n, _)| n == "x-id").unwrap().1;
    assert_eq!(id.len(), 36);
}

#[test]
fn named_responses_chain_requests() {
    let (addr, seen) = server();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("body.json"), r#"{"user": "{{user}}"}"#).unwrap();
    let file = dir.path().join("auth.http");
    let text = format!(
        "@host = {addr}\n@user = ana\n\n# @name login\nPOST {{{{host}}}}/login\nContent-Type: application/json\n\n<@ ./body.json\n\n###\nGET {{{{host}}}}/me\nAuthorization: Bearer {{{{login.response.body.$.token}}}}\nX-S: {{{{login.response.headers.X-Session}}}}\n"
    );
    let s = service(dir.path());
    let login = block(s.send(&file, text.clone(), 4, None)).unwrap();
    assert_eq!(login.response.as_ref().unwrap().status, 201);
    assert_eq!(login.name.as_deref(), Some("login"));
    assert_eq!(seen.lock().unwrap()[0].body, r#"{"user": "ana"}"#);
    let me = block(s.send(&file, text, 10, None)).unwrap();
    let response = me.response.unwrap();
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.body, "hello ana");
    assert!(
        seen.lock().unwrap()[1]
            .headers
            .contains(&("x-s".into(), "s1".into()))
    );
}

#[test]
fn redirects_charsets_binary_and_output_files() {
    let (addr, _) = server();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("misc.http");
    let text = format!(
        "GET {addr}/redirect\n\n###\n# @no-redirect\nGET {addr}/redirect\n\n###\nGET {addr}/latin1\n\n###\nGET {addr}/image\n\n>> out/image.png\n"
    );
    let s = service(dir.path());
    let followed = block(s.send(&file, text.clone(), 0, None)).unwrap();
    assert_eq!(followed.response.unwrap().status, 200);
    let stopped = block(s.send(&file, text.clone(), 4, None)).unwrap();
    let stopped = stopped.response.unwrap();
    assert_eq!(stopped.status, 302);
    assert!(
        stopped
            .headers
            .iter()
            .any(|(n, v)| n == "location" && v == "/json")
    );
    let latin = block(s.send(&file, text.clone(), 7, None)).unwrap();
    assert_eq!(latin.response.unwrap().body, "ząb");
    let image = block(s.send(&file, text.clone(), 10, None))
        .unwrap()
        .response
        .unwrap();
    assert!(image.binary);
    assert_eq!(image.size, 6);
    assert_eq!(
        image.saved_to.as_deref(),
        Some(dir.path().join("out/image.png").as_path())
    );
    assert_eq!(
        std::fs::read(dir.path().join("out/image.png"))
            .unwrap()
            .len(),
        6
    );
    // A second run keeps the first file.
    let again = block(s.send(&file, text, 10, None))
        .unwrap()
        .response
        .unwrap();
    assert_eq!(
        again.saved_to.as_deref(),
        Some(dir.path().join("out/image-1.png").as_path())
    );
}

#[test]
fn failures_and_timeouts_are_exchanges_with_errors() {
    let (addr, _) = server();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bad.http");
    let s = service(dir.path());
    // Nothing listens on port 1.
    let refused = block(s.send(&file, "GET http://127.0.0.1:1/x\n".into(), 0, None)).unwrap();
    assert!(refused.response.is_err());
    let slow = block(s.send(&file, format!("# @timeout 1\nGET {addr}/slow\n"), 1, None)).unwrap();
    let err = slow.response.unwrap_err();
    assert!(err.contains("timed out"), "{err}");
    assert!(block(s.send(&file, "just text\n".into(), 0, None)).is_err());
}

#[test]
fn history_is_kept_and_reloaded() {
    let (addr, _) = server();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("h.http");
    {
        let s = service(dir.path());
        for _ in 0..3 {
            block(s.send(&file, format!("GET {addr}/json\n"), 0, None)).unwrap();
        }
        assert_eq!(s.history().len(), 3);
    }
    let s = service(dir.path());
    let history = s.history();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].response.as_ref().unwrap().status, 200);
    assert!(history[0].request.url.ends_with("/json"));
    s.clear_history();
    assert!(s.history().is_empty());
    assert!(service(dir.path()).history().is_empty());
}

#[test]
fn no_runtime_before_the_first_request() {
    let dir = tempfile::tempdir().unwrap();
    let s = service(dir.path());
    // Parsing and environments need no network.
    assert_eq!(s.requests("GET http://x.test\n").len(), 1);
    assert!(s.environments(&dir.path().join("a.http")).is_empty());
    assert!(!dir.path().join("history.json").exists());
}
