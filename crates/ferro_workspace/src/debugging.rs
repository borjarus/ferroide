//! Debugging in the window (Stage 10).
//!
//! A project opened from disk debugs through `ferro_dap::DapDebugService`
//! with options from `[debugger]` in `settings.toml`; adapters are
//! installed into `<data>/debuggers` and breakpoints and watches are kept
//! in `<data>/debugger/`. Debug runs the selected run configuration (or
//! the ▶ runnable at the caret) under the debugger instead of the Run
//! tool window; while paused, Debug resumes (VS Code's F5).
//!
//! The workspace follows the session: it shows the Debug tool window when
//! a session starts, opens the file of the selected frame at its line
//! (IntelliJ's "navigate to the execution point"), and explains a session
//! that ended abnormally (a crashed adapter, a failed build or launch) in
//! a notification.

use std::path::PathBuf;

use ferro_dap::{DapOptions, adapters::AdapterOverride};
use ferro_services::{DebugEvent, DebugRequest, DebugState, RunConfiguration, StepKind, TextPos};
use ferro_ui::{tr, tr_args};
use gpui_kit::{
    App, AppContext as _, Context, Div, Stateful, Window,
    component::{WindowExt as _, notification::Notification},
};

use crate::{
    actions::*,
    app_state::AppState,
    panels::debug::{DebugTab, DebugView},
    requests::OpenLocation,
    tool_window::ToolWindowKind,
    workspace::Workspace,
};

/// Where Install Debugger puts adapters.
pub fn install_dir(cx: &App) -> PathBuf {
    AppState::global(cx).paths.data_dir.join("debuggers")
}

/// `[debugger]` settings as service options for a project.
pub fn options(roots: &[PathBuf], cx: &App) -> DapOptions {
    let state = AppState::global(cx);
    let data = &state.paths.data_dir;
    DapOptions {
        roots: roots.to_vec(),
        install_dir: Some(data.join("debuggers")),
        state_file: Some(ferro_dap::store::state_file(data, roots)),
        overrides: state
            .settings
            .debugger
            .adapters
            .iter()
            .map(|(id, a)| {
                (
                    id.clone(),
                    AdapterOverride {
                        command: a.command.clone(),
                        args: a.args.clone(),
                    },
                )
            })
            .collect(),
        provider: Some(crate::extensions::dap_adapter_provider()),
        ..Default::default()
    }
}

/// Follow the debug session of `ws`'s project.
pub(crate) fn start(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let events = ws.services.debug.subscribe();
    cx.spawn_in(window, async move |this, cx| {
        while let Ok(event) = events.recv().await {
            let alive = this.update_in(cx, |ws, window, cx| on_event(ws, event, window, cx));
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
}

fn on_event(
    ws: &mut Workspace,
    event: DebugEvent,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    match event {
        DebugEvent::StateChanged(DebugState::Starting) => {
            ws.debug_location = None;
            if !ws.is_tool_window_visible(ToolWindowKind::Debug, cx) {
                ws.show_tool_window(ToolWindowKind::Debug, window, cx);
            }
        }
        DebugEvent::FrameSelected | DebugEvent::StateChanged(DebugState::Paused) => {
            navigate_to_execution_point(ws, window, cx);
        }
        DebugEvent::Ended(message) => {
            ws.debug_location = None;
            if let Some(message) = message {
                window.push_notification(
                    Notification::warning(
                        tr_args("debug-session-failed", &[("message", message.into())]).to_string(),
                    ),
                    cx,
                );
            }
        }
        _ => {}
    }
    cx.notify();
}

/// Open the selected frame's file at its line, once per new location.
fn navigate_to_execution_point(
    ws: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let debug = &ws.services.debug;
    let Some((thread, frame)) = debug.selected_frame() else {
        return;
    };
    let location = debug
        .threads()
        .into_iter()
        .find(|t| t.id == thread)
        .and_then(|t| t.frames.get(frame).cloned())
        .and_then(|f| f.path.map(|p| (p, f.line)));
    let Some((path, line)) = location else {
        return;
    };
    // A new stop at the same place (a loop) still brings the editor back.
    let stop = debug.stop_info().map(|s| s.thread);
    let key = (path.clone(), line, stop);
    if ws.debug_location.as_ref() == Some(&key) {
        return;
    }
    ws.debug_location = Some(key);
    if path.is_file() {
        let open = OpenLocation::at(path, TextPos::new(line, 0));
        window.dispatch_action(Box::new(open), cx);
    }
}

impl Workspace {
    /// Debug `config` (optionally running to a location first).
    pub(crate) fn start_debug(
        &mut self,
        config: RunConfiguration,
        run_to: Option<(PathBuf, u32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::projects::is_trusted(&self.services, cx) {
            crate::notify_warning(window, cx, tr("project-untrusted-run").to_string());
            return;
        }
        match self.services.debug.start(DebugRequest { config, run_to }) {
            Ok(()) => {
                if !self.is_tool_window_visible(ToolWindowKind::Debug, cx) {
                    self.show_tool_window(ToolWindowKind::Debug, window, cx);
                }
            }
            Err(err) => crate::notify_warning(window, cx, format!("{err:#}")),
        }
        cx.notify();
    }

    /// Debug (F5 in VS Code): resume while paused, else debug the selected
    /// configuration.
    pub(crate) fn debug_or_resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.services.debug.state() {
            DebugState::Paused => self.debug_resume(window, cx),
            DebugState::Running | DebugState::Starting => {
                self.show_tool_window(ToolWindowKind::Debug, window, cx)
            }
            DebugState::NotStarted => self.start_run(true, window, cx),
        }
    }

    /// The thread commands act on.
    fn debug_thread(&self) -> u64 {
        let debug = &self.services.debug;
        debug
            .selected_frame()
            .map(|(t, _)| t)
            .or_else(|| debug.stop_info().map(|s| s.thread))
            .or_else(|| debug.threads().first().map(|t| t.id))
            .unwrap_or(0)
    }

    fn debug_result(&self, result: anyhow::Result<()>, window: &mut Window, cx: &mut App) {
        if let Err(err) = result {
            crate::notify_warning(window, cx, format!("{err:#}"));
        }
    }

    pub(crate) fn debug_resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.services.debug.resume(self.debug_thread());
        self.debug_result(result, window, cx);
    }

    pub(crate) fn debug_pause(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = self.services.debug.pause(self.debug_thread());
        self.debug_result(result, window, cx);
    }

    pub(crate) fn debug_step(
        &mut self,
        kind: StepKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.services.debug.state() != DebugState::Paused {
            return;
        }
        let result = self.services.debug.step(self.debug_thread(), kind);
        self.debug_result(result, window, cx);
    }

    /// Stop: the debug session when there is one, else the selected run.
    pub(crate) fn stop_any(&mut self, cx: &mut Context<Self>) {
        if self.services.debug.state().is_active() {
            self.services.debug.stop();
            cx.notify();
        } else {
            self.stop_run(cx);
        }
    }

    /// The active editor's file and caret line.
    fn caret_location(&self, cx: &App) -> Option<(PathBuf, u32)> {
        let editor = self.active_editor_entity()?;
        let editor = editor.read(cx);
        Some((editor.path().to_path_buf(), editor.caret(cx)?.line))
    }

    /// Run to Cursor: continue to the caret line; without a session, debug
    /// the selected configuration and stop there.
    pub(crate) fn run_to_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, line)) = self.caret_location(cx) else {
            return;
        };
        match self.services.debug.state() {
            DebugState::Paused => {
                let result = self
                    .services
                    .debug
                    .run_to_cursor(self.debug_thread(), &path, line);
                self.debug_result(result, window, cx);
            }
            DebugState::NotStarted => {
                if let Some(config) = self.run_configs.get(self.selected_run).cloned() {
                    self.start_debug(config, Some((path, line)), window, cx);
                }
            }
            _ => {}
        }
    }

    fn debug_view(
        &mut self,
        tab: DebugTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::Entity<DebugView>> {
        self.show_tool_window(ToolWindowKind::Debug, window, cx);
        let view = self.tool_window_body::<DebugView>(ToolWindowKind::Debug, window, cx)?;
        view.update(cx, |v, cx| v.set_tab(tab, cx));
        Some(view)
    }

    /// Evaluate Expression: the debug console with the selection or the
    /// expression at the caret.
    pub(crate) fn evaluate_expression(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let expression = self
            .active_editor_entity()
            .and_then(|e| e.read(cx).expression_at_caret(cx))
            .unwrap_or_default();
        if let Some(view) = self.debug_view(DebugTab::Console, window, cx) {
            view.update(cx, |v, cx| v.prepare_evaluation(&expression, window, cx));
        }
    }

    /// Add to Watches: the selection or the expression at the caret.
    pub(crate) fn add_to_watches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(expression) = self
            .active_editor_entity()
            .and_then(|e| e.read(cx).expression_at_caret(cx))
        else {
            return;
        };
        self.services.debug.add_watch(&expression);
        self.debug_view(DebugTab::Frames, window, cx);
    }

    pub(crate) fn view_breakpoints(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.debug_view(DebugTab::Breakpoints, window, cx);
    }

    /// Edit Breakpoint: the properties of the caret line's breakpoint
    /// (adding one).
    pub(crate) fn edit_breakpoint(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.caret_location(cx) {
            crate::dialogs::breakpoint::show(self.services.clone(), path, line, window, cx);
        }
    }

    pub(crate) fn toggle_breakpoint_enabled(&mut self, cx: &mut Context<Self>) {
        let Some((path, line)) = self.caret_location(cx) else {
            return;
        };
        let debug = &self.services.debug;
        match debug
            .breakpoints_in(&path)
            .into_iter()
            .find(|b| b.line == line)
        {
            Some(bp) => debug.set_breakpoint_enabled(&path, line, !bp.enabled),
            None => debug.update_breakpoint(ferro_services::Breakpoint {
                enabled: false,
                ..ferro_services::Breakpoint::new(&path, line)
            }),
        }
    }

    pub(crate) fn mute_breakpoints(&mut self, cx: &mut Context<Self>) {
        let debug = &self.services.debug;
        debug.set_breakpoints_muted(!debug.breakpoints_muted());
        cx.notify();
    }

    /// Install Debugger: the adapter of the active file's language (or of
    /// the selected configuration).
    pub(crate) fn install_debugger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from_language = self.active_editor_entity().and_then(|e| {
            let language = e.read(cx).language().to_string();
            crate::languages::registry()
                .get(&language)
                .and_then(|pack| pack.manifest().debugger.as_ref().map(|d| d.adapter.clone()))
        });
        let adapter = from_language.or_else(|| {
            self.run_configs.get(self.selected_run).map(|c| {
                let stem = ferro_tasks::command::split(&c.command_line())
                    .first()
                    .map(|w| ferro_tasks::command::program_stem(w))
                    .unwrap_or_default();
                let id = if c.debug.adapter.is_empty() {
                    ferro_dap::launch::default_adapter(&c.kind, &stem)
                } else {
                    c.debug.adapter.clone()
                };
                if id == ferro_dap::launch::NATIVE {
                    "codelldb".to_string()
                } else {
                    id
                }
            })
        });
        let Some(info) = adapter.as_deref().and_then(ferro_dap::adapters::info) else {
            crate::notify_warning(window, cx, tr("debug-install-unknown").to_string());
            return;
        };
        let dir = install_dir(cx);
        if let ferro_lsp::install::InstallPlan::Manual(hint) =
            ferro_dap::adapters::install_plan(info, &dir)
        {
            crate::notify_warning(window, cx, hint);
            return;
        }
        window.push_notification(
            Notification::info(
                tr_args("debug-install-started", &[("adapter", info.name.into())]).to_string(),
            ),
            cx,
        );
        let task =
            cx.background_spawn(async move { ferro_dap::adapters::install_adapter(info, &dir) });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let message = match &result {
                    Ok(()) => Notification::success(
                        tr_args("debug-install-done", &[("adapter", info.name.into())]).to_string(),
                    ),
                    Err(err) => Notification::error(
                        tr_args(
                            "debug-install-failed",
                            &[
                                ("adapter", info.name.into()),
                                ("error", format!("{err:#}").into()),
                            ],
                        )
                        .to_string(),
                    ),
                };
                window.push_notification(message, cx);
            });
        })
        .detach();
    }
}

/// Stage 10 actions on the workspace root.
pub(crate) fn register_workspace_actions(
    root: Stateful<Div>,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    use gpui_kit::InteractiveElement as _;
    root.on_action(cx.listener(|this, _: &Resume, window, cx| this.debug_resume(window, cx)))
        .on_action(cx.listener(|this, _: &Pause, window, cx| this.debug_pause(window, cx)))
        .on_action(
            cx.listener(|this, _: &StepOver, window, cx| {
                this.debug_step(StepKind::Over, window, cx)
            }),
        )
        .on_action(
            cx.listener(|this, _: &StepInto, window, cx| {
                this.debug_step(StepKind::Into, window, cx)
            }),
        )
        .on_action(
            cx.listener(|this, _: &StepOut, window, cx| this.debug_step(StepKind::Out, window, cx)),
        )
        .on_action(cx.listener(|this, _: &RunToCursor, window, cx| this.run_to_cursor(window, cx)))
        .on_action(cx.listener(|this, _: &EvaluateExpression, window, cx| {
            this.evaluate_expression(window, cx)
        }))
        .on_action(
            cx.listener(|this, _: &AddToWatches, window, cx| this.add_to_watches(window, cx)),
        )
        .on_action(
            cx.listener(|this, _: &ViewBreakpoints, window, cx| this.view_breakpoints(window, cx)),
        )
        .on_action(
            cx.listener(|this, _: &EditBreakpoint, window, cx| this.edit_breakpoint(window, cx)),
        )
        .on_action(cx.listener(|this, _: &ToggleBreakpointEnabled, _, cx| {
            this.toggle_breakpoint_enabled(cx)
        }))
        .on_action(cx.listener(|this, _: &MuteBreakpoints, _, cx| this.mute_breakpoints(cx)))
        .on_action(
            cx.listener(|this, _: &InstallDebugger, window, cx| this.install_debugger(window, cx)),
        )
}
