//! Small dialogs the version control actions share: a one-line input with
//! an optional checkbox (New Branch, Rename, Stash, Shelve, New Changelist,
//! Checkout Revision…) and a confirmation listing what will happen
//! (Rollback, force-delete a branch, Abort).
//!
//! Each dialog runs its callback after closing itself, so a callback may
//! open the next dialog. Tests reach the last opened dialog through
//! [`last_input`] and [`last_confirm`].

use std::rc::Rc;

use ferro_ui::{FerroIcon, tr};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, Global, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _, WindowExt as _,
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

/// Checks the text; returns the problem to show under the input.
pub type Validate = Rc<dyn Fn(&str, &App) -> Option<SharedString>>;
/// Runs with the text and the checkbox state once the dialog closed.
pub type OnConfirm = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;
/// Runs once the confirmation dialog closed.
pub type OnOk = Rc<dyn Fn(&mut Window, &mut App)>;

/// The last dialogs opened, for tests.
#[derive(Default)]
struct LastPrompts {
    input: Option<WeakEntity<InputDialog>>,
    confirm: Option<WeakEntity<ConfirmDialog>>,
}
impl Global for LastPrompts {}

/// The input dialog opened last, while it is alive.
pub fn last_input(cx: &App) -> Option<Entity<InputDialog>> {
    cx.try_global::<LastPrompts>()?.input.as_ref()?.upgrade()
}

/// The confirmation dialog opened last, while it is alive.
pub fn last_confirm(cx: &App) -> Option<Entity<ConfirmDialog>> {
    cx.try_global::<LastPrompts>()?.confirm.as_ref()?.upgrade()
}

/// What an input dialog asks for.
pub struct PromptSpec {
    pub title: SharedString,
    pub label: SharedString,
    pub value: String,
    pub placeholder: Option<SharedString>,
    /// A checkbox under the input: its label and initial state.
    pub checkbox: Option<(SharedString, bool)>,
    /// A line of context above the input ("Push main → origin/main").
    pub note: Option<SharedString>,
    pub ok: SharedString,
    pub validate: Option<Validate>,
    pub on_confirm: OnConfirm,
}

impl PromptSpec {
    pub fn new(
        title: SharedString,
        label: SharedString,
        ok: SharedString,
        on_confirm: impl Fn(String, bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            title,
            label,
            value: String::new(),
            placeholder: None,
            checkbox: None,
            note: None,
            ok,
            validate: None,
            on_confirm: Rc::new(on_confirm),
        }
    }

    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self
    }

    pub fn placeholder(mut self, placeholder: SharedString) -> Self {
        self.placeholder = Some(placeholder);
        self
    }

    pub fn checkbox(mut self, label: SharedString, checked: bool) -> Self {
        self.checkbox = Some((label, checked));
        self
    }

    pub fn note(mut self, note: SharedString) -> Self {
        self.note = Some(note);
        self
    }

    pub fn validate(
        mut self,
        validate: impl Fn(&str, &App) -> Option<SharedString> + 'static,
    ) -> Self {
        self.validate = Some(Rc::new(validate));
        self
    }
}

pub struct InputDialog {
    label: SharedString,
    note: Option<SharedString>,
    input: Entity<InputState>,
    checkbox: Option<(SharedString, bool)>,
    ok: SharedString,
    validate: Option<Validate>,
    on_confirm: OnConfirm,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl InputDialog {
    fn new(spec: PromptSpec, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let value = spec.value.clone();
        let placeholder = spec.placeholder.clone();
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx).default_value(value);
            match placeholder {
                Some(p) => state.placeholder(p),
                None => state,
            }
        });
        let subscriptions =
            vec![
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter { .. } => this.confirm(window, cx),
                        InputEvent::Change => {
                            this.error = None;
                            cx.notify();
                        }
                        _ => {}
                    }
                }),
            ];
        Self {
            label: spec.label,
            note: spec.note,
            input,
            checkbox: spec.checkbox,
            ok: spec.ok,
            validate: spec.validate,
            on_confirm: spec.on_confirm,
            error: None,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub fn value(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn set_value(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |i, cx| i.set_value(text.to_string(), window, cx));
        self.error = None;
        cx.notify();
    }

    pub fn is_checked(&self) -> bool {
        self.checkbox.as_ref().is_some_and(|(_, c)| *c)
    }

    pub fn set_checked(&mut self, checked: bool, cx: &mut Context<Self>) {
        if let Some((_, c)) = &mut self.checkbox {
            *c = checked;
            cx.notify();
        }
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Validate, close and run the callback.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.value(cx);
        if let Some(validate) = &self.validate
            && let Some(error) = validate(&value, cx)
        {
            self.error = Some(error);
            cx.notify();
            return;
        }
        let checked = self.is_checked();
        let on_confirm = self.on_confirm.clone();
        window.close_dialog(cx);
        on_confirm(value, checked, window, cx);
    }
}

impl Focusable for InputDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for InputDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        v_flex()
            .id("vcs-input-dialog")
            .track_focus(&self.focus_handle)
            .gap_3()
            .when_some(self.note.clone(), |el, note| {
                el.child(div().text_sm().text_color(muted).child(note))
            })
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(muted).child(self.label.clone()))
                    .child(Input::new(&self.input).aria_label(self.label.clone())),
            )
            .when_some(self.checkbox.clone(), |el, (label, checked)| {
                el.child(
                    Checkbox::new("vcs-input-check")
                        .label(label)
                        .checked(checked)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.set_checked(*checked, cx)
                        })),
                )
            })
            .when_some(self.error.clone(), |el, err| {
                el.child(
                    h_flex()
                        .id("vcs-input-error")
                        .gap_1()
                        .text_sm()
                        .text_color(danger)
                        .child(Icon::from(FerroIcon::Error).small())
                        .child(err),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("vcs-input-cancel")
                            .small()
                            .label(tr("settings-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("vcs-input-ok")
                            .small()
                            .primary()
                            .label(self.ok.clone())
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    ),
            )
    }
}

/// Open an input dialog and focus its input.
pub fn prompt(spec: PromptSpec, window: &mut Window, cx: &mut App) -> Entity<InputDialog> {
    let title = spec.title.clone();
    let view = cx.new(|cx| InputDialog::new(spec, window, cx));
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title.clone())
            .w(px(460.))
            .child(content.clone())
    });
    let input = view.read(cx).input.clone();
    input.update(cx, |i, cx| i.focus(window, cx));
    cx.default_global::<LastPrompts>().input = Some(view.downgrade());
    view
}

pub struct ConfirmDialog {
    message: SharedString,
    items: Vec<String>,
    ok: SharedString,
    danger: bool,
    on_ok: OnOk,
    focus_handle: FocusHandle,
}

impl ConfirmDialog {
    pub fn items(&self) -> &[String] {
        &self.items
    }

    pub fn message(&self) -> &SharedString {
        &self.message
    }

    /// Close and run the callback.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_ok = self.on_ok.clone();
        window.close_dialog(cx);
        on_ok(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "enter" {
            self.confirm(window, cx);
            cx.stop_propagation();
        }
    }
}

impl Focusable for ConfirmDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ConfirmDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let ok = Button::new("vcs-confirm-ok")
            .small()
            .label(self.ok.clone())
            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)));
        let ok = if self.danger {
            ok.danger()
        } else {
            ok.primary()
        };
        v_flex()
            .id("vcs-confirm-dialog")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .gap_3()
            .child(div().text_sm().child(self.message.clone()))
            .when(!self.items.is_empty(), |el| {
                el.child(
                    v_flex()
                        .id("vcs-confirm-items")
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .p_1()
                        .border_1()
                        .border_color(border)
                        .rounded_md()
                        .text_xs()
                        .text_color(muted)
                        .children(self.items.iter().map(|item| div().child(item.clone()))),
                )
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("vcs-confirm-cancel")
                            .small()
                            .label(tr("settings-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(ok),
            )
    }
}

/// Ask for confirmation; `on_ok` runs after the dialog closed.
#[allow(clippy::too_many_arguments)]
pub fn confirm(
    title: SharedString,
    message: SharedString,
    items: Vec<String>,
    ok: SharedString,
    danger: bool,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConfirmDialog> {
    let view = cx.new(|cx| ConfirmDialog {
        message,
        items,
        ok,
        danger,
        on_ok: Rc::new(on_ok),
        focus_handle: cx.focus_handle(),
    });
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title.clone())
            .w(px(480.))
            .child(content.clone())
    });
    let handle = view.read(cx).focus_handle.clone();
    handle.focus(window, cx);
    cx.default_global::<LastPrompts>().confirm = Some(view.downgrade());
    view
}

/// Check a new branch name against git's rules (`git check-ref-format`),
/// returning the message id of the problem.
pub fn validate_branch_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        return Err("vcs-branch-name-empty");
    }
    let bad = name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name == "@"
        || name == "HEAD"
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name.split('/').any(|part| part.starts_with('.'))
        || name
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c));
    if bad {
        Err("vcs-branch-name-invalid")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::validate_branch_name;

    #[test]
    fn branch_names_follow_git_rules() {
        for good in [
            "main",
            "feature/FERRO-1-x",
            "fix_crash",
            "release/1.0",
            "żółw",
        ] {
            assert_eq!(validate_branch_name(good), Ok(()), "{good}");
        }
        assert_eq!(validate_branch_name(" "), Err("vcs-branch-name-empty"));
        for bad in [
            "a b", "a..b", "-x", "x/", "/x", "x.lock", "a~1", "a^", "a:b", "a?", "a*", "a[",
            "a\\b", "x.", "a//b", ".hidden", "a/.b", "a@{1}", "HEAD",
        ] {
            assert_eq!(
                validate_branch_name(bad),
                Err("vcs-branch-name-invalid"),
                "{bad}"
            );
        }
    }
}
