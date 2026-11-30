//! Starting debug adapters: a process talking over stdio, or a process
//! listening on a local port.
//!
//! The adapter's stderr (and, for socket adapters, stdout) is drained on
//! a thread and its last lines kept, so a crash can be explained. Killing
//! an adapter kills its process tree: debuggees it launched go with it.

use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};

use crate::adapters::{AdapterCommand, Connect};

pub type Reader = Box<dyn Read + Send>;
pub type Writer = Box<dyn Write + Send>;

/// A running adapter.
pub trait AdapterLink: Send + Sync {
    /// A new connection to the same adapter, for a child session
    /// (`startDebugging`). Stdio adapters cannot do this.
    fn connect_child(&self) -> Result<(Reader, Writer)>;
    fn kill(&self);
    /// `Some(code)` once the process exited.
    fn exit_code(&self) -> Option<i32>;
    /// The last lines the adapter wrote to stderr.
    fn stderr_tail(&self) -> Vec<String>;
}

pub struct Started {
    pub reader: Reader,
    pub writer: Writer,
    pub link: Arc<dyn AdapterLink>,
}

/// Starts adapters; tests run them in-process.
pub trait Launcher: Send + Sync {
    fn launch(&self, command: &AdapterCommand, cwd: &Path) -> Result<Started>;
}

/// How long a socket adapter gets to start listening.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const TAIL_LINES: usize = 30;

/// Spawns adapter processes.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessLauncher;

struct ProcessLink {
    child: Mutex<Child>,
    exited: Arc<AtomicBool>,
    port: Option<u16>,
    tail: Arc<Mutex<VecDeque<String>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn drain(stream: impl Read + Send + 'static, tail: Arc<Mutex<VecDeque<String>>>, name: String) {
    let _ = std::thread::Builder::new()
        .name(format!("dap-stderr-{name}"))
        .spawn(move || {
            ferro_tasks::process::read_lines(stream, |line| {
                tracing::debug!("{name}: {line}");
                let mut tail = lock(&tail);
                if tail.len() == TAIL_LINES {
                    tail.pop_front();
                }
                tail.push_back(line);
            });
        });
}

fn free_port() -> Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("no free local port")?;
    Ok(listener.local_addr()?.port())
}

fn connect(port: u16) -> std::io::Result<(Reader, Writer)> {
    let stream = TcpStream::connect_timeout(
        &SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_secs(2),
    )?;
    stream.set_nodelay(true)?;
    let writer = stream.try_clone()?;
    Ok((Box::new(stream), Box::new(writer)))
}

impl Launcher for ProcessLauncher {
    fn launch(&self, command: &AdapterCommand, cwd: &Path) -> Result<Started> {
        let port = match command.connect {
            Connect::Tcp => Some(free_port()?),
            Connect::Stdio => None,
        };
        let args: Vec<String> = command
            .args
            .iter()
            .map(|a| match port {
                Some(port) => a.replace("{port}", &port.to_string()),
                None => a.clone(),
            })
            .collect();
        let mut process = Command::new(&command.program);
        process
            .args(&args)
            .current_dir(cwd)
            .stdin(if port.is_some() {
                Stdio::null()
            } else {
                Stdio::piped()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::adapters::no_window(&mut process);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            // Its own process group, so killing the tree takes debuggees.
            process.process_group(0);
        }
        let mut child = process
            .spawn()
            .with_context(|| format!("cannot start {}", command.program.display()))?;
        let name = command.adapter.id.to_string();
        let tail = Arc::new(Mutex::new(VecDeque::new()));
        if let Some(stderr) = child.stderr.take() {
            drain(stderr, tail.clone(), name.clone());
        }
        let (reader, writer): (Reader, Writer) = match port {
            None => {
                let stdout = child.stdout.take().context("no adapter stdout")?;
                let stdin = child.stdin.take().context("no adapter stdin")?;
                (Box::new(stdout), Box::new(stdin))
            }
            Some(port) => {
                if let Some(stdout) = child.stdout.take() {
                    drain(stdout, tail.clone(), name.clone());
                }
                let deadline = Instant::now() + CONNECT_TIMEOUT;
                loop {
                    match connect(port) {
                        Ok(io) => break io,
                        Err(err) => {
                            if let Ok(Some(status)) = child.try_wait() {
                                let tail: Vec<String> = lock(&tail).iter().cloned().collect();
                                bail!(
                                    "{} exited ({status}) before accepting a connection{}",
                                    command.adapter.name,
                                    if tail.is_empty() {
                                        String::new()
                                    } else {
                                        format!(":\n{}", tail.join("\n"))
                                    }
                                );
                            }
                            if Instant::now() > deadline {
                                let _ = child.kill();
                                bail!(
                                    "{} did not listen on port {port}: {err}",
                                    command.adapter.name
                                );
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                }
            }
        };
        let link = Arc::new(ProcessLink {
            child: Mutex::new(child),
            exited: Arc::new(AtomicBool::new(false)),
            port,
            tail,
        });
        Ok(Started {
            reader,
            writer,
            link,
        })
    }
}

impl AdapterLink for ProcessLink {
    fn connect_child(&self) -> Result<(Reader, Writer)> {
        match self.port {
            Some(port) => connect(port).context("cannot connect to the debug adapter"),
            None => bail!("this debug adapter cannot start child sessions"),
        }
    }

    fn kill(&self) {
        let mut child = lock(&self.child);
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        ferro_tasks::process::kill_tree(child.id(), self.exited.clone());
        // Reap it so it does not linger as a zombie.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                self.exited.store(true, Ordering::SeqCst);
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
    }

    fn exit_code(&self) -> Option<i32> {
        match lock(&self.child).try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            _ => None,
        }
    }

    fn stderr_tail(&self) -> Vec<String> {
        lock(&self.tail).iter().cloned().collect()
    }
}

impl Drop for ProcessLink {
    fn drop(&mut self) {
        self.kill();
    }
}
