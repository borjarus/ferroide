//! The AI Assistant tool window: a chat with project context.
//!
//! Every question carries the project's top-level layout and, while
//! "Include the active file" is ticked, the active editor's text (unsaved
//! edits included, cut to `[ai] max_context_chars`) — unless the file is
//! excluded, which the chat says. Answers stream in as Markdown. Earlier
//! turns go with each question, as they were sent; New Chat forgets them.

use ferro_services::{
    AiContextItem, AiEvent, AiFinish, AiMessage, AiRequest, AiRole, AiStatus, ProjectEvent,
    Services,
};
use ferro_tools_ai::prompt;
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
        spinner::Spinner,
        text::TextView,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use crate::{app_state::AppState, editor::EditorPanel, requests::OpenAiSettings};

/// How an answer is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryState {
    Streaming,
    Done(AiFinish),
    Stopped,
    Failed(String),
}

/// One turn of the conversation.
#[derive(Debug, Clone)]
pub struct ChatEntry {
    pub role: AiRole,
    /// What the conversation shows: the question as typed, or the answer.
    pub text: String,
    /// The user's turn as sent (with the attached files), for later turns.
    pub sent: String,
    /// What the question carried.
    pub context: Vec<AiContextItem>,
    pub state: EntryState,
}

pub struct AiChatView {
    services: Services,
    entries: Vec<ChatEntry>,
    input: Entity<TextareaState>,
    /// Attach the active editor's file to questions.
    include_file: bool,
    active: Option<WeakEntity<EditorPanel>>,
    /// The project's top-level entries, read for the first question.
    overview: Option<String>,
    answering: Option<Task<()>>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

pub fn build(services: Services, window: &mut Window, cx: &mut App) -> gpui_kit::AnyView {
    cx.new(|cx| AiChatView::new(services, window, cx)).into()
}

impl AiChatView {
    pub fn new(services: Services, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(tr("ai-chat-placeholder"))
                .auto_grow(2, 10)
        });
        let subscriptions =
            vec![
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    // Enter sends; Shift+Enter is a new line.
                    if let InputEvent::PressEnter { shift: false, .. } = event {
                        this.send_input(window, cx);
                    }
                }),
            ];
        // A new top-level entry changes the overview.
        let events = services.project.subscribe();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if matches!(
                    event,
                    ProjectEvent::Added(_) | ProjectEvent::Removed(_) | ProjectEvent::RootsChanged
                ) && this.update(cx, |this, _| this.overview = None).is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            services,
            entries: Vec::new(),
            input,
            include_file: true,
            active: None,
            overview: None,
            answering: None,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn entries(&self) -> &[ChatEntry] {
        &self.entries
    }

    pub fn is_answering(&self) -> bool {
        self.answering.is_some()
    }

    pub fn include_file(&self) -> bool {
        self.include_file
    }

    pub fn set_include_file(&mut self, on: bool, cx: &mut Context<Self>) {
        self.include_file = on;
        cx.notify();
    }

    pub fn set_active_editor(
        &mut self,
        editor: Option<Entity<EditorPanel>>,
        cx: &mut Context<Self>,
    ) {
        self.active = editor.map(|e| e.downgrade());
        cx.notify();
    }

    fn active_editor(&self) -> Option<Entity<EditorPanel>> {
        self.active.as_ref().and_then(WeakEntity::upgrade)
    }

    pub fn set_input(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.set_value(text.to_string(), window, cx)
        });
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Forget the conversation.
    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.answering = None;
        self.entries.clear();
        cx.notify();
    }

    /// Stop the answer being written.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if self.answering.take().is_some() {
            if let Some(entry) = self.entries.last_mut()
                && entry.state == EntryState::Streaming
            {
                entry.state = EntryState::Stopped;
            }
            cx.notify();
        }
    }

    /// Earlier turns that got an answer, as they were sent.
    pub fn history(&self) -> Vec<AiMessage> {
        let mut messages = Vec::new();
        for pair in self.entries.chunks(2) {
            let [question, answer] = pair else { continue };
            if matches!(answer.state, EntryState::Done(_)) && !answer.text.trim().is_empty() {
                messages.push(AiMessage::user(question.sent.clone()));
                messages.push(AiMessage::assistant(answer.text.clone()));
            }
        }
        messages
    }

    /// The project's name and top-level entries.
    fn overview_task(&self, cx: &mut Context<Self>) -> Task<String> {
        if let Some(overview) = self.overview.clone() {
            return Task::ready(overview);
        }
        let name = self.services.project.name();
        let reads: Vec<_> = self
            .services
            .project
            .roots()
            .iter()
            .map(|root| self.services.project.children(root))
            .collect();
        let ai = self.services.ai.clone();
        cx.background_spawn(async move {
            let mut entries = Vec::new();
            for read in reads {
                for entry in read.await.unwrap_or_default() {
                    // Excluded entries are not even named.
                    if ai.is_excluded(&entry.path) {
                        continue;
                    }
                    entries.push(if entry.is_dir() {
                        format!("{}/", entry.name)
                    } else {
                        entry.name
                    });
                }
            }
            prompt::project_overview(&name, &entries)
        })
    }

    /// Ask what is in the input.
    pub fn send_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let question = self.input.read(cx).value().trim().to_string();
        if question.is_empty() || self.answering.is_some() {
            return;
        }
        if let Some(message) = super::unavailable_message(&*self.services.ai) {
            self.entries.push(ChatEntry {
                role: AiRole::Assistant,
                text: String::new(),
                sent: String::new(),
                context: Vec::new(),
                state: EntryState::Failed(message),
            });
            cx.notify();
            return;
        }
        // The active file, unless it is excluded.
        let mut files = Vec::new();
        if self.include_file
            && let Some(editor) = self.active_editor()
        {
            let editor = editor.read(cx);
            if !self.services.ai.is_excluded(editor.path())
                && let Some(text) = editor.text(cx)
            {
                files.push(super::file_context(&self.services, editor, text));
            }
        }
        let history = self.history();
        let max = AppState::settings(cx).ai.max_context_chars;
        let overview = self.overview_task(cx);
        self.set_input("", window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let overview = overview.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.overview = Some(overview.clone());
                let request = prompt::chat_request(&overview, &history, &question, &files, max);
                this.ask(request, question, window, cx);
            });
        })
        .detach();
    }

    /// Send `request` (after the user agreed), showing `shown` as the
    /// question.
    pub fn ask(
        &mut self,
        request: AiRequest,
        shown: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.answering.is_some() {
            self.stop(cx);
        }
        let view = cx.entity().downgrade();
        let ai = self.services.ai.clone();
        super::with_consent(ai, request, window, cx, move |request, _, cx| {
            let _ = view.update(cx, |this, cx| this.start(request, shown, cx));
        });
    }

    fn start(&mut self, request: AiRequest, shown: String, cx: &mut Context<Self>) {
        let sent = request
            .messages
            .last()
            .map(|m| m.content.clone())
            .unwrap_or_default();
        self.entries.push(ChatEntry {
            role: AiRole::User,
            text: shown,
            sent,
            context: request.context.clone(),
            state: EntryState::Done(AiFinish::Complete),
        });
        self.entries.push(ChatEntry {
            role: AiRole::Assistant,
            text: String::new(),
            sent: String::new(),
            context: Vec::new(),
            state: EntryState::Streaming,
        });
        let events = self.services.ai.send(request);
        self.answering = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let done = !matches!(event, AiEvent::Text(_));
                if this
                    .update(cx, |this, cx| this.on_event(event, cx))
                    .is_err()
                    || done
                {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.answering = None;
                if let Some(entry) = this.entries.last_mut()
                    && entry.state == EntryState::Streaming
                {
                    entry.state = EntryState::Failed(tr("ai-chat-cancelled").to_string());
                }
                cx.notify();
            });
        }));
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn on_event(&mut self, event: AiEvent, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.last_mut() else {
            return;
        };
        match event {
            AiEvent::Text(text) => entry.text.push_str(&text),
            AiEvent::Done(finish) => entry.state = EntryState::Done(finish),
            AiEvent::Error(err) => entry.state = EntryState::Failed(err),
        }
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn render_status(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let theme = cx.theme();
        match self.services.ai.status() {
            AiStatus::Ready { .. } => None,
            status => {
                let message = match status {
                    AiStatus::NotConfigured(why) => {
                        tr_args("ai-not-configured", &[("reason", why.into())])
                    }
                    _ => tr("ai-disabled"),
                };
                Some(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .m_2()
                        .rounded_md()
                        .bg(theme.muted)
                        .child(div().text_sm().child(message))
                        .child(
                            Button::new("ai-open-settings")
                                .small()
                                .label(tr("ai-open-settings"))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(Box::new(OpenAiSettings), cx)
                                }),
                        )
                        .into_any_element(),
                )
            }
        }
    }

    fn render_entry(
        &self,
        ix: usize,
        entry: &ChatEntry,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme();
        let (muted, border, accent_bg) = (theme.muted_foreground, theme.border, theme.muted);
        match entry.role {
            AiRole::User => v_flex()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(accent_bg)
                .child(
                    div()
                        .text_sm()
                        .whitespace_normal()
                        .child(entry.text.clone()),
                )
                .when(!entry.context.is_empty(), |el| {
                    el.child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .children(entry.context.iter().map(|item| {
                                div()
                                    .px_1()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(border)
                                    .text_xs()
                                    .text_color(muted)
                                    .child(item.label.clone())
                            })),
                    )
                })
                .into_any_element(),
            AiRole::Assistant => {
                let mut column = v_flex().gap_1();
                if !entry.text.is_empty() {
                    column = column.child(
                        TextView::markdown(
                            SharedString::from(format!("ai-answer-{ix}")),
                            entry.text.clone(),
                        )
                        .selectable(true),
                    );
                }
                let note = match &entry.state {
                    EntryState::Streaming if entry.text.is_empty() => Some(
                        h_flex()
                            .gap_2()
                            .child(Spinner::new().small())
                            .child(tr("ai-chat-thinking"))
                            .into_any_element(),
                    ),
                    EntryState::Done(AiFinish::Truncated) => {
                        Some(tr("ai-answer-truncated").into_any_element())
                    }
                    EntryState::Done(AiFinish::Refused(why)) => Some(
                        if why.is_empty() {
                            tr("ai-answer-refused")
                        } else {
                            tr_args("ai-answer-refused-why", &[("why", why.clone().into())])
                        }
                        .into_any_element(),
                    ),
                    EntryState::Stopped => Some(tr("ai-chat-stopped").into_any_element()),
                    EntryState::Failed(err) => Some(
                        div()
                            .text_color(theme.danger)
                            .child(err.clone())
                            .into_any_element(),
                    ),
                    _ => None,
                };
                column
                    .when_some(note, |el, note| {
                        el.child(div().text_xs().text_color(muted).child(note))
                    })
                    .into_any_element()
            }
        }
    }
}

impl Focusable for AiChatView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Render for AiChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let ready = self.services.ai.status().is_ready();
        let answering = self.answering.is_some();
        let active = self.active_editor().map(|e| {
            let e = e.read(cx);
            (e.file_name(), self.services.ai.is_excluded(e.path()))
        });

        let toolbar = h_flex()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .child(div().flex_1().text_xs().text_color(muted).child(
                match self.services.ai.status() {
                    AiStatus::Ready { provider, model } => format!("{provider} · {model}"),
                    _ => String::new(),
                },
            ))
            .child(
                Button::new("ai-new-chat")
                    .ghost()
                    .xsmall()
                    .icon(Icon::from(FerroIcon::NewChat))
                    .tooltip(tr("action-ai-new-chat"))
                    .disabled(self.entries.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))),
            )
            .child(
                Button::new("ai-request-log")
                    .ghost()
                    .xsmall()
                    .icon(Icon::from(FerroIcon::RequestLog))
                    .tooltip(tr("action-ai-show-request-log"))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::actions::AiShowRequestLog), cx)
                    }),
            );

        let mut list = v_flex()
            .id("ai-chat-entries")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_3()
            .p_2();
        if let Some(status) = self.render_status(cx) {
            list = list.child(status);
        } else if self.entries.is_empty() {
            list = list.child(components::empty_state(
                FerroIcon::AiChat,
                tr("ai-chat-empty"),
                Some(tr("ai-chat-empty-hint")),
                cx,
            ));
        }
        let entries: Vec<_> = self
            .entries
            .iter()
            .enumerate()
            .map(|(ix, entry)| self.render_entry(ix, entry, cx))
            .collect();
        list = list.children(entries);

        let attach = match &active {
            Some((name, false)) => {
                tr_args("ai-chat-include-file", &[("file", name.to_string().into())])
            }
            Some((name, true)) => tr_args(
                "ai-chat-file-excluded",
                &[("file", name.to_string().into())],
            ),
            None => tr("ai-chat-no-file"),
        };
        let can_attach = matches!(active, Some((_, false)));
        let composer = v_flex()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(border)
            .child(Textarea::new(&self.input).aria_label(tr("ai-chat-placeholder")))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Checkbox::new("ai-include-file")
                            .label(attach)
                            .checked(self.include_file && can_attach)
                            .disabled(!can_attach)
                            .small()
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.set_include_file(*checked, cx)
                            })),
                    )
                    .child(div().flex_1())
                    .when(answering, |el| {
                        el.child(
                            Button::new("ai-stop")
                                .small()
                                .icon(Icon::from(FerroIcon::Stop))
                                .label(tr("ai-chat-stop"))
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                        )
                    })
                    .when(!answering, |el| {
                        el.child(
                            Button::new("ai-send")
                                .small()
                                .primary()
                                .icon(Icon::from(FerroIcon::Send))
                                .label(tr("ai-chat-send"))
                                .disabled(!ready)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.send_input(window, cx)),
                                ),
                        )
                    }),
            );

        v_flex()
            .id("ai-chat")
            .size_full()
            .child(toolbar)
            .child(list)
            .child(composer)
    }
}
