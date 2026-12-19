//! Fullscreen dock layout and height arithmetic (spec section 11.11.3).
//!
//! The dock is the fixed region below the transcript. Its sections always keep
//! this order, and a section with nothing to show keeps zero rows so it never
//! takes height away from the transcript:
//!
//! ```text
//! pending messages
//! status
//! widgets above
//! editor
//! completion list (drawn under the editor's bottom border)
//! widgets below
//! footer
//! ```
//!
//! TUI-03 renders the editor, the completion list, and the two-line footer, and
//! embeds the agent activity in the editor's top border. TUI-09 renders the
//! pending user messages in the first section; an empty (or cleared) pending
//! block keeps zero rows. The standalone status row and extension widgets stay
//! placeholders with zero height: the running/retry/compaction indicator lives
//! on the editor border (see [`super::activity`]), so a separate status row
//! would only duplicate it.
//!
//! The editor grows with its wrapped content up to `max(5, terminal_rows * 30%)`
//! rows, including the two horizontal borders. The dock always leaves at least
//! [`MIN_TRANSCRIPT_ROWS`] row for the transcript, so an 80x24 terminal still
//! shows 19 transcript rows. Terminals shorter than three rows degrade: the
//! footer shrinks to whatever fits and the editor drops its borders rather than
//! drawing a partial frame.

use super::footer;

/// Footer rows reserved by the dock.
pub const FOOTER_ROWS: u16 = footer::ROWS;

/// Transcript rows the dock never takes.
pub const MIN_TRANSCRIPT_ROWS: u16 = 1;

/// Editor rows used by the top and bottom borders.
pub const EDITOR_BORDER_ROWS: u16 = 2;

/// Smallest useful editor block: two borders and one content row.
pub const MIN_EDITOR_ROWS: u16 = EDITOR_BORDER_ROWS + 1;

/// Smallest editor height cap, matching pi's `max(5, rows * 30%)`.
pub const MIN_EDITOR_HEIGHT: u16 = 5;

/// Percentage of the terminal height the editor may use.
pub const EDITOR_HEIGHT_PERCENT: u16 = 30;

/// Completion rows the editor shows under its bottom border.
pub const MAX_COMPLETION_ROWS: u16 = 5;

/// Rows a picker may take: its title, up to [`super::selector::MAX_ROWS`] rows,
/// and the key hint. A picker is the screen's whole focus while it is open, so
/// it is allowed more than the inline completion list.
pub const MAX_SELECTOR_ROWS: u16 = super::selector::MAX_ROWS as u16 + 2;

/// Pending rows the dock gives the queued-message block.
pub const MAX_PENDING_ROWS: u16 = super::pending::MAX_PENDING_ROWS;

/// Horizontal padding inside the editor borders.
pub const EDITOR_PADDING: u16 = 1;

/// One section of the dock, in render order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockSection {
    Pending,
    Status,
    WidgetsAbove,
    Editor,
    Completion,
    WidgetsBelow,
    Footer,
}

/// Row allocation for every dock section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockLayout {
    pub pending: u16,
    pub status: u16,
    pub widgets_above: u16,
    pub editor: u16,
    pub completion: u16,
    pub widgets_below: u16,
    pub footer: u16,
}

impl DockLayout {
    /// Total dock height.
    pub fn height(self) -> u16 {
        self.pending
            + self.status
            + self.widgets_above
            + self.editor
            + self.completion
            + self.widgets_below
            + self.footer
    }

    /// The sections in render order, with their heights.
    pub fn sections(self) -> [(DockSection, u16); 7] {
        [
            (DockSection::Pending, self.pending),
            (DockSection::Status, self.status),
            (DockSection::WidgetsAbove, self.widgets_above),
            (DockSection::Editor, self.editor),
            (DockSection::Completion, self.completion),
            (DockSection::WidgetsBelow, self.widgets_below),
            (DockSection::Footer, self.footer),
        ]
    }

    /// Editor rows available for text.
    ///
    /// A block too short for both borders degrades to content only instead of
    /// drawing a partial frame.
    pub fn editor_content_rows(self) -> u16 {
        if self.editor >= MIN_EDITOR_ROWS {
            self.editor - EDITOR_BORDER_ROWS
        } else {
            self.editor
        }
    }

    /// Whether the editor block is tall enough for its top/bottom borders.
    pub fn editor_has_borders(self) -> bool {
        self.editor >= MIN_EDITOR_ROWS
    }
}

/// Inputs that decide the editor and completion heights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockRequest {
    /// Wrapped editor rows needed by the current buffer.
    pub content_rows: usize,
    /// Overlay rows to show: completion candidates, or a picker's panel.
    pub completion_rows: usize,
    /// Rendered pending-message rows; zero collapses the section.
    pub pending_rows: usize,
    /// The overlay is a picker panel rather than the completion list, so it may
    /// take [`MAX_SELECTOR_ROWS`] rows instead of [`MAX_COMPLETION_ROWS`].
    pub selector: bool,
}

impl DockRequest {
    pub fn new(content_rows: usize, completion_rows: usize) -> Self {
        Self {
            content_rows,
            completion_rows,
            pending_rows: 0,
            selector: false,
        }
    }

    /// The overlay is a picker panel, which may take more rows.
    pub fn with_selector(mut self, selector: bool) -> Self {
        self.selector = selector;
        self
    }

    /// Request rows for the pending-message block.
    pub fn with_pending(mut self, pending_rows: usize) -> Self {
        self.pending_rows = pending_rows;
        self
    }
}

/// Editor height cap for a terminal: `max(5, terminal_rows * 30%)`.
pub fn editor_height_cap(terminal_rows: u16) -> u16 {
    let rows = u32::from(terminal_rows) * u32::from(EDITOR_HEIGHT_PERCENT) / 100;
    (rows as u16).max(MIN_EDITOR_HEIGHT)
}

/// Wanted editor height, borders included, limited by the content.
pub fn editor_height(terminal_rows: u16, content_rows: usize) -> u16 {
    let content = u16::try_from(content_rows.max(1)).unwrap_or(u16::MAX);
    (content + EDITOR_BORDER_ROWS)
        .min(editor_height_cap(terminal_rows))
        .max(MIN_EDITOR_ROWS)
}

/// Content rows an editor gets inside `editor` rows.
pub fn editor_content_width(width: u16) -> u16 {
    width.saturating_sub(EDITOR_PADDING * 2).max(1)
}

/// Terminal rows at or above which the footer keeps both of its lines.
pub const FOOTER_TWO_LINE_ROWS: u16 = 8;

/// Footer rows for a terminal height.
///
/// A very short terminal degrades the footer before the editor: two rows while
/// there is room, one row for the usage/model status on a tight screen, and no
/// footer when not even one row fits. The editor keeps at least one content
/// row because input is the last thing to lose.
pub fn footer_rows(terminal_rows: u16) -> u16 {
    if terminal_rows >= FOOTER_TWO_LINE_ROWS {
        FOOTER_ROWS
    } else if terminal_rows >= 3 {
        1
    } else {
        0
    }
}

/// Split the terminal into transcript fill and dock sections.
///
/// The editor is allocated first, up to its cap and after the single reserved
/// transcript row, so a tight screen keeps the input box and its borders. The
/// footer then takes what is left (two rows, one row, or none; see
/// [`footer_rows`]), followed by pending messages and the completion list. The
/// transcript always keeps [`MIN_TRANSCRIPT_ROWS`], so an empty pending block
/// costs nothing and a full one still leaves the newest transcript row visible.
pub fn dock_layout(height: u16, request: DockRequest) -> DockLayout {
    let total = height.max(1);
    let footer = footer_rows(total);
    let available = total
        .saturating_sub(footer)
        .saturating_sub(MIN_TRANSCRIPT_ROWS);

    let editor = editor_height(total, request.content_rows).min(available);
    let remaining = available.saturating_sub(editor);
    let pending = u16::try_from(request.pending_rows)
        .unwrap_or(u16::MAX)
        .min(MAX_PENDING_ROWS)
        .min(remaining);
    let overlay_cap = if request.selector {
        MAX_SELECTOR_ROWS
    } else {
        MAX_COMPLETION_ROWS
    };
    let completion = u16::try_from(request.completion_rows)
        .unwrap_or(u16::MAX)
        .min(overlay_cap)
        .min(remaining - pending);

    DockLayout {
        pending,
        status: 0,
        widgets_above: 0,
        editor,
        completion,
        widgets_below: 0,
        footer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_sections_keep_their_order() {
        let layout = dock_layout(24, DockRequest::new(1, 2));
        let sections = layout.sections();
        assert_eq!(
            sections.map(|(section, _)| section),
            [
                DockSection::Pending,
                DockSection::Status,
                DockSection::WidgetsAbove,
                DockSection::Editor,
                DockSection::Completion,
                DockSection::WidgetsBelow,
                DockSection::Footer,
            ]
        );
        // An empty pending block takes no height; placeholders stay at zero.
        assert_eq!(layout.pending, 0);
        assert_eq!(layout.status, 0);
        assert_eq!(layout.widgets_above, 0);
        assert_eq!(layout.widgets_below, 0);
        assert_eq!(layout.footer, FOOTER_ROWS);
        assert_eq!(
            sections.iter().map(|(_, rows)| rows).sum::<u16>(),
            layout.height()
        );
    }

    #[test]
    fn an_eighty_by_twenty_four_terminal_keeps_transcript_rows() {
        let layout = dock_layout(24, DockRequest::new(1, 0));
        assert_eq!(layout.footer, 2);
        assert_eq!(layout.editor, MIN_EDITOR_ROWS);
        assert_eq!(layout.completion, 0);
        assert_eq!(24 - layout.height(), 19);
        assert!(24 - layout.height() >= MIN_TRANSCRIPT_ROWS);
    }

    #[test]
    fn small_terminals_still_keep_a_transcript_row() {
        for height in 1..=10u16 {
            let layout = dock_layout(height, DockRequest::new(20, 5));
            assert!(
                height - layout.height() >= MIN_TRANSCRIPT_ROWS.min(height),
                "{height}: {layout:?}"
            );
            assert_eq!(layout.height() + (height - layout.height()), height);
        }
        // At 80x24 the editor cap is 30% and completion fits without touching
        // the transcript.
        let full = dock_layout(24, DockRequest::new(50, 5));
        assert_eq!(full.editor, editor_height_cap(24));
        assert_eq!(full.completion, MAX_COMPLETION_ROWS);
        assert_eq!(24 - full.height(), 10);

        // On a short terminal the completion rows disappear before the
        // transcript loses its last row.
        let squeezed = dock_layout(6, DockRequest::new(50, 5));
        // The editor keeps its borders before the footer keeps both rows.
        assert_eq!(squeezed.footer, 1);
        assert_eq!(squeezed.editor, 4);
        assert_eq!(squeezed.completion, 0);
        assert_eq!(6 - squeezed.height(), MIN_TRANSCRIPT_ROWS);
    }

    #[test]
    fn the_editor_cap_is_thirty_percent_with_a_five_row_floor() {
        assert_eq!(editor_height_cap(1), 5);
        assert_eq!(editor_height_cap(10), 5);
        assert_eq!(editor_height_cap(16), 5);
        assert_eq!(editor_height_cap(24), 7);
        assert_eq!(editor_height_cap(40), 12);

        // Content limits the height; an empty editor still shows one row
        // between both borders.
        assert_eq!(editor_height(40, 0), MIN_EDITOR_ROWS);
        assert_eq!(editor_height(40, 3), 5);
        assert_eq!(editor_height(40, 10), 12);
        assert_eq!(editor_height(40, 100), 12);
        assert_eq!(editor_height(15, 100), 5);
    }

    #[test]
    fn dock_layout_grows_the_editor_with_its_content() {
        let one = dock_layout(40, DockRequest::new(1, 0));
        assert_eq!(one.editor, 3);
        assert_eq!(one.editor_content_rows(), 1);

        let five = dock_layout(40, DockRequest::new(5, 0));
        assert_eq!(five.editor, 7);
        assert_eq!(five.editor_content_rows(), 5);
        assert_eq!(40 - five.height(), 31);

        let capped = dock_layout(24, DockRequest::new(20, 0));
        assert_eq!(capped.editor, 7);
        assert_eq!(capped.editor_content_rows(), 5);
    }

    #[test]
    fn pending_rows_render_above_the_editor_and_collapse_to_zero() {
        let empty = dock_layout(24, DockRequest::new(1, 0));
        assert_eq!(empty.pending, 0);

        let layout = dock_layout(24, DockRequest::new(1, 0).with_pending(3));
        assert_eq!(layout.pending, 3);
        assert_eq!(layout.editor, MIN_EDITOR_ROWS);
        assert_eq!(layout.footer, FOOTER_ROWS);
        assert_eq!(24 - layout.height(), 16);
        assert!(24 - layout.height() >= MIN_TRANSCRIPT_ROWS);

        // The section order is fixed: pending comes before the editor.
        let sections = layout.sections();
        let pending = sections
            .iter()
            .position(|(section, _)| *section == DockSection::Pending)
            .unwrap();
        let editor = sections
            .iter()
            .position(|(section, _)| *section == DockSection::Editor)
            .unwrap();
        assert!(pending < editor);

        // More messages than the cap never eat the whole transcript.
        let capped = dock_layout(40, DockRequest::new(1, 0).with_pending(50));
        assert_eq!(capped.pending, MAX_PENDING_ROWS);
    }

    #[test]
    fn pending_rows_shrink_before_the_transcript_loses_its_last_row() {
        let tight = dock_layout(5, DockRequest::new(20, 0).with_pending(5));
        assert_eq!(tight.pending, 0);
        assert_eq!(5 - tight.height(), MIN_TRANSCRIPT_ROWS);

        // Pending gets rows before the completion list, which is transient.
        let shared = dock_layout(10, DockRequest::new(1, 5).with_pending(2));
        assert_eq!(shared.pending, 2);
        assert!(shared.completion < MAX_COMPLETION_ROWS);
    }

    #[test]
    fn completion_rows_shrink_before_they_push_the_transcript_out() {
        let tall = dock_layout(40, DockRequest::new(1, 9));
        assert_eq!(tall.completion, MAX_COMPLETION_ROWS);
        assert!(40 - tall.height() >= MIN_TRANSCRIPT_ROWS);

        // No room left after the editor: completion rows are dropped, not the
        // transcript.
        let tight = dock_layout(5, DockRequest::new(20, 5));
        assert_eq!(tight.completion, 0);
        assert_eq!(5 - tight.height(), MIN_TRANSCRIPT_ROWS);
    }
}
