//! Service contracts between the FerroIDE UI and its logic.
//!
//! Every view depends on these traits, never on a concrete implementation.
//! Stages 1–2 run entirely on the mocks in [`mock`]: synthetic data —
//! including extreme cases — with simulated latency and failures, so the
//! "loading", "empty" and "error" states are designed from day one. Later
//! stages swap in real implementations (`FsProjectService` in Stage 4, LSP in
//! Stage 6, …) without touching the views.
//!
//! The traits are executor-agnostic: async methods return boxed `Send`
//! futures and events arrive over `async_channel` receivers, so they run on
//! GPUI's background executor, on Tokio, or in a plain test.

use std::path::{Path, PathBuf};

use futures::future::BoxFuture;

pub mod ai;
pub mod database;
pub mod debug;
pub mod docker;
pub mod fuzzy;
pub mod http;
pub mod language;
pub mod links;
pub mod mock;
pub mod search;
pub mod terminal;
pub mod vcs;

pub use ai::*;
pub use database::*;
pub use debug::*;
pub use docker::*;
pub use http::*;
pub use language::*;
pub use search::*;
pub use terminal::*;
pub use vcs::*;

pub type Result<T> = anyhow::Result<T>;

// ---------------------------------------------------------------------------
// Project
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EntryKind {
    Directory,
    File,
}

/// One file-system entry, as the project tree shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub kind: EntryKind,
    /// Size in bytes; zero for directories.
    pub size: u64,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Directory
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectEvent {
    Added(PathBuf),
    Removed(PathBuf),
    Changed(PathBuf),
    /// A root directory was added to or removed from the project.
    RootsChanged,
}

/// The files of the open project.
pub trait ProjectService: Send + Sync + 'static {
    /// The project's display name.
    fn name(&self) -> String;
    fn roots(&self) -> Vec<PathBuf>;
    /// Direct children of `dir`, directories first, then by name.
    fn children(&self, dir: &Path) -> BoxFuture<'static, Result<Vec<Entry>>>;
    fn read_file(&self, path: &Path) -> BoxFuture<'static, Result<String>>;
    /// The file's raw bytes, for detecting its encoding. The default reads
    /// the text as UTF-8.
    fn read_bytes(&self, path: &Path) -> BoxFuture<'static, Result<Vec<u8>>> {
        let read = self.read_file(path);
        Box::pin(async move { read.await.map(String::into_bytes) })
    }
    /// Replace the file's content (atomically in a real file system),
    /// creating it if needed.
    fn write_file(&self, path: &Path, bytes: Vec<u8>) -> BoxFuture<'static, Result<()>>;
    /// Added/removed/changed notifications.
    fn subscribe(&self) -> async_channel::Receiver<ProjectEvent>;
    /// Create an empty file, or a directory, at `path`.
    fn create(&self, path: &Path, kind: EntryKind) -> BoxFuture<'static, Result<()>>;
    /// Rename or move `from` to `to`.
    fn rename(&self, from: &Path, to: &Path) -> BoxFuture<'static, Result<()>>;
    fn delete(&self, path: &Path) -> BoxFuture<'static, Result<()>>;
    /// Files a window opens when the project has no saved layout.
    fn initial_files(&self) -> Vec<PathBuf> {
        Vec::new()
    }
    /// Add another root directory (IntelliJ: a module); returns it as the
    /// project will report it.
    fn add_root(&self, path: &Path) -> Result<PathBuf> {
        anyhow::bail!("{} cannot be added to this project", path.display())
    }
    /// Remove a root directory from the project (nothing is deleted).
    fn remove_root(&self, path: &Path) -> Result<()> {
        anyhow::bail!("{} cannot be removed from this project", path.display())
    }
}

/// A project the welcome screen offers to reopen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentProject {
    pub name: String,
    pub path: PathBuf,
    /// Days since it was last opened.
    pub opened_days_ago: u32,
    pub branch: Option<String>,
}

pub trait RecentProjectsService: Send + Sync + 'static {
    fn recent(&self) -> Vec<RecentProject>;
}

// ---------------------------------------------------------------------------
// Run configurations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunConfiguration {
    pub id: String,
    pub name: String,
    /// e.g. `cargo`, `gradle`, `npm`, `pytest`.
    pub kind: String,
    pub command: String,
    /// Extra arguments passed to the program.
    pub arguments: String,
    /// Relative to the project root; empty is the root.
    pub working_directory: String,
    pub environment: Vec<(String, String)>,
    /// A `.env` file (relative to the project root) read before
    /// `environment`, which overrides it. Empty is none.
    pub env_file: String,
    /// Ids of configurations run first, one after another; the launch is
    /// abandoned when one of them fails.
    pub before_launch: Vec<String>,
    /// A compound configuration: ids of the configurations it starts
    /// together. `command` is unused when this is not empty.
    pub compound: Vec<String>,
    /// Created by a ▶ icon or a build tool task: listed, but not stored in
    /// `.ferroide/run/` until saved from the editor.
    pub temporary: bool,
    /// How Debug runs this configuration (Stage 10).
    pub debug: DebugSettings,
}

/// The debugger side of a run configuration. Everything empty means
/// "launch the command under the language's default debug adapter".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DebugSettings {
    /// A debug adapter id (`debugpy`, `codelldb`, `lldb-dap`, `gdb`,
    /// `js-debug`, `delve`, `netcoredbg`, …); empty picks one from the
    /// configuration's kind and command.
    pub adapter: String,
    /// Attach to a running process instead of launching the command.
    pub attach: bool,
    /// A JSON object merged over the launch (or attach) arguments sent to
    /// the adapter, as in a VS Code `launch.json` entry. Empty is none.
    pub arguments: String,
}

impl RunConfiguration {
    pub fn is_compound(&self) -> bool {
        !self.compound.is_empty()
    }

    /// The command line: `command` followed by `arguments`.
    pub fn command_line(&self) -> String {
        if self.arguments.trim().is_empty() {
            self.command.clone()
        } else {
            format!("{} {}", self.command, self.arguments)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TestStatus {
    Passed,
    Failed,
    Ignored,
    Running,
    NotRun,
}

/// A test, or a suite of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestNode {
    pub name: String,
    pub status: TestStatus,
    pub duration_ms: u32,
    /// Output or failure message.
    pub output: Vec<String>,
    /// File and 0-based line.
    pub location: Option<(PathBuf, u32)>,
    pub children: Vec<TestNode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServiceKind {
    RunConfiguration,
    Docker,
    Database,
    Group,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServiceState {
    Running,
    Stopped,
    Failed,
    /// For groups.
    None,
}

/// A node of the Services tool window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceNode {
    pub name: String,
    pub kind: ServiceKind,
    pub state: ServiceState,
    /// e.g. `localhost:5432`, `Up 2 hours`.
    pub detail: Option<String>,
    pub children: Vec<ServiceNode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Idle,
    Running { debug: bool },
    Finished { exit_code: i32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEvent {
    StateChanged {
        id: String,
        state: RunState,
    },
    /// A line of output, with its ANSI escape sequences; `error` when it
    /// came from stderr.
    Output {
        id: String,
        line: String,
        error: bool,
    },
    /// The test tree of run `id` changed ([`RunService::test_results_for`]).
    Tests {
        id: String,
    },
    /// Configurations were added, removed or edited (also on disk).
    ConfigurationsChanged,
}

/// A task of a build tool (the Cargo / Maven / Gradle / npm … tool window).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BuildTask {
    /// e.g. `build`, `test`, `dev` (an npm script), `run --bin server`.
    pub name: String,
    /// The npm script's body, a lifecycle phase's description, …
    pub description: String,
    /// The full command line, e.g. `cargo build -p core`.
    pub command: String,
    pub working_directory: PathBuf,
    /// Runs tests: results go to the test tree.
    pub is_test: bool,
}

/// A project of a build tool: one manifest and its tasks.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BuildProject {
    /// `cargo`, `maven`, `gradle`, `npm`, `pnpm`, `yarn`, `go`, `cmake`,
    /// `dotnet`.
    pub tool: String,
    /// The package / module name, or the folder name.
    pub name: String,
    /// `Cargo.toml`, `pom.xml`, `package.json`, …
    pub manifest: PathBuf,
    pub tasks: Vec<BuildTask>,
}

pub trait RunService: Send + Sync + 'static {
    fn configurations(&self) -> Vec<RunConfiguration>;
    fn state(&self, id: &str) -> RunState;
    fn start(&self, id: &str, debug: bool) -> Result<()>;
    fn stop(&self, id: &str);
    fn subscribe(&self) -> async_channel::Receiver<RunEvent>;
    /// Add or replace (by id) a run configuration. Saving a temporary one
    /// makes it permanent.
    fn save_configuration(&self, config: RunConfiguration) -> Result<()>;
    fn delete_configuration(&self, id: &str);
    /// Results of the last test run, as a tree of suites.
    fn test_results(&self) -> Vec<TestNode>;
    /// The test tree of run configuration `id` (live while it runs).
    fn test_results_for(&self, id: &str) -> Vec<TestNode> {
        let _ = id;
        self.test_results()
    }
    /// The Services tool window tree.
    fn services(&self) -> Vec<ServiceNode>;
    /// Starting points for a new configuration in the editor, one per build
    /// tool and language found in the project.
    fn templates(&self) -> Vec<RunConfiguration> {
        Vec::new()
    }
    /// The temporary configuration for the ▶ runnable at `runnable.line`
    /// of `path`, added to the list without starting it (Debug starts it
    /// through the debugger).
    fn runnable_configuration(&self, path: &Path, runnable: &Runnable) -> Result<RunConfiguration> {
        let _ = (path, runnable);
        anyhow::bail!("running from the editor is not supported here")
    }
    /// Run (or debug) the ▶ runnable at `runnable.line` of `path` as a
    /// temporary configuration; returns its id.
    fn run_runnable(&self, path: &Path, runnable: &Runnable, debug: bool) -> Result<String> {
        let _ = (path, runnable, debug);
        anyhow::bail!("running from the editor is not supported here")
    }
    /// Run the failed tests of `id`'s last run again; returns the id of
    /// the run that does it.
    fn rerun_failed(&self, id: &str) -> Result<String> {
        let _ = id;
        anyhow::bail!("rerunning failed tests is not supported here")
    }
    /// Build tool projects found in the project, with their tasks.
    fn build_projects(&self) -> BoxFuture<'static, Result<Vec<BuildProject>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    /// Run a build tool task as a temporary configuration; returns its id.
    fn run_task(&self, task: &BuildTask) -> Result<String> {
        let _ = task;
        anyhow::bail!("build tool tasks are not supported here")
    }
    /// Where `id` runs, for resolving relative paths in its output.
    fn working_directory(&self, id: &str) -> Option<PathBuf> {
        let _ = id;
        None
    }
}

// ---------------------------------------------------------------------------
// Status: language servers and background tasks
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerHealth {
    Starting,
    Ready,
    Crashed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LanguageServerStatus {
    pub name: String,
    pub language: String,
    pub health: ServerHealth,
    pub memory_mb: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskProgress {
    pub id: u64,
    /// Message id of the task's title, e.g. `task-indexing`.
    pub title_key: String,
    /// 0.0..=1.0; `None` for indeterminate.
    pub fraction: Option<f32>,
    pub done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotificationLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// An entry of the Notifications tool window (the event log).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationEntry {
    pub id: u64,
    pub level: NotificationLevel,
    pub title: String,
    pub body: String,
    /// Seconds since the Unix epoch.
    pub timestamp: i64,
    pub read: bool,
}

pub trait StatusService: Send + Sync + 'static {
    fn language_servers(&self) -> Vec<LanguageServerStatus>;
    fn subscribe_tasks(&self) -> async_channel::Receiver<TaskProgress>;
    fn notifications(&self) -> Vec<NotificationEntry>;
    fn mark_notifications_read(&self);
    fn clear_notifications(&self);
}

// ---------------------------------------------------------------------------
// Bundle
// ---------------------------------------------------------------------------

/// Every service a workspace window needs, behind trait objects.
#[derive(Clone)]
pub struct Services {
    pub project: std::sync::Arc<dyn ProjectService>,
    pub recent: std::sync::Arc<dyn RecentProjectsService>,
    pub vcs: std::sync::Arc<dyn VcsService>,
    pub run: std::sync::Arc<dyn RunService>,
    pub status: std::sync::Arc<dyn StatusService>,
    pub language: std::sync::Arc<dyn LanguageService>,
    pub search: std::sync::Arc<dyn SearchService>,
    pub debug: std::sync::Arc<dyn DebugService>,
    pub terminal: std::sync::Arc<dyn TerminalService>,
    /// Stage 12: Database Tools, the HTTP Client and Docker. They connect,
    /// read files or start a runtime only when a view uses them.
    pub database: std::sync::Arc<dyn DatabaseService>,
    pub http: std::sync::Arc<dyn HttpService>,
    pub docker: std::sync::Arc<dyn DockerService>,
    /// Stage 13: the AI Assistant, disabled ([`NoAi`]) unless the user
    /// turns it on.
    pub ai: std::sync::Arc<dyn AiService>,
}

impl Services {
    /// All-mock services for the demo project. `config` controls latency,
    /// failure rate and the size of the synthetic stress tree.
    pub fn mock(config: mock::MockConfig) -> Self {
        Self::mock_with_project(config).0
    }

    /// [`Services::mock`], also handing out the mock project so tests and
    /// the storybook can change files "on disk" behind the editor's back.
    pub fn mock_with_project(
        config: mock::MockConfig,
    ) -> (Self, std::sync::Arc<mock::MockProjectService>) {
        use std::sync::Arc;
        let project = Arc::new(mock::MockProjectService::demo(config.clone()));
        let root = project.root().to_path_buf();
        let mock_project = project.clone();
        let services = Self {
            recent: Arc::new(mock::MockRecentProjects::new(config.seed)),
            vcs: Arc::new(mock::MockVcsService::new(config.clone(), project.clone())),
            run: Arc::new(mock::MockRunService::new(root.clone())),
            language: Arc::new(mock::MockLanguageService::new(
                config.clone(),
                project.clone(),
            )),
            search: Arc::new(mock::MockSearchService::new(
                config.clone(),
                project.clone(),
            )),
            debug: Arc::new(mock::MockDebugService::new(root.clone())),
            terminal: Arc::new(mock::MockTerminalService::new(root)),
            status: Arc::new(mock::MockStatusService::new(config)),
            database: Arc::new(NoDatabases::default()),
            http: Arc::new(NoHttpClient),
            docker: Arc::new(NoDocker::default()),
            ai: Arc::new(NoAi),
            project,
        };
        (services, mock_project)
    }
}
