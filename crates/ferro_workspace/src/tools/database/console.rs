//! The SQL console of a data source: SQL with schema-based completion
//! above, results below — a tab per result set, and an output log with
//! the rows affected, timings and errors.
//!
//! Execute (Ctrl+Enter) runs the selection, or the statement at the caret;
//! Execute Script runs every statement. The console's text is kept in
//! `<data>/consoles/<project>/<source>.sql` between sessions.

use std::{path::PathBuf, time::Duration};

use anyhow::Result;
use ferro_services::{Execution, Services, SessionId, SqlCompletionKind, StatementResult};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    App, AppContext as _, ClickEvent, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, InteractiveElement as _, IntoElement, KeyContext, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        dock::{
            BasePanel, Panel, PanelControl, PanelEvent, PanelInfo, PanelState, panel_handle,
            register_panel,
        },
        h_flex,
        input::{CompletionProvider, Editor, EditorState, InputEvent, Rope, RopeExt as _},
        resizable::{resizable_panel, v_resizable},
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use lsp_types::{CompletionContext, CompletionItemKind, CompletionResponse};
use serde::{Deserialize, Serialize};

use super::grid::{EditTarget, ResultView};
use crate::{actions::*, panels::common};

pub const SQL_CONSOLE_PANEL: &str = "ferro.sql-console";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConsoleState {
    source: String,
}

/// A line of the console's output log.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputLine {
    pub text: String,
    pub error: bool,
}

/// What the results area shows.
enum ResultTab {
    Rows {
        title: SharedString,
        view: Entity<ResultView>,
    },
}

/// Completion from the data source's schema.
struct SqlCompletion {
    services: Services,
    source: String,
}

impl CompletionProvider for SqlCompletion {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let content = text.to_string();
        let start = text.offset_to_position(
            content[..offset]
                .char_indices()
                .rev()
                .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '$')
                .last()
                .map_or(offset, |(i, _)| i),
        );
        let end = text.offset_to_position(offset);
        let request = self
            .services
            .database
            .complete(&self.source, content, offset);
        cx.background_spawn(async move {
            let items = request.await?;
            Ok(CompletionResponse::Array(
                items
                    .into_iter()
                    .map(|item| lsp_types::CompletionItem {
                        label: item.label.clone(),
                        kind: Some(match item.kind {
                            SqlCompletionKind::Keyword => CompletionItemKind::KEYWORD,
                            SqlCompletionKind::Function => CompletionItemKind::FUNCTION,
                            SqlCompletionKind::Schema => CompletionItemKind::MODULE,
                            SqlCompletionKind::Table => CompletionItemKind::STRUCT,
                            SqlCompletionKind::View => CompletionItemKind::INTERFACE,
                            SqlCompletionKind::Column => CompletionItemKind::FIELD,
                        }),
                        detail: (!item.detail.is_empty()).then(|| item.detail.clone()),
                        filter_text: Some(item.label.clone()),
                        text_edit: Some(lsp_types::CompletionTextEdit::Edit(
                            lsp_types::TextEdit::new(
                                lsp_types::Range::new(start, end),
                                item.insert.clone(),
                            ),
                        )),
                        ..Default::default()
                    })
                    .collect(),
            ))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text
            .chars()
            .last()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
    }
}

pub struct SqlConsole {
    services: Services,
    source: String,
    session: Option<SessionId>,
    editor: Entity<EditorState>,
    results: Vec<ResultTab>,
    /// The results area's tab; `None` shows the output log.
    active: Option<usize>,
    pub(crate) output: Vec<OutputLine>,
    running: bool,
    file: Option<PathBuf>,
    focus_handle: FocusHandle,
    run_task: Task<()>,
    save_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl SqlConsole {
    pub fn open(
        source: String,
        services: Services,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let file = Some(
            crate::tools::consoles_dir(&services, cx)
                .join(format!("{}.sql", source.replace(['/', '\\', ':'], "_"))),
        );
        let text = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .unwrap_or_default();
        cx.new(|cx| Self::new(source, services, file, text, window, cx))
    }

    fn new(
        source: String,
        services: Services,
        file: Option<PathBuf>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let provider = std::rc::Rc::new(SqlCompletion {
            services: services.clone(),
            source: source.clone(),
        });
        let language = crate::languages::language_for(std::path::Path::new("console.sql"));
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .searchable(true)
                .default_value(text);
            state.lsp_mut().completion_provider = Some(provider);
            state
        });
        let subscription = cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.schedule_save(cx);
            }
        });
        Self {
            services,
            source,
            session: None,
            editor,
            results: Vec::new(),
            active: None,
            output: Vec::new(),
            running: false,
            file,
            focus_handle: cx.focus_handle(),
            run_task: Task::ready(()),
            save_task: Task::ready(()),
            _subscriptions: vec![subscription],
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |e, cx| e.set_value(text.to_string(), window, cx));
    }

    /// The result views, in tab order.
    pub fn result_views(&self) -> Vec<Entity<ResultView>> {
        self.results
            .iter()
            .map(|r| match r {
                ResultTab::Rows { view, .. } => view.clone(),
            })
            .collect()
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let text = self.editor.read(cx).value().to_string();
        self.save_task = cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            let _ = cx
                .background_spawn(async move {
                    if let Some(dir) = file.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    std::fs::write(&file, text)
                })
                .await;
        });
    }

    /// The selection, or the statement at the caret.
    pub fn statement_to_run(&self, cx: &App) -> Option<String> {
        let editor = self.editor.read(cx);
        let text = editor.value().to_string();
        let selection = editor.selected_range();
        if !selection.is_empty() {
            return text.get(selection).map(str::to_string);
        }
        let kind = self
            .services
            .database
            .sources()
            .into_iter()
            .find(|s| s.id == self.source)
            .map(|s| s.kind)
            .unwrap_or_default();
        ferro_tools_db::sql::statement_at(&text, selection.start, kind)
            .map(|s| s.text(&text).to_string())
    }

    pub fn execute_statement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.statement_to_run(cx) {
            Some(sql) => self.run(sql, window, cx),
            None => self.log(tr("tools-db-nothing-to-run").to_string(), false, cx),
        }
    }

    pub fn execute_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value().to_string();
        self.run(text, window, cx);
    }

    fn log(&mut self, text: String, error: bool, cx: &mut Context<Self>) {
        self.output.push(OutputLine { text, error });
        if self.output.len() > 2000 {
            self.output.remove(0);
        }
        cx.notify();
    }

    /// Run `sql` (one or more statements) in the console's session.
    pub fn run(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.running || sql.trim().is_empty() {
            return;
        }
        let session = match self.session {
            Some(s) => s,
            None => match self.services.database.open_session(&self.source) {
                Ok(s) => {
                    self.session = Some(s);
                    s
                }
                Err(err) => {
                    self.log(format!("{err:#}"), true, cx);
                    self.active = None;
                    return;
                }
            },
        };
        self.running = true;
        cx.notify();
        let run = self.services.database.execute(session, sql);
        self.run_task = cx.spawn_in(window, async move |this, cx| {
            let result = run.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.running = false;
                match result {
                    Ok(execution) => this.show(execution, session, window, cx),
                    Err(err) => {
                        this.log(format!("{err:#}"), true, cx);
                        this.active = None;
                    }
                }
                cx.notify();
            });
        });
    }

    fn show(
        &mut self,
        execution: Execution,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The previous results' cursors are closed by now.
        self.results.clear();
        self.active = None;
        for outcome in execution.outcomes {
            let first_line = outcome.sql.lines().next().unwrap_or_default().to_string();
            match outcome.result {
                StatementResult::Rows {
                    id,
                    columns,
                    rows,
                    has_more,
                    truncated,
                    table,
                } => {
                    self.log(
                        tr_args(
                            "tools-db-log-rows",
                            &[
                                ("sql", first_line.into()),
                                ("count", rows.len().into()),
                                ("more", if has_more { "+" } else { "" }.into()),
                                ("ms", outcome.elapsed_ms.into()),
                            ],
                        )
                        .to_string(),
                        false,
                        cx,
                    );
                    let services = self.services.clone();
                    let source = self.source.clone();
                    let sql = outcome.sql.clone();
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
                            None,
                            window,
                            cx,
                        )
                    });
                    // A single-table SELECT with its primary key is editable.
                    if let Some(table) = table {
                        self.make_editable(view.clone(), table, cx);
                    }
                    let n = self.results.len() + 1;
                    self.results.push(ResultTab::Rows {
                        title: tr_args("tools-db-result-tab", &[("n", n.into())]),
                        view,
                    });
                    self.active = Some(self.results.len() - 1);
                }
                StatementResult::Done { affected } => {
                    let text = match affected {
                        Some(n) => tr_args(
                            "tools-db-log-affected",
                            &[
                                ("sql", first_line.into()),
                                ("count", n.into()),
                                ("ms", outcome.elapsed_ms.into()),
                            ],
                        ),
                        None => tr_args(
                            "tools-db-log-done",
                            &[
                                ("sql", first_line.into()),
                                ("ms", outcome.elapsed_ms.into()),
                            ],
                        ),
                    };
                    self.log(text.to_string(), false, cx);
                }
            }
        }
        if let Some(error) = execution.error {
            let first_line = error.sql.lines().next().unwrap_or_default().to_string();
            self.log(
                tr_args(
                    "tools-db-log-error",
                    &[("sql", first_line.into()), ("error", error.message.into())],
                )
                .to_string(),
                true,
                cx,
            );
            self.active = None;
        }
    }

    /// Let the rows of a single-table query be edited when the result
    /// has the table's whole primary key.
    fn make_editable(
        &mut self,
        view: Entity<ResultView>,
        table: ferro_services::TableRef,
        cx: &mut Context<Self>,
    ) {
        let key = self
            .services
            .database
            .primary_key(&self.source, table.clone());
        cx.spawn(async move |_, cx| {
            let Ok(key) = key.await else { return };
            view.update(cx, |view, cx| {
                let columns: Vec<String> = view
                    .grid(cx)
                    .columns
                    .iter()
                    .map(|c| c.name.clone())
                    .collect();
                if !key.is_empty() && key.iter().all(|k| columns.contains(k)) {
                    view.set_edit_target(Some(EditTarget { table, key }), cx);
                }
            });
        })
        .detach();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session
            && self.running
        {
            self.services.database.cancel(session);
            self.log(tr("tools-db-cancelled").to_string(), true, cx);
        }
    }

    fn title(&self) -> SharedString {
        let name = self
            .services
            .database
            .sources()
            .into_iter()
            .find(|s| s.id == self.source)
            .map(|s| s.name)
            .unwrap_or_else(|| self.source.clone());
        tr_args("tools-db-console-title", &[("name", name.into())])
    }
}

impl Drop for SqlConsole {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            self.services.database.close_session(session);
        }
    }
}

impl BasePanel for SqlConsole {
    fn panel_name(&self) -> &'static str {
        SQL_CONSOLE_PANEL
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        PanelState {
            panel_name: SQL_CONSOLE_PANEL.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(
                serde_json::to_value(ConsoleState {
                    source: self.source.clone(),
                })
                .unwrap_or_default(),
            ),
        }
    }
}

impl Panel for SqlConsole {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title())
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Database).small().text_color(muted))
            .child(SqlConsole::title(self))
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for SqlConsole {}

impl Focusable for SqlConsole {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}

impl Render for SqlConsole {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger, border, background) = (
            theme.muted_foreground,
            theme.danger,
            theme.border,
            theme.background,
        );
        let state = self.services.database.state(&self.source);
        let state_text = match &state {
            ferro_services::ConnectionState::Connected(v) if !v.is_empty() => v.clone(),
            ferro_services::ConnectionState::Connected(_) => tr("tools-db-connected").to_string(),
            ferro_services::ConnectionState::Connecting => tr("tools-db-connecting").to_string(),
            ferro_services::ConnectionState::Failed(e) => e.clone(),
            ferro_services::ConnectionState::Disconnected => {
                tr("tools-db-disconnected").to_string()
            }
        };
        let failed = matches!(state, ferro_services::ConnectionState::Failed(_));
        let toolbar = common::toolbar("console-toolbar", cx)
            .child(
                common::tool_button(
                    "console-execute",
                    FerroIcon::Run,
                    tr("action-execute-statement"),
                )
                .disabled(self.running)
                .on_click(cx.listener(|this, _, window, cx| this.execute_statement(window, cx))),
            )
            .child(
                common::tool_button(
                    "console-execute-script",
                    FerroIcon::Forward,
                    tr("action-execute-script"),
                )
                .disabled(self.running)
                .on_click(cx.listener(|this, _, window, cx| this.execute_script(window, cx))),
            )
            .child(
                common::tool_button(
                    "console-cancel",
                    FerroIcon::Stop,
                    tr("action-cancel-statement"),
                )
                .disabled(!self.running)
                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
            .when(self.running, |el| el.child(Spinner::new().xsmall()))
            .child(div().flex_1())
            .child(
                div()
                    .truncate()
                    .text_color(if failed { danger } else { muted })
                    .child(state_text),
            );

        let mut tabs = h_flex()
            .id("console-result-tabs")
            .gap_1()
            .px_1()
            .border_b_1()
            .border_color(border);
        tabs = tabs.child(
            Button::new("console-output-tab")
                .xsmall()
                .ghost()
                .label(tr("tools-db-output"))
                .selected(self.active.is_none())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.active = None;
                    cx.notify();
                })),
        );
        for (ix, result) in self.results.iter().enumerate() {
            let ResultTab::Rows { title, .. } = result;
            tabs = tabs.child(
                Button::new(("console-result-tab", ix))
                    .xsmall()
                    .ghost()
                    .label(title.clone())
                    .selected(self.active == Some(ix))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.active = Some(ix);
                        cx.notify();
                    })),
            );
        }
        let results = match self.active.and_then(|ix| self.results.get(ix)) {
            Some(ResultTab::Rows { view, .. }) => {
                div().size_full().child(view.clone()).into_any_element()
            }
            None => v_flex()
                .id("console-output")
                .size_full()
                .p_2()
                .gap_1()
                .overflow_y_scroll()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .children(self.output.iter().map(|line| {
                    div()
                        .when(line.error, |el| el.text_color(danger))
                        .child(line.text.clone())
                }))
                .into_any_element(),
        };

        let mut context = KeyContext::default();
        context.add(ferro_keymap::SQL_CONSOLE_CONTEXT);
        v_flex()
            .id("sql-console")
            .key_context(context)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &ExecuteStatement, window, cx| {
                this.execute_statement(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ExecuteScript, window, cx| this.execute_script(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CancelStatement, _, cx| this.cancel(cx)))
            .size_full()
            .bg(background)
            .child(toolbar)
            .child(
                v_resizable("console-split")
                    .child(
                        resizable_panel()
                            .size(px(220.))
                            .child(Editor::new(&self.editor).h_full().bordered(false)),
                    )
                    .child(
                        resizable_panel().child(
                            v_flex()
                                .size_full()
                                .child(tabs)
                                .child(div().flex_1().min_h_0().child(results)),
                        ),
                    ),
            )
    }
}

pub(crate) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, SQL_CONSOLE_PANEL, move |ctx, window, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        let source = match ctx.info() {
            PanelInfo::Panel(value) => serde_json::from_value::<ConsoleState>(value.clone())
                .ok()
                .map(|s| s.source),
            _ => None,
        }
        .unwrap_or_default();
        panel_handle(SqlConsole::open(source, services, window, cx))
    });
}
