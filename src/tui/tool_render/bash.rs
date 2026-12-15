//! `bash` tool card (spec section 11.6).
//!
//! The header is the command itself, so a call reads like a shell prompt. The
//! body previews the merged output, always keeps the tool's
//! `[Showing lines ... Full output: ...]` notice visible, and shows the elapsed
//! time in the header. A failed command turns the result rows red.

use serde_json::Value;

use super::super::markdown::StyledLine;
use super::{ToolExecution, body_card};

pub fn render(tool: &ToolExecution, width: usize, expanded: bool) -> Vec<StyledLine> {
    body_card(tool, &title(tool), width, expanded, "(no output)")
}

/// `bash $ <first command line>`, with ` …` when the command spans lines.
fn title(tool: &ToolExecution) -> String {
    let command = tool
        .arguments
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let mut lines = command.lines();
    let first = lines.next().unwrap_or("");
    let mut title = format!("bash $ {first}");
    if lines.next().is_some() {
        title.push_str(" …");
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolOutput;
    use serde_json::json;
    use std::time::Duration;

    fn tool(command: &str, content: &str, is_error: bool, millis: u64) -> ToolExecution {
        let mut tool = ToolExecution::pending(1, "call-1", "bash", json!({ "command": command }));
        let output = if is_error {
            ToolOutput::error(content)
        } else {
            ToolOutput::success(content)
        };
        tool.finish(&output, Duration::from_millis(millis));
        tool
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    #[test]
    fn the_header_is_the_command_and_the_duration() {
        let lines = render(&tool("cargo test tui", "", false, 1_500), 80, false);
        let header = &texts(&lines)[0];
        assert!(header.starts_with("✓ bash $ cargo test tui"), "{header}");
        assert!(header.ends_with("1.5s"), "{header}");

        let multiline = render(&tool("echo one\necho two", "one\ntwo", false, 3), 80, false);
        assert!(
            texts(&multiline)[0].starts_with("✓ bash $ echo one …"),
            "{:?}",
            texts(&multiline)[0]
        );
    }

    #[test]
    fn the_body_previews_output_and_keeps_the_full_output_notice() {
        let mut content = (1..=25)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        content.push_str("\n[Showing lines 6-25 of 100. Full output: /tmp/picro-bash-1.log]");
        let lines = render(&tool("seq 1 100", &content, false, 20), 80, false);
        let rows = texts(&lines);

        assert_eq!(rows[1], "  line 1");
        assert_eq!(rows[10], "  line 10");
        assert_eq!(rows[11], "  ... (15 more lines, Ctrl+O to expand)");
        assert!(
            rows.iter()
                .any(|row| row.contains("Full output: /tmp/picro-bash-1.log")),
            "{rows:?}"
        );
        assert!(!rows.contains(&"  line 11".to_string()));

        let expanded = render(&tool("seq 1 100", &content, false, 20), 80, true);
        assert!(texts(&expanded).contains(&"  line 25".to_string()));
        assert!(
            texts(&expanded)
                .iter()
                .any(|row| row.contains("Full output: /tmp/picro-bash-1.log"))
        );
    }

    #[test]
    fn failures_are_red_and_empty_output_is_named() {
        let failed = render(
            &tool("false", "Command exited with code 1", true, 9),
            80,
            false,
        );
        assert!(texts(&failed)[0].starts_with("✗ bash $ false"));
        assert_eq!(texts(&failed)[1], "  Command exited with code 1");
        for span in &failed[1].spans {
            assert_eq!(span.style.fg, crate::tui::theme::DARK.tool_error().fg);
        }

        let empty = render(&tool("true", "", false, 2), 80, false);
        assert!(texts(&empty)[0].starts_with("✓ bash $ true"));
        assert!(texts(&empty)[0].ends_with("2ms"));
        assert_eq!(texts(&empty)[1], "  (no output)");
    }

    #[test]
    fn the_bash_card_fits_forty_columns() {
        let command = tool(
            "cargo test --all-targets -- --nocapture --test-threads=1",
            &"a very long output line that must wrap ".repeat(10),
            false,
            123,
        );
        for line in render(&command, 40, false) {
            assert!(line.width() <= 40, "{:?}", line.text());
        }
    }
}
