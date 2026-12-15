//! Viewport mode and fullscreen scroll state (spec section 11.11).
//!
//! [`ViewportMode`] is the resolved `tuiMode`/`--tui-mode` value. Fullscreen is
//! the v0.2 default; Inline keeps the v1 `insert_before` viewport.
//!
//! [`ScrollView`] is the pure scroll model used by the fullscreen transcript:
//! it tracks the absolute top row, whether the view is pinned to the newest
//! content ("follow end"), and the content/viewport heights measured by the
//! last frame. New output keeps the user's position unless the view follows the
//! end, and every operation is clamped to the current scroll range.

/// How the interactive UI presents the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewportMode {
    /// Alternate screen with a transcript that fills the area above the dock.
    #[default]
    Fullscreen,
    /// The v1 inline viewport that commits finished lines to the scrollback.
    Inline,
}

impl ViewportMode {
    /// Parse a `tuiMode` setting or `--tui-mode` value.
    ///
    /// `regular` is pi's legacy name for the inline viewport and maps to
    /// [`ViewportMode::Inline`].
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fullscreen" => Some(Self::Fullscreen),
            "inline" | "regular" => Some(Self::Inline),
            _ => None,
        }
    }

    pub fn is_fullscreen(self) -> bool {
        self == Self::Fullscreen
    }
}

/// Scroll position of a fullscreen transcript.
///
/// `top` is the first content row shown at the top of the viewport. Following
/// the end is a separate flag so newly appended output can move the viewport
/// without changing a user's scrolled position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollView {
    top: usize,
    follow_end: bool,
    content_height: usize,
    viewport_height: usize,
}

/// One-line page step for wheel events. Matches common terminal defaults.
pub const WHEEL_LINES: usize = 3;

/// Vertical extent of the scrollbar thumb inside the transcript viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scrollbar {
    /// First viewport row covered by the thumb.
    pub start: usize,
    /// Number of viewport rows covered by the thumb; always at least one.
    pub len: usize,
}

impl Default for ScrollView {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollView {
    pub fn new() -> Self {
        Self {
            top: 0,
            follow_end: true,
            content_height: 0,
            viewport_height: 0,
        }
    }

    pub fn content_height(&self) -> usize {
        self.content_height
    }

    pub fn viewport_height(&self) -> usize {
        self.viewport_height
    }

    pub fn follow_end(&self) -> bool {
        self.follow_end
    }

    /// First content row shown at the top of the viewport.
    pub fn top(&self) -> usize {
        self.top
    }

    /// Largest possible `top`; zero when the content fits.
    pub fn max_top(&self) -> usize {
        self.content_height.saturating_sub(self.viewport_height)
    }

    /// Distance between the viewport's bottom and the newest content row.
    ///
    /// This is zero while following the end and grows as the user scrolls up or
    /// as new output arrives below a scrolled position.
    pub fn offset_from_bottom(&self) -> usize {
        self.max_top().saturating_sub(self.top)
    }

    /// Recompute the scroll range after a draw or resize.
    ///
    /// Following the end pins the viewport to the newest rows. A scrolled view
    /// keeps its absolute top so new output does not pull it back; shrinking
    /// content only clamps the top into range.
    pub fn set_layout(&mut self, content_height: usize, viewport_height: usize) {
        self.content_height = content_height;
        self.viewport_height = viewport_height;
        if self.max_top() == 0 {
            self.top = 0;
            self.follow_end = true;
        } else if self.follow_end {
            self.top = self.max_top();
        } else {
            self.top = self.top.min(self.max_top());
            // Shrinking content can clamp a scrolled view back to the bottom;
            // resume following so later output stays visible.
            if self.top == self.max_top() {
                self.follow_end = true;
            }
        }
    }

    /// Content rows currently visible, oldest first.
    pub fn visible_range(&self) -> std::ops::Range<usize> {
        let end = self
            .top
            .saturating_add(self.viewport_height)
            .min(self.content_height);
        self.top..end
    }

    /// Scroll up by `rows`; the view stops following the end.
    pub fn scroll_up(&mut self, rows: usize) {
        if rows == 0 {
            return;
        }
        self.follow_end = false;
        self.top = self.top.saturating_sub(rows);
    }

    /// Scroll down by `rows`; reaching the bottom resumes following the end.
    pub fn scroll_down(&mut self, rows: usize) {
        if rows == 0 {
            return;
        }
        self.top = self.top.saturating_add(rows).min(self.max_top());
        if self.top == self.max_top() {
            self.follow_end = true;
        }
    }

    pub fn page_up(&mut self) {
        self.scroll_up(self.page_rows());
    }

    pub fn page_down(&mut self) {
        self.scroll_down(self.page_rows());
    }

    /// Jump to the oldest content.
    pub fn home(&mut self) {
        self.top = 0;
        self.follow_end = self.max_top() == 0;
    }

    /// Jump to the newest content and resume following it.
    pub fn end(&mut self) {
        self.top = self.max_top();
        self.follow_end = true;
    }

    pub fn wheel_up(&mut self) {
        self.scroll_up(WHEEL_LINES);
    }

    pub fn wheel_down(&mut self) {
        self.scroll_down(WHEEL_LINES);
    }

    /// Scrollbar thumb for the current view, or `None` when everything fits.
    pub fn scrollbar(&self) -> Option<Scrollbar> {
        let max_top = self.max_top();
        if max_top == 0 || self.viewport_height == 0 {
            return None;
        }
        // Thumb length is proportional to the visible fraction. Integer math
        // keeps it deterministic across platforms.
        let len = (self.viewport_height * self.viewport_height / self.content_height)
            .max(1)
            .min(self.viewport_height);
        let start = if self.viewport_height == len {
            0
        } else {
            self.top * (self.viewport_height - len) / max_top
        };
        Some(Scrollbar { start, len })
    }

    fn page_rows(&self) -> usize {
        self.viewport_height.max(1)
    }
}

/// Row allocation of the fullscreen root layout.
///
/// The transcript fills everything above the dock; the dock holds the
/// completion overlay, editor, and status until TUI-03 replaces its internals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullscreenLayout {
    pub transcript: u16,
    pub completion: u16,
    pub editor: u16,
    pub status: u16,
}

impl FullscreenLayout {
    pub fn dock(self) -> u16 {
        self.completion + self.editor + self.status
    }

    pub fn total(self) -> u16 {
        self.transcript + self.dock()
    }
}

/// Split the fullscreen height into transcript fill and a shrinking dock.
///
/// The transcript always keeps at least one row when the terminal is tall
/// enough for a status line, and the dock never exceeds the remaining rows.
pub fn fullscreen_layout(
    height: u16,
    editor_lines: usize,
    completion_lines: usize,
) -> FullscreenLayout {
    let total = height.max(1);
    let status = u16::from(total >= 3);
    let available = total.saturating_sub(status);
    let min_transcript = u16::from(total >= 2);
    let max_dock = available.saturating_sub(min_transcript);

    let completion = (completion_lines.min(5) as u16).min(max_dock.saturating_sub(1));
    let editor_capacity = max_dock.saturating_sub(completion);
    let editor = (editor_lines.max(1) as u16)
        .min(super::editor::MAX_EDITOR_LINES as u16)
        .min(editor_capacity);
    let dock = completion + editor + status;

    FullscreenLayout {
        transcript: total.saturating_sub(dock),
        completion,
        editor,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_mode_values_map_to_the_two_viewports() {
        assert_eq!(
            ViewportMode::parse("fullscreen"),
            Some(ViewportMode::Fullscreen)
        );
        assert_eq!(ViewportMode::parse("inline"), Some(ViewportMode::Inline));
        assert_eq!(ViewportMode::parse("regular"), Some(ViewportMode::Inline));
        assert_eq!(ViewportMode::parse("FULLSCREEN"), None);
        assert_eq!(ViewportMode::parse(""), None);
        assert_eq!(ViewportMode::default(), ViewportMode::Fullscreen);
        assert!(ViewportMode::Fullscreen.is_fullscreen());
        assert!(!ViewportMode::Inline.is_fullscreen());
    }

    #[test]
    fn a_new_view_follows_the_end() {
        let mut scroll = ScrollView::new();
        assert!(scroll.follow_end);
        scroll.set_layout(100, 10);
        assert_eq!(scroll.top(), 90);
        assert_eq!(scroll.offset_from_bottom(), 0);
        assert_eq!(scroll.visible_range(), 90..100);
    }

    #[test]
    fn new_output_follows_the_end_until_the_user_scrolls_up() {
        let mut scroll = ScrollView::new();
        scroll.set_layout(100, 10);
        scroll.set_layout(120, 10);
        assert_eq!(scroll.top(), 110);
        assert!(scroll.follow_end);

        scroll.scroll_up(5);
        assert!(!scroll.follow_end);
        assert_eq!(scroll.top(), 105);
        assert_eq!(scroll.offset_from_bottom(), 5);

        // New output must not pull a scrolled viewport back to the end.
        scroll.set_layout(140, 10);
        assert_eq!(scroll.top(), 105);
        assert_eq!(scroll.offset_from_bottom(), 25);
        assert_eq!(scroll.visible_range(), 105..115);
    }

    #[test]
    fn scrolling_back_to_the_bottom_resumes_following() {
        let mut scroll = ScrollView::new();
        scroll.set_layout(30, 10);
        scroll.scroll_up(7);
        assert_eq!(scroll.top(), 13);
        scroll.scroll_down(2);
        assert_eq!(scroll.top(), 15);
        assert!(!scroll.follow_end);

        scroll.scroll_down(100);
        assert_eq!(scroll.top(), 20);
        assert_eq!(scroll.offset_from_bottom(), 0);
        assert!(scroll.follow_end);

        // The next output continues to follow.
        scroll.set_layout(40, 10);
        assert_eq!(scroll.top(), 30);
    }

    #[test]
    fn page_steps_use_the_viewport_height() {
        let mut scroll = ScrollView::new();
        scroll.set_layout(100, 10);
        scroll.page_up();
        assert_eq!(scroll.top(), 80);
        scroll.page_up();
        assert_eq!(scroll.top(), 70);
        scroll.page_down();
        assert_eq!(scroll.top(), 80);
        assert!(!scroll.follow_end);
        scroll.page_down();
        assert_eq!(scroll.top(), 90);
        assert!(scroll.follow_end);

        // A viewport of one row still pages by one row.
        let mut single = ScrollView::new();
        single.set_layout(5, 1);
        single.page_up();
        assert_eq!(single.top(), 3);
    }

    #[test]
    fn home_and_end_jump_to_the_scroll_extremes() {
        let mut scroll = ScrollView::new();
        scroll.set_layout(100, 10);
        scroll.home();
        assert_eq!(scroll.top(), 0);
        assert_eq!(scroll.offset_from_bottom(), 90);
        assert!(!scroll.follow_end);

        scroll.end();
        assert_eq!(scroll.top(), 90);
        assert!(scroll.follow_end);
    }

    #[test]
    fn wheel_events_scroll_three_lines() {
        let mut scroll = ScrollView::new();
        scroll.set_layout(100, 10);
        scroll.wheel_up();
        assert_eq!(scroll.top(), 87);
        scroll.wheel_down();
        assert_eq!(scroll.top(), 90);
        assert!(scroll.follow_end);
    }

    #[test]
    fn the_view_is_clamped_when_content_shrinks() {
        let mut scroll = ScrollView::new();
        scroll.set_layout(100, 10);
        scroll.scroll_up(40);
        assert_eq!(scroll.top(), 50);

        scroll.set_layout(60, 10);
        assert_eq!(scroll.top(), 50);
        // Exactly at the new bottom: following resumes.
        assert!(scroll.follow_end);
        scroll.set_layout(50, 10);
        assert_eq!(scroll.top(), 40);
        assert_eq!(scroll.offset_from_bottom(), 0);
        assert!(scroll.follow_end);
        scroll.scroll_up(5);
        scroll.set_layout(20, 10);
        assert_eq!(scroll.top(), 10);
        assert_eq!(scroll.visible_range(), 10..20);

        scroll.set_layout(4, 10);
        assert_eq!(scroll.top(), 0);
        assert_eq!(scroll.offset_from_bottom(), 0);
        assert!(scroll.follow_end);
        assert_eq!(scroll.visible_range(), 0..4);
    }

    #[test]
    fn the_scrollbar_tracks_the_position_proportionally() {
        let mut scroll = ScrollView::new();
        // Content fits: no scrollbar.
        scroll.set_layout(8, 10);
        assert_eq!(scroll.scrollbar(), None);

        scroll.set_layout(100, 10);
        let bottom = scroll.scrollbar().unwrap();
        assert_eq!(bottom.len, 1);
        assert_eq!(bottom.start, 9);

        scroll.home();
        let top = scroll.scrollbar().unwrap();
        assert_eq!(top.start, 0);
        assert_eq!(top.len, 1);

        scroll.end();
        scroll.scroll_up(45);
        let middle = scroll.scrollbar().unwrap();
        assert_eq!(middle.start, 4);
        assert_eq!(middle.len, 1);

        // A viewport showing half the content gets a half-height thumb.
        let mut tall = ScrollView::new();
        tall.set_layout(20, 10);
        tall.home();
        assert_eq!(tall.scrollbar(), Some(Scrollbar { start: 0, len: 5 }));
        tall.end();
        assert_eq!(tall.scrollbar(), Some(Scrollbar { start: 5, len: 5 }));
    }

    #[test]
    fn fullscreen_layout_fills_the_area_above_the_dock() {
        let layout = fullscreen_layout(40, 1, 0);
        assert_eq!(
            layout,
            FullscreenLayout {
                transcript: 38,
                completion: 0,
                editor: 1,
                status: 1,
            }
        );
        assert_eq!(layout.total(), 40);

        let tall_editor = fullscreen_layout(24, 20, 0);
        assert_eq!(tall_editor.transcript + tall_editor.dock(), 24);
        assert_eq!(tall_editor.editor, 6);
        assert_eq!(tall_editor.transcript, 17);

        let with_completion = fullscreen_layout(24, 1, 9);
        assert_eq!(with_completion.completion, 5);
        assert_eq!(with_completion.total(), 24);
        assert!(with_completion.transcript >= 1);
    }

    #[test]
    fn fullscreen_layout_degrades_for_tiny_terminals() {
        assert_eq!(
            fullscreen_layout(1, 1, 0),
            FullscreenLayout {
                transcript: 0,
                completion: 0,
                editor: 1,
                status: 0,
            }
        );
        assert_eq!(
            fullscreen_layout(2, 5, 0),
            FullscreenLayout {
                transcript: 1,
                completion: 0,
                editor: 1,
                status: 0,
            }
        );
        let three = fullscreen_layout(3, 5, 5);
        assert_eq!(three.total(), 3);
        assert_eq!(three.status, 1);
        assert_eq!(three.editor, 1);
        assert_eq!(three.transcript, 1);
        assert_eq!(three.completion, 0);
    }
}
