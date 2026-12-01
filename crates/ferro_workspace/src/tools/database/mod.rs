//! Database Tools in the window (Stage 12): the Database tool window
//! ([`explorer`]), data source dialogs ([`source_dialog`]), SQL consoles
//! ([`console`]), table data tabs ([`table_editor`]) and the result grid
//! they share ([`grid`]).

pub mod console;
pub mod explorer;
pub mod grid;
pub mod source_dialog;
pub mod table_editor;

use ferro_services::{Services, TableRef};
use gpui_kit::{
    App, Context, Div, Entity, EntityId, InteractiveElement as _, Stateful, Window,
    component::dock::PanelId,
};

use crate::{
    actions::*,
    requests::{OpenConsoleFor, OpenTableData},
    tool_window::ToolWindowKind,
    vcs::diff_view::find_panel_entity,
    workspace::Workspace,
};

pub(crate) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    console::register(cx, services_for);
    table_editor::register(cx, services_for);
}

pub(crate) fn register_workspace_actions(
    root: Stateful<Div>,
    cx: &mut Context<Workspace>,
) -> Stateful<Div> {
    root.on_action(
        cx.listener(|this, _: &AddDataSource, window, cx| this.add_data_source(window, cx)),
    )
    .on_action(cx.listener(|this, _: &OpenSqlConsole, window, cx| {
        this.open_sql_console_for_selection(window, cx)
    }))
    .on_action(cx.listener(|this, request: &OpenConsoleFor, window, cx| {
        this.open_sql_console(request.source.clone(), window, cx);
    }))
    .on_action(cx.listener(|this, request: &OpenTableData, window, cx| {
        this.open_table_data(request.source.clone(), request.table.clone(), window, cx);
    }))
}

impl Workspace {
    pub fn add_data_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tool_window(ToolWindowKind::Database, window, cx);
        source_dialog::show(self.services.clone(), None, window, cx);
    }

    /// Open SQL Console: for the source selected in the Database tool
    /// window, or the project's only one.
    pub fn open_sql_console_for_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self
            .tool_windows
            .get(&ToolWindowKind::Database)
            .and_then(|p| p.read(cx).body().downcast::<explorer::DatabaseView>())
            .and_then(|v| v.read(cx).selected_source());
        let sources = self.services.database.sources();
        let source = selected.or_else(|| (sources.len() == 1).then(|| sources[0].id.clone()));
        match source {
            Some(source) => {
                self.open_sql_console(source, window, cx);
            }
            None if sources.is_empty() => self.add_data_source(window, cx),
            None => {
                self.show_tool_window(ToolWindowKind::Database, window, cx);
                self.notify_info("tools-db-select-source", window, cx);
            }
        }
    }

    /// The console of `source`, opened or shown.
    pub fn open_sql_console(
        &mut self,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<console::SqlConsole> {
        if let Some(existing) =
            find_panel_entity::<console::SqlConsole>(self, cx, |c| c.source() == source)
        {
            let id = PanelId::from(existing.entity_id());
            self.dock_area
                .update(cx, |area, cx| area.select_panel(id, window, cx));
            existing.update(cx, |c, cx| {
                c.editor().update(cx, |e, cx| e.focus(window, cx))
            });
            return existing;
        }
        let console = console::SqlConsole::open(source, self.services.clone(), window, cx);
        self.add_center_panel(console.clone(), window, cx);
        console.update(cx, |c, cx| {
            c.editor().update(cx, |e, cx| e.focus(window, cx))
        });
        console
    }

    /// The data of `table` in a tab, opened or shown.
    pub fn open_table_data(
        &mut self,
        source: String,
        table: TableRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<table_editor::TableDataPanel> {
        if let Some(existing) = find_panel_entity::<table_editor::TableDataPanel>(self, cx, |p| {
            p.source() == source && *p.table() == table
        }) {
            let id = PanelId::from(existing.entity_id());
            self.dock_area
                .update(cx, |area, cx| area.select_panel(id, window, cx));
            return existing;
        }
        let panel =
            table_editor::TableDataPanel::open(source, table, self.services.clone(), window, cx);
        self.add_center_panel(panel.clone(), window, cx);
        panel
    }
}
