//! Fullscreen thinking and status blocks (spec sections 11.6 and 11.11.2).
//!
//! Thinking is a Markdown block drawn in gray italics and can be collapsed per
//! block. Collapse state lives in [`ThinkingState`], keyed by the transcript
//! block id, so a streaming block keeps its state while its text grows.
//!
//! Status blocks give `error`, `aborted`, `length`/truncated, `warning`, and
//! `info` one dedicated style each. The renderers here are pure: they only map
//! a block kind and its text to [`StyledLine`]s, so every rule is unit-tested
//! without a terminal.

use std::collections::BTreeMap;

use ratatui::style::{Modifier, Style};

use super::markdown::{self, StyledLine, StyledSpan};
use super::theme::DARK;
use super::transcript::LineKind;

/// Marker that prefixes an expanded thinking block.
///
/// The block has no header row: the marker is only used by the collapsed
/// summary, matching the `▸`/`▾` convention of the loaded-resources block.
pub const THINKING_COLLAPSED: &str = "▸ thinking";

/// Gray italic style of a thinking block (spec section 11.6).
pub fn thinking_style() -> Style {
    DARK.thinking()
}

/// Per-block collapse state for thinking blocks.
///
/// Entries are keyed by the transcript block id, never by position, so a block
/// that is still streaming keeps its collapsed/expanded state as deltas arrive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThinkingState {
    collapsed: BTreeMap<usize, bool>,
}

impl ThinkingState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `block` is collapsed. Blocks default to expanded.
    pub fn is_collapsed(&self, block: usize) -> bool {
        self.collapsed.get(&block).copied().unwrap_or(false)
    }

    /// Set the collapse state of `block` and return it.
    pub fn set(&mut self, block: usize, collapsed: bool) -> bool {
        self.collapsed.insert(block, collapsed);
        collapsed
    }

    /// Flip the collapse state of `block` and return the new state.
    pub fn toggle(&mut self, block: usize) -> bool {
        let collapsed = !self.is_collapsed(block);
        self.set(block, collapsed)
    }

    /// Number of blocks with a recorded state.
    pub fn len(&self) -> usize {
        self.collapsed.len()
    }

    /// Recorded collapse states as `(block id, collapsed)` pairs.
    ///
    /// The Fullscreen document cache compares this small snapshot to decide
    /// whether a collapse toggle invalidates the cached layout.
    pub fn entries(&self) -> Vec<(usize, bool)> {
        self.collapsed
            .iter()
            .map(|(block, collapsed)| (*block, *collapsed))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.collapsed.is_empty()
    }
}

/// Render a thinking block as gray italic Markdown, or as a one-line summary
/// when it is collapsed.
pub fn thinking(text: &str, width: usize, collapsed: bool) -> Vec<StyledLine> {
    let width = width.max(1);
    let style = thinking_style();
    if collapsed {
        let lines = non_empty_lines(text);
        let count = if lines == 1 {
            "1 line".to_string()
        } else {
            format!("{lines} lines")
        };
        return markdown::plain_lines(&format!("{THINKING_COLLAPSED} ({count})"), width, style);
    }
    markdown::render_with_base(text, width, style)
}

fn non_empty_lines(text: &str) -> usize {
    text.split('\n')
        .filter(|part| !part.trim().is_empty())
        .count()
}

/// Marker drawn in front of a status block, or `None` for `info`.
pub fn status_marker(kind: LineKind) -> Option<&'static str> {
    match kind {
        LineKind::Error => Some("✗"),
        LineKind::Truncated => Some("…"),
        LineKind::Aborted => Some("■"),
        LineKind::Warning => Some("!"),
        _ => None,
    }
}

/// Title row of a compaction or branch summary block.
pub fn summary_title(kind: LineKind) -> Option<&'static str> {
    match kind {
        LineKind::Compaction => Some("compacted context"),
        LineKind::BranchSummary => Some("branch summary"),
        _ => None,
    }
}

/// Color of one summary block kind.
pub fn summary_style(kind: LineKind) -> Style {
    match kind {
        LineKind::Compaction => DARK.summary_compaction(),
        LineKind::BranchSummary => DARK.summary_branch(),
        _ => DARK.text(),
    }
}

/// Text of a summary block: the title row followed by the stored summary.
pub fn summary_text(kind: LineKind, summary: &str) -> String {
    match summary_title(kind) {
        Some(title) => format!("▸ {title}\n\n{summary}"),
        None => summary.to_string(),
    }
}

/// Render a replayed compaction or branch summary block.
pub fn summary(kind: LineKind, text: &str, width: usize) -> Vec<StyledLine> {
    markdown::render_with_base(text, width.max(1), summary_style(kind))
}

/// Color of one status block kind.
pub fn status_style(kind: LineKind) -> Style {
    match kind {
        LineKind::Error | LineKind::Truncated => DARK.error(),
        LineKind::Aborted | LineKind::Warning => DARK.warning(),
        LineKind::Info => DARK.info(),
        _ => DARK.text(),
    }
}

/// Whether `kind` is rendered as a dedicated Fullscreen status block.
pub fn is_status(kind: LineKind) -> bool {
    matches!(
        kind,
        LineKind::Info
            | LineKind::Warning
            | LineKind::Error
            | LineKind::Aborted
            | LineKind::Truncated
    )
}

/// Render a status block: a colored marker plus the wrapped text.
///
/// Continuation rows are indented under the marker so a multi-line error keeps
/// a readable left edge. `info` has no marker and keeps its Inline text shape.
pub fn status(kind: LineKind, text: &str, width: usize) -> Vec<StyledLine> {
    let width = width.max(1);
    let style = status_style(kind);
    let marker = status_marker(kind);
    let mut lines = Vec::new();

    for (index, part) in text.split('\n').enumerate() {
        let part = part.trim_end_matches('\r');
        if part.is_empty() {
            lines.push(StyledLine::blank());
            continue;
        }
        let marker_prefix: Vec<StyledSpan> = match marker {
            Some(marker) if index == 0 => vec![StyledSpan::styled(
                format!("{marker} "),
                style.add_modifier(Modifier::BOLD),
            )],
            _ => Vec::new(),
        };
        let hanging = if marker.is_some() {
            vec![StyledSpan::styled("  ", style)]
        } else {
            Vec::new()
        };
        // The first source line carries the marker; later lines of the same
        // block align under it as continuation rows.
        let first_prefix = if index == 0 { &marker_prefix } else { &hanging };
        let spans = vec![StyledSpan::styled(part, style)];
        lines.extend(markdown::wrap_hanging(
            &spans,
            width,
            first_prefix,
            &hanging,
        ));
    }

    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    #[test]
    fn expanded_thinking_is_markdown_in_gray_italics() {
        let lines = thinking("why **bold** and `code`\n\n- one\n- two", 40, false);
        assert_eq!(texts(&lines), ["why bold and code", "", "• one", "• two"]);
        for line in &lines {
            for span in &line.spans {
                assert!(
                    span.style.add_modifier.contains(Modifier::ITALIC),
                    "{span:?}"
                );
                if span.style.fg != DARK.inline_code().fg {
                    assert_eq!(span.style.fg, DARK.thinking().fg, "{span:?}");
                }
            }
        }
        // Structure is layered on top of the thinking base style.
        assert!(lines[0].spans.iter().any(|span| {
            span.text == "bold"
                && span.style.add_modifier.contains(Modifier::BOLD)
                && span.style.add_modifier.contains(Modifier::ITALIC)
        }));
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|span| span.text == "code" && span.style.fg == DARK.inline_code().fg)
        );
    }

    #[test]
    fn collapsed_thinking_is_one_dim_summary_line() {
        let lines = thinking("one\ntwo\n\nthree", 40, true);
        assert_eq!(texts(&lines), ["▸ thinking (3 lines)"]);
        assert_eq!(lines[0].spans[0].style.fg, DARK.thinking().fg);
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::ITALIC)
        );

        assert_eq!(texts(&thinking("only", 40, true)), ["▸ thinking (1 line)"]);
        assert!(thinking("", 40, false).is_empty());
    }

    #[test]
    fn thinking_wraps_inside_narrow_widths() {
        for width in [40, 20] {
            let lines = thinking(&"word ".repeat(30), width, false);
            for line in &lines {
                assert!(line.width() <= width, "{}", line.text());
            }
            let collapsed = thinking(&"word ".repeat(30), width, true);
            assert!(collapsed[0].width() <= width);
        }
    }

    #[test]
    fn status_blocks_have_a_marker_color_and_wrapped_hanging_indent() {
        let error = status(
            LineKind::Error,
            "error: a long provider failure that must wrap on narrow terminals",
            40,
        );
        assert_eq!(error[0].text(), "✗ error: a long provider failure that");
        assert_eq!(error[0].spans[0].style.fg, DARK.error().fg);
        assert!(error.len() > 1);
        for line in &error {
            assert!(line.width() <= 40, "{}", line.text());
        }
        // Continuation rows align under the marker instead of repeating it.
        assert_eq!(error[1].text(), "  must wrap on narrow terminals");

        let warning = status(LineKind::Warning, "warning: kept the old file", 40);
        assert_eq!(warning[0].text(), "! warning: kept the old file");
        assert_eq!(warning[0].spans[0].style.fg, DARK.warning().fg);

        let aborted = status(LineKind::Aborted, "aborted", 40);
        assert_eq!(aborted[0].text(), "■ aborted");
        assert_eq!(aborted[0].spans[0].style.fg, DARK.warning().fg);

        let truncated = status(LineKind::Truncated, "response was truncated", 40);
        assert_eq!(truncated[0].text(), "… response was truncated");
        assert_eq!(truncated[0].spans[0].style.fg, DARK.error().fg);

        // `info` keeps the Inline text shape: no marker, green text.
        let info = status(LineKind::Info, "context 12%", 40);
        assert_eq!(texts(&info), ["context 12%"]);
        assert_eq!(info[0].spans[0].style.fg, DARK.info().fg);
    }

    #[test]
    fn status_blocks_keep_empty_rows_between_paragraphs() {
        let lines = status(LineKind::Warning, "first\n\nsecond", 40);
        assert_eq!(texts(&lines), ["! first", "", "  second"]);
    }

    #[test]
    fn thinking_state_is_keyed_by_block_not_by_position() {
        let mut state = ThinkingState::new();
        assert!(!state.is_collapsed(7));

        // Collapsing the block keeps the state while the block grows.
        assert!(state.toggle(7));
        assert!(state.is_collapsed(7));
        assert!(!state.is_collapsed(8));

        state.set(8, true);
        assert_eq!(state.len(), 2);
        // Un-collapsing one block leaves the other alone.
        assert!(!state.toggle(7));
        assert!(!state.is_collapsed(7));
        assert!(state.is_collapsed(8));
    }
}
