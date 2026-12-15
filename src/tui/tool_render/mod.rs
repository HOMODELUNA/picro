//! Fullscreen tool execution cards (spec sections 11.6 and 11.11).
//!
//! Every tool call becomes one independent card with a pending, success, or
//! error state. The card header carries the call title, the argument summary,
//! and the elapsed time; the body starts with the first [`PREVIEW_LINES`]
//! result lines and ends with `... (N more lines, Ctrl+O to expand)` while the
//! card is collapsed.
//!
//! The renderers here are pure: they map a [`ToolExecution`] to
//! [`StyledLine`]s for a content width, so card layout, preview truncation, the
//! duration format, and the expansion state are unit-tested without a terminal.
//! `read`, `bash`, `edit`, and `write` have dedicated cards ([`read`],
//! [`bash`], [`edit`], [`write`]); every other tool falls back to the generic
//! card. `edit` renders the tool's `details.diff` and `write` previews the
//! call's `content` as added lines.
//!
//! Inline mode keeps rendering the flat transcript lines of
//! [`super::tools::ToolDisplay`]; this module is only used by the Fullscreen
//! transcript.

use std::collections::BTreeMap;
use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use super::footer;
use super::markdown::{self, StyledLine, StyledSpan};
use super::theme::DARK;
use super::tools::{compact_arguments, truncate_arguments};
use crate::tools::ToolOutput;

pub mod bash;
pub mod edit;
pub mod read;
pub mod write;

/// Result lines a collapsed card shows before `Ctrl+O`.
pub const PREVIEW_LINES: usize = 10;

/// Left gutter of a card body row.
pub const CARD_INDENT: &str = "  ";

/// Lifecycle of one tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    Pending,
    Success,
    Error,
}

impl ToolState {
    pub fn is_pending(self) -> bool {
        self == Self::Pending
    }
}

/// One tool call plus its result, rendered as one Fullscreen card.
///
/// `blocks` records the transcript block ids the call owns: the Inline call
/// line and the Inline result lines. Fullscreen uses them to replace exactly
/// those lines with the card instead of rendering both.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolExecution {
    /// Stable card identity; survives result updates and resizes.
    pub id: usize,
    /// Provider tool-call id, used to pair the result with its call.
    pub call_id: String,
    pub name: String,
    /// Parsed arguments; the dedicated renderers read path/offset/limit/command.
    pub arguments: Value,
    /// Compact `name(args)` argument summary for the generic card header.
    pub arguments_summary: String,
    pub state: ToolState,
    pub result: String,
    /// UI-only structured result details (the `edit` diff, for example).
    ///
    /// Details stay out of the model context and out of the Inline lines: only
    /// the Fullscreen cards read them.
    pub details: Option<Value>,
    pub duration: Option<Duration>,
    pub blocks: Vec<usize>,
}

impl ToolExecution {
    /// Record a tool call that has not produced a result yet.
    pub fn pending(id: usize, call_id: &str, name: &str, arguments: Value) -> Self {
        let arguments_summary = truncate_arguments(&compact_arguments(&arguments));
        Self {
            id,
            call_id: call_id.to_string(),
            name: name.to_string(),
            arguments,
            arguments_summary,
            state: ToolState::Pending,
            result: String::new(),
            details: None,
            duration: None,
            blocks: Vec::new(),
        }
    }

    /// Attach the tool result and the elapsed time.
    pub fn finish(&mut self, output: &ToolOutput, duration: Duration) {
        self.set_output(output);
        self.duration = Some(duration);
    }

    /// Attach a result loaded from a session entry.
    ///
    /// Session entries store no elapsed time, so the card keeps `duration:
    /// None` and its header omits the timing instead of claiming `0ms`.
    pub fn restore(&mut self, output: &ToolOutput) {
        self.set_output(output);
        self.duration = None;
    }

    fn set_output(&mut self, output: &ToolOutput) {
        self.state = if output.is_error {
            ToolState::Error
        } else {
            ToolState::Success
        };
        self.result = output.content.clone();
        self.details = output.details.clone();
    }

    /// Result lines shown in the collapsed preview.
    pub fn preview(&self) -> (Vec<&str>, usize) {
        preview_lines(&self.result.lines().collect::<Vec<_>>(), false)
    }

    /// Number of result lines hidden by the collapsed preview.
    pub fn hidden_lines(&self) -> usize {
        self.preview().1
    }
}

/// Per-card expansion state, keyed by [`ToolExecution::id`].
///
/// State is keyed by the stable card id, never by position, so a result update
/// or a transcript resize cannot move the expansion to another card.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolExpandState {
    expanded: BTreeMap<usize, bool>,
}

impl ToolExpandState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cards default to collapsed.
    pub fn is_expanded(&self, id: usize) -> bool {
        self.expanded.get(&id).copied().unwrap_or(false)
    }

    pub fn set(&mut self, id: usize, expanded: bool) -> bool {
        self.expanded.insert(id, expanded);
        expanded
    }

    pub fn toggle(&mut self, id: usize) -> bool {
        let expanded = !self.is_expanded(id);
        self.set(id, expanded)
    }

    pub fn len(&self) -> usize {
        self.expanded.len()
    }

    pub fn is_empty(&self) -> bool {
        self.expanded.is_empty()
    }

    /// Recorded expansion states as `(card id, expanded)` pairs.
    ///
    /// The Fullscreen document cache compares this small snapshot to decide
    /// whether an expansion toggle invalidates the cached layout.
    pub fn entries(&self) -> Vec<(usize, bool)> {
        self.expanded
            .iter()
            .map(|(id, expanded)| (*id, *expanded))
            .collect()
    }
}

/// Split a result line list into the visible preview and the hidden count.
pub fn preview_lines<'a>(lines: &[&'a str], expanded: bool) -> (Vec<&'a str>, usize) {
    if expanded || lines.len() <= PREVIEW_LINES {
        return (lines.to_vec(), 0);
    }
    (lines[..PREVIEW_LINES].to_vec(), lines.len() - PREVIEW_LINES)
}

/// The hint appended to a collapsed card that hides result lines.
pub fn more_lines_hint(hidden: usize) -> String {
    format!("... ({hidden} more lines, Ctrl+O to expand)")
}

/// Human-readable elapsed time: `12ms`, `1.5s`, `1m02s`.
pub fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1_000 {
        format!("{millis}ms")
    } else if millis < 60_000 {
        format!("{:.1}s", millis as f64 / 1000.0)
    } else {
        let seconds = duration.as_secs();
        format!("{}m{:02}s", seconds / 60, seconds % 60)
    }
}

/// Marker that distinguishes the three card states without color.
pub fn state_marker(state: ToolState) -> &'static str {
    match state {
        ToolState::Pending => "…",
        ToolState::Success => "✓",
        ToolState::Error => "✗",
    }
}

/// Header background of one card state.
pub fn state_background(state: ToolState) -> Color {
    match state {
        ToolState::Pending => DARK.tool_pending_background(),
        ToolState::Success => DARK.tool_success_background(),
        ToolState::Error => DARK.tool_error_background(),
    }
}

/// Header style of one card state.
pub fn state_style(state: ToolState) -> Style {
    let foreground = match state {
        ToolState::Pending => DARK.on_tool_pending(),
        ToolState::Success => DARK.on_tool_success(),
        ToolState::Error => DARK.on_tool_error(),
    };
    Style::default()
        .fg(foreground)
        .bg(state_background(state))
        .add_modifier(Modifier::BOLD)
}

/// Body style: dim while pending, red on failure, plain otherwise.
pub fn body_style(state: ToolState) -> Style {
    match state {
        ToolState::Pending => DARK.muted(),
        ToolState::Success => DARK.text(),
        ToolState::Error => DARK.tool_error(),
    }
}

pub(crate) fn hint_style() -> Style {
    DARK.muted().add_modifier(Modifier::ITALIC)
}

/// Render one tool card, dispatching on the tool name.
pub fn render(tool: &ToolExecution, width: usize, expanded: bool) -> Vec<StyledLine> {
    match tool.name.as_str() {
        "read" => read::render(tool, width, expanded),
        "bash" => bash::render(tool, width, expanded),
        "edit" => edit::render(tool, width, expanded),
        "write" => write::render(tool, width, expanded),
        _ => generic(tool, width, expanded),
    }
}

fn generic(tool: &ToolExecution, width: usize, expanded: bool) -> Vec<StyledLine> {
    let title = format!("{} {}", tool.name, tool.arguments_summary);
    body_card(tool, &title, width, expanded, "(no output)")
}

/// Header plus result body, shared by every card renderer.
pub(crate) fn body_card(
    tool: &ToolExecution,
    title: &str,
    width: usize,
    expanded: bool,
    empty: &str,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut lines = vec![header_line(tool, title, width)];
    if tool.state.is_pending() {
        return lines;
    }
    lines.extend(result_body(
        &tool.result,
        tool.state,
        expanded,
        empty,
        width,
    ));
    lines
}

/// One card header: state marker and title on the left, state or duration on
/// the right, all on the state background.
pub(crate) fn header_line(tool: &ToolExecution, title: &str, width: usize) -> StyledLine {
    let width = width.max(1);
    let style = state_style(tool.state);
    let right = if tool.state.is_pending() {
        Some("pending".to_string())
    } else {
        tool.duration.map(format_duration)
    };

    let left = format!("{} {title}", state_marker(tool.state));
    let right_width = right.as_deref().map_or(0, UnicodeWidthStr::width);
    // Keep one column of breathing room on both sides of the right label.
    let reserved = if right.is_some() {
        right_width.saturating_add(2)
    } else {
        0
    };
    let left_budget = width.saturating_sub(reserved).max(1);
    let left = footer::truncate_text(&left, left_budget);
    let left_width = UnicodeWidthStr::width(left.as_str());

    let mut spans = vec![StyledSpan::styled(left, style)];
    if let Some(right) = right {
        let padding = width.saturating_sub(left_width + right_width);
        if padding > 0 {
            spans.push(StyledSpan::styled(" ".repeat(padding), style));
            spans.push(StyledSpan::styled(right, style));
        }
    }

    StyledLine {
        spans,
        background: Some(state_background(tool.state)),
    }
}

/// Body rows for a result: preview, truncation hint, and pagination notices.
pub(crate) fn result_body(
    result: &str,
    state: ToolState,
    expanded: bool,
    empty: &str,
    width: usize,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let style = body_style(state);
    if result.trim().is_empty() {
        return indented(empty, DARK.muted(), width);
    }

    let (mut body, notices) = split_notices(result);
    while body.last().is_some_and(|line| line.trim().is_empty()) {
        body.pop();
    }
    let (shown, hidden) = preview_lines(&body, expanded);

    let mut lines = Vec::new();
    for line in shown {
        if line.is_empty() {
            lines.push(StyledLine::blank());
        } else {
            lines.extend(indented(line, style, width));
        }
    }
    if hidden > 0 {
        lines.extend(indented(&more_lines_hint(hidden), hint_style(), width));
    }
    // Truncation and pagination notices stay visible even when the preview
    // hides earlier output: they name the full-output log or the next offset.
    for notice in notices {
        if !notice.trim().is_empty() {
            lines.extend(indented(notice, hint_style(), width));
        }
    }
    if lines.is_empty() {
        lines.extend(indented(empty, DARK.muted(), width));
    }
    lines
}

/// Prefix one logical line with the card gutter and wrap it at `width`.
pub(crate) fn indented(text: &str, style: Style, width: usize) -> Vec<StyledLine> {
    let prefix = [StyledSpan::styled(CARD_INDENT, style)];
    markdown::wrap_hanging(
        &[StyledSpan::styled(text.to_string(), style)],
        width,
        &prefix,
        &prefix,
    )
}

/// Split result lines into body lines and the trailing `[Showing lines ...]`
/// notices written by the `read` and `bash` tools.
fn split_notices(result: &str) -> (Vec<&str>, Vec<&str>) {
    let lines = result.lines().collect::<Vec<_>>();
    let first_notice = lines
        .iter()
        .position(|line| line.trim_start().starts_with("[Showing lines"))
        .unwrap_or(lines.len());
    (
        lines[..first_notice].to_vec(),
        lines[first_notice..].to_vec(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pending(name: &str, arguments: Value) -> ToolExecution {
        ToolExecution::pending(0, "call-1", name, arguments)
    }

    fn finished(name: &str, arguments: Value, content: &str, is_error: bool) -> ToolExecution {
        let mut tool = pending(name, arguments);
        let output = if is_error {
            ToolOutput::error(content)
        } else {
            ToolOutput::success(content)
        };
        tool.finish(&output, Duration::from_millis(12));
        tool
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    fn assert_fits(lines: &[StyledLine], width: usize) {
        for line in lines {
            assert!(line.width() <= width, "{:?} > {width}", line.text());
        }
    }

    #[test]
    fn durations_use_milliseconds_seconds_and_minutes() {
        assert_eq!(format_duration(Duration::from_millis(0)), "0ms");
        assert_eq!(format_duration(Duration::from_millis(12)), "12ms");
        assert_eq!(format_duration(Duration::from_millis(999)), "999ms");
        assert_eq!(format_duration(Duration::from_millis(1_000)), "1.0s");
        assert_eq!(format_duration(Duration::from_millis(1_500)), "1.5s");
        assert_eq!(format_duration(Duration::from_millis(59_900)), "59.9s");
        assert_eq!(format_duration(Duration::from_millis(62_000)), "1m02s");
        assert_eq!(format_duration(Duration::from_secs(3_600)), "60m00s");
    }

    #[test]
    fn previews_keep_ten_lines_and_count_the_rest() {
        let lines = (0..25).map(|_| "line").collect::<Vec<_>>();
        let (shown, hidden) = preview_lines(&lines, false);
        assert_eq!(shown.len(), PREVIEW_LINES);
        assert_eq!(hidden, 15);
        assert_eq!(
            more_lines_hint(hidden),
            "... (15 more lines, Ctrl+O to expand)"
        );

        let (all, hidden) = preview_lines(&lines, true);
        assert_eq!(all.len(), 25);
        assert_eq!(hidden, 0);

        let short = vec!["one", "two"];
        assert_eq!(preview_lines(&short, false), (short.clone(), 0));
        assert_eq!(preview_lines(&[], false), (Vec::new(), 0));
    }

    #[test]
    fn a_pending_card_shows_the_call_and_pending_state() {
        let tool = pending("read", json!({ "path": "src/main.rs" }));
        let lines = render(&tool, 60, false);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text().starts_with("… read src/main.rs"));
        assert!(lines[0].text().ends_with("pending"));
        assert_eq!(lines[0].background, Some(DARK.tool_pending_background()));
        assert_eq!(tool.state, ToolState::Pending);
    }

    #[test]
    fn a_success_card_shows_state_duration_and_preview() {
        let content = (0..25)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tool = finished("grep", json!({ "pattern": "x" }), &content, false);
        let lines = render(&tool, 60, false);
        assert_eq!(lines[0].background, Some(DARK.tool_success_background()));
        assert!(lines[0].text().starts_with("✓ grep"));
        assert!(lines[0].text().ends_with("12ms"), "{:?}", lines[0].text());
        assert!(texts(&lines).contains(&"  line 0".to_string()));
        assert!(texts(&lines).contains(&"  line 9".to_string()));
        assert!(!texts(&lines).contains(&"  line 10".to_string()));
        assert!(texts(&lines).contains(&"  ... (15 more lines, Ctrl+O to expand)".to_string()));

        let expanded = render(&tool, 60, true);
        assert!(texts(&expanded).contains(&"  line 24".to_string()));
        assert!(
            !texts(&expanded)
                .iter()
                .any(|row| row.contains("more lines"))
        );
    }

    #[test]
    fn an_error_card_is_red_and_keeps_the_error_text() {
        let tool = finished(
            "read",
            json!({ "path": "missing.txt" }),
            "file not found",
            true,
        );
        let lines = render(&tool, 60, false);
        assert_eq!(lines[0].background, Some(DARK.tool_error_background()));
        assert!(lines[0].text().starts_with("✗ read"));
        assert_eq!(texts(&lines)[1], "  file not found");
        for span in &lines[1].spans {
            assert_eq!(span.style.fg, DARK.tool_error().fg);
        }
    }

    #[test]
    fn cards_fit_every_parity_width_including_forty_columns() {
        let tool = finished(
            "bash",
            json!({ "command": "cargo test --all-targets -- --nocapture" }),
            &format!("{}\n{}", "output ".repeat(20), "second ".repeat(20)),
            false,
        );
        for width in [120, 80, 40] {
            let lines = render(&tool, width, false);
            assert_fits(&lines, width);
            let unicode = finished("read", json!({ "path": "你好/世界.rs" }), "你好世界", false);
            assert_fits(&render(&unicode, width, false), width);
        }
    }

    #[test]
    fn expansion_state_is_keyed_by_card_id() {
        let mut state = ToolExpandState::new();
        assert!(!state.is_expanded(3));
        assert!(state.toggle(3));
        assert!(state.is_expanded(3));
        assert!(!state.is_expanded(4));

        state.set(4, true);
        assert_eq!(state.len(), 2);
        assert!(!state.toggle(3));
        assert!(state.is_expanded(4));
        assert!(!state.is_empty());
    }
}
