//! The Extensions tool window: the data-driven panels of extensions
//! (Stage 11). An extension describes rows — a tree with labels, details,
//! icons and locations — and FerroIDE renders them; extensions never run UI
//! code. Content is asked for on the background executor (the call has the
//! extension's time limit) when the panel is shown or refreshed.

use std::{collections::HashSet, path::PathBuf, sync::Arc};

use ferro_extensions::{Extension, manifest::PanelEntry, runtime::PanelContent};
use ferro_services::{Services, TextPos};
use ferro_ui::{FerroIcon, components, tr};
use gpui_kit::{
    AnyView, App, AppContext as _, ClickEvent, Context, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex, v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use super::common::{self, ROW_HEIGHT};
use crate::{extensions::ApplyExtensionOutcome, requests::OpenLocation};

/// What the selected panel shows.
#[derive(Debug, Clone, PartialEq)]
pub enum PanelState {
    Loading,
    Loaded(PanelContent),
    Failed(String),
}

pub struct ExtensionPanelsView {
    services: Services,
    panels: Vec<(Arc<Extension>, PanelEntry)>,
    selected_panel: usize,
    state: PanelState,
    /// Ids of collapsed rows (rows with children start expanded only when
    /// the extension says so).
    expanded: HashSet<String>,
    rows: Vec<usize>,
    selected: Option<usize>,
    generation: u64,
    _load: Option<Task<()>>,
    focus_handle: FocusHandle,
}

pub fn build(services: Services, _window: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| ExtensionPanelsView::new(services, cx)).into()
}

fn icon(name: Option<&str>) -> FerroIcon {
    match name.unwrap_or_default() {
        "file" => FerroIcon::File,
        "folder" => FerroIcon::Folder,
        "warning" => FerroIcon::Warning,
        "error" => FerroIcon::Error,
        "ok" => FerroIcon::Ok,
        "run" => FerroIcon::Run,
        "search" => FerroIcon::Search,
        "code" => FerroIcon::FileCode,
        "chart" => FerroIcon::Chart,
        _ => FerroIcon::Info,
    }
}

impl ExtensionPanelsView {
    pub fn new(services: Services, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            services,
            panels: Vec::new(),
            selected_panel: 0,
            state: PanelState::Loading,
            expanded: HashSet::new(),
            rows: Vec::new(),
            selected: None,
            generation: 0,
            _load: None,
            focus_handle: cx.focus_handle(),
        };
        this.refresh(cx);
        this
    }

    /// The panels of enabled extensions: (extension id, panel id, title).
    pub fn panels(&self) -> Vec<(String, String, String)> {
        let language = ferro_i18n::locale().code();
        self.panels
            .iter()
            .map(|(e, p)| {
                (
                    e.id().to_string(),
                    p.id.clone(),
                    p.title_in(language).to_string(),
                )
            })
            .collect()
    }

    pub fn state(&self) -> &PanelState {
        &self.state
    }

    /// Labels of the visible rows, indented by depth (tests).
    pub fn visible_rows(&self) -> Vec<String> {
        let PanelState::Loaded(content) = &self.state else {
            return Vec::new();
        };
        self.rows
            .iter()
            .map(|&i| {
                let item = &content.items[i];
                format!("{}{}", "  ".repeat(self.depth(content, i)), item.label)
            })
            .collect()
    }

    pub fn select_panel(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_panel = index;
        self.expanded.clear();
        self.load(cx);
    }

    /// Ask the extensions again: the list of panels and the selected one's
    /// rows.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.panels = crate::extensions::manager().panels();
        if self.selected_panel >= self.panels.len() {
            self.selected_panel = 0;
        }
        self.generation = cx
            .try_global::<crate::extensions::ExtensionsUi>()
            .map_or(0, |u| u.generation);
        self.load(cx);
    }

    fn context(&self) -> ferro_extensions::runtime::Context {
        ferro_extensions::runtime::Context {
            project_root: self
                .services
                .project
                .roots()
                .first()
                .map(|r| r.to_string_lossy().into_owned()),
            file: None,
            language: None,
            selection: None,
            line: None,
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let Some((ext, panel)) = self.panels.get(self.selected_panel).cloned() else {
            self.state = PanelState::Loaded(PanelContent {
                items: Vec::new(),
                empty_text: None,
            });
            self.rebuild_rows();
            cx.notify();
            return;
        };
        self.state = PanelState::Loading;
        cx.notify();
        let context = self.context();
        let id = ext.id().to_string();
        let task = cx.background_spawn(async move {
            crate::extensions::manager().panel_content(&id, &panel.id, context)
        });
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(content) => {
                        for item in &content.items {
                            if item.expanded {
                                this.expanded.insert(item.id.clone());
                            }
                        }
                        PanelState::Loaded(content)
                    }
                    Err(err) => PanelState::Failed(err.to_string()),
                };
                this.selected = None;
                this.rebuild_rows();
                cx.notify();
            });
        }));
    }

    fn depth(&self, content: &PanelContent, mut index: usize) -> usize {
        let mut depth = 0;
        while let Some(parent) = content.items[index].parent.as_deref() {
            match content.items.iter().position(|i| i.id == parent) {
                Some(p) if depth < 32 => {
                    depth += 1;
                    index = p;
                }
                _ => break,
            }
        }
        depth
    }

    /// The visible rows: depth-first, children of collapsed rows hidden.
    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let PanelState::Loaded(content) = &self.state else {
            return;
        };
        fn visit(
            content: &PanelContent,
            parent: Option<&str>,
            expanded: &HashSet<String>,
            depth: usize,
            out: &mut Vec<usize>,
        ) {
            if depth > 32 {
                return;
            }
            for (i, item) in content.items.iter().enumerate() {
                if item.parent.as_deref() == parent {
                    out.push(i);
                    if expanded.contains(&item.id) {
                        visit(content, Some(&item.id), expanded, depth + 1, out);
                    }
                }
            }
        }
        let known: HashSet<&str> = content.items.iter().map(|i| i.id.as_str()).collect();
        let mut rows = Vec::new();
        // Rows whose parent does not exist show at the top level.
        visit(content, None, &self.expanded, 0, &mut rows);
        for (i, item) in content.items.iter().enumerate() {
            if item.parent.as_deref().is_some_and(|p| !known.contains(p)) {
                rows.push(i);
            }
        }
        self.rows = rows;
    }

    fn has_children(content: &PanelContent, index: usize) -> bool {
        let id = &content.items[index].id;
        content.items.iter().any(|i| i.parent.as_ref() == Some(id))
    }

    pub fn toggle(&mut self, row: usize, cx: &mut Context<Self>) {
        let PanelState::Loaded(content) = &self.state else {
            return;
        };
        let Some(&index) = self.rows.get(row) else {
            return;
        };
        let id = content.items[index].id.clone();
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.rebuild_rows();
        cx.notify();
    }

    /// Open the row's location, or ask the extension what to do.
    pub fn activate(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let PanelState::Loaded(content) = &self.state else {
            return;
        };
        let Some(item) = self.rows.get(row).map(|&i| content.items[i].clone()) else {
            return;
        };
        if let Some(location) = &item.location {
            let path = PathBuf::from(&location.path);
            let path = if path.is_absolute() {
                path
            } else {
                match self.services.project.roots().first() {
                    Some(root) => root.join(path),
                    None => path,
                }
            };
            let mut open = OpenLocation::file(path);
            open.position = Some(TextPos::new(location.line, location.column));
            window.dispatch_action(Box::new(open), cx);
            return;
        }
        let Some((ext, panel)) = self.panels.get(self.selected_panel).cloned() else {
            return;
        };
        let context = self.context();
        let id = ext.id().to_string();
        let task =
            cx.background_spawn({
                let id = id.clone();
                async move {
                    crate::extensions::manager().panel_activate(&id, &panel.id, &item.id, context)
                }
            });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| match result {
                Ok(outcome) => window.dispatch_action(
                    Box::new(ApplyExtensionOutcome {
                        extension: id,
                        outcome,
                    }),
                    cx,
                ),
                Err(err) => {
                    use gpui_kit::component::{WindowExt as _, notification::Notification};
                    window.push_notification(Notification::error(format!("{id}: {err}")), cx);
                }
            });
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if let Some(next) = common::nav(key, self.selected, self.rows.len()) {
            self.selected = Some(next);
            cx.notify();
            cx.stop_propagation();
        } else if key == "enter"
            && let Some(row) = self.selected
        {
            self.activate(row, window, cx);
            cx.stop_propagation();
        } else if matches!(key, "left" | "right")
            && let Some(row) = self.selected
        {
            self.toggle(row, cx);
            cx.stop_propagation();
        }
    }
}

impl Focusable for ExtensionPanelsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ExtensionPanelsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Extensions changed since the last look: reload.
        let generation = cx
            .try_global::<crate::extensions::ExtensionsUi>()
            .map_or(0, |u| u.generation);
        if generation != self.generation {
            self.refresh(cx);
        }
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg, danger) = (
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
            theme.danger,
        );
        let language = ferro_i18n::locale().code();
        let toolbar = common::toolbar("extension-panels-toolbar", cx)
            .children(self.panels.iter().enumerate().map(|(ix, (ext, panel))| {
                Button::new(("extension-panel", ix))
                    .ghost()
                    .xsmall()
                    .icon(Icon::from(icon(panel.icon.as_deref())))
                    .label(panel.title_in(language).to_string())
                    .tooltip(SharedString::from(ext.manifest.name.clone()))
                    .selected(ix == self.selected_panel)
                    .on_click(cx.listener(move |this, _, _, cx| this.select_panel(ix, cx)))
            }))
            .child(div().flex_1())
            .child(
                common::tool_button(
                    "extension-panels-refresh",
                    FerroIcon::Refresh,
                    tr("panels-refresh"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );

        let body = if self.panels.is_empty() {
            components::empty_state(
                FerroIcon::Extension,
                tr("extension-panels-empty"),
                Some(tr("extension-panels-empty-detail")),
                cx,
            )
            .into_any_element()
        } else {
            match &self.state {
                PanelState::Loading => components::empty_state(
                    FerroIcon::Loading,
                    tr("extension-panel-loading"),
                    None,
                    cx,
                )
                .into_any_element(),
                PanelState::Failed(error) => v_flex()
                    .p_3()
                    .gap_1()
                    .text_sm()
                    .child(div().text_color(danger).child(tr("extension-panel-failed")))
                    .child(div().text_xs().text_color(muted).child(error.clone()))
                    .into_any_element(),
                PanelState::Loaded(content) if self.rows.is_empty() => components::empty_state(
                    FerroIcon::Extension,
                    content
                        .empty_text
                        .clone()
                        .map(SharedString::from)
                        .unwrap_or_else(|| tr("extension-panel-no-rows")),
                    None,
                    cx,
                )
                .into_any_element(),
                PanelState::Loaded(content) => v_flex()
                    .id("extension-panel-rows")
                    .size_full()
                    .overflow_y_scroll()
                    .children(self.rows.iter().enumerate().map(|(row, &index)| {
                        let item = &content.items[index];
                        let has_children = Self::has_children(content, index);
                        let open = self.expanded.contains(&item.id);
                        let depth = self.depth(content, index);
                        h_flex()
                            .id(row)
                            .h(px(ROW_HEIGHT))
                            .pl(px(4. + depth as f32 * 14.))
                            .pr_2()
                            .gap_1()
                            .w_full()
                            .text_sm()
                            .cursor_pointer()
                            .aria_label(SharedString::from(item.label.clone()))
                            .when(Some(row) == self.selected, |el| el.bg(selected_bg))
                            .hover(|el| el.bg(hover_bg))
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.focus_handle.focus(window, cx);
                                this.selected = Some(row);
                                if has_children && event.click_count() < 2 {
                                    this.toggle(row, cx);
                                } else if event.click_count() >= 2 || !has_children {
                                    this.activate(row, window, cx);
                                }
                                cx.notify();
                            }))
                            .child(div().w(px(14.)).flex_none().when(has_children, |el| {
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
                                Icon::from(icon(item.icon.as_deref()))
                                    .small()
                                    .text_color(muted),
                            )
                            .child(div().truncate().child(item.label.clone()))
                            .child(div().flex_1())
                            .when_some(item.detail.clone().filter(|d| !d.is_empty()), |el, d| {
                                el.child(div().text_xs().text_color(muted).truncate().child(d))
                            })
                            .into_any_element()
                    }))
                    .into_any_element(),
            }
        };
        v_flex()
            .id("extension-panels")
            .track_focus(&self.focus_handle)
            .aria_label(tr("tool-extensions"))
            .size_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(body))
    }
}
