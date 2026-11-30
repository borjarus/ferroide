//! Debug Adapter Protocol messages over a byte stream.
//!
//! DAP uses the same `Content-Length` framing as LSP, with its own message
//! shape: every message has a `seq` and a `type` (`request`, `response`
//! or `event`); a response names the `request_seq` it answers. A
//! [`Connection`] owns a writer thread draining an outgoing queue and a
//! reader thread that completes pending requests and hands events and
//! reverse requests (`runInTerminal`, `startDebugging`) to a [`Handler`].
//! The handler answers a reverse request with [`Connection::respond`],
//! possibly later from another thread.

use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Read, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
        mpsc,
    },
    time::Duration,
};

use futures::{
    FutureExt as _,
    channel::oneshot,
    future::{Either, select},
};
use serde_json::{Value, json};

#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum DapError {
    #[error("the debugger did not answer in time")]
    Timeout,
    #[error("the debugger is not running")]
    Closed,
    /// The adapter answered with `success: false`.
    #[error("{0}")]
    Failed(String),
    #[error("unexpected answer from the debugger: {0}")]
    Decode(String),
}

/// A message from the adapter that is not a response.
#[derive(Debug, Clone)]
pub enum Incoming {
    Event {
        event: String,
        body: Value,
    },
    Request {
        seq: i64,
        command: String,
        arguments: Value,
    },
}

/// Handles events and reverse requests on the reader thread.
pub type Handler = Arc<dyn Fn(&Arc<Connection>, Incoming) + Send + Sync>;

/// Read one message; `Ok(None)` at the end of the stream.
pub fn read_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn write_message(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

type Pending = HashMap<i64, oneshot::Sender<Result<Value, DapError>>>;

pub struct Connection {
    name: String,
    outgoing: Mutex<Option<mpsc::Sender<Value>>>,
    pending: Mutex<Pending>,
    seq: AtomicI64,
    closed: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Connection {
    /// Start the reader and writer threads. `on_close` runs on the reader
    /// thread once the stream ends (the adapter exited or disconnected).
    pub fn start(
        name: &str,
        reader: Box<dyn Read + Send>,
        writer: Box<dyn Write + Send>,
        handler: Handler,
        on_close: Box<dyn FnOnce() + Send>,
    ) -> Arc<Self> {
        let (tx, rx) = mpsc::channel::<Value>();
        let conn = Arc::new(Self {
            name: name.to_string(),
            outgoing: Mutex::new(Some(tx)),
            pending: Mutex::new(HashMap::new()),
            seq: AtomicI64::new(1),
            closed: AtomicBool::new(false),
        });
        let writer_name = name.to_string();
        std::thread::Builder::new()
            .name(format!("dap-write-{name}"))
            .spawn(move || {
                let mut writer = io::BufWriter::new(writer);
                while let Ok(message) = rx.recv() {
                    if let Err(err) = write_message(&mut writer, &message) {
                        tracing::debug!("{writer_name}: write failed: {err}");
                        break;
                    }
                }
            })
            .expect("spawn the DAP writer thread");
        let reader_conn = conn.clone();
        std::thread::Builder::new()
            .name(format!("dap-read-{name}"))
            .spawn(move || {
                let mut reader = BufReader::new(reader);
                loop {
                    match read_message(&mut reader) {
                        Ok(Some(message)) => {
                            // A panicking handler must not take the IDE down;
                            // it ends this connection instead.
                            let dispatched =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    reader_conn.dispatch(message, &handler)
                                }));
                            if dispatched.is_err() {
                                tracing::error!("{}: message handler panicked", reader_conn.name);
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            tracing::warn!("{}: {err}", reader_conn.name);
                            if err.kind() != io::ErrorKind::InvalidData {
                                break;
                            }
                        }
                    }
                }
                reader_conn.close();
                on_close();
            })
            .expect("spawn the DAP reader thread");
        conn
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Fail every pending request and stop writing.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        lock(&self.outgoing).take();
        lock(&self.pending).clear();
    }

    fn next_seq(&self) -> i64 {
        self.seq.fetch_add(1, Ordering::SeqCst)
    }

    fn send(&self, message: Value) -> bool {
        match lock(&self.outgoing).as_ref() {
            Some(tx) => tx.send(message).is_ok(),
            None => false,
        }
    }

    fn dispatch(self: &Arc<Self>, message: Value, handler: &Handler) {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "response" => {
                let Some(request_seq) = message.get("request_seq").and_then(Value::as_i64) else {
                    return;
                };
                let Some(tx) = lock(&self.pending).remove(&request_seq) else {
                    return;
                };
                let success = message
                    .get("success")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let result = if success {
                    Ok(message.get("body").cloned().unwrap_or(Value::Null))
                } else {
                    Err(DapError::Failed(error_text(&message)))
                };
                let _ = tx.send(result);
            }
            "event" => {
                let event = message
                    .get("event")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let body = message.get("body").cloned().unwrap_or(Value::Null);
                handler(self, Incoming::Event { event, body });
            }
            "request" => {
                let seq = message.get("seq").and_then(Value::as_i64).unwrap_or(0);
                let command = message
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let arguments = message.get("arguments").cloned().unwrap_or(Value::Null);
                handler(
                    self,
                    Incoming::Request {
                        seq,
                        command,
                        arguments,
                    },
                );
            }
            _ => tracing::debug!("{}: ignoring a message of type `{kind}`", self.name),
        }
    }

    /// Answer the reverse request `request_seq`.
    pub fn respond(&self, request_seq: i64, command: &str, result: Result<Value, String>) {
        let seq = self.next_seq();
        let message = match result {
            Ok(body) => json!({
                "seq": seq, "type": "response", "request_seq": request_seq,
                "command": command, "success": true, "body": body,
            }),
            Err(message) => json!({
                "seq": seq, "type": "response", "request_seq": request_seq,
                "command": command, "success": false, "message": message,
            }),
        };
        self.send(message);
    }

    /// Send a request; its response body. A request dropped before its
    /// answer is forgotten (DAP's `cancel` is optional and rarely useful).
    pub fn request(
        &self,
        command: &str,
        arguments: Value,
        timeout: Duration,
    ) -> impl Future<Output = Result<Value, DapError>> + Send + 'static {
        let seq = self.next_seq();
        let (tx, rx) = oneshot::channel();
        let sent = if self.is_closed() {
            false
        } else {
            lock(&self.pending).insert(seq, tx);
            let mut message = json!({"seq": seq, "type": "request", "command": command});
            if !arguments.is_null() {
                message["arguments"] = arguments;
            }
            self.send(message)
        };
        async move {
            if !sent {
                return Err(DapError::Closed);
            }
            let timer = smol::Timer::after(timeout);
            match select(rx, timer.fuse()).await {
                Either::Left((Ok(result), _)) => result,
                Either::Left((Err(_), _)) => Err(DapError::Closed),
                Either::Right(_) => Err(DapError::Timeout),
            }
        }
    }
}

/// The message of a failed response: `body.error` formatted with its
/// variables, else `message`.
fn error_text(message: &Value) -> String {
    if let Some(error) = message.pointer("/body/error") {
        let mut text = error
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(vars) = error.get("variables").and_then(Value::as_object) {
            for (name, value) in vars {
                let value = value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string());
                text = text.replace(&format!("{{{name}}}"), &value);
            }
        }
        if !text.is_empty() {
            return text;
        }
    }
    message
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("the debugger refused the request")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_round_trips() {
        let mut buf = Vec::new();
        write_message(
            &mut buf,
            &json!({"seq": 1, "type": "event", "event": "ółć"}),
        )
        .unwrap();
        buf.extend_from_slice(&buf.clone());
        let mut reader = io::Cursor::new(buf);
        assert_eq!(read_message(&mut reader).unwrap().unwrap()["event"], "ółć");
        assert!(read_message(&mut reader).unwrap().is_some());
        assert_eq!(read_message(&mut reader).unwrap(), None);
    }

    #[test]
    fn error_messages_interpolate_variables() {
        let message = json!({
            "success": false, "message": "evaluate",
            "body": {"error": {"id": 1, "format": "name '{name}' is not defined", "variables": {"name": "x"}}},
        });
        assert_eq!(error_text(&message), "name 'x' is not defined");
        assert_eq!(error_text(&json!({"message": "nope"})), "nope");
    }

    use crate::pipe::pipe;

    #[test]
    fn requests_are_answered_and_fail_when_closed() {
        // The "adapter" answers every request by echoing its command.
        let (client_read, adapter_write) = pipe();
        let (adapter_read, client_write) = pipe();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(adapter_read);
            let mut writer = adapter_write;
            while let Ok(Some(message)) = read_message(&mut reader) {
                let reply = json!({
                    "seq": 100, "type": "response", "request_seq": message["seq"],
                    "command": message["command"], "success": message["command"] != "fail",
                    "message": "refused", "body": {"echo": message["command"]},
                });
                write_message(&mut writer, &reply).unwrap();
            }
        });
        let conn = Connection::start(
            "test",
            Box::new(client_read),
            Box::new(client_write),
            Arc::new(|_, _| {}),
            Box::new(|| {}),
        );
        let answer =
            smol::block_on(conn.request("threads", Value::Null, Duration::from_secs(5))).unwrap();
        assert_eq!(answer["echo"], "threads");
        let refused = smol::block_on(conn.request("fail", Value::Null, Duration::from_secs(5)));
        assert_eq!(refused, Err(DapError::Failed("refused".into())));
        conn.close();
        let closed = smol::block_on(conn.request("threads", Value::Null, Duration::from_secs(5)));
        assert_eq!(closed, Err(DapError::Closed));
    }
}
