//! Settings → Extensions (Stage 11): the installed extensions with what
//! they contribute and the permissions they ask for — enable, disable,
//! approve, revoke, uninstall — and the registry: install and update.
//!
//! Changes apply at once (not with the Settings window's Apply), as
//! installing does. Installing from the registry approves the permissions
//! the row shows; a package or folder installed from disk waits for
//! **Approve** here.

use ferro_extensions::{Extension, Origin, Permission, package::TrustedKeys, registry::IndexEntry};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        notification::Notification,
        switch::Switch,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};

use crate::{
    app_state::AppState,
    extensions::{self, ExtensionsUi, manager},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Installed,
    Registry,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RegistryState {
    NotLoaded,
    Loading,
    Loaded(Vec<IndexEntry>),
    Failed(String),
}

pub struct ExtensionsPage {
    tab: Tab,
    registry: RegistryState,
    /// The extension being installed.
    busy: Option<String>,
    _task: Option<Task<()>>,
    focus_handle: FocusHandle,
}

/// A permission in words.
pub fn permission_text(p: &Permission) -> SharedString {
    match p {
        Permission::ReadFiles => tr("extension-permission-read"),
        Permission::WriteFiles => tr("extension-permission-write"),
        Permission::Process(None) => tr("extension-permission-process-any"),
        Permission::Process(Some(program)) => tr_args(
            "extension-permission-process",
            &[("program", program.clone().into())],
        ),
        Permission::Network(None) => tr("extension-permission-network-any"),
        Permission::Network(Some(host)) => tr_args(
            "extension-permission-network",
            &[("host", host.clone().into())],
        ),
    }
}

/// What an extension adds, in words: "1 language · 8 actions · 1 panel".
pub fn contributions(ext: &Extension) -> String {
    let m = &ext.manifest;
    let parts = [
        (m.languages.len(), "extension-count-languages"),
        (m.themes.len(), "extension-count-themes"),
        (m.snippets.len(), "extension-count-snippets"),
        (m.run_templates.len(), "extension-count-run-templates"),
        (m.actions.len(), "extension-count-actions"),
        (m.panels.len(), "extension-count-panels"),
        (m.language_servers.len(), "extension-count-servers"),
        (m.debug_adapters.len(), "extension-count-adapters"),
    ];
    parts
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, key)| tr_args(key, &[("count", n.into())]).to_string())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl ExtensionsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            tab: Tab::Installed,
            registry: RegistryState::NotLoaded,
            busy: None,
            _task: None,
            focus_handle: cx.focus_handle(),
        }
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn registry_state(&self) -> &RegistryState {
        &self.registry
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == Tab::Registry && self.registry == RegistryState::NotLoaded {
            self.load_registry(cx);
        }
        cx.notify();
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        manager().set_enabled(id, enabled);
        extensions::apply_changes(cx);
    }

    pub fn approve(&mut self, id: &str, cx: &mut Context<Self>) {
        manager().approve(id);
        extensions::apply_changes(cx);
    }

    pub fn revoke(&mut self, id: &str, cx: &mut Context<Self>) {
        manager().revoke(id);
        extensions::apply_changes(cx);
    }

    pub fn reset(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(wasm) = manager().get(id).and_then(|e| e.wasm_if_created()) {
            wasm.reset();
        }
        cx.notify();
    }

    fn uninstall(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match manager().uninstall(id) {
            Ok(()) => extensions::apply_changes(cx),
            Err(err) => window.push_notification(Notification::error(format!("{err:#}")), cx),
        }
    }

    /// Clone or fetch the registry and list its extensions.
    pub fn load_registry(&mut self, cx: &mut Context<Self>) {
        let settings = AppState::settings(cx).extensions.clone();
        if settings.registry.trim().is_empty() {
            self.registry = RegistryState::Failed(tr("extension-no-registry").to_string());
            cx.notify();
            return;
        }
        self.registry = RegistryState::Loading;
        cx.notify();
        let task = cx.background_spawn(async move {
            let registry = manager().registry(settings.registry.trim())?;
            registry.sync()?;
            let index = registry.index()?;
            anyhow::Ok(index.latest().into_iter().cloned().collect::<Vec<_>>())
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.registry = match result {
                    Ok(entries) => RegistryState::Loaded(entries),
                    Err(err) => RegistryState::Failed(format!("{err:#}")),
                };
                cx.notify();
            });
        }));
    }

    /// Install (or update) a registry entry, approving the permissions the
    /// row lists.
    pub fn install(&mut self, entry: IndexEntry, window: &mut Window, cx: &mut Context<Self>) {
        let settings = AppState::settings(cx).extensions.clone();
        self.busy = Some(entry.id.clone());
        cx.notify();
        let task = cx.background_spawn(async move {
            let manager = manager();
            let registry = manager.registry(settings.registry.trim())?;
            let keys = TrustedKeys(settings.trusted_keys.clone());
            manager.install_from_registry(&registry, &entry, &keys, settings.allow_unsigned, true)
        });
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(ext) => {
                        extensions::apply_changes(cx);
                        window.push_notification(
                            Notification::success(
                                tr_args(
                                    "extension-installed",
                                    &[("name", ext.manifest.name.clone().into())],
                                )
                                .to_string(),
                            ),
                            cx,
                        );
                    }
                    Err(err) => window.push_notification(
                        Notification::error(
                            tr_args(
                                "extension-install-failed",
                                &[("error", format!("{err:#}").into())],
                            )
                            .to_string(),
                        ),
                        cx,
                    ),
                }
                cx.notify();
            });
        }));
    }

    fn origin_label(origin: Origin) -> SharedString {
        match origin {
            Origin::Builtin => tr("extension-origin-builtin"),
            Origin::Installed => tr("extension-origin-installed"),
            Origin::Dev => tr("extension-origin-dev"),
        }
    }

    fn render_installed(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, danger, warning) = (
            theme.muted_foreground,
            theme.border,
            theme.danger,
            theme.warning,
        );
        let manager = manager();
        let problems = manager.problems();
        let rows = manager
            .extensions()
            .into_iter()
            .enumerate()
            .map(|(ix, ext)| {
                let id = ext.id().to_string();
                let enabled = manager.is_enabled(&id);
                let needs_approval = manager.needs_approval(&ext);
                let requested = ext.manifest.permissions.list();
                let wasm = ext.wasm_if_created();
                let disabled_reason = wasm.as_ref().and_then(|w| w.disabled_reason());
                let last_error = wasm.as_ref().and_then(|w| w.last_error());
                let permission_status = if ext.origin == Origin::Builtin {
                    tr("extension-permissions-builtin")
                } else if needs_approval {
                    tr("extension-permissions-needed")
                } else {
                    tr("extension-permissions-approved")
                };
                let (approve_id, revoke_id, uninstall_id, reset_id, switch_id) =
                    (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
                v_flex()
                    .id(("extension-row", ix))
                    .py_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::from(FerroIcon::Extension).small().text_color(muted))
                            .child(
                                div()
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child(ext.manifest.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(ext.manifest.version.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .px_1()
                                    .rounded_sm()
                                    .border_1()
                                    .border_color(border)
                                    .text_color(muted)
                                    .child(Self::origin_label(ext.origin)),
                            )
                            .child(div().flex_1())
                            .when(needs_approval, |el| {
                                el.child(
                                    Button::new(("extension-approve", ix))
                                        .xsmall()
                                        .primary()
                                        .icon(Icon::from(FerroIcon::Permission))
                                        .label(tr("extension-approve"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.approve(&approve_id, cx)
                                        })),
                                )
                            })
                            .when(
                                !needs_approval
                                    && ext.origin != Origin::Builtin
                                    && !requested.is_empty(),
                                |el| {
                                    el.child(
                                        Button::new(("extension-revoke", ix))
                                            .xsmall()
                                            .ghost()
                                            .label(tr("extension-revoke"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.revoke(&revoke_id, cx)
                                            })),
                                    )
                                },
                            )
                            .when(ext.origin != Origin::Builtin, |el| {
                                el.child(
                                    Button::new(("extension-uninstall", ix))
                                        .xsmall()
                                        .ghost()
                                        .icon(Icon::from(FerroIcon::Delete))
                                        .label(tr("extension-uninstall"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.uninstall(&uninstall_id, window, cx)
                                        })),
                                )
                            })
                            .child(
                                Switch::new(("extension-enabled", ix))
                                    .checked(enabled)
                                    .accessibility_label(tr("extension-enabled"))
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        this.set_enabled(&switch_id, *checked, cx)
                                    })),
                            ),
                    )
                    .when(!ext.manifest.description.is_empty(), |el| {
                        el.child(div().text_sm().child(ext.manifest.description.clone()))
                    })
                    .child(div().text_xs().text_color(muted).child(contributions(&ext)))
                    .when(!requested.is_empty(), |el| {
                        el.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(if needs_approval { warning } else { muted })
                                .child(Icon::from(FerroIcon::Permission).xsmall())
                                .child(permission_status)
                                .child(
                                    requested
                                        .iter()
                                        .map(|p| permission_text(p).to_string())
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                ),
                        )
                    })
                    .when_some(disabled_reason.clone(), |el, reason| {
                        el.child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(danger)
                                .child(tr_args(
                                    "extension-fault-disabled",
                                    &[("reason", reason.into())],
                                ))
                                .child(
                                    Button::new(("extension-reset", ix))
                                        .xsmall()
                                        .label(tr("extension-reset"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.reset(&reset_id, cx)
                                        })),
                                ),
                        )
                    })
                    .when(disabled_reason.is_none(), |el| {
                        el.when_some(last_error, |el, error| {
                            el.child(
                                div().text_xs().text_color(danger).child(tr_args(
                                    "extension-last-error",
                                    &[("error", error.into())],
                                )),
                            )
                        })
                    })
                    .into_any_element()
            });
        v_flex()
            .children(problems.into_iter().map(move |p| {
                div()
                    .text_xs()
                    .text_color(danger)
                    .child(p)
                    .into_any_element()
            }))
            .children(rows)
            .into_any_element()
    }

    fn render_registry(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, danger) = (theme.muted_foreground, theme.border, theme.danger);
        match &self.registry {
            RegistryState::NotLoaded | RegistryState::Loading => div()
                .text_sm()
                .text_color(muted)
                .child(tr("extension-registry-loading"))
                .into_any_element(),
            RegistryState::Failed(error) => div()
                .text_sm()
                .text_color(danger)
                .child(error.clone())
                .into_any_element(),
            RegistryState::Loaded(entries) if entries.is_empty() => div()
                .text_sm()
                .text_color(muted)
                .child(tr("extension-registry-empty"))
                .into_any_element(),
            RegistryState::Loaded(entries) => {
                let manager = manager();
                v_flex()
                    .children(entries.iter().cloned().enumerate().map(|(ix, entry)| {
                        let installed = manager.get(&entry.id);
                        let newer = installed.as_ref().is_none_or(|e| {
                            e.origin == Origin::Builtin || entry.semver() > e.manifest.semver()
                        });
                        let label = match &installed {
                            Some(e) if e.origin != Origin::Builtin && newer => {
                                tr("extension-update")
                            }
                            Some(e) if e.origin != Origin::Builtin => {
                                tr("extension-installed-label")
                            }
                            _ => tr("extension-install"),
                        };
                        let busy = self.busy.as_deref() == Some(entry.id.as_str());
                        let permissions = entry.permissions.list();
                        let signed = entry.signature.is_some();
                        let install_entry = entry.clone();
                        v_flex()
                            .id(("registry-row", ix))
                            .py_2()
                            .gap_1()
                            .border_b_1()
                            .border_color(border)
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        Icon::from(FerroIcon::Extension).small().text_color(muted),
                                    )
                                    .child(
                                        div()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child(entry.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(entry.version.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(entry.authors.join(", ")),
                                    )
                                    .when(!signed, |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(danger)
                                                .child(tr("extension-unsigned")),
                                        )
                                    })
                                    .child(div().flex_1())
                                    .child(
                                        Button::new(("registry-install", ix))
                                            .xsmall()
                                            .when(newer, |b| b.primary())
                                            .icon(Icon::from(FerroIcon::Download))
                                            .label(label)
                                            .loading(busy)
                                            .disabled(!newer || self.busy.is_some())
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.install(install_entry.clone(), window, cx)
                                            })),
                                    ),
                            )
                            .when(!entry.description.is_empty(), |el| {
                                el.child(div().text_sm().child(entry.description.clone()))
                            })
                            .child(
                                h_flex()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(Icon::from(FerroIcon::Permission).xsmall())
                                    .child(if permissions.is_empty() {
                                        tr("extension-permissions-none").to_string()
                                    } else {
                                        tr_args(
                                            "extension-permissions-install",
                                            &[(
                                                "permissions",
                                                permissions
                                                    .iter()
                                                    .map(|p| permission_text(p).to_string())
                                                    .collect::<Vec<_>>()
                                                    .join(", ")
                                                    .into(),
                                            )],
                                        )
                                        .to_string()
                                    }),
                            )
                            .into_any_element()
                    }))
                    .into_any_element()
            }
        }
    }
}

impl Focusable for ExtensionsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ExtensionsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let status = cx
            .try_global::<ExtensionsUi>()
            .and_then(|u| u.update_status.clone());
        let toolbar = h_flex()
            .gap_1()
            .flex_wrap()
            .child(
                Button::new("extensions-tab-installed")
                    .small()
                    .label(tr("extension-tab-installed"))
                    .selected(self.tab == Tab::Installed)
                    .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Installed, cx))),
            )
            .child(
                Button::new("extensions-tab-registry")
                    .small()
                    .label(tr("extension-tab-registry"))
                    .selected(self.tab == Tab::Registry)
                    .on_click(cx.listener(|this, _, _, cx| this.set_tab(Tab::Registry, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("extensions-install-file")
                    .ghost()
                    .small()
                    .label(tr("action-install-extension-from-file"))
                    .on_click(|_, window, cx| {
                        window.close_dialog(cx);
                        window.dispatch_action(
                            Box::new(crate::actions::InstallExtensionFromFile),
                            cx,
                        );
                    }),
            )
            .child(
                Button::new("extensions-install-folder")
                    .ghost()
                    .small()
                    .label(tr("action-install-extension-from-folder"))
                    .on_click(|_, window, cx| {
                        window.close_dialog(cx);
                        window.dispatch_action(
                            Box::new(crate::actions::InstallExtensionFromFolder),
                            cx,
                        );
                    }),
            )
            .child(
                Button::new("extensions-refresh")
                    .ghost()
                    .small()
                    .icon(Icon::from(FerroIcon::Refresh))
                    .tooltip(tr("action-reload-extensions"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        extensions::apply_changes(cx);
                        if this.tab == Tab::Registry {
                            this.load_registry(cx);
                        }
                    })),
            );
        let body = match self.tab {
            Tab::Installed => self.render_installed(cx),
            Tab::Registry => self.render_registry(cx),
        };
        v_flex()
            .id("extensions-page")
            .track_focus(&self.focus_handle)
            .size_full()
            .gap_2()
            .child(toolbar)
            .when_some(status, |el, s| {
                el.child(div().text_xs().text_color(muted).child(s))
            })
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr("extension-changes-note")),
            )
            .child(body)
    }
}

/// Every extension's id with its enabled and approval state (tests).
pub fn summary() -> Vec<(String, bool, bool)> {
    let manager = manager();
    manager
        .extensions()
        .iter()
        .map(|e| {
            (
                e.id().to_string(),
                manager.is_enabled(e.id()),
                manager.needs_approval(e),
            )
        })
        .collect()
}
