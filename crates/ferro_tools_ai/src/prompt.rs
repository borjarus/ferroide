//! What each feature asks the model, and how its answer is cleaned up.
//!
//! The functions take plain text (the window gathers it, after checking the
//! exclusions) and record every file or selection they put in a request in
//! [`AiRequest::context`], so the preview lists it and the service can
//! refuse an excluded file.

use std::path::PathBuf;

use ferro_services::{AiContextItem, AiFeature, AiMessage, AiRequest};

/// Characters of code before the caret an inline completion sends.
pub const INLINE_PREFIX_CHARS: usize = 6000;
/// Characters of code after the caret an inline completion sends.
pub const INLINE_SUFFIX_CHARS: usize = 2000;
/// Lines an inline completion may insert.
pub const INLINE_MAX_LINES: usize = 12;
/// Characters of diffs a commit message request sends.
pub const COMMIT_DIFF_CHARS: usize = 30_000;

/// The marker of the caret in an inline completion request.
pub const CURSOR: &str = "<|cursor|>";

/// A file or a part of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContext {
    /// As shown: the path relative to the project.
    pub label: String,
    pub path: Option<PathBuf>,
    /// e.g. `rust`; empty when unknown.
    pub language: String,
    pub text: String,
}

/// `text` cut to at most `max` characters (whole lines where possible),
/// and whether it was cut.
pub fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), false);
    }
    let cut: String = text.chars().take(max).collect();
    let cut = match cut.rfind('\n') {
        Some(end) if end > max / 2 => cut[..=end].to_string(),
        _ => cut,
    };
    (cut, true)
}

/// The last `max` characters of `text`.
fn tail_chars(text: &str, max: usize) -> &str {
    let count = text.chars().count();
    if count <= max {
        return text;
    }
    let skip = count - max;
    let start = text.char_indices().nth(skip).map_or(0, |(i, _)| i);
    &text[start..]
}

fn head_chars(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

fn fence(language: &str, text: &str) -> String {
    let ticks = if text.contains("```") { "````" } else { "```" };
    format!(
        "{ticks}{language}\n{}\n{ticks}",
        text.trim_end_matches('\n')
    )
}

fn attachment(file: &FileContext, max_chars: usize) -> (String, AiContextItem) {
    let (text, cut) = truncate_chars(&file.text, max_chars);
    let note = if cut { " (truncated)" } else { "" };
    let block = format!(
        "File `{}`{note}:\n{}",
        file.label,
        fence(&file.language, &text)
    );
    let item = AiContextItem {
        label: file.label.clone(),
        path: file.path.clone(),
        chars: text.chars().count(),
    };
    (block, item)
}

const CHAT_SYSTEM: &str = "You are the AI Assistant of FerroIDE, a code editor, helping a developer with their project. \
Answer concisely in Markdown. Put code in fenced blocks with a language. \
When files from the project are attached, ground your answer in them and name the files you refer to. \
If something is not in the attached context, say so instead of guessing.";

/// A short description of the project for the chat: its name and the
/// entries of its root folder.
pub fn project_overview(name: &str, root_entries: &[String]) -> String {
    let mut entries: Vec<&str> = root_entries.iter().map(String::as_str).take(60).collect();
    entries.sort_unstable();
    format!(
        "Project: {name}\nTop-level entries: {}",
        if entries.is_empty() {
            "(unknown)".to_string()
        } else {
            entries.join(", ")
        }
    )
}

/// A chat turn: earlier turns as they were sent, then the question with
/// the attached files.
pub fn chat_request(
    overview: &str,
    history: &[AiMessage],
    question: &str,
    files: &[FileContext],
    max_chars_per_file: usize,
) -> AiRequest {
    let mut context = Vec::new();
    let mut parts = Vec::new();
    for file in files {
        let (block, item) = attachment(file, max_chars_per_file);
        parts.push(block);
        context.push(item);
    }
    parts.push(question.trim().to_string());
    let mut messages = history.to_vec();
    messages.push(AiMessage::user(parts.join("\n\n")));
    let system = if overview.is_empty() {
        CHAT_SYSTEM.to_string()
    } else {
        format!("{CHAT_SYSTEM}\n\n{overview}")
    };
    AiRequest {
        context,
        ..AiRequest::new(AiFeature::Chat, system, messages)
    }
}

/// Explain the selection, with the file it is in for reference.
pub fn explain_request(selection: &FileContext, line: u32, max_chars: usize) -> AiRequest {
    let (text, cut) = truncate_chars(&selection.text, max_chars);
    let question = format!(
        "Explain what this code from `{}` (line {}) does, how it works and anything surprising in it{}:\n\n{}",
        selection.label,
        line + 1,
        if cut {
            " (the selection was truncated)"
        } else {
            ""
        },
        fence(&selection.language, &text)
    );
    AiRequest {
        context: vec![AiContextItem {
            label: format!("selection in {}:{}", selection.label, line + 1),
            path: selection.path.clone(),
            chars: text.chars().count(),
        }],
        ..AiRequest::new(
            AiFeature::Explain,
            CHAT_SYSTEM,
            vec![AiMessage::user(question)],
        )
    }
}

const TRANSFORM_SYSTEM: &str = "You rewrite code in a code editor. Apply the instruction to the selected code. \
Reply with only the code that replaces the selection: no explanation, no Markdown, no code fences. \
Keep the selection's indentation and the file's style. Do not repeat code from before or after the selection.";

/// Rewrite the selection as `instruction` says; `before` and `after` are
/// the code around it, for reference.
pub fn transform_request(
    selection: &FileContext,
    instruction: &str,
    before: &str,
    after: &str,
) -> AiRequest {
    let before = tail_chars(before, 3000);
    let after = head_chars(after, 1500);
    let message = format!(
        "File `{}`{}.\n\nCode before the selection:\n{}\n\nThe selection:\n{}\n\nCode after the selection:\n{}\n\nInstruction: {}",
        selection.label,
        if selection.language.is_empty() {
            String::new()
        } else {
            format!(" ({})", selection.language)
        },
        fence(&selection.language, before),
        fence(&selection.language, &selection.text),
        fence(&selection.language, after),
        instruction.trim()
    );
    AiRequest {
        context: vec![AiContextItem {
            label: format!("selection in {}", selection.label),
            path: selection.path.clone(),
            chars: before.chars().count() + selection.text.chars().count() + after.chars().count(),
        }],
        ..AiRequest::new(
            AiFeature::Transform,
            TRANSFORM_SYSTEM,
            vec![AiMessage::user(message)],
        )
    }
}

const INLINE_SYSTEM: &str = "You are a code completion engine. The user's code contains the marker <|cursor|>. \
Reply with only the text to insert at the marker: no explanation, no Markdown, no code fences, \
and never repeat code that is already before or after the marker. Prefer completing the current line or statement; \
suggest at most a few lines. If nothing useful fits, reply with nothing.";

/// Complete the code at the caret: `prefix` is the text before it,
/// `suffix` after it.
pub fn inline_request(file: &FileContext, prefix: &str, suffix: &str) -> AiRequest {
    let prefix = tail_chars(prefix, INLINE_PREFIX_CHARS);
    let suffix = head_chars(suffix, INLINE_SUFFIX_CHARS);
    let message = format!(
        "File `{}`{}:\n\n{prefix}{CURSOR}{suffix}",
        file.label,
        if file.language.is_empty() {
            String::new()
        } else {
            format!(" ({})", file.language)
        },
    );
    AiRequest {
        context: vec![AiContextItem {
            label: file.label.clone(),
            path: file.path.clone(),
            chars: prefix.chars().count() + suffix.chars().count(),
        }],
        ..AiRequest::new(
            AiFeature::InlineCompletion,
            INLINE_SYSTEM,
            vec![AiMessage::user(message)],
        )
    }
}

/// The code of an answer wrapped in a fence (the whole answer otherwise).
pub fn strip_code_fence(answer: &str) -> String {
    let trimmed = answer.trim_matches(|c| c == '\n' || c == '\r');
    let start = trimmed.trim_start();
    if !start.starts_with("```") {
        return trimmed.to_string();
    }
    let ticks = start.chars().take_while(|c| *c == '`').count();
    let fence: String = "`".repeat(ticks);
    let mut lines = start.lines();
    lines.next(); // ```lang
    let body: Vec<&str> = lines.collect();
    let end = body
        .iter()
        .rposition(|l| l.trim() == fence)
        .unwrap_or(body.len());
    body[..end].join("\n")
}

/// The text an inline completion inserts, or `None` when it adds nothing.
/// Echoes of the current line and of the code after the caret are removed.
pub fn clean_inline_completion(answer: &str, prefix: &str, suffix: &str) -> Option<String> {
    // A leading line break matters here (the suggestion starts a new line).
    let mut text = if answer.trim_start().starts_with("```") {
        strip_code_fence(answer)
    } else {
        answer.to_string()
    }
    .replace(CURSOR, "");
    // The model repeated the start of the current line.
    let line_start = prefix.rsplit('\n').next().unwrap_or_default();
    if !line_start.trim().is_empty() && text.starts_with(line_start) {
        text = text[line_start.len()..].to_string();
    } else if !line_start.trim().is_empty() {
        let trimmed = line_start.trim_start();
        if text.trim_start().starts_with(trimmed) && text.trim_start().len() > trimmed.len() {
            let at = text.find(trimmed).unwrap_or(0);
            text = text[at + trimmed.len()..].to_string();
        }
    }
    // The model went on into the code after the caret: cut at the first
    // distinctive line of it, then drop trailing lines it repeats.
    let following: Vec<&str> = suffix
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(8)
        .collect();
    if let Some(next) = following.iter().find(|l| l.len() > 2) {
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            if offset > 0 && line.trim() == *next {
                text.truncate(offset);
                break;
            }
            offset += line.len();
        }
    }
    if text.contains('\n') {
        let mut lines: Vec<&str> = text.lines().collect();
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        let repeated = (1..=lines.len().min(following.len()))
            .rev()
            .find(|&k| {
                lines[lines.len() - k..]
                    .iter()
                    .map(|l| l.trim())
                    .eq(following[..k].iter().copied())
            })
            .unwrap_or(0);
        lines.truncate(lines.len() - repeated);
        text = lines.join("\n");
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > INLINE_MAX_LINES {
        text = lines[..INLINE_MAX_LINES].join("\n");
    }
    // The rest of the current line is already there.
    let rest_of_line = suffix.split('\n').next().unwrap_or_default().trim();
    if !rest_of_line.is_empty() && !text.contains('\n') && text.trim_end().ends_with(rest_of_line) {
        let end = text.trim_end().len() - rest_of_line.len();
        text.truncate(end);
    }
    if text.trim().is_empty() {
        None
    } else {
        Some(text.trim_end_matches(['\n', '\r']).to_string())
    }
}

const COMMIT_SYSTEM: &str = "You write git commit messages. Describe the change in the diff below. \
The first line is a summary in the imperative mood of at most 72 characters. \
Add a blank line and a short body only when the change needs explaining. \
Follow the style of the recent commits (for example a `type(scope):` prefix if they use one). \
Reply with only the commit message: no Markdown, no code fences, no quotes.";

/// Suggest a message for `patches` (relative path, unified diff), in the
/// style of `recent` commit subjects. `skipped` files are only counted.
pub fn commit_request(
    patches: &[(String, String)],
    recent: &[String],
    skipped: usize,
) -> AiRequest {
    let mut budget = COMMIT_DIFF_CHARS;
    let mut diff = String::new();
    let mut context = Vec::new();
    for (relative, patch) in patches {
        if budget == 0 {
            break;
        }
        let (text, cut) = truncate_chars(patch, budget);
        budget = budget.saturating_sub(text.chars().count());
        diff.push_str(&text);
        if !text.ends_with('\n') {
            diff.push('\n');
        }
        if cut {
            diff.push_str("[… diff truncated]\n");
        }
        context.push(AiContextItem {
            label: format!("diff of {relative}"),
            path: None,
            chars: text.chars().count(),
        });
    }
    let mut message = String::new();
    if !recent.is_empty() {
        message.push_str("Recent commits:\n");
        for subject in recent.iter().take(10) {
            message.push_str("- ");
            message.push_str(subject);
            message.push('\n');
        }
        message.push('\n');
    }
    if skipped > 0 {
        message.push_str(&format!(
            "({skipped} more changed file(s) are not shown.)\n\n"
        ));
    }
    message.push_str("Diff:\n");
    message.push_str(&diff);
    AiRequest {
        context,
        ..AiRequest::new(
            AiFeature::CommitMessage,
            COMMIT_SYSTEM,
            vec![AiMessage::user(message)],
        )
    }
}

/// The commit message of an answer.
pub fn clean_commit_message(answer: &str) -> String {
    let text = strip_code_fence(answer);
    let text = text.trim();
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    text.trim().to_string()
}

/// A request that checks the provider answers.
pub fn test_connection_request() -> AiRequest {
    AiRequest::new(
        AiFeature::TestConnection,
        "",
        vec![AiMessage::user("Reply with the single word: OK")],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> FileContext {
        FileContext {
            label: "src/main.rs".into(),
            path: Some(PathBuf::from("/p/src/main.rs")),
            language: "rust".into(),
            text: text.into(),
        }
    }

    #[test]
    fn truncation_keeps_whole_lines() {
        assert_eq!(truncate_chars("abc", 5), ("abc".into(), false));
        let (cut, was) = truncate_chars("line one\nline two\nline three", 20);
        assert!(was);
        assert_eq!(cut, "line one\nline two\n");
        assert_eq!(tail_chars("żółw", 2), "łw");
        assert_eq!(head_chars("żółw", 2), "żó");
    }

    #[test]
    fn chat_requests_carry_the_files() {
        let history = vec![AiMessage::user("q1"), AiMessage::assistant("a1")];
        let request = chat_request(
            &project_overview("shop", &["src".into(), "Cargo.toml".into()]),
            &history,
            " What does main do? ",
            &[file("fn main() {}")],
            1000,
        );
        assert_eq!(request.feature, AiFeature::Chat);
        assert!(
            request
                .system
                .contains("Top-level entries: Cargo.toml, src")
        );
        assert_eq!(request.messages.len(), 3);
        let last = &request.messages[2].content;
        assert!(last.contains("File `src/main.rs`:\n```rust\nfn main() {}\n```"));
        assert!(last.ends_with("What does main do?"));
        assert_eq!(request.context[0].label, "src/main.rs");
        assert_eq!(request.context[0].chars, 12);
    }

    #[test]
    fn explain_and_transform_requests() {
        let request = explain_request(&file("let x = 1;"), 9, 1000);
        assert_eq!(request.feature, AiFeature::Explain);
        assert!(request.messages[0].content.contains("(line 10)"));
        assert_eq!(request.context[0].label, "selection in src/main.rs:10");

        let request = transform_request(&file("let x = 1;"), "use a const", "fn f() {\n", "\n}");
        assert_eq!(request.feature, AiFeature::Transform);
        let text = &request.messages[0].content;
        assert!(text.contains("The selection:\n```rust\nlet x = 1;\n```"));
        assert!(text.ends_with("Instruction: use a const"));
    }

    #[test]
    fn inline_requests_mark_the_caret() {
        let request = inline_request(&file(""), "fn main() {\n    let x = ", ";\n}\n");
        assert_eq!(request.feature, AiFeature::InlineCompletion);
        assert!(
            request.messages[0]
                .content
                .ends_with("fn main() {\n    let x = <|cursor|>;\n}\n")
        );
    }

    #[test]
    fn fences_are_stripped() {
        assert_eq!(strip_code_fence("```rust\nlet x = 1;\n```\n"), "let x = 1;");
        assert_eq!(strip_code_fence("let x = 1;"), "let x = 1;");
        assert_eq!(strip_code_fence("````\na ```b```\n````"), "a ```b```");
        assert_eq!(strip_code_fence("```\nunterminated"), "unterminated");
    }

    #[test]
    fn inline_answers_are_cleaned() {
        // Plain insertion.
        assert_eq!(
            clean_inline_completion("42", "    let x = ", ";\n}"),
            Some("42".into())
        );
        // An echo of the current line is removed.
        assert_eq!(
            clean_inline_completion("    let x = 42", "    let x = ", ";\n}"),
            Some("42".into())
        );
        // The rest of the line (already there) is dropped.
        assert_eq!(
            clean_inline_completion("42;", "    let x = ", ";\n}"),
            Some("42".into())
        );
        // Running into the code after the caret stops there.
        assert_eq!(
            clean_inline_completion(
                "\n    println!(\"hi\");\n}\nfn other() {}",
                "fn main() {",
                "\n}\nfn other() {}"
            ),
            Some("\n    println!(\"hi\");".into())
        );
        assert_eq!(clean_inline_completion("```\n\n```", "x", ""), None);
        assert_eq!(clean_inline_completion("  \n", "x", ""), None);
        let long = (0..30)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            clean_inline_completion(&long, "", "")
                .unwrap()
                .lines()
                .count(),
            INLINE_MAX_LINES
        );
    }

    #[test]
    fn commit_requests_and_messages() {
        let patches = vec![
            (
                "src/a.rs".to_string(),
                "diff --git a/src/a.rs b/src/a.rs\n+fn a() {}\n".to_string(),
            ),
            ("src/b.rs".to_string(), "x".repeat(COMMIT_DIFF_CHARS * 2)),
        ];
        let request = commit_request(&patches, &["feat(ui): add a thing".into()], 1);
        let text = &request.messages[0].content;
        assert!(text.contains("- feat(ui): add a thing"));
        assert!(text.contains("(1 more changed file(s) are not shown.)"));
        assert!(text.contains("+fn a() {}"));
        assert!(text.contains("[… diff truncated]"));
        assert!(text.chars().count() < COMMIT_DIFF_CHARS + 500);
        assert_eq!(request.context.len(), 2);

        assert_eq!(
            clean_commit_message("```\nfix: handle empty input\n```"),
            "fix: handle empty input"
        );
        assert_eq!(clean_commit_message("\"Add X\"\n"), "Add X");
    }
}
