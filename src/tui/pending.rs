//! Pending user messages shown at the top of the dock (spec section 11.11.3).
//!
//! This ticket only owns the presentation: the messages arrive through
//! [`super::UiState::pending`] and no follow-up/steering queue is implemented
//! yet (spec section 11.4 still disables input while a turn runs).
//!
//! The block is fully collapsed when there are no messages, so it never takes
//! rows away from the transcript. With messages it shows one header row and one
//! wrapped, numbered row per message, or only the header when the user folds
//! it. Rendering is pure, so the row count used by the dock layout and the
//! snapshot tests come from the same function.

use ratatui::style::{Color, Modifier, Style};

use super::markdown::{self, StyledLine, StyledSpan};

/// Most rows the dock gives the pending block before it truncates.
pub const MAX_PENDING_ROWS: u16 = 6;

/// Pending user messages and their fold state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingState {
    messages: Vec<String>,
    collapsed: bool,
}

impl PendingState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Messages in the order they will be submitted.
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// Replace the queued messages. An empty list collapses the block.
    pub fn set_messages<I, S>(&mut self, messages: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.messages = messages.into_iter().map(Into::into).collect();
        if self.messages.is_empty() {
            self.collapsed = false;
        }
    }

    pub fn push(&mut self, message: impl Into<String>) {
        self.messages.push(message.into());
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.collapsed = false;
    }

    /// Whether the messages are folded into the header row.
    pub fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    pub fn set_collapsed(&mut self, collapsed: bool) {
        self.collapsed = collapsed && !self.messages.is_empty();
    }

    /// Flip the fold state and return it. An empty block never folds.
    pub fn toggle(&mut self) -> bool {
        self.set_collapsed(!self.collapsed);
        self.collapsed
    }

    /// One-line summary used by the header and the collapsed state.
    pub fn summary(&self) -> String {
        let count = self.messages.len();
        let noun = if count == 1 { "message" } else { "messages" };
        format!("pending ({count} {noun})")
    }

    fn header(&self) -> String {
        let marker = if self.collapsed { "▸" } else { "▾" };
        format!("{marker} {}", self.summary())
    }

    /// Render the block at `width` columns.
    ///
    /// An empty state returns no rows at all; a collapsed state returns only
    /// the header row.
    pub fn lines(&self, width: usize) -> Vec<StyledLine> {
        if self.messages.is_empty() {
            return Vec::new();
        }
        let width = width.max(1);
        let mut lines = markdown::plain_lines(&self.header(), width, header_style());
        if self.collapsed {
            return lines;
        }

        let number_style = number_style();
        for (index, message) in self.messages.iter().enumerate() {
            let number = format!("  {}. ", index + 1);
            let hanging = " ".repeat(unicode_width::UnicodeWidthStr::width(number.as_str()));
            let spans = [StyledSpan::plain(message.replace('\t', "    "))];
            lines.extend(markdown::wrap_hanging(
                &spans,
                width,
                &[StyledSpan::styled(number, number_style)],
                &[StyledSpan::styled(hanging, number_style)],
            ));
        }
        lines
    }
}

fn header_style() -> Style {
    Style::default()
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD)
}

fn number_style() -> Style {
    Style::default().fg(Color::DarkGray)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    #[test]
    fn an_empty_pending_block_takes_no_rows() {
        let mut state = PendingState::new();
        assert!(state.is_empty());
        assert_eq!(state.lines(80), Vec::new());
        // Folding is impossible without messages, so the block stays hidden.
        assert!(!state.toggle());
        assert_eq!(state.lines(80), Vec::new());
    }

    #[test]
    fn messages_render_in_order_below_the_header() {
        let mut state = PendingState::new();
        state.set_messages(["first follow-up", "second follow-up"]);
        assert_eq!(
            texts(&state.lines(80)),
            [
                "▾ pending (2 messages)",
                "  1. first follow-up",
                "  2. second follow-up",
            ]
        );
        assert_eq!(state.len(), 2);
        assert_eq!(state.summary(), "pending (2 messages)");
        assert!(!state.is_collapsed());
    }

    #[test]
    fn folding_keeps_only_the_summary_row() {
        let mut state = PendingState::new();
        state.set_messages(["one"]);
        assert!(state.toggle());
        assert!(state.is_collapsed());
        assert_eq!(texts(&state.lines(80)), ["▸ pending (1 message)"]);

        // Adding or clearing messages resets the fold state so a new queue is
        // visible immediately.
        state.push("two");
        assert!(state.is_collapsed());
        assert_eq!(texts(&state.lines(80))[0], "▸ pending (2 messages)");
        state.clear();
        assert!(!state.is_collapsed());
        assert!(state.lines(80).is_empty());
    }

    #[test]
    fn long_messages_wrap_with_a_hanging_number_indent() {
        let mut state = PendingState::new();
        state.set_messages(["word ".repeat(30)]);
        let lines = state.lines(40);
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(line.width() <= 40, "{}", line.text());
        }
        assert!(lines[1].text().starts_with("  1. word"));
        assert!(lines[2].text().starts_with("     word"));
    }

    #[test]
    fn wide_messages_never_overflow() {
        let mut state = PendingState::new();
        state.set_messages(["你好世界 ".repeat(10)]);
        for width in [40, 20, 8] {
            for line in state.lines(width) {
                assert!(line.width() <= width, "{}", line.text());
            }
        }
    }
}
