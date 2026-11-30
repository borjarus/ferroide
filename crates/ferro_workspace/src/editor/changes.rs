//! VCS change markers of an editor tab (Stage 9): clickable markers in the
//! glyph margin that open a popup — Rollback (revert the hunk as one
//! undoable edit), Show Diff, Copy the old text — plus Next / Previous
//! Change and Rollback Lines (revert the hunk at the caret).
//!
//! GPUI Kit's gutter decorations cannot take clicks, so the glyph margin
//! (FerroIDE's own element, left of the text) draws a thin clickable copy
//! of each marker along its right edge.

use std::{ops::Range, path::Path};

use ferro_services::{LineChange, LineChangeKind, TextPos};
use ferro_ui::{FerroIcon, tr, tr_args};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, anchored,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        h_flex, v_flex,
    },
    deferred, div, px,
};

use super::EditorPanel;
use crate::requests::OpenDiff;

/// Every open editor tab, so other views can read an unsaved text or
/// reload a file they changed (Commit's partial commits, Rollback).
#[derive(Default)]
struct OpenEditors(Vec<WeakEntity<EditorPanel>>);
impl Global for OpenEditors {}

pub(super) fn register(editor: &Entity<EditorPanel>, cx: &mut App) {
    let open = &mut cx.default_global::<OpenEditors>().0;
    open.retain(|e| e.upgrade().is_some());
    open.push(editor.downgrade());
}

/// The open editor tabs showing `path`.
pub fn open_editors_for(path: &Path, cx: &App) -> Vec<Entity<EditorPanel>> {
    cx.try_global::<OpenEditors>()
        .map(|open| {
            open.0
                .iter()
                .filter_map(WeakEntity::upgrade)
                .filter(|e| e.read(cx).path() == path)
                .collect()
        })
        .unwrap_or_default()
}

/// The text of `path` as an open editor shows it (unsaved edits included).
pub fn open_text(path: &Path, cx: &App) -> Option<String> {
    open_editors_for(path, cx)
        .into_iter()
        .find_map(|e| e.read(cx).text(cx))
}

/// Reload the open editors of `paths` from disk, dropping unsaved edits
/// (after Rollback, Shelve or Stash changed the files).
pub fn reload_open_editors(paths: &[std::path::PathBuf], window: &mut Window, cx: &mut App) {
    for path in paths {
        for editor in open_editors_for(path, cx) {
            editor.update(cx, |e, cx| e.reload(window, cx));
        }
    }
}

/// Reload every open editor (after a stash, checkout, pull, …).
pub fn reload_all_open_editors(window: &mut Window, cx: &mut App) {
    let editors: Vec<Entity<EditorPanel>> = cx
        .try_global::<OpenEditors>()
        .map(|open| open.0.iter().filter_map(WeakEntity::upgrade).collect())
        .unwrap_or_default();
    for editor in editors {
        if !editor.read(cx).is_dirty() {
            editor.update(cx, |e, cx| e.reload(window, cx));
        }
    }
}

/// The change whose marker covers `line`: a changed line, or for a
/// deletion the line just below or above the marker.
pub fn change_at_line(changes: &[LineChange], line: u32) -> Option<usize> {
    changes
        .iter()
        .position(|c| c.lines.contains(&line))
        .or_else(|| {
            changes.iter().position(|c| {
                c.kind == LineChangeKind::Deleted
                    && (c.lines.start == line || c.lines.start == line + 1)
            })
        })
}

/// The first line of the next (or previous) change after `line`, wrapping
/// around the file like IntelliJ.
pub fn next_change(changes: &[LineChange], line: u32, forward: bool) -> Option<u32> {
    let mut starts: Vec<u32> = changes.iter().map(|c| c.lines.start).collect();
    starts.sort_unstable();
    starts.dedup();
    if forward {
        starts
            .iter()
            .copied()
            .find(|&s| s > line)
            .or(starts.first().copied())
    } else {
        // Inside a change, Previous goes to the change before it.
        let current = changes
            .iter()
            .find(|c| c.lines.contains(&line))
            .map_or(line, |c| c.lines.start);
        starts
            .iter()
            .rev()
            .copied()
            .find(|&s| s < current)
            .or(starts.last().copied())
    }
}

fn line_offsets(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

fn byte_of_line(starts: &[usize], text: &str, line: u32) -> usize {
    starts.get(line as usize).copied().unwrap_or(text.len())
}

/// The base (`HEAD`) lines a change replaced, newlines included.
pub fn old_text(base: &str, change: &LineChange) -> String {
    base.split_inclusive('\n')
        .skip(change.old_lines.start as usize)
        .take(change.old_lines.len())
        .collect()
}

/// The edit that reverts `change`: the byte range of `current` to replace
/// and the base text to put there.
pub fn revert_edit(current: &str, base: &str, change: &LineChange) -> (Range<usize>, String) {
    let starts = line_offsets(current);
    let start = byte_of_line(&starts, current, change.lines.start);
    let end = byte_of_line(&starts, current, change.lines.end).max(start);
    let mut old = old_text(base, change);
    // Lines put back at the very end of a text without a final newline.
    if end == current.len() && !current.is_empty() && !current.ends_with('\n') && start == end {
        old = format!("\n{}", old.strip_suffix('\n').unwrap_or(&old));
    }
    (start..end, old)
}

impl EditorPanel {
    /// The line whose change popup is open.
    pub fn change_popup(&self) -> Option<u32> {
        self.change_popup
    }

    /// Open the popup of the change at `line` (a click on its marker).
    pub fn show_change_popup(&mut self, line: u32, cx: &mut Context<Self>) {
        if change_at_line(&self.analysis.line_changes, line).is_some() {
            self.change_popup = Some(line);
            cx.notify();
        }
    }

    pub fn close_change_popup(&mut self, cx: &mut Context<Self>) {
        if self.change_popup.take().is_some() {
            cx.notify();
        }
    }

    /// Move the caret to the next or previous change (wrapping).
    pub fn go_to_change(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.caret(cx).map_or(0, |c| c.line);
        if let Some(target) = next_change(&self.analysis.line_changes, line, forward) {
            self.go_to(TextPos::new(target, 0), window, cx);
        }
    }

    /// Recompute only the change markers (the repository or a file
    /// changed; the rest of the analysis is still current).
    pub fn refresh_vcs(&mut self, cx: &mut Context<Self>) {
        if self.disk.is_large() {
            return;
        }
        let Some(snapshot) = self.state().map(|s| s.read(cx).text().clone()) else {
            return;
        };
        let (path, vcs) = (self.path.clone(), self.services.vcs.clone());
        self.vcs_task = cx.spawn(async move |this, cx| {
            let (changes, gutter) = cx
                .background_spawn(async move {
                    let text = snapshot.to_string();
                    let changes = vcs.line_changes(&path, &text);
                    let gutter = super::model::gutter_ranges(&changes, &text);
                    (changes, gutter)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.analysis.line_changes = changes;
                this.analysis.gutter = gutter;
                this.update_gutter(cx);
                cx.notify();
            });
        });
    }

    /// Revert the change at the caret (Rollback Lines).
    pub fn revert_change_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(caret) = self.caret(cx) {
            self.revert_change_at(caret.line, window, cx);
        }
    }

    /// Put the `HEAD` lines of the change at `line` back, as one undoable
    /// edit.
    pub fn revert_change_at(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.state().is_none() || self.disk.is_read_only() {
            return;
        }
        let base = self.services.vcs.base_text(&self.path);
        self.vcs_task = cx.spawn_in(window, async move |this, cx| {
            let Ok(base) = base.await else { return };
            let base = base.unwrap_or_default();
            let _ = this.update_in(cx, |this, window, cx| {
                this.apply_revert(line, &base, window, cx)
            });
        });
    }

    fn apply_revert(&mut self, line: u32, base: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.state().cloned() else {
            return;
        };
        let text = state.read(cx).value().to_string();
        // The text may have changed since the marker was drawn.
        let changes = self.services.vcs.line_changes(&self.path, &text);
        let Some(ix) = change_at_line(&changes, line) else {
            return;
        };
        let (range, new) = revert_edit(&text, base, &changes[ix]);
        state.update(cx, |state, cx| {
            state.set_selected_range(range.clone(), cx);
            state.replace(new, window, cx);
            state.set_selected_range(range.start..range.start, cx);
        });
        self.change_popup = None;
        cx.notify();
    }

    /// Copy the `HEAD` lines of the change at `line` to the clipboard.
    pub fn copy_change_old_text(&mut self, line: u32, cx: &mut Context<Self>) {
        let Some(change) = change_at_line(&self.analysis.line_changes, line)
            .map(|ix| self.analysis.line_changes[ix].clone())
        else {
            return;
        };
        let base = self.services.vcs.base_text(&self.path);
        self.vcs_task = cx.spawn(async move |this, cx| {
            let Ok(base) = base.await else { return };
            let text = old_text(&base.unwrap_or_default(), &change);
            let _ = this.update(cx, |this, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                this.close_change_popup(cx);
            });
        });
    }

    /// The clickable markers along the glyph margin's right edge, and the
    /// popup of the marker clicked.
    pub(super) fn render_change_markers(
        &self,
        visible: &Range<usize>,
        row_top: &dyn Fn(u32) -> Pixels,
        line_height: f32,
        margin_width: f32,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let settings = crate::app_state::AppState::editor_settings(&self.path, cx);
        if !settings.vcs_markers {
            return Vec::new();
        }
        let theme = cx.theme();
        let (added, modified, deleted) = (theme.success, theme.info, theme.danger);
        let (first, last) = (visible.start as u32, visible.end as u32);
        let mut out = Vec::new();
        for (ix, change) in self.analysis.line_changes.iter().enumerate() {
            let (start, end) = (change.lines.start, change.lines.end.max(change.lines.start));
            if end < first || start > last {
                continue;
            }
            let color = match change.kind {
                LineChangeKind::Added => added,
                LineChangeKind::Modified => modified,
                LineChangeKind::Deleted => deleted,
            };
            let (top, height) = if change.kind == LineChangeKind::Deleted {
                (row_top(start) - px(3.), px(6.))
            } else {
                (row_top(start), px(line_height * (end - start) as f32))
            };
            let line = start;
            out.push(
                div()
                    .id(("vcs-change-marker", ix))
                    .absolute()
                    .top(top)
                    .right_0()
                    .w(px(5.))
                    .h(height)
                    .cursor_pointer()
                    .occlude()
                    .bg(color.opacity(0.55))
                    .hover(|el| el.bg(color))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.change_popup == Some(line) {
                            this.close_change_popup(cx)
                        } else {
                            this.show_change_popup(line, cx)
                        }
                    }))
                    .into_any_element(),
            );
        }
        if let Some(line) = self.change_popup
            && let Some(ix) = change_at_line(&self.analysis.line_changes, line)
        {
            let change = &self.analysis.line_changes[ix];
            let below = change.lines.end.max(change.lines.start + 1);
            out.push(
                div()
                    .absolute()
                    .top(row_top(below))
                    .left(px(margin_width - 4.))
                    .child(
                        deferred(
                            anchored()
                                .snap_to_window()
                                .child(self.render_change_popup(line, change, cx)),
                        )
                        .with_priority(1),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn render_change_popup(
        &self,
        line: u32,
        change: &LineChange,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let (border, bg, muted) = (theme.border, theme.popover, theme.muted_foreground);
        let title = match change.kind {
            LineChangeKind::Deleted => tr_args(
                "vcs-change-deleted",
                &[("count", change.old_lines.len().into())],
            ),
            LineChangeKind::Added => tr_args(
                "vcs-change-added",
                &[
                    ("start", (change.lines.start + 1).into()),
                    ("end", change.lines.end.into()),
                ],
            ),
            LineChangeKind::Modified => tr_args(
                "vcs-change-modified",
                &[
                    ("start", (change.lines.start + 1).into()),
                    ("end", change.lines.end.into()),
                ],
            ),
        };
        let path = self.path.clone();
        v_flex()
            .id("vcs-change-popup")
            .occlude()
            .p_1()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(bg)
            .shadow_md()
            .text_xs()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_change_popup(cx)))
            .child(div().px_1().text_color(muted).child(title))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new("vcs-change-rollback")
                            .xsmall()
                            .ghost()
                            .icon(Icon::from(FerroIcon::Undo))
                            .label(tr("vcs-rollback"))
                            .tooltip(crate::chrome::with_shortcut(
                                tr("action-revert-hunk"),
                                "ferro::RevertHunk",
                                cx,
                            ))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.revert_change_at(line, window, cx)
                            })),
                    )
                    .child(
                        Button::new("vcs-change-diff")
                            .xsmall()
                            .ghost()
                            .icon(Icon::from(FerroIcon::Diff))
                            .label(tr("vcs-show-diff"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_change_popup(cx);
                                window
                                    .dispatch_action(Box::new(OpenDiff { path: path.clone() }), cx);
                            })),
                    )
                    .child(
                        Button::new("vcs-change-copy")
                            .xsmall()
                            .ghost()
                            .icon(Icon::from(FerroIcon::Copy))
                            .label(tr("vcs-change-copy"))
                            .disabled(change.old_lines.is_empty())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_change_old_text(line, cx)
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(lines: Range<u32>, old_lines: Range<u32>) -> LineChange {
        let kind = match (lines.is_empty(), old_lines.is_empty()) {
            (true, _) => LineChangeKind::Deleted,
            (false, true) => LineChangeKind::Added,
            _ => LineChangeKind::Modified,
        };
        LineChange {
            lines,
            kind,
            old_lines,
        }
    }

    fn apply(text: &str, (range, new): (Range<usize>, String)) -> String {
        let mut out = text.to_string();
        out.replace_range(range, &new);
        out
    }

    #[test]
    fn reverting_puts_the_base_lines_back() {
        let base = "a\nb\nc\nd\ne\n";
        let current = "a\nB\nc\nnew\nd\n";
        // b → B, `new` added after c, e deleted at the end.
        let modified = change(1..2, 1..2);
        let added = change(3..4, 3..3);
        let deleted = change(5..5, 4..5);
        assert_eq!(
            apply(current, revert_edit(current, base, &modified)),
            "a\nb\nc\nnew\nd\n"
        );
        assert_eq!(
            apply(current, revert_edit(current, base, &added)),
            "a\nB\nc\nd\n"
        );
        assert_eq!(
            apply(current, revert_edit(current, base, &deleted)),
            "a\nB\nc\nnew\nd\ne\n"
        );
        assert_eq!(old_text(base, &deleted), "e\n");
        assert_eq!(old_text(base, &added), "");
        // No final newline.
        assert_eq!(
            apply(
                "a\nb",
                revert_edit("a\nb", "a\nb\nc\n", &change(2..2, 2..3))
            ),
            "a\nb\nc"
        );
    }

    #[test]
    fn changes_are_found_and_walked_with_wrapping() {
        let changes = vec![
            change(2..4, 2..3),
            change(8..8, 7..8),
            change(12..13, 11..11),
        ];
        assert_eq!(change_at_line(&changes, 3), Some(0));
        assert_eq!(change_at_line(&changes, 8), Some(1));
        assert_eq!(change_at_line(&changes, 7), Some(1));
        assert_eq!(change_at_line(&changes, 5), None);
        assert_eq!(next_change(&changes, 0, true), Some(2));
        assert_eq!(next_change(&changes, 2, true), Some(8));
        assert_eq!(next_change(&changes, 12, true), Some(2));
        assert_eq!(next_change(&changes, 9, false), Some(8));
        assert_eq!(next_change(&changes, 3, false), Some(12));
        assert_eq!(next_change(&[], 3, false), None);
    }
}
