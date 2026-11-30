//! The debugger in the editor (Stage 10): the execution point of the
//! selected frame, values of variables at the end of lines while paused
//! (IntelliJ's inline values), breakpoints that follow inserted and
//! deleted lines, and the expression under the caret or the mouse for
//! Evaluate Expression, Add to Watches and hover values.

use ferro_services::{DebugState, EvaluateContext, Services, TextPos, Variable};
use gpui_kit::{
    App, AppContext as _, Context, Task,
    component::input::{Rope, RopeExt as _},
};

use super::{EditorPanel, model::LineHint};
use crate::app_state::AppState;

/// How far above the execution point inline values are shown.
const INLINE_LINES_ABOVE: u32 = 60;
/// Values per line, and characters per value.
const INLINE_PER_LINE: usize = 4;
const INLINE_VALUE_CHARS: usize = 48;

/// The execution point as the editor shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionPoint {
    /// 0-based.
    pub line: u32,
    /// The stop itself (the innermost frame), not a frame further out.
    pub top: bool,
}

#[derive(Default)]
pub struct DebugMarks {
    pub execution: Option<ExecutionPoint>,
    pub inline_values: Vec<LineHint>,
    /// The text as of the last edit, to see which lines moved.
    snapshot: Option<Rope>,
    task: Option<Task<()>>,
}

/// The selected frame of the paused session, if it is in `path`.
pub fn execution_point(
    services: &Services,
    path: &std::path::Path,
    cx: &App,
) -> Option<(ExecutionPoint, u64, usize)> {
    let _ = cx;
    let debug = &services.debug;
    if debug.state() != DebugState::Paused {
        return None;
    }
    let (thread, frame) = debug.selected_frame()?;
    let threads = debug.threads();
    let t = threads.iter().find(|t| t.id == thread)?;
    let f = t.frames.get(frame)?;
    let frame_path = f.path.as_deref()?;
    if !super::providers::same_path(frame_path, path) {
        return None;
    }
    Some((
        ExecutionPoint {
            line: f.line,
            top: frame == 0,
        },
        thread,
        frame,
    ))
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The expression at `pos`: an identifier with the `a.b` member chain
/// leading to it (`self.config.retries` with the caret on `retries`).
pub fn expression_at(text: &str, pos: TextPos) -> Option<String> {
    let line: Vec<char> = text.lines().nth(pos.line as usize)?.chars().collect();
    let col = (pos.column as usize).min(line.len());
    let at = if col < line.len() && is_ident(line[col]) {
        col
    } else if col > 0 && is_ident(line[col - 1]) {
        col - 1
    } else {
        return None;
    };
    let mut end = at;
    while end < line.len() && is_ident(line[end]) {
        end += 1;
    }
    let mut start = at;
    loop {
        while start > 0 && is_ident(line[start - 1]) {
            start -= 1;
        }
        // Follow `.` (and `->`/`::` stay out: evaluating paths is rarely
        // meaningful) to the object the member belongs to.
        if start >= 2 && line[start - 1] == '.' && is_ident(line[start - 2]) {
            start -= 1;
            continue;
        }
        break;
    }
    let expr: String = line[start..end].iter().collect();
    let first = expr.chars().next()?;
    (!first.is_ascii_digit()).then_some(expr)
}

/// Words of `line` that are identifiers, not members (`a.b` gives `a`).
fn identifiers(line: &str) -> impl Iterator<Item = &str> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    let bytes: Vec<(usize, char)> = line.char_indices().collect();
    for (k, &(i, c)) in bytes.iter().enumerate() {
        if is_ident(c) {
            if start.is_none() {
                start = Some(k);
            }
        } else if let Some(s) = start.take() {
            words.push((s, k));
        }
        let _ = i;
    }
    if let Some(s) = start {
        words.push((s, bytes.len()));
    }
    words.into_iter().filter_map(move |(s, e)| {
        let after_dot = s > 0 && bytes[s - 1].1 == '.';
        let from = bytes[s].0;
        let to = bytes.get(e).map_or(line.len(), |b| b.0);
        let word = &line[from..to];
        (!after_dot && !word.starts_with(|c: char| c.is_ascii_digit())).then_some(word)
    })
}

/// Inline values: for each line from a little above the execution point
/// down to it, the variables it mentions with their values.
pub fn inline_values(text: &str, execution_line: u32, variables: &[Variable]) -> Vec<LineHint> {
    if variables.is_empty() {
        return Vec::new();
    }
    let first = execution_line.saturating_sub(INLINE_LINES_ABOVE);
    let mut hints = Vec::new();
    for (ix, line) in text
        .lines()
        .enumerate()
        .skip(first as usize)
        .take((execution_line - first + 1) as usize)
    {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let mut shown: Vec<&str> = Vec::new();
        let mut parts: Vec<String> = Vec::new();
        for word in identifiers(line) {
            if shown.contains(&word) || parts.len() == INLINE_PER_LINE {
                continue;
            }
            if let Some(v) = variables.iter().find(|v| v.name == word) {
                shown.push(word);
                let mut value: String = v.value.chars().take(INLINE_VALUE_CHARS).collect();
                if v.value.chars().count() > INLINE_VALUE_CHARS {
                    value.push('…');
                }
                parts.push(format!("{word} = {value}"));
            }
        }
        if !parts.is_empty() {
            hints.push(LineHint {
                line: ix as u32,
                line_len: line.chars().count() as u32,
                label: parts.join(", "),
            });
        }
    }
    hints
}

/// Where the lines of `old` and `new` start to differ and by how many
/// lines `new` is longer: breakpoints at or below the returned line of
/// `old` move by the delta. `None` when the line count did not change.
pub fn moved_lines(old: &Rope, new: &Rope) -> Option<(u32, i64)> {
    let (old_n, new_n) = (old.lines_len(), new.lines_len());
    if old_n == new_n {
        return None;
    }
    let line = |rope: &Rope, i: usize| rope.slice_line(i).to_string();
    let same = |a: usize, b: usize| {
        line(old, a).trim_end_matches(['\r', '\n']) == line(new, b).trim_end_matches(['\r', '\n'])
    };
    // The unchanged tail: lines after the edit keep their text.
    let mut suffix = 0;
    while suffix < old_n.min(new_n) && same(old_n - 1 - suffix, new_n - 1 - suffix) {
        suffix += 1;
    }
    let mut prefix = 0;
    while prefix < old_n.min(new_n) - suffix && same(prefix, prefix) {
        prefix += 1;
    }
    let from = (old_n - suffix).max(prefix);
    Some((from as u32, new_n as i64 - old_n as i64))
}

impl EditorPanel {
    /// The execution point and inline values, after the debugger stopped,
    /// moved to another frame, or ran on.
    pub(crate) fn refresh_debug(&mut self, cx: &mut Context<Self>) {
        let point = execution_point(&self.services, &self.path, cx);
        let execution = point.map(|(p, _, _)| p);
        if self.debug.execution != execution {
            self.debug.execution = execution;
            cx.notify();
        }
        let Some((point, thread, frame)) = point else {
            if !self.debug.inline_values.is_empty() {
                self.debug.inline_values.clear();
                cx.notify();
            }
            self.debug.task = None;
            return;
        };
        if !AppState::settings(cx).debugger.inline_values {
            self.debug.inline_values.clear();
            return;
        }
        let Some(text) = self.text(cx) else { return };
        let debug = self.services.debug.clone();
        let scopes = debug.scopes(thread, frame);
        self.debug.task = Some(cx.spawn(async move |this, cx| {
            let Ok(scopes) = scopes.await else { return };
            // The first scope (locals); its children may be known already.
            let Some(first) = scopes.into_iter().next() else {
                return;
            };
            let variables = if first.reference != 0 {
                debug.children(first.reference).await.unwrap_or_default()
            } else {
                first.children
            };
            let hints = cx
                .background_spawn(async move { inline_values(&text, point.line, &variables) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.debug.inline_values = hints;
                cx.notify();
            });
        }));
    }

    /// After an edit: move this file's breakpoints with their lines.
    pub(crate) fn shift_breakpoints_after_edit(&mut self, cx: &mut Context<Self>) {
        let Some(new) = self.state().map(|s| s.read(cx).text().clone()) else {
            return;
        };
        let old = self.debug.snapshot.replace(new.clone());
        if self.breakpoints.is_empty() {
            return;
        }
        let Some(old) = old else { return };
        if let Some((from, delta)) = moved_lines(&old, &new) {
            self.services
                .debug
                .shift_breakpoints(&self.path, from, delta);
        }
    }

    pub(crate) fn remember_text_for_breakpoints(&mut self, cx: &App) {
        self.debug.snapshot = self.state().map(|s| s.read(cx).text().clone());
    }

    /// The selection, or the expression at the caret.
    pub fn expression_at_caret(&self, cx: &App) -> Option<String> {
        let state = self.state()?.read(cx);
        let range = state.selected_range();
        let text = state.value().to_string();
        if !range.is_empty() && range.end <= text.len() {
            let selected = text.get(range)?.trim().to_string();
            return (!selected.is_empty()).then_some(selected);
        }
        expression_at(&text, self.caret(cx)?)
    }

    /// The execution point shown in this editor.
    pub fn execution_point(&self) -> Option<ExecutionPoint> {
        self.debug.execution
    }

    pub fn inline_values(&self) -> &[LineHint] {
        &self.debug.inline_values
    }
}

/// The value of the expression at `offset` while paused, for the hover
/// popup; `None` when not debugging or nothing evaluates.
pub fn hover_value(
    debug: &std::sync::Arc<dyn ferro_services::DebugService>,
    text: &str,
    pos: TextPos,
) -> Option<futures::future::BoxFuture<'static, Option<String>>> {
    if debug.state() != DebugState::Paused {
        return None;
    }
    let expression = expression_at(text, pos)?;
    let request = debug.evaluate(&expression, EvaluateContext::Hover);
    Some(Box::pin(async move {
        // The service's request timeout bounds the wait.
        let v = request.await.ok()?;
        let type_name = if v.type_name.is_empty() {
            String::new()
        } else {
            format!(": {}", v.type_name)
        };
        Some(format!(
            "```
{expression}{type_name} = {}
```",
            v.value
        ))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions_follow_member_chains() {
        let text = "let n = self.config.retries + 1;";
        assert_eq!(
            expression_at(text, TextPos::new(0, 22)).as_deref(),
            Some("self.config.retries")
        );
        assert_eq!(
            expression_at(text, TextPos::new(0, 4)).as_deref(),
            Some("n")
        );
        assert_eq!(expression_at(text, TextPos::new(0, 30)), None, "a number");
        assert_eq!(expression_at(text, TextPos::new(0, 6)), None, "`=`");
    }

    #[test]
    fn inline_values_name_the_variables_of_each_line() {
        let text = "fn f(name: &str) {\n    let n = name.len();\n    // n is long\n    n + p.n\n}";
        let var = |n: &str, v: &str| Variable::new(n, v);
        let hints = inline_values(text, 3, &[var("name", "\"Ada\""), var("n", "3")]);
        let labels: Vec<(u32, &str)> = hints.iter().map(|h| (h.line, h.label.as_str())).collect();
        assert_eq!(
            labels,
            [
                (0, "name = \"Ada\""),
                (1, "n = 3, name = \"Ada\""),
                (3, "n = 3")
            ]
        );
        assert!(inline_values(text, 3, &[]).is_empty());
    }

    #[test]
    fn line_moves_are_found() {
        let rope = |s: &str| Rope::from(s);
        let old = rope("a\nb\nc\nd");
        // Enter at the end of `b`.
        assert_eq!(moved_lines(&old, &rope("a\nb\n\nc\nd")), Some((2, 1)));
        // Enter at the start of `b`: `b` itself moves.
        assert_eq!(moved_lines(&old, &rope("a\n\nb\nc\nd")), Some((1, 1)));
        // `b` and `c` deleted.
        assert_eq!(moved_lines(&old, &rope("a\nd")), Some((3, -2)));
        assert_eq!(moved_lines(&old, &rope("a\nB\nc\nd")), None);
    }
}
