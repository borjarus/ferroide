//! From a run configuration to a debug launch: the adapter, the
//! `launch` / `attach` arguments, and a build to run first.
//!
//! | Command | Adapter | Launch |
//! |---|---|---|
//! | `cargo run …` / `cargo test …` | CodeLLDB, lldb-dap or GDB | `cargo build` / `cargo test --no-run` with JSON messages finds the executable; test filters and arguments after `--` go to it |
//! | `python file` / `python -m module` / `pytest` | debugpy | `program` or `module`, the interpreter as `python` |
//! | `go run pkg` / `go test -run P pkg` | Delve | `mode: debug` / `mode: test` with `-test.run` |
//! | `node file` / `npx …` / `npm run …` | js-debug (`pwa-node`) | `program`, or `runtimeExecutable` + `runtimeArgs` |
//! | `dotnet run --project x` | netcoredbg | `dotnet build` finds the assembly |
//! | any other program | CodeLLDB, lldb-dap or GDB | the program itself |
//!
//! A configuration's [`DebugSettings`](ferro_services::DebugSettings) can
//! name the adapter, switch to `attach`, and merge a JSON object over the
//! arguments (as a VS Code `launch.json` entry would).

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use ferro_services::RunConfiguration;
use ferro_tasks::{command, exec};
use serde_json::{Map, Value, json};

/// Picks a native adapter (CodeLLDB, lldb-dap or GDB) at start time.
pub const NATIVE: &str = "native";

/// A build that must finish before the adapter starts; it finds the
/// program to debug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Build {
    /// `cargo <args>` printing JSON messages; the executable artifact
    /// becomes `program`. `tests` picks test executables.
    Cargo {
        args: Vec<String>,
        tests: bool,
        cwd: PathBuf,
    },
    /// `dotnet build <args>`; the built assembly becomes `program`.
    Dotnet { args: Vec<String>, cwd: PathBuf },
}

impl Build {
    pub fn display(&self) -> String {
        match self {
            Build::Cargo { args, .. } => format!("cargo {}", command::join(args)),
            Build::Dotnet { args, .. } => format!("dotnet {}", command::join(args)),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LaunchPlan {
    /// An adapter id, or [`NATIVE`].
    pub adapter: String,
    /// `launch` or `attach`.
    pub request: &'static str,
    pub arguments: Value,
    pub build: Option<Build>,
    /// The interpreter for debugpy.
    pub python: Option<String>,
    /// What the console shows as being launched.
    pub display: String,
}

/// Plan debugging `config` in a project rooted at `root`.
pub fn plan(
    config: &RunConfiguration,
    root: &Path,
    extra_env: &[(String, String)],
) -> Result<LaunchPlan> {
    if config.is_compound() {
        bail!("compound configurations cannot be debugged; debug one of its members");
    }
    let cwd = exec::working_directory(config, root);
    let env = exec::environment(config, root, extra_env)?;
    let line = config.command_line();
    let words = command::split(&line);
    let settings = &config.debug;
    let stem = words
        .first()
        .map(|w| command::program_stem(w))
        .unwrap_or_default();
    let adapter = if settings.adapter.trim().is_empty() {
        default_adapter(&config.kind, &stem)
    } else {
        settings.adapter.trim().to_string()
    };

    let mut base = Map::new();
    base.insert("name".into(), json!(config.name));
    base.insert("cwd".into(), json!(cwd.to_string_lossy()));
    let env_object: Map<String, Value> = env
        .iter()
        .filter(|(k, _)| !is_forced_color(k, config))
        .map(|(k, v)| (k.clone(), json!(v)))
        .collect();
    if !env_object.is_empty() {
        base.insert("env".into(), Value::Object(env_object));
    }

    let mut plan = if settings.attach {
        LaunchPlan {
            adapter: adapter.clone(),
            request: "attach",
            arguments: Value::Object(base),
            build: None,
            python: None,
            display: format!("Attaching to {}", config.name),
        }
    } else {
        if words.is_empty() {
            bail!("{} has no command", config.name);
        }
        if !cwd.is_dir() {
            bail!("working directory {} does not exist", cwd.display());
        }
        match adapter.as_str() {
            "debugpy" | "python" => python(&words, &stem, base, &cwd)?,
            "delve" | "go" | "dlv" => go(&words, base, &cwd)?,
            "js-debug" | "pwa-node" | "node" => javascript(&words, &stem, base, &cwd),
            "netcoredbg" | "coreclr" => dotnet(&words, base, &cwd)?,
            "java-debug" | "java" => bail!(
                "Java debugging needs the java-debug plugin inside jdtls, which FerroIDE does not start yet"
            ),
            _ if stem == "cargo" => cargo(&words, adapter.clone(), base, &cwd)?,
            NATIVE | "codelldb" | "lldb" | "lldb-dap" | "lldb-vscode" | "gdb" => {
                native(&words, adapter.clone(), base, &cwd, root, &env)?
            }
            // A user-defined adapter: the command's first word is the
            // program, the rest its arguments.
            _ => {
                base.insert("program".into(), json!(absolute(&words[0], &cwd)));
                base.insert("args".into(), json!(words[1..]));
                launch(&adapter, base, command::join(&words))
            }
        }
    };
    if plan.adapter.is_empty() {
        plan.adapter = adapter;
    }
    if let Some(extra) = parse_arguments(&settings.arguments)? {
        merge(&mut plan.arguments, extra);
    }
    Ok(plan)
}

/// The adapter for a configuration kind or program.
pub fn default_adapter(kind: &str, stem: &str) -> String {
    let by = |s: &str| -> Option<&'static str> {
        Some(match s {
            "python" | "python3" | "py" | "pytest" | "pip" | "uv" | "poetry" => "debugpy",
            "node" | "npm" | "npx" | "pnpm" | "yarn" | "tsx" | "ts-node" | "jest" | "vitest"
            | "javascript" | "typescript" => "js-debug",
            "go" => "delve",
            "dotnet" => "netcoredbg",
            "mvn" | "mvnw" | "gradle" | "gradlew" | "java" | "maven" | "kotlin" => "java-debug",
            "cargo" | "rust" | "cmake" | "make" | "c" | "cpp" => NATIVE,
            _ => return None,
        })
    };
    by(&kind.to_ascii_lowercase())
        .or_else(|| by(&stem.to_ascii_lowercase()))
        .or_else(|| stem.starts_with("python").then_some("debugpy"))
        .unwrap_or(NATIVE)
        .to_string()
}

fn is_forced_color(key: &str, config: &RunConfiguration) -> bool {
    // Colours are forced for the Run console; the debug console shows
    // plain text, so keep them only when the configuration sets them.
    const FORCED: &[&str] = &[
        "CARGO_TERM_COLOR",
        "FORCE_COLOR",
        "CLICOLOR_FORCE",
        "PY_COLORS",
    ];
    FORCED.iter().any(|f| f.eq_ignore_ascii_case(key))
        && !config
            .environment
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(key))
}

/// `settings.arguments` as a JSON object.
pub fn parse_arguments(text: &str) -> Result<Option<Value>> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value: Value =
        serde_json::from_str(text).context("the debug arguments are not valid JSON")?;
    if !value.is_object() {
        bail!("the debug arguments must be a JSON object");
    }
    Ok(Some(value))
}

/// Merge `extra` over `target`, recursively for objects.
pub fn merge(target: &mut Value, extra: Value) {
    match (target, extra) {
        (Value::Object(target), Value::Object(extra)) => {
            for (k, v) in extra {
                match target.get_mut(&k) {
                    Some(existing) if existing.is_object() && v.is_object() => merge(existing, v),
                    _ => {
                        target.insert(k, v);
                    }
                }
            }
        }
        (target, extra) => *target = extra,
    }
}

fn launch(adapter: &str, arguments: Map<String, Value>, display: String) -> LaunchPlan {
    LaunchPlan {
        adapter: adapter.into(),
        request: "launch",
        arguments: Value::Object(arguments),
        build: None,
        python: None,
        display,
    }
}

fn absolute(path: &str, cwd: &Path) -> String {
    let p = Path::new(path);
    if p.is_absolute() {
        path.to_string()
    } else {
        cwd.join(p).to_string_lossy().into_owned()
    }
}

// ---------------------------------------------------------------- Python

fn python(
    words: &[String],
    stem: &str,
    mut args: Map<String, Value>,
    cwd: &Path,
) -> Result<LaunchPlan> {
    let (interpreter, rest): (Option<String>, &[String]) = if stem == "pytest" {
        args.insert("module".into(), json!("pytest"));
        (None, &words[1..])
    } else if words.get(1).map(String::as_str) == Some("-m") {
        let Some(module) = words.get(2) else {
            bail!("`-m` needs a module name");
        };
        args.insert("module".into(), json!(module));
        (Some(words[0].clone()), &words[3..])
    } else {
        // Interpreter options before the script are passed through.
        let mut ix = 1;
        while ix < words.len() && words[ix].starts_with('-') {
            // `-X dev`, `-W error`: options with a separate value.
            if matches!(words[ix].as_str(), "-X" | "-W") {
                ix += 1;
            }
            ix += 1;
        }
        if ix >= words.len() {
            bail!("no Python script to debug in `{}`", command::join(words));
        }
        if ix > 1 {
            args.insert("pythonArgs".into(), json!(words[1..ix]));
        }
        args.insert("program".into(), json!(absolute(&words[ix], cwd)));
        (Some(words[0].clone()), &words[ix + 1..])
    };
    args.insert("args".into(), json!(rest));
    args.insert("type".into(), json!("python"));
    args.insert("console".into(), json!("internalConsole"));
    args.insert("redirectOutput".into(), json!(true));
    args.insert("justMyCode".into(), json!(true));
    args.insert("showReturnValue".into(), json!(true));
    if let Some(python) = &interpreter {
        let resolved = which::which(python)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| absolute(python, cwd));
        args.insert("python".into(), json!(resolved));
    }
    let mut plan = launch("debugpy", args, command::join(words));
    plan.python = interpreter;
    Ok(plan)
}

// ---------------------------------------------------------------- Go

fn go(words: &[String], mut args: Map<String, Value>, cwd: &Path) -> Result<LaunchPlan> {
    let sub = words.get(1).map(String::as_str).unwrap_or_default();
    let (mode, rest) = match sub {
        "run" => ("debug", &words[2..]),
        "test" => ("test", &words[2..]),
        _ if command::program_stem(&words[0]) == "go" => {
            bail!("only `go run` and `go test` can be debugged")
        }
        // A built binary.
        _ => ("exec", &words[1..]),
    };
    let mut build_flags: Vec<String> = Vec::new();
    let mut program: Option<String> = None;
    let mut program_args: Vec<String> = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let word = &rest[i];
        if program.is_some() {
            program_args.push(word.clone());
        } else if mode == "test" && (word == "-run" || word == "-bench" || word == "-count") {
            let value = rest.get(i + 1).cloned().unwrap_or_default();
            program_args.push(format!("-test.{}", &word[1..]));
            program_args.push(value);
            i += 1;
        } else if mode == "test" && word == "-v" {
            program_args.push("-test.v".into());
        } else if word == "-tags" || word == "-ldflags" || word == "-gcflags" {
            build_flags.push(word.clone());
            if let Some(value) = rest.get(i + 1) {
                build_flags.push(value.clone());
            }
            i += 1;
        } else if word.starts_with('-') {
            build_flags.push(word.clone());
        } else {
            program = Some(word.clone());
        }
        i += 1;
    }
    if mode == "exec" {
        program = Some(words[0].clone());
        program_args = rest.to_vec();
    }
    let program = program.unwrap_or_else(|| ".".into());
    args.insert("type".into(), json!("go"));
    args.insert("mode".into(), json!(mode));
    args.insert("program".into(), json!(absolute(&program, cwd)));
    args.insert("args".into(), json!(program_args));
    if !build_flags.is_empty() {
        args.insert("buildFlags".into(), json!(command::join(&build_flags)));
    }
    Ok(launch("delve", args, command::join(words)))
}

// ---------------------------------------------------------------- JavaScript

fn javascript(
    words: &[String],
    stem: &str,
    mut args: Map<String, Value>,
    cwd: &Path,
) -> LaunchPlan {
    args.insert("type".into(), json!("pwa-node"));
    args.insert("console".into(), json!("internalConsole"));
    args.insert("outputCapture".into(), json!("std"));
    if stem == "node" {
        // Node options (some take a value), the script, then its arguments.
        let mut options: Vec<String> = Vec::new();
        let mut j = 1;
        while j < words.len() && words[j].starts_with('-') {
            options.push(words[j].clone());
            if matches!(
                words[j].as_str(),
                "--test-name-pattern" | "--require" | "-r" | "--import"
            ) && let Some(value) = words.get(j + 1)
            {
                options.push(value.clone());
                j += 1;
            }
            j += 1;
        }
        if j < words.len() {
            args.insert("program".into(), json!(absolute(&words[j], cwd)));
            args.insert("args".into(), json!(words[j + 1..]));
        }
        if !options.is_empty() {
            args.insert("runtimeArgs".into(), json!(options));
        }
    } else {
        args.insert("runtimeExecutable".into(), json!(words[0]));
        args.insert("runtimeArgs".into(), json!(words[1..]));
    }
    launch("js-debug", args, command::join(words))
}

// ---------------------------------------------------------------- .NET

fn dotnet(words: &[String], mut args: Map<String, Value>, cwd: &Path) -> Result<LaunchPlan> {
    let sub = words.get(1).map(String::as_str).unwrap_or_default();
    if command::program_stem(&words[0]) != "dotnet" {
        // An apphost executable or a .dll.
        args.insert("type".into(), json!("coreclr"));
        args.insert("program".into(), json!(absolute(&words[0], cwd)));
        args.insert("args".into(), json!(words[1..]));
        return Ok(launch("netcoredbg", args, command::join(words)));
    }
    if sub != "run" {
        bail!("only `dotnet run` can be debugged (tests: attach to the test host)");
    }
    let (before, after) = split_dashdash(&words[2..]);
    let mut build: Vec<String> = vec!["build".into()];
    let mut i = 0;
    while i < before.len() {
        let w = &before[i];
        if w == "--project" || w == "-p" {
            if let Some(value) = before.get(i + 1) {
                build.push(value.clone());
            }
            i += 2;
            continue;
        }
        if matches!(
            w.as_str(),
            "-c" | "--configuration" | "-f" | "--framework" | "-r" | "--runtime"
        ) {
            build.push(w.clone());
            if let Some(value) = before.get(i + 1) {
                build.push(value.clone());
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    args.insert("type".into(), json!("coreclr"));
    args.insert("args".into(), json!(after));
    args.insert("console".into(), json!("internalConsole"));
    args.insert("stopAtEntry".into(), json!(false));
    let mut plan = launch("netcoredbg", args, command::join(words));
    plan.build = Some(Build::Dotnet {
        args: build,
        cwd: cwd.to_path_buf(),
    });
    Ok(plan)
}

// ---------------------------------------------------------------- Native

fn split_dashdash(words: &[String]) -> (&[String], &[String]) {
    match words.iter().position(|w| w == "--") {
        Some(ix) => (&words[..ix], &words[ix + 1..]),
        None => (words, &[]),
    }
}

/// Cargo options that take a value.
const CARGO_VALUE_FLAGS: &[&str] = &[
    "-p",
    "--package",
    "--bin",
    "--test",
    "--example",
    "--bench",
    "-F",
    "--features",
    "--target",
    "--profile",
    "--manifest-path",
    "-j",
    "--jobs",
    "--target-dir",
    "--color",
    "--config",
    "-Z",
    "--exclude",
];

fn cargo(
    words: &[String],
    adapter: String,
    mut args: Map<String, Value>,
    cwd: &Path,
) -> Result<LaunchPlan> {
    let sub = words.get(1).map(String::as_str).unwrap_or_default();
    let tests = match sub {
        "run" | "r" => false,
        "test" | "t" | "bench" => true,
        _ => bail!("only `cargo run` and `cargo test` can be debugged"),
    };
    let (before, after) = split_dashdash(&words[2..]);
    let mut build: Vec<String> = vec![if tests { "test".into() } else { "build".into() }];
    if tests {
        build.push("--no-run".into());
    }
    build.push("--message-format=json-render-diagnostics".into());
    let mut program_args: Vec<String> = Vec::new();
    let mut i = 0;
    while i < before.len() {
        let w = &before[i];
        if CARGO_VALUE_FLAGS.contains(&w.as_str()) {
            build.push(w.clone());
            if let Some(value) = before.get(i + 1) {
                build.push(value.clone());
            }
            i += 2;
            continue;
        }
        if w.starts_with('-') {
            build.push(w.clone());
        } else if tests {
            // A test name filter goes to the test binary.
            program_args.push(w.clone());
        }
        i += 1;
    }
    program_args.extend(after.iter().cloned());
    args.insert("args".into(), json!(program_args));
    args.insert("sourceLanguages".into(), json!(["rust"]));
    let mut plan = launch(&adapter, args, command::join(words));
    plan.build = Some(Build::Cargo {
        args: build,
        tests,
        cwd: cwd.to_path_buf(),
    });
    Ok(plan)
}

fn native(
    words: &[String],
    adapter: String,
    mut args: Map<String, Value>,
    cwd: &Path,
    root: &Path,
    env: &[(String, String)],
) -> Result<LaunchPlan> {
    let path_var = env
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| std::ffi::OsString::from(v));
    let program = command::resolve_program(&words[0], cwd, root, path_var.as_deref())
        .with_context(|| format!("cannot find program `{}`", words[0]))?;
    args.insert("program".into(), json!(program.to_string_lossy()));
    args.insert("args".into(), json!(words[1..]));
    Ok(launch(&adapter, args, command::join(words)))
}

/// Read the executable from `cargo build/test --message-format=json`
/// output lines. For tests, every test executable; else the last binary.
pub fn cargo_executables(stdout: &str, tests: bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for line in stdout.lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if message.get("reason").and_then(Value::as_str) != Some("compiler-artifact") {
            continue;
        }
        let Some(executable) = message.get("executable").and_then(Value::as_str) else {
            continue;
        };
        let is_test = message
            .pointer("/profile/test")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_test == tests {
            found.push(PathBuf::from(executable));
        }
    }
    if !tests && found.len() > 1 {
        found.drain(..found.len() - 1);
    }
    found
}

/// The assembly from `dotnet build` output (`Project -> path.dll`).
pub fn dotnet_assembly(output: &str) -> Option<PathBuf> {
    output
        .lines()
        .filter_map(|line| line.split_once(" -> ").map(|(_, p)| p.trim()))
        .rfind(|p| p.to_ascii_lowercase().ends_with(".dll"))
        .map(PathBuf::from)
}

/// Shape launch arguments for the chosen adapter: lldb-dap takes the
/// environment as `["K=V"]`, CodeLLDB its output in the debug console.
pub fn adapt_arguments(adapter: &str, request: &str, arguments: &mut Value) {
    let Some(map) = arguments.as_object_mut() else {
        return;
    };
    let dap_type = crate::adapters::info(adapter).map(|a| a.dap_type);
    if let Some(dap_type) = dap_type {
        map.entry("type").or_insert(json!(dap_type));
    }
    map.entry("request").or_insert(json!(request));
    match adapter {
        "lldb-dap" => {
            if let Some(Value::Object(env)) = map.remove("env") {
                let list: Vec<String> = env
                    .into_iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or_default()))
                    .collect();
                map.insert("env".into(), json!(list));
            }
            map.remove("sourceLanguages");
        }
        "codelldb" => {
            map.entry("terminal").or_insert(json!("console"));
        }
        "gdb" => {
            map.remove("sourceLanguages");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(kind: &str, command: &str) -> RunConfiguration {
        RunConfiguration {
            id: "c".into(),
            name: "c".into(),
            kind: kind.into(),
            command: command.into(),
            ..Default::default()
        }
    }

    fn plan_of(c: &RunConfiguration) -> LaunchPlan {
        let root = std::env::temp_dir();
        plan(c, &root, &[]).unwrap()
    }

    #[test]
    fn cargo_test_builds_without_running_and_passes_filters() {
        let p = plan_of(&config(
            "cargo",
            "cargo test -p demo --lib -- tests::greets --exact",
        ));
        assert_eq!(p.adapter, NATIVE);
        let Some(Build::Cargo { args, tests, .. }) = &p.build else {
            panic!("a cargo build");
        };
        assert!(*tests);
        assert_eq!(
            args,
            &[
                "test",
                "--no-run",
                "--message-format=json-render-diagnostics",
                "-p",
                "demo",
                "--lib"
            ]
        );
        assert_eq!(p.arguments["args"], json!(["tests::greets", "--exact"]));
    }

    #[test]
    fn cargo_run_builds_the_binary() {
        let p = plan_of(&config(
            "cargo",
            "cargo run --bin app --release -- --names Ada",
        ));
        let Some(Build::Cargo { args, tests, .. }) = &p.build else {
            panic!("a cargo build");
        };
        assert!(!tests);
        assert!(args.starts_with(&["build".to_string()]));
        assert!(args.contains(&"--release".to_string()) && args.contains(&"app".to_string()));
        assert_eq!(p.arguments["args"], json!(["--names", "Ada"]));
    }

    #[test]
    fn python_scripts_modules_and_pytest() {
        let p = plan_of(&config("python", "python -X dev app/main.py --verbose"));
        assert_eq!(p.adapter, "debugpy");
        assert!(
            p.arguments["program"]
                .as_str()
                .unwrap()
                .ends_with("main.py")
        );
        assert_eq!(p.arguments["args"], json!(["--verbose"]));
        assert_eq!(p.arguments["pythonArgs"], json!(["-X", "dev"]));
        assert_eq!(p.python.as_deref(), Some("python"));

        let p = plan_of(&config(
            "pytest",
            "python -m pytest tests/test_a.py::test_b",
        ));
        assert_eq!(p.arguments["module"], "pytest");
        assert_eq!(p.arguments["args"], json!(["tests/test_a.py::test_b"]));
    }

    #[test]
    fn go_run_and_test() {
        let p = plan_of(&config("go", "go test -run '^TestX$' ./pkg"));
        assert_eq!(p.adapter, "delve");
        assert_eq!(p.arguments["mode"], "test");
        assert_eq!(p.arguments["args"], json!(["-test.run", "^TestX$"]));
        assert!(p.arguments["program"].as_str().unwrap().ends_with("pkg"));
        let p = plan_of(&config("go", "go run -tags dev ./cmd/app serve"));
        assert_eq!(p.arguments["mode"], "debug");
        assert_eq!(p.arguments["args"], json!(["serve"]));
        assert_eq!(p.arguments["buildFlags"], "-tags dev");
    }

    #[test]
    fn javascript_programs_and_runtimes() {
        let p = plan_of(&config(
            "node",
            "node --test --test-name-pattern 'adds' test/math.test.js",
        ));
        assert_eq!(p.adapter, "js-debug");
        assert_eq!(
            p.arguments["runtimeArgs"],
            json!(["--test", "--test-name-pattern", "adds"])
        );
        assert!(
            p.arguments["program"]
                .as_str()
                .unwrap()
                .ends_with("math.test.js")
        );
        let p = plan_of(&config("npm", "npx vitest run src/a.test.ts -t sums"));
        assert_eq!(p.arguments["runtimeExecutable"], "npx");
        assert_eq!(p.arguments["runtimeArgs"][0], "vitest");
    }

    #[test]
    fn dotnet_run_builds_first() {
        let p = plan_of(&config(
            "dotnet",
            "dotnet run --project app/App.csproj -- --port 5",
        ));
        assert_eq!(p.adapter, "netcoredbg");
        assert_eq!(
            p.build,
            Some(Build::Dotnet {
                args: vec!["build".into(), "app/App.csproj".into()],
                cwd: std::env::temp_dir(),
            })
        );
        assert_eq!(p.arguments["args"], json!(["--port", "5"]));
        assert!(plan(&config("dotnet", "dotnet test"), &std::env::temp_dir(), &[]).is_err());
    }

    #[test]
    fn settings_pick_the_adapter_attach_and_merge_arguments() {
        let mut c = config("python", "python app.py");
        c.debug.attach = true;
        c.debug.arguments = r#"{"connect": {"host": "127.0.0.1", "port": 5678}}"#.into();
        let p = plan_of(&c);
        assert_eq!(p.request, "attach");
        assert_eq!(p.adapter, "debugpy");
        assert_eq!(p.arguments["connect"]["port"], 5678);
        assert!(p.build.is_none());

        let mut c = config("cargo", "cargo run");
        c.debug.adapter = "gdb".into();
        c.debug.arguments =
            r#"{"env": {"A": "1"}, "stopAtBeginningOfMainSubprogram": true}"#.into();
        let p = plan_of(&c);
        assert_eq!(p.adapter, "gdb");
        assert_eq!(p.arguments["env"]["A"], "1");
        assert_eq!(p.arguments["stopAtBeginningOfMainSubprogram"], true);

        c.debug.arguments = "[1]".into();
        assert!(plan(&c, &std::env::temp_dir(), &[]).is_err());
    }

    #[test]
    fn java_and_compounds_are_refused_with_reasons() {
        let err = plan(&config("maven", "mvn test"), &std::env::temp_dir(), &[]).unwrap_err();
        assert!(err.to_string().contains("jdtls"));
        let mut c = config("", "");
        c.compound = vec!["a".into()];
        assert!(plan(&c, &std::env::temp_dir(), &[]).is_err());
    }

    #[test]
    fn executables_from_cargo_messages() {
        let out = [
            r#"{"reason":"compiler-artifact","executable":null,"profile":{"test":false}}"#,
            r#"{"reason":"compiler-artifact","executable":"/t/debug/deps/demo-1","profile":{"test":true}}"#,
            r#"{"reason":"compiler-artifact","executable":"/t/debug/demo","profile":{"test":false}}"#,
            r#"{"reason":"build-finished","success":true}"#,
        ]
        .join("\n");
        assert_eq!(
            cargo_executables(&out, false),
            [PathBuf::from("/t/debug/demo")]
        );
        assert_eq!(
            cargo_executables(&out, true),
            [PathBuf::from("/t/debug/deps/demo-1")]
        );
        let built = "  App -> C:\\p\\bin\\Debug\\net8.0\\App.dll\n\nBuild succeeded.";
        assert_eq!(
            dotnet_assembly(built),
            Some(PathBuf::from("C:\\p\\bin\\Debug\\net8.0\\App.dll"))
        );
    }

    #[test]
    fn arguments_are_shaped_per_adapter() {
        let mut args = json!({"env": {"A": "1"}, "sourceLanguages": ["rust"]});
        adapt_arguments("lldb-dap", "launch", &mut args);
        assert_eq!(args["env"], json!(["A=1"]));
        assert_eq!(args["request"], "launch");
        assert!(args.get("sourceLanguages").is_none());
        let mut args = json!({});
        adapt_arguments("codelldb", "launch", &mut args);
        assert_eq!(args["type"], "lldb");
        assert_eq!(args["terminal"], "console");
    }
}
