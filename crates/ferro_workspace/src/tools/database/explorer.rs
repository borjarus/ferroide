//! The Database tool window: data sources and their schema as a tree —
//! schemas, tables and views, columns, keys and indexes — loaded level by
//! level when expanded. Double-click a source for its SQL console, a
//! table or view for its data.
//!
//! Nothing is read before the tool window is first shown: the project's
//! `.ferroide/databases.toml` on the first frame, a database when its node
//! is expanded.

use std::collections::{HashMap, HashSet};

use ferro_services::{
    ConnectionState, DataSource, DatabaseEvent, DbObject, DbObjectKind, DbObjectPath, Services,
    TableRef,
};
use ferro_ui::{FerroIcon, components, tr};
use gpui_kit::{
    AnyView, App, AppContext as _, ClickEvent, Context, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex, v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    panels::common::{self, ROW_HEIGHT},
    requests::{OpenConsoleFor, OpenTableData},
};

/// A node of the tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeKey {
    Source(String),
    Object(String, DbObjectKind, DbObjectPath, String),
}

impl NodeKey {
    fn source(&self) -> &str {
        match self {
            NodeKey::Source(s) | NodeKey::Object(s, ..) => s,
        }
    }
}

#[derive(Debug, Clone)]
enum Children {
    Loading,
    Loaded(Vec<DbObject>),
    Failed(String),
}

/// A visible row.
#[derive(Debug, Clone)]
pub struct Row {
    pub key: NodeKey,
    pub depth: usize,
    pub label: SharedString,
    pub detail: SharedString,
    pub expandable: bool,
    pub error: bool,
    /// Loading, empty or failed: stands for its parent's children.
    pub placeholder: bool,
    pub kind: Option<DbObjectKind>,
    pub primary_key: bool,
}

pub struct DatabaseView {
    services: Services,
    loaded: bool,
    sources: Vec<DataSource>,
    expanded: HashSet<NodeKey>,
    children: HashMap<NodeKey, Children>,
    rows: Vec<Row>,
    selected: Option<usize>,
    focus_handle: FocusHandle,
    tasks: HashMap<NodeKey, Task<()>>,
    _events: Task<()>,
}

pub fn build(services: Services, _: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| DatabaseView::new(services, cx)).into()
}

fn folder_label(kind: DbObjectKind) -> Option<&'static str> {
    Some(match kind {
        DbObjectKind::TablesFolder => "tools-db-folder-tables",
        DbObjectKind::ViewsFolder => "tools-db-folder-views",
        DbObjectKind::ColumnsFolder => "tools-db-folder-columns",
        DbObjectKind::KeysFolder => "tools-db-folder-keys",
        DbObjectKind::IndexesFolder => "tools-db-folder-indexes",
        _ => return None,
    })
}

fn icon(kind: DbObjectKind, primary_key: bool) -> FerroIcon {
    match kind {
        DbObjectKind::Schema => FerroIcon::SymbolModule,
        DbObjectKind::TablesFolder
        | DbObjectKind::ViewsFolder
        | DbObjectKind::ColumnsFolder
        | DbObjectKind::KeysFolder
        | DbObjectKind::IndexesFolder => FerroIcon::Folder,
        DbObjectKind::Table => FerroIcon::Table,
        DbObjectKind::View => FerroIcon::View,
        DbObjectKind::Column if primary_key => FerroIcon::Key,
        DbObjectKind::Column => FerroIcon::Column,
        DbObjectKind::Index => FerroIcon::Structure,
        DbObjectKind::PrimaryKey | DbObjectKind::ForeignKey => FerroIcon::Key,
    }
}

/// Whether an error message is a failed login (the row offers Set Password).
pub fn is_auth_error(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("password")
        || m.contains("access denied")
        || m.contains("login failed")
        || m.contains("authentication")
}

impl DatabaseView {
    pub fn new(services: Services, cx: &mut Context<Self>) -> Self {
        Self {
            services,
            loaded: false,
            sources: Vec::new(),
            expanded: HashSet::new(),
            children: HashMap::new(),
            rows: Vec::new(),
            selected: None,
            focus_handle: cx.focus_handle(),
            tasks: HashMap::new(),
            _events: Task::ready(()),
        }
    }

    /// Read the data sources and follow the service (first frame).
    fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let events = self.services.database.subscribe();
        self._events = cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let alive = this.update(cx, |this, cx| this.on_event(event, cx));
                if alive.is_err() {
                    break;
                }
            }
        });
        self.reload(cx);
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    fn on_event(&mut self, event: DatabaseEvent, cx: &mut Context<Self>) {
        match event {
            DatabaseEvent::SourcesChanged => self.reload(cx),
            DatabaseEvent::StateChanged(source) => {
                // A disconnected source forgets its loaded schema.
                if matches!(
                    self.services.database.state(&source),
                    ConnectionState::Disconnected
                ) {
                    self.forget(&source);
                }
                self.rebuild();
                cx.notify();
            }
            DatabaseEvent::SchemaChanged(source) => {
                self.forget(&source);
                let expanded: Vec<NodeKey> = self
                    .expanded
                    .iter()
                    .filter(|k| k.source() == source)
                    .cloned()
                    .collect();
                for key in expanded {
                    self.load(key, cx);
                }
                self.rebuild();
                cx.notify();
            }
        }
    }

    fn forget(&mut self, source: &str) {
        self.children.retain(|k, _| k.source() != source);
        self.tasks.retain(|k, _| k.source() != source);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.sources = self.services.database.sources();
        self.rebuild();
        cx.notify();
    }

    pub fn sources(&self) -> &[DataSource] {
        &self.sources
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn row_labels(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.label.to_string()).collect()
    }

    /// The source of the selected row (or the only source).
    pub fn selected_source(&self) -> Option<String> {
        self.selected
            .and_then(|ix| self.rows.get(ix))
            .map(|r| r.key.source().to_string())
            .or_else(|| (self.sources.len() == 1).then(|| self.sources[0].id.clone()))
    }

    fn load(&mut self, key: NodeKey, cx: &mut Context<Self>) {
        let parent = match &key {
            NodeKey::Source(_) => None,
            NodeKey::Object(_, kind, path, _) => Some((*kind, path.clone())),
        };
        let request = self.services.database.objects(key.source(), parent);
        self.children.insert(key.clone(), Children::Loading);
        let task_key = key.clone();
        self.tasks.insert(
            task_key,
            cx.spawn(async move |this, cx| {
                let result = request.await;
                let _ = this.update(cx, |this, cx| {
                    this.children.insert(
                        key.clone(),
                        match result {
                            Ok(objects) => Children::Loaded(objects),
                            Err(err) => Children::Failed(format!("{err:#}")),
                        },
                    );
                    this.tasks.remove(&key);
                    this.rebuild();
                    cx.notify();
                });
            }),
        );
    }

    pub fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        if !row.expandable {
            return;
        }
        if self.expanded.remove(&row.key) {
            self.rebuild();
        } else {
            self.expanded.insert(row.key.clone());
            if !matches!(self.children.get(&row.key), Some(Children::Loaded(_))) {
                self.load(row.key.clone(), cx);
            }
            self.rebuild();
        }
        cx.notify();
    }

    /// Expand the row whose label is `label` (tests).
    pub fn expand_label(&mut self, label: &str, cx: &mut Context<Self>) -> bool {
        match self.rows.iter().position(|r| r.label.as_ref() == label) {
            Some(ix) => {
                if !self.expanded.contains(&self.rows[ix].key) {
                    self.toggle(ix, cx);
                }
                true
            }
            None => false,
        }
    }

    pub fn is_loading(&self) -> bool {
        !self.tasks.is_empty()
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        for source in &self.sources {
            let key = NodeKey::Source(source.id.clone());
            rows.push(Row {
                key: key.clone(),
                depth: 0,
                label: source.name.clone().into(),
                detail: format!("{} · {}", source.kind.display_name(), source.summary()).into(),
                expandable: true,
                error: false,
                placeholder: false,
                kind: None,
                primary_key: false,
            });
            self.push_children(&key, 1, &mut rows);
        }
        if self.selected.is_some_and(|ix| ix >= rows.len()) {
            self.selected = None;
        }
        self.rows = rows;
    }

    fn push_children(&self, key: &NodeKey, depth: usize, rows: &mut Vec<Row>) {
        if !self.expanded.contains(key) {
            return;
        }
        match self.children.get(key) {
            None | Some(Children::Loading) => rows.push(Row {
                key: key.clone(),
                depth,
                label: tr("tools-db-loading"),
                detail: SharedString::default(),
                expandable: false,
                error: false,
                placeholder: true,
                kind: None,
                primary_key: false,
            }),
            Some(Children::Failed(message)) => rows.push(Row {
                key: key.clone(),
                depth,
                label: message.clone().into(),
                detail: if is_auth_error(message) {
                    tr("tools-db-set-password-hint")
                } else {
                    SharedString::default()
                },
                expandable: false,
                error: true,
                placeholder: true,
                kind: None,
                primary_key: false,
            }),
            Some(Children::Loaded(objects)) => {
                if objects.is_empty() {
                    rows.push(Row {
                        key: key.clone(),
                        depth,
                        label: tr("tools-db-empty-node"),
                        detail: SharedString::default(),
                        expandable: false,
                        error: false,
                        placeholder: true,
                        kind: None,
                        primary_key: false,
                    });
                }
                for object in objects {
                    let child = NodeKey::Object(
                        key.source().to_string(),
                        object.kind,
                        object.path.clone(),
                        object.name.clone(),
                    );
                    let label: SharedString = match folder_label(object.kind) {
                        Some(k) => tr(k),
                        None => object.name.clone().into(),
                    };
                    rows.push(Row {
                        key: child.clone(),
                        depth,
                        label,
                        detail: object.detail.clone().into(),
                        expandable: object.kind.has_children(),
                        error: false,
                        placeholder: false,
                        kind: Some(object.kind),
                        primary_key: object.primary_key,
                    });
                    self.push_children(&child, depth + 1, rows);
                }
            }
        }
    }

    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = Some(ix);
        cx.notify();
    }

    /// Open: a source's console, a table's or view's data, or expand. On
    /// a failed login, ask for the password.
    pub fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(ix).cloned() else {
            return;
        };
        if row.placeholder {
            if row.error
                && let Some(source) = self
                    .sources
                    .iter()
                    .find(|s| s.id == row.key.source())
                    .cloned()
            {
                super::source_dialog::ask_password(self.services.clone(), source, window, cx);
            }
            return;
        }
        match &row.key {
            NodeKey::Source(source) => window.dispatch_action(
                Box::new(OpenConsoleFor {
                    source: source.clone(),
                }),
                cx,
            ),
            NodeKey::Object(source, DbObjectKind::Table | DbObjectKind::View, path, _) => window
                .dispatch_action(
                    Box::new(OpenTableData {
                        source: source.clone(),
                        table: TableRef {
                            schema: path.schema.clone(),
                            name: path.table.clone().unwrap_or_default(),
                        },
                    }),
                    cx,
                ),
            _ => self.toggle(ix, cx),
        }
    }

    pub fn add_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        super::source_dialog::show(self.services.clone(), None, window, cx);
    }

    pub fn edit_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_source() else {
            return;
        };
        let source = self.sources.iter().find(|s| s.id == id).cloned();
        if let Some(source) = source {
            super::source_dialog::show(self.services.clone(), Some(source), window, cx);
        }
    }

    pub fn remove_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_source() else {
            return;
        };
        if let Err(err) = self.services.database.delete_source(&id) {
            crate::notify_warning(window, cx, format!("{err:#}"));
        }
        self.expanded.retain(|k| k.source() != id);
        self.forget(&id);
        self.reload(cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.selected_source() {
            Some(id) => self.services.database.refresh(&id),
            None => self.reload(cx),
        }
    }

    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.selected_source() {
            self.services.database.disconnect(&id);
            self.expanded.retain(|k| k.source() != id);
            self.forget(&id);
            self.rebuild();
            cx.notify();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if common::has_command_modifier(&event.keystroke) {
            return;
        }
        let key = event.keystroke.key.as_str();
        if let Some(ix) = common::nav(key, self.selected, self.rows.len()) {
            self.select(ix, cx);
        } else if let Some(ix) = self.selected {
            let row = self.rows[ix].clone();
            let open = self.expanded.contains(&row.key);
            match key {
                "enter" => self.activate(ix, window, cx),
                "right" if row.expandable && !open => self.toggle(ix, cx),
                "left" if row.expandable && open => self.toggle(ix, cx),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }
}

impl Focusable for DatabaseView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DatabaseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The first frame: the tool window is on screen.
        self.ensure_loaded(cx);
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg, success, danger, warning) = (
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
            theme.success,
            theme.danger,
            theme.warning,
        );
        let has_source = self.selected_source().is_some();
        let toolbar = common::toolbar("database-toolbar", cx)
            .child(
                common::tool_button("database-add", FerroIcon::Add, tr("action-add-data-source"))
                    .on_click(cx.listener(|this, _, window, cx| this.add_source(window, cx))),
            )
            .child(
                common::tool_button(
                    "database-edit",
                    FerroIcon::Settings,
                    tr("tools-db-edit-source"),
                )
                .disabled(!has_source)
                .on_click(cx.listener(|this, _, window, cx| this.edit_source(window, cx))),
            )
            .child(
                common::tool_button(
                    "database-remove",
                    FerroIcon::Delete,
                    tr("tools-db-remove-source"),
                )
                .disabled(!has_source)
                .on_click(cx.listener(|this, _, window, cx| this.remove_source(window, cx))),
            )
            .child(
                common::tool_button("database-refresh", FerroIcon::Refresh, tr("panels-refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                common::tool_button(
                    "database-disconnect",
                    FerroIcon::Connect,
                    tr("tools-db-disconnect"),
                )
                .disabled(!has_source)
                .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
            )
            .child(
                common::tool_button(
                    "database-console",
                    FerroIcon::Run,
                    tr("action-open-sql-console"),
                )
                .disabled(!has_source)
                .on_click(cx.listener(|this, _, window, cx| {
                    if let Some(source) = this.selected_source() {
                        window.dispatch_action(Box::new(OpenConsoleFor { source }), cx);
                    }
                })),
            );

        let body = if self.sources.is_empty() {
            v_flex()
                .size_full()
                .child(components::empty_state(
                    FerroIcon::Database,
                    tr("tools-db-no-sources"),
                    None,
                    cx,
                ))
                .child(
                    h_flex().justify_center().pb_4().child(
                        Button::new("database-add-first")
                            .small()
                            .primary()
                            .label(tr("action-add-data-source"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_source(window, cx)),
                            ),
                    ),
                )
                .into_any_element()
        } else {
            v_flex()
                .id("database-tree")
                .size_full()
                .overflow_y_scroll()
                .children(self.rows.iter().enumerate().map(|(ix, row)| {
                    let open = self.expanded.contains(&row.key);
                    let state_color = match &row.key {
                        NodeKey::Source(id) if !row.placeholder => {
                            match self.services.database.state(id) {
                                ConnectionState::Connected(_) => Some(success),
                                ConnectionState::Connecting => Some(warning),
                                ConnectionState::Failed(_) => Some(danger),
                                ConnectionState::Disconnected => None,
                            }
                        }
                        _ => None,
                    };
                    let row_icon = match (row.error, row.kind) {
                        (true, _) => FerroIcon::Error,
                        (false, Some(kind)) => {
                            let i = icon(kind, row.primary_key);
                            if matches!(i, FerroIcon::Folder) && open {
                                FerroIcon::FolderOpen
                            } else {
                                i
                            }
                        }
                        (false, None) if row.placeholder => FerroIcon::Info,
                        (false, None) => FerroIcon::Database,
                    };
                    let expandable = row.expandable;
                    h_flex()
                        .id(("database-row", ix))
                        .h(px(ROW_HEIGHT))
                        .pl(px(4. + row.depth as f32 * 14.))
                        .pr_2()
                        .gap_1()
                        .w_full()
                        .text_sm()
                        .cursor_pointer()
                        .aria_label(row.label.clone())
                        .when(Some(ix) == self.selected, |el| el.bg(selected_bg))
                        .hover(|el| el.bg(hover_bg))
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            this.focus_handle.focus(window, cx);
                            this.select(ix, cx);
                            if event.click_count() >= 2 {
                                this.activate(ix, window, cx);
                            } else if expandable {
                                this.toggle(ix, cx);
                            }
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
                        .child(Icon::from(row_icon).small().text_color(if row.error {
                            danger
                        } else {
                            muted
                        }))
                        .when_some(state_color, |el, c| {
                            el.child(div().size(px(7.)).rounded_full().bg(c))
                        })
                        .child(
                            div()
                                .truncate()
                                .when(row.error, |el| el.text_color(danger))
                                .child(row.label.clone()),
                        )
                        .child(div().flex_1())
                        .when(!row.detail.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .truncate()
                                    .child(row.detail.clone()),
                            )
                        })
                        .into_any_element()
                }))
                .into_any_element()
        };
        v_flex()
            .id("database")
            .track_focus(&self.focus_handle)
            .aria_label(tr("tool-database"))
            .size_full()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_errors() {
        assert!(is_auth_error(
            "password authentication failed for user \"x\""
        ));
        assert!(is_auth_error("Access denied for user 'root'@'localhost'"));
        assert!(is_auth_error("Login failed for user 'sa'."));
        assert!(!is_auth_error("relation \"x\" does not exist"));
    }
}
