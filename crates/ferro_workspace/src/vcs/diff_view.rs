//! The diff viewer: a file's working copy against `HEAD`, side by side or
//! unified, as a tab in the editor area. Built on GPUI Kit's patch viewer.
//! The same view compares a file on disk with its unsaved editor text when
//! another program changed it (Stage 3).
//!
//! Since Stage 9 it also shows a file as a commit changed it (the Git log's
//! details pane, file history), two arbitrary texts (Compare with Local,
//! Local History) and a stored patch (shelf preview); the history views
//! embed it as their diff pane.
//!
//! Keyboard: F7 / Shift+F7 jump to the next / previous change; the diff body
//! itself scrolls with the arrow keys once focused.

use std::path::{Path, PathBuf};

use ferro_services::Services;
use ferro_ui::{FerroIcon, components, tr, tr_args};
use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
        button::{Button, ButtonGroup},
        diff::{Diff, DiffFile, DiffMode, DiffState},
        dock::{
            BasePanel, DockPlacement, Panel, PanelControl, PanelEvent, PanelId, PanelInfo,
            PanelState, panel_handle, register_panel,
        },
        h_flex,
        spinner::Spinner,
        v_flex,
    },
    div,
};
use serde::{Deserialize, Serialize};

use crate::workspace::Workspace;

pub const DIFF_PANEL_NAME: &str = "ferro.diff";

/// Show the change a commit made to a file, in the editor area.
#[derive(Debug, Clone, PartialEq, Action)]
#[action(namespace = ferro, no_json)]
pub struct OpenCommitDiff {
    pub id: String,
    /// Relative to the repository root, `/`-separated.
    pub relative: String,
}

/// The first 8 characters of a commit id, as the views show it.
pub fn short_id(id: &str) -> &str {
    &id[..id.len().min(8)]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiffTabState {
    path: PathBuf,
    #[serde(default)]
    split: bool,
    /// A commit diff: the commit and the file's relative path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relative: Option<String>,
}

enum Content {
    Loading,
    Loaded {
        state: Entity<DiffState>,
        additions: usize,
        deletions: usize,
    },
    /// The file has no changes against `HEAD`.
    Unchanged,
    Failed(SharedString),
}

/// What a diff tab compares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffSource {
    /// The working copy against `HEAD`, from the VCS service.
    Vcs,
    /// The file on disk (left) against the editor's text (right).
    DiskAndEditor { disk: String, editor: String },
    /// The file as commit `id` changed it, against its first parent.
    Commit { id: String, relative: String },
    /// Two texts of the file; `label` names the left side in the title (a
    /// revision, a Local History time).
    Texts {
        old: String,
        new: String,
        label: String,
    },
    /// A stored patch (a shelf), possibly of several files.
    Patch { patch: String, label: String },
}

pub struct DiffPanel {
    path: PathBuf,
    source: DiffSource,
    services: Services,
    content: Content,
    mode: DiffMode,
    focus_handle: FocusHandle,
}

impl DiffPanel {
    pub fn open(path: PathBuf, split: bool, services: Services, cx: &mut App) -> Entity<Self> {
        Self::open_source(path, DiffSource::Vcs, split, services, cx)
    }

    /// A diff of `path` from any source.
    pub fn open_source(
        path: PathBuf,
        source: DiffSource,
        split: bool,
        services: Services,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let mut this = Self {
                path,
                source,
                services,
                content: Content::Loading,
                mode: if split {
                    DiffMode::Split
                } else {
                    DiffMode::Unified
                },
                focus_handle: cx.focus_handle(),
            };
            this.reload(cx);
            this
        })
    }

    /// The change commit `id` made to `relative`.
    pub fn open_commit(
        id: String,
        relative: String,
        split: bool,
        services: Services,
        cx: &mut App,
    ) -> Entity<Self> {
        let path = absolute(&services, &relative);
        Self::open_source(
            path,
            DiffSource::Commit { id, relative },
            split,
            services,
            cx,
        )
    }

    /// Compare the file on disk with the editor's unsaved text.
    pub fn open_disk_and_editor(
        path: PathBuf,
        disk: String,
        editor: String,
        services: Services,
        cx: &mut App,
    ) -> Entity<Self> {
        Self::open_source(
            path,
            DiffSource::DiskAndEditor { disk, editor },
            true,
            services,
            cx,
        )
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.content = Content::Loading;
        let task = match &self.source {
            DiffSource::Vcs => cx.background_spawn(self.services.vcs.diff(&self.path)),
            DiffSource::DiskAndEditor {
                disk: old,
                editor: new,
            }
            | DiffSource::Texts { old, new, .. } => {
                let diff = ferro_services::FileDiff {
                    relative: self.file_name(),
                    patch: crate::editor::document::unified_diff(&self.path, old, new),
                    old_text: old.clone(),
                    new_text: new.clone(),
                };
                cx.background_spawn(async move { anyhow::Ok(diff) })
            }
            DiffSource::Commit { id, relative } => {
                cx.background_spawn(self.services.vcs.commit_diff(id, relative))
            }
            DiffSource::Patch { patch, .. } => {
                let diff = ferro_services::FileDiff {
                    relative: self.file_name(),
                    patch: patch.clone(),
                    old_text: String::new(),
                    new_text: String::new(),
                };
                cx.background_spawn(async move { anyhow::Ok(diff) })
            }
        };
        let language = crate::languages::language_for(&self.path);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.content = match result {
                    Err(err) => Content::Failed(err.to_string().into()),
                    Ok(diff) => match DiffFile::parse(&diff.patch) {
                        Err(err) => Content::Failed(err.message().clone()),
                        Ok(files) if !files.iter().any(DiffFile::has_changes) => Content::Unchanged,
                        Ok(files) => {
                            let files: Vec<DiffFile> = files
                                .into_iter()
                                .map(|f| f.with_language(language.clone()))
                                .collect();
                            let additions = files.iter().map(DiffFile::additions).sum();
                            let deletions = files.iter().map(DiffFile::deletions).sum();
                            let mode = this.mode;
                            let state = cx.new(|cx| DiffState::new(files, cx).with_mode(mode));
                            Content::Loaded {
                                state,
                                additions,
                                deletions,
                            }
                        }
                    },
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn source(&self) -> &DiffSource {
        &self.source
    }

    /// The commit and relative path of a commit diff.
    pub fn commit(&self) -> Option<(&str, &str)> {
        match &self.source {
            DiffSource::Commit { id, relative } => Some((id, relative)),
            _ => None,
        }
    }

    /// The tab title: `file.rs (diff)`, or `file.rs (abc12345)` for a
    /// commit and `file.rs (label)` for other comparisons.
    pub fn title_text(&self) -> SharedString {
        let file = self.file_name();
        match &self.source {
            DiffSource::Vcs | DiffSource::DiskAndEditor { .. } => {
                tr_args("vcs-diff-tab", &[("file", file.into())])
            }
            DiffSource::Commit { id, .. } => tr_args(
                "vcs-diff-tab-revision",
                &[
                    ("file", file.into()),
                    ("revision", short_id(id).to_string().into()),
                ],
            ),
            DiffSource::Texts { label, .. } | DiffSource::Patch { label, .. } => tr_args(
                "vcs-diff-tab-revision",
                &[("file", file.into()), ("revision", label.clone().into())],
            ),
        }
    }

    pub fn is_loaded(&self) -> bool {
        matches!(self.content, Content::Loaded { .. } | Content::Unchanged)
    }

    /// The error shown instead of a diff, if any.
    pub fn error(&self) -> Option<&SharedString> {
        match &self.content {
            Content::Failed(err) => Some(err),
            _ => None,
        }
    }

    /// `(additions, deletions)` once loaded.
    pub fn stats(&self) -> Option<(usize, usize)> {
        match self.content {
            Content::Loaded {
                additions,
                deletions,
                ..
            } => Some((additions, deletions)),
            _ => None,
        }
    }

    pub fn is_split(&self) -> bool {
        self.mode == DiffMode::Split
    }

    pub fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        self.mode = if split {
            DiffMode::Split
        } else {
            DiffMode::Unified
        };
        if let Content::Loaded { state, .. } = &self.content {
            let mode = self.mode;
            state.update(cx, |state, cx| state.set_mode(mode, cx));
        }
        cx.emit(PanelEvent::LayoutChanged);
        cx.notify();
    }

    pub fn next_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Content::Loaded { state, .. } = &self.content {
            state.update(cx, |state, cx| {
                if forward {
                    state.next_change(cx)
                } else {
                    state.previous_change(cx)
                }
            });
        }
    }

    fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if event.keystroke.key == "f7" && !m.control && !m.alt && !m.platform {
            self.next_change(!m.shift, cx);
            cx.stop_propagation();
        }
    }
}

/// Register the builder that restores diff tabs from a saved layout.
pub(super) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, DIFF_PANEL_NAME, move |ctx, _, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        let state = match ctx.info() {
            PanelInfo::Panel(value) => serde_json::from_value::<DiffTabState>(value.clone()).ok(),
            _ => None,
        };
        // A broken entry still restores, as a tab showing the error.
        let state = state.unwrap_or_else(|| DiffTabState {
            path: services
                .project
                .roots()
                .first()
                .cloned()
                .unwrap_or_default(),
            split: false,
            commit: None,
            relative: None,
        });
        if let (Some(id), Some(relative)) = (state.commit, state.relative) {
            return panel_handle(DiffPanel::open_commit(
                id,
                relative,
                state.split,
                services,
                cx,
            ));
        }
        panel_handle(DiffPanel::open(state.path, state.split, services, cx))
    });
}

/// Open the diff of `path` in the editor area, or show its existing tab.
pub fn open(
    workspace: &mut Workspace,
    path: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    if let Some(id) = find_panel::<DiffPanel>(workspace, cx, |p| {
        p.path == path && p.source == DiffSource::Vcs
    }) {
        workspace
            .dock_area
            .update(cx, |area, cx| area.select_panel(id, window, cx));
        return;
    }
    let panel = DiffPanel::open(path, false, workspace.services.clone(), cx);
    workspace.add_center_panel(panel.clone(), window, cx);
    panel.focus_handle(cx).focus(window, cx);
}

/// Open the change commit `id` made to `relative`, or show its tab.
pub fn open_commit(
    workspace: &mut Workspace,
    id: String,
    relative: String,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<DiffPanel> {
    if let Some(panel) = find_panel_entity::<DiffPanel>(workspace, cx, |p| {
        p.commit() == Some((id.as_str(), relative.as_str()))
    }) {
        let pid = PanelId::from(panel.entity_id());
        workspace
            .dock_area
            .update(cx, |area, cx| area.select_panel(pid, window, cx));
        return panel;
    }
    let panel = DiffPanel::open_commit(id, relative, false, workspace.services.clone(), cx);
    workspace.add_center_panel(panel.clone(), window, cx);
    panel.focus_handle(cx).focus(window, cx);
    panel
}

/// Open a comparison of two texts of `path` as a new tab.
pub fn open_texts(
    workspace: &mut Workspace,
    path: PathBuf,
    old: String,
    new: String,
    label: String,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<DiffPanel> {
    let source = DiffSource::Texts { old, new, label };
    let panel = DiffPanel::open_source(path, source, true, workspace.services.clone(), cx);
    workspace.add_center_panel(panel.clone(), window, cx);
    panel.focus_handle(cx).focus(window, cx);
    panel
}

/// The absolute path of a file relative to the repository root (or the
/// project's first root).
pub fn absolute(services: &Services, relative: &str) -> PathBuf {
    let root = services
        .vcs
        .repository_root()
        .or_else(|| services.project.roots().first().cloned())
        .unwrap_or_default();
    relative
        .split('/')
        .filter(|p| !p.is_empty())
        .fold(root, |p, part| p.join(part))
}

/// `path` relative to the repository root (or a project root),
/// `/`-separated.
pub fn relative_path(services: &Services, path: &Path) -> Option<String> {
    services
        .vcs
        .repository_root()
        .into_iter()
        .chain(services.project.roots().iter().cloned())
        .find_map(|root| {
            path.strip_prefix(&root)
                .ok()
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        })
}

/// A center panel of type `T` matching `pred`.
pub(crate) fn find_panel_entity<T: 'static>(
    workspace: &Workspace,
    cx: &App,
    pred: impl Fn(&T) -> bool,
) -> Option<Entity<T>> {
    let id = find_panel::<T>(workspace, cx, pred)?;
    let area = workspace.dock_area.read(cx);
    area.panel(id)?.view().downcast::<T>().ok()
}

/// The id of a center panel of type `T` matching `pred`.
pub(crate) fn find_panel<T: 'static>(
    workspace: &Workspace,
    cx: &App,
    pred: impl Fn(&T) -> bool,
) -> Option<PanelId> {
    let area = workspace.dock_area.read(cx);
    let tree = area.layout(DockPlacement::Center)?;
    tree.panels().find(|id| {
        area.panel(*id)
            .and_then(|p| p.view().downcast::<T>().ok())
            .is_some_and(|p| pred(p.read(cx)))
    })
}

impl BasePanel for DiffPanel {
    fn panel_name(&self) -> &'static str {
        DIFF_PANEL_NAME
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        let (commit, relative) = match &self.source {
            DiffSource::Commit { id, relative } => (Some(id.clone()), Some(relative.clone())),
            _ => (None, None),
        };
        let state = DiffTabState {
            path: self.path.clone(),
            split: self.is_split(),
            commit,
            relative,
        };
        PanelState {
            panel_name: DIFF_PANEL_NAME.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(serde_json::to_value(state).unwrap_or_default()),
        }
    }
}

impl Panel for DiffPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title_text())
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Diff).small().text_color(muted))
            .child(self.title_text())
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for DiffPanel {}

impl Focusable for DiffPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DiffPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, success, danger, border) = (
            theme.muted_foreground,
            theme.success,
            theme.danger,
            theme.border,
        );
        let relative = match &self.source {
            DiffSource::Commit { relative, .. } => relative.clone(),
            _ => relative_path(&self.services, &self.path)
                .unwrap_or_else(|| self.path.to_string_lossy().into_owned()),
        };
        let revision = match &self.source {
            DiffSource::Commit { id, .. } => Some(short_id(id).to_string()),
            DiffSource::Texts { label, .. } | DiffSource::Patch { label, .. } => {
                Some(label.clone())
            }
            _ => None,
        };
        let split = self.is_split();
        let loaded = matches!(self.content, Content::Loaded { .. });
        // A patch may hold several files: show their headers.
        let file_headers = matches!(self.source, DiffSource::Patch { .. });

        let header = h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(border)
            .text_sm()
            .child(
                Icon::from(FerroIcon::for_file(&relative))
                    .small()
                    .text_color(muted),
            )
            .child(div().truncate().child(relative))
            .children(revision.map(|r| div().text_xs().text_color(muted).child(r)))
            .children(self.stats().map(|(a, d)| {
                h_flex()
                    .gap_1()
                    .text_xs()
                    .child(div().text_color(success).child(format!("+{a}")))
                    .child(div().text_color(danger).child(format!("−{d}")))
            }))
            .child(div().flex_1())
            .child(
                components::icon_button(
                    "vcs-diff-prev",
                    FerroIcon::ArrowUp,
                    tr("vcs-diff-previous-change"),
                )
                .disabled(!loaded)
                .on_click(cx.listener(|this, _, _, cx| this.next_change(false, cx))),
            )
            .child(
                components::icon_button(
                    "vcs-diff-next",
                    FerroIcon::ArrowDown,
                    tr("vcs-diff-next-change"),
                )
                .disabled(!loaded)
                .on_click(cx.listener(|this, _, _, cx| this.next_change(true, cx))),
            )
            .child(
                ButtonGroup::new("vcs-diff-mode")
                    .small()
                    .child(
                        Button::new("vcs-diff-split")
                            .label(tr("vcs-diff-side-by-side"))
                            .selected(split),
                    )
                    .child(
                        Button::new("vcs-diff-unified")
                            .label(tr("vcs-diff-unified"))
                            .selected(!split),
                    )
                    .on_click(cx.listener(|this, selected: &Vec<usize>, _, cx| {
                        if let Some(&ix) = selected.first() {
                            this.set_split(ix == 0, cx);
                        }
                    })),
            );

        let body = match &self.content {
            Content::Loading => h_flex()
                .flex_1()
                .justify_center()
                .gap_2()
                .text_color(muted)
                .child(Spinner::new().small())
                .child(tr("vcs-diff-loading"))
                .into_any_element(),
            Content::Failed(err) => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Error,
                    tr("vcs-diff-failed"),
                    Some(err.clone()),
                    cx,
                ))
                .into_any_element(),
            Content::Unchanged => div()
                .flex_1()
                .child(components::empty_state(
                    FerroIcon::Ok,
                    tr("vcs-diff-no-changes"),
                    None,
                    cx,
                ))
                .into_any_element(),
            Content::Loaded { state, .. } => div()
                .flex_1()
                .min_h_0()
                .child(Diff::new(state).header_visible(file_headers).size_full())
                .into_any_element(),
        };

        v_flex()
            .id("vcs-diff-panel")
            .key_context("DiffPanel")
            .track_focus(&self.focus_handle)
            .aria_label(tr("vcs-diff"))
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .bg(cx.theme().background)
            .child(header)
            .child(body)
    }
}
