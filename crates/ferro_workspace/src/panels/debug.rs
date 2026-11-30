//! The Debug tool window (Stage 10): the debugger toolbar, threads and
//! frames, variables expanded on demand, watches, the debug console and
//! the breakpoints with exception filters.
//!
//! Everything comes from `DebugService`; the view keeps only what it shows
//! (loaded children, expanded nodes, watch results) and reloads it on the
//! service's events. Expanded variables stay expanded across steps, as in
//! IntelliJ IDEA. Results of slow requests that arrive after the program
//! moved on are dropped (an epoch counter).

use std::collections::{HashMap, HashSet};

use ferro_services::{
    Breakpoint, BreakpointStatus, ConsoleEntry, ConsoleKind, DebugEvent, DebugState, DebugThread,
    EvaluateContext, ExceptionBreakpoint, Services, StepKind, TextPos, Variable,
};
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, ClickEvent, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use super::common::{self, NodePath, ROW_HEIGHT};
use crate::requests::OpenLocation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugTab {
    Frames,
    Console,
    Breakpoints,
}

/// A watch expression and its last value.
#[derive(Debug, Clone)]
pub struct Watch {
    pub expression: String,
    pub value: Option<Result<Variable, SharedString>>,
}

pub struct DebugView {
    services: Services,
    tab: DebugTab,
    state: DebugState,
    session: Option<String>,
    stop_reason: Option<SharedString>,
    threads: Vec<DebugThread>,
    /// Selected thread id and frame index.
    frame: Option<(u64, usize)>,
    show_library_frames: bool,
    /// The selected frame's scopes.
    scopes: Result<Vec<Variable>, SharedString>,
    watches: Vec<Watch>,
    /// Children loaded for expanded nodes, by path.
    children: HashMap<NodePath, Result<Vec<Variable>, SharedString>>,
    expanded: HashSet<NodePath>,
    selected_variable: Option<NodePath>,
    /// A value being edited (Set Value).
    editing: Option<NodePath>,
    breakpoints: Vec<Breakpoint>,
    exceptions: Vec<ExceptionBreakpoint>,
    muted: bool,
    console: Vec<ConsoleEntry>,
    input: Entity<InputState>,
    watch_input: Entity<InputState>,
    value_input: Entity<InputState>,
    message: Option<SharedString>,
    /// Bumped when the program moves on; late answers are dropped.
    epoch: u64,
    focus_handle: FocusHandle,
    console_scroll: ScrollHandle,
}

pub fn build(services: Services, window: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| DebugView::new(services, window, cx)).into()
}

/// Watches come first in the variables tree, then the scopes.
fn watch_root(path: &[usize], watches: usize) -> Option<usize> {
    path.first().copied().filter(|&i| i < watches)
}

impl DebugView {
    pub fn new(services: Services, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("panels-debug-evaluate")));
        let watch_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("panels-debug-add-watch")));
        let value_input = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let expression = input.read(cx).value().to_string();
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    this.evaluate(&expression, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &watch_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let expression = input.read(cx).value().to_string();
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    this.add_watch(&expression, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &value_input,
            window,
            |this, input, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let value = input.read(cx).value().to_string();
                    this.commit_value(&value, cx);
                }
                InputEvent::Blur => {
                    this.editing = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();

        let events = services.debug.subscribe();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |this, cx| this.on_event(event, cx));
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut this = Self {
            services,
            tab: DebugTab::Frames,
            state: DebugState::NotStarted,
            session: None,
            stop_reason: None,
            threads: Vec::new(),
            frame: None,
            show_library_frames: false,
            scopes: Ok(Vec::new()),
            watches: Vec::new(),
            children: HashMap::new(),
            expanded: HashSet::new(),
            selected_variable: None,
            editing: None,
            breakpoints: Vec::new(),
            exceptions: Vec::new(),
            muted: false,
            console: Vec::new(),
            input,
            watch_input,
            value_input,
            message: None,
            epoch: 0,
            focus_handle: cx.focus_handle(),
            console_scroll: ScrollHandle::new(),
        };
        this.reload_breakpoints();
        this.reload_console();
        this.reload_session(cx);
        this.reload_variables(cx);
        this
    }

    fn on_event(&mut self, event: DebugEvent, cx: &mut Context<Self>) {
        match event {
            DebugEvent::BreakpointsChanged => self.reload_breakpoints(),
            DebugEvent::Output => {
                self.reload_console();
                self.console_scroll.scroll_to_bottom();
            }
            DebugEvent::StateChanged(_) | DebugEvent::ThreadsChanged => self.reload_session(cx),
            DebugEvent::FrameSelected => {
                self.reload_session(cx);
                self.reload_variables(cx);
            }
            DebugEvent::Ended(message) => {
                self.message = message.map(SharedString::from);
                self.reload_session(cx);
                self.reload_variables(cx);
                self.reload_console();
            }
            DebugEvent::WatchesChanged => self.evaluate_watches(cx),
        }
        cx.notify();
    }

    fn reload_breakpoints(&mut self) {
        let debug = &self.services.debug;
        self.breakpoints = debug.breakpoints();
        self.exceptions = debug.exception_breakpoints();
        self.muted = debug.breakpoints_muted();
    }

    fn reload_console(&mut self) {
        self.console = self.services.debug.console();
    }

    /// State, threads and the selected frame.
    fn reload_session(&mut self, cx: &mut Context<Self>) {
        let debug = &self.services.debug;
        let state = debug.state();
        if state != self.state {
            self.state = state;
            self.epoch += 1;
            if state.is_active() {
                self.message = None;
            }
        }
        self.session = debug.session_name();
        self.stop_reason = debug.stop_info().map(|stop| {
            let reason = match stop.description {
                Some(d) if !d.is_empty() => format!("{}: {d}", stop.reason),
                _ => stop.reason,
            };
            tr_args("panels-debug-paused-because", &[("reason", reason.into())])
        });
        self.threads = debug.threads();
        self.frame = debug.selected_frame();
        // A paused thread without frames: load them.
        if let Some((thread, _)) = self.frame
            && self
                .threads
                .iter()
                .any(|t| t.id == thread && t.paused && t.frames.is_empty())
        {
            let load = debug.load_frames(thread);
            cx.spawn(async move |_, _| {
                let _ = load.await;
            })
            .detach();
        }
    }

    /// The selected frame's scopes, the watches, and every expanded node.
    fn reload_variables(&mut self, cx: &mut Context<Self>) {
        self.epoch += 1;
        self.children.clear();
        self.editing = None;
        match self.frame {
            Some((thread, frame)) if self.state == DebugState::Paused => {
                let epoch = self.epoch;
                let request = self.services.debug.scopes(thread, frame);
                cx.spawn(async move |this, cx| {
                    let scopes = request.await;
                    let _ = this.update(cx, |this, cx| {
                        if this.epoch != epoch {
                            return;
                        }
                        this.scopes = scopes.map_err(|e| e.to_string().into());
                        // The first scope (locals) opens by default.
                        let watches = this.watches.len();
                        if let Ok(scopes) = &this.scopes
                            && !scopes.is_empty()
                            && !this
                                .expanded
                                .iter()
                                .any(|p| p.len() == 1 && p[0] >= watches)
                        {
                            this.expanded.insert(vec![watches]);
                        }
                        this.load_expanded(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            _ => self.scopes = Ok(Vec::new()),
        }
        self.evaluate_watches(cx);
    }

    fn evaluate_watches(&mut self, cx: &mut Context<Self>) {
        let expressions = self.services.debug.watches();
        let paused = self.state == DebugState::Paused;
        let old = std::mem::take(&mut self.watches);
        if old.len() != expressions.len() {
            // Paths into the tree shift with the number of watches.
            self.expanded.clear();
            self.children.clear();
        }
        self.watches = expressions
            .iter()
            .map(|e| Watch {
                expression: e.clone(),
                value: None,
            })
            .collect();
        if !paused {
            return;
        }
        let epoch = self.epoch;
        for (ix, expression) in expressions.into_iter().enumerate() {
            let request = self
                .services
                .debug
                .evaluate(&expression, EvaluateContext::Watch);
            cx.spawn(async move |this, cx| {
                let result = request.await;
                let _ = this.update(cx, |this, cx| {
                    if this.epoch != epoch {
                        return;
                    }
                    if let Some(watch) = this.watches.get_mut(ix) {
                        watch.value = Some(result.map_err(|e| e.to_string().into()));
                    }
                    this.load_expanded(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// The variable at `path` (watches first, then scopes).
    pub fn variable_at(&self, path: &[usize]) -> Option<&Variable> {
        let (&first, rest) = path.split_first()?;
        let watches = self.watches.len();
        let mut current = if first < watches {
            self.watches[first].value.as_ref()?.as_ref().ok()?
        } else {
            self.scopes.as_ref().ok()?.get(first - watches)?
        };
        let mut prefix = vec![first];
        for &ix in rest {
            let children = self.children_of(&prefix, current)?;
            current = children.get(ix)?;
            prefix.push(ix);
        }
        Some(current)
    }

    fn children_of<'a>(&'a self, path: &NodePath, var: &'a Variable) -> Option<&'a [Variable]> {
        if !var.children.is_empty() {
            return Some(&var.children);
        }
        match self.children.get(path) {
            Some(Ok(children)) => Some(children),
            _ => None,
        }
    }

    /// Load the children of expanded nodes that are not loaded yet.
    fn load_expanded(&mut self, cx: &mut Context<Self>) {
        let mut paths: Vec<NodePath> = self.expanded.iter().cloned().collect();
        paths.sort_by_key(|p| p.len());
        for path in paths {
            if self.children.contains_key(&path) {
                continue;
            }
            let Some(var) = self.variable_at(&path) else {
                continue;
            };
            if var.reference == 0 {
                continue;
            }
            let request = self.services.debug.children(var.reference);
            let epoch = self.epoch;
            // Mark as loading so it is not requested twice.
            self.children.insert(path.clone(), Ok(Vec::new()));
            cx.spawn(async move |this, cx| {
                let result = request.await;
                let _ = this.update(cx, |this, cx| {
                    if this.epoch != epoch {
                        return;
                    }
                    this.children
                        .insert(path, result.map_err(|e| e.to_string().into()));
                    this.load_expanded(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub fn set_tab(&mut self, tab: DebugTab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    pub fn tab(&self) -> DebugTab {
        self.tab
    }

    pub fn state(&self) -> DebugState {
        self.state
    }

    /// Why the last session ended, or a failed command.
    pub fn message(&self) -> Option<&SharedString> {
        self.message.as_ref()
    }

    /// The text in the console's input.
    pub fn console_input(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn threads(&self) -> &[DebugThread] {
        &self.threads
    }

    pub fn selected_frame(&self) -> Option<(u64, usize)> {
        self.frame
    }

    /// Select a frame: the editors and the variables follow (through the
    /// service's `FrameSelected`).
    pub fn select_frame(
        &mut self,
        thread: u64,
        frame: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.services.debug.select_frame(thread, frame);
        self.frame = Some((thread, frame));
        let location = self
            .threads
            .iter()
            .find(|t| t.id == thread)
            .and_then(|t| t.frames.get(frame))
            .and_then(|f| f.path.clone().map(|p| (p, f.line)));
        if let Some((path, line)) = location {
            let open = OpenLocation::at(path, TextPos::new(line, 0)).focus(false);
            window.dispatch_action(Box::new(open), cx);
        }
        cx.notify();
    }

    /// Visible rows of the variables tree (watches, then scopes).
    pub fn variable_rows(&self) -> Vec<NodePath> {
        let mut rows = Vec::new();
        let roots = self.watches.len() + self.scopes.as_ref().map_or(0, Vec::len);
        for root in 0..roots {
            self.push_rows(vec![root], &mut rows);
        }
        rows
    }

    fn push_rows(&self, path: NodePath, rows: &mut Vec<NodePath>) {
        let Some(var) = self.variable_at(&path) else {
            // A watch without a value yet, or one that failed.
            if path.len() == 1 && watch_root(&path, self.watches.len()).is_some() {
                rows.push(path);
            }
            return;
        };
        let expandable = var.is_expandable();
        let open = self.expanded.contains(&path);
        let count = if expandable && open {
            self.children_of(&path, var).map_or(0, <[Variable]>::len)
        } else {
            0
        };
        rows.push(path.clone());
        for ix in 0..count {
            let mut child = path.clone();
            child.push(ix);
            self.push_rows(child, rows);
        }
    }

    pub fn toggle_variable(&mut self, path: NodePath, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path);
            self.load_expanded(cx);
        }
        cx.notify();
    }

    /// The scopes of the selected frame.
    pub fn scopes(&self) -> &[Variable] {
        self.scopes.as_deref().unwrap_or(&[])
    }

    pub fn watches(&self) -> &[Watch] {
        &self.watches
    }

    pub fn add_watch(&mut self, expression: &str, cx: &mut Context<Self>) {
        self.services.debug.add_watch(expression);
        cx.notify();
    }

    pub fn remove_watch(&mut self, index: usize, cx: &mut Context<Self>) {
        self.services.debug.remove_watch(index);
        cx.notify();
    }

    pub fn breakpoint_count(&self) -> usize {
        self.breakpoints.len()
    }

    pub fn console_lines(&self) -> &[ConsoleEntry] {
        &self.console
    }

    /// Evaluate in the console; the result is appended when it arrives.
    pub fn evaluate(&mut self, expression: &str, cx: &mut Context<Self>) {
        let expression = expression.trim().to_string();
        if expression.is_empty() {
            return;
        }
        let debug = self.services.debug.clone();
        debug.append_console(ConsoleEntry::new(
            ConsoleKind::Input,
            format!("> {expression}"),
        ));
        let request = debug.evaluate(&expression, EvaluateContext::Repl);
        cx.spawn(async move |_, _| {
            let entry = match request.await {
                Ok(value) if value.type_name.is_empty() => {
                    ConsoleEntry::new(ConsoleKind::Result, value.value)
                }
                Ok(value) => ConsoleEntry::new(
                    ConsoleKind::Result,
                    format!("{} ({})", value.value, value.type_name),
                ),
                Err(err) => ConsoleEntry::new(ConsoleKind::Error, err.to_string()),
            };
            debug.append_console(entry);
        })
        .detach();
        self.console_scroll.scroll_to_bottom();
        cx.notify();
    }

    /// Evaluate Expression: the console with `expression` ready to run.
    pub fn prepare_evaluation(
        &mut self,
        expression: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.tab = DebugTab::Console;
        self.input.update(cx, |input, cx| {
            input.set_value(expression.to_string(), window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// The thread toolbar commands act on: the selected frame's, else the
    /// stopped one, else the first.
    fn current_thread(&self) -> Option<u64> {
        self.frame
            .map(|(t, _)| t)
            .or_else(|| self.services.debug.stop_info().map(|s| s.thread))
            .or_else(|| self.threads.first().map(|t| t.id))
    }

    fn report(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Err(err) = result {
            self.message = Some(err.to_string().into());
            cx.notify();
        }
    }

    pub fn resume(&mut self, cx: &mut Context<Self>) {
        let thread = self.current_thread().unwrap_or(0);
        let result = self.services.debug.resume(thread);
        self.report(result, cx);
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        let thread = self.current_thread().unwrap_or(0);
        let result = self.services.debug.pause(thread);
        self.report(result, cx);
    }

    pub fn step(&mut self, kind: StepKind, cx: &mut Context<Self>) {
        let thread = self.current_thread().unwrap_or(0);
        let result = self.services.debug.step(thread, kind);
        self.report(result, cx);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.services.debug.stop();
        cx.notify();
    }

    fn start_editing(&mut self, path: NodePath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(var) = self.variable_at(&path) else {
            return;
        };
        if watch_root(&path, self.watches.len()).is_some() && path.len() == 1 {
            return; // A watch's own value is not assignable.
        }
        let value = var.value.clone();
        self.editing = Some(path);
        self.value_input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// Set Value: assign the edited value through the debugger.
    pub fn commit_value(&mut self, value: &str, cx: &mut Context<Self>) {
        let Some(path) = self.editing.take() else {
            return;
        };
        let Some(name) = self.variable_at(&path).map(|v| v.name.clone()) else {
            return;
        };
        let parent = path[..path.len() - 1].to_vec();
        let reference = if parent.is_empty() {
            0
        } else {
            self.variable_at(&parent).map_or(0, |v| v.reference)
        };
        let request = self.services.debug.set_variable(reference, &name, value);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => this.reload_variables(cx),
                    Err(err) => this.message = Some(err.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != DebugTab::Frames || common::has_command_modifier(&event.keystroke) {
            return;
        }
        if event.keystroke.key == "f2"
            && let Some(path) = self.selected_variable.clone()
        {
            self.start_editing(path, window, cx);
            cx.stop_propagation();
            return;
        }
        // Up/Down move between frames of the selected thread.
        let Some((thread, frame)) = self.frame else {
            return;
        };
        let len = self
            .threads
            .iter()
            .find(|t| t.id == thread)
            .map(|t| t.frames.len())
            .unwrap_or(0);
        if let Some(next) = common::nav(&event.keystroke.key, Some(frame), len) {
            self.select_frame(thread, next, window, cx);
            cx.stop_propagation();
        }
    }

    // -- Rendering ----------------------------------------------------------

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let paused = self.state == DebugState::Paused;
        let running = self.state == DebugState::Running;
        let active = self.state.is_active();
        let tab =
            |id: &'static str, t: DebugTab, key: &str, this: &Self, cx: &mut Context<Self>| {
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .label(tr(key))
                    .selected(this.tab == t)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tab(t, cx)))
            };
        let muted = self.muted;
        common::toolbar("debug-toolbar", cx)
            .child(
                common::tool_button("debug-resume", FerroIcon::Run, tr("panels-debug-resume"))
                    .disabled(!paused)
                    .on_click(cx.listener(|this, _, _, cx| this.resume(cx))),
            )
            .child(
                common::tool_button("debug-pause", FerroIcon::Pause, tr("panels-debug-pause"))
                    .disabled(!running)
                    .on_click(cx.listener(|this, _, _, cx| this.pause(cx))),
            )
            .child(
                common::tool_button(
                    "debug-step-over",
                    FerroIcon::StepOver,
                    tr("panels-debug-step-over"),
                )
                .disabled(!paused)
                .on_click(cx.listener(|this, _, _, cx| this.step(StepKind::Over, cx))),
            )
            .child(
                common::tool_button(
                    "debug-step-into",
                    FerroIcon::StepInto,
                    tr("panels-debug-step-into"),
                )
                .disabled(!paused)
                .on_click(cx.listener(|this, _, _, cx| this.step(StepKind::Into, cx))),
            )
            .child(
                common::tool_button(
                    "debug-step-out",
                    FerroIcon::StepOut,
                    tr("panels-debug-step-out"),
                )
                .disabled(!paused)
                .on_click(cx.listener(|this, _, _, cx| this.step(StepKind::Out, cx))),
            )
            .child(
                common::tool_button("debug-stop", FerroIcon::Stop, tr("panels-debug-stop"))
                    .disabled(!active)
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            )
            .child(
                common::tool_button("debug-mute", FerroIcon::Breakpoint, tr("panels-debug-mute"))
                    .selected(muted)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.services.debug.set_breakpoints_muted(!muted);
                        cx.notify();
                    })),
            )
            .child(div().w(px(8.)))
            .child(tab(
                "debug-tab-frames",
                DebugTab::Frames,
                "panels-debug-frames",
                self,
                cx,
            ))
            .child(tab(
                "debug-tab-console",
                DebugTab::Console,
                "panels-debug-console",
                self,
                cx,
            ))
            .child(tab(
                "debug-tab-breakpoints",
                DebugTab::Breakpoints,
                "panels-debug-breakpoints",
                self,
                cx,
            ))
            .child(div().flex_1())
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .truncate()
                    .child(self.status_text()),
            )
    }

    fn status_text(&self) -> SharedString {
        if let Some(message) = &self.message {
            return message.clone();
        }
        let name = self.session.clone().unwrap_or_default();
        match self.state {
            DebugState::NotStarted => SharedString::default(),
            DebugState::Starting => tr_args("panels-debug-starting", &[("name", name.into())]),
            DebugState::Running => {
                tr_args("panels-debug-session-running", &[("name", name.into())])
            }
            DebugState::Paused => self
                .stop_reason
                .clone()
                .unwrap_or_else(|| tr("panels-debug-paused")),
        }
    }

    fn row(
        id: impl Into<gpui_kit::ElementId>,
        depth: usize,
        selected: bool,
        cx: &App,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let theme = cx.theme();
        h_flex()
            .id(id)
            .h(px(ROW_HEIGHT))
            .flex_none()
            .pl(px(6. + depth as f32 * 14.))
            .pr_2()
            .gap_1()
            .w_full()
            .text_sm()
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .when(selected, |el| el.bg(theme.list_active))
            .hover(|el| el.bg(theme.list_hover))
    }

    fn render_frames(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let mut rows: Vec<AnyElement> = Vec::new();
        for thread in &self.threads {
            let state = if thread.paused {
                tr("panels-debug-paused")
            } else {
                tr("panels-debug-running")
            };
            let thread_id = thread.id;
            let needs_frames = thread.paused && thread.frames.is_empty();
            rows.push(
                Self::row(
                    SharedString::from(format!("thread-{}", thread.id)),
                    0,
                    false,
                    cx,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if needs_frames {
                        let load = this.services.debug.load_frames(thread_id);
                        cx.spawn(async move |_, _| {
                            let _ = load.await;
                        })
                        .detach();
                    }
                }))
                .child(
                    Icon::from(if thread.paused {
                        FerroIcon::Pause
                    } else {
                        FerroIcon::Run
                    })
                    .small()
                    .text_color(muted),
                )
                .child(div().child(thread.name.clone()))
                .child(div().text_xs().text_color(muted).child(state))
                .into_any_element(),
            );
            let mut hidden = 0;
            for (ix, frame) in thread.frames.iter().enumerate() {
                let selected = self.frame == Some((thread_id, ix));
                if frame.is_library && !self.show_library_frames && !selected {
                    hidden += 1;
                    continue;
                }
                let location = frame
                    .path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| format!("{}:{}", n.to_string_lossy(), frame.line + 1))
                    .unwrap_or_default();
                rows.push(
                    Self::row(
                        SharedString::from(format!("frame-{thread_id}-{ix}")),
                        1,
                        selected,
                        cx,
                    )
                    .aria_label(SharedString::from(frame.name.clone()))
                    .when(frame.is_library, |el| el.text_color(muted))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.focus_handle.focus(window, cx);
                        this.select_frame(thread_id, ix, window, cx)
                    }))
                    .child(Icon::from(FerroIcon::StackFrame).small().text_color(muted))
                    .child(div().flex_1().truncate().child(frame.name.clone()))
                    .child(div().text_xs().text_color(muted).child(location))
                    .into_any_element(),
                );
            }
            if hidden > 0 {
                rows.push(
                    Self::row(
                        SharedString::from(format!("library-{}", thread.id)),
                        1,
                        false,
                        cx,
                    )
                    .text_color(muted)
                    .text_xs()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.show_library_frames = true;
                        cx.notify();
                    }))
                    .child(tr_args(
                        "panels-debug-library-frames",
                        &[("count", hidden.into())],
                    ))
                    .into_any_element(),
                );
            }
        }
        let frames = v_flex()
            .id("debug-frames")
            .w(gpui_kit::relative(0.4))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(cx.theme().border)
            .children(rows);
        h_flex()
            .size_full()
            .child(frames)
            .child(div().flex_1().h_full().child(self.render_variables(cx)))
            .into_any_element()
    }

    fn render_variables(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger, border) = (theme.muted_foreground, theme.danger, theme.border);
        let watches = self.watches.len();
        let rows = self.variable_rows();
        let empty = rows.is_empty();
        let list = v_flex()
            .id("debug-variables")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(rows.into_iter().enumerate().map(|(ix, path)| {
                let depth = path.len() - 1;
                let is_watch_root = path.len() == 1 && path[0] < watches;
                let var = self.variable_at(&path);
                let expandable = var.is_some_and(Variable::is_expandable);
                let open = self.expanded.contains(&path);
                let selected = self.selected_variable.as_ref() == Some(&path);
                let editing = self.editing.as_ref() == Some(&path);
                let (name, value, type_name, failed): (
                    SharedString,
                    SharedString,
                    SharedString,
                    bool,
                ) = match (var, is_watch_root) {
                    (Some(v), _) => (
                        v.name.clone().into(),
                        v.value.clone().into(),
                        v.type_name.clone().into(),
                        false,
                    ),
                    (None, true) => {
                        let watch = &self.watches[path[0]];
                        match &watch.value {
                            Some(Err(err)) => (
                                watch.expression.clone().into(),
                                err.clone(),
                                "".into(),
                                true,
                            ),
                            _ => (
                                watch.expression.clone().into(),
                                if self.state == DebugState::Paused {
                                    "…".into()
                                } else {
                                    tr("panels-debug-not-available")
                                },
                                "".into(),
                                false,
                            ),
                        }
                    }
                    (None, false) => ("".into(), "".into(), "".into(), false),
                };
                let is_scope = !is_watch_root && path.len() == 1;
                let click_path = path.clone();
                let edit_path = path.clone();
                Self::row(("variable", ix), depth, selected, cx)
                    .aria_label(name.clone())
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.selected_variable = Some(click_path.clone());
                        if event.click_count() >= 2 && !is_scope {
                            this.start_editing(edit_path.clone(), window, cx);
                        } else if expandable {
                            this.toggle_variable(click_path.clone(), cx);
                        }
                        cx.notify();
                    }))
                    .child(div().w(px(14.)).flex_none().when(expandable, |el| {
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
                    .child(
                        Icon::from(if is_watch_root {
                            FerroIcon::Watch
                        } else {
                            FerroIcon::Variable
                        })
                        .small()
                        .text_color(muted),
                    )
                    .child(div().child(name))
                    .when(!is_scope, |el| {
                        el.child(div().text_color(muted).child("="))
                            .child(if editing {
                                div()
                                    .flex_1()
                                    .child(Input::new(&self.value_input).xsmall())
                                    .into_any_element()
                            } else {
                                div()
                                    .flex_1()
                                    .truncate()
                                    .when(failed, |el| el.text_color(danger))
                                    .child(value)
                                    .into_any_element()
                            })
                            .child(div().text_xs().text_color(muted).child(type_name))
                    })
                    .when(is_watch_root, |el| {
                        let index = path[0];
                        el.child(
                            common::tool_button(
                                ("watch-remove", index),
                                FerroIcon::Close,
                                tr("panels-debug-remove-watch"),
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_watch(index, cx)
                                },
                            )),
                        )
                    })
            }));
        let body = match (&self.scopes, empty) {
            (Err(err), true) => components::empty_state(
                FerroIcon::Error,
                tr("panels-load-failed"),
                Some(err.clone()),
                cx,
            )
            .into_any_element(),
            (_, true) => components::empty_state(
                FerroIcon::Variable,
                if self.state == DebugState::Paused {
                    tr("panels-debug-no-variables")
                } else {
                    tr("panels-debug-not-paused")
                },
                None,
                cx,
            )
            .into_any_element(),
            _ => list.into_any_element(),
        };
        v_flex()
            .size_full()
            .child(
                div().p_1().border_b_1().border_color(border).child(
                    Input::new(&self.watch_input)
                        .xsmall()
                        .aria_label(tr("panels-debug-add-watch")),
                ),
            )
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    fn render_console(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (danger, muted, accent, mono, size, border) = (
            theme.danger,
            theme.muted_foreground,
            theme.info,
            theme.mono_font_family.clone(),
            theme.mono_font_size,
            theme.border,
        );
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .id("debug-console")
                    .track_scroll(&self.console_scroll)
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .overflow_y_scroll()
                    .font_family(mono)
                    .text_size(size)
                    .children(self.console.iter().map(|line| {
                        div()
                            .whitespace_nowrap()
                            .when(
                                matches!(line.kind, ConsoleKind::Stderr | ConsoleKind::Error),
                                |el| el.text_color(danger),
                            )
                            .when(line.kind == ConsoleKind::Info, |el| el.text_color(muted))
                            .when(line.kind == ConsoleKind::Input, |el| el.text_color(accent))
                            .child(line.text.clone())
                    })),
            )
            .child(
                h_flex()
                    .p_1()
                    .gap_1()
                    .border_t_1()
                    .border_color(border)
                    .child(
                        div().flex_1().child(
                            Input::new(&self.input)
                                .small()
                                .aria_label(tr("panels-debug-evaluate")),
                        ),
                    )
                    .child(
                        common::tool_button(
                            "debug-console-clear",
                            FerroIcon::Delete,
                            tr("panels-debug-clear-console"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.services.debug.clear_console();
                            cx.notify();
                        })),
                    ),
            )
            .into_any_element()
    }

    fn render_breakpoints(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger, warning) = (theme.muted_foreground, theme.danger, theme.warning);
        let root = self.services.project.roots().first().cloned();
        let mut rows: Vec<AnyElement> = Vec::new();
        if self.breakpoints.is_empty() {
            rows.push(
                div()
                    .p_2()
                    .text_sm()
                    .text_color(muted)
                    .child(tr("panels-debug-no-breakpoints"))
                    .into_any_element(),
            );
        }
        for (ix, bp) in self.breakpoints.iter().enumerate() {
            let label = format!(
                "{}:{}",
                common::relative(&bp.path, root.as_deref()),
                bp.line + 1
            );
            let detail = bp
                .log_message
                .as_ref()
                .map(|m| tr_args("panels-debug-logs", &[("message", m.clone().into())]))
                .or_else(|| bp.condition.as_ref().map(|c| SharedString::from(c.clone())))
                .or_else(|| match &bp.status {
                    BreakpointStatus::Unverified(Some(reason)) => {
                        Some(SharedString::from(reason.clone()))
                    }
                    _ => None,
                });
            let unbound = matches!(bp.status, BreakpointStatus::Unverified(_));
            let (path, line, enabled) = (bp.path.clone(), bp.line, bp.enabled);
            let (open_path, edit_path, remove_path) =
                (bp.path.clone(), bp.path.clone(), bp.path.clone());
            rows.push(
                Self::row(("breakpoint", ix), 0, false, cx)
                    .aria_label(SharedString::from(label.clone()))
                    .on_click(cx.listener(move |_, event: &ClickEvent, window, cx| {
                        if event.click_count() >= 2 {
                            window.dispatch_action(
                                Box::new(OpenLocation::at(
                                    open_path.clone(),
                                    TextPos::new(line, 0),
                                )),
                                cx,
                            );
                        }
                    }))
                    .child(
                        Checkbox::new(("breakpoint-enabled", ix))
                            .checked(enabled)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                this.services
                                    .debug
                                    .set_breakpoint_enabled(&path, line, *checked);
                                this.reload_breakpoints();
                                cx.notify();
                            })),
                    )
                    .child(Icon::from(FerroIcon::Breakpoint).small().text_color(
                        if !enabled || unbound || self.muted {
                            muted
                        } else if bp.is_logpoint() {
                            warning
                        } else {
                            danger
                        },
                    ))
                    .child(div().flex_1().truncate().child(label))
                    .when_some(detail, |el, d| {
                        el.child(div().text_xs().text_color(muted).truncate().child(d))
                    })
                    .child(
                        common::tool_button(
                            ("breakpoint-edit", ix),
                            FerroIcon::Rename,
                            tr("action-edit-breakpoint"),
                        )
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                crate::dialogs::breakpoint::show(
                                    this.services.clone(),
                                    edit_path.clone(),
                                    line,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        common::tool_button(
                            ("breakpoint-remove", ix),
                            FerroIcon::Close,
                            tr("panels-debug-remove-breakpoint"),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.services.debug.remove_breakpoint(&remove_path, line);
                            this.reload_breakpoints();
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
            );
        }
        if !self.exceptions.is_empty() {
            rows.push(
                div()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("panels-debug-exceptions"))
                    .into_any_element(),
            );
            for (ix, filter) in self.exceptions.iter().enumerate() {
                let id = filter.id.clone();
                rows.push(
                    Self::row(("exception", ix), 0, false, cx)
                        .aria_label(SharedString::from(filter.label.clone()))
                        .child(
                            Checkbox::new(("exception-enabled", ix))
                                .checked(filter.enabled)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    this.services.debug.set_exception_breakpoint(&id, *checked);
                                    this.reload_breakpoints();
                                    cx.notify();
                                })),
                        )
                        .child(Icon::from(FerroIcon::Error).small().text_color(danger))
                        .child(div().flex_1().truncate().child(filter.label.clone()))
                        .when_some(filter.description.clone(), |el, d| {
                            el.child(div().text_xs().text_color(muted).truncate().child(d))
                        })
                        .into_any_element(),
                );
            }
        }
        v_flex()
            .id("debug-breakpoints")
            .size_full()
            .overflow_y_scroll()
            .children(rows)
            .into_any_element()
    }
}

impl Focusable for DebugView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DebugView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let idle = self.state == DebugState::NotStarted;
        let body = match self.tab {
            DebugTab::Frames if idle && self.watches.is_empty() => components::empty_state(
                FerroIcon::Debug,
                tr("debug-empty"),
                self.message.clone(),
                cx,
            )
            .into_any_element(),
            DebugTab::Frames => self.render_frames(cx),
            DebugTab::Console => self.render_console(cx),
            DebugTab::Breakpoints => self.render_breakpoints(cx),
        };
        v_flex()
            .id("debug")
            .track_focus(&self.focus_handle)
            .aria_label(tr("tool-debug"))
            .size_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(self.render_toolbar(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}
