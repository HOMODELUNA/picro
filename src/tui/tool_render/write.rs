//! `write` tool card (spec sections 8.5 and 11.6).
//!
//! `write` replaces whole files and its result has no diff details (pi behaves
//! the same way), so the card builds its own preview from the call's `content`
//! argument: every line is an addition. The header names the path and the body
//! shows the first [`PREVIEW_LINES`] added lines until `Ctrl+O` expands it. A
//! failed call shows only the error text.

use ratatui::style::{Color, Style};
use serde_json::Value;

use super::super::markdown::StyledLine;
use super::{
    ToolExecution, ToolState, body_card, header_line, hint_style, indented, more_lines_hint,
    preview_lines,
};

pub fn render(tool: &ToolExecution, width: usize, expanded: bool) -> Vec<StyledLine> {
    let width = width.max(1);
    let title = title(tool);

    if tool.state != ToolState::Success {
        return body_card(tool, &title, width, expanded, "(no output)");
    }

    let Some(content) = tool.arguments.get("content").and_then(Value::as_str) else {
        return body_card(tool, &title, width, expanded, "(no output)");
    };

    let mut lines = vec![header_line(tool, &title, width)];
    lines.extend(content_body(content, width, expanded));
    lines
}

fn title(tool: &ToolExecution) -> String {
    let path = tool
        .arguments
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("?");
    format!("write {path}")
}

/// New-file content as added lines, capped until the card is expanded.
fn content_body(content: &str, width: usize, expanded: bool) -> Vec<StyledLine> {
    let rows = content
        .lines()
        .map(|line| format!("+{line}"))
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return indented("(empty file)", Style::default().fg(Color::DarkGray), width);
    }

    let style = Style::default().fg(Color::Green);
    let (shown, hidden) = preview_lines(
        &rows.iter().map(String::as_str).collect::<Vec<_>>(),
        expanded,
    );

    let mut lines = Vec::new();
    for row in shown {
        lines.extend(indented(row, style, width));
    }
    if hidden > 0 {
        lines.extend(indented(&more_lines_hint(hidden), hint_style(), width));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolOutput;
    use crate::tui::tool_render::PREVIEW_LINES;
    use serde_json::json;
    use std::time::Duration;

    fn tool(state: ToolState, content: &str, is_error: bool) -> ToolExecution {
        let mut tool = ToolExecution::pending(
            1,
            "call-1",
            "write",
            json!({ "path": "notes/todo.txt", "content": content }),
        );
        if state != ToolState::Pending {
            let output = if is_error {
                ToolOutput::error("Could not write notes/todo.txt: permission denied")
            } else {
                ToolOutput::success("Successfully wrote to notes/todo.txt")
            };
            tool.finish(&output, Duration::from_millis(6));
        }
        tool
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    #[test]
    fn the_header_names_the_path_and_the_body_previews_added_lines() {
        let tool = tool(ToolState::Success, "alpha\nbeta", false);
        let lines = render(&tool, 80, false);
        assert!(texts(&lines)[0].starts_with("✓ write notes/todo.txt"));
        assert!(texts(&lines)[0].ends_with("6ms"));
        assert_eq!(texts(&lines)[1], "  +alpha");
        assert_eq!(texts(&lines)[2], "  +beta");
        for span in &lines[1].spans {
            assert_eq!(span.style.fg, Some(Color::Green));
        }
    }

    #[test]
    fn long_content_is_capped_at_ten_added_lines_until_expanded() {
        let content = (1..=25)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tool = tool(ToolState::Success, &content, false);

        let collapsed = render(&tool, 80, false);
        assert_eq!(texts(&collapsed)[1], "  +line 1");
        assert_eq!(texts(&collapsed)[PREVIEW_LINES], "  +line 10");
        assert_eq!(
            texts(&collapsed)[PREVIEW_LINES + 1],
            format!("  {}", more_lines_hint(15))
        );
        assert!(!texts(&collapsed).contains(&"  +line 11".to_string()));

        let expanded = render(&tool, 80, true);
        assert!(texts(&expanded).contains(&"  +line 25".to_string()));
        assert!(
            !texts(&expanded)
                .iter()
                .any(|row| row.contains("more lines"))
        );
    }

    #[test]
    fn a_failed_write_shows_only_the_error() {
        let tool = tool(ToolState::Success, "alpha\nbeta", true);
        let lines = render(&tool, 80, false);
        assert!(texts(&lines)[0].starts_with("✗ write notes/todo.txt"));
        assert!(texts(&lines)[1].contains("permission denied"));
        assert!(!texts(&lines).iter().any(|row| row.contains("+alpha")));
        assert!(
            lines[1]
                .spans
                .iter()
                .all(|span| span.style.fg == Some(Color::Red))
        );
    }

    #[test]
    fn a_pending_write_has_no_body() {
        let tool = tool(ToolState::Success, "alpha", false);
        let mut pending = tool.clone();
        pending.state = ToolState::Pending;
        pending.result.clear();
        let lines = render(&pending, 80, false);
        assert_eq!(lines.len(), 1);
        assert!(texts(&lines)[0].starts_with("… write notes/todo.txt"));
    }

    #[test]
    fn empty_content_names_the_empty_file() {
        let tool = tool(ToolState::Success, "", false);
        let lines = render(&tool, 80, false);
        assert_eq!(texts(&lines)[1], "  (empty file)");
    }

    #[test]
    fn the_write_card_fits_every_parity_width() {
        let content = format!(
            "{}\n{}",
            "a long added line ".repeat(20),
            "你好世界 ".repeat(20)
        );
        let tool = tool(ToolState::Success, &content, false);
        for width in [120, 80, 40] {
            for line in render(&tool, width, false) {
                assert!(line.width() <= width, "{}: {:?}", width, line.text());
            }
        }
    }
}
