//! `edit` tool card (spec sections 8.4 and 11.6).
//!
//! The header names the path and the first changed line. On success the body is
//! the tool's own `details.diff` (falling back to `details.patch`), with added
//! lines green, removed lines red, and unchanged context muted. A failed call
//! shows only its error text: a diff attached to an error result is stale by
//! definition and is never rendered.
//!
//! The diff is capped at [`PREVIEW_LINES`] rows until `Ctrl+O` expands the
//! card, so one large edit cannot swallow the transcript.

use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;

use super::super::markdown::StyledLine;
use super::{
    ToolExecution, ToolState, body_card, header_line, hint_style, indented, more_lines_hint,
    preview_lines,
};

pub fn render(tool: &ToolExecution, width: usize, expanded: bool) -> Vec<StyledLine> {
    let width = width.max(1);
    let title = title(tool);

    // Pending cards have no body, and error cards must never show a diff left
    // over from an earlier result.
    if tool.state != ToolState::Success {
        return body_card(tool, &title, width, expanded, "(no output)");
    }

    let Some(diff) = diff_text(tool) else {
        return body_card(tool, &title, width, expanded, "(no output)");
    };

    let mut lines = vec![header_line(tool, &title, width)];
    lines.extend(diff_body(diff, width, expanded));
    lines
}

/// `edit <path>` plus `@<firstChangedLine>` for a successful call.
fn title(tool: &ToolExecution) -> String {
    let path = tool
        .arguments
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("?");
    match (tool.state, first_changed_line(tool)) {
        (ToolState::Success, Some(line)) => format!("edit {path} @{line}"),
        _ => format!("edit {path}"),
    }
}

fn first_changed_line(tool: &ToolExecution) -> Option<u64> {
    tool.details
        .as_ref()
        .and_then(|details| details.get("firstChangedLine"))
        .and_then(Value::as_u64)
}

/// The display diff from the result details, preferring `diff` over `patch`.
fn diff_text(tool: &ToolExecution) -> Option<&str> {
    let details = tool.details.as_ref()?;
    let diff = details.get("diff").and_then(Value::as_str).unwrap_or("");
    if !diff.trim().is_empty() {
        return Some(diff);
    }
    let patch = details.get("patch").and_then(Value::as_str).unwrap_or("");
    (!patch.trim().is_empty()).then_some(patch)
}

/// Diff rows with a style per line kind and the collapsed preview cap.
fn diff_body(diff: &str, width: usize, expanded: bool) -> Vec<StyledLine> {
    let mut rows = diff.lines().collect::<Vec<_>>();
    while rows.last().is_some_and(|row| row.trim().is_empty()) {
        rows.pop();
    }
    let (shown, hidden) = preview_lines(&rows, expanded);

    let mut lines = Vec::new();
    for row in shown {
        if row.is_empty() {
            lines.push(StyledLine::blank());
        } else {
            lines.extend(indented(row, diff_style(row), width));
        }
    }
    if hidden > 0 {
        lines.extend(indented(&more_lines_hint(hidden), hint_style(), width));
    }
    lines
}

/// Style of one diff row, chosen by its leading marker.
fn diff_style(row: &str) -> Style {
    match row.as_bytes().first() {
        Some(b'+') => Style::default().fg(Color::Green),
        Some(b'-') => Style::default().fg(Color::Red),
        // Unified patch hunk headers (`@@`).
        Some(b'@') => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        _ => Style::default().fg(Color::DarkGray),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolOutput;
    use crate::tui::tool_render::PREVIEW_LINES;
    use serde_json::json;
    use std::time::Duration;

    const DIFF: &str = " 1 fn main() {\n 2     let a = 1;\n-3     let b = 2;\n+3     let b = 3;\n+4     println!(\"{b}\");\n 5 }";

    fn tool(state: ToolState, content: &str, details: Option<Value>) -> ToolExecution {
        let mut tool =
            ToolExecution::pending(1, "call-1", "edit", json!({ "path": "src/main.rs" }));
        if state != ToolState::Pending {
            let output = if state == ToolState::Error {
                ToolOutput::error(content)
            } else {
                ToolOutput::success(content)
            };
            let output = match details {
                Some(details) => output.with_details(details),
                None => output,
            };
            tool.finish(&output, Duration::from_millis(18));
        }
        tool
    }

    fn details(diff: &str) -> Value {
        json!({ "diff": diff, "patch": "", "firstChangedLine": 3 })
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    fn style_of(lines: &[StyledLine], needle: &str) -> Style {
        lines
            .iter()
            .find(|line| line.text().contains(needle))
            .unwrap_or_else(|| panic!("missing row {needle:?}: {:?}", texts(lines)))
            .spans
            .first()
            .expect("a styled span")
            .style
    }

    #[test]
    fn a_successful_edit_shows_the_details_diff_with_markers_and_colors() {
        let tool = tool(
            ToolState::Success,
            "Successfully replaced 1 block(s) in src/main.rs.",
            Some(details(DIFF)),
        );
        let lines = render(&tool, 80, false);
        assert!(texts(&lines)[0].starts_with("✓ edit src/main.rs @3"));
        assert_eq!(texts(&lines)[1], "   1 fn main() {");
        assert!(texts(&lines).contains(&"  +3     let b = 3;".to_string()));

        assert_eq!(style_of(&lines, "+3").fg, Some(Color::Green));
        assert_eq!(style_of(&lines, "-3").fg, Some(Color::Red));
        assert_eq!(style_of(&lines, " 1 fn main").fg, Some(Color::DarkGray));
    }

    #[test]
    fn a_failed_edit_shows_only_the_error_and_never_a_stale_diff() {
        let tool = tool(
            ToolState::Error,
            "Could not find the text to replace in src/main.rs.",
            Some(details(DIFF)),
        );
        let lines = render(&tool, 80, false);
        assert!(texts(&lines)[0].starts_with("✗ edit src/main.rs"));
        assert!(!texts(&lines)[0].contains('@'));
        assert_eq!(
            texts(&lines)[1],
            "  Could not find the text to replace in src/main.rs."
        );
        assert!(
            !texts(&lines).iter().any(|row| row.contains("let b =")),
            "{:?}",
            texts(&lines)
        );
        assert_eq!(style_of(&lines, "Could not find").fg, Some(Color::Red));
    }

    #[test]
    fn a_pending_edit_has_no_body() {
        let tool = tool(ToolState::Pending, "", None);
        let lines = render(&tool, 80, false);
        assert_eq!(lines.len(), 1);
        assert!(texts(&lines)[0].starts_with("… edit src/main.rs"));
        assert!(texts(&lines)[0].ends_with("pending"));
    }

    #[test]
    fn a_long_diff_is_capped_until_expanded() {
        let diff = (1..=18)
            .map(|line| format!("+{line} added line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tool = tool(ToolState::Success, "edited", Some(details(&diff)));

        let collapsed = render(&tool, 80, false);
        assert_eq!(texts(&collapsed)[1], "  +1 added line 1");
        assert_eq!(texts(&collapsed)[PREVIEW_LINES], "  +10 added line 10");
        assert_eq!(
            texts(&collapsed)[PREVIEW_LINES + 1],
            format!("  {}", more_lines_hint(18 - PREVIEW_LINES))
        );
        assert!(!texts(&collapsed).contains(&"  +11 added line 11".to_string()));

        let expanded = render(&tool, 80, true);
        assert!(texts(&expanded).contains(&"  +18 added line 18".to_string()));
        assert!(
            !texts(&expanded)
                .iter()
                .any(|row| row.contains("more lines"))
        );
    }

    #[test]
    fn a_patch_is_used_when_the_diff_is_missing() {
        let patch = "--- a.rs\n+++ a.rs\n@@ -1 +1 @@\n-old\n+new";
        let tool = tool(
            ToolState::Success,
            "edited",
            Some(json!({ "diff": "", "patch": patch, "firstChangedLine": 1 })),
        );
        let lines = render(&tool, 80, false);
        assert!(texts(&lines)[0].starts_with("✓ edit src/main.rs @1"));
        assert!(texts(&lines).contains(&"  -old".to_string()));
        assert!(texts(&lines).contains(&"  +new".to_string()));
        assert_eq!(style_of(&lines, "@@").fg, Some(Color::Cyan));
    }

    #[test]
    fn a_success_without_details_falls_back_to_the_result_text() {
        let tool = tool(ToolState::Success, "Successfully edited", None);
        let lines = render(&tool, 80, false);
        assert_eq!(texts(&lines)[1], "  Successfully edited");
    }

    #[test]
    fn the_edit_card_fits_every_parity_width() {
        let diff = format!(
            "{}\n+{}\n-{}",
            " context ".repeat(20),
            "added ".repeat(30),
            "removed ".repeat(30)
        );
        let tool = tool(ToolState::Success, "edited", Some(details(&diff)));
        for width in [120, 80, 40] {
            for line in render(&tool, width, false) {
                assert!(line.width() <= width, "{}: {:?}", width, line.text());
            }
        }
    }
}
