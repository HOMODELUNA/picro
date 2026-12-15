//! Tool call/result display data for the inline UI (spec section 11.6).
//!
//! A [`ToolDisplay`] keeps the full result so `Ctrl+O` can append it later. The
//! transcript itself only gets the call summary, the first
//! [`RESULT_PREVIEW_LINES`] result lines, and a truncation hint.

use serde_json::Value;

use crate::provider::ToolCall;
use crate::tools::ToolOutput;

/// Argument summaries longer than this are truncated in the call line.
pub const ARGUMENT_LIMIT: usize = 120;

/// Result lines shown by default before `Ctrl+O`.
pub const RESULT_PREVIEW_LINES: usize = 10;

/// Everything the UI needs to reprint a tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDisplay {
    pub name: String,
    /// Compact JSON arguments, untruncated.
    pub arguments: String,
    /// Complete result content.
    pub result: String,
    pub is_error: bool,
    /// Number of newline-separated result lines.
    pub line_count: usize,
}

impl ToolDisplay {
    pub fn new(call: &ToolCall, output: &ToolOutput) -> Self {
        let arguments = compact_arguments(&call.arguments);
        let line_count = output.content.lines().count();
        Self {
            name: call.name.clone(),
            arguments,
            result: output.content.clone(),
            is_error: output.is_error,
            line_count,
        }
    }

    /// The first [`RESULT_PREVIEW_LINES`] lines and the number hidden.
    pub fn preview(&self) -> (Vec<&str>, usize) {
        let lines = self.result.lines().collect::<Vec<_>>();
        if lines.is_empty() {
            return (Vec::new(), 0);
        }
        let shown = lines.len().min(RESULT_PREVIEW_LINES);
        (lines[..shown].to_vec(), lines.len() - shown)
    }
}

/// The one-line `name(args)` call summary.
pub fn call_line(call: &ToolCall) -> String {
    format!(
        "{}({})",
        call.name,
        truncate_arguments(&compact_arguments(&call.arguments))
    )
}

/// Compact JSON for the call summary.
pub fn compact_arguments(arguments: &Value) -> String {
    arguments.to_string()
}

/// Truncate the argument summary at [`ARGUMENT_LIMIT`] characters.
pub fn truncate_arguments(text: &str) -> String {
    if text.chars().count() <= ARGUMENT_LIMIT {
        text.to_string()
    } else {
        let mut truncated = text.chars().take(ARGUMENT_LIMIT).collect::<String>();
        truncated.push('…');
        truncated
    }
}

/// The hint appended when a preview hides result lines.
pub fn truncation_hint(hidden: usize) -> String {
    format!("… {hidden} more lines hidden; Ctrl+O to expand")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(arguments: Value) -> ToolCall {
        ToolCall {
            id: "call-1".to_string(),
            name: "read".to_string(),
            arguments,
        }
    }

    #[test]
    fn call_summaries_are_compact_and_truncated_at_120_characters() {
        assert_eq!(
            call_line(&call(json!({ "path": "a.txt" }))),
            r#"read({"path":"a.txt"})"#
        );

        let long = "x".repeat(200);
        let summary = call_line(&call(json!({ "path": long })));
        let arguments = summary
            .strip_prefix("read(")
            .and_then(|text| text.strip_suffix(')'))
            .unwrap();
        assert_eq!(arguments.chars().count(), ARGUMENT_LIMIT + 1);
        assert!(arguments.ends_with('…'));
    }

    #[test]
    fn previews_show_the_first_ten_lines_and_count_the_rest() {
        let content = (0..25)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let display = ToolDisplay::new(&call(json!({})), &ToolOutput::success(content));
        let (preview, hidden) = display.preview();
        assert_eq!(preview.len(), RESULT_PREVIEW_LINES);
        assert_eq!(preview[0], "line 0");
        assert_eq!(preview[9], "line 9");
        assert_eq!(hidden, 15);
        assert_eq!(display.line_count, 25);
        assert!(truncation_hint(hidden).contains("15 more lines hidden"));
        assert!(truncation_hint(hidden).contains("Ctrl+O"));
    }

    #[test]
    fn short_and_empty_results_need_no_hint() {
        let display = ToolDisplay::new(&call(json!({})), &ToolOutput::success("one\ntwo"));
        assert_eq!(display.preview(), (vec!["one", "two"], 0));

        let empty = ToolDisplay::new(&call(json!({})), &ToolOutput::success(""));
        assert_eq!(empty.preview(), (Vec::new(), 0));
        assert_eq!(empty.line_count, 0);
    }
}
