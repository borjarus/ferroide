//! The Services tool window: run configurations and Docker as one tree.
//!
//! Run configurations start and stop from here. The **Docker** node
//! connects to the daemon when it is expanded (Stage 12), never before:
//! containers are grouped by Compose project, images listed below; the
//! selected container's log follows live on the right, next to its
//! `docker inspect`. Start, Stop, Restart, Pause and Remove act on the
//! selected container; Remove on an image. The daemon's events refresh the
//! tree.

use std::{collections::HashSet, time::Duration};

use ferro_services::{
    ContainerAction, ContainerInfo, DockerEvent, ImageInfo, LogLine, RunState, ServiceKind,
    ServiceNode, ServiceState, Services,
};
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    AnyView, App, AppContext as _, ClickEvent, Context, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        resizable::{h_resizable, resizable_panel},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use super::common::{self, ROW_HEIGHT};

/// The Docker node's state.
#[derive(Debug, Clone, PartialEq)]
pub enum DockerState {
    /// Not asked to connect yet.
    Idle,
    Connecting,
    Connected {
        version: String,
        containers: Vec<ContainerInfo>,
        images: Vec<ImageInfo>,
    },
    Failed(String),
}

/// What a row is.
#[derive(Debug, Clone, PartialEq)]
enum NodeKind {
    Group,
    /// A run configuration (by name) or a mock service.
    Service(ServiceKind),
    DockerRoot,
    Container(ContainerInfo),
    Image(ImageInfo),
    Message {
        error: bool,
    },
}

#[derive(Debug, Clone)]
struct Node {
    /// Stable across reloads: expansion and selection use it.
    key: String,
    name: String,
    kind: NodeKind,
    state: ServiceState,
    detail: Option<String>,
    children: Vec<Node>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailTab {
    Log,
    Inspect,
}

pub struct ServicesView {
    services: Services,
    tree: Vec<Node>,
    /// Keys of collapsed nodes (the Docker node starts collapsed).
    collapsed: HashSet<String>,
    rows: Vec<(String, usize)>,
    selected: Option<String>,
    message: Option<SharedString>,
    docker: DockerState,
    /// The container whose log and inspect data are shown.
    detail_for: Option<String>,
    detail_tab: DetailTab,
    log: Vec<LogLine>,
    inspect: Option<String>,
    focus_handle: FocusHandle,
    docker_task: Task<()>,
    log_task: Task<()>,
    events_task: Task<()>,
    refresh_task: Task<()>,
}

const DOCKER_KEY: &str = "docker";
const LOG_LIMIT: usize = 5000;

pub fn build(services: Services, _window: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| ServicesView::new(services, cx)).into()
}

fn convert(node: &ServiceNode, prefix: &str) -> Node {
    let key = format!("{prefix}/{}", node.name);
    Node {
        children: node.children.iter().map(|c| convert(c, &key)).collect(),
        key,
        name: node.name.clone(),
        kind: match node.kind {
            ServiceKind::Group => NodeKind::Group,
            kind => NodeKind::Service(kind),
        },
        state: node.state,
        detail: node.detail.clone(),
    }
}

/// `187.0 MB`.
fn size(bytes: u64) -> String {
    crate::tools::http::format_size(bytes)
}

impl ServicesView {
    pub fn new(services: Services, cx: &mut Context<Self>) -> Self {
        let events = services.run.subscribe();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |this, cx| {
                    if let ferro_services::RunEvent::StateChanged { .. } = event {
                        this.reload();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut this = Self {
            services,
            tree: Vec::new(),
            collapsed: HashSet::from([DOCKER_KEY.to_string()]),
            rows: Vec::new(),
            selected: None,
            message: None,
            docker: DockerState::Idle,
            detail_for: None,
            detail_tab: DetailTab::Log,
            log: Vec::new(),
            inspect: None,
            focus_handle: cx.focus_handle(),
            docker_task: Task::ready(()),
            log_task: Task::ready(()),
            events_task: Task::ready(()),
            refresh_task: Task::ready(()),
        };
        this.reload();
        this
    }

    pub fn docker_state(&self) -> &DockerState {
        &self.docker
    }

    pub fn log_lines(&self) -> &[LogLine] {
        &self.log
    }

    pub fn inspect_text(&self) -> Option<&str> {
        self.inspect.as_deref()
    }

    /// Rebuild the tree from the run service and the Docker state.
    pub fn reload(&mut self) {
        let mut tree: Vec<Node> = self
            .services
            .run
            .services()
            .iter()
            .map(|n| convert(n, ""))
            .collect();
        // The mocks bring a static Docker group; a real project gets the
        // live one.
        if !tree.iter().any(|n| n.name == "Docker") {
            tree.push(self.docker_node());
        }
        self.tree = tree;
        let mut rows = Vec::new();
        fn walk(
            nodes: &[Node],
            depth: usize,
            collapsed: &HashSet<String>,
            out: &mut Vec<(String, usize)>,
        ) {
            for node in nodes {
                out.push((node.key.clone(), depth));
                if !collapsed.contains(&node.key) {
                    walk(&node.children, depth + 1, collapsed, out);
                }
            }
        }
        walk(&self.tree, 0, &self.collapsed, &mut rows);
        self.rows = rows;
    }

    fn docker_node(&self) -> Node {
        let message = |key: &str, text: String, error: bool| Node {
            key: format!("{DOCKER_KEY}/{key}"),
            name: text,
            kind: NodeKind::Message { error },
            state: ServiceState::None,
            detail: None,
            children: Vec::new(),
        };
        let (state, detail, children) = match &self.docker {
            DockerState::Idle => (
                ServiceState::None,
                Some(tr("panels-services-docker-connect").to_string()),
                vec![message(
                    "idle",
                    tr("panels-services-docker-connect").to_string(),
                    false,
                )],
            ),
            DockerState::Connecting => (
                ServiceState::None,
                Some(tr("panels-services-docker-connecting").to_string()),
                vec![message(
                    "connecting",
                    tr("panels-services-docker-connecting").to_string(),
                    false,
                )],
            ),
            DockerState::Failed(error) => (
                ServiceState::Failed,
                None,
                vec![message("error", error.clone(), true)],
            ),
            DockerState::Connected {
                version,
                containers,
                images,
            } => {
                // Containers of a Compose project under its name.
                let mut groups: Vec<(Option<String>, Vec<Node>)> = Vec::new();
                for c in containers {
                    let node = Node {
                        key: format!("{DOCKER_KEY}/c/{}", c.id),
                        name: c.name.clone(),
                        kind: NodeKind::Container(c.clone()),
                        state: if c.is_running() {
                            ServiceState::Running
                        } else if c.status.contains("Exited (0)") || c.state == "created" {
                            ServiceState::Stopped
                        } else if c.state == "exited" || c.state == "dead" {
                            ServiceState::Failed
                        } else {
                            ServiceState::Stopped
                        },
                        detail: Some(if c.ports.is_empty() {
                            format!("{} · {}", c.image, c.status)
                        } else {
                            format!("{} · {} · {}", c.image, c.status, c.ports)
                        }),
                        children: Vec::new(),
                    };
                    match groups.iter_mut().find(|(p, _)| *p == c.compose_project) {
                        Some((_, list)) => list.push(node),
                        None => groups.push((c.compose_project.clone(), vec![node])),
                    }
                }
                let mut container_nodes = Vec::new();
                for (project, list) in groups {
                    match project {
                        None => container_nodes.extend(list),
                        Some(project) => container_nodes.push(Node {
                            key: format!("{DOCKER_KEY}/compose/{project}"),
                            name: project.clone(),
                            kind: NodeKind::Group,
                            state: ServiceState::None,
                            detail: Some(tr("panels-services-compose").to_string()),
                            children: list,
                        }),
                    }
                }
                let image_nodes: Vec<Node> = images
                    .iter()
                    .map(|i| Node {
                        key: format!("{DOCKER_KEY}/i/{}", i.id),
                        name: i.tags.first().cloned().unwrap_or_else(|| {
                            i.id.trim_start_matches("sha256:")
                                .chars()
                                .take(12)
                                .collect()
                        }),
                        kind: NodeKind::Image(i.clone()),
                        state: ServiceState::None,
                        detail: Some(size(i.size)),
                        children: Vec::new(),
                    })
                    .collect();
                (
                    ServiceState::Running,
                    Some(version.clone()),
                    vec![
                        Node {
                            key: format!("{DOCKER_KEY}/containers"),
                            name: tr_args(
                                "panels-services-containers",
                                &[("count", containers.len().into())],
                            )
                            .to_string(),
                            kind: NodeKind::Group,
                            state: ServiceState::None,
                            detail: None,
                            children: container_nodes,
                        },
                        Node {
                            key: format!("{DOCKER_KEY}/images"),
                            name: tr_args(
                                "panels-services-images",
                                &[("count", images.len().into())],
                            )
                            .to_string(),
                            kind: NodeKind::Group,
                            state: ServiceState::None,
                            detail: None,
                            children: image_nodes,
                        },
                    ],
                )
            }
        };
        Node {
            key: DOCKER_KEY.to_string(),
            name: "Docker".into(),
            kind: NodeKind::DockerRoot,
            state,
            detail,
            children,
        }
    }

    fn find<'a>(nodes: &'a [Node], key: &str) -> Option<&'a Node> {
        for node in nodes {
            if node.key == key {
                return Some(node);
            }
            if let Some(found) = Self::find(&node.children, key) {
                return Some(found);
            }
        }
        None
    }

    fn node(&self, ix: usize) -> Option<&Node> {
        self.rows
            .get(ix)
            .and_then(|(key, _)| Self::find(&self.tree, key))
    }

    fn selected_node(&self) -> Option<&Node> {
        self.selected
            .as_ref()
            .and_then(|key| Self::find(&self.tree, key))
    }

    pub fn row_names(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter_map(|(key, _)| Self::find(&self.tree, key))
            .map(|n| n.name.clone())
            .collect()
    }

    /// The run configuration id of the selected row, if it is one.
    fn selected_config(&self) -> Option<String> {
        let node = self.selected_node()?;
        (node.kind == NodeKind::Service(ServiceKind::RunConfiguration)).then(|| {
            self.services
                .run
                .configurations()
                .into_iter()
                .find(|c| c.name == node.name)
                .map(|c| c.id)
        })?
    }

    pub fn selected_container(&self) -> Option<ContainerInfo> {
        match &self.selected_node()?.kind {
            NodeKind::Container(c) => Some(c.clone()),
            _ => None,
        }
    }

    fn selected_image(&self) -> Option<ImageInfo> {
        match &self.selected_node()?.kind {
            NodeKind::Image(i) => Some(i.clone()),
            _ => None,
        }
    }

    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = self.rows.get(ix).map(|(k, _)| k.clone());
        self.follow_selection(cx);
        cx.notify();
    }

    /// Select the row named `name` (tests).
    pub fn select_name(&mut self, name: &str, cx: &mut Context<Self>) -> bool {
        match self.row_names().iter().position(|n| n == name) {
            Some(ix) => {
                self.select(ix, cx);
                true
            }
            None => false,
        }
    }

    /// Start (or stop, when running) the selected run configuration.
    pub fn start_stop(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_config() else {
            return;
        };
        self.message = None;
        if matches!(self.services.run.state(&id), RunState::Running { .. }) {
            self.services.run.stop(&id);
        } else if let Err(err) = self.services.run.start(&id, false) {
            self.message = Some(err.to_string().into());
        }
        self.reload();
        cx.notify();
    }

    fn toggle_key(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.to_string());
        } else if key == DOCKER_KEY
            && matches!(self.docker, DockerState::Idle | DockerState::Failed(_))
        {
            self.connect_docker(cx);
        }
        self.reload();
        cx.notify();
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some((key, _)) = self.rows.get(ix).cloned() {
            self.toggle_key(&key, cx);
        }
    }

    /// Expand the Docker node, connecting to the daemon.
    pub fn expand_docker(&mut self, cx: &mut Context<Self>) {
        if self.collapsed.contains(DOCKER_KEY) {
            self.toggle_key(DOCKER_KEY, cx);
        } else if matches!(self.docker, DockerState::Idle | DockerState::Failed(_)) {
            self.connect_docker(cx);
        }
    }

    fn connect_docker(&mut self, cx: &mut Context<Self>) {
        self.docker = DockerState::Connecting;
        let connect = self.services.docker.connect();
        self.docker_task = cx.spawn(async move |this, cx| {
            let result = connect.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(version) => {
                        this.docker = DockerState::Connected {
                            version,
                            containers: Vec::new(),
                            images: Vec::new(),
                        };
                        this.follow_docker_events(cx);
                        this.refresh_docker(cx);
                    }
                    Err(err) => this.docker = DockerState::Failed(format!("{err:#}")),
                }
                this.reload();
                cx.notify();
            });
        });
    }

    fn follow_docker_events(&mut self, cx: &mut Context<Self>) {
        let events = self.services.docker.subscribe();
        self.events_task = cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |this, cx| match event {
                    DockerEvent::Changed => this.schedule_docker_refresh(cx),
                    DockerEvent::Disconnected(reason) => {
                        this.docker = DockerState::Failed(reason);
                        this.reload();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
    }

    /// A burst of daemon events refreshes once.
    fn schedule_docker_refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let _ = this.update(cx, |this, cx| this.refresh_docker(cx));
        });
    }

    /// Read containers and images again.
    pub fn refresh_docker(&mut self, cx: &mut Context<Self>) {
        let DockerState::Connected { version, .. } = &self.docker else {
            return;
        };
        let version = version.clone();
        let containers = self.services.docker.containers();
        let images = self.services.docker.images();
        self.docker_task = cx.spawn(async move |this, cx| {
            let (containers, images) = futures::join!(containers, images);
            let _ = this.update(cx, |this, cx| {
                this.docker = match (containers, images) {
                    (Ok(containers), Ok(images)) => DockerState::Connected {
                        version,
                        containers,
                        images,
                    },
                    (Err(err), _) | (_, Err(err)) => DockerState::Failed(format!("{err:#}")),
                };
                this.reload();
                cx.notify();
            });
        });
    }

    /// Show the log (and forget the inspect data) of a newly selected
    /// container.
    fn follow_selection(&mut self, cx: &mut Context<Self>) {
        let container = self.selected_container().map(|c| c.id);
        if container == self.detail_for {
            return;
        }
        self.detail_for = container.clone();
        self.log.clear();
        self.inspect = None;
        self.log_task = Task::ready(());
        let Some(id) = container else { return };
        let lines = self.services.docker.logs(&id, 500);
        self.log_task = cx.spawn(async move |this, cx| {
            while let Ok(line) = lines.recv().await {
                let alive = this.update(cx, |this, cx| {
                    this.log.push(line);
                    if this.log.len() > LOG_LIMIT {
                        this.log.drain(..this.log.len() - LOG_LIMIT);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        if self.detail_tab == DetailTab::Inspect {
            self.load_inspect(cx);
        }
    }

    fn load_inspect(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.detail_for.clone() else {
            return;
        };
        let inspect = self.services.docker.inspect(&id);
        cx.spawn(async move |this, cx| {
            let result = inspect.await;
            let _ = this.update(cx, |this, cx| {
                this.inspect = Some(match result {
                    Ok(json) => json,
                    Err(err) => format!("{err:#}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub fn set_detail_tab(&mut self, tab: DetailTab, cx: &mut Context<Self>) {
        self.detail_tab = tab;
        if tab == DetailTab::Inspect && self.inspect.is_none() {
            self.load_inspect(cx);
        }
        cx.notify();
    }

    /// Start, stop, restart, pause, unpause or remove the selected
    /// container.
    pub fn container_action(&mut self, action: ContainerAction, cx: &mut Context<Self>) {
        let Some(container) = self.selected_container() else {
            return;
        };
        self.message = None;
        let run = self.services.docker.container_action(&container.id, action);
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.message = Some(format!("{err:#}").into());
                }
                this.refresh_docker(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_image(&mut self, cx: &mut Context<Self>) {
        let Some(image) = self.selected_image() else {
            return;
        };
        self.message = None;
        let run = self.services.docker.remove_image(&image.id, false);
        cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.message = Some(format!("{err:#}").into());
                }
                this.refresh_docker(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_docker(cx);
        self.reload();
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if common::has_command_modifier(&event.keystroke) {
            return;
        }
        let key = event.keystroke.key.as_str();
        let current = self
            .selected
            .as_ref()
            .and_then(|s| self.rows.iter().position(|(k, _)| k == s));
        if let Some(ix) = common::nav(key, current, self.rows.len()) {
            self.select(ix, cx);
        } else if let Some(ix) = current {
            let has_children = self
                .node(ix)
                .is_some_and(|n| !n.children.is_empty() || n.kind == NodeKind::DockerRoot);
            match key {
                "enter" if has_children => self.toggle(ix, cx),
                "enter" => self.start_stop(cx),
                "left" | "right" if has_children => self.toggle(ix, cx),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn render_details(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let container = self.selected_container()?;
        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        let mono = theme.mono_font_family.clone();
        let tab = |id: &'static str, tab: DetailTab, key: &str, cx: &mut Context<Self>| {
            Button::new(id)
                .xsmall()
                .ghost()
                .label(tr(key))
                .selected(self.detail_tab == tab)
                .on_click(cx.listener(move |this, _, _, cx| this.set_detail_tab(tab, cx)))
        };
        let content = match self.detail_tab {
            DetailTab::Log => v_flex()
                .id("services-log")
                .size_full()
                .p_1()
                .overflow_y_scroll()
                .text_xs()
                .font_family(mono)
                .children(self.log.iter().map(|line| {
                    div()
                        .when(line.stderr, |el| el.text_color(danger))
                        .child(line.text.clone())
                }))
                .into_any_element(),
            DetailTab::Inspect => div()
                .id("services-inspect")
                .size_full()
                .p_1()
                .overflow_y_scroll()
                .text_xs()
                .font_family(mono)
                .child(
                    self.inspect
                        .clone()
                        .unwrap_or_else(|| tr("tools-db-loading").to_string()),
                )
                .into_any_element(),
        };
        Some(
            v_flex()
                .size_full()
                .child(
                    h_flex()
                        .px_1()
                        .gap_1()
                        .border_b_1()
                        .border_color(border)
                        .child(div().text_sm().truncate().child(container.name.clone()))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(container.image.clone()),
                        )
                        .child(div().flex_1())
                        .child(tab(
                            "services-tab-log",
                            DetailTab::Log,
                            "panels-services-log",
                            cx,
                        ))
                        .child(tab(
                            "services-tab-inspect",
                            DetailTab::Inspect,
                            "panels-services-inspect",
                            cx,
                        )),
                )
                .child(div().flex_1().min_h_0().child(content))
                .into_any_element(),
        )
    }
}

impl Focusable for ServicesView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ServicesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg, success, danger) = (
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
            theme.success,
            theme.danger,
        );
        let config = self.selected_config();
        let running = config
            .as_ref()
            .is_some_and(|id| matches!(self.services.run.state(id), RunState::Running { .. }));
        let container = self.selected_container();
        let image = self.selected_image();
        let (c_running, c_paused) = container
            .as_ref()
            .map(|c| (c.is_running(), c.state == "paused"))
            .unwrap_or((false, false));
        let has_container = container.is_some();
        let toolbar = common::toolbar("services-toolbar", cx)
            .child(
                common::tool_button("services-start", FerroIcon::Run, tr("action-run"))
                    .disabled(
                        !((config.is_some() && !running)
                            || (has_container && !c_running && !c_paused)),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.selected_container().is_some() {
                            this.container_action(ContainerAction::Start, cx)
                        } else {
                            this.start_stop(cx)
                        }
                    })),
            )
            .child(
                common::tool_button("services-stop", FerroIcon::Stop, tr("action-stop"))
                    .disabled(!(running || c_running || c_paused))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.selected_container().is_some() {
                            this.container_action(ContainerAction::Stop, cx)
                        } else {
                            this.start_stop(cx)
                        }
                    })),
            )
            .when(has_container, |el| {
                el.child(
                    common::tool_button(
                        "services-restart",
                        FerroIcon::Redo,
                        tr("panels-services-restart"),
                    )
                    .disabled(!c_running)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.container_action(ContainerAction::Restart, cx)
                    })),
                )
                .child(
                    common::tool_button(
                        "services-pause",
                        FerroIcon::Pause,
                        tr(if c_paused {
                            "panels-services-unpause"
                        } else {
                            "panels-services-pause"
                        }),
                    )
                    .disabled(!(c_running || c_paused))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.container_action(
                            if c_paused {
                                ContainerAction::Unpause
                            } else {
                                ContainerAction::Pause
                            },
                            cx,
                        )
                    })),
                )
            })
            .when(has_container || image.is_some(), |el| {
                el.child(
                    common::tool_button(
                        "services-remove",
                        FerroIcon::Delete,
                        tr("panels-services-remove"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.selected_container().is_some() {
                            this.container_action(ContainerAction::Remove, cx)
                        } else {
                            this.remove_image(cx)
                        }
                    })),
                )
            })
            .child(
                common::tool_button("services-refresh", FerroIcon::Refresh, tr("panels-refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(div().flex_1())
            .when_some(self.message.clone(), |el, m| {
                el.child(div().text_color(danger).truncate().child(m))
            });

        let tree = if self.tree.is_empty() {
            components::empty_state(FerroIcon::Services, tr("panels-services-empty"), None, cx)
                .into_any_element()
        } else {
            v_flex()
                .id("services-tree")
                .size_full()
                .overflow_y_scroll()
                .children(
                    self.rows
                        .iter()
                        .enumerate()
                        .filter_map(|(ix, (key, depth))| {
                            let node = Self::find(&self.tree, key)?;
                            let has_children =
                                !node.children.is_empty() || node.kind == NodeKind::DockerRoot;
                            let open = !self.collapsed.contains(key);
                            let icon = match &node.kind {
                                NodeKind::Group if open => FerroIcon::FolderOpen,
                                NodeKind::Group => FerroIcon::Folder,
                                NodeKind::Service(ServiceKind::RunConfiguration) => FerroIcon::Run,
                                NodeKind::Service(ServiceKind::Docker)
                                | NodeKind::DockerRoot
                                | NodeKind::Container(_) => FerroIcon::Container,
                                NodeKind::Service(ServiceKind::Database) => FerroIcon::Database,
                                NodeKind::Service(ServiceKind::Group) => FerroIcon::Folder,
                                NodeKind::Image(_) => FerroIcon::Image,
                                NodeKind::Message { error: true } => FerroIcon::Error,
                                NodeKind::Message { error: false } => FerroIcon::Info,
                            };
                            let (state_color, state_key) = match node.state {
                                ServiceState::Running => {
                                    (Some(success), Some("panels-services-running"))
                                }
                                ServiceState::Stopped => {
                                    (Some(muted), Some("panels-services-stopped"))
                                }
                                ServiceState::Failed => {
                                    (Some(danger), Some("panels-services-failed"))
                                }
                                ServiceState::None => (None, None),
                            };
                            let error = matches!(node.kind, NodeKind::Message { error: true });
                            let key_for_click = key.clone();
                            Some(
                                h_flex()
                                    .id(ix)
                                    .h(px(ROW_HEIGHT))
                                    .pl(px(4. + *depth as f32 * 14.))
                                    .pr_2()
                                    .gap_1()
                                    .w_full()
                                    .text_sm()
                                    .cursor_pointer()
                                    .aria_label(SharedString::from(node.name.clone()))
                                    .when(self.selected.as_ref() == Some(key), |el| {
                                        el.bg(selected_bg)
                                    })
                                    .hover(|el| el.bg(hover_bg))
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, window, cx| {
                                            this.focus_handle.focus(window, cx);
                                            this.selected = Some(key_for_click.clone());
                                            this.follow_selection(cx);
                                            if has_children {
                                                this.toggle_key(&key_for_click, cx);
                                            } else if event.click_count() >= 2 {
                                                this.start_stop(cx);
                                            }
                                            cx.notify();
                                        },
                                    ))
                                    .child(div().w(px(14.)).flex_none().when(has_children, |el| {
                                        el.child(
                                            Icon::from(if open {
                                                FerroIcon::ChevronDown
                                            } else {
                                                FerroIcon::ChevronRight
                                            })
                                            .xsmall()
                                            .text_color(muted),
                                        )
                                    }))
                                    .child(Icon::from(icon).small().text_color(if error {
                                        danger
                                    } else {
                                        muted
                                    }))
                                    .when_some(state_color, |el, c| {
                                        el.child(div().size(px(7.)).rounded_full().bg(c))
                                    })
                                    .child(
                                        div()
                                            .truncate()
                                            .when(error, |el| el.text_color(danger))
                                            .child(node.name.clone()),
                                    )
                                    .when_some(state_key, |el, key| {
                                        el.child(div().text_xs().text_color(muted).child(tr(key)))
                                    })
                                    .child(div().flex_1())
                                    .when_some(node.detail.clone(), |el, d| {
                                        el.child(
                                            div().text_xs().text_color(muted).truncate().child(d),
                                        )
                                    })
                                    .into_any_element(),
                            )
                        }),
                )
                .into_any_element()
        };
        let body = match self.render_details(cx) {
            Some(details) => h_resizable("services-split")
                .child(resizable_panel().child(tree))
                .child(resizable_panel().size(px(420.)).child(details))
                .into_any_element(),
            None => tree,
        };
        v_flex()
            .id("services")
            .track_focus(&self.focus_handle)
            .aria_label(tr("tool-services"))
            .size_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(body))
    }
}
