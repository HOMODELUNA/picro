//! Central color and style tokens for the TUI (spec section 11.11).
//!
//! Every renderer (Inline and Fullscreen) gets its colors from this module, so
//! the palette lives in one place instead of scattered `Color::` literals. The
//! tokens are named by role, not by color: `warning` stays yellow, but a
//! renderer never depends on that.
//!
//! [`Theme::NO_COLOR`] drops every foreground and background while keeping
//! text modifiers, block structure, markers, borders, and alignment. Renderers
//! that already receive a `no_color` flag convert their final [`Style`] through
//! [`Theme::apply`], so the `NO_COLOR` decision also lives here.

use ratatui::style::{Color, Modifier, Style};

/// One token palette. The only difference between the two variants is whether
/// color values are emitted at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Theme {
    plain: bool,
}

/// The default colored palette.
pub const DARK: Theme = Theme { plain: false };

/// The `NO_COLOR` palette: no foreground or background colors.
pub const NO_COLOR: Theme = Theme { plain: true };

impl Theme {
    /// Pick the palette for the `NO_COLOR` flag.
    pub const fn new(no_color: bool) -> Self {
        Self { plain: no_color }
    }

    pub const fn is_plain(self) -> bool {
        self.plain
    }

    /// Strip colors from a style while keeping its modifiers.
    ///
    /// Structure (borders, markers, alignment) is glyph and layout driven, so
    /// it survives untouched.
    pub fn apply(self, style: Style) -> Style {
        if self.plain {
            Style::new()
                .add_modifier(style.add_modifier)
                .remove_modifier(style.sub_modifier)
        } else {
            style
        }
    }

    /// Background style for one fill color, or a plain style under
    /// `NO_COLOR`.
    pub fn background(self, color: Color) -> Style {
        self.apply(Style::default().bg(color))
    }

    fn token(self, color: Color) -> Style {
        self.apply(Style::default().fg(color))
    }

    fn emphasized(self, color: Color) -> Style {
        self.apply(Style::default().fg(color).add_modifier(Modifier::BOLD))
    }

    // Text tokens.

    /// Normal assistant and transcript text.
    pub fn text(self) -> Style {
        Style::default()
    }

    /// Dimmed chrome: borders, hints, markers, and status rows.
    pub fn muted(self) -> Style {
        self.token(Color::DarkGray)
    }

    /// A user message: bold, plus [`Theme::user_background`] in Fullscreen.
    pub fn user(self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }

    /// Fill behind a Fullscreen user message block.
    ///
    /// The block renderer stores this value on the line; the draw boundary
    /// converts it through [`Theme::background`], which drops it under
    /// `NO_COLOR`.
    pub fn user_background(self) -> Color {
        Color::DarkGray
    }

    /// Assistant message text.
    pub fn assistant(self) -> Style {
        self.text()
    }

    /// A block title or heading: bold, no color change.
    pub fn title(self) -> Style {
        Style::default().add_modifier(Modifier::BOLD)
    }

    /// Thinking text: dim and italic.
    pub fn thinking(self) -> Style {
        self.apply(
            Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
        )
    }

    // Tool card tokens.

    /// A tool that is still running.
    pub fn tool_pending(self) -> Style {
        self.token(Color::Yellow)
    }

    /// A tool that finished successfully.
    pub fn tool_success(self) -> Style {
        self.token(Color::Green)
    }

    /// A tool that failed.
    pub fn tool_error(self) -> Style {
        self.token(Color::Red)
    }

    /// Header fill of a pending tool card.
    pub fn tool_pending_background(self) -> Color {
        Color::Yellow
    }

    /// Header fill of a successful tool card.
    pub fn tool_success_background(self) -> Color {
        Color::Indexed(22)
    }

    /// Header fill of a failed tool card.
    pub fn tool_error_background(self) -> Color {
        Color::Red
    }

    /// Header text on a pending card.
    pub fn on_tool_pending(self) -> Color {
        Color::Black
    }

    /// Header text on a successful card.
    pub fn on_tool_success(self) -> Color {
        Color::White
    }

    /// Header text on a failed card.
    pub fn on_tool_error(self) -> Color {
        Color::White
    }

    // Diff tokens.

    /// An added diff row.
    pub fn diff_add(self) -> Style {
        self.token(Color::Green)
    }

    /// A removed diff row.
    pub fn diff_remove(self) -> Style {
        self.token(Color::Red)
    }

    /// An unchanged diff row or its line number.
    pub fn diff_context(self) -> Style {
        self.token(Color::DarkGray)
    }

    /// A unified-patch hunk header (`@@`).
    pub fn diff_hunk(self) -> Style {
        self.emphasized(Color::Cyan)
    }

    // Status tokens.

    /// Informational text.
    pub fn info(self) -> Style {
        self.token(Color::Green)
    }

    /// A warning or an aborted turn.
    pub fn warning(self) -> Style {
        self.token(Color::Yellow)
    }

    /// An error or a truncated response.
    pub fn error(self) -> Style {
        self.token(Color::Red)
    }

    /// A successful outcome that is reported as text.
    pub fn success(self) -> Style {
        self.token(Color::Green)
    }

    // Code and link tokens.

    /// Fenced code block text.
    pub fn code_block(self) -> Style {
        self.token(Color::DarkGray)
    }

    /// Inline `` `code` `` runs.
    pub fn inline_code(self) -> Style {
        self.token(Color::Cyan)
    }

    /// Link text (the URL itself is never shown on narrow terminals).
    pub fn link(self) -> Style {
        self.apply(
            Style::default()
                .fg(Color::Blue)
                .add_modifier(Modifier::UNDERLINED),
        )
    }

    // Chrome tokens.

    /// Editor borders and the scrollbar track.
    pub fn border(self) -> Style {
        self.token(Color::DarkGray)
    }

    /// The scrollbar thumb.
    pub fn scrollbar_thumb(self) -> Style {
        self.token(Color::Gray)
    }

    /// The selected completion candidate.
    pub fn completion_selected(self) -> Style {
        self.emphasized(Color::Yellow)
    }

    /// The completion candidate description.
    pub fn completion_description(self) -> Style {
        self.token(Color::DarkGray)
    }

    /// A list marker (`•`, `1.`) or the pending-message number.
    pub fn list_marker(self) -> Style {
        self.token(Color::DarkGray)
    }

    /// The pending-message block header.
    pub fn pending_header(self) -> Style {
        self.emphasized(Color::Yellow)
    }

    /// A replayed compaction summary.
    pub fn summary_compaction(self) -> Style {
        self.token(Color::Magenta)
    }

    /// A replayed branch summary.
    pub fn summary_branch(self) -> Style {
        self.token(Color::Cyan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_colored_theme_uses_foregrounds_and_backgrounds() {
        let theme = Theme::new(false);
        assert_eq!(theme, DARK);
        assert!(!theme.is_plain());
        assert_eq!(theme.muted().fg, Some(Color::DarkGray));
        assert_eq!(theme.warning().fg, Some(Color::Yellow));
        assert_eq!(theme.error().fg, Some(Color::Red));
        assert_eq!(theme.info().fg, Some(Color::Green));
        assert_eq!(theme.success().fg, Some(Color::Green));
        assert_eq!(theme.inline_code().fg, Some(Color::Cyan));
        assert_eq!(theme.diff_add().fg, Some(Color::Green));
        assert_eq!(theme.diff_remove().fg, Some(Color::Red));
        assert_eq!(theme.diff_context().fg, Some(Color::DarkGray));
        assert_eq!(theme.tool_pending_background(), Color::Yellow);
        assert_eq!(theme.tool_success_background(), Color::Indexed(22));
        assert_eq!(theme.tool_error_background(), Color::Red);
        assert_eq!(theme.background(Color::DarkGray).bg, Some(Color::DarkGray));
    }

    #[test]
    fn no_color_drops_colors_but_keeps_modifiers() {
        let theme = Theme::new(true);
        assert_eq!(theme, NO_COLOR);
        assert!(theme.is_plain());

        for style in [
            theme.text(),
            theme.muted(),
            theme.user(),
            theme.assistant(),
            theme.thinking(),
            theme.tool_pending(),
            theme.tool_success(),
            theme.tool_error(),
            theme.diff_add(),
            theme.diff_remove(),
            theme.diff_context(),
            theme.diff_hunk(),
            theme.info(),
            theme.warning(),
            theme.error(),
            theme.success(),
            theme.code_block(),
            theme.inline_code(),
            theme.link(),
            theme.border(),
            theme.scrollbar_thumb(),
            theme.completion_selected(),
            theme.completion_description(),
            theme.list_marker(),
            theme.pending_header(),
            theme.summary_compaction(),
            theme.summary_branch(),
        ] {
            assert_eq!(style.fg, None, "{style:?}");
            assert_eq!(style.bg, None, "{style:?}");
        }

        // Modifiers survive, so emphasis, italics, and underline still read.
        assert!(theme.user().add_modifier.contains(Modifier::BOLD));
        assert!(theme.thinking().add_modifier.contains(Modifier::ITALIC));
        assert!(theme.link().add_modifier.contains(Modifier::UNDERLINED));
        assert!(theme.diff_hunk().add_modifier.contains(Modifier::BOLD));
        assert_eq!(theme.background(Color::Red), Style::default());
    }

    #[test]
    fn apply_keeps_structure_only_in_the_plain_theme() {
        let colored = Style::default().fg(Color::Red).add_modifier(Modifier::BOLD);
        assert_eq!(Theme::new(false).apply(colored), colored);

        let plain = Theme::new(true).apply(colored);
        assert_eq!(plain.fg, None);
        assert_eq!(plain.bg, None);
        assert!(plain.add_modifier.contains(Modifier::BOLD));
    }
}
