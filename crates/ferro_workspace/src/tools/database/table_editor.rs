//! A table's data in an editor tab: its rows page by page, a `WHERE`
//! filter, and editing (cells, added and deleted rows) submitted in one
//! transaction. Views open read-only.

use ferro_services::{DbKind, Services, SessionId, StatementResult, TableRef};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Task, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _,
        dock::{
            BasePanel, Panel, PanelControl, PanelEvent, PanelInfo, PanelState, panel_handle,
            register_panel,
        },
        h_flex,
        input::{Input, InputEvent, InputState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
};
use serde::{Deserialize, Serialize};

use super::grid::{EditTarget, ResultView};
use crate::panels::common;

pub const TABLE_DATA_PANEL: &str = "ferro.table-data";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TableDataState {
    source: String,
    schema: Option<String>,
    table: String,
}

pub struct TableDataPanel {
    services: Services,
    source: String,
    table: TableRef,
    session: Option<SessionId>,
    filter: Entity<InputState>,
    view: Option<Entity<ResultView>>,
    error: Option<String>,
    loading: bool,
    /// Rows are read when the tab is first shown, so a restored layout
    /// connects to no database at startup.
    started: bool,
    focus_handle: FocusHandle,
    task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl TableDataPanel {
    pub fn open(
        source: String,
        table: TableRef,
        services: Services,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let filter = cx.new(|cx| {
                InputState::new(window, cx).placeholder(tr("tools-db-filter-placeholder"))
            });
            let subscription = cx.subscribe_in(
                &filter,
                window,
                |this: &mut Self, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.reload(window, cx);
                    }
                },
            );
            Self {
                services,
                source,
                table,
                session: None,
                filter,
                view: None,
                error: None,
                loading: false,
                started: false,
                focus_handle: cx.focus_handle(),
                task: Task::ready(()),
                _subscriptions: vec![subscription],
            }
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn table(&self) -> &TableRef {
        &self.table
    }

    pub fn view(&self) -> Option<&Entity<ResultView>> {
        self.view.as_ref()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    fn kind(&self) -> DbKind {
        self.services
            .database
            .sources()
            .into_iter()
            .find(|s| s.id == self.source)
            .map(|s| s.kind)
            .unwrap_or_default()
    }

    /// `SELECT * FROM t [WHERE filter]`.
    pub fn query(&self, cx: &App) -> String {
        let mut sql = format!(
            "SELECT * FROM {}",
            ferro_tools_db::sql::qualified(self.kind(), &self.table)
        );
        let filter = self.filter.read(cx).value().trim().to_string();
        if !filter.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&filter);
        }
        sql
    }

    pub fn set_filter(&mut self, filter: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |i, cx| i.set_value(filter.to_string(), window, cx));
        self.reload(window, cx);
    }

    /// Read the rows again (after a filter change, Refresh, a submit).
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.started = true;
        let session = match self.session {
            Some(s) => s,
            None => match self.services.database.open_session(&self.source) {
                Ok(s) => {
                    self.session = Some(s);
                    s
                }
                Err(err) => {
                    self.error = Some(format!("{err:#}"));
                    cx.notify();
                    return;
                }
            },
        };
        let sql = self.query(cx);
        let run = self.services.database.execute(session, sql.clone());
        let key = self
            .services
            .database
            .primary_key(&self.source, self.table.clone());
        self.loading = true;
        cx.notify();
        self.task = cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            let key = key.await.unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                this.loading = false;
                let execution = match result {
                    Ok(e) => e,
                    Err(err) => {
                        this.error = Some(format!("{err:#}"));
                        cx.notify();
                        return;
                    }
                };
                if let Some(error) = execution.error {
                    this.error = Some(error.message);
                    cx.notify();
                    return;
                }
                this.error = None;
                let Some(outcome) = execution.outcomes.into_iter().next() else {
                    return;
                };
                if let StatementResult::Rows {
                    id,
                    columns,
                    rows,
                    has_more,
                    truncated,
                    ..
                } = outcome.result
                {
                    let read_only = this
                        .services
                        .database
                        .sources()
                        .into_iter()
                        .find(|s| s.id == this.source)
                        .is_some_and(|s| s.read_only);
                    // Views have no primary key; tables without one are
                    // matched on every original value.
                    let edit = (!read_only && !key.is_empty()).then(|| EditTarget {
                        table: this.table.clone(),
                        key,
                    });
                    let services = this.services.clone();
                    let source = this.source.clone();
                    let view = cx.new(|cx| {
                        ResultView::new(
                            services,
                            source,
                            Some(session),
                            sql,
                            id,
                            columns,
                            rows,
                            has_more,
                            truncated,
                            outcome.elapsed_ms,
                            edit,
                            window,
                            cx,
                        )
                    });
                    this.view = Some(view);
                }
                cx.notify();
            });
        });
    }

    fn title(&self) -> SharedString {
        match &self.table.schema {
            Some(schema) => format!("{schema}.{}", self.table.name).into(),
            None => self.table.name.clone().into(),
        }
    }
}

impl Drop for TableDataPanel {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            self.services.database.close_session(session);
        }
    }
}

impl BasePanel for TableDataPanel {
    fn panel_name(&self) -> &'static str {
        TABLE_DATA_PANEL
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        PanelState {
            panel_name: TABLE_DATA_PANEL.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(
                serde_json::to_value(TableDataState {
                    source: self.source.clone(),
                    schema: self.table.schema.clone(),
                    table: self.table.name.clone(),
                })
                .unwrap_or_default(),
            ),
        }
    }
}

impl Panel for TableDataPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title())
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Table).small().text_color(muted))
            .child(TableDataPanel::title(self))
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for TableDataPanel {}

impl Focusable for TableDataPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TableDataPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.reload(window, cx);
        }
        let theme = cx.theme();
        let (muted, danger, background) = (theme.muted_foreground, theme.danger, theme.background);
        let header = common::toolbar("table-data-toolbar", cx)
            .child(div().text_color(muted).child("WHERE"))
            .child(div().flex_1().child(Input::new(&self.filter).xsmall()))
            .child(
                common::tool_button(
                    "table-data-refresh",
                    FerroIcon::Refresh,
                    tr("panels-refresh"),
                )
                .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
            );
        let body = match (&self.view, &self.error) {
            (_, Some(error)) => div()
                .p_3()
                .text_color(danger)
                .child(tr_args(
                    "tools-db-error",
                    &[("error", error.clone().into())],
                ))
                .into_any_element(),
            (Some(view), None) => div().size_full().child(view.clone()).into_any_element(),
            (None, None) => div()
                .p_3()
                .text_color(muted)
                .child(tr("tools-db-loading"))
                .into_any_element(),
        };
        v_flex()
            .id("table-data")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(background)
            .child(header)
            .when(self.loading && self.view.is_some(), |el| {
                el.child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(muted)
                        .child(tr("tools-db-loading")),
                )
            })
            .child(div().flex_1().min_h_0().child(body))
    }
}

pub(crate) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, TABLE_DATA_PANEL, move |ctx, window, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        let state = match ctx.info() {
            PanelInfo::Panel(value) => serde_json::from_value::<TableDataState>(value.clone()).ok(),
            _ => None,
        }
        .unwrap_or(TableDataState {
            source: String::new(),
            schema: None,
            table: String::new(),
        });
        panel_handle(TableDataPanel::open(
            state.source,
            TableRef {
                schema: state.schema,
                name: state.table,
            },
            services,
            window,
            cx,
        ))
    });
}
