//! Stage 12: "Ultimate" class tools in the window.
//!
//! - [`database`]: the Database tool window (explorer), SQL consoles,
//!   table data editors and the data source dialog, on
//!   `ferro_tools_db::DbToolsService`;
//! - [`http`]: `.http` / `.rest` files — ▶ icons, Send HTTP Request, the
//!   environment, the HTTP Responses tab — on
//!   `ferro_tools_http::HttpClientService`;
//! - Docker containers and images in the Services tool window
//!   (`panels::services`), on `ferro_tools_docker::DockerToolsService`;
//! - [`markdown`]: the live Markdown preview beside the editor;
//! - [`ai`] (Stage 13): the AI Assistant — off by default.
//!
//! **Lazy loading** (the stage's Definition of Done): the services are
//! created with the project but do nothing until a view uses them — no
//! file is read, no connection opened and no runtime started while the
//! Database and Services tool windows are hidden and no request is sent.

pub mod ai;
pub mod database;
pub mod http;
pub mod markdown;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use ferro_services::Services;
use gpui_kit::{App, Context, Div, EntityId, InteractiveElement as _, Stateful};

use crate::{actions::*, app_state::AppState, workspace::Workspace};

/// Register the builders of the tool tabs, for restoring a saved layout.
pub(crate) fn register_panels(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    markdown::register(cx, services_for);
    http::register(cx, services_for);
    database::register(cx, services_for);
}

/// The workspace's handlers of the tools' actions.
pub(crate) fn register_workspace_actions(
    root: Stateful<Div>,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    let root = root
        .on_action(cx.listener(|this, _: &ToggleMarkdownPreview, window, cx| {
            this.toggle_markdown_preview(window, cx)
        }))
        .on_action(cx.listener(|this, _: &SendHttpRequest, window, cx| {
            this.send_http_request_at_caret(window, cx)
        }))
        .on_action(cx.listener(
            |this, request: &crate::requests::SendHttpRequestAt, window, cx| {
                this.send_http_request(request.path.clone(), request.line, window, cx)
            },
        ))
        .on_action(cx.listener(|this, _: &ShowHttpResponses, window, cx| {
            this.show_http_responses(window, cx)
        }))
        .on_action(cx.listener(|this, _: &SelectHttpEnvironment, window, cx| {
            this.select_http_environment(window, cx)
        }));
    let root = database::register_workspace_actions(root, cx);
    ai::register_workspace_actions(root, cx)
}

/// A stable folder name for a project's tool data: the first root's name
/// and a hash of every root (FNV-1a, stable across builds).
pub fn project_dir_name(roots: &[PathBuf]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for root in roots {
        for byte in root.to_string_lossy().bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let name: String = roots
        .first()
        .and_then(|r| r.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".into())
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{name}-{:08x}", hash as u32)
}

/// The real tool services of a project.
#[derive(Clone)]
pub struct ToolServices {
    pub database: Arc<ferro_tools_db::DbToolsService>,
    pub http: Arc<ferro_tools_http::HttpClientService>,
    pub docker: Arc<ferro_tools_docker::DockerToolsService>,
    /// Stage 13: the AI Assistant (disabled unless `[ai] enabled`).
    pub ai: Arc<ferro_tools_ai::AiToolsService>,
}

/// Put the real Database Tools, HTTP Client, Docker and AI Assistant
/// services into a project's services. Creating them costs nothing (see
/// the module docs).
pub fn install(
    services: &mut Services,
    data_dir: &Path,
    settings: &ferro_settings::Settings,
) -> ToolServices {
    let roots = services.project.roots();
    let root = roots.first().cloned();
    let project_dir = project_dir_name(&roots);
    let database = Arc::new(ferro_tools_db::DbToolsService::new(
        ferro_tools_db::DbOptions {
            root: root.clone(),
            credentials_file: Some(data_dir.join("databases").join("credentials.toml")),
            page_size: settings.database.page_size,
        },
    ));
    let http = Arc::new(ferro_tools_http::HttpClientService::new(
        ferro_tools_http::HttpOptions {
            root,
            history_file: Some(
                data_dir
                    .join("http-client")
                    .join(&project_dir)
                    .join("history.json"),
            ),
            history_limit: settings.http_client.history_limit,
            timeout: std::time::Duration::from_secs(settings.http_client.timeout_secs),
            follow_redirects: settings.http_client.follow_redirects,
        },
    ));
    let docker = Arc::new(ferro_tools_docker::DockerToolsService::new(
        ferro_tools_docker::DockerOptions {
            host: settings.docker.host.clone(),
        },
    ));
    let ai = ai::create(roots.first().cloned(), data_dir, settings);
    services.database = database.clone();
    services.http = http.clone();
    services.docker = docker.clone();
    services.ai = ai.clone();
    ToolServices {
        database,
        http,
        docker,
        ai,
    }
}

/// [`install`] with the application's data folder and settings; the
/// assistant follows later settings changes.
pub fn install_from_app(services: &mut Services, cx: &mut App) -> ToolServices {
    let state = AppState::global(cx);
    let data_dir = state.paths.data_dir.clone();
    let settings = state.settings.clone();
    let tools = install(services, &data_dir, &settings);
    ai::register(&tools.ai, cx);
    tools
}

/// Where a project's SQL consoles keep their text.
pub fn consoles_dir(services: &Services, cx: &App) -> PathBuf {
    AppState::global(cx)
        .paths
        .data_dir
        .join("consoles")
        .join(project_dir_name(&services.project.roots()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_dir_names_are_stable_and_distinct() {
        let a = project_dir_name(&[PathBuf::from("/work/shop")]);
        assert_eq!(a, project_dir_name(&[PathBuf::from("/work/shop")]));
        assert!(a.starts_with("shop-"));
        assert_ne!(a, project_dir_name(&[PathBuf::from("/other/shop")]));
        assert_ne!(
            a,
            project_dir_name(&[PathBuf::from("/work/shop"), PathBuf::from("/work/lib")])
        );
    }
}
