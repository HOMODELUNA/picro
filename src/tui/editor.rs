//! Multiline editor: grapheme-aware cursor movement, history, and the visual
//! wrapping used by the renderer (spec section 11.3).
//!
//! The editor is pure data with no terminal dependency so a future fullscreen
//! viewport can reuse it unchanged. Cursor columns count graphemes; display
//! columns are computed with `unicode-width` only when rendering.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Maximum number of editor rows shown at once (spec section 11.2).
pub const MAX_EDITOR_LINES: usize = 6;

/// Multiline input buffer with a grapheme cursor and shell-like history.
#[derive(Debug, Clone)]
pub struct Editor {
    /// One entry per logical line, one `String` per grapheme.
    lines: Vec<Vec<String>>,
    row: usize,
    col: usize,
    history: Vec<String>,
    history_index: Option<usize>,
    /// Text that was in the editor when history navigation started.
    draft: String,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

/// The token immediately before the editor cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// Grapheme column where the token starts on the current row.
    pub start: usize,
    pub text: String,
}

/// Visible editor content and cursor for one frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorView {
    /// Physical rows to draw, starting at `offset`.
    pub lines: Vec<String>,
    /// Index of the first visible row in the wrapped buffer.
    pub offset: usize,
    /// Number of wrapped rows in the whole buffer.
    pub total: usize,
    /// Cursor row relative to the first visible row.
    pub cursor_row: usize,
    /// Cursor display column.
    pub cursor_col: u16,
}

impl EditorView {
    /// Wrapped rows hidden above the visible window.
    pub fn hidden_above(&self) -> usize {
        self.offset
    }

    /// Wrapped rows hidden below the visible window.
    pub fn hidden_below(&self) -> usize {
        self.total
            .saturating_sub(self.offset)
            .saturating_sub(self.lines.len())
    }
}

impl Editor {
    pub fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
            row: 0,
            col: 0,
            history: Vec::new(),
            history_index: None,
            draft: String::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.concat())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Replace the buffer and put the cursor at the end.
    pub fn set_text(&mut self, text: &str) {
        let normalized = normalize_newlines(text);
        self.lines = normalized
            .split('\n')
            .map(|line| line.graphemes(true).map(str::to_string).collect())
            .collect();
        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }
        self.row = self.lines.len() - 1;
        self.col = self.lines[self.row].len();
        self.history_index = None;
    }

    /// Take the buffer and reset it to empty (Enter/send).
    pub fn take_text(&mut self) -> String {
        let text = self.text();
        self.reset_buffer();
        self.history_index = None;
        text
    }

    /// Reset the buffer without touching history.
    pub fn clear(&mut self) {
        self.reset_buffer();
        self.history_index = None;
        self.draft.clear();
    }

    fn reset_buffer(&mut self) {
        self.lines = vec![Vec::new()];
        self.row = 0;
        self.col = 0;
    }

    /// Insert pasted or typed text. Newlines create new logical lines and never
    /// trigger sending or completion.
    pub fn insert_text(&mut self, text: &str) {
        let normalized = normalize_newlines(text);
        for (index, part) in normalized.split('\n').enumerate() {
            if index > 0 {
                self.insert_newline();
            }
            for grapheme in part.graphemes(true) {
                self.lines[self.row].insert(self.col, grapheme.to_string());
                self.col += 1;
            }
        }
    }

    pub fn insert_newline(&mut self) {
        let tail = self.lines[self.row].split_off(self.col);
        self.lines.insert(self.row + 1, tail);
        self.row += 1;
        self.col = 0;
    }

    /// Backspace: delete the grapheme before the cursor, or join with the
    /// previous line at the start of a line.
    pub fn backspace(&mut self) {
        if self.col > 0 {
            self.lines[self.row].remove(self.col - 1);
            self.col -= 1;
        } else if self.row > 0 {
            let current = self.lines.remove(self.row);
            self.row -= 1;
            self.col = self.lines[self.row].len();
            self.lines[self.row].extend(current);
        }
    }

    /// Delete: remove the grapheme at the cursor, or join the next line at the
    /// end of a line.
    pub fn delete(&mut self) {
        if self.col < self.lines[self.row].len() {
            self.lines[self.row].remove(self.col);
        } else if self.row + 1 < self.lines.len() {
            let next = self.lines.remove(self.row + 1);
            self.lines[self.row].extend(next);
        }
    }

    pub fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.lines[self.row].len();
        }
    }

    pub fn move_right(&mut self) {
        if self.col < self.lines[self.row].len() {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }

    pub fn home(&mut self) {
        self.col = 0;
    }

    pub fn end(&mut self) {
        self.col = self.lines[self.row].len();
    }

    /// Ctrl+A: start of the current logical line.
    pub fn line_start(&mut self) {
        self.col = 0;
    }

    /// Ctrl+E: end of the current logical line.
    pub fn line_end(&mut self) {
        self.col = self.lines[self.row].len();
    }

    /// Ctrl+U: delete from the cursor to the start of the line.
    pub fn kill_to_line_start(&mut self) {
        self.lines[self.row].drain(..self.col);
        self.col = 0;
    }

    /// Ctrl+K: delete from the cursor to the end of the line.
    pub fn kill_to_line_end(&mut self) {
        self.lines[self.row].truncate(self.col);
    }

    /// Ctrl+W: delete the word before the cursor.
    pub fn delete_word_before(&mut self) {
        let is_space = |grapheme: &str| grapheme.chars().all(char::is_whitespace);
        while self.col > 0 && is_space(&self.lines[self.row][self.col - 1]) {
            self.lines[self.row].remove(self.col - 1);
            self.col -= 1;
        }
        while self.col > 0 && !is_space(&self.lines[self.row][self.col - 1]) {
            self.lines[self.row].remove(self.col - 1);
            self.col -= 1;
        }
    }

    /// Record a submitted message in history, dropping consecutive duplicates.
    pub fn push_history(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.history.last().map(String::as_str) != Some(text) {
            self.history.push(text.to_string());
        }
        self.history_index = None;
        self.draft.clear();
    }

    pub fn history_len(&self) -> usize {
        self.history.len()
    }

    /// Move one entry back in history. The current draft is preserved so
    /// moving forward again restores it.
    pub fn history_previous(&mut self) {
        if self.history.is_empty() {
            return;
        }
        match self.history_index {
            None => {
                self.draft = self.text();
                self.history_index = Some(self.history.len() - 1);
            }
            Some(0) => {}
            Some(index) => self.history_index = Some(index - 1),
        }
        if let Some(index) = self.history_index {
            let text = self.history[index].clone();
            self.set_text(&text);
            // `set_text` clears the navigation state; restore it.
            self.history_index = Some(index);
        }
    }

    /// Move one entry forward in history, returning to the draft at the end.
    pub fn history_next(&mut self) {
        let Some(index) = self.history_index else {
            return;
        };
        if index + 1 < self.history.len() {
            let next = index + 1;
            let text = self.history[next].clone();
            self.set_text(&text);
            self.history_index = Some(next);
        } else {
            let draft = std::mem::take(&mut self.draft);
            self.set_text(&draft);
            self.history_index = None;
        }
    }

    /// Grapheme cursor as `(row, column)`.
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    /// The whitespace-delimited token that ends at the cursor on the current
    /// line. Completion replaces this token without touching the rest of the
    /// buffer.
    pub fn token_before_cursor(&self) -> Token {
        let line = &self.lines[self.row];
        let mut start = self.col;
        while start > 0 && !line[start - 1].chars().all(char::is_whitespace) {
            start -= 1;
        }
        Token {
            start,
            text: line[start..self.col].concat(),
        }
    }

    /// Replace `token` up to the cursor with `replacement`, leaving the rest of
    /// the row and every other line unchanged.
    pub fn replace_token(&mut self, token: &Token, replacement: &str) {
        let replacement = replacement
            .graphemes(true)
            .map(str::to_string)
            .collect::<Vec<_>>();
        let end = self.col.min(self.lines[self.row].len());
        let start = token.start.min(end);
        self.lines[self.row].splice(start..end, replacement.iter().cloned());
        self.col = start + replacement.len();
    }

    /// Number of wrapped rows the buffer needs at `width` columns.
    ///
    /// The fullscreen dock uses this to grow the editor with its content up to
    /// the terminal-height cap instead of always reserving the cap.
    pub fn wrapped_line_count(&self, width: usize) -> usize {
        let width = width.max(1);
        self.lines
            .iter()
            .map(|line| wrap_graphemes(line, width).len())
            .sum()
    }

    /// Wrapped physical rows, the vertical scroll offset, and the cursor
    /// position within `max_lines` visible rows.
    pub fn view(&self, width: usize, max_lines: usize) -> EditorView {
        let width = width.max(1);
        let mut all = Vec::new();
        let mut cursor_visual_row = 0;
        let mut cursor_col = 0;

        for row in 0..self.lines.len() {
            let graphemes = &self.lines[row];
            let chunks = wrap_graphemes(graphemes, width);
            if row == self.row {
                let (chunk_index, col) = cursor_chunk(&chunks, self.col);
                cursor_visual_row = all.len() + chunk_index;
                cursor_col = col;
            }
            all.extend(chunks.into_iter().map(|chunk| chunk.text));
        }

        let max_lines = max_lines.max(1);
        let offset = if cursor_visual_row >= max_lines {
            cursor_visual_row - max_lines + 1
        } else {
            0
        };
        let end = (offset + max_lines).min(all.len());
        let lines = all[offset..end].to_vec();

        EditorView {
            lines,
            offset,
            total: all.len(),
            cursor_row: cursor_visual_row - offset,
            cursor_col: cursor_col as u16,
        }
    }
}

/// A wrapped visual chunk of one logical line.
struct Chunk {
    text: String,
    start: usize,
    end: usize,
}

/// Split graphemes into visual chunks, remembering grapheme indexes.
fn wrap_graphemes(graphemes: &[String], width: usize) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;
    let mut start = 0;

    for (index, grapheme) in graphemes.iter().enumerate() {
        let grapheme_width = UnicodeWidthStr::width(grapheme.as_str());
        if current_width > 0 && current_width + grapheme_width > width {
            chunks.push(Chunk {
                text: std::mem::take(&mut current),
                start,
                end: index,
            });
            start = index;
            current_width = 0;
        }
        current.push_str(grapheme);
        current_width += grapheme_width;
    }
    chunks.push(Chunk {
        text: current,
        start,
        end: graphemes.len(),
    });
    chunks
}

/// Find the visual chunk and display column of a grapheme cursor.
fn cursor_chunk(chunks: &[Chunk], cursor: usize) -> (usize, usize) {
    for (index, chunk) in chunks.iter().enumerate() {
        if cursor >= chunk.start && cursor < chunk.end {
            let col = display_width(&chunk.text[..byte_index(&chunk.text, cursor - chunk.start)]);
            return (index, col);
        }
    }

    // The cursor is at the end of the logical line.
    let index = chunks.len() - 1;
    let col = UnicodeWidthStr::width(chunks[index].text.as_str());
    (index, col)
}

/// Byte offset of grapheme `count` in `text` (counts one `char` per grapheme
/// here because editor lines store each grapheme as one `String`, so derive the
/// offset by walking the chunk text with grapheme segmentation).
fn byte_index(text: &str, count: usize) -> usize {
    text.grapheme_indices(true)
        .nth(count)
        .map(|(index, _)| index)
        .unwrap_or(text.len())
}

fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_text(text: &str) -> Editor {
        let mut editor = Editor::new();
        editor.set_text(text);
        editor
    }

    #[test]
    fn inserts_and_deletes_graphemes() {
        let mut editor = Editor::new();
        editor.insert_text("héllo");
        assert_eq!(editor.text(), "héllo");
        editor.move_left();
        editor.backspace();
        assert_eq!(editor.text(), "hélo");
        editor.delete();
        assert_eq!(editor.text(), "hél");
    }

    #[test]
    fn newlines_split_and_join_lines() {
        let mut editor = Editor::new();
        editor.insert_text("one");
        editor.insert_newline();
        editor.insert_text("two");
        assert_eq!(editor.text(), "one\ntwo");
        assert_eq!(editor.line_count(), 2);

        editor.home();
        editor.backspace();
        assert_eq!(editor.text(), "onetwo");
        assert_eq!(editor.line_count(), 1);
    }

    #[test]
    fn cursor_moves_across_line_boundaries() {
        let mut editor = with_text("ab\ncd");
        // The cursor starts at the end of the last line.
        editor.move_left();
        editor.move_left();
        editor.move_left();
        assert_eq!(editor.view(20, 6).cursor_row, 0);
        assert_eq!(editor.view(20, 6).cursor_col, 2);

        editor.move_right();
        assert_eq!(editor.view(20, 6).cursor_row, 1);
        assert_eq!(editor.view(20, 6).cursor_col, 0);
    }

    #[test]
    fn home_and_end_work_per_line() {
        let mut editor = with_text("abc\ndef");
        editor.home();
        editor.insert_text("X");
        assert_eq!(editor.text(), "abc\nXdef");
        editor.end();
        editor.insert_text("Y");
        assert_eq!(editor.text(), "abc\nXdefY");
        editor.line_start();
        editor.kill_to_line_end();
        assert_eq!(editor.text(), "abc\n");
    }

    #[test]
    fn kill_and_word_operations_follow_readline() {
        let mut editor = with_text("one two three");
        editor.kill_to_line_start();
        assert_eq!(editor.text(), "");
        assert_eq!(editor.view(20, 6).cursor_col, 0);

        let mut editor = with_text("one two three");
        for _ in 0..5 {
            editor.move_left();
        }
        editor.kill_to_line_end();
        assert_eq!(editor.text(), "one two ");

        let mut editor = with_text("one two   ");
        editor.delete_word_before();
        assert_eq!(editor.text(), "one ");

        let mut editor = with_text("one two");
        editor.delete_word_before();
        assert_eq!(editor.text(), "one ");
    }

    #[test]
    fn history_round_trips_through_the_draft() {
        let mut editor = Editor::new();
        editor.push_history("first");
        editor.push_history("second");
        editor.insert_text("draft");

        editor.history_previous();
        assert_eq!(editor.text(), "second");
        editor.history_previous();
        assert_eq!(editor.text(), "first");
        editor.history_previous();
        assert_eq!(editor.text(), "first");
        editor.history_next();
        assert_eq!(editor.text(), "second");
        editor.history_next();
        assert_eq!(editor.text(), "draft");
    }

    #[test]
    fn take_text_clears_the_buffer_but_keeps_history() {
        let mut editor = Editor::new();
        editor.push_history("sent");
        editor.insert_text("next");
        assert_eq!(editor.take_text(), "next");
        assert!(editor.is_empty());
        assert_eq!(editor.history_len(), 1);
    }

    #[test]
    fn wide_characters_wrap_and_place_the_cursor() {
        let editor = with_text("你好世界");
        let view = editor.view(4, 6);
        assert_eq!(view.lines, vec!["你好", "世界"]);
        assert_eq!(view.cursor_row, 1);
        assert_eq!(view.cursor_col, 4);
    }

    #[test]
    fn the_cursor_stays_visible_when_the_editor_scrolls() {
        let editor = with_text("0\n1\n2\n3\n4\n5\n6\n7");
        let view = editor.view(10, MAX_EDITOR_LINES);
        assert_eq!(view.offset, 2);
        assert_eq!(view.lines.len(), MAX_EDITOR_LINES);
        assert_eq!(view.cursor_row, MAX_EDITOR_LINES - 1);
        assert_eq!(view.lines.last().unwrap(), "7");
        assert_eq!(view.total, 8);
        assert_eq!(view.hidden_above(), 2);
        assert_eq!(view.hidden_below(), 0);
    }

    #[test]
    fn the_wrapped_line_count_matches_the_view_total() {
        let editor = with_text("one\ntwo two\nthree");
        assert_eq!(editor.wrapped_line_count(40), 3);
        assert_eq!(
            editor.wrapped_line_count(40),
            editor.view(40, MAX_EDITOR_LINES).total
        );
        // Narrow widths wrap each logical line into several physical rows.
        assert_eq!(editor.wrapped_line_count(4), 5);

        let scrolled = with_text("0\n1\n2\n3\n4");
        let view = scrolled.view(10, 2);
        assert_eq!(view.hidden_above(), 3);
        assert_eq!(view.hidden_below(), 0);
    }

    #[test]
    fn pasted_text_is_inserted_verbatim() {
        let mut editor = Editor::new();
        editor.insert_text("a\r\nb\rc");
        assert_eq!(editor.text(), "a\nb\nc");
    }

    #[test]
    fn the_token_before_the_cursor_starts_after_whitespace() {
        let mut editor = with_text("one two");
        assert_eq!(
            editor.token_before_cursor(),
            Token {
                start: 4,
                text: "two".to_string()
            }
        );
        editor.insert_text(" three");
        assert_eq!(editor.token_before_cursor().text, "three");

        editor.set_text("");
        assert_eq!(
            editor.token_before_cursor(),
            Token {
                start: 0,
                text: String::new()
            }
        );
    }

    #[test]
    fn replacing_a_token_keeps_the_rest_of_the_buffer() {
        let mut editor = with_text("say @sr now\nnext");
        for _ in 0..9 {
            editor.move_left();
        }
        let token = editor.token_before_cursor();
        assert_eq!(token.text, "@sr");
        editor.replace_token(&token, "@src/");
        assert_eq!(editor.text(), "say @src/ now\nnext");
        assert_eq!(editor.cursor(), (0, 9));
    }

    #[test]
    fn a_command_token_at_the_line_start_can_be_replaced() {
        let mut editor = with_text("/he");
        let token = editor.token_before_cursor();
        assert_eq!(token.start, 0);
        editor.replace_token(&token, "/help ");
        assert_eq!(editor.text(), "/help ");
    }
}
