//! Docker through a fake Docker Engine API daemon on a local TCP port
//! (`[docker] host = "tcp://…"`), so the tests need no Docker.

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    time::Duration,
};

use ferro_services::{ContainerAction, DockerEvent, DockerService};
use ferro_tools_docker::{DockerOptions, DockerToolsService};

#[derive(Default)]
struct Daemon {
    requests: Vec<(String, String)>,
    /// Open `/events` streams, written to on every action.
    events: Vec<TcpStream>,
    running: bool,
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn frame(kind: u8, text: &str) -> Vec<u8> {
    let mut out = vec![kind, 0, 0, 0];
    out.extend_from_slice(&(text.len() as u32).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    out
}

fn daemon() -> (String, Arc<Mutex<Daemon>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("tcp://{}", listener.local_addr().unwrap());
    let state: Arc<Mutex<Daemon>> = Arc::new(Mutex::new(Daemon {
        running: true,
        ..Default::default()
    }));
    let shared = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let state = shared.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let target = parts.next().unwrap_or_default().to_string();
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; len];
                let _ = reader.read_exact(&mut body);
                // `/v1.47/containers/json?all=true` → `/containers/json`.
                let path = target.split('?').next().unwrap_or_default();
                let path = match path.strip_prefix("/v1.") {
                    Some(rest) => &rest[rest.find('/').unwrap_or(0)..],
                    None => path,
                };
                state
                    .lock()
                    .unwrap()
                    .requests
                    .push((method.clone(), target.clone()));
                let json = "application/json";
                match (method.as_str(), path) {
                    ("GET", "/version") | ("GET", "/_ping") => respond(
                        &mut stream,
                        "200 OK",
                        json,
                        br#"{"Version":"27.3.1","ApiVersion":"1.47","MinAPIVersion":"1.24","Os":"linux","Arch":"amd64"}"#,
                    ),
                    ("GET", "/containers/json") => {
                        let running = state.lock().unwrap().running;
                        let (st, status) = if running {
                            ("running", "Up 2 hours")
                        } else {
                            ("exited", "Exited (0) 1 second ago")
                        };
                        let body = format!(
                            r#"[{{"Id":"abc123","Names":["/web"],"Image":"nginx:1.27","State":"{st}","Status":"{status}","Ports":[{{"IP":"0.0.0.0","PrivatePort":80,"PublicPort":8080,"Type":"tcp"}}],"Created":1700000000,"Labels":{{"com.docker.compose.project":"shop"}}}},{{"Id":"def456","Names":["/db"],"Image":"postgres:16","State":"exited","Status":"Exited (0) 3 days ago","Ports":[],"Created":1700000001,"Labels":{{}}}}]"#
                        );
                        respond(&mut stream, "200 OK", json, body.as_bytes());
                    }
                    ("GET", "/images/json") => respond(
                        &mut stream,
                        "200 OK",
                        json,
                        br#"[{"Id":"sha256:1","ParentId":"","RepoTags":["nginx:1.27"],"RepoDigests":[],"Created":1700000000,"Size":187000000,"SharedSize":0,"Labels":{},"Containers":1},{"Id":"sha256:2","ParentId":"","RepoTags":["<none>:<none>"],"RepoDigests":[],"Created":1600000000,"Size":5,"SharedSize":0,"Labels":{},"Containers":0}]"#,
                    ),
                    ("GET", "/containers/abc123/json") => respond(
                        &mut stream,
                        "200 OK",
                        json,
                        br#"{"Id":"abc123","Name":"/web","Config":{"Tty":false,"Image":"nginx:1.27"},"State":{"Status":"running"}}"#,
                    ),
                    ("GET", "/containers/abc123/logs") => {
                        let mut body = frame(1, "line one\nline ");
                        body.extend(frame(1, "two\n"));
                        body.extend(frame(2, "an error\n"));
                        respond(&mut stream, "200 OK", "application/vnd.docker.multiplexed-stream", &body);
                    }
                    ("POST", "/containers/abc123/stop") | ("POST", "/containers/abc123/start") => {
                        let mut s = state.lock().unwrap();
                        s.running = path.ends_with("start");
                        let event = b"{\"Type\":\"container\",\"Action\":\"stop\",\"Actor\":{\"ID\":\"abc123\"}}\n";
                        let chunk = [format!("{:x}\r\n", event.len()).into_bytes(), event.to_vec(), b"\r\n".to_vec()].concat();
                        s.events.retain_mut(|e| e.write_all(&chunk).is_ok());
                        drop(s);
                        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                    }
                    ("DELETE", "/images/sha256:2") => respond(&mut stream, "200 OK", json, br#"[{"Deleted":"sha256:2"}]"#),
                    ("DELETE", _) => respond(&mut stream, "409 Conflict", json, br#"{"message":"image is being used by running container abc123"}"#),
                    ("GET", "/events") => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n",
                        );
                        state.lock().unwrap().events.push(stream);
                    }
                    _ => respond(&mut stream, "404 Not Found", json, br#"{"message":"page not found"}"#),
                }
            });
        }
    });
    (host, state)
}

fn block<T>(f: impl std::future::Future<Output = T>) -> T {
    smol::block_on(f)
}

#[test]
fn lists_acts_and_follows_events() {
    let (host, daemon) = daemon();
    let service = DockerToolsService::new(DockerOptions { host });
    assert!(!service.is_connected());
    let version = block(service.connect()).unwrap();
    assert_eq!(version, "Docker 27.3.1 (API 1.47)");
    assert!(service.is_connected());

    let containers = block(service.containers()).unwrap();
    assert_eq!(containers.len(), 2);
    // No Compose project sorts first.
    let web = containers.iter().find(|c| c.name == "web").unwrap();
    assert_eq!(web.state, "running");
    assert!(web.is_running());
    assert_eq!(web.ports, "0.0.0.0:8080->80/tcp");
    assert_eq!(web.compose_project.as_deref(), Some("shop"));
    let db = containers.iter().find(|c| c.name == "db").unwrap();
    assert!(!db.is_running());

    let images = block(service.images()).unwrap();
    assert_eq!(images.len(), 2);
    assert!(
        images
            .iter()
            .any(|i| i.tags == vec!["nginx:1.27".to_string()])
    );
    assert!(
        images.iter().any(|i| i.tags.is_empty()),
        "dangling image without <none> tags"
    );

    let events = service.subscribe();
    // Give the events stream a moment to connect.
    std::thread::sleep(Duration::from_millis(300));
    block(service.container_action("abc123", ContainerAction::Stop)).unwrap();
    let event = block(async { futures::FutureExt::fuse(events.recv()).await }).unwrap();
    assert_eq!(event, DockerEvent::Changed);
    let containers = block(service.containers()).unwrap();
    assert!(
        !containers
            .iter()
            .find(|c| c.name == "web")
            .unwrap()
            .is_running()
    );

    assert!(
        daemon
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|(m, t)| m == "POST" && t.contains("/containers/abc123/stop"))
    );
}

#[test]
fn logs_are_split_into_lines_with_their_stream() {
    let (host, _) = daemon();
    let service = DockerToolsService::new(DockerOptions { host });
    block(service.connect()).unwrap();
    let rx = service.logs("abc123", 100);
    let mut lines = Vec::new();
    while let Ok(line) = block(rx.recv()) {
        lines.push((line.text, line.stderr));
    }
    assert_eq!(
        lines,
        vec![
            ("line one".to_string(), false),
            ("line two".to_string(), false),
            ("an error".to_string(), true)
        ]
    );
}

#[test]
fn errors_are_reported() {
    let (host, _) = daemon();
    let service = DockerToolsService::new(DockerOptions { host });
    // Not connected yet.
    assert!(block(service.containers()).is_err());
    block(service.connect()).unwrap();
    let err = block(service.remove_image("sha256:1", false)).unwrap_err();
    assert!(err.to_string().contains("being used"), "{err}");
    block(service.remove_image("sha256:2", false)).unwrap();
    let inspect = block(service.inspect("abc123")).unwrap();
    assert!(inspect.contains("\"Tty\": false"), "{inspect}");

    // Nothing listens there.
    let nowhere = DockerToolsService::new(DockerOptions {
        host: "tcp://127.0.0.1:1".into(),
    });
    let err = block(nowhere.connect()).unwrap_err();
    assert!(err.to_string().contains("Docker"), "{err}");
    assert!(!nowhere.is_connected());
}
