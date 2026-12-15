//! `read` tool card (spec section 11.6).
//!
//! The header names the path and the requested `offset`/`limit` range, and the
//! body previews the returned content. Empty files show `(empty)` and failures
//! show the red error text.

use serde_json::Value;

use super::super::markdown::StyledLine;
use super::{ToolExecution, body_card};

pub fn render(tool: &ToolExecution, width: usize, expanded: bool) -> Vec<StyledLine> {
    body_card(tool, &title(tool), width, expanded, "(empty)")
}

/// `read <path> [<first>-<last>]` built from the call arguments.
///
/// `offset` is 1-based in the `read` tool, so `offset=5 limit=20` names lines
/// 5-24. A missing `offset` starts at line 1 and a missing `limit` is shown as
/// an open-ended range.
fn title(tool: &ToolExecution) -> String {
    let path = tool
        .arguments
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let offset = tool.arguments.get("offset").and_then(Value::as_u64);
    let limit = tool.arguments.get("limit").and_then(Value::as_u64);

    match (offset, limit) {
        (Some(offset), Some(limit)) => {
            let last = offset.saturating_add(limit).saturating_sub(1);
            format!("read {path} [{offset}-{last}]")
        }
        (Some(offset), None) => format!("read {path} [{offset}-]"),
        (None, Some(limit)) => format!("read {path} [1-{limit}]"),
        (None, None) => format!("read {path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolOutput;
    use serde_json::json;
    use std::time::Duration;

    fn tool(arguments: Value, content: &str, is_error: bool) -> ToolExecution {
        let mut tool = ToolExecution::pending(1, "call-1", "read", arguments);
        let output = if is_error {
            ToolOutput::error(content)
        } else {
            ToolOutput::success(content)
        };
        tool.finish(&output, Duration::from_millis(7));
        tool
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    #[test]
    fn the_header_shows_the_path_and_the_requested_range() {
        let plain = tool(json!({ "path": "notes.txt" }), "one\ntwo", false);
        assert!(texts(&render(&plain, 80, false))[0].starts_with("✓ read notes.txt"));

        let range = tool(
            json!({ "path": "src/main.rs", "offset": 5, "limit": 20 }),
            "one",
            false,
        );
        assert!(
            texts(&render(&range, 80, false))[0].starts_with("✓ read src/main.rs [5-24]"),
            "{:?}",
            texts(&render(&range, 80, false))[0]
        );

        let offset = tool(json!({ "path": "a.txt", "offset": 3 }), "one", false);
        assert!(texts(&render(&offset, 80, false))[0].starts_with("✓ read a.txt [3-]"));

        let limit = tool(json!({ "path": "a.txt", "limit": 4 }), "one", false);
        assert!(texts(&render(&limit, 80, false))[0].starts_with("✓ read a.txt [1-4]"));
    }

    #[test]
    fn the_body_previews_content_and_hints_at_ctrl_o() {
        let content = (1..=20)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let lines = render(
            &tool(json!({ "path": "a.txt" }), &content, false),
            80,
            false,
        );
        assert_eq!(texts(&lines)[1], "  line 1");
        assert_eq!(texts(&lines)[10], "  line 10");
        assert_eq!(texts(&lines)[11], "  ... (10 more lines, Ctrl+O to expand)");
        assert!(!texts(&lines).contains(&"  line 11".to_string()));

        let expanded = render(&tool(json!({ "path": "a.txt" }), &content, false), 80, true);
        assert!(texts(&expanded).contains(&"  line 20".to_string()));
    }

    #[test]
    fn empty_and_failed_reads_keep_their_state() {
        let empty = render(&tool(json!({ "path": "a.txt" }), "", false), 80, false);
        assert!(texts(&empty)[0].starts_with("✓ read a.txt"));
        assert_eq!(texts(&empty)[1], "  (empty)");

        let error = render(
            &tool(json!({ "path": "missing.txt" }), "File not found", true),
            80,
            false,
        );
        assert_eq!(texts(&error)[1], "  File not found");
        assert_eq!(
            error[0].background,
            Some(crate::tui::theme::DARK.tool_error_background())
        );
    }

    #[test]
    fn the_read_card_fits_forty_columns() {
        let long = tool(
            json!({ "path": "src/very/long/path/that/needs/wrapping/file.rs", "offset": 1000, "limit": 200 }),
            &"content ".repeat(40),
            false,
        );
        for line in render(&long, 40, false) {
            assert!(line.width() <= 40, "{:?}", line.text());
        }
    }
}
