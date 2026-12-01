//! The Markdown preview (Stage 12): a tab beside the editor that renders
//! the file as it is being typed.
//!
//! The text comes from the file's open editor (unsaved edits included) or,
//! when none is open, from disk. The preview follows the editor's changes
//! after `[markdown] update_delay_ms`. Links to other files of the project
//! open them in the editor (`file.md#heading` too); web links open in the
//! browser; images resolve relative to the Markdown file. Code blocks are
//! highlighted with the languages FerroIDE knows. Mermaid diagrams (P2)
//! are shown as their source.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use ferro_services::{ProjectEvent, Services};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window,
    component::{
        ActiveTheme as _, Icon, Sizable as _,
        dock::{
            BasePanel, DockPlacement, InsertTarget, Panel, PanelControl, PanelEvent, PanelInfo,
            PanelState, panel_handle, register_panel,
        },
        h_flex,
        text::TextView,
        v_flex,
    },
    div, px,
};
use serde::{Deserialize, Serialize};

use crate::{
    app_state::AppState,
    editor::{EditorEvent, EditorPanel, open_editors_for, open_text},
    requests::OpenLocation,
    workspace::Workspace,
};

pub const MARKDOWN_PREVIEW_PANEL: &str = "ferro.markdown-preview";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PreviewState {
    path: PathBuf,
}

/// Whether `path` is a Markdown file.
pub fn is_markdown(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("md" | "markdown" | "mdown" | "mkd" | "mdx")
    )
}

pub struct MarkdownPreview {
    path: PathBuf,
    services: Services,
    text: SharedString,
    /// The editor whose changes the preview follows.
    editor: Option<WeakEntity<EditorPanel>>,
    editor_subscription: Option<Subscription>,
    update_task: Task<()>,
    focus_handle: FocusHandle,
    /// Times the text was rendered (tests read it).
    pub(crate) updates: usize,
}

impl MarkdownPreview {
    pub fn open(path: PathBuf, services: Services, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| {
            let events = services.project.subscribe();
            let watched = path.clone();
            cx.spawn(async move |this, cx| {
                while let Ok(event) = events.recv().await {
                    if let ProjectEvent::Changed(p) = &event
                        && *p == watched
                    {
                        let alive = this.update(cx, |this: &mut Self, cx| this.schedule_update(cx));
                        if alive.is_err() {
                            break;
                        }
                    }
                }
            })
            .detach();
            let mut this = Self {
                path,
                services,
                text: SharedString::default(),
                editor: None,
                editor_subscription: None,
                update_task: Task::ready(()),
                focus_handle: cx.focus_handle(),
                updates: 0,
            };
            this.update_now(cx);
            this
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Follow the open editor of the file, if one is open and not followed
    /// yet (after a restored layout, the editor may open later).
    fn follow_editor(&mut self, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.upgrade().is_some()) {
            return;
        }
        let Some(editor) = open_editors_for(&self.path, cx).into_iter().next() else {
            self.editor = None;
            self.editor_subscription = None;
            return;
        };
        self.editor = Some(editor.downgrade());
        self.editor_subscription = Some(cx.subscribe(
            &editor,
            |this, _, event: &EditorEvent, cx| match event {
                EditorEvent::CursorMoved | EditorEvent::Reloaded | EditorEvent::Saved => {
                    this.schedule_update(cx)
                }
                _ => {}
            },
        ));
    }

    fn schedule_update(&mut self, cx: &mut Context<Self>) {
        let delay = Duration::from_millis(AppState::settings(cx).markdown.update_delay_ms);
        self.update_task = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = this.update(cx, |this, cx| this.update_now(cx));
        });
    }

    /// Take the text from the editor, or read it from disk.
    pub fn update_now(&mut self, cx: &mut Context<Self>) {
        self.follow_editor(cx);
        if let Some(text) = open_text(&self.path, cx) {
            self.set_text(text, cx);
            return;
        }
        let read = self.services.project.read_file(&self.path);
        self.update_task = cx.spawn(async move |this, cx| {
            let text = read.await;
            let _ = this.update(cx, |this, cx| match text {
                Ok(text) => this.set_text(text, cx),
                Err(err) => this.set_text(format!("> {err:#}"), cx),
            });
        });
    }

    fn set_text(&mut self, text: String, cx: &mut Context<Self>) {
        if *self.text != text {
            self.text = text.into();
            self.updates += 1;
            cx.notify();
        }
    }

    fn title_text(&self) -> SharedString {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        tr_args("tools-markdown-preview-title", &[("file", name.into())])
    }
}

/// What a link in the preview points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A web (or mail) address, for the browser.
    External(String),
    /// A file, with the heading after `#` if any.
    File(PathBuf, Option<String>),
    /// A heading of the same file.
    Anchor(String),
}

/// Resolve a link of the Markdown file at `file`.
pub fn link_target(file: &Path, href: &str) -> LinkTarget {
    let href = href.trim();
    if href.contains("://") || href.starts_with("mailto:") {
        return LinkTarget::External(href.to_string());
    }
    if let Some(anchor) = href.strip_prefix('#') {
        return LinkTarget::Anchor(anchor.to_string());
    }
    let (path, anchor) = match href.split_once('#') {
        Some((p, a)) => (p, Some(a.to_string())),
        None => (href, None),
    };
    let decoded = path.replace("%20", " ");
    let base = file.parent().unwrap_or(Path::new("."));
    LinkTarget::File(normalize(&base.join(decoded)), anchor)
}

/// `a/./b/../c` → `a/c`, without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The 0-based line of a heading whose slug (GitHub's) is `anchor`.
pub fn heading_line(text: &str, anchor: &str) -> Option<u32> {
    let slug = |heading: &str| -> String {
        heading
            .trim()
            .to_lowercase()
            .chars()
            .filter_map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    Some(c)
                } else if c == ' ' {
                    Some('-')
                } else {
                    None
                }
            })
            .collect()
    };
    let wanted = anchor.to_lowercase();
    text.lines().enumerate().find_map(|(ix, line)| {
        let heading = line.trim_start().strip_prefix('#')?;
        let heading = heading.trim_start_matches('#');
        (slug(heading) == wanted).then_some(ix as u32)
    })
}

fn image_source(file: &Path, uri: &str) -> gpui_kit::ImageSource {
    if uri.contains("://") || uri.starts_with("data:") {
        return gpui_kit::ImageSource::from(SharedString::from(uri.to_string()));
    }
    let base = file.parent().unwrap_or(Path::new("."));
    gpui_kit::ImageSource::from(normalize(&base.join(uri.replace("%20", " "))))
}

impl BasePanel for MarkdownPreview {
    fn panel_name(&self) -> &'static str {
        MARKDOWN_PREVIEW_PANEL
    }

    fn closable(&self, _: &App) -> bool {
        true
    }

    fn zoomable(&self, _: &App) -> bool {
        true
    }

    fn dump(&self, _: &App) -> PanelState {
        PanelState {
            panel_name: MARKDOWN_PREVIEW_PANEL.to_string(),
            children: Vec::new(),
            info: PanelInfo::panel(
                serde_json::to_value(PreviewState {
                    path: self.path.clone(),
                })
                .unwrap_or_default(),
            ),
        }
    }
}

impl Panel for MarkdownPreview {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some(self.title_text())
    }

    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .gap_1()
            .child(Icon::from(FerroIcon::Preview).small().text_color(muted))
            .child(self.title_text())
    }

    fn zoom_control(&self, _: &App) -> Option<PanelControl> {
        Some(PanelControl::Menu)
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<PanelEvent> for MarkdownPreview {}

impl Focusable for MarkdownPreview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MarkdownPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // An editor opened after the preview (a restored layout) is
        // followed from its first frame on.
        if self.editor.as_ref().is_none_or(|e| e.upgrade().is_none()) {
            self.follow_editor(cx);
            if self.editor.is_some() {
                self.schedule_update(cx);
            }
        }
        let file = self.path.clone();
        let link_file = self.path.clone();
        let theme = cx.theme();
        let body = if self.text.trim().is_empty() {
            div()
                .p_4()
                .text_color(theme.muted_foreground)
                .child(tr("tools-markdown-empty"))
                .into_any_element()
        } else {
            TextView::markdown(
                SharedString::from(format!("markdown-preview-{}", self.path.display())),
                self.text.clone(),
            )
            .selectable(true)
            .image_source(move |uri| image_source(&file, uri))
            .on_link_click(
                move |href, _, window, cx| match link_target(&link_file, href) {
                    LinkTarget::External(url) => cx.open_url(&url),
                    LinkTarget::Anchor(_) => {}
                    LinkTarget::File(path, anchor) => {
                        let position = anchor.and_then(|a| {
                            let text = open_text(&path, cx)
                                .or_else(|| std::fs::read_to_string(&path).ok())?;
                            heading_line(&text, &a)
                        });
                        let mut location = OpenLocation::file(path);
                        location.position =
                            position.map(|line| ferro_services::TextPos::new(line, 0));
                        window.dispatch_action(Box::new(location), cx);
                    }
                },
            )
            .into_any_element()
        };
        v_flex()
            .id("markdown-preview")
            .track_focus(&self.focus_handle)
            .aria_label(self.title_text())
            .size_full()
            .bg(theme.background)
            .child(
                div()
                    .id("markdown-preview-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().max_w(px(860.)).px_6().py_4().child(body)),
            )
    }
}

pub(crate) fn register(cx: &mut App, services_for: fn(EntityId, &App) -> Services) {
    register_panel(cx, MARKDOWN_PREVIEW_PANEL, move |ctx, _, cx| {
        let services = services_for(ctx.dock_area().entity_id(), cx);
        let path = match ctx.info() {
            PanelInfo::Panel(value) => serde_json::from_value::<PreviewState>(value.clone())
                .ok()
                .map(|s| s.path),
            _ => None,
        }
        .unwrap_or_else(|| {
            services
                .project
                .roots()
                .first()
                .map(|r| r.join("README.md"))
                .unwrap_or_default()
        });
        panel_handle(MarkdownPreview::open(path, services, cx))
    });
}

impl Workspace {
    /// The open preview of `path`, if any.
    pub fn markdown_preview(&self, path: &Path, cx: &App) -> Option<Entity<MarkdownPreview>> {
        crate::vcs::diff_view::find_panel_entity::<MarkdownPreview>(self, cx, |p| p.path() == path)
    }

    /// Show the active Markdown file's preview beside it, or close it.
    pub fn toggle_markdown_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor_entity() else {
            self.notify_info("tools-markdown-not-markdown", window, cx);
            return;
        };
        let path = editor.read(cx).path().to_path_buf();
        if !is_markdown(&path) && editor.read(cx).language().as_ref() != "markdown" {
            self.notify_info("tools-markdown-not-markdown", window, cx);
            return;
        }
        if let Some(preview) = self.markdown_preview(&path, cx) {
            self.dock_area
                .update(cx, |area, cx| area.remove_panel(preview, window, cx));
            return;
        }
        self.open_markdown_preview(path, &editor, window, cx);
    }

    /// Open the preview of `path` to the right of `editor`'s tab group.
    pub(crate) fn open_markdown_preview(
        &mut self,
        path: PathBuf,
        editor: &Entity<EditorPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<MarkdownPreview> {
        if let Some(existing) = self.markdown_preview(&path, cx) {
            return existing;
        }
        let preview = MarkdownPreview::open(path, self.services.clone(), cx);
        let group = self
            .dock_area
            .read(cx)
            .layout(DockPlacement::Center)
            .and_then(|tree| {
                tree.find_panel_node(gpui_kit::component::dock::PanelId::from(editor.entity_id()))
            });
        let id = gpui_kit::component::dock::PanelId::from(preview.entity_id());
        self.dock_area.update(cx, |area, cx| {
            area.add_panel_view(
                panel_handle(preview.clone()),
                DockPlacement::Center,
                None,
                window,
                cx,
            );
            if let Some(node) = group {
                area.move_panel(
                    id,
                    InsertTarget::Split {
                        node,
                        placement: gpui_kit::component::Placement::Right,
                        size: None,
                    },
                    window,
                    cx,
                );
            }
        });
        // The editor keeps focus: the preview is beside it, not instead.
        editor.focus_handle(cx).focus(window, cx);
        preview
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_resolve_against_the_file() {
        let file = Path::new("/p/docs/guide.md");
        assert_eq!(
            link_target(file, "https://example.com/x"),
            LinkTarget::External("https://example.com/x".into())
        );
        assert_eq!(
            link_target(file, "#setup"),
            LinkTarget::Anchor("setup".into())
        );
        assert_eq!(
            link_target(file, "../README.md#build%20it"),
            LinkTarget::File(PathBuf::from("/p/README.md"), Some("build%20it".into()))
        );
        assert_eq!(
            link_target(file, "./img/my%20pic.png"),
            LinkTarget::File(PathBuf::from("/p/docs/img/my pic.png"), None)
        );
    }

    #[test]
    fn headings_by_slug() {
        let text = "# Title\n\nintro\n\n## Build & Run it\n### Next";
        assert_eq!(heading_line(text, "title"), Some(0));
        assert_eq!(heading_line(text, "build--run-it"), Some(4));
        assert_eq!(heading_line(text, "next"), Some(5));
        assert_eq!(heading_line(text, "missing"), None);
    }

    #[test]
    fn markdown_files() {
        assert!(is_markdown(Path::new("a/README.md")));
        assert!(is_markdown(Path::new("x.MARKDOWN")));
        assert!(!is_markdown(Path::new("x.txt")));
    }
}
