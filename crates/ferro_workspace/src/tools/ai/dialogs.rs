//! The assistant's dialogs: what a request sends (and the consent to send
//! it), Transform Selection, and the AI Request Log.

use std::{ops::Range, sync::Arc};

use ferro_services::{
    AiEvent, AiFinish, AiLogEntry, AiRequest, AiRequestPreview, AiService, Services,
};
use ferro_tools_ai::prompt;
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputEvent, InputState},
        notification::Notification,
        spinner::Spinner,
        text::TextView,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{app_state::AppState, editor::EditorPanel};

/// The request as Markdown: headers, then the JSON body.
fn request_markdown(preview: &AiRequestPreview) -> String {
    let mut text = format!("`POST {}`\n\n", preview.endpoint);
    if !preview.headers.is_empty() {
        text.push_str("```http\n");
        for (name, value) in &preview.headers {
            text.push_str(&format!("{name}: {value}\n"));
        }
        text.push_str("```\n\n");
    }
    let ticks = if preview.body.contains("```") {
        "````"
    } else {
        "```"
    };
    text.push_str(&format!("{ticks}json\n{}\n{ticks}\n", preview.body));
    text
}

/// The attached context, one line each.
fn render_context(preview: &AiRequestPreview, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    if preview.context.is_empty() {
        return div()
            .text_sm()
            .text_color(muted)
            .child(tr("ai-consent-no-context"))
            .into_any_element();
    }
    v_flex()
        .gap_0p5()
        .children(preview.context.iter().map(|item| {
            h_flex()
                .gap_2()
                .text_sm()
                .child(Icon::from(FerroIcon::FileCode).small().text_color(muted))
                .child(item.label.clone())
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(tr_args("ai-consent-chars", &[("count", item.chars.into())])),
                )
        }))
        .into_any_element()
}

type SendFn = Box<dyn FnOnce(AiRequest, &mut Window, &mut App)>;

/// "Send this to the AI Assistant?": the provider, what is attached and,
/// on request, the exact request.
pub struct ConsentDialog {
    preview: AiRequestPreview,
    request: Option<AiRequest>,
    send: Option<SendFn>,
    show_request: bool,
    dont_ask: bool,
    focus_handle: FocusHandle,
}

impl ConsentDialog {
    pub fn preview(&self) -> &AiRequestPreview {
        &self.preview
    }

    pub fn set_show_request(&mut self, on: bool, cx: &mut Context<Self>) {
        self.show_request = on;
        cx.notify();
    }

    pub fn set_dont_ask(&mut self, on: bool, cx: &mut Context<Self>) {
        self.dont_ask = on;
        cx.notify();
    }

    /// Send the request, closing the dialog.
    pub fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(request), Some(send)) = (self.request.take(), self.send.take()) else {
            return;
        };
        if self.dont_ask {
            AppState::update_settings(cx, |s| s.ai.confirm_before_sending = false);
        }
        window.close_dialog(cx);
        send(request, window, cx);
    }
}

impl Focusable for ConsentDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ConsentDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        v_flex()
            .id("ai-consent")
            .track_focus(&self.focus_handle)
            .gap_3()
            .child(div().text_sm().child(tr_args(
                "ai-consent-destination",
                &[
                    ("provider", self.preview.provider.clone().into()),
                    ("model", self.preview.model.clone().into()),
                ],
            )))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(self.preview.endpoint.clone()),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(tr("ai-consent-attached")),
                    )
                    .child(render_context(&self.preview, cx)),
            )
            .child(
                Button::new("ai-consent-toggle-request")
                    .ghost()
                    .xsmall()
                    .label(if self.show_request {
                        tr("ai-consent-hide-request")
                    } else {
                        tr("ai-consent-show-request")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        let on = !this.show_request;
                        this.set_show_request(on, cx)
                    })),
            )
            .when(self.show_request, |el| {
                el.child(
                    div()
                        .id("ai-consent-request")
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .child(
                            TextView::markdown(
                                "ai-consent-request-body",
                                request_markdown(&self.preview),
                            )
                            .selectable(true),
                        ),
                )
            })
            .child(
                Checkbox::new("ai-consent-dont-ask")
                    .label(tr("ai-consent-dont-ask"))
                    .checked(self.dont_ask)
                    .small()
                    .on_click(
                        cx.listener(|this, checked: &bool, _, cx| this.set_dont_ask(*checked, cx)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        Button::new("ai-consent-cancel")
                            .small()
                            .label(tr("settings-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("ai-consent-send")
                            .small()
                            .primary()
                            .icon(Icon::from(FerroIcon::Send))
                            .label(tr("ai-consent-send"))
                            .on_click(cx.listener(|this, _, window, cx| this.accept(window, cx))),
                    ),
            )
    }
}

/// Ask before sending `request`; `send` runs on Send.
pub fn show_consent(
    preview: AiRequestPreview,
    request: AiRequest,
    window: &mut Window,
    cx: &mut App,
    send: impl FnOnce(AiRequest, &mut Window, &mut App) + 'static,
) -> Entity<ConsentDialog> {
    let view = cx.new(|cx| ConsentDialog {
        preview,
        request: Some(request),
        send: Some(Box::new(send)),
        show_request: false,
        dont_ask: false,
        focus_handle: cx.focus_handle(),
    });
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("ai-consent-title"))
            .w(px(620.))
            .child(content.clone())
    });
    view.read(cx).focus_handle.clone().focus(window, cx);
    view
}

// ---------------------------------------------------------------------------
// Transform Selection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransformState {
    Idle,
    Streaming,
    Done,
    Failed(String),
}

/// Rewrite the selection as instructed: the rewrite streams in, Replace
/// puts it in place of the selection (one undoable edit).
pub struct TransformDialog {
    services: Services,
    editor: WeakEntity<EditorPanel>,
    range: Range<usize>,
    /// The selection when the dialog opened.
    original: String,
    context: prompt::FileContext,
    before: String,
    after: String,
    instruction: Entity<InputState>,
    result: String,
    state: TransformState,
    show_request: bool,
    task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl TransformDialog {
    pub fn new(
        services: Services,
        editor: Entity<EditorPanel>,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (context, before, after) = {
            let e = editor.read(cx);
            let text = e.text(cx).unwrap_or_default();
            let selected = text.get(range.clone()).unwrap_or_default().to_string();
            let before = text.get(..range.start).unwrap_or_default().to_string();
            let after = text.get(range.end..).unwrap_or_default().to_string();
            (super::file_context(&services, e, selected), before, after)
        };
        let instruction =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("ai-transform-placeholder")));
        let subscriptions = vec![cx.subscribe_in(
            &instruction,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.generate(window, cx);
                }
            },
        )];
        Self {
            services,
            editor: editor.downgrade(),
            range,
            original: context.text.clone(),
            context,
            before,
            after,
            instruction,
            result: String::new(),
            state: TransformState::Idle,
            show_request: false,
            task: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn result(&self) -> &str {
        &self.result
    }

    pub fn state(&self) -> &TransformState {
        &self.state
    }

    pub fn set_instruction(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.instruction
            .update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
    }

    fn request(&self, cx: &App) -> Option<AiRequest> {
        let instruction = self.instruction.read(cx).value().trim().to_string();
        (!instruction.is_empty()).then(|| {
            prompt::transform_request(&self.context, &instruction, &self.before, &self.after)
        })
    }

    /// Ask for the rewrite. The dialog is the consent: the user typed the
    /// instruction and pressed Generate, and the request is one click away.
    pub fn generate(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.request(cx) else {
            return;
        };
        self.result.clear();
        self.state = TransformState::Streaming;
        let events = self.services.ai.send(request);
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut text = String::new();
            let mut outcome = Err(tr("ai-chat-cancelled").to_string());
            while let Ok(event) = events.recv().await {
                match event {
                    AiEvent::Text(t) => {
                        text.push_str(&t);
                        let shown = prompt::strip_code_fence(&text);
                        if this
                            .update(cx, |this, cx| {
                                this.result = shown;
                                cx.notify();
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    AiEvent::Done(AiFinish::Refused(why)) => {
                        outcome = Err(if why.is_empty() {
                            tr("ai-answer-refused").to_string()
                        } else {
                            tr_args("ai-answer-refused-why", &[("why", why.into())]).to_string()
                        });
                        break;
                    }
                    AiEvent::Done(_) => {
                        outcome = Ok(());
                        break;
                    }
                    AiEvent::Error(err) => {
                        outcome = Err(err);
                        break;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.task = None;
                this.result = prompt::strip_code_fence(&text);
                this.state = match outcome {
                    Ok(()) => TransformState::Done,
                    Err(err) => TransformState::Failed(err),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.task.take().is_some() {
            self.state = TransformState::Failed(tr("ai-chat-stopped").to_string());
            cx.notify();
        }
    }

    /// Put the rewrite in place of the selection, if the text there did not
    /// change meanwhile.
    pub fn replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.upgrade() else {
            window.close_dialog(cx);
            return;
        };
        let current = editor
            .read(cx)
            .text(cx)
            .and_then(|t| t.get(self.range.clone()).map(str::to_string));
        if current.as_deref() != Some(self.original.as_str()) {
            window.push_notification(Notification::warning(tr("ai-transform-changed")), cx);
            return;
        }
        let range = self.range.clone();
        let text = self.result.clone();
        window.close_dialog(cx);
        editor.update(cx, |editor, cx| {
            editor.select(range, window, cx);
            editor.replace_selection(text, window, cx);
        });
    }
}

impl Focusable for TransformDialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.instruction.read(cx).focus_handle(cx)
    }
}

impl Render for TransformDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let streaming = self.state == TransformState::Streaming;
        let has_instruction = !self.instruction.read(cx).value().trim().is_empty();
        let preview = if self.show_request {
            self.request(cx)
                .and_then(|r| self.services.ai.preview(&r).ok())
        } else {
            None
        };
        let result = (!self.result.is_empty()).then(|| {
            div()
                .id("ai-transform-result")
                .max_h(px(360.))
                .overflow_y_scroll()
                .child(TextView::markdown(
                    "ai-transform-result-text",
                    format!(
                        "```{}\n{}\n```",
                        self.context.language,
                        self.result.trim_end_matches('\n')
                    ),
                ))
        });
        v_flex()
            .gap_3()
            .child(div().text_xs().text_color(muted).child(tr_args(
                "ai-transform-selection",
                &[
                    ("file", self.context.label.clone().into()),
                    ("count", self.original.chars().count().into()),
                ],
            )))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().child(
                            Input::new(&self.instruction)
                                .small()
                                .aria_label(tr("ai-transform-placeholder")),
                        ),
                    )
                    .child(if streaming {
                        Button::new("ai-transform-stop")
                            .small()
                            .icon(Icon::from(FerroIcon::Stop))
                            .label(tr("ai-chat-stop"))
                            .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
                    } else {
                        Button::new("ai-transform-generate")
                            .small()
                            .icon(Icon::from(FerroIcon::Ai))
                            .label(tr("ai-transform-generate"))
                            .disabled(!has_instruction)
                            .on_click(cx.listener(|this, _, window, cx| this.generate(window, cx)))
                    }),
            )
            .when(streaming && self.result.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(Spinner::new().small())
                        .child(tr("ai-chat-thinking")),
                )
            })
            .when_some(result, |el, result| el.child(result))
            .when_some(
                match &self.state {
                    TransformState::Failed(err) => Some(err.clone()),
                    _ => None,
                },
                |el, err| el.child(div().text_sm().text_color(danger).child(err)),
            )
            .child(
                Button::new("ai-transform-toggle-request")
                    .ghost()
                    .xsmall()
                    .label(if self.show_request {
                        tr("ai-consent-hide-request")
                    } else {
                        tr("ai-consent-show-request")
                    })
                    .disabled(!has_instruction)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_request = !this.show_request;
                        cx.notify();
                    })),
            )
            .when_some(preview, |el, preview| {
                el.child(
                    div()
                        .id("ai-transform-request")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .child(
                            TextView::markdown(
                                "ai-transform-request-body",
                                request_markdown(&preview),
                            )
                            .selectable(true),
                        ),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1())
                    .child(
                        Button::new("ai-transform-cancel")
                            .small()
                            .label(tr("settings-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("ai-transform-replace")
                            .small()
                            .primary()
                            .label(tr("ai-transform-replace"))
                            .disabled(
                                self.state != TransformState::Done || self.result.trim().is_empty(),
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.replace(window, cx))),
                    ),
            )
    }
}

pub fn show_transform(
    services: Services,
    editor: Entity<EditorPanel>,
    range: Range<usize>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TransformDialog> {
    let view = cx.new(|cx| TransformDialog::new(services, editor, range, window, cx));
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("action-ai-transform-selection"))
            .w(px(680.))
            .child(content.clone())
    });
    let input = view.read(cx).instruction.clone();
    input.update(cx, |i, cx| i.focus(window, cx));
    view
}

// ---------------------------------------------------------------------------
// AI Request Log
// ---------------------------------------------------------------------------

/// Every request of the session: when, what for, where to, and exactly
/// what was sent.
pub struct RequestLogDialog {
    ai: Arc<dyn AiService>,
    entries: Vec<AiLogEntry>,
    selected: Option<u64>,
    focus_handle: FocusHandle,
}

impl RequestLogDialog {
    pub fn entries(&self) -> &[AiLogEntry] {
        &self.entries
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.entries = self.ai.log();
        self.entries.reverse();
        if self.selected.is_none() {
            self.selected = self.entries.first().map(|e| e.id);
        }
        cx.notify();
    }

    pub fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        self.selected = Some(id);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.ai.clear_log();
        self.selected = None;
        self.refresh(cx);
    }
}

impl Focusable for RequestLogDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn feature_label(entry: &AiLogEntry) -> SharedString {
    tr(&format!("ai-feature-{}", entry.feature.id()))
}

impl Render for RequestLogDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, selected_bg, danger) = (
            theme.muted_foreground,
            theme.border,
            theme.list_active,
            theme.danger,
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or_default();
        let selected = self
            .selected
            .and_then(|id| self.entries.iter().find(|e| e.id == id))
            .cloned();
        let list =
            v_flex()
                .id("ai-log-list")
                .w(px(260.))
                .h_full()
                .overflow_y_scroll()
                .border_r_1()
                .border_color(border)
                .when(self.entries.is_empty(), |el| {
                    el.child(components::empty_state(
                        FerroIcon::RequestLog,
                        tr("ai-log-empty"),
                        None,
                        cx,
                    ))
                })
                .children(self.entries.iter().map(|entry| {
                    let id = entry.id;
                    let failed = matches!(entry.outcome, Some(Err(_)));
                    v_flex()
                        .id(SharedString::from(format!("ai-log-{id}")))
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .when(self.selected == Some(id), |el| el.bg(selected_bg))
                        .child(
                            h_flex()
                                .gap_2()
                                .text_sm()
                                .child(feature_label(entry))
                                .child(div().flex_1())
                                .child(div().text_xs().text_color(muted).child(
                                    crate::panels::common::relative_time(entry.timestamp, now),
                                )),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if failed { danger } else { muted })
                                .child(match &entry.outcome {
                                    None => tr("ai-log-pending").to_string(),
                                    Some(Ok(chars)) => {
                                        tr_args("ai-log-received", &[("count", (*chars).into())])
                                            .to_string()
                                    }
                                    Some(Err(err)) => err.clone(),
                                }),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
                }));
        let detail = match selected {
            Some(entry) => v_flex()
                .id("ai-log-detail")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_y_scroll()
                .p_2()
                .gap_2()
                .child(div().text_sm().child(format!(
                    "{} · {}",
                    entry.request.provider, entry.request.model
                )))
                .child(render_context(&entry.request, cx))
                .child(
                    TextView::markdown(
                        SharedString::from(format!("ai-log-body-{}", entry.id)),
                        request_markdown(&entry.request),
                    )
                    .selectable(true),
                )
                .into_any_element(),
            None => div().flex_1().into_any_element(),
        };
        v_flex()
            .id("ai-request-log")
            .track_focus(&self.focus_handle)
            .gap_2()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("ai-log-description")),
            )
            .child(
                h_flex()
                    .h(px(460.))
                    .border_1()
                    .border_color(border)
                    .child(list)
                    .child(detail),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("ai-log-clear")
                            .small()
                            .label(tr("ai-log-clear"))
                            .disabled(self.entries.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                    )
                    .child(
                        Button::new("ai-log-refresh")
                            .small()
                            .label(tr("ai-log-refresh"))
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("ai-log-close")
                            .small()
                            .label(tr("ai-log-close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}

pub fn show_request_log(
    ai: Arc<dyn AiService>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<RequestLogDialog> {
    let view = cx.new(|cx| {
        let mut dialog = RequestLogDialog {
            ai,
            entries: Vec::new(),
            selected: None,
            focus_handle: cx.focus_handle(),
        };
        dialog.refresh(cx);
        dialog
    });
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(tr("action-ai-show-request-log"))
            .w(px(900.))
            .child(content.clone())
    });
    view.read(cx).focus_handle.clone().focus(window, cx);
    view
}
