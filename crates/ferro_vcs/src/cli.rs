//! Running the `git` executable: writing and network operations.
//!
//! Every command runs with the user's configuration (credential helpers,
//! ssh-agent, hooks) but never waits for input: stdin is null,
//! `GIT_TERMINAL_PROMPT=0` turns username/password prompts into errors and
//! `GIT_EDITOR=true` accepts any message an operation would open an editor
//! for. On Windows no console window is opened. Messages are forced to
//! English (`LC_ALL=C`) so outcomes can be recognised.

use std::{
    ffi::{OsStr, OsString},
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use anyhow::{Result, anyhow};
use ferro_services::{VcsEvent, VcsOperation};

/// How to run git in one working tree.
#[derive(Debug, Clone)]
pub(crate) struct Git {
    pub exe: PathBuf,
    pub workdir: PathBuf,
}

/// What a finished command printed.
#[derive(Debug, Default)]
pub(crate) struct Finished {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Finished {
    /// Both streams, for recognising outcomes ("CONFLICT", "up to date").
    pub fn text(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// A `Command` for `git` that never prompts and never opens a window.
pub(crate) fn command(exe: &Path, dir: Option<&Path>) -> Command {
    let mut cmd = Command::new(exe);
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    cmd.args(["-c", "core.quotepath=false", "-c", "color.ui=never"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        // Paths are paths, not globs (`GIT_LITERAL_PATHSPECS` would also
        // disable the `:/` magic `git stash -u` relies on).
        .env("GIT_NOGLOB_PATHSPECS", "1")
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);
    cmd
}

#[cfg(windows)]
fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_cmd: &mut Command) {}

impl Git {
    pub fn cmd<I, S>(&self, args: I) -> Command
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = command(&self.exe, Some(&self.workdir));
        cmd.args(args);
        cmd
    }

    /// Run and fail with git's message when it exits unsuccessfully.
    pub fn run<I, S>(&self, args: I) -> Result<Finished>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.cmd(args);
        let out = output(&mut cmd)?;
        if out.success {
            Ok(out)
        } else {
            Err(failure(&cmd, &out))
        }
    }

    /// Run and return what happened, also on failure.
    pub fn try_run<I, S>(&self, args: I) -> Result<Finished>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        output(&mut self.cmd(args))
    }

    /// `git <args>` with extra environment variables, failing on error.
    pub fn run_env<I, S>(&self, args: I, env: &[(&str, &OsStr)]) -> Result<Finished>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut cmd = self.cmd(args);
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = output(&mut cmd)?;
        if out.success {
            Ok(out)
        } else {
            Err(failure(&cmd, &out))
        }
    }

    /// Feed `input` on stdin (`hash-object --stdin`).
    pub fn run_with_input<I, S>(&self, args: I, input: &[u8]) -> Result<Finished>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        use std::io::Write as _;
        let mut cmd = self.cmd(args);
        cmd.stdin(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| anyhow!("cannot run {}: {e}", self.exe.display()))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let input = input.to_vec();
        let writer = std::thread::spawn(move || stdin.write_all(&input));
        let out = child.wait_with_output()?;
        let _ = writer.join();
        let out = finished(out);
        if out.success {
            Ok(out)
        } else {
            Err(failure(&cmd, &out))
        }
    }

    /// Run a long operation with `--progress`, reporting progress lines
    /// from stderr as [`VcsEvent::Progress`]. Returns what happened, also on
    /// failure (callers decide whether a failure is a conflict).
    pub fn run_progress<I, S>(
        &self,
        args: I,
        operation: VcsOperation,
        report: &dyn Fn(VcsEvent),
    ) -> Result<Finished>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        run_progress(self.cmd(args), &self.exe, operation, report)
    }
}

pub(crate) fn run_progress(
    mut cmd: Command,
    exe: &Path,
    operation: VcsOperation,
    report: &dyn Fn(VcsEvent),
) -> Result<Finished> {
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow!("cannot run {}: {e}", exe.display()))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut s = Vec::new();
        let _ = stdout.read_to_end(&mut s);
        s
    });
    let mut stderr = child.stderr.take().expect("piped stderr");
    let mut kept = Vec::<u8>::new();
    let mut line = Vec::<u8>::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = match stderr.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if b == b'\r' || b == b'\n' {
                if !line.is_empty() {
                    let text = String::from_utf8_lossy(&line).into_owned();
                    if let Some((message, fraction)) = parse_progress(&text) {
                        report(VcsEvent::Progress {
                            operation,
                            message,
                            fraction,
                            done: false,
                        });
                    } else {
                        kept.extend_from_slice(&line);
                        kept.push(b'\n');
                    }
                    line.clear();
                }
            } else {
                line.push(b);
            }
        }
    }
    if !line.is_empty() {
        kept.extend_from_slice(&line);
    }
    let status = child.wait()?;
    let stdout = reader.join().unwrap_or_default();
    report(VcsEvent::Progress {
        operation,
        message: String::new(),
        fraction: Some(1.0),
        done: true,
    });
    let out = Finished {
        success: status.success(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&kept).into_owned(),
    };
    Ok(out)
}

/// `Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s` →
/// (`Receiving objects`, 0.45). Lines without a percentage are not
/// progress.
pub(crate) fn parse_progress(line: &str) -> Option<(String, Option<f32>)> {
    let line = line.trim();
    let body = line.strip_prefix("remote:").map(str::trim).unwrap_or(line);
    let (label, rest) = body.split_once(':')?;
    let rest = rest.trim_start();
    let pct_end = rest.find('%')?;
    let pct: f32 = rest[..pct_end].trim().parse().ok()?;
    if label.is_empty() || label.len() > 60 {
        return None;
    }
    Some((
        label.trim().to_string(),
        Some((pct / 100.0).clamp(0.0, 1.0)),
    ))
}

fn finished(out: Output) -> Finished {
    Finished {
        success: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

pub(crate) fn output(cmd: &mut Command) -> Result<Finished> {
    let out = cmd
        .output()
        .map_err(|e| anyhow!("cannot run {}: {e}", Path::new(cmd.get_program()).display()))?;
    Ok(finished(out))
}

/// The error for a failed command: git's own message, trimmed to its
/// meaningful lines, with authentication failures explained.
pub(crate) fn failure(cmd: &Command, out: &Finished) -> anyhow::Error {
    let args: Vec<OsString> = cmd.get_args().map(OsStr::to_os_string).collect();
    // Skip the `-c x=y` pairs we always pass.
    let mut shown = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "-c" {
            it.next();
            continue;
        }
        shown.push(a.to_string_lossy().into_owned());
    }
    let sub = shown.first().cloned().unwrap_or_default();
    anyhow!("{}", message(&sub, out))
}

pub(crate) fn message(sub: &str, out: &Finished) -> String {
    let text = if out.stderr.trim().is_empty() {
        &out.stdout
    } else {
        &out.stderr
    };
    if is_auth_failure(text) {
        return format!(
            "git {sub}: authentication failed. Configure a credential helper or ssh-agent \
             (the IDE does not ask for passwords).\n{}",
            meaningful(text)
        );
    }
    let msg = meaningful(text);
    if msg.is_empty() {
        format!("git {sub} failed")
    } else {
        msg
    }
}

pub(crate) fn is_auth_failure(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "authentication failed",
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "permission denied (publickey",
        "host key verification failed",
        "invalid username or password",
    ]
    .iter()
    .any(|p| t.contains(p))
}

/// The first meaningful lines of git's output: no hints, no progress, no
/// `fatal:`/`error:` prefixes, at most six lines.
pub(crate) fn meaningful(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("hint:"))
        .filter(|l| parse_progress(l).is_none())
        .map(|l| {
            l.strip_prefix("fatal: ")
                .or_else(|| l.strip_prefix("error: "))
                .unwrap_or(l)
        })
        .take(6)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_are_parsed() {
        assert_eq!(
            parse_progress("Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s"),
            Some(("Receiving objects".into(), Some(0.45)))
        );
        assert_eq!(
            parse_progress("remote: Counting objects: 100% (5/5), done."),
            Some(("Counting objects".into(), Some(1.0)))
        );
        assert_eq!(parse_progress("From ../remote"), None);
        assert_eq!(
            parse_progress("error: 50% sure"),
            Some(("error".into(), Some(0.5)))
        );
    }

    #[test]
    fn messages_drop_hints_and_prefixes() {
        let out = Finished {
            success: false,
            stdout: String::new(),
            stderr: "error: failed to push some refs to 'x'\nhint: Updates were rejected\n".into(),
        };
        assert_eq!(message("push", &out), "failed to push some refs to 'x'");
        let auth = Finished {
            stderr:
                "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
                    .into(),
            ..Default::default()
        };
        assert!(message("fetch", &auth).contains("authentication failed"));
    }
}
