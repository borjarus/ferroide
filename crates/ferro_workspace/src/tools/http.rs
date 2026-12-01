//! The HTTP Client in the window (Stage 12).
//!
//! A `.http` / `.rest` file shows a ▶ icon at each request; it, Send HTTP
//! Request (VS Code / Zed / Sublime: Ctrl+Alt+R) and Run at Caret send the
//! request with the editor's text, unsaved edits included, in the selected
//! environment (`http-client.env.json`). The response opens in the **HTTP
//! Responses** tab: status, time and size, the body highlighted by its
//! content type (JSON pretty-printed), the headers, the request as sent,
//! and the project's history of requests.

use std::path::{Path, PathBuf};

use ferro_services::{HttpExchange, Services};
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        dock::{
            BasePanel, DockPlacement, Panel, PanelControl, PanelEvent, PanelInfo, PanelState,
            panel_handle, register_panel,
        },
        h_flex,
        input::{Editor, EditorState},
        menu::{DropdownMenu as _, PopupMenuItem},
        notification::Notification,
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{panels::common, requests::SendHttpRequestAt, workspace::Workspace};

pub const HTTP_RESPONSES_PANEL: &str = "ferro.http-responses";

/// Whether `path` is an HTTP Client file.
pub fn is_http_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("http" | "rest")
    )
}

/// The tabs of a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseTab {
    Body,
    Headers,
    Request,
}

pub struct HttpResponsesPanel {
    services: Services,
    history: Vec<HttpExchange>,
    /// The history is read when the tab is first shown.
    history_loaded: bool,
    selected: Option<usize>,
    /// A request on its way: (method, URL).
    sending: Option<(String, String)>,
    tab: ResponseTab,
    /// The selected response's body, read-only and highlighted.
    body: Option<Entity<EditorState>>,
    body_for: Option<u64>,
    /// The environment requests are sent with.
    pub(crate) environment: Option<String>,
    focus_handle: FocusHandle,
    _send: Task<()>,
}

/// Format a body for reading: pretty JSON, other text as received.
pub fn display_body(exchange: &HttpExchange) -> String {
    let Ok(response) = &exchange.response else {
        return String::new();
    };
    if response.binary {
        return tr_args(
            "tools-http-binary-body",
            &[
                ("size", format_size(response.size).into()),
                ("type", response.content_type.clone().into()),
            ],
        )
        .to_string();
    }
    if exchange.body_language() == "json"
        && response.body.len() < 8 * 1024 * 1024
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(&response.body)
        && let Ok(pretty) = serde_json::to_string_pretty(&value)
    {
        return pretty;
    }
    response.body.clone()
}

/// `512 B`, `1.5 KB`, `2.0 MB`.
pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

impl HttpResponsesPanel {
    pub fn new(services: Services, cx: &mut Context<Self>) -> Self {
        Self {
            selected: None,
            history: Vec::new(),
            history_loaded: false,
            services,
            sending: None,
            tab: ResponseTab::Body,
            body: None,
            body_for: None,
            environment: None,
            focus_handle: cx.focus_handle(),
            _send: Task::ready(()),
        }
    }

    pub fn history(&self) -> &[HttpExchange] {
        &self.history
    }

    fn load_history(&mut self) {
        if !self.history_loaded {
            self.history_loaded = true;
            self.history = self.services.http.history();
            if self.selected.is_none() && !self.history.is_empty() {
                self.selected = Some(0);
            }
        }
    }

    pub fn selected_exchange(&self) -> Option<&HttpExchange> {
        self.selected.and_then(|ix| self.history.get(ix))
    }

    pub fn is_sending(&self) -> bool {
        self.sending.is_some()
    }

    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = Some(ix);
        cx.notify();
    }

    pub fn set_tab(&mut self, tab: ResponseTab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    /// Send the request at `line` of `path` with `text` (the editor's).
    pub fn send(
        &mut self,
        path: PathBuf,
        text: String,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let summary = self
            .services
            .http
            .requests(&text)
            .into_iter()
            .filter(|r| r.line <= line)
            .max_by_key(|r| r.line)
            .map(|r| (r.method, r.url));
        self.sending = Some(summary.unwrap_or_default());
        cx.notify();
        let request = self
            .services
            .http
            .send(&path, text, line, self.environment.clone());
        self._send = cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.sending = None;
                match result {
                    Ok(exchange) => {
                        if !exchange.unresolved.is_empty() {
                            window.push_notification(
                                Notification::warning(
                                    tr_args(
                                        "tools-http-unresolved",
                                        &[("names", exchange.unresolved.join(", ").into())],
                                    )
                                    .to_string(),
                                ),
                                cx,
                            );
                        }
                        this.history = this.services.http.history();
                        this.history_loaded = true;
                        this.selected = this
                            .history
                            .iter()
                            .position(|e| e.id == exchange.id)
                            .or(Some(0));
                        if this.history.is_empty() {
                            this.history.push(exchange);
                            this.selected = Some(0);
                        }
                        this.tab = ResponseTab::Body;
                    }
                    Err(err) => window.push_notification(
                        Notification::error(
                            tr_args("tools-http-failed", &[("error", format!("{err:#}").into())])
                                .to_string(),
                        ),
                        cx,
                    ),
                }
                cx.notify();
            });
        });
    }

    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.services.http.clear_history();
        self.history.clear();
        self.selected = None;
        self.body = None;
        self.body_for = None;
        cx.notify();
    }

    /// The body editor of the selected exchange, made when it changes.
    fn body_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<EditorState>> {
        let exchange = self.selected_exchange()?.clone();
        if self.body_for != Some(exchange.id) || self.body.is_none() {
            let text = display_body(&exchange);
            let language = language_id(exchange.body_language());
            let state = cx.new(|cx| {
                let mut state = EditorState::new(window, cx)
                    .language(language)
                    .line_number(true)
                    .searchable(true)
                    .default_value(text);
                state.set_readonly(true, cx);
                state
            });
            self.body = Some(state);
            self.body_for = Some(exchange.id);
        }
        self.body.clone()
    }
}

/// The FerroIDE language id of a body language (`json` → the JSON pack).
fn language_id(language: &str) -> SharedString {
    let probe = PathBuf::from(format!(
        "response.{}",
        match language {
            "javascript" => "js",
            other => other,
        }
    ));
    crate::languages::language_for(&probe)
}

fn status_color(status: u16, cx: &App) -> gpui_kit::Hsla {
    let theme = cx.theme();
    match status {
        200..=299 => theme.success,
        300..=399 => theme.info,
        400..=499 => theme.warning,
        _ => theme.danger,
    }
}

impl BasePanel for HttpResponsesPanel {
    fn panel_name(&self) -> &'static str {
        HTTP_RESPONSES_PANEL
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        PanelState {
            panel_name: HTTP_RESPONSES_PANEL.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(serde_json::Value::Null),
        }
    }
}

impl Panel for HttpResponsesPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr("tools-http-responses"))
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Http).small().text_color(muted))
            .child(tr("tools-http-responses"))
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for HttpResponsesPanel {}

impl Focusable for HttpResponsesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for HttpResponsesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load_history();
        let body_editor = self.body_editor(window, cx);
        let theme = cx.theme();
        let (muted, border, selected_bg, hover_bg, danger, background, mono) = (
            theme.muted_foreground,
            theme.border,
            theme.list_active,
            theme.list_hover,
            theme.danger,
            theme.background,
            theme.mono_font_family.clone(),
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or_default();

        // History, newest first.
        let history = v_flex()
            .id("http-history")
            .w(px(280.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(border)
            .children(self.history.iter().enumerate().map(|(ix, exchange)| {
                let (status, color) = match &exchange.response {
                    Ok(r) => (r.status.to_string(), status_color(r.status, cx)),
                    Err(_) => ("ERR".to_string(), danger),
                };
                let url = exchange.request.url.clone();
                h_flex()
                    .id(("http-history-row", ix))
                    .px_2()
                    .py_1()
                    .gap_2()
                    .text_xs()
                    .cursor_pointer()
                    .when(Some(ix) == self.selected, |el| el.bg(selected_bg))
                    .hover(|el| el.bg(hover_bg))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.select(ix, cx)))
                    .child(div().w(px(30.)).flex_none().text_color(color).child(status))
                    .child(
                        div()
                            .w(px(46.))
                            .flex_none()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(exchange.request.method.clone()),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(url))
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .child(common::relative_time(exchange.timestamp, now)),
                    )
            }));

        let environments = self
            .selected_exchange()
            .map(|e| self.services.http.environments(&e.file))
            .unwrap_or_default();
        let env_label = self
            .environment
            .clone()
            .unwrap_or_else(|| tr("tools-http-no-environment").to_string());
        let this = cx.entity().downgrade();
        let toolbar = common::toolbar("http-toolbar", cx)
            .child(
                common::tool_button("http-rerun", FerroIcon::Send, tr("tools-http-rerun"))
                    .disabled(self.selected_exchange().is_none() || self.sending.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(exchange) = this.selected_exchange().cloned() {
                            window.dispatch_action(
                                Box::new(SendHttpRequestAt {
                                    path: exchange.file.clone(),
                                    line: exchange.line,
                                }),
                                cx,
                            );
                        }
                    })),
            )
            .child(
                Button::new("http-environment")
                    .xsmall()
                    .ghost()
                    .label(tr_args(
                        "tools-http-environment",
                        &[("name", env_label.into())],
                    ))
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, _, _| {
                        let set = |name: Option<String>| {
                            let this = this.clone();
                            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                let name = name.clone();
                                let _ = this.update(cx, |this, cx| {
                                    this.environment = name;
                                    cx.notify();
                                });
                            }
                        };
                        menu = menu.item(
                            PopupMenuItem::new(tr("tools-http-no-environment")).on_click(set(None)),
                        );
                        for env in &environments {
                            menu = menu.item(
                                PopupMenuItem::new(SharedString::from(env.clone()))
                                    .on_click(set(Some(env.clone()))),
                            );
                        }
                        menu
                    }),
            )
            .child(div().flex_1())
            .when_some(self.sending.clone(), |el, (method, url)| {
                el.child(
                    h_flex()
                        .gap_1()
                        .child(Spinner::new().xsmall())
                        .child(tr_args(
                            "tools-http-sending",
                            &[("method", method.into()), ("url", url.into())],
                        )),
                )
            })
            .child(
                common::tool_button("http-clear", FerroIcon::Delete, tr("tools-http-clear"))
                    .disabled(self.history.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.clear_history(cx))),
            );

        let detail = match self.selected_exchange().cloned() {
            None => components::empty_state(FerroIcon::Http, tr("tools-http-empty"), None, cx)
                .into_any_element(),
            Some(exchange) => {
                let header = match &exchange.response {
                    Ok(r) => h_flex()
                        .gap_3()
                        .child(
                            div()
                                .text_color(status_color(r.status, cx))
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(format!("{} {}", r.status, r.reason)),
                        )
                        .child(
                            div()
                                .text_color(muted)
                                .child(format!("{} ms", exchange.elapsed_ms)),
                        )
                        .child(div().text_color(muted).child(format_size(r.size)))
                        .child(div().text_color(muted).child(r.version.clone()))
                        .when_some(r.saved_to.clone(), |el, path| {
                            el.child(div().text_color(muted).truncate().child(tr_args(
                                "tools-http-saved-to",
                                &[("path", path.display().to_string().into())],
                            )))
                        }),
                    Err(err) => h_flex()
                        .gap_3()
                        .child(div().text_color(danger).child(err.clone()))
                        .child(
                            div()
                                .text_color(muted)
                                .child(format!("{} ms", exchange.elapsed_ms)),
                        ),
                };
                let tab_button =
                    |id: &'static str, tab: ResponseTab, key: &str, cx: &mut Context<Self>| {
                        Button::new(id)
                            .xsmall()
                            .ghost()
                            .label(tr(key))
                            .selected(self.tab == tab)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx)))
                    };
                let headers_list = |headers: &[(String, String)]| {
                    v_flex()
                        .id("http-headers")
                        .p_2()
                        .gap_1()
                        .overflow_y_scroll()
                        .children(headers.iter().enumerate().map(|(ix, (n, v))| {
                            h_flex()
                                .id(("http-header", ix))
                                .gap_2()
                                .text_sm()
                                .child(
                                    div()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .child(format!("{n}:")),
                                )
                                .child(div().child(v.clone()))
                        }))
                };
                let content = match self.tab {
                    ResponseTab::Body => match (&exchange.response, body_editor) {
                        (Ok(_), Some(editor)) => div()
                            .size_full()
                            .child(Editor::new(&editor).h_full().bordered(false))
                            .into_any_element(),
                        _ => div().into_any_element(),
                    },
                    ResponseTab::Headers => match &exchange.response {
                        Ok(r) => headers_list(&r.headers).into_any_element(),
                        Err(_) => div().into_any_element(),
                    },
                    ResponseTab::Request => v_flex()
                        .size_full()
                        .child(
                            div()
                                .p_2()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(format!(
                                    "{} {}",
                                    exchange.request.method, exchange.request.url
                                )),
                        )
                        .child(headers_list(&exchange.request.headers))
                        .when(!exchange.request.body.is_empty(), |el| {
                            el.child(
                                div()
                                    .p_2()
                                    .text_sm()
                                    .font_family(mono.clone())
                                    .child(exchange.request.body.clone()),
                            )
                        })
                        .into_any_element(),
                };
                v_flex()
                    .size_full()
                    .child(
                        v_flex()
                            .px_2()
                            .py_1()
                            .gap_1()
                            .border_b_1()
                            .border_color(border)
                            .child(div().text_sm().truncate().child(format!(
                                "{} {}",
                                exchange.request.method, exchange.request.url
                            )))
                            .child(header.text_sm())
                            .child(
                                h_flex()
                                    .gap_1()
                                    .child(tab_button(
                                        "http-tab-body",
                                        ResponseTab::Body,
                                        "tools-http-tab-body",
                                        cx,
                                    ))
                                    .child(tab_button(
                                        "http-tab-headers",
                                        ResponseTab::Headers,
                                        "tools-http-tab-headers",
                                        cx,
                                    ))
                                    .child(tab_button(
                                        "http-tab-request",
                                        ResponseTab::Request,
                                        "tools-http-tab-request",
                                        cx,
                                    )),
                            ),
                    )
                    .child(div().flex_1().min_h_0().child(content))
                    .into_any_element()
            }
        };

        v_flex()
            .id("http-responses")
            .track_focus(&self.focus_handle)
            .aria_label(tr("tools-http-responses"))
            .size_full()
            .bg(background)
            .child(toolbar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(history)
                    .child(div().flex_1().min_w_0().h_full().child(detail)),
            )
    }
}

pub(crate) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, HTTP_RESPONSES_PANEL, move |ctx, _, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        panel_handle(cx.new(|cx| HttpResponsesPanel::new(services, cx)))
    });
}

impl Workspace {
    /// The HTTP Responses tab, opened if needed.
    pub fn http_responses(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<HttpResponsesPanel> {
        if let Some(panel) =
            crate::vcs::diff_view::find_panel_entity::<HttpResponsesPanel>(self, cx, |_| true)
        {
            let id = gpui_kit::component::dock::PanelId::from(panel.entity_id());
            self.dock_area
                .update(cx, |area, cx| area.select_panel(id, window, cx));
            return panel;
        }
        let services = self.services.clone();
        let panel = cx.new(|cx| HttpResponsesPanel::new(services, cx));
        // Beside the editor, so the request and its response show together.
        let group = self.active_editor_entity().and_then(|editor| {
            self.dock_area
                .read(cx)
                .layout(DockPlacement::Center)?
                .find_panel_node(gpui_kit::component::dock::PanelId::from(editor.entity_id()))
        });
        let id = gpui_kit::component::dock::PanelId::from(panel.entity_id());
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(
                panel_handle(panel.clone()),
                DockPlacement::Center,
                None,
                window,
                cx,
            );
            if let Some(node) = group {
                area.move_panel(
                    id,
                    gpui_kit::component::dock::InsertTarget::Split {
                        node,
                        placement: gpui_kit::component::Placement::Right,
                        size: None,
                    },
                    window,
                    cx,
                );
            }
        });
        panel
    }

    /// Send the request at `line` of the `.http` file `path`.
    pub fn send_http_request(
        &mut self,
        path: PathBuf,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = crate::editor::open_text(&path, cx);
        let editor = self.active_editor_entity();
        let panel = self.http_responses(window, cx);
        let project = self.services.project.clone();
        match text {
            Some(text) => panel.update(cx, |p, cx| p.send(path, text, line, window, cx)),
            None => {
                let read = project.read_file(&path);
                cx.spawn_in(window, async move |_, cx| {
                    if let Ok(text) = read.await {
                        let _ = panel
                            .update_in(cx, |p, window, cx| p.send(path, text, line, window, cx));
                    }
                })
                .detach();
            }
        }
        // Keep typing in the request.
        if let Some(editor) = editor {
            editor.focus_handle(cx).focus(window, cx);
        }
    }

    /// Send HTTP Request: the request at the caret of the active `.http`
    /// file.
    pub fn send_http_request_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.active_editor_entity().and_then(|editor| {
            let editor = editor.read(cx);
            let path = editor.path().to_path_buf();
            is_http_file(&path).then(|| (path, editor.caret(cx).map_or(0, |c| c.line)))
        });
        match found {
            Some((path, line)) => self.send_http_request(path, line, window, cx),
            None => self.notify_info("tools-http-not-http", window, cx),
        }
    }

    /// Show the HTTP Responses tab.
    pub fn show_http_responses(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = self.http_responses(window, cx);
        panel.focus_handle(cx).focus(window, cx);
    }

    /// Select HTTP Environment: a dialog listing the environments of the
    /// active file's `http-client.env.json` files.
    pub fn select_http_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let file = self
            .active_editor_entity()
            .map(|e| e.read(cx).path().to_path_buf())
            .filter(|p| is_http_file(p))
            .or_else(|| {
                self.services
                    .project
                    .roots()
                    .first()
                    .map(|r| r.join("requests.http"))
            });
        let Some(file) = file else { return };
        let environments = self.services.http.environments(&file);
        let panel = self.http_responses(window, cx);
        let current = panel.read(cx).environment.clone();
        let choices: Vec<Option<String>> = std::iter::once(None)
            .chain(environments.into_iter().map(Some))
            .collect();
        window.open_dialog(cx, move |dialog, _, _| {
            let mut list = v_flex().gap_1();
            for (ix, choice) in choices.iter().enumerate() {
                let label: SharedString = match choice {
                    Some(name) => name.clone().into(),
                    None => tr("tools-http-no-environment"),
                };
                let panel = panel.clone();
                let choice = choice.clone();
                list = list.child(
                    Button::new(("http-env-choice", ix))
                        .small()
                        .ghost()
                        .w_full()
                        .label(label)
                        .selected(choice == current)
                        .on_click(move |_, window, cx| {
                            let choice = choice.clone();
                            panel.update(cx, |p, cx| {
                                p.environment = choice;
                                cx.notify();
                            });
                            window.close_dialog(cx);
                        }),
                );
            }
            dialog
                .title(tr("action-select-http-environment"))
                .w(px(360.))
                .child(list)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferro_services::{HttpResponse, SentRequest};

    fn exchange(content_type: &str, body: &str) -> HttpExchange {
        HttpExchange {
            id: 1,
            file: PathBuf::from("a.http"),
            line: 0,
            name: None,
            environment: None,
            request: SentRequest::default(),
            response: Ok(HttpResponse {
                status: 200,
                body: body.into(),
                content_type: content_type.into(),
                size: body.len() as u64,
                ..Default::default()
            }),
            elapsed_ms: 3,
            timestamp: 0,
            unresolved: Vec::new(),
        }
    }

    #[test]
    fn json_bodies_are_pretty_printed() {
        let e = exchange("application/json", r#"{"a":[1,2]}"#);
        assert_eq!(display_body(&e), "{\n  \"a\": [\n    1,\n    2\n  ]\n}");
        let e = exchange("text/plain", "plain");
        assert_eq!(display_body(&e), "plain");
        let e = exchange("application/json", "{broken");
        assert_eq!(display_body(&e), "{broken");
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(12), "12 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn http_files() {
        assert!(is_http_file(Path::new("api/requests.http")));
        assert!(is_http_file(Path::new("x.REST")));
        assert!(!is_http_file(Path::new("x.json")));
    }
}
