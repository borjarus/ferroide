//! Stage 13: the AI Assistant in the window.
//!
//! - [`chat`]: the **AI Assistant** tool window (right dock): a chat with
//!   project context — the project's top-level layout and, when ticked,
//!   the active file;
//! - inline completion: ghost text in the editor (`editor::providers`),
//!   Tab accepts;
//! - Explain Selection (answered in the chat), Transform Selection (a
//!   dialog that streams the rewrite and replaces the selection on
//!   request), Generate Commit Message (in the Commit tool window);
//! - data control ([`dialogs`]): before a chat, explain or commit message
//!   request is sent, a dialog shows exactly what goes out (unless
//!   `[ai] confirm_before_sending` is off); the AI Request Log lists every
//!   request of the session, inline completions included; excluded files
//!   (`[ai] exclude`, `.aiignore`) are never attached.
//!
//! **Off by default, and free while off** (the stage's Definition of Done):
//! the service is created with the project but reads nothing; the tool
//! window is not built, its status-bar toggle is hidden, the editor asks
//! for no completion and no runtime starts until `[ai] enabled = true`.

pub mod chat;
pub mod dialogs;
pub mod settings_page;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

use ferro_services::{AiRequest, AiService, AiStatus, Services};
use ferro_tools_ai::{AiConfig, AiOptions, AiToolsService, Credentials, Provider, prompt};
use ferro_ui::{tr, tr_args};
use gpui_kit::{
    App, Context, Div, Global, InteractiveElement as _, Stateful, Window,
    component::{WindowExt as _, notification::Notification},
};

pub use chat::AiChatView;

use crate::{
    actions::*, app_state::AppState, editor::EditorPanel, tool_window::ToolWindowKind,
    workspace::Workspace,
};

/// `[ai]`, as the service takes it.
pub fn ai_options(settings: &ferro_settings::AiSettings) -> AiOptions {
    AiOptions {
        enabled: settings.enabled,
        provider: match settings.provider {
            ferro_settings::AiProvider::Anthropic => Provider::Anthropic,
            ferro_settings::AiProvider::Openai => Provider::OpenAi,
            ferro_settings::AiProvider::Ollama => Provider::Ollama,
        },
        model: settings.model.clone(),
        inline_model: settings.inline_model.clone(),
        base_url: settings.base_url.clone(),
        api_key_env: settings.api_key_env.clone(),
        inline_completion: settings.inline_completion,
        inline_delay: Duration::from_millis(settings.inline_delay_ms),
        confirm_before_sending: settings.confirm_before_sending,
        exclude: settings.exclude.clone(),
        timeout: Duration::from_secs(settings.timeout_secs),
    }
}

/// Where keys saved from Settings are kept.
pub fn credentials_path(data_dir: &Path) -> PathBuf {
    data_dir.join("ai").join("credentials.toml")
}

/// The assistant of a project. Creating it reads nothing (not even the
/// saved keys while the assistant is off).
pub fn create(
    root: Option<PathBuf>,
    data_dir: &Path,
    settings: &ferro_settings::Settings,
) -> Arc<AiToolsService> {
    let config = AiConfig::new(
        ai_options(&settings.ai),
        Credentials::new(Some(credentials_path(data_dir))),
    );
    Arc::new(AiToolsService::new(config, root))
}

/// The assistants of open projects, for settings changes.
#[derive(Default)]
struct AiServices(Vec<Weak<AiToolsService>>);
impl Global for AiServices {}

pub(crate) fn register(service: &Arc<AiToolsService>, cx: &mut App) {
    let list = &mut cx.default_global::<AiServices>().0;
    list.retain(|s| s.strong_count() > 0);
    list.push(Arc::downgrade(service));
}

fn live_services(cx: &App) -> Vec<Arc<AiToolsService>> {
    cx.try_global::<AiServices>()
        .map(|s| s.0.iter().filter_map(Weak::upgrade).collect())
        .unwrap_or_default()
}

/// Apply `[ai]` to every open project's assistant (after a settings change
/// or a saved key).
pub fn sync_settings(cx: &mut App) {
    let options = ai_options(&AppState::settings(cx).ai);
    for service in live_services(cx) {
        service.config().configure(options.clone());
    }
}

/// Save (or with `None`, forget) the API key of `provider`, then use it.
pub fn save_api_key(provider: Provider, key: Option<&str>, cx: &mut App) -> anyhow::Result<()> {
    let path = credentials_path(&AppState::global(cx).paths.data_dir);
    Credentials::new(Some(path)).set(provider, key)?;
    sync_settings(cx);
    Ok(())
}

/// The concrete assistant behind a window's service, if it is the real one.
pub fn service_of(ai: &Arc<dyn AiService>, cx: &App) -> Option<Arc<AiToolsService>> {
    let target = Arc::as_ptr(ai) as *const ();
    live_services(cx)
        .into_iter()
        .find(|s| Arc::as_ptr(s) as *const () == target)
}

/// `path` relative to the project's first root containing it, with `/`.
pub(crate) fn relative_label(services: &Services, path: &Path) -> String {
    services
        .project
        .roots()
        .iter()
        .find_map(|root| path.strip_prefix(root).ok())
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The file of `editor` as context: its label, language and text.
pub(crate) fn file_context(
    services: &Services,
    editor: &EditorPanel,
    text: String,
) -> prompt::FileContext {
    prompt::FileContext {
        label: relative_label(services, editor.path()),
        path: Some(editor.path().to_path_buf()),
        language: editor.language().to_string(),
        text,
    }
}

/// Why the assistant cannot be used now, as a message for the user.
pub(crate) fn unavailable_message(ai: &dyn AiService) -> Option<String> {
    match ai.status() {
        AiStatus::Ready { .. } => None,
        AiStatus::Disabled => Some(tr("ai-disabled").to_string()),
        AiStatus::NotConfigured(why) => {
            Some(tr_args("ai-not-configured", &[("reason", why.into())]).to_string())
        }
    }
}

/// Send `request` with `send` once the user agreed: right away when
/// `[ai] confirm_before_sending` is off, otherwise after the preview
/// dialog's Send.
pub(crate) fn with_consent(
    ai: Arc<dyn AiService>,
    request: AiRequest,
    window: &mut Window,
    cx: &mut App,
    send: impl FnOnce(AiRequest, &mut Window, &mut App) + 'static,
) {
    if !ai.confirm_before_sending() {
        // Deferred: the caller is usually in the middle of updating the
        // view `send` updates again.
        window.defer(cx, move |window, cx| send(request, window, cx));
        return;
    }
    match ai.preview(&request) {
        Ok(preview) => {
            dialogs::show_consent(preview, request, window, cx, send);
        }
        Err(err) => window.push_notification(Notification::error(format!("{err:#}")), cx),
    }
}

/// The workspace's handlers of the assistant's actions.
pub(crate) fn register_workspace_actions(
    root: Stateful<Div>,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    root.on_action(
        cx.listener(|this, _: &ToggleAiAssistant, window, cx| this.toggle_ai_assistant(window, cx)),
    )
    .on_action(cx.listener(|this, _: &AiNewChat, window, cx| this.ai_new_chat(window, cx)))
    .on_action(
        cx.listener(|this, _: &AiExplainSelection, window, cx| {
            this.ai_explain_selection(window, cx)
        }),
    )
    .on_action(cx.listener(|this, _: &AiTransformSelection, window, cx| {
        this.ai_transform_selection(window, cx)
    }))
    .on_action(
        cx.listener(|this, _: &AiGenerateCommitMessage, window, cx| {
            this.ai_generate_commit_message(window, cx)
        }),
    )
    .on_action(
        cx.listener(|this, _: &AiShowRequestLog, window, cx| this.ai_show_request_log(window, cx)),
    )
    .on_action(
        cx.listener(|this, _: &crate::requests::OpenAiSettings, window, cx| {
            crate::settings_window::open(this, crate::settings_window::SettingsPage::Ai, window, cx)
        }),
    )
}

/// Tell the chat (if it exists) which editor is active.
pub fn active_editor_changed(workspace: &Workspace, cx: &mut App) {
    let Some(view) = workspace
        .tool_windows
        .get(&ToolWindowKind::Ai)
        .and_then(|panel| panel.read(cx).body().downcast::<AiChatView>())
    else {
        return;
    };
    let editor = workspace.active_editor_entity();
    view.update(cx, |view, cx| view.set_active_editor(editor, cx));
}

impl Workspace {
    /// Whether the user turned the assistant on.
    pub fn ai_enabled(&self) -> bool {
        self.services.ai.is_enabled()
    }

    /// Show why the assistant cannot be used, if it cannot.
    fn ai_blocked(&self, window: &mut Window, cx: &mut App) -> bool {
        match unavailable_message(&*self.services.ai) {
            Some(message) => {
                window.push_notification(Notification::info(message), cx);
                true
            }
            None => false,
        }
    }

    /// The chat, showing the tool window (and building it, the first time).
    pub fn ai_chat(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::Entity<AiChatView>> {
        if !self.ai_enabled() {
            return None;
        }
        self.show_tool_window(ToolWindowKind::Ai, window, cx);
        let chat = self.tool_window_body::<AiChatView>(ToolWindowKind::Ai, window, cx)?;
        let editor = self.active_editor_entity();
        chat.update(cx, |chat, cx| chat.set_active_editor(editor, cx));
        Some(chat)
    }

    pub fn toggle_ai_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_enabled() {
            self.ai_blocked(window, cx);
            return;
        }
        self.toggle_tool_window(ToolWindowKind::Ai, window, cx);
        active_editor_changed(self, cx);
    }

    pub fn ai_new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_blocked(window, cx) {
            return;
        }
        if let Some(chat) = self.ai_chat(window, cx) {
            chat.update(cx, |chat, cx| {
                chat.new_chat(cx);
                chat.focus_input(window, cx);
            });
        }
    }

    /// The active editor with a selection, unless its file is excluded.
    fn ai_selection(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<(
        gpui_kit::Entity<EditorPanel>,
        std::ops::Range<usize>,
        String,
    )> {
        let Some(editor) = self.active_editor_entity() else {
            self.notify_info("ai-select-code", window, cx);
            return None;
        };
        let (range, text, path) = {
            let e = editor.read(cx);
            (e.selection(cx), e.selected_text(cx), e.path().to_path_buf())
        };
        let (Some(range), Some(text)) = (range, text) else {
            self.notify_info("ai-select-code", window, cx);
            return None;
        };
        if self.services.ai.is_excluded(&path) {
            self.notify_info("ai-file-excluded", window, cx);
            return None;
        }
        Some((editor, range, text))
    }

    /// Explain the selection in the chat.
    pub fn ai_explain_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_blocked(window, cx) {
            return;
        }
        let Some((editor, range, text)) = self.ai_selection(window, cx) else {
            return;
        };
        let (context, line) = {
            let e = editor.read(cx);
            let full = e.text(cx).unwrap_or_default();
            let line = full
                .get(..range.start)
                .map_or(0, |before| before.matches('\n').count() as u32);
            (file_context(&self.services, e, text), line)
        };
        let max = AppState::settings(cx).ai.max_context_chars;
        let request = prompt::explain_request(&context, line, max);
        let shown = tr_args(
            "ai-explain-shown",
            &[("place", format!("{}:{}", context.label, line + 1).into())],
        )
        .to_string();
        if let Some(chat) = self.ai_chat(window, cx) {
            chat.update(cx, |chat, cx| chat.ask(request, shown, window, cx));
        }
    }

    /// Rewrite the selection as the user asks, in a dialog.
    pub fn ai_transform_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_blocked(window, cx) {
            return;
        }
        let Some((editor, range, _)) = self.ai_selection(window, cx) else {
            return;
        };
        dialogs::show_transform(self.services.clone(), editor, range, window, cx);
    }

    /// Suggest a commit message for the checked changes.
    pub fn ai_generate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_blocked(window, cx) {
            return;
        }
        self.show_tool_window(ToolWindowKind::Commit, window, cx);
        if let Some(view) = self.tool_window_body::<crate::vcs::commit::CommitView>(
            ToolWindowKind::Commit,
            window,
            cx,
        ) {
            view.update(cx, |view, cx| view.generate_message(window, cx));
        }
    }

    pub fn ai_show_request_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai_enabled() {
            self.ai_blocked(window, cx);
            return;
        }
        dialogs::show_request_log(self.services.ai.clone(), window, cx);
    }

    /// Take the AI Assistant tool window away when the assistant was turned
    /// off (or a saved layout brought it back while off).
    pub(crate) fn sync_ai_tool_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai_enabled() {
            return;
        }
        if let Some(panel) = self.tool_windows.remove(&ToolWindowKind::Ai) {
            self.dock_area
                .update(cx, |area, cx| area.remove_panel(panel, window, cx));
        }
    }
}
