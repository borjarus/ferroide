//! Add / edit a data source: the engine, where it is, who connects, and
//! Test Connection. Saved in the project's `.ferroide/databases.toml`;
//! the password is kept for the session or saved in FerroIDE's data
//! folder, never in the project.

use std::collections::BTreeMap;

use ferro_services::{DataSource, DbKind, PasswordStorage, Services};
use ferro_ui::{tr, tr_args};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, IntoElement, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{Input, InputState},
        menu::{DropdownMenu as _, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

/// The result of Test Connection.
#[derive(Debug, Clone, PartialEq)]
pub enum TestState {
    Idle,
    Running,
    Ok(String),
    Failed(String),
}

pub struct DataSourceDialog {
    services: Services,
    /// The id of the edited source; empty for a new one.
    id: String,
    kind: DbKind,
    name: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    database: Entity<InputState>,
    user: Entity<InputState>,
    password: Entity<InputState>,
    file: Entity<InputState>,
    url: Entity<InputState>,
    options: Entity<InputState>,
    save_password: bool,
    read_only: bool,
    pub(crate) test: TestState,
    pub(crate) error: Option<String>,
    focus_handle: FocusHandle,
    task: Task<()>,
}

/// `key=value; key=value` → a map.
pub fn parse_options(text: &str) -> BTreeMap<String, String> {
    text.split([';', '\n'])
        .filter_map(|part| {
            let (k, v) = part.split_once('=')?;
            let k = k.trim();
            (!k.is_empty()).then(|| (k.to_string(), v.trim().to_string()))
        })
        .collect()
}

pub fn format_options(options: &BTreeMap<String, String>) -> String {
    options
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

impl DataSourceDialog {
    pub fn new(
        services: Services,
        existing: Option<DataSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = existing.unwrap_or_else(|| DataSource {
            kind: DbKind::PostgreSql,
            host: "localhost".into(),
            ..Default::default()
        });
        let input =
            |value: String, placeholder: &str, window: &mut Window, cx: &mut Context<Self>| {
                let placeholder = tr(placeholder);
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                })
            };
        let port = if source.port == 0 {
            String::new()
        } else {
            source.port.to_string()
        };
        let password_value = !source.id.is_empty() && services.database.has_password(&source.id);
        let password = input(
            String::new(),
            "tools-db-field-password-placeholder",
            window,
            cx,
        );
        password.update(cx, |p, cx| p.set_masked(true, window, cx));
        Self {
            id: source.id.clone(),
            kind: source.kind,
            name: input(
                source.name.clone(),
                "tools-db-field-name-placeholder",
                window,
                cx,
            ),
            host: input(
                source.host.clone(),
                "tools-db-field-host-placeholder",
                window,
                cx,
            ),
            port: input(port, "tools-db-field-port-placeholder", window, cx),
            database: input(
                source.database.clone(),
                "tools-db-field-database-placeholder",
                window,
                cx,
            ),
            user: input(
                source.user.clone(),
                "tools-db-field-user-placeholder",
                window,
                cx,
            ),
            password,
            file: input(
                source.file.clone(),
                "tools-db-field-file-placeholder",
                window,
                cx,
            ),
            url: input(
                source.url.clone(),
                "tools-db-field-url-placeholder",
                window,
                cx,
            ),
            options: input(
                format_options(&source.options),
                "tools-db-field-options-placeholder",
                window,
                cx,
            ),
            save_password: password_value,
            read_only: source.read_only,
            test: TestState::Idle,
            error: None,
            focus_handle: cx.focus_handle(),
            task: Task::ready(()),
            services,
        }
    }

    pub fn set_kind(&mut self, kind: DbKind, cx: &mut Context<Self>) {
        self.kind = kind;
        self.test = TestState::Idle;
        cx.notify();
    }

    pub fn set_field(
        &mut self,
        field: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = match field {
            "name" => &self.name,
            "host" => &self.host,
            "port" => &self.port,
            "database" => &self.database,
            "user" => &self.user,
            "password" => &self.password,
            "file" => &self.file,
            "url" => &self.url,
            "options" => &self.options,
            _ => return,
        };
        input.update(cx, |i, cx| i.set_value(value.to_string(), window, cx));
    }

    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.read_only = read_only;
        cx.notify();
    }

    /// The source as filled in.
    pub fn source(&self, cx: &App) -> DataSource {
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let file = value(&self.file);
        let name = value(&self.name);
        let name = if name.is_empty() {
            match self.kind {
                DbKind::Sqlite => std::path::Path::new(&file)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.kind.display_name().to_string()),
                _ => format!("{}@{}", self.kind.display_name(), value(&self.host)),
            }
        } else {
            name
        };
        DataSource {
            id: self.id.clone(),
            name,
            kind: self.kind,
            host: value(&self.host),
            port: value(&self.port).parse().unwrap_or(0),
            database: value(&self.database),
            user: value(&self.user),
            file,
            url: value(&self.url),
            options: parse_options(&value(&self.options)),
            read_only: self.read_only,
        }
    }

    fn password(&self, cx: &App) -> Option<String> {
        let text = self.password.read(cx).value().to_string();
        (!text.is_empty()).then_some(text)
    }

    pub fn test_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.source(cx);
        // Empty: the source's known password, if any.
        let password = self.password(cx);
        self.test = TestState::Running;
        cx.notify();
        let test = self.services.database.test_connection(source, password);
        self.task = cx.spawn_in(window, async move |this, cx| {
            let result = test.await;
            let _ = this.update(cx, |this, cx| {
                this.test = match result {
                    Ok(version) => TestState::Ok(version),
                    Err(err) => TestState::Failed(format!("{err:#}")),
                };
                cx.notify();
            });
        });
    }

    /// Save the source (and its password); returns its id.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<String> {
        let source = self.source(cx);
        if source.kind.is_file() && source.file.is_empty() && source.url.is_empty() {
            self.error = Some(tr("tools-db-file-required").to_string());
            cx.notify();
            return None;
        }
        match self.services.database.save_source(source) {
            Ok(id) => {
                if let Some(password) = self.password(cx) {
                    let storage = if self.save_password {
                        PasswordStorage::Saved
                    } else {
                        PasswordStorage::Session
                    };
                    self.services
                        .database
                        .set_password(&id, Some(password), storage);
                }
                window.close_dialog(cx);
                Some(id)
            }
            Err(err) => {
                self.error = Some(format!("{err:#}"));
                cx.notify();
                None
            }
        }
    }

    fn browse_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("tools-db-pick-file")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    let text = path.to_string_lossy().into_owned();
                    this.file.update(cx, |i, cx| i.set_value(text, window, cx));
                });
            }
        })
        .detach();
    }
}

impl Focusable for DataSourceDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DataSourceDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger, success) = (theme.muted_foreground, theme.danger, theme.success);
        let field = |label: &str, input: &Entity<InputState>| {
            v_flex()
                .gap_1()
                .flex_1()
                .child(div().text_xs().text_color(muted).child(tr(label)))
                .child(Input::new(input).small().aria_label(tr(label)))
        };
        let this = cx.entity().downgrade();
        let kind_button = Button::new("data-source-kind")
            .small()
            .outline()
            .label(self.kind.display_name())
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for kind in DbKind::ALL {
                    let this = this.clone();
                    menu = menu.item(PopupMenuItem::new(kind.display_name()).on_click(
                        move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.set_kind(kind, cx));
                        },
                    ));
                }
                menu
            });
        let server = !self.kind.is_file();
        let test_line = match &self.test {
            TestState::Idle => None,
            TestState::Running => Some((tr("tools-db-testing"), muted)),
            TestState::Ok(version) => Some((
                tr_args("tools-db-test-ok", &[("version", version.clone().into())]),
                success,
            )),
            TestState::Failed(error) => Some((
                tr_args("tools-db-test-failed", &[("error", error.clone().into())]),
                danger,
            )),
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .items_end()
                    .child(field("tools-db-field-name", &self.name))
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(tr("tools-db-field-kind")),
                            )
                            .child(kind_button),
                    ),
            )
            .when(server, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .child(field("tools-db-field-host", &self.host))
                        .child(
                            div()
                                .w(px(110.))
                                .child(field("tools-db-field-port", &self.port)),
                        ),
                )
                .child(field("tools-db-field-database", &self.database))
                .child(
                    h_flex()
                        .gap_2()
                        .child(field("tools-db-field-user", &self.user))
                        .child(
                            v_flex()
                                .gap_1()
                                .flex_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(tr("tools-db-field-password")),
                                )
                                .child(
                                    Input::new(&self.password)
                                        .small()
                                        .mask_toggle()
                                        .aria_label(tr("tools-db-field-password")),
                                ),
                        ),
                )
                .child(
                    Checkbox::new("data-source-save-password")
                        .label(tr("tools-db-save-password"))
                        .checked(self.save_password)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.save_password = *checked;
                            cx.notify();
                        })),
                )
            })
            .when(!server, |el| {
                el.child(
                    h_flex()
                        .gap_2()
                        .items_end()
                        .child(field("tools-db-field-file", &self.file))
                        .child(
                            Button::new("data-source-browse")
                                .small()
                                .label(tr("tools-db-browse"))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.browse_file(window, cx)),
                                ),
                        ),
                )
            })
            .child(field("tools-db-field-url", &self.url))
            .child(field("tools-db-field-options", &self.options))
            .child(
                Checkbox::new("data-source-read-only")
                    .label(tr("tools-db-read-only"))
                    .checked(self.read_only)
                    .on_click(
                        cx.listener(|this, checked: &bool, _, cx| this.set_read_only(*checked, cx)),
                    ),
            )
            .when_some(test_line, |el, (text, color)| {
                el.child(div().text_sm().text_color(color).child(text))
            })
            .when_some(self.error.clone(), |el, e| {
                el.child(div().text_sm().text_color(danger).child(e))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("data-source-test")
                            .small()
                            .label(tr("tools-db-test"))
                            .disabled(self.test == TestState::Running)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.test_connection(window, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("data-source-cancel")
                            .small()
                            .label(tr("settings-cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("data-source-save")
                            .small()
                            .primary()
                            .label(tr("tools-db-save"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(window, cx);
                            })),
                    ),
            )
    }
}

/// Open the dialog for a new source (`None`) or an existing one.
pub fn show(
    services: Services,
    existing: Option<DataSource>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<DataSourceDialog> {
    let title: SharedString = if existing.is_some() {
        tr("tools-db-edit-source")
    } else {
        tr("action-add-data-source")
    };
    let view = cx.new(|cx| DataSourceDialog::new(services, existing, window, cx));
    let content = view.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(title.clone())
            .w(px(560.))
            .child(content.clone())
    });
    let name = view.read(cx).name.clone();
    name.update(cx, |i, cx| i.focus(window, cx));
    view
}

/// Ask for the password of a source (after a failed login).
pub fn ask_password(services: Services, source: DataSource, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        state.set_masked(true, window, cx);
        state
    });
    let save = cx.new(|_| false);
    let title = tr_args(
        "tools-db-password-title",
        &[("name", source.name.clone().into())],
    );
    let (focus_input, id) = (input.clone(), source.id.clone());
    window.open_dialog(cx, move |dialog, _, cx| {
        let (input, save_flag, services, id) =
            (input.clone(), save.clone(), services.clone(), id.clone());
        let saving = *save_flag.read(cx);
        dialog.title(title.clone()).w(px(420.)).child(
            v_flex()
                .gap_3()
                .child(Input::new(&input).small().mask_toggle())
                .child(
                    Checkbox::new("password-save")
                        .label(tr("tools-db-save-password"))
                        .checked(saving)
                        .on_click({
                            let save_flag = save_flag.clone();
                            move |checked: &bool, _, cx| {
                                let checked = *checked;
                                save_flag.update(cx, |s, cx| {
                                    *s = checked;
                                    cx.notify();
                                });
                            }
                        }),
                )
                .child(
                    h_flex().gap_2().child(div().flex_1()).child(
                        Button::new("password-ok")
                            .small()
                            .primary()
                            .label(tr("tools-db-connect"))
                            .on_click(move |_, window, cx| {
                                let password = input.read(cx).value().to_string();
                                let storage = if *save_flag.read(cx) {
                                    PasswordStorage::Saved
                                } else {
                                    PasswordStorage::Session
                                };
                                services.database.set_password(&id, Some(password), storage);
                                services.database.refresh(&id);
                                window.close_dialog(cx);
                            }),
                    ),
                ),
        )
    });
    focus_input.update(cx, |i, cx| i.focus(window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_round_trip() {
        let options = parse_options(" sslmode = require ; application_name=x;; =bad");
        assert_eq!(options.get("sslmode").map(String::as_str), Some("require"));
        assert_eq!(options.len(), 2);
        assert_eq!(
            format_options(&options),
            "application_name=x; sslmode=require"
        );
    }
}
