//! Line diffs of texts: gutter ranges, unified patches and the mapping of
//! current lines to `HEAD` lines for blame.

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use ferro_services::{LineChange, LineChangeKind};
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

/// Lines without terminators (`\n`, `\r\n`), so a CRLF working copy of an
/// LF blob does not differ everywhere.
pub(crate) fn split_lines(text: &str) -> Vec<&str> {
    text.lines().collect()
}

/// A changed block: `old` lines replaced by `new` lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

fn ops(old: &[&str], new: &[&str], budget: Duration) -> Vec<DiffOp> {
    capture_diff_slices_deadline(Algorithm::Myers, old, new, Some(Instant::now() + budget))
}

/// Consecutive non-equal operations merged into blocks.
pub(crate) fn blocks(old: &[&str], new: &[&str]) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut last_end: Option<(usize, usize)> = None;
    for op in ops(old, new, Duration::from_millis(200)) {
        let (o, n) = (op.old_range(), op.new_range());
        if matches!(op, DiffOp::Equal { .. }) {
            last_end = None;
            continue;
        }
        match (out.last_mut(), last_end) {
            (Some(b), Some(_)) => {
                b.old.end = o.end.max(b.old.end);
                b.new.end = n.end.max(b.new.end);
            }
            _ => out.push(Block {
                old: o.clone(),
                new: n.clone(),
            }),
        }
        last_end = Some((o.end, n.end));
    }
    out
}

/// Changed ranges of `new` against `old`, for the gutter.
pub(crate) fn line_changes(old: &str, new: &str) -> Vec<LineChange> {
    let (old, new) = (split_lines(old), split_lines(new));
    blocks(&old, &new)
        .into_iter()
        .map(|b| {
            let kind = match (b.old.is_empty(), b.new.is_empty()) {
                (_, true) => LineChangeKind::Deleted,
                (true, false) => LineChangeKind::Added,
                (false, false) => LineChangeKind::Modified,
            };
            LineChange {
                lines: b.new.start as u32..b.new.end as u32,
                kind,
                old_lines: b.old.start as u32..b.old.end as u32,
            }
        })
        .collect()
}

/// For every line of `new`, the line of `old` it is unchanged from.
pub(crate) fn unchanged_map(old: &str, new: &str) -> Vec<Option<u32>> {
    let (o, n) = (split_lines(old), split_lines(new));
    let mut map = vec![None; n.len()];
    for op in ops(&o, &n, Duration::from_millis(500)) {
        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            for i in 0..len {
                map[new_index + i] = Some((old_index + i) as u32);
            }
        }
    }
    map
}

pub(crate) fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

/// A unified patch in `git diff` format with three lines of context.
/// `None` is a missing side (a new or a deleted file).
pub(crate) fn unified_patch(relative: &str, old: Option<&str>, new: Option<&str>) -> String {
    const CONTEXT: usize = 3;
    let mut out = format!("diff --git a/{relative} b/{relative}\n");
    match (old, new) {
        (None, _) => out.push_str("new file mode 100644\n--- /dev/null\n"),
        (_, None) => out.push_str(&format!("deleted file mode 100644\n--- a/{relative}\n")),
        _ => out.push_str(&format!("--- a/{relative}\n")),
    }
    if new.is_some() {
        out.push_str(&format!("+++ b/{relative}\n"));
    } else {
        out.push_str("+++ /dev/null\n");
    }
    let (old, new) = (old.unwrap_or(""), new.unwrap_or(""));
    if old == new {
        return out;
    }
    let (o, n) = (split_lines(old), split_lines(new));
    let old_no_eol = !old.is_empty() && !old.ends_with('\n');
    let new_no_eol = !new.is_empty() && !new.ends_with('\n');
    let groups = similar::group_diff_ops(ops(&o, &n, Duration::from_secs(2)), CONTEXT);
    for group in groups {
        let (Some(first), Some(last)) = (group.first(), group.last()) else {
            continue;
        };
        let os = first.old_range().start;
        let oe = last.old_range().end;
        let ns = first.new_range().start;
        let ne = last.new_range().end;
        let header = |start: usize, len: usize| {
            // Git prints `start,len`, with `start` 0 for an empty side.
            let s = if len == 0 { start } else { start + 1 };
            if len == 1 {
                format!("{s}")
            } else {
                format!("{s},{len}")
            }
        };
        out.push_str(&format!(
            "@@ -{} +{} @@{}\n",
            header(os, oe - os),
            header(ns, ne - ns),
            function_context(&o, os)
        ));
        for op in &group {
            for (tag, i) in op_lines(op) {
                let (line, no_eol) = match tag {
                    '-' => (o[i], old_no_eol && i + 1 == o.len()),
                    '+' => (n[i], new_no_eol && i + 1 == n.len()),
                    _ => (o[i], old_no_eol && i + 1 == o.len()),
                };
                out.push(tag);
                out.push_str(line);
                out.push('\n');
                if no_eol {
                    out.push_str("\\ No newline at end of file\n");
                }
            }
        }
    }
    out
}

/// Git's default hunk header context: the nearest line above the hunk that
/// starts with a letter, `_` or `$`, at most 80 bytes.
fn function_context(old: &[&str], start: usize) -> String {
    let Some(line) = old[..start.min(old.len())].iter().rev().find(|l| {
        l.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'$')
    }) else {
        return String::new();
    };
    let mut end = line.len().min(80);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    format!(" {}", line[..end].trim_end())
}

/// The lines of an op: (`' '`/`'-'`/`'+'`, index into old or new).
fn op_lines(op: &DiffOp) -> Vec<(char, usize)> {
    match *op {
        DiffOp::Equal { old_index, len, .. } => {
            (old_index..old_index + len).map(|i| (' ', i)).collect()
        }
        DiffOp::Delete {
            old_index, old_len, ..
        } => (old_index..old_index + old_len).map(|i| ('-', i)).collect(),
        DiffOp::Insert {
            new_index, new_len, ..
        } => (new_index..new_index + new_len).map(|i| ('+', i)).collect(),
        DiffOp::Replace {
            old_index,
            old_len,
            new_index,
            new_len,
        } => (old_index..old_index + old_len)
            .map(|i| ('-', i))
            .chain((new_index..new_index + new_len).map(|i| ('+', i)))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_changes_classify_added_modified_deleted() {
        let changes = line_changes("a\nb\nc\nd\ne\n", "a\nX\nc\nnew\nd\n");
        let kinds: Vec<_> = changes
            .iter()
            .map(|c| (c.lines.clone(), c.kind, c.old_lines.clone()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (1..2, LineChangeKind::Modified, 1..2),
                (3..4, LineChangeKind::Added, 3..3),
                (5..5, LineChangeKind::Deleted, 4..5),
            ]
        );
    }

    #[test]
    fn crlf_does_not_count_as_a_change() {
        assert!(line_changes("a\nb\n", "a\r\nb\r\n").is_empty());
    }

    #[test]
    fn patches_match_git() {
        let old = (1..=20).map(|i| format!("line {i}\n")).collect::<String>();
        let new = old.replace("line 10\n", "line ten\n");
        let patch = unified_patch("x.txt", Some(&old), Some(&new));
        assert!(patch.starts_with("diff --git a/x.txt b/x.txt\n--- a/x.txt\n+++ b/x.txt\n"));
        assert!(patch.contains("@@ -7,7 +7,7 @@ line 6\n"), "{patch}");
        let added = unified_patch("n.txt", None, Some("one\ntwo"));
        assert!(added.contains("--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1,2 @@\n+one\n+two\n\\ No newline at end of file\n"), "{added}");
    }
}
