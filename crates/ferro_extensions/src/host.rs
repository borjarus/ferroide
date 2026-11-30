//! The host functions an extension may call, each checking the extension's
//! approved permissions.

use std::{
    io::Read as _,
    path::{Component, Path, PathBuf},
    process::{Command as StdCommand, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    permissions::Permissions,
    runtime::{HostState, Level, ProcessOutput, ferro::extension},
};

/// How long a process or a download started by an extension may take.
pub const PROCESS_TIME: Duration = Duration::from_secs(30);
/// The most output kept from a process, per stream.
const OUTPUT_LIMIT: usize = 4 << 20;
/// The largest file read or download.
const FILE_LIMIT: u64 = 16 << 20;

/// Log lines of an extension go here (FerroIDE's log and the Extensions
/// page).
pub type LogSink = Arc<dyn Fn(&str, Level, &str) + Send + Sync>;

/// What the host functions of one extension work with.
pub struct HostEnv {
    pub id: String,
    /// What the extension declared and the user approved.
    pub permissions: Permissions,
    /// `[extensions.settings.<id>]` of the user's settings.
    pub settings: serde_json::Map<String, serde_json::Value>,
    pub log: LogSink,
}

impl HostEnv {
    pub fn new(id: &str, permissions: Permissions) -> Self {
        Self {
            id: id.to_string(),
            permissions,
            settings: serde_json::Map::new(),
            log: Arc::new(|id, level, message| match level {
                Level::Error => tracing::error!("[{id}] {message}"),
                Level::Warning => tracing::warn!("[{id}] {message}"),
                Level::Info => tracing::info!("[{id}] {message}"),
            }),
        }
    }
}

fn denied(what: &str) -> String {
    format!("permission denied: {what} (not approved for this extension)")
}

impl extension::types::Host for HostState {}

impl extension::host::Host for HostState {
    fn log(&mut self, level: Level, message: String) {
        let message: String = message.chars().take(4096).collect();
        (self.env.log)(&self.env.id, level, &message);
    }

    fn read_file(&mut self, path: String) -> Result<String, String> {
        if !self.env.permissions.may_read() {
            return Err(denied("reading files"));
        }
        let path = self.project_path(&path)?;
        let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.len() > FILE_LIMIT {
            return Err(format!(
                "{}: larger than {} MiB",
                path.display(),
                FILE_LIMIT >> 20
            ));
        }
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn list_dir(&mut self, path: String) -> Result<Vec<String>, String> {
        if !self.env.permissions.may_read() {
            return Err(denied("reading files"));
        }
        let path = self.project_path(&path)?;
        let mut entries: Vec<String> = std::fs::read_dir(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .flatten()
            .map(|e| {
                let mut name = e.file_name().to_string_lossy().into_owned();
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    name.push('/');
                }
                name
            })
            .collect();
        entries.sort();
        Ok(entries)
    }

    fn write_file(&mut self, path: String, contents: String) -> Result<(), String> {
        if !self.env.permissions.may_write() {
            return Err(denied("writing files"));
        }
        let path = self.project_path(&path)?;
        std::fs::write(&path, contents).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn run_process(
        &mut self,
        command: extension::types::Command,
        cwd: Option<String>,
    ) -> Result<ProcessOutput, String> {
        let permissions = &self.env.permissions;
        let any = permissions.process.iter().any(|p| p == "*");
        // A bare name is looked up on PATH; a path is only allowed with `*`,
        // so an approved `git` cannot be an arbitrary `.../git.exe`.
        let bare = !command.program.contains(['/', '\\']);
        if !(permissions.may_run(&command.program) && (bare || any)) {
            return Err(denied(&format!("running {}", command.program)));
        }
        let program = if bare {
            which::which(&command.program)
                .map_err(|_| format!("{} was not found on PATH", command.program))?
        } else {
            PathBuf::from(&command.program)
        };
        let cwd = match cwd {
            Some(dir) => self.project_path(&dir)?,
            None => self
                .root
                .clone()
                .ok_or_else(|| "no project is open".to_string())?,
        };
        run(&program, &command.args, &command.env, &cwd)
    }

    fn http_get(&mut self, url: String) -> Result<Vec<u8>, String> {
        if !self.env.permissions.may_fetch(&url) {
            return Err(denied(&format!(
                "downloading from {}",
                crate::permissions::url_host(&url).unwrap_or_else(|| url.clone())
            )));
        }
        let any_host = self.env.permissions.network.iter().any(|h| h == "*");
        download(&url, any_host)
    }

    fn setting(&mut self, key: String) -> Option<String> {
        self.env.settings.get(&key).map(|value| value.to_string())
    }
}

impl HostState {
    /// A path of the current project: relative to its root, and never
    /// outside it (no `..`, no links out).
    fn project_path(&self, path: &str) -> Result<PathBuf, String> {
        let root = self
            .root
            .as_ref()
            .ok_or_else(|| "no project is open".to_string())?;
        inside(root, path)
    }
}

/// Resolve `path` against `root`, refusing anything outside it.
pub fn inside(root: &Path, path: &str) -> Result<PathBuf, String> {
    let root = dunce(
        root.canonicalize()
            .map_err(|e| format!("{}: {e}", root.display()))?,
    );
    let candidate = Path::new(path);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    // Normalize without touching the disk, then check what exists.
    let mut normal = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            other => normal.push(other.as_os_str()),
        }
    }
    let real = match normal.canonicalize() {
        Ok(p) => dunce(p),
        // A file to be written: check its folder.
        Err(_) => match (normal.parent(), normal.file_name()) {
            (Some(parent), Some(name)) => dunce(
                parent
                    .canonicalize()
                    .map_err(|e| format!("{}: {e}", parent.display()))?,
            )
            .join(name),
            _ => return Err(format!("{path}: not a file")),
        },
    };
    if real.starts_with(&root) {
        Ok(real)
    } else {
        Err(format!("{path}: outside the project"))
    }
}

/// Strip Windows' `\\?\` prefix so paths compare with the root's.
fn dunce(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

fn no_window(command: &mut StdCommand) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Run a program to completion with [`PROCESS_TIME`], collecting output.
pub fn run(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    cwd: &Path,
) -> Result<ProcessOutput, String> {
    let mut command = StdCommand::new(program);
    command
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut command);
    let mut child = command
        .spawn()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let collect = |stream: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(stream) = stream {
                let _ = stream.take(OUTPUT_LIMIT as u64).read_to_end(&mut out);
            }
            String::from_utf8_lossy(&out).into_owned()
        })
    };
    let stdout = collect(child.stdout.take().map(|s| Box::new(s) as _));
    let stderr = collect(child.stderr.take().map(|s| Box::new(s) as _));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(-1),
            Ok(None) if started.elapsed() > PROCESS_TIME => {
                let _ = child.kill();
                let _ = child.wait();
                break -1;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.to_string()),
        }
    };
    Ok(ProcessOutput {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Download with the system's `curl` (Windows 10+, macOS and Linux ship
/// it). Redirects are followed only with access to any host, so an
/// approved host cannot bounce the request elsewhere.
pub fn download(url: &str, follow_redirects: bool) -> Result<Vec<u8>, String> {
    let curl = which::which("curl").map_err(|_| "curl was not found on PATH".to_string())?;
    let mut command = StdCommand::new(curl);
    command.args([
        "-sS",
        "--fail",
        "--proto",
        "=https,http",
        "--max-time",
        &PROCESS_TIME.as_secs().to_string(),
        "--max-filesize",
        &FILE_LIMIT.to_string(),
    ]);
    if follow_redirects {
        command.args(["-L", "--proto-redir", "=https"]);
    }
    command
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut command);
    let output = command.output().map_err(|e| format!("curl: {e}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "{url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.txt"), "a").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "s").unwrap();
        assert!(inside(&root, "src/a.txt").is_ok());
        assert!(inside(&root, "./src/../src/a.txt").is_ok());
        assert!(inside(&root, "new.txt").is_ok());
        assert!(inside(&root, "../secret.txt").is_err());
        assert!(inside(&root, "src/../../secret.txt").is_err());
        let outside = dir.path().join("secret.txt");
        assert!(inside(&root, &outside.to_string_lossy()).is_err());
        assert!(inside(&root, "missing/dir/file.txt").is_err());
    }
}
