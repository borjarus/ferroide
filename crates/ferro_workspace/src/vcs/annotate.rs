//! Annotate (git blame) in the editor, as IntelliJ shows it: a column left
//! of the glyph margin with the commit, author and date of every line,
//! runs of lines from the same commit grouped, colored by age; and the
//! "inline blame" of the caret line after its end (author, relative time,
//! subject), as GitLens does.
//!
//! The editor draws both through two hooks in its view
//! ([`blame_column`], [`inline_blame`]); the data lives in a global
//! ([`AnnotateState`]) keyed by path, loaded lazily from
//! `VcsService::blame` and reloaded when the file is saved, when the line
//! count changes and when the repository changes ([`VcsGeneration`]).
//!
//! Clicking an annotation selects the commit in the Git log; a double
//! click opens the change that commit made to the file.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use ferro_services::{BlameLine, Services};
use ferro_ui::{tr, tr_args};
use gpui_kit::{
    AnyElement, App, Entity, Global, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _, Styled as _,
    component::{
        ActiveTheme as _,
        input::{EditorState, RopeExt as _},
        tooltip::Tooltip,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::{
    editor::model::LineHint,
    vcs::{VcsGeneration, date, diff_view::OpenCommitDiff, git_log::ShowCommitInLog, now},
};

/// Width of the annotation column.
pub const COLUMN_WIDTH: f32 = 200.0;

/// Blame of one file.
#[derive(Default)]
struct BlameEntry {
    lines: Arc<Vec<BlameLine>>,
    /// The line count of the text the blame was computed for.
    line_count: usize,
    /// The repository generation it was computed in.
    generation: u64,
    loading: bool,
    failed: Option<SharedString>,
    /// Oldest and newest commit time, for the age colors.
    span: (i64, i64),
}

/// What Annotate shows, per file.
#[derive(Default)]
pub struct AnnotateState {
    /// Files with the annotation column shown.
    annotated: HashSet<PathBuf>,
    /// Inline blame of the caret line, in every editor.
    inline: bool,
    files: HashMap<PathBuf, BlameEntry>,
}

impl Global for AnnotateState {}

fn generation(cx: &App) -> u64 {
    cx.try_global::<VcsGeneration>().map_or(0, |g| g.0)
}

/// Whether the annotation column is shown for `path`.
pub fn is_annotated(path: &Path, cx: &App) -> bool {
    cx.try_global::<AnnotateState>()
        .is_some_and(|s| s.annotated.contains(path))
}

/// Whether inline blame is on.
pub fn inline_enabled(cx: &App) -> bool {
    cx.try_global::<AnnotateState>().is_some_and(|s| s.inline)
}

/// The blame of `path`, once loaded: one entry per line.
pub fn blame_lines(path: &Path, cx: &App) -> Option<Arc<Vec<BlameLine>>> {
    let entry = cx.try_global::<AnnotateState>()?.files.get(path)?;
    (!entry.loading || !entry.lines.is_empty()).then(|| entry.lines.clone())
}

/// Why the blame of `path` could not be computed.
pub fn blame_error(path: &Path, cx: &App) -> Option<SharedString> {
    cx.try_global::<AnnotateState>()?
        .files
        .get(path)?
        .failed
        .clone()
}

/// Show or hide the annotation column of `path` (Annotate with Git Blame).
pub fn toggle_annotate(path: &Path, text: &str, services: &Services, cx: &mut App) -> bool {
    let state = cx.default_global::<AnnotateState>();
    let shown = if state.annotated.remove(path) {
        false
    } else {
        state.annotated.insert(path.to_path_buf());
        true
    };
    if shown {
        load(path, text, services, cx);
    } else if !inline_enabled(cx) {
        cx.default_global::<AnnotateState>().files.remove(path);
    }
    cx.refresh_windows();
    shown
}

/// Turn inline blame of the caret line on or off.
pub fn set_inline_blame(on: bool, cx: &mut App) {
    let state = cx.default_global::<AnnotateState>();
    state.inline = on;
    if !on {
        let annotated = state.annotated.clone();
        state.files.retain(|p, _| annotated.contains(p));
    }
    cx.refresh_windows();
}

/// A file was saved: refresh its blame if it is shown.
pub fn file_saved(path: &Path, text: &str, services: &Services, cx: &mut App) {
    if is_annotated(path, cx) || inline_enabled(cx) {
        load(path, text, services, cx);
    }
}

/// (Re)compute the blame of `path` for `text`.
pub fn load(path: &Path, text: &str, services: &Services, cx: &mut App) {
    let generation = generation(cx);
    let line_count = line_count(text);
    let entry = cx
        .default_global::<AnnotateState>()
        .files
        .entry(path.to_path_buf())
        .or_default();
    entry.loading = true;
    entry.generation = generation;
    entry.line_count = line_count;
    let task = cx
        .background_executor()
        .spawn(services.vcs.blame(path, text));
    let path = path.to_path_buf();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let state = cx.default_global::<AnnotateState>();
            let Some(entry) = state.files.get_mut(&path) else {
                return;
            };
            entry.loading = false;
            match result {
                Ok(lines) => {
                    let committed = lines.iter().filter(|l| !l.is_uncommitted());
                    let oldest = committed.clone().map(|l| l.timestamp).min().unwrap_or(0);
                    let newest = committed.map(|l| l.timestamp).max().unwrap_or(0);
                    entry.span = (oldest, newest);
                    entry.lines = Arc::new(lines);
                    entry.failed = None;
                }
                Err(err) => entry.failed = Some(err.to_string().into()),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Load the blame when it is missing or stale (another line count, an
/// older repository generation). Called while rendering.
fn ensure_loaded(path: &Path, state: &Entity<EditorState>, services: &Services, cx: &mut App) {
    let current = generation(cx);
    let lines = state.read(cx).text().lines_len();
    let stale = match cx
        .try_global::<AnnotateState>()
        .and_then(|s| s.files.get(path))
    {
        None => true,
        Some(e) => !e.loading && (e.generation != current || e.line_count != lines),
    };
    if stale {
        let text = state.read(cx).text().to_string();
        load(path, &text, services, cx);
    }
}

fn line_count(text: &str) -> usize {
    text.split('\n').count()
}

/// The age of `timestamp` within `span` as 0.0 (oldest) ..= 1.0 (newest).
pub fn recency(timestamp: i64, span: (i64, i64)) -> f32 {
    let (oldest, newest) = span;
    if newest <= oldest {
        return 1.0;
    }
    ((timestamp - oldest) as f64 / (newest - oldest) as f64).clamp(0.0, 1.0) as f32
}

/// Whether line `ix` starts a run of lines from one commit.
pub fn starts_run(lines: &[BlameLine], ix: usize) -> bool {
    ix == 0 || lines.get(ix - 1).map(|l| &l.commit) != lines.get(ix).map(|l| &l.commit)
}

/// The text of an annotation: `abc1234 Author 2026-01-02`.
pub fn annotation_text(line: &BlameLine) -> SharedString {
    if line.is_uncommitted() {
        return tr("vcs-annotate-uncommitted");
    }
    let author: String = line
        .author
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .chars()
        .take(12)
        .collect();
    format!(
        "{} {} {}",
        &line.commit[..line.commit.len().min(7)],
        author,
        date(line.timestamp)
    )
    .into()
}

/// The inline blame of a line: `Author, 3 days ago • subject`.
pub fn inline_text(line: &BlameLine, now: i64) -> SharedString {
    if line.is_uncommitted() {
        return tr("vcs-annotate-inline-uncommitted");
    }
    tr_args(
        "vcs-annotate-inline",
        &[
            ("author", line.author.clone().into()),
            (
                "time",
                crate::vcs::relative_time(line.timestamp, now)
                    .to_string()
                    .into(),
            ),
            ("subject", line.subject.clone().into()),
        ],
    )
}

fn age_color(recency: f32, cx: &App) -> Hsla {
    let theme = cx.theme();
    theme.info.opacity(0.15 + 0.75 * recency)
}

/// The annotation column, when `path` is annotated (an editor hook).
pub fn blame_column(
    path: &Path,
    services: &Services,
    state: &Entity<EditorState>,
    visible: &Range<usize>,
    row_top: impl Fn(u32) -> Pixels,
    line_height: f32,
    cx: &mut App,
) -> Option<AnyElement> {
    if !is_annotated(path, cx) {
        return None;
    }
    ensure_loaded(path, state, services, cx);
    let (lines, span) = {
        let entry = cx.try_global::<AnnotateState>()?.files.get(path)?;
        (entry.lines.clone(), entry.span)
    };
    let theme = cx.theme();
    let (muted, fg, border, hover, bg) = (
        theme.muted_foreground,
        theme.foreground,
        theme.border,
        theme.list_hover,
        theme.background,
    );
    let relative = crate::vcs::diff_view::relative_path(services, path).unwrap_or_default();
    let mut column = div()
        .id("editor-annotate")
        .relative()
        .w(px(COLUMN_WIDTH))
        .h_full()
        .flex_none()
        .overflow_hidden()
        .border_r_1()
        .border_color(border)
        .bg(bg)
        .text_xs()
        .aria_label(tr("vcs-annotate"));
    let end = visible.end.min(lines.len());
    for ix in visible.start.min(end)..end {
        let line = &lines[ix];
        let first = starts_run(&lines, ix);
        let uncommitted = line.is_uncommitted();
        let bar = if uncommitted {
            theme.warning
        } else {
            age_color(recency(line.timestamp, span), cx)
        };
        let tooltip: SharedString = if uncommitted {
            tr("vcs-annotate-uncommitted")
        } else {
            format!(
                "{} · {} · {}\n{}",
                crate::vcs::diff_view::short_id(&line.commit),
                line.author,
                date(line.timestamp),
                line.subject
            )
            .into()
        };
        let (commit, relative) = (line.commit.clone(), relative.clone());
        column = column.child(
            div()
                .id(("annotate-row", ix))
                .absolute()
                .top(row_top(ix as u32))
                .left_0()
                .w_full()
                .h(px(line_height))
                .flex()
                .items_center()
                .gap_1()
                .pr_1()
                .cursor_pointer()
                .hover(|el| el.bg(hover))
                // A run boundary: a thin line above its first row.
                .when(first && ix > 0, |el| el.border_t_1().border_color(border))
                .child(div().w(px(3.)).h_full().flex_none().bg(bar))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if uncommitted { muted } else { fg })
                        .when(uncommitted, |el| el.italic())
                        .when(first, |el| el.child(annotation_text(line))),
                )
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .when(!uncommitted, |el| {
                    el.on_click(move |event, window, cx| {
                        if event.click_count() >= 2 {
                            window.dispatch_action(
                                Box::new(OpenCommitDiff {
                                    id: commit.clone(),
                                    relative: relative.clone(),
                                }),
                                cx,
                            );
                        } else {
                            window.dispatch_action(
                                Box::new(ShowCommitInLog { id: commit.clone() }),
                                cx,
                            );
                        }
                    })
                }),
        );
    }
    Some(column.into_any_element())
}

/// The inline blame of the caret line, after its end (an editor hook).
/// `metrics` is the monospace character width and the left edge of column
/// 0; `hints` the end-of-line inlay hints, which come first.
#[allow(clippy::too_many_arguments)]
pub fn inline_blame(
    path: &Path,
    services: &Services,
    state: &Entity<EditorState>,
    metrics: Option<(Pixels, Pixels)>,
    hints: &[LineHint],
    row_top: impl Fn(u32) -> Pixels,
    scroll: Point<Pixels>,
    cx: &mut App,
) -> Option<AnyElement> {
    if !inline_enabled(cx) {
        return None;
    }
    let (char_width, text_left) = metrics?;
    ensure_loaded(path, state, services, cx);
    let (line, line_chars) = {
        let s = state.read(cx);
        let line = s.cursor_position().line as usize;
        let rope = s.text();
        if line >= rope.lines_len() {
            return None;
        }
        let text = rope.slice_line(line).to_string();
        (line, text.trim_end_matches(['\r', '\n']).chars().count())
    };
    let blame = cx
        .try_global::<AnnotateState>()?
        .files
        .get(path)?
        .lines
        .get(line)?
        .clone();
    let hint_chars = hints
        .iter()
        .find(|h| h.line as usize == line)
        .map_or(0, |h| h.label.chars().count() + 3);
    let theme = cx.theme();
    let left = text_left + char_width * ((line_chars + hint_chars) as f32 + 4.0) + scroll.x;
    Some(
        div()
            .id("editor-inline-blame")
            .absolute()
            .top(row_top(line as u32))
            .left(left)
            .text_color(theme.muted_foreground.opacity(0.8))
            .font_family(theme.mono_font_family.clone())
            .text_size(theme.mono_font_size)
            .italic()
            .whitespace_nowrap()
            .child(inline_text(&blame, now()))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(commit: &str, timestamp: i64) -> BlameLine {
        BlameLine {
            commit: commit.into(),
            author: "Ada Lovelace".into(),
            timestamp,
            subject: "Fix it".into(),
            original_line: 0,
        }
    }

    #[test]
    fn runs_and_ages() {
        let lines = vec![
            line("aaaaaaa1", 10),
            line("aaaaaaa1", 10),
            line("bbbbbbb2", 30),
        ];
        assert!(starts_run(&lines, 0));
        assert!(!starts_run(&lines, 1));
        assert!(starts_run(&lines, 2));
        assert_eq!(recency(10, (10, 30)), 0.0);
        assert_eq!(recency(30, (10, 30)), 1.0);
        assert_eq!(recency(20, (10, 10)), 1.0);
    }

    #[test]
    fn annotation_texts() {
        ferro_i18n::set_locale(ferro_i18n::Locale::En);
        let l = line("abcdef0123", 0);
        assert_eq!(annotation_text(&l), "abcdef0 Ada 1970-01-01");
        let u = line(&"0".repeat(40), 0);
        assert!(u.is_uncommitted());
        assert_eq!(annotation_text(&u), tr("vcs-annotate-uncommitted"));
        let inline = inline_text(&l, 300);
        assert!(
            inline.contains("Ada Lovelace") && inline.contains("Fix it"),
            "{inline}"
        );
    }
}
