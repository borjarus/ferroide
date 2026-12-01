//! `ferro_tools_docker`: Docker in the Services tool window (plan §8,
//! Stage 12).
//!
//! [`DockerToolsService`] is the project's
//! [`DockerService`](ferro_services::DockerService), a client of the Docker
//! Engine API through `bollard` on `ferro_runtime`'s Tokio runtime. It
//! connects on the first [`DockerService::connect`] — when the Services
//! tool window shows its Docker node — to `[docker] host`, `DOCKER_HOST`,
//! or the local daemon (a Unix socket, or the `docker_engine` named pipe on
//! Windows), and then follows the daemon's events.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use anyhow::{Result, anyhow};
use bollard::{
    Docker,
    query_parameters::{
        EventsOptionsBuilder, InspectContainerOptions, ListContainersOptionsBuilder,
        ListImagesOptionsBuilder, LogsOptionsBuilder, RemoveContainerOptionsBuilder,
        RemoveImageOptionsBuilder, RestartContainerOptions, StartContainerOptions,
        StopContainerOptions,
    },
};
use ferro_services::{
    ContainerAction, ContainerInfo, DockerEvent, DockerService, ImageInfo, LogLine,
};
use futures::{StreamExt as _, future::BoxFuture};

/// `[docker]` settings, as the service uses them.
#[derive(Debug, Clone, Default)]
pub struct DockerOptions {
    /// `unix:///var/run/docker.sock`, `npipe:////./pipe/docker_engine`,
    /// `tcp://host:2375`; empty uses `DOCKER_HOST` or the local daemon.
    pub host: String,
}

struct State {
    docker: Option<Docker>,
    events_started: bool,
}

pub struct DockerToolsService {
    options: DockerOptions,
    state: Arc<Mutex<State>>,
    events: (
        async_channel::Sender<DockerEvent>,
        async_channel::Receiver<DockerEvent>,
    ),
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Messages without bollard's wrapping, with a hint when no daemon runs.
fn describe(err: bollard::errors::Error) -> anyhow::Error {
    let text = err.to_string();
    let lower = text.to_lowercase();
    if lower.contains("no such file")
        || lower.contains("cannot find the file")
        || lower.contains("connection refused")
        || lower.contains("os error 2")
        || lower.contains("error trying to connect")
        || lower.contains("client error (connect)")
        || lower.contains("pipe")
    {
        anyhow!("the Docker daemon is not running or cannot be reached ({text})")
    } else {
        anyhow!(text)
    }
}

impl DockerToolsService {
    pub fn new(options: DockerOptions) -> Self {
        Self {
            options,
            state: Arc::new(Mutex::new(State {
                docker: None,
                events_started: false,
            })),
            events: async_channel::unbounded(),
        }
    }

    fn client(&self) -> Result<Docker> {
        lock(&self.state)
            .docker
            .clone()
            .ok_or_else(|| anyhow!("not connected to Docker"))
    }

    /// Run `f` with the client on the runtime.
    fn with<T, F, Fut>(&self, f: F) -> BoxFuture<'static, Result<T>>
    where
        T: Send + 'static,
        F: FnOnce(Docker) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T>> + Send + 'static,
    {
        let client = self.client();
        Box::pin(async move {
            let docker = client?;
            ferro_runtime::run(f(docker)).await?
        })
    }

    fn start_events(&self, docker: Docker) {
        {
            let mut state = lock(&self.state);
            if state.events_started {
                return;
            }
            state.events_started = true;
        }
        let tx = self.events.0.clone();
        let state = self.state.clone();
        ferro_runtime::handle().spawn(async move {
            let mut filters = HashMap::new();
            filters.insert(
                "type".to_string(),
                vec!["container".to_string(), "image".to_string()],
            );
            let options = EventsOptionsBuilder::default().filters(&filters).build();
            let mut events = docker.events(Some(options));
            while let Some(event) = events.next().await {
                let message = match event {
                    Ok(_) => DockerEvent::Changed,
                    Err(err) => {
                        {
                            let mut s = lock(&state);
                            s.events_started = false;
                            s.docker = None;
                        }
                        let _ = tx
                            .send(DockerEvent::Disconnected(describe(err).to_string()))
                            .await;
                        return;
                    }
                };
                if tx.send(message).await.is_err() {
                    return;
                }
            }
            {
                let mut s = lock(&state);
                s.events_started = false;
                s.docker = None;
            }
            let _ = tx
                .send(DockerEvent::Disconnected(
                    "the Docker daemon closed the connection".into(),
                ))
                .await;
        });
    }
}

fn container_info(c: bollard::models::ContainerSummary) -> ContainerInfo {
    let mut ports: Vec<String> = c
        .ports
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let proto = p.typ.map(|t| t.to_string()).unwrap_or_else(|| "tcp".into());
            match p.public_port {
                Some(public) => format!(
                    "{}:{public}->{}/{proto}",
                    p.ip.unwrap_or_else(|| "0.0.0.0".into()),
                    p.private_port
                ),
                None => format!("{}/{proto}", p.private_port),
            }
        })
        .collect();
    ports.sort();
    ports.dedup();
    let labels = c.labels.unwrap_or_default();
    ContainerInfo {
        id: c.id.unwrap_or_default(),
        name: c
            .names
            .unwrap_or_default()
            .first()
            .map(|n| n.trim_start_matches('/').to_string())
            .unwrap_or_default(),
        image: c.image.unwrap_or_default(),
        state: c
            .state
            .map(|s| s.to_string().to_lowercase())
            .unwrap_or_default(),
        status: c.status.unwrap_or_default(),
        ports: ports.join(", "),
        created: c.created.unwrap_or_default(),
        compose_project: labels.get("com.docker.compose.project").cloned(),
    }
}

impl DockerService for DockerToolsService {
    fn connect(&self) -> BoxFuture<'static, Result<String>> {
        let host = self.options.host.clone();
        let state = self.state.clone();
        let existing = lock(&self.state).docker.clone();
        let this = Self {
            options: self.options.clone(),
            state: self.state.clone(),
            events: self.events.clone(),
        };
        Box::pin(async move {
            let version = ferro_runtime::run(async move {
                let docker = match existing {
                    Some(d) => d,
                    None if host.is_empty() => Docker::connect_with_defaults().map_err(describe)?,
                    None => Docker::connect_with_host(&host).map_err(describe)?,
                };
                let version = docker.version().await.map_err(describe)?;
                Ok::<_, anyhow::Error>((docker, version))
            })
            .await??;
            let (docker, version) = version;
            lock(&state).docker = Some(docker.clone());
            this.start_events(docker);
            Ok(format!(
                "Docker {} (API {})",
                version.version.unwrap_or_default(),
                version.api_version.unwrap_or_default()
            ))
        })
    }

    fn is_connected(&self) -> bool {
        lock(&self.state).docker.is_some()
    }

    fn containers(&self) -> BoxFuture<'static, Result<Vec<ContainerInfo>>> {
        self.with(|docker| async move {
            let options = ListContainersOptionsBuilder::default().all(true).build();
            let mut list: Vec<ContainerInfo> = docker
                .list_containers(Some(options))
                .await
                .map_err(describe)?
                .into_iter()
                .map(container_info)
                .collect();
            list.sort_by(|a, b| {
                (a.compose_project.clone(), a.name.clone())
                    .cmp(&(b.compose_project.clone(), b.name.clone()))
            });
            Ok(list)
        })
    }

    fn images(&self) -> BoxFuture<'static, Result<Vec<ImageInfo>>> {
        self.with(|docker| async move {
            let options = ListImagesOptionsBuilder::default().all(false).build();
            let mut list: Vec<ImageInfo> = docker
                .list_images(Some(options))
                .await
                .map_err(describe)?
                .into_iter()
                .map(|i| ImageInfo {
                    id: i.id,
                    tags: i
                        .repo_tags
                        .into_iter()
                        .filter(|t| t != "<none>:<none>")
                        .collect(),
                    size: i.size.max(0) as u64,
                    created: i.created,
                })
                .collect();
            list.sort_by(|a, b| a.tags.first().cmp(&b.tags.first()));
            Ok(list)
        })
    }

    fn container_action(
        &self,
        id: &str,
        action: ContainerAction,
    ) -> BoxFuture<'static, Result<()>> {
        let id = id.to_string();
        self.with(move |docker| async move {
            let id = id.as_str();
            match action {
                ContainerAction::Start => docker
                    .start_container(id, None::<StartContainerOptions>)
                    .await
                    .map(|_| ()),
                ContainerAction::Stop => docker
                    .stop_container(id, None::<StopContainerOptions>)
                    .await
                    .map(|_| ()),
                ContainerAction::Restart => {
                    docker
                        .restart_container(id, None::<RestartContainerOptions>)
                        .await
                }
                ContainerAction::Pause => docker.pause_container(id).await,
                ContainerAction::Unpause => docker.unpause_container(id).await,
                ContainerAction::Remove => {
                    docker
                        .remove_container(
                            id,
                            Some(RemoveContainerOptionsBuilder::default().force(true).build()),
                        )
                        .await
                }
            }
            .map_err(describe)
        })
    }

    fn remove_image(&self, id: &str, force: bool) -> BoxFuture<'static, Result<()>> {
        let id = id.to_string();
        self.with(move |docker| async move {
            docker
                .remove_image(
                    &id,
                    Some(RemoveImageOptionsBuilder::default().force(force).build()),
                    None,
                )
                .await
                .map(|_| ())
                .map_err(describe)
        })
    }

    fn logs(&self, id: &str, tail: usize) -> async_channel::Receiver<LogLine> {
        let (tx, rx) = async_channel::bounded(1024);
        let Ok(docker) = self.client() else {
            let _ = tx.try_send(LogLine {
                text: "not connected to Docker".into(),
                stderr: true,
            });
            return rx;
        };
        let id = id.to_string();
        ferro_runtime::handle().spawn(async move {
            let options = LogsOptionsBuilder::default()
                .follow(true)
                .stdout(true)
                .stderr(true)
                .tail(&tail.to_string())
                .build();
            let mut stream = docker.logs(&id, Some(options));
            let mut partial = String::new();
            while let Some(item) = stream.next().await {
                let (bytes, stderr) = match item {
                    Ok(bollard::container::LogOutput::StdErr { message }) => (message, true),
                    Ok(
                        bollard::container::LogOutput::StdOut { message }
                        | bollard::container::LogOutput::Console { message }
                        | bollard::container::LogOutput::StdIn { message },
                    ) => (message, false),
                    Err(err) => {
                        let _ = tx
                            .send(LogLine {
                                text: describe(err).to_string(),
                                stderr: true,
                            })
                            .await;
                        return;
                    }
                };
                partial.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(end) = partial.find('\n') {
                    let line: String = partial.drain(..=end).collect();
                    let text = line.trim_end_matches(['\n', '\r']).to_string();
                    if tx.send(LogLine { text, stderr }).await.is_err() {
                        return;
                    }
                }
            }
            if !partial.is_empty() {
                let _ = tx
                    .send(LogLine {
                        text: partial,
                        stderr: false,
                    })
                    .await;
            }
        });
        rx
    }

    fn inspect(&self, id: &str) -> BoxFuture<'static, Result<String>> {
        let id = id.to_string();
        self.with(move |docker| async move {
            let info = docker
                .inspect_container(&id, None::<InspectContainerOptions>)
                .await
                .map_err(describe)?;
            Ok(serde_json::to_string_pretty(&info)?)
        })
    }

    fn subscribe(&self) -> async_channel::Receiver<DockerEvent> {
        self.events.1.clone()
    }
}
