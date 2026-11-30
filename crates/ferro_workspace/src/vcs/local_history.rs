//! Local History (plan §8, Stage 9): snapshots of files on every save and
//! before bulk operations, kept by the IDE in its own SQLite store
//! ([`ferro_db::LocalHistory`], `<data>/local_history.sqlite`), and the
//! "Local History ▸ Show History" tab: the snapshots of a file, a diff of
//! the selected one against the current text, and Revert.
//!
//! Other views take snapshots before they change files in bulk:
//! [`snapshot_paths`], [`snapshot_changed_files`] (everything with
//! uncommitted changes, before reset / checkout / cherry-pick / unstash …)
//! and [`snapshot_open_files`] (every open editor, unsaved text included).

use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use ferro_db::{LocalHistory, Snapshot};
use ferro_services::{NotificationLevel, Services};
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle,
    Focusable, Global, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    UniformListScrollHandle, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        dock::{
            BasePanel, Panel, PanelControl, PanelEvent, PanelInfo, PanelState, panel_handle,
            register_panel,
        },
        h_flex,
        spinner::Spinner,
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};
use serde::{Deserialize, Serialize};

use crate::{
    app_state::AppState,
    vcs::{
        date,
        diff_view::{DiffPanel, DiffSource, find_panel_entity},
        now, relative_time,
    },
    workspace::Workspace,
};

pub const LOCAL_HISTORY_PANEL_NAME: &str = "ferro.local-history";
const ROW_HEIGHT: f32 = 26.;

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

/// The Local History store of this process, opened on first use.
#[derive(Default)]
struct LocalHistoryStore(Option<Arc<LocalHistory>>);
impl Global for LocalHistoryStore {}

/// The store: `<data>/local_history.sqlite`, or in memory when state is not
/// persisted (tests) or the file cannot be opened.
pub fn store(cx: &mut App) -> Arc<LocalHistory> {
    if let Some(store) = cx
        .try_global::<LocalHistoryStore>()
        .and_then(|s| s.0.clone())
    {
        return store;
    }
    let file = cx
        .try_global::<AppState>()
        .filter(|s| s.persist)
        .map(|s| s.paths.data_dir.join("local_history.sqlite"));
    let opened = file.and_then(|file| {
        LocalHistory::open(&file)
            .inspect_err(|err| tracing::error!("local history will not be kept: {err:#}"))
            .ok()
    });
    let store = Arc::new(
        opened.unwrap_or_else(|| LocalHistory::open_in_memory().expect("an in-memory database")),
    );
    cx.set_global(LocalHistoryStore(Some(store.clone())));
    store
}

/// Record `text` as the newest version of `path` (in the background).
pub fn record(path: &Path, text: String, label: String, cx: &mut App) -> Task<()> {
    let store = store(cx);
    let path = path.to_path_buf();
    cx.background_spawn(async move {
        if let Err(err) = store.record(&path, text.as_bytes(), &label) {
            tracing::warn!("local history of {}: {err:#}", path.display());
        }
    })
}

/// The editor saved `path` with `text` (the editor's save hook): a Local
/// History snapshot, and a fresh blame when the file is annotated.
pub fn file_saved(path: &Path, text: &str, services: &Services, cx: &mut App) {
    record(path, text.to_string(), String::new(), cx).detach();
    crate::vcs::annotate::file_saved(path, text, services, cx);
}

/// Snapshot the current contents of `paths` on disk, labeled `label`
/// ("Before reset"). Await it before changing the files.
pub fn snapshot_paths(
    services: &Services,
    paths: Vec<PathBuf>,
    label: String,
    cx: &mut App,
) -> Task<()> {
    let store = store(cx);
    let project = services.project.clone();
    cx.background_spawn(async move {
        for path in paths {
            if let Ok(bytes) = project.read_bytes(&path).await
                && let Err(err) = store.record(&path, &bytes, &label)
            {
                tracing::warn!("local history of {}: {err:#}", path.display());
            }
        }
    })
}

/// Snapshot every file with uncommitted changes (before an operation that
/// rewrites the working tree: reset, checkout, cherry-pick, unstash, …).
pub fn snapshot_changed_files(services: &Services, label: String, cx: &mut App) -> Task<()> {
    let store = store(cx);
    let project = services.project.clone();
    let changes = services.vcs.changes();
    cx.background_spawn(async move {
        let Ok(changes) = changes.await else { return };
        for change in changes {
            if let Ok(bytes) = project.read_bytes(&change.path).await
                && let Err(err) = store.record(&change.path, &bytes, &label)
            {
                tracing::warn!("local history of {}: {err:#}", change.path.display());
            }
        }
    })
}

/// Snapshot the text of every open editor of `workspace`, unsaved edits
/// included (before Replace in Files and other edits across files).
pub fn snapshot_open_files(workspace: &Workspace, label: &str, cx: &mut App) -> Task<()> {
    let texts: Vec<(PathBuf, String)> = workspace
        .editors
        .iter()
        .filter_map(|e| {
            let e = e.read(cx);
            Some((e.path().to_path_buf(), e.text(cx)?))
        })
        .collect();
    let store = store(cx);
    let label = label.to_string();
    cx.background_spawn(async move {
        for (path, text) in texts {
            if let Err(err) = store.record(&path, text.as_bytes(), &label) {
                tracing::warn!("local history of {}: {err:#}", path.display());
            }
        }
    })
}

/// `YYYY-MM-DD HH:MM` (UTC) of a time in milliseconds.
pub fn date_time(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let day = secs.rem_euclid(86_400);
    format!("{} {:02}:{:02}", date(secs), day / 3600, day % 3600 / 60)
}

// ---------------------------------------------------------------------------
// The Local History tab
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalHistoryTabState {
    path: PathBuf,
}

enum Load {
    Loading,
    Loaded,
    Failed(SharedString),
}

pub struct LocalHistoryPanel {
    path: PathBuf,
    services: Services,
    load: Load,
    snapshots: Vec<Snapshot>,
    selected: Option<usize>,
    diff: Option<Entity<DiffPanel>>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    task: Task<()>,
}

impl LocalHistoryPanel {
    pub fn new(path: PathBuf, services: Services, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            path,
            services,
            load: Load::Loading,
            snapshots: Vec::new(),
            selected: None,
            diff: None,
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            task: Task::ready(()),
        };
        this.reload(cx);
        this
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    pub fn selected(&self) -> Option<&Snapshot> {
        self.selected.and_then(|ix| self.snapshots.get(ix))
    }

    pub fn diff(&self) -> Option<&Entity<DiffPanel>> {
        self.diff.as_ref()
    }

    pub fn is_loaded(&self) -> bool {
        matches!(self.load, Load::Loaded)
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let store = store(cx);
        let path = self.path.clone();
        let task = cx.background_spawn(async move { store.list(&path) });
        self.task = cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(snapshots) => {
                        let selected = this.selected().map(|s| s.id);
                        this.snapshots = snapshots;
                        this.load = Load::Loaded;
                        let ix = selected
                            .and_then(|id| this.snapshots.iter().position(|s| s.id == id))
                            .or_else(|| (!this.snapshots.is_empty()).then_some(0));
                        if let Some(ix) = ix {
                            this.select(ix, cx);
                        } else {
                            this.selected = None;
                            this.diff = None;
                        }
                    }
                    Err(err) => this.load = Load::Failed(err.to_string().into()),
                }
                cx.notify();
            });
        });
    }

    /// The current text: the open editor's, else the file on disk.
    fn current_text(&self, cx: &App) -> Task<String> {
        if let Some(text) = crate::editor::open_text(&self.path, cx) {
            return Task::ready(text);
        }
        let read = self.services.project.read_file(&self.path);
        cx.background_spawn(async move { read.await.unwrap_or_default() })
    }

    /// Select a snapshot and show its diff against the current text.
    pub fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshots.get(ix).cloned() else {
            return;
        };
        self.selected = Some(ix);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        let store = store(cx);
        let content = cx.background_spawn(async move { store.content(snapshot.id) });
        let current = self.current_text(cx);
        cx.spawn(async move |this, cx| {
            let old = content.await.ok().flatten().unwrap_or_default();
            let new = current.await;
            let _ = this.update(cx, |this, cx| {
                if this.selected() != Some(&snapshot) {
                    return;
                }
                let source = DiffSource::Texts {
                    old: String::from_utf8_lossy(&old).into_owned(),
                    new,
                    label: date_time(snapshot.timestamp),
                };
                this.diff = Some(DiffPanel::open_source(
                    this.path.clone(),
                    source,
                    true,
                    this.services.clone(),
                    cx,
                ));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Put the selected snapshot back: into the open editor as one
    /// undoable edit, else on disk. The current text is snapshotted first.
    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.selected().cloned() else {
            return;
        };
        let store = store(cx);
        let content = cx.background_spawn(async move { store.content(snapshot.id) });
        let current = self.current_text(cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(bytes) = content.await.ok().flatten() else {
                return;
            };
            let current = current.await;
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let _ = this.update_in(cx, |this, window, cx| {
                record(
                    &this.path,
                    current,
                    tr("vcs-local-history-before-revert").to_string(),
                    cx,
                )
                .detach();
                let editors = crate::editor::open_editors_for(&this.path, cx);
                if let Some(editor) = editors.first() {
                    editor.update(cx, |e, cx| e.replace_text(text, window, cx));
                } else {
                    let write = this
                        .services
                        .project
                        .write_file(&this.path, text.into_bytes());
                    cx.background_spawn(write).detach();
                }
                crate::vcs::operations::notify(
                    NotificationLevel::Success,
                    tr_args(
                        "vcs-local-history-reverted",
                        &[("time", date_time(snapshot.timestamp).into())],
                    ),
                    window,
                    cx,
                );
                this.reload(cx);
            });
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || self.snapshots.is_empty() {
            return;
        }
        let current = self.selected.unwrap_or(0);
        let target = match event.keystroke.key.as_str() {
            "down" => current + 1,
            "up" => current.saturating_sub(1),
            "home" => 0,
            "end" => self.snapshots.len() - 1,
            "enter" => {
                self.revert(window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        self.select(target.min(self.snapshots.len() - 1), cx);
        cx.stop_propagation();
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, selected_bg, hover_bg) =
            (theme.muted_foreground, theme.list_active, theme.list_hover);
        let now = now();
        range
            .filter_map(|ix| {
                let s = self.snapshots.get(ix)?;
                let label: SharedString = if s.label.is_empty() {
                    tr("vcs-local-history-saved")
                } else {
                    s.label.clone().into()
                };
                Some(
                    h_flex()
                        .id(("local-history-row", ix))
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .gap_2()
                        .text_sm()
                        .cursor_pointer()
                        .when(self.selected == Some(ix), |el| el.bg(selected_bg))
                        .hover(|el| el.bg(hover_bg))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.focus_handle.focus(window, cx);
                            this.select(ix, cx);
                        }))
                        .child(div().w(px(130.)).flex_none().child(date_time(s.timestamp)))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(muted)
                                .child(relative_time(s.timestamp / 1000, now)),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

/// Register the builder that restores Local History tabs.
pub(crate) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, LOCAL_HISTORY_PANEL_NAME, move |ctx, _, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        let path = match ctx.info() {
            PanelInfo::Panel(value) => {
                serde_json::from_value::<LocalHistoryTabState>(value.clone())
                    .ok()
                    .map(|s| s.path)
            }
            _ => None,
        }
        .unwrap_or_default();
        panel_handle(cx.new(|cx| LocalHistoryPanel::new(path, services, cx)))
    });
}

/// Show the Local History of the active editor's file.
pub fn open(
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Option<Entity<LocalHistoryPanel>> {
    let Some(path) = workspace
        .active_editor_entity()
        .map(|e| e.read(cx).path().to_path_buf())
    else {
        workspace.notify_info("vcs-no-active-file", window, cx);
        return None;
    };
    Some(open_for(workspace, path, window, cx))
}

/// Show the Local History of `path`, reusing its tab.
pub fn open_for(
    workspace: &mut Workspace,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<LocalHistoryPanel> {
    if let Some(panel) = find_panel_entity::<LocalHistoryPanel>(workspace, cx, |p| p.path == path) {
        panel.update(cx, |p, cx| p.reload(cx));
        let id = gpui_kit::component::dock::PanelId::from(panel.entity_id());
        workspace
            .dock_area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
        return panel;
    }
    let services = workspace.services.clone();
    let panel = cx.new(|cx| LocalHistoryPanel::new(path, services, cx));
    workspace.add_center_panel(panel.clone(), window, cx);
    panel.focus_handle(cx).focus(window, cx);
    panel
}

impl BasePanel for LocalHistoryPanel {
    fn panel_name(&self) -> &'static str {
        LOCAL_HISTORY_PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        let state = LocalHistoryTabState {
            path: self.path.clone(),
        };
        PanelState {
            panel_name: LOCAL_HISTORY_PANEL_NAME.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(serde_json::to_value(state).unwrap_or_default()),
        }
    }
}

impl Panel for LocalHistoryPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(tr_args(
            "vcs-local-history-tab",
            &[("file", self.file_name().into())],
        ))
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Recent).small().text_color(muted))
            .child(tr_args(
                "vcs-local-history-tab",
                &[("file", self.file_name().into())],
            ))
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for LocalHistoryPanel {}

impl Focusable for LocalHistoryPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LocalHistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, bg) = (theme.muted_foreground, theme.border, theme.background);
        let toolbar = h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(self.path.display().to_string()),
            )
            .child(
                components::icon_button(
                    "local-history-refresh",
                    FerroIcon::Refresh,
                    tr("vcs-refresh"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(
                Button::new("local-history-revert")
                    .small()
                    .primary()
                    .label(tr("vcs-local-history-revert"))
                    .disabled(self.selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.revert(window, cx))),
            );
        let body: AnyElement = match &self.load {
            Load::Loading => h_flex()
                .flex_1()
                .justify_center()
                .gap_2()
                .text_color(muted)
                .child(Spinner::new().small())
                .into_any_element(),
            Load::Failed(err) => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Error,
                    tr("vcs-local-history-failed"),
                    Some(err.clone()),
                    cx,
                ))
                .into_any_element(),
            Load::Loaded if self.snapshots.is_empty() => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Recent,
                    tr("vcs-local-history-empty"),
                    None,
                    cx,
                ))
                .into_any_element(),
            Load::Loaded => h_flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("local-history-list")
                        .w(px(340.))
                        .flex_none()
                        .h_full()
                        .border_r_1()
                        .border_color(border)
                        .track_focus(&self.focus_handle)
                        .on_key_down(cx.listener(Self::on_key_down))
                        .aria_label(tr("vcs-local-history"))
                        .child(
                            uniform_list(
                                "local-history-rows",
                                self.snapshots.len(),
                                cx.processor(|this, range: Range<usize>, _, cx| {
                                    this.render_rows(range, cx)
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .size_full(),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .children(self.diff.clone()),
                )
                .into_any_element(),
        };
        v_flex()
            .id("local-history-panel")
            .size_full()
            .bg(bg)
            .child(toolbar)
            .child(body)
    }
}
