//! The assistant against in-process servers speaking each provider's
//! protocol: streamed answers, errors, the log and cancellation.

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use ferro_services::{
    AiEvent, AiFeature, AiFinish, AiMessage, AiRequest, AiService, collect_answer,
};
use ferro_tools_ai::{AiConfig, AiOptions, AiToolsService, Credentials, Provider};

#[derive(Debug, Clone, Default)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
    body: serde_json::Value,
}

struct Server {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Set when a client hung up on `/slow`.
    hung_up: Arc<AtomicBool>,
}

fn write_events(stream: &mut TcpStream, events: &[&str]) {
    let _ = stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
    );
    for event in events {
        let _ = stream.write_all(event.as_bytes());
        let _ = stream.flush();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn handle(mut stream: TcpStream, seen: Arc<Mutex<Vec<Seen>>>, hung_up: Arc<AtomicBool>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let path = line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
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
    seen.lock().unwrap().push(Seen {
        path: path.clone(),
        headers,
        body: serde_json::from_slice(&body).unwrap_or_default(),
    });
    match path.as_str() {
        "/v1/messages" => write_events(
            &mut stream,
            &[
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\"}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" from Claude\"}}\n\n",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
            ],
        ),
        "/v1/chat/completions" => write_events(
            &mut stream,
            &[
                "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\" from OpenAI\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            ],
        ),
        "/api/chat" => write_events(
            &mut stream,
            &[
                "{\"message\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"done\":false}\n",
                "{\"message\":{\"role\":\"assistant\",\"content\":\" from Ollama\"},\"done\":false}\n",
                "{\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\"}\n",
            ],
        ),
        "/unauthorized/v1/messages" => {
            let body = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        "/slow/v1/messages" => {
            write_events(
                &mut stream,
                &[
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Thinking\"}}\n\n",
                ],
            );
            // Keep the answer going until the client hangs up.
            for _ in 0..300 {
                std::thread::sleep(Duration::from_millis(50));
                if stream.write_all(b": keep-alive\n\n").is_err() || stream.flush().is_err() {
                    hung_up.store(true, Ordering::SeqCst);
                    return;
                }
            }
        }
        _ => {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n");
        }
    }
}

fn server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<Seen>>> = Default::default();
    let hung_up = Arc::new(AtomicBool::new(false));
    let (log, flag) = (seen.clone(), hung_up.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let (log, flag) = (log.clone(), flag.clone());
            std::thread::spawn(move || handle(stream, log, flag));
        }
    });
    Server { url, seen, hung_up }
}

fn assistant(options: AiOptions, key: Option<&str>) -> (AiToolsService, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let credentials = Credentials::new(Some(dir.path().join("ai/credentials.toml")));
    if let Some(key) = key {
        credentials.set(options.provider, Some(key)).unwrap();
    }
    // A variable no test sets, so only the saved key counts.
    let options = AiOptions {
        api_key_env: "FERRO_AI_TEST_UNSET_KEY".into(),
        ..options
    };
    let service = AiToolsService::new(
        AiConfig::new(options, credentials),
        Some(dir.path().to_path_buf()),
    );
    (service, dir)
}

fn chat() -> AiRequest {
    AiRequest::new(
        AiFeature::Chat,
        "Be brief.",
        vec![AiMessage::user("Say hello")],
    )
}

fn header<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
    seen.headers
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

#[test]
fn anthropic_answers_stream_and_are_logged() {
    let server = server();
    let (ai, _dir) = assistant(
        AiOptions {
            enabled: true,
            provider: Provider::Anthropic,
            base_url: server.url.clone(),
            ..Default::default()
        },
        Some("sk-ant-test"),
    );
    assert!(ai.status().is_ready());
    let preview = ai.preview(&chat()).unwrap();
    assert!(!preview.body.contains("sk-ant-test"));
    assert!(
        preview
            .headers
            .iter()
            .all(|(_, v)| !v.contains("sk-ant-test"))
    );

    let (text, finish) = smol::block_on(collect_answer(ai.send(chat()))).unwrap();
    assert_eq!(text, "Hello from Claude");
    assert_eq!(finish, AiFinish::Complete);

    let seen = server.seen.lock().unwrap()[0].clone();
    assert_eq!(seen.path, "/v1/messages");
    assert_eq!(header(&seen, "x-api-key"), Some("sk-ant-test"));
    assert_eq!(header(&seen, "anthropic-version"), Some("2026-10-21"));
    // A server other than Anthropic's own: no fallbacks beta.
    assert_eq!(header(&seen, "anthropic-beta"), None);
    assert_eq!(seen.body["model"], "claude-opus-5-5");
    assert_eq!(seen.body["stream"], true);
    assert_eq!(seen.body["system"], "Be brief.");
    assert_eq!(seen.body["messages"][0]["content"], "Say hello");

    // The outcome is written once the task ends.
    let start = Instant::now();
    while ai.log()[0].outcome.is_none() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let log = ai.log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].feature, AiFeature::Chat);
    assert_eq!(log[0].outcome, Some(Ok(17)));
    assert!(
        !format!("{log:?}").contains("sk-ant-test"),
        "the log hides the key"
    );
}

#[test]
fn openai_compatible_and_ollama_answers_stream() {
    let server = server();
    let (ai, _dir) = assistant(
        AiOptions {
            enabled: true,
            provider: Provider::OpenAi,
            model: "local-model".into(),
            base_url: format!("{}/v1", server.url),
            ..Default::default()
        },
        None,
    );
    // A local server needs no key.
    assert!(ai.status().is_ready());
    let (text, _) = smol::block_on(collect_answer(ai.send(chat()))).unwrap();
    assert_eq!(text, "Hello from OpenAI");

    let (ai, _dir2) = assistant(
        AiOptions {
            enabled: true,
            provider: Provider::Ollama,
            model: "llama3".into(),
            base_url: server.url.clone(),
            ..Default::default()
        },
        None,
    );
    let (text, _) = smol::block_on(collect_answer(ai.send(chat()))).unwrap();
    assert_eq!(text, "Hello from Ollama");

    let seen = server.seen.lock().unwrap().clone();
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert_eq!(header(&seen[0], "authorization"), None);
    assert_eq!(seen[0].body["messages"][0]["role"], "system");
    assert_eq!(seen[1].path, "/api/chat");
    assert_eq!(seen[1].body["model"], "llama3");
}

#[test]
fn errors_are_reported_and_logged() {
    let server = server();
    let (ai, _dir) = assistant(
        AiOptions {
            enabled: true,
            base_url: format!("{}/unauthorized", server.url),
            ..Default::default()
        },
        Some("sk-wrong"),
    );
    let err = smol::block_on(collect_answer(ai.send(chat()))).unwrap_err();
    assert_eq!(
        err.to_string(),
        "HTTP 401: invalid x-api-key — check the API key"
    );
    let start = Instant::now();
    while ai.log()[0].outcome.is_none() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(ai.log()[0].outcome, Some(Err(_))));

    // Nothing listens there.
    let (ai, _dir) = assistant(
        AiOptions {
            enabled: true,
            provider: Provider::Ollama,
            model: "x".into(),
            base_url: "http://127.0.0.1:9".into(),
            ..Default::default()
        },
        None,
    );
    let err = smol::block_on(collect_answer(ai.send(chat()))).unwrap_err();
    assert!(err.to_string().contains("cannot connect"), "{err}");
}

#[test]
fn dropping_the_answer_cancels_the_request() {
    let server = server();
    let (ai, _dir) = assistant(
        AiOptions {
            enabled: true,
            base_url: format!("{}/slow", server.url),
            ..Default::default()
        },
        Some("sk"),
    );
    let events = ai.send(chat());
    let first = smol::block_on(events.recv()).unwrap();
    assert_eq!(first, AiEvent::Text("Thinking".into()));
    drop(events);
    let start = Instant::now();
    while !server.hung_up.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        server.hung_up.load(Ordering::SeqCst),
        "the connection was closed"
    );
    let start = Instant::now();
    while ai.log()[0].outcome.is_none() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(ai.log()[0].outcome, Some(Err("cancelled".into())));
}
