//! Settings › AI Assistant: the text fields of `[ai]` (model, server, key
//! variable, excluded files), the saved API key and Test Connection. The
//! switches and the provider are ordinary settings fields above it.
//!
//! The page edits the Settings window's draft (it emits
//! [`AiPageEvent::Changed`]); the API key is saved at once to the data
//! folder, never to `settings.toml`.

use ferro_services::{AiService, collect_answer};
use ferro_settings::AiSettings;
use ferro_tools_ai::{AiToolsService, KeySource, prompt};
use ferro_ui::{tr, tr_args};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use crate::app_state::AppState;

pub enum AiPageEvent {
    /// A field changed: read [`AiSettingsPage::write`] into the draft.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestState {
    Idle,
    Running,
    Passed(String),
    Failed(String),
}

pub struct AiSettingsPage {
    model: Entity<InputState>,
    inline_model: Entity<InputState>,
    base_url: Entity<InputState>,
    key_env: Entity<InputState>,
    api_key: Entity<InputState>,
    exclude: Entity<TextareaState>,
    /// The draft the page was last loaded from (for the provider).
    draft: AiSettings,
    key_status: SharedString,
    test: TestState,
    test_task: Option<Task<()>>,
    /// Set while the fields are filled from the draft.
    loading: bool,
    /// A draft to fill the fields from on the next frame (Reset).
    pending: Option<AiSettings>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AiPageEvent> for AiSettingsPage {}

impl AiSettingsPage {
    pub fn new(draft: &AiSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
            let placeholder = tr(placeholder);
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let model = input("ai-settings-model-placeholder", window, cx);
        let inline_model = input("ai-settings-inline-model-placeholder", window, cx);
        let base_url = input("ai-settings-base-url-placeholder", window, cx);
        let key_env = input("ai-settings-key-env-placeholder", window, cx);
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("ai-settings-api-key-placeholder"))
                .masked(true)
        });
        let exclude = cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 12));
        let mut subscriptions = Vec::new();
        for field in [&model, &inline_model, &base_url, &key_env] {
            subscriptions.push(cx.subscribe(field, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && !this.loading {
                    cx.emit(AiPageEvent::Changed);
                }
            }));
        }
        subscriptions.push(cx.subscribe(&exclude, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && !this.loading {
                cx.emit(AiPageEvent::Changed);
            }
        }));
        subscriptions.push(cx.subscribe_in(
            &api_key,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.save_key(window, cx);
                }
            },
        ));
        let mut this = Self {
            model,
            inline_model,
            base_url,
            key_env,
            api_key,
            exclude,
            draft: draft.clone(),
            key_status: SharedString::default(),
            test: TestState::Idle,
            test_task: None,
            loading: false,
            pending: None,
            _subscriptions: subscriptions,
        };
        this.load(draft, window, cx);
        this
    }

    /// Fill the fields from `draft` (opening the page, Reset).
    pub fn load(&mut self, draft: &AiSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.loading = true;
        self.draft = draft.clone();
        let set = |input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App| {
            input.update(cx, |i, cx| i.set_value(value.to_string(), window, cx));
        };
        set(&self.model, &draft.model, window, cx);
        set(&self.inline_model, &draft.inline_model, window, cx);
        set(&self.base_url, &draft.base_url, window, cx);
        set(&self.key_env, &draft.api_key_env, window, cx);
        let exclude = draft.exclude.join("\n");
        self.exclude
            .update(cx, |i, cx| i.set_value(exclude, window, cx));
        self.loading = false;
        self.refresh_key_status(cx);
        cx.notify();
    }

    /// Fill the fields from `draft` on the next frame.
    pub fn request_load(&mut self, draft: &AiSettings, cx: &mut Context<Self>) {
        self.pending = Some(draft.clone());
        cx.notify();
    }

    /// The provider (or other switches) changed in the draft.
    pub fn set_draft(&mut self, draft: &AiSettings, cx: &mut Context<Self>) {
        if self.draft.provider != draft.provider || self.draft.api_key_env != draft.api_key_env {
            self.draft = draft.clone();
            self.refresh_key_status(cx);
        } else {
            self.draft = draft.clone();
        }
        cx.notify();
    }

    /// Write the fields into `ai`.
    pub fn write(&self, ai: &mut AiSettings, cx: &App) {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        ai.model = value(&self.model);
        ai.inline_model = value(&self.inline_model);
        ai.base_url = value(&self.base_url);
        ai.api_key_env = value(&self.key_env);
        ai.exclude = self
            .exclude
            .read(cx)
            .value()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
    }

    fn options(&self, cx: &App) -> ferro_tools_ai::AiOptions {
        let mut ai = self.draft.clone();
        self.write(&mut ai, cx);
        // Checking works before the assistant is turned on.
        ai.enabled = true;
        super::ai_options(&ai)
    }

    fn refresh_key_status(&mut self, cx: &mut Context<Self>) {
        let options = self.options(cx);
        let credentials = ferro_tools_ai::Credentials::new(Some(super::credentials_path(
            &AppState::global(cx).paths.data_dir,
        )));
        self.key_status = match ferro_tools_ai::options::resolve_key(&options, &credentials) {
            Some((_, KeySource::Environment(name))) => {
                tr_args("ai-settings-key-from-env", &[("name", name.into())])
            }
            Some((_, KeySource::Saved)) => tr("ai-settings-key-saved"),
            None if options.provider == ferro_tools_ai::Provider::Ollama => {
                tr("ai-settings-key-not-needed")
            }
            None => tr("ai-settings-key-missing"),
        };
    }

    /// Save the typed key for the draft's provider.
    pub fn save_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.api_key.read(cx).value().trim().to_string();
        if key.is_empty() {
            return;
        }
        let provider = self.options(cx).provider;
        if let Err(err) = super::save_api_key(provider, Some(&key), cx) {
            self.key_status = SharedString::from(format!("{err:#}"));
        } else {
            self.api_key
                .update(cx, |i, cx| i.set_value(String::new(), window, cx));
            self.refresh_key_status(cx);
        }
        cx.notify();
    }

    pub fn forget_key(&mut self, cx: &mut Context<Self>) {
        let provider = self.options(cx).provider;
        if let Err(err) = super::save_api_key(provider, None, cx) {
            self.key_status = SharedString::from(format!("{err:#}"));
        } else {
            self.refresh_key_status(cx);
        }
        cx.notify();
    }

    pub fn test_state(&self) -> &TestState {
        &self.test
    }

    /// Send a tiny request with the page's (unsaved) settings.
    pub fn test_connection(&mut self, cx: &mut Context<Self>) {
        let options = self.options(cx);
        let data_dir = AppState::global(cx).paths.data_dir.clone();
        let service = AiToolsService::new(
            ferro_tools_ai::AiConfig::new(
                options,
                ferro_tools_ai::Credentials::new(Some(super::credentials_path(&data_dir))),
            ),
            None,
        );
        self.test = TestState::Running;
        let answer = collect_answer(service.send(prompt::test_connection_request()));
        self.test_task = Some(cx.spawn(async move |this, cx| {
            let result = answer.await;
            drop(service);
            let _ = this.update(cx, |this, cx| {
                this.test = match result {
                    Ok((text, _)) => TestState::Passed(text.trim().chars().take(60).collect()),
                    Err(err) => TestState::Failed(format!("{err:#}")),
                };
                this.test_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for AiSettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(draft) = self.pending.take() {
            self.load(&draft, window, cx);
        }
        let theme = cx.theme();
        let (muted, danger, success) = (theme.muted_foreground, theme.danger, theme.success);
        let field = |label: &str, hint: &str, input: gpui_kit::AnyElement| {
            v_flex()
                .gap_1()
                .py_1()
                .child(div().text_sm().child(tr(label)))
                .child(input)
                .child(div().text_xs().text_color(muted).child(tr(hint)))
        };
        let input = |state: &Entity<InputState>, label: &str| {
            Input::new(state)
                .small()
                .aria_label(tr(label))
                .into_any_element()
        };
        v_flex()
            .gap_2()
            .pt_2()
            .child(field(
                "ai-settings-model",
                "ai-settings-model-hint",
                input(&self.model, "ai-settings-model"),
            ))
            .child(field(
                "ai-settings-inline-model",
                "ai-settings-inline-model-hint",
                input(&self.inline_model, "ai-settings-inline-model"),
            ))
            .child(field(
                "ai-settings-base-url",
                "ai-settings-base-url-hint",
                input(&self.base_url, "ai-settings-base-url"),
            ))
            .child(field(
                "ai-settings-key-env",
                "ai-settings-key-env-hint",
                input(&self.key_env, "ai-settings-key-env"),
            ))
            .child(
                v_flex()
                    .gap_1()
                    .py_1()
                    .child(div().text_sm().child(tr("ai-settings-api-key")))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(input(&self.api_key, "ai-settings-api-key")),
                            )
                            .child(
                                Button::new("ai-settings-save-key")
                                    .small()
                                    .label(tr("ai-settings-save-key"))
                                    .on_click(
                                        cx.listener(|this, _, window, cx| {
                                            this.save_key(window, cx)
                                        }),
                                    ),
                            )
                            .child(
                                Button::new("ai-settings-forget-key")
                                    .small()
                                    .ghost()
                                    .label(tr("ai-settings-forget-key"))
                                    .on_click(cx.listener(|this, _, _, cx| this.forget_key(cx))),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(self.key_status.clone()),
                    ),
            )
            .child(field(
                "ai-settings-exclude",
                "ai-settings-exclude-hint",
                Textarea::new(&self.exclude)
                    .aria_label(tr("ai-settings-exclude"))
                    .into_any_element(),
            ))
            .child(
                h_flex()
                    .gap_2()
                    .py_1()
                    .child(
                        Button::new("ai-settings-test")
                            .small()
                            .label(tr("ai-settings-test"))
                            .disabled(self.test == TestState::Running)
                            .on_click(cx.listener(|this, _, _, cx| this.test_connection(cx))),
                    )
                    .when(self.test == TestState::Running, |el| {
                        el.child(Spinner::new().small())
                    })
                    .when_some(
                        match &self.test {
                            TestState::Passed(answer) => Some((
                                tr_args(
                                    "ai-settings-test-passed",
                                    &[("answer", answer.clone().into())],
                                ),
                                success,
                            )),
                            TestState::Failed(err) => {
                                Some((SharedString::from(err.clone()), danger))
                            }
                            _ => None,
                        },
                        |el, (text, color)| el.child(div().text_xs().text_color(color).child(text)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("ai-settings-privacy")),
            )
    }
}
