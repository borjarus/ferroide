//! Docker (Stage 12): containers, images and logs in the Services tool
//! window.
//!
//! The real implementation is `ferro_tools_docker::DockerToolsService`; it
//! connects to the daemon only when the Services tool window shows the
//! Docker node.

use futures::future::BoxFuture;

use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContainerInfo {
    pub id: String,
    /// Without the leading `/`.
    pub name: String,
    pub image: String,
    /// `running`, `exited`, `paused`, `created`, `restarting`, `dead`.
    pub state: String,
    /// The daemon's description, e.g. `Up 2 hours`.
    pub status: String,
    /// `0.0.0.0:8080->80/tcp, …`
    pub ports: String,
    /// Seconds since the Unix epoch.
    pub created: i64,
    /// The Compose project (`com.docker.compose.project`), if any.
    pub compose_project: Option<String>,
}

impl ContainerInfo {
    pub fn is_running(&self) -> bool {
        self.state == "running" || self.state == "restarting"
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImageInfo {
    pub id: String,
    /// `repo:tag`s; empty for a dangling image.
    pub tags: Vec<String>,
    pub size: u64,
    pub created: i64,
}

/// What can be done to a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Pause,
    Unpause,
    Remove,
}

/// A line of a container's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub text: String,
    pub stderr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DockerEvent {
    /// Containers or images changed (the daemon's event stream).
    Changed,
    /// The connection to the daemon was lost or could not be made.
    Disconnected(String),
}

pub trait DockerService: Send + Sync + 'static {
    /// Connect (the first time) and return the daemon's version.
    fn connect(&self) -> BoxFuture<'static, Result<String>>;
    /// Whether [`DockerService::connect`] was called and succeeded.
    fn is_connected(&self) -> bool;
    fn containers(&self) -> BoxFuture<'static, Result<Vec<ContainerInfo>>>;
    fn images(&self) -> BoxFuture<'static, Result<Vec<ImageInfo>>>;
    fn container_action(&self, id: &str, action: ContainerAction)
    -> BoxFuture<'static, Result<()>>;
    fn remove_image(&self, id: &str, force: bool) -> BoxFuture<'static, Result<()>>;
    /// The last `tail` lines of a container's log, then new lines as they
    /// come (while the receiver is kept).
    fn logs(&self, id: &str, tail: usize) -> async_channel::Receiver<LogLine>;
    /// `docker inspect` as pretty JSON.
    fn inspect(&self, id: &str) -> BoxFuture<'static, Result<String>>;
    /// Daemon events, once connected.
    fn subscribe(&self) -> async_channel::Receiver<DockerEvent>;
}

/// A project without Docker (the mocks' default).
#[derive(Default)]
pub struct NoDocker {
    events: std::sync::OnceLock<(
        async_channel::Sender<DockerEvent>,
        async_channel::Receiver<DockerEvent>,
    )>,
}

impl DockerService for NoDocker {
    fn connect(&self) -> BoxFuture<'static, Result<String>> {
        Box::pin(async { anyhow::bail!("Docker is not available here") })
    }
    fn is_connected(&self) -> bool {
        false
    }
    fn containers(&self) -> BoxFuture<'static, Result<Vec<ContainerInfo>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn images(&self) -> BoxFuture<'static, Result<Vec<ImageInfo>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn container_action(&self, _: &str, _: ContainerAction) -> BoxFuture<'static, Result<()>> {
        Box::pin(async { anyhow::bail!("Docker is not available here") })
    }
    fn remove_image(&self, _: &str, _: bool) -> BoxFuture<'static, Result<()>> {
        Box::pin(async { anyhow::bail!("Docker is not available here") })
    }
    fn logs(&self, _: &str, _: usize) -> async_channel::Receiver<LogLine> {
        async_channel::unbounded().1
    }
    fn inspect(&self, _: &str) -> BoxFuture<'static, Result<String>> {
        Box::pin(async { anyhow::bail!("Docker is not available here") })
    }
    fn subscribe(&self) -> async_channel::Receiver<DockerEvent> {
        self.events.get_or_init(async_channel::unbounded).1.clone()
    }
}
