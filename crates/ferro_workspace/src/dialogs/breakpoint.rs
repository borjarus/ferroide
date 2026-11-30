//! Breakpoint properties (Stage 10): enabled, condition, hit count and a
//! log message, which makes it a logpoint (IntelliJ's "Suspend" off with
//! "Evaluate and log").

use std::path::PathBuf;

use ferro_services::{Breakpoint, Services};
use ferro_ui::{tr, tr_args};
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement as _,
    Render, Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div, px,
};

pub struct BreakpointDialog {
    services: Services,
    path: PathBuf,
    line: u32,
    enabled: bool,
    condition: Entity<InputState>,
    hit_condition: Entity<InputState>,
    log_message: Entity<InputState>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl BreakpointDialog {
    pub fn new(
        services: Services,
        path: PathBuf,
        line: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let existing = services
            .debug
            .breakpoints_in(&path)
            .into_iter()
            .find(|b| b.line == line)
            .unwrap_or_else(|| Breakpoint::new(&path, line));
        let input = |placeholder: &str,
                     value: Option<String>,
                     window: &mut Window,
                     cx: &mut Context<Self>| {
            let placeholder = tr(placeholder);
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value.unwrap_or_default())
            })
        };
        let condition = input(
            "dialogs-breakpoint-condition-placeholder",
            existing.condition.clone(),
            window,
            cx,
        );
        let hit_condition = input(
            "dialogs-breakpoint-hit-placeholder",
            existing.hit_condition.clone(),
            window,
            cx,
        );
        let log_message = input(
            "dialogs-breakpoint-log-placeholder",
            existing.log_message.clone(),
            window,
            cx,
        );
        let mut subscriptions = Vec::new();
        for input in [&condition, &hit_condition, &log_message] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.apply(window, cx);
                    }
                },
            ));
        }
        Self {
            services,
            path,
            line,
            enabled: existing.enabled,
            condition,
            hit_condition,
            log_message,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn set_condition(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.condition
            .update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
    }

    pub fn set_log_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.log_message
            .update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
    }

    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.enabled = enabled;
        cx.notify();
    }

    /// The breakpoint as edited.
    pub fn breakpoint(&self, cx: &gpui_kit::App) -> Breakpoint {
        let value = |input: &Entity<InputState>| {
            let text = input.read(cx).value().trim().to_string();
            (!text.is_empty()).then_some(text)
        };
        Breakpoint {
            enabled: self.enabled,
            condition: value(&self.condition),
            hit_condition: value(&self.hit_condition),
            log_message: value(&self.log_message),
            ..Breakpoint::new(&self.path, self.line)
        }
    }

    /// Save the breakpoint (adding it when the line had none).
    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.services.debug.update_breakpoint(self.breakpoint(cx));
        window.close_dialog(cx);
    }

    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.services.debug.remove_breakpoint(&self.path, self.line);
        window.close_dialog(cx);
    }
}

impl Focusable for BreakpointDialog {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for BreakpointDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let field = |label: &str, input: &Entity<InputState>, hint: &str| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(tr(label)))
                .child(Input::new(input).small().aria_label(tr(label)))
                .child(div().text_xs().text_color(muted).child(tr(hint)))
        };
        v_flex()
            .gap_3()
            .child(
                Checkbox::new("breakpoint-dialog-enabled")
                    .label(tr("dialogs-breakpoint-enabled"))
                    .checked(self.enabled)
                    .on_click(
                        cx.listener(|this, checked: &bool, _, cx| this.set_enabled(*checked, cx)),
                    ),
            )
            .child(field(
                "dialogs-breakpoint-condition",
                &self.condition,
                "dialogs-breakpoint-condition-hint",
            ))
            .child(field(
                "dialogs-breakpoint-hit",
                &self.hit_condition,
                "dialogs-breakpoint-hit-hint",
            ))
            .child(field(
                "dialogs-breakpoint-log",
                &self.log_message,
                "dialogs-breakpoint-log-hint",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("breakpoint-dialog-remove")
                            .small()
                            .danger()
                            .label(tr("dialogs-breakpoint-remove"))
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("breakpoint-dialog-cancel")
                            .small()
                            .label(tr("settings-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("breakpoint-dialog-ok")
                            .small()
                            .primary()
                            .label(tr("dialogs-breakpoint-save"))
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    ),
            )
    }
}

/// Open the dialog for line `line` (0-based) of `path`.
pub fn show(
    services: Services,
    path: PathBuf,
    line: u32,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> Entity<BreakpointDialog> {
    let title = tr_args(
        "dialogs-breakpoint-title",
        &[
            (
                "file",
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
                    .into(),
            ),
            ("line", (line + 1).into()),
        ],
    );
    let view = cx.new(|cx| BreakpointDialog::new(services, path, line, window, cx));
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title.clone())
            .w(px(480.))
            .child(content.clone())
    });
    let condition = view.read(cx).condition.clone();
    condition.update(cx, |i, cx| i.focus(window, cx));
    view
}
