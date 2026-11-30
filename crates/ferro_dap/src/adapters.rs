//! Debug adapters FerroIDE knows: how to find and start each one, and how
//! to install it.
//!
//! An adapter is looked up in its folder under FerroIDE's data directory
//! first (`<data>/debuggers/<id>/…`, where Install Debugger puts it), then
//! on `PATH`. A user override (`[debugger.adapters.<id>] command / args`
//! in `settings.toml`) replaces the command. Adapters that listen on a
//! socket get `{port}` in their arguments replaced by a free port.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context as _, Result, bail};
use ferro_languages::manifest::LanguageServerManifest;
use ferro_lsp::install::{self, InstallPlan};

/// How the client talks to the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connect {
    /// DAP over the adapter's standard input and output.
    Stdio,
    /// The adapter listens on `127.0.0.1:{port}`.
    Tcp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub command: &'static str,
    pub args: &'static [&'static str],
    pub connect: Connect,
    /// The `adapterID` sent in `initialize` and the `type` of launch
    /// configurations.
    pub dap_type: &'static str,
    /// Install sources, as in a Language Pack's `[debugger] install`.
    pub install: &'static [(&'static str, &'static str)],
}

/// Every adapter FerroIDE can start. `java-debug` is listed so a
/// configuration naming it gets a clear explanation.
pub const ADAPTERS: &[AdapterInfo] = &[
    AdapterInfo {
        id: "debugpy",
        name: "debugpy",
        // The interpreter is resolved separately (see `resolve`).
        command: "python",
        args: &["-m", "debugpy.adapter"],
        connect: Connect::Stdio,
        dap_type: "python",
        install: &[("pypi", "debugpy")],
    },
    AdapterInfo {
        id: "codelldb",
        name: "CodeLLDB",
        command: "codelldb",
        args: &["--port", "{port}"],
        connect: Connect::Tcp,
        dap_type: "lldb",
        install: &[("github", "vadimcn/codelldb")],
    },
    AdapterInfo {
        id: "lldb-dap",
        name: "lldb-dap",
        command: "lldb-dap",
        args: &[],
        connect: Connect::Stdio,
        dap_type: "lldb-dap",
        install: &[("github", "llvm/llvm-project")],
    },
    AdapterInfo {
        id: "gdb",
        name: "GDB",
        command: "gdb",
        args: &["--interpreter=dap", "--quiet"],
        connect: Connect::Stdio,
        dap_type: "gdb",
        install: &[],
    },
    AdapterInfo {
        id: "js-debug",
        name: "JavaScript Debugger (js-debug)",
        command: "node",
        args: &["{js-debug}", "{port}", "127.0.0.1"],
        connect: Connect::Tcp,
        dap_type: "pwa-node",
        install: &[("github", "microsoft/vscode-js-debug")],
    },
    AdapterInfo {
        id: "delve",
        name: "Delve",
        command: "dlv",
        args: &["dap", "--listen", "127.0.0.1:{port}"],
        connect: Connect::Tcp,
        dap_type: "go",
        install: &[("go", "github.com/go-delve/delve/cmd/dlv@latest")],
    },
    AdapterInfo {
        id: "netcoredbg",
        name: "netcoredbg",
        command: "netcoredbg",
        args: &["--interpreter=vscode"],
        connect: Connect::Stdio,
        dap_type: "coreclr",
        install: &[("github", "Samsung/netcoredbg")],
    },
    AdapterInfo {
        id: "java-debug",
        name: "Java Debug Server",
        command: "java",
        args: &[],
        connect: Connect::Tcp,
        dap_type: "java",
        install: &[("github", "microsoft/java-debug")],
    },
];

pub fn info(id: &str) -> Option<&'static AdapterInfo> {
    let id = match id {
        // Common aliases from other editors.
        "lldb" => "codelldb",
        "lldb-vscode" => "lldb-dap",
        "python" | "debugpy-adapter" => "debugpy",
        "pwa-node" | "node" | "js" => "js-debug",
        "go" | "dlv" => "delve",
        "coreclr" => "netcoredbg",
        "java" => "java-debug",
        other => other,
    };
    ADAPTERS.iter().find(|a| a.id == id)
}

/// A user-defined adapter (`[debugger.adapters.<id>]` with a command).
pub const CUSTOM: AdapterInfo = AdapterInfo {
    id: "custom",
    name: "Custom debug adapter",
    command: "",
    args: &[],
    connect: Connect::Stdio,
    dap_type: "custom",
    install: &[],
};

/// Native adapters in order of preference.
pub const NATIVE: &[&str] = &["codelldb", "lldb-dap", "gdb"];

/// A user's replacement command for an adapter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterOverride {
    pub command: String,
    pub args: Vec<String>,
}

/// A resolved adapter, ready to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterCommand {
    pub adapter: &'static AdapterInfo,
    pub program: PathBuf,
    /// May contain `{port}` for [`Connect::Tcp`].
    pub args: Vec<String>,
    pub connect: Connect,
}

/// What resolution needs besides the adapter id.
#[derive(Debug, Clone, Default)]
pub struct ResolveContext<'a> {
    /// `<data>/debuggers`.
    pub install_dir: Option<&'a Path>,
    pub overrides: Option<&'a HashMap<String, AdapterOverride>>,
    /// The Python interpreter of the configuration (debugpy runs in it
    /// when it has debugpy installed).
    pub python: Option<&'a str>,
}

fn executable_names(command: &str) -> Vec<String> {
    if cfg!(windows) && Path::new(command).extension().is_none() {
        vec![
            format!("{command}.exe"),
            format!("{command}.cmd"),
            format!("{command}.bat"),
            command.to_string(),
        ]
    } else {
        vec![command.to_string()]
    }
}

/// Folders an installed adapter keeps its executable in.
fn candidate_dirs(dir: &Path) -> Vec<PathBuf> {
    vec![
        dir.join("bin"),
        // CodeLLDB's VSIX layout.
        dir.join("extension").join("adapter"),
        dir.join("adapter"),
        // netcoredbg's archive layout.
        dir.join("netcoredbg"),
        dir.join("venv")
            .join(if cfg!(windows) { "Scripts" } else { "bin" }),
        dir.to_path_buf(),
    ]
}

/// Find `command` in the adapter's install folder, then on `PATH` (and
/// Go's `~/go/bin` for Delve).
pub fn find_command(command: &str, id: &str, install_dir: Option<&Path>) -> Option<PathBuf> {
    let path = Path::new(command);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    if let Some(dir) = install_dir {
        for dir in candidate_dirs(&dir.join(id)) {
            for name in executable_names(command) {
                let candidate = dir.join(&name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Ok(found) = which::which(command) {
        return Some(found);
    }
    if id == "delve"
        && let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
    {
        let bin = PathBuf::from(home).join("go").join("bin");
        for name in executable_names(command) {
            if bin.join(&name).is_file() {
                return Some(bin.join(name));
            }
        }
    }
    None
}

/// Whether `python` can import debugpy.
pub fn has_debugpy(python: &Path) -> bool {
    let mut command = Command::new(python);
    command
        .args(["-c", "import debugpy"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut command);
    command.status().is_ok_and(|s| s.success())
}

/// Do not flash a console window for helper processes on Windows.
pub fn no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// js-debug's DAP server script inside its install folder.
fn js_debug_server(install_dir: Option<&Path>) -> Option<PathBuf> {
    let base = install_dir?.join("js-debug");
    // The release archive unpacks to `js-debug/src/dapDebugServer.js`.
    [
        base.join("js-debug").join("src").join("dapDebugServer.js"),
        base.join("src").join("dapDebugServer.js"),
        base.join("dapDebugServer.js"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// How to start adapter `id`, or why it cannot be started.
pub fn resolve(id: &str, cx: &ResolveContext) -> Result<AdapterCommand> {
    let custom = cx
        .overrides
        .and_then(|o| o.get(id).or_else(|| info(id).and_then(|a| o.get(a.id))))
        .filter(|c| !c.command.trim().is_empty());
    let Some(adapter) = info(id).or(custom.map(|_| &CUSTOM)) else {
        bail!("unknown debug adapter `{id}`");
    };
    if let Some(custom) = custom {
        let program = find_command(&custom.command, id, cx.install_dir)
            .unwrap_or_else(|| PathBuf::from(&custom.command));
        return Ok(AdapterCommand {
            adapter,
            program,
            args: custom.args.clone(),
            connect: if custom.args.iter().any(|a| a.contains("{port}")) {
                Connect::Tcp
            } else {
                Connect::Stdio
            },
        });
    }
    let args: Vec<String> = adapter.args.iter().map(|a| a.to_string()).collect();
    let command = |program: PathBuf, args: Vec<String>| AdapterCommand {
        adapter,
        program,
        args,
        connect: adapter.connect,
    };
    match adapter.id {
        "debugpy" => {
            // The configuration's interpreter, FerroIDE's own install, then
            // the interpreter on PATH.
            let mut candidates: Vec<PathBuf> = Vec::new();
            if let Some(python) = cx.python.filter(|p| !p.trim().is_empty()) {
                let unquoted = python.trim().trim_matches('"').trim_matches('\'');
                if let Some(found) = find_command(unquoted, "debugpy", None) {
                    candidates.push(found);
                }
            }
            if let Some(dir) = cx.install_dir {
                let venv = dir.join("debugpy").join("venv");
                candidates.push(if cfg!(windows) {
                    venv.join("Scripts").join("python.exe")
                } else {
                    venv.join("bin").join("python")
                });
            }
            for name in ["python3", "python"] {
                if let Ok(found) = which::which(name) {
                    candidates.push(found);
                }
            }
            match candidates
                .into_iter()
                .find(|p| p.is_file() && has_debugpy(p))
            {
                Some(python) => Ok(command(python, args)),
                None => bail!(
                    "debugpy is not installed: use Run ▸ Install Debugger, or `pip install debugpy` in the project's interpreter"
                ),
            }
        }
        "js-debug" => {
            let Some(server) = js_debug_server(cx.install_dir) else {
                bail!(
                    "js-debug is not installed: download js-dap-<version>.tar.gz from https://github.com/microsoft/vscode-js-debug/releases and unpack it into {}",
                    cx.install_dir
                        .map(|d| d.join("js-debug").display().to_string())
                        .unwrap_or_else(|| "the debuggers folder".into())
                );
            };
            let Some(node) = find_command("node", "js-debug", cx.install_dir) else {
                bail!("js-debug needs Node.js on PATH");
            };
            let args = args
                .into_iter()
                .map(|a| {
                    if a == "{js-debug}" {
                        server.to_string_lossy().into_owned()
                    } else {
                        a
                    }
                })
                .collect();
            Ok(command(node, args))
        }
        "java-debug" => bail!(
            "Java debugging runs inside the Java language server (jdtls with the java-debug plugin), which FerroIDE does not start yet; attach with another adapter, or debug from a JDWP-capable tool"
        ),
        _ => match find_command(adapter.command, adapter.id, cx.install_dir) {
            Some(program) => Ok(command(program, args)),
            // lldb-dap was called lldb-vscode before LLVM 18.
            None if adapter.id == "lldb-dap" => {
                match find_command("lldb-vscode", adapter.id, cx.install_dir) {
                    Some(program) => Ok(command(program, args)),
                    None => bail!(not_installed(adapter, cx.install_dir)),
                }
            }
            None => bail!(not_installed(adapter, cx.install_dir)),
        },
    }
}

fn not_installed(adapter: &AdapterInfo, install_dir: Option<&Path>) -> String {
    let hint = match install_plan(adapter, install_dir.unwrap_or(Path::new("debuggers"))) {
        InstallPlan::Steps(_) => "use Run ▸ Install Debugger".to_string(),
        InstallPlan::Manual(hint) => hint,
    };
    format!("{} is not installed: {hint}", adapter.name)
}

fn manifest(adapter: &AdapterInfo) -> LanguageServerManifest {
    LanguageServerManifest {
        id: adapter.id.into(),
        command: adapter.command.into(),
        args: Vec::new(),
        install: adapter
            .install
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        features: Vec::new(),
    }
}

/// How to install `adapter` into `<install_dir>/<id>`.
pub fn install_plan(adapter: &AdapterInfo, install_dir: &Path) -> InstallPlan {
    if adapter.install.is_empty() {
        return InstallPlan::Manual(format!(
            "install {} with your system's package manager and put it on PATH",
            adapter.command
        ));
    }
    install::plan(&manifest(adapter), install_dir)
}

/// Install `adapter`; blocking.
pub fn install_adapter(adapter: &AdapterInfo, install_dir: &Path) -> Result<()> {
    install::install(&manifest(adapter), install_dir)
        .with_context(|| format!("cannot install {}", adapter.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_and_unknown_adapters() {
        assert_eq!(info("lldb").unwrap().id, "codelldb");
        assert_eq!(info("pwa-node").unwrap().id, "js-debug");
        assert_eq!(info("dlv").unwrap().connect, Connect::Tcp);
        assert!(info("nope").is_none());
        assert!(resolve("nope", &ResolveContext::default()).is_err());
    }

    #[test]
    fn installed_adapters_are_found_before_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("netcoredbg").join("netcoredbg");
        std::fs::create_dir_all(&bin).unwrap();
        let name = if cfg!(windows) {
            "netcoredbg.exe"
        } else {
            "netcoredbg"
        };
        std::fs::write(bin.join(name), "").unwrap();
        let cx = ResolveContext {
            install_dir: Some(dir.path()),
            ..Default::default()
        };
        let found = resolve("netcoredbg", &cx).unwrap();
        assert_eq!(found.program, bin.join(name));
        assert_eq!(found.args, ["--interpreter=vscode"]);
        assert_eq!(found.connect, Connect::Stdio);
    }

    #[test]
    fn overrides_replace_the_command() {
        let overrides = HashMap::from([(
            "delve".to_string(),
            AdapterOverride {
                command: "my-dlv".into(),
                args: vec!["dap".into(), "-l".into(), "127.0.0.1:{port}".into()],
            },
        )]);
        let cx = ResolveContext {
            overrides: Some(&overrides),
            ..Default::default()
        };
        let found = resolve("dlv", &cx).unwrap();
        assert_eq!(found.program, PathBuf::from("my-dlv"));
        assert_eq!(found.connect, Connect::Tcp);
        // An adapter FerroIDE does not know, defined by the user.
        let overrides = HashMap::from([(
            "mine".to_string(),
            AdapterOverride {
                command: "my-adapter".into(),
                args: Vec::new(),
            },
        )]);
        let cx = ResolveContext {
            overrides: Some(&overrides),
            ..Default::default()
        };
        assert_eq!(resolve("mine", &cx).unwrap().adapter.id, "custom");
    }

    #[test]
    fn missing_adapters_explain_how_to_install() {
        let dir = tempfile::tempdir().unwrap();
        let cx = ResolveContext {
            install_dir: Some(dir.path()),
            ..Default::default()
        };
        let err = resolve("js-debug", &cx).unwrap_err().to_string();
        assert!(err.contains("vscode-js-debug/releases"), "{err}");
        let err = resolve("java-debug", &cx).unwrap_err().to_string();
        assert!(err.contains("jdtls"), "{err}");
        assert!(matches!(
            install_plan(info("debugpy").unwrap(), dir.path()),
            InstallPlan::Steps(steps) if steps.len() == 2
        ));
    }
}
