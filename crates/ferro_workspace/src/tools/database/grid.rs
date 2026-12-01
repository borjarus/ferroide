//! Result sets in a data table: virtual scrolling over rows fetched page
//! by page from the session's open cursor, cell editing, added and
//! deleted rows, Submit (one transaction) and Export.

use std::path::PathBuf;

use ferro_services::{
    Cell, ExportFormat, ResultColumn, Row, RowEdit, Services, SessionId, TableRef,
};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Input, InputEvent, InputState},
        menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
        notification::Notification,
        table::{Column, DataTable, TableDelegate, TableEvent, TableState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::panels::common;

/// What happened to a row since it was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    Clean,
    Modified,
    Inserted,
    Deleted,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GridRow {
    /// As read (empty for an inserted row).
    pub original: Row,
    pub current: Row,
    pub state: RowState,
}

impl GridRow {
    fn read(row: Row) -> Self {
        Self {
            current: row.clone(),
            original: row,
            state: RowState::Clean,
        }
    }

    fn is_changed(&self, col: usize) -> bool {
        match self.state {
            RowState::Inserted => self.current.get(col).is_some_and(Option::is_some),
            _ => self.original.get(col) != self.current.get(col),
        }
    }
}

/// Where the rows can be written back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditTarget {
    pub table: TableRef,
    /// The primary key's columns; empty means "match every original
    /// value" (the database refuses a change that hits more than one row).
    pub key: Vec<String>,
}

/// The data of a result, for the table.
pub struct ResultGrid {
    services: Services,
    session: Option<SessionId>,
    result: u64,
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<GridRow>,
    pub has_more: bool,
    loading: bool,
    page: usize,
    pub edit: Option<EditTarget>,
    /// The cell being edited, with its input.
    editing: Option<(usize, usize, Entity<InputState>)>,
    _editing_subscription: Option<Subscription>,
    pub error: Option<String>,
    fetch: Task<()>,
}

impl ResultGrid {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        services: Services,
        session: Option<SessionId>,
        result: u64,
        columns: Vec<ResultColumn>,
        rows: Vec<Row>,
        has_more: bool,
        page: usize,
    ) -> Self {
        Self {
            services,
            session,
            result,
            columns,
            rows: rows.into_iter().map(GridRow::read).collect(),
            has_more,
            loading: false,
            page: page.max(1),
            edit: None,
            editing: None,
            _editing_subscription: None,
            error: None,
            fetch: Task::ready(()),
        }
    }

    pub fn has_changes(&self) -> bool {
        self.rows.iter().any(|r| r.state != RowState::Clean)
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// The edits to submit, in order: updates, inserts, deletes.
    pub fn edits(&self) -> Vec<RowEdit> {
        let Some(target) = &self.edit else {
            return Vec::new();
        };
        let key_of = |row: &GridRow| -> Vec<(String, Cell)> {
            if target.key.is_empty() {
                self.columns
                    .iter()
                    .zip(&row.original)
                    .map(|(c, v)| (c.name.clone(), v.clone()))
                    .collect()
            } else {
                target
                    .key
                    .iter()
                    .filter_map(|k| {
                        let ix = self.columns.iter().position(|c| &c.name == k)?;
                        Some((k.clone(), row.original.get(ix).cloned().flatten()))
                    })
                    .collect()
            }
        };
        let mut out = Vec::new();
        for row in &self.rows {
            match row.state {
                RowState::Clean => {}
                RowState::Modified => {
                    let changes: Vec<(String, Cell)> = self
                        .columns
                        .iter()
                        .enumerate()
                        .filter(|(ix, _)| row.is_changed(*ix))
                        .map(|(ix, c)| (c.name.clone(), row.current[ix].clone()))
                        .collect();
                    if !changes.is_empty() {
                        out.push(RowEdit::Update {
                            key: key_of(row),
                            changes,
                        });
                    }
                }
                RowState::Inserted => out.push(RowEdit::Insert {
                    values: self
                        .columns
                        .iter()
                        .zip(&row.current)
                        .filter(|(_, v)| v.is_some())
                        .map(|(c, v)| (c.name.clone(), v.clone()))
                        .collect(),
                }),
                RowState::Deleted => out.push(RowEdit::Delete { key: key_of(row) }),
            }
        }
        out
    }

    /// After a successful submit: what is shown is what is stored.
    pub fn mark_clean(&mut self) {
        self.rows.retain(|r| r.state != RowState::Deleted);
        for row in &mut self.rows {
            row.original = row.current.clone();
            row.state = RowState::Clean;
        }
    }

    pub fn revert(&mut self) {
        self.rows.retain(|r| r.state != RowState::Inserted);
        for row in &mut self.rows {
            row.current = row.original.clone();
            row.state = RowState::Clean;
        }
        self.editing = None;
    }

    pub fn set_cell(&mut self, row: usize, col: usize, value: Cell) {
        let Some(r) = self.rows.get_mut(row) else {
            return;
        };
        if r.current.get(col) == Some(&value) {
            return;
        }
        if let Some(cell) = r.current.get_mut(col) {
            *cell = value;
        }
        if r.state == RowState::Clean {
            r.state = RowState::Modified;
        }
        if r.state == RowState::Modified && r.current == r.original {
            r.state = RowState::Clean;
        }
    }

    pub fn add_row(&mut self) -> usize {
        self.rows.push(GridRow {
            original: Vec::new(),
            current: vec![None; self.columns.len()],
            state: RowState::Inserted,
        });
        self.rows.len() - 1
    }

    /// Delete a row: an added one goes, a read one is marked.
    pub fn delete_row(&mut self, row: usize) {
        match self.rows.get(row).map(|r| r.state) {
            Some(RowState::Inserted) => {
                self.rows.remove(row);
            }
            Some(RowState::Deleted) | None => {}
            Some(_) => {
                let r = &mut self.rows[row];
                r.current = r.original.clone();
                r.state = RowState::Deleted;
            }
        }
    }

    pub fn cell(&self, row: usize, col: usize) -> Option<&Cell> {
        self.rows.get(row).and_then(|r| r.current.get(col))
    }

    fn start_edit(
        &mut self,
        row: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if self.edit.is_none()
            || self
                .rows
                .get(row)
                .is_none_or(|r| r.state == RowState::Deleted)
        {
            return;
        }
        let value = self.cell(row, col).cloned().flatten().unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        input.update(cx, |i, cx| i.focus(window, cx));
        self._editing_subscription =
            Some(
                cx.subscribe_in(&input, window, |table, input, event: &InputEvent, _, cx| {
                    let grid = table.delegate_mut();
                    match event {
                        InputEvent::PressEnter { .. } | InputEvent::Blur => {
                            if let Some((row, col, editing)) = grid.editing.take()
                                && &editing == input
                            {
                                let text = editing.read(cx).value().to_string();
                                grid.set_cell(row, col, Some(text));
                            }
                            cx.notify();
                        }
                        _ => {}
                    }
                }),
            );
        self.editing = Some((row, col, input));
        cx.notify();
    }
}

impl TableDelegate for ResultGrid {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let c = &self.columns[col_ix];
        let width = (c.name.chars().count().max(6) as f32 * 8.0 + 32.0).clamp(80.0, 320.0);
        let column = Column::new(SharedString::from(format!("c{col_ix}")), c.name.clone())
            .width(px(width))
            .resizable(true);
        if c.numeric {
            column.text_right()
        } else {
            column
        }
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let c = &self.columns[col_ix];
        let key = self.edit.as_ref().is_some_and(|e| e.key.contains(&c.name));
        h_flex()
            .size_full()
            .gap_1()
            .when(key, |el| {
                el.child(
                    gpui_kit::component::Icon::from(FerroIcon::Key)
                        .xsmall()
                        .text_color(cx.theme().warning),
                )
            })
            .child(div().truncate().child(c.name.clone()))
            .when(!c.type_name.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(c.type_name.clone()),
                )
            })
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if let Some((r, c, input)) = &self.editing
            && *r == row_ix
            && *c == col_ix
        {
            return div()
                .size_full()
                .child(Input::new(input).xsmall().bordered(false))
                .into_any_element();
        }
        let theme = cx.theme();
        let row = &self.rows[row_ix];
        let value = row.current.get(col_ix).cloned().flatten();
        let changed = row.is_changed(col_ix) && row.state != RowState::Deleted;
        let numeric = self.columns.get(col_ix).is_some_and(|c| c.numeric);
        let mut cell = div()
            .size_full()
            .truncate()
            .when(numeric, |el| el.text_right())
            .when(changed, |el| el.bg(theme.warning.opacity(0.18)))
            .when(row.state == RowState::Deleted, |el| {
                el.bg(theme.danger.opacity(0.15)).line_through()
            })
            .when(row.state == RowState::Inserted, |el| {
                el.bg(theme.success.opacity(0.12))
            });
        cell = match value {
            Some(text) => {
                // One line per cell; the full value is in the editor.
                let line = text.lines().next().unwrap_or_default();
                let shown: String = line.chars().take(500).collect();
                cell.child(shown)
            }
            None => cell
                .italic()
                .text_color(theme.muted_foreground)
                .child("<null>"),
        };
        cell.into_any_element()
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        Some(
            self.cell(row_ix, col_ix)
                .cloned()
                .flatten()
                .unwrap_or_else(|| "NULL".into())
                .into(),
        )
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize, _: &App) -> String {
        self.cell(row_ix, col_ix)
            .cloned()
            .flatten()
            .unwrap_or_default()
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let table = cx.entity().downgrade();
        let col = cx
            .entity()
            .read(cx)
            .right_clicked_cell()
            .map(|(_, c)| c)
            .unwrap_or(0);
        let value = self.cell(row_ix, col).cloned().flatten();
        let row_text: Vec<String> = self.rows.get(row_ix).map_or_else(Vec::new, |r| {
            r.current
                .iter()
                .map(|c| c.clone().unwrap_or_default())
                .collect()
        });
        let editable = self.edit.is_some();
        let set_null = {
            let table = table.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = table.update(cx, |t, cx| {
                    t.delegate_mut().set_cell(row_ix, col, None);
                    cx.notify();
                });
            }
        };
        let delete = {
            let table = table.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
                let _ = table.update(cx, |t, cx| {
                    t.delegate_mut().delete_row(row_ix);
                    t.refresh(cx);
                });
            }
        };
        menu.item(
            PopupMenuItem::new(tr("tools-db-copy-value")).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(value.clone().unwrap_or_default()))
            }),
        )
        .item(
            PopupMenuItem::new(tr("tools-db-copy-row")).on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(row_text.join("\t")))
            }),
        )
        .when(editable, |menu| {
            menu.separator()
                .item(PopupMenuItem::new(tr("tools-db-set-null")).on_click(set_null))
                .item(PopupMenuItem::new(tr("tools-db-delete-row")).on_click(delete))
        })
    }

    fn has_more(&self, _: &App) -> bool {
        self.has_more && !self.loading && self.session.is_some()
    }

    fn load_more_threshold(&self) -> usize {
        50
    }

    fn load_more(&mut self, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        let Some(session) = self.session else { return };
        if !self.has_more || self.loading {
            return;
        }
        self.loading = true;
        let fetch = self
            .services
            .database
            .fetch_more(session, self.result, self.page);
        self.fetch = cx.spawn(async move |table, cx| {
            let result = fetch.await;
            let _ = table.update(cx, |table, cx| {
                let grid = table.delegate_mut();
                grid.loading = false;
                match result {
                    Ok((rows, more)) => {
                        grid.rows.extend(rows.into_iter().map(GridRow::read));
                        grid.has_more = more;
                    }
                    Err(err) => {
                        grid.has_more = false;
                        grid.error = Some(format!("{err:#}"));
                    }
                }
                table.refresh(cx);
            });
        });
    }

    fn loading(&self, _: &App) -> bool {
        false
    }
}

/// A result set with its toolbar: row count, edit buttons, export.
pub struct ResultView {
    services: Services,
    source: String,
    /// The statement the rows come from (export runs it again).
    sql: String,
    pub table: Entity<TableState<ResultGrid>>,
    elapsed_ms: u64,
    truncated: bool,
    submitting: bool,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
    task: Task<()>,
}

/// Emitted when the rows were written to the database.
pub struct RowsSubmitted;

impl EventEmitter<RowsSubmitted> for ResultView {}

impl ResultView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        services: Services,
        source: String,
        session: Option<SessionId>,
        sql: String,
        result: u64,
        columns: Vec<ResultColumn>,
        rows: Vec<Row>,
        has_more: bool,
        truncated: bool,
        elapsed_ms: u64,
        edit: Option<EditTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let page = crate::app_state::AppState::settings(cx).database.page_size;
        let mut grid = ResultGrid::new(
            services.clone(),
            session,
            result,
            columns,
            rows,
            has_more,
            page,
        );
        grid.edit = edit;
        let table = cx.new(|cx| {
            TableState::new(grid, window, cx)
                .cell_selectable(true)
                .col_movable(false)
                .sortable(false)
        });
        let subscription = cx.subscribe_in(
            &table,
            window,
            |_, table, event: &TableEvent, window, cx| {
                if let TableEvent::DoubleClickedCell(row, col) = event {
                    let (row, col) = (*row, *col);
                    table.update(cx, |t, cx| {
                        t.delegate_mut().start_edit(row, col, window, cx)
                    });
                }
            },
        );
        Self {
            services,
            source,
            sql,
            table,
            elapsed_ms,
            truncated,
            submitting: false,
            focus_handle: cx.focus_handle(),
            _subscriptions: vec![subscription],
            task: Task::ready(()),
        }
    }

    pub fn sql(&self) -> &str {
        &self.sql
    }

    pub fn grid<'a>(&self, cx: &'a App) -> &'a ResultGrid {
        self.table.read(cx).delegate()
    }

    pub fn set_edit_target(&mut self, edit: Option<EditTarget>, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().edit = edit;
            t.refresh(cx);
        });
        cx.notify();
    }

    pub fn add_row(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            let ix = t.delegate_mut().add_row();
            t.refresh(cx);
            t.scroll_to_row(ix, cx);
        });
        cx.notify();
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            let row = t.selected_cell().map(|(r, _)| r).or(t.selected_row());
            if let Some(row) = row {
                t.delegate_mut().delete_row(row);
                t.refresh(cx);
            }
        });
        cx.notify();
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.table.update(cx, |t, cx| {
            t.delegate_mut().revert();
            t.refresh(cx);
        });
        cx.notify();
    }

    /// Write the changes in one transaction.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (edits, target) = {
            let grid = self.table.read(cx).delegate();
            (grid.edits(), grid.edit.clone())
        };
        let Some(target) = target else { return };
        if edits.is_empty() {
            return;
        }
        self.submitting = true;
        cx.notify();
        let apply = self
            .services
            .database
            .apply_edits(&self.source, target.table, edits);
        self.task = cx.spawn_in(window, async move |this, cx| {
            let result = apply.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.submitting = false;
                match result {
                    Ok(n) => {
                        this.table.update(cx, |t, cx| {
                            t.delegate_mut().mark_clean();
                            t.refresh(cx);
                        });
                        window.push_notification(
                            Notification::success(
                                tr_args("tools-db-submitted", &[("count", n.into())]).to_string(),
                            ),
                            cx,
                        );
                        cx.emit(RowsSubmitted);
                    }
                    Err(err) => window.push_notification(
                        Notification::error(
                            tr_args(
                                "tools-db-submit-failed",
                                &[("error", format!("{err:#}").into())],
                            )
                            .to_string(),
                        ),
                        cx,
                    ),
                }
                cx.notify();
            });
        });
    }

    /// Export Data: every row of the statement, to a file the user picks.
    pub fn export(&mut self, format: ExportFormat, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self
            .services
            .project
            .roots()
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("."));
        let picked = cx.prompt_for_new_path(&dir, Some(&format!("result.{}", format.extension())));
        let services = self.services.clone();
        let (source, sql) = (self.source.clone(), self.sql.clone());
        self.task = cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let result = services
                .database
                .export(&source, sql, format, path.clone())
                .await;
            let _ = cx.update(|window, cx| {
                let message = match result {
                    Ok(n) => Notification::success(
                        tr_args(
                            "tools-db-exported",
                            &[
                                ("count", n.into()),
                                ("file", path.display().to_string().into()),
                            ],
                        )
                        .to_string(),
                    ),
                    Err(err) => Notification::error(
                        tr_args(
                            "tools-db-export-failed",
                            &[("error", format!("{err:#}").into())],
                        )
                        .to_string(),
                    ),
                };
                window.push_notification(message, cx);
            });
        });
    }

    /// Export to a known file (tests).
    pub fn export_to(
        &mut self,
        format: ExportFormat,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<u64>> {
        let fut = self
            .services
            .database
            .export(&self.source, self.sql.clone(), format, path);
        cx.background_spawn(fut)
    }
}

impl Focusable for ResultView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ResultView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (rows, more, loading, editable, changes, error) = {
            let grid = self.table.read(cx).delegate();
            (
                grid.rows.len(),
                grid.has_more,
                grid.loading,
                grid.edit.is_some(),
                grid.has_changes(),
                grid.error.clone(),
            )
        };
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let count = if more {
            tr_args("tools-db-rows-more", &[("count", rows.into())])
        } else {
            tr_args("tools-db-rows", &[("count", rows.into())])
        };
        let toolbar = common::toolbar("result-toolbar", cx)
            .child(div().text_color(muted).child(count))
            .child(
                div()
                    .text_color(muted)
                    .child(format!("{} ms", self.elapsed_ms)),
            )
            .when(self.truncated, |el| {
                el.child(
                    div()
                        .text_color(theme.warning)
                        .child(tr("tools-db-truncated")),
                )
            })
            .when(loading, |el| {
                el.child(div().text_color(muted).child(tr("tools-db-loading")))
            })
            .when_some(error, |el, e| {
                el.child(div().text_color(danger).truncate().child(e))
            })
            .child(div().flex_1())
            .when(editable, |el| {
                el.child(
                    common::tool_button("result-add-row", FerroIcon::Add, tr("tools-db-add-row"))
                        .on_click(cx.listener(|this, _, _, cx| this.add_row(cx))),
                )
                .child(
                    common::tool_button(
                        "result-delete-row",
                        FerroIcon::Remove,
                        tr("tools-db-delete-row"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx))),
                )
                .child(
                    common::tool_button("result-revert", FerroIcon::Undo, tr("tools-db-revert"))
                        .disabled(!changes)
                        .on_click(cx.listener(|this, _, _, cx| this.revert(cx))),
                )
                .child(
                    Button::new("result-submit")
                        .xsmall()
                        .primary()
                        .label(tr("tools-db-submit"))
                        .disabled(!changes || self.submitting)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                )
            })
            .child(
                Button::new("result-export")
                    .xsmall()
                    .ghost()
                    .icon(gpui_kit::component::Icon::from(FerroIcon::Download))
                    .tooltip(tr("tools-db-export"))
                    .dropdown_menu({
                        let this = cx.entity().downgrade();
                        move |menu, _, _| {
                            let item = |format: ExportFormat, key: &str| {
                                let this = this.clone();
                                PopupMenuItem::new(tr(key)).on_click(move |_, window, cx| {
                                    let _ =
                                        this.update(cx, |this, cx| this.export(format, window, cx));
                                })
                            };
                            menu.item(item(ExportFormat::Csv, "tools-db-export-csv"))
                                .item(item(ExportFormat::Json, "tools-db-export-json"))
                        }
                    }),
            );
        v_flex()
            .id("result-view")
            .track_focus(&self.focus_handle)
            .size_full()
            .child(toolbar)
            .child(
                div().flex_1().min_h_0().child(
                    DataTable::new(&self.table)
                        .xsmall()
                        .stripe(true)
                        .bordered(false),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> ResultGrid {
        let col = |name: &str| ResultColumn {
            name: name.into(),
            type_name: String::new(),
            numeric: false,
        };
        let mut g = ResultGrid::new(
            ferro_services::Services::mock(Default::default()),
            None,
            1,
            vec![col("id"), col("name")],
            vec![
                vec![Some("1".into()), Some("a".into())],
                vec![Some("2".into()), None],
            ],
            false,
            50,
        );
        g.edit = Some(EditTarget {
            table: TableRef {
                schema: None,
                name: "t".into(),
            },
            key: vec!["id".into()],
        });
        g
    }

    #[test]
    fn edits_from_changes_inserts_and_deletes() {
        let mut g = grid();
        g.set_cell(0, 1, Some("b".into()));
        g.set_cell(1, 1, None); // unchanged
        let new = g.add_row();
        g.set_cell(new, 0, Some("3".into()));
        g.delete_row(1);
        let edits = g.edits();
        assert_eq!(
            edits,
            vec![
                RowEdit::Update {
                    key: vec![("id".into(), Some("1".into()))],
                    changes: vec![("name".into(), Some("b".into()))],
                },
                RowEdit::Delete {
                    key: vec![("id".into(), Some("2".into()))],
                },
                RowEdit::Insert {
                    values: vec![("id".into(), Some("3".into()))],
                },
            ]
        );
        assert_eq!(edits.len(), 3);
        g.mark_clean();
        assert_eq!(g.rows.len(), 2);
        assert!(!g.has_changes());
    }

    #[test]
    fn changing_back_is_clean_and_revert_drops_inserts() {
        let mut g = grid();
        g.set_cell(0, 1, Some("x".into()));
        g.set_cell(0, 1, Some("a".into()));
        assert!(!g.has_changes());
        g.add_row();
        g.delete_row(0);
        g.revert();
        assert_eq!(g.rows.len(), 2);
        assert!(!g.has_changes());
    }

    #[test]
    fn without_a_key_every_original_value_identifies_the_row() {
        let mut g = grid();
        g.edit.as_mut().unwrap().key.clear();
        g.set_cell(1, 1, Some("z".into()));
        assert_eq!(
            g.edits(),
            vec![RowEdit::Update {
                key: vec![("id".into(), Some("2".into())), ("name".into(), None)],
                changes: vec![("name".into(), Some("z".into()))],
            }]
        );
    }
}
