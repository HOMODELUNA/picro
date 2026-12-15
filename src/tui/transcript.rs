//! Logical transcript lines, streaming text, and the inline tail/commit rules
//! (spec sections 11.2 and 11.6).
//!
//! A [`Transcript`] stores completed logical lines plus at most one incomplete
//! streaming line. Display wrapping is computed on demand, so a terminal resize
//! only rewraps the uncommitted tail: rows already handed to the terminal are
//! never rewritten. [`Transcript::commit`] returns the physical lines that have
//! left the tail, in order, ready for `Terminal::insert_before`.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Number of physical transcript lines kept in the inline viewport (spec 11.2).
pub const TAIL_LINES: usize = 8;

/// Fixed prefix of a thinking line (spec section 11.6).
pub const THINKING_PREFIX: &str = "[thinking] ";

/// Visual role of one transcript line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Startup,
    Info,
    User,
    Assistant,
    Thinking,
    Tool,
    ToolResult,
    ToolError,
    Error,
}

/// One logical transcript line. `text` is already display-ready: user and
/// thinking prefixes are applied when the line is created, so wrapping and
/// committing never have to know the role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
}

impl Line {
    pub fn new(kind: LineKind, text: impl Into<String>) -> Self {
        let text = text.into().replace('\t', "    ");
        Self { kind, text }
    }
}

/// Completed and streaming transcript lines.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    lines: Vec<Line>,
    streaming: Option<Line>,
    committed: usize,
}

impl Transcript {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append one completed logical line.
    pub fn push(&mut self, kind: LineKind, text: impl Into<String>) {
        self.lines.push(Line::new(kind, text));
    }

    /// Append one completed line per newline-separated part of `text`.
    pub fn push_multiline(&mut self, kind: LineKind, text: &str) {
        for part in text.split('\n') {
            self.push(kind, part);
        }
    }

    /// Append a user message with the spec's `> ` prefix. Continuation lines
    /// keep the two-column indent instead of repeating the prompt marker.
    pub fn push_user(&mut self, text: &str) {
        for (index, part) in text.split('\n').enumerate() {
            let prefix = if index == 0 { "> " } else { "  " };
            self.push(LineKind::User, format!("{prefix}{part}"));
        }
    }

    /// Append thinking text with the dark `[thinking] ` prefix on every logical
    /// line.
    pub fn push_thinking(&mut self, text: &str) {
        for part in text.split('\n') {
            self.push(LineKind::Thinking, format!("{THINKING_PREFIX}{part}"));
        }
    }

    /// Start streaming a new block. A partially streamed block is finished first.
    pub fn begin_stream(&mut self, kind: LineKind) {
        self.finish_stream();
        self.streaming = Some(Line::new(kind, String::new()));
    }

    /// Append a provider delta, splitting completed lines into the transcript.
    /// The partial last line stays in `streaming` until [`Self::finish_stream`].
    pub fn stream(&mut self, kind: LineKind, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if self
            .streaming
            .as_ref()
            .is_some_and(|line| line.kind != kind)
        {
            self.finish_stream();
        }

        let mut current = self
            .streaming
            .take()
            .unwrap_or_else(|| Line::new(kind, String::new()));
        if current.text.is_empty() && kind == LineKind::Thinking {
            current.text.push_str(THINKING_PREFIX);
        }

        for (index, part) in delta.split('\n').enumerate() {
            if index > 0 {
                self.lines
                    .push(Line::new(kind, std::mem::take(&mut current.text)));
                if kind == LineKind::Thinking {
                    current.text.push_str(THINKING_PREFIX);
                }
            }
            current.text.push_str(part);
        }
        self.streaming = Some(current);
    }

    /// Finish the streaming block, if any. The partial line becomes a regular
    /// completed line.
    pub fn finish_stream(&mut self) {
        if let Some(line) = self.streaming.take() {
            self.lines.push(line);
        }
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming.is_some()
    }

    /// Completed, uncommitted logical lines.
    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// Number of physical lines already returned by [`Self::commit`].
    pub fn committed_physical(&self) -> usize {
        self.committed
    }

    /// Every physical (wrapped) line, oldest first.
    ///
    /// The fullscreen viewport keeps all completed lines instead of committing
    /// them, so it renders from this list and lets its scroll state choose the
    /// visible window.
    pub fn physical(&self, width: usize) -> Vec<Line> {
        let mut physical = Vec::new();
        for line in &self.lines {
            physical.extend(wrap_line(line, width));
        }
        if let Some(line) = &self.streaming {
            physical.extend(wrap_line(line, width));
        }
        physical
    }

    /// Physical lines for the current tail window, newest last.
    pub fn tail(&self, width: usize, tail: usize) -> Vec<Line> {
        let mut physical = self.physical(width);
        let start = physical.len().saturating_sub(tail);
        physical.split_off(start)
    }

    /// Remove the physical lines that no longer fit in the tail.
    ///
    /// A long logical line may be split: its leading physical lines are
    /// committed and the remainder stays in the transcript. The streaming line
    /// is never committed, so an unfinished response always stays visible.
    pub fn commit(&mut self, width: usize, tail: usize) -> Vec<Line> {
        let mut committed = Vec::new();
        loop {
            if self.physical_count(width) <= tail {
                break;
            }
            let Some(first) = self.lines.first() else {
                break;
            };
            let chunks = wrap_text(&first.text, width);
            if chunks.len() <= 1 {
                let line = self.lines.remove(0);
                self.committed += 1;
                committed.push(Line::new(line.kind, line.text));
            } else {
                let kind = first.kind;
                self.committed += 1;
                committed.push(Line::new(kind, chunks[0].clone()));
                self.lines[0].text = chunks[1..].concat();
            }
        }
        committed
    }

    fn physical_count(&self, width: usize) -> usize {
        let completed: usize = self
            .lines
            .iter()
            .map(|line| wrap_text(&line.text, width).len())
            .sum();
        let streaming = self
            .streaming
            .as_ref()
            .map_or(0, |line| wrap_text(&line.text, width).len());
        completed + streaming
    }
}

/// Wrap one logical line into physical lines at `width` display columns.
pub fn wrap_line(line: &Line, width: usize) -> Vec<Line> {
    wrap_text(&line.text, width)
        .into_iter()
        .map(|text| Line::new(line.kind, text))
        .collect()
}

/// Split `text` into chunks of at most `width` display columns.
///
/// Splitting happens on grapheme boundaries. A single grapheme wider than the
/// requested width still gets its own chunk so rendering never loses text.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![text.to_string()];
    }

    let text = text.replace('\t', "    ");
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;

    for grapheme in text.graphemes(true) {
        let grapheme_width = UnicodeWidthStr::width(grapheme);
        if current_width > 0 && current_width + grapheme_width > width {
            chunks.push(std::mem::take(&mut current));
            current_width = 0;
        }
        current.push_str(grapheme);
        current_width += grapheme_width;
    }

    if !current.is_empty() || chunks.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|line| line.text.as_str()).collect()
    }

    #[test]
    fn user_messages_get_the_prompt_prefix() {
        let mut transcript = Transcript::new();
        transcript.push_user("hello\nworld");
        assert_eq!(texts(transcript.lines()), vec!["> hello", "  world"]);
    }

    #[test]
    fn short_transcripts_stay_entirely_in_the_tail() {
        let mut transcript = Transcript::new();
        for index in 0..3 {
            transcript.push(LineKind::Assistant, format!("line {index}"));
        }
        assert!(transcript.commit(40, TAIL_LINES).is_empty());
        assert_eq!(
            texts(&transcript.tail(40, TAIL_LINES)),
            vec!["line 0", "line 1", "line 2"]
        );
    }

    #[test]
    fn lines_beyond_the_tail_are_committed_in_order() {
        let mut transcript = Transcript::new();
        for index in 0..12 {
            transcript.push(LineKind::Assistant, format!("line {index}"));
        }

        let committed = transcript.commit(40, TAIL_LINES);
        assert_eq!(
            texts(&committed),
            vec!["line 0", "line 1", "line 2", "line 3"]
        );
        assert_eq!(transcript.committed_physical(), 4);
        assert_eq!(
            texts(&transcript.tail(40, TAIL_LINES)),
            vec![
                "line 4", "line 5", "line 6", "line 7", "line 8", "line 9", "line 10", "line 11"
            ]
        );
        // A second commit has nothing left to do.
        assert!(transcript.commit(40, TAIL_LINES).is_empty());
    }

    #[test]
    fn the_streaming_line_never_gets_committed() {
        let mut transcript = Transcript::new();
        for index in 0..8 {
            transcript.push(LineKind::Assistant, format!("line {index}"));
        }
        transcript.stream(LineKind::Assistant, "partial");

        let committed = transcript.commit(40, TAIL_LINES);
        assert_eq!(texts(&committed), vec!["line 0"]);
        let tail = transcript.tail(40, TAIL_LINES);
        assert_eq!(tail.last().unwrap().text, "partial");
        assert!(transcript.is_streaming());

        transcript.finish_stream();
        assert!(!transcript.is_streaming());
        assert_eq!(
            transcript.tail(40, TAIL_LINES).last().unwrap().text,
            "partial"
        );
    }

    #[test]
    fn a_long_completed_line_is_split_across_the_commit_boundary() {
        let mut transcript = Transcript::new();
        transcript.push(LineKind::Assistant, "0123456789abc");
        for index in 0..7 {
            transcript.push(LineKind::Assistant, index.to_string());
        }

        // Width 5 makes the first line three physical rows; 10 rows total.
        let committed = transcript.commit(5, TAIL_LINES);
        assert_eq!(texts(&committed), vec!["01234", "56789"]);
        assert_eq!(transcript.lines()[0].text, "abc");
        assert_eq!(transcript.tail(5, TAIL_LINES).len(), TAIL_LINES);
    }

    #[test]
    fn streaming_splits_completed_lines_and_prefixes_thinking() {
        let mut transcript = Transcript::new();
        transcript.stream(LineKind::Assistant, "one\ntwo");
        assert!(transcript.is_streaming());
        assert_eq!(texts(transcript.lines()), vec!["one"]);
        transcript.stream(LineKind::Assistant, " and more\nthree");
        assert_eq!(texts(transcript.lines()), vec!["one", "two and more"]);
        transcript.finish_stream();
        assert_eq!(
            texts(transcript.lines()),
            vec!["one", "two and more", "three"]
        );

        let mut thinking = Transcript::new();
        thinking.stream(LineKind::Thinking, "why\nbecause");
        thinking.finish_stream();
        assert_eq!(
            texts(thinking.lines()),
            vec!["[thinking] why", "[thinking] because"]
        );
    }

    #[test]
    fn wrapping_is_grapheme_aware_and_respects_display_width() {
        assert_eq!(wrap_text("hello world", 5), vec!["hello", " worl", "d"]);
        assert_eq!(wrap_text("你好世界", 4), vec!["你好", "世界"]);
        assert_eq!(wrap_text("abc", 10), vec!["abc"]);
        assert_eq!(wrap_text("", 10), vec![""]);
        assert_eq!(wrap_text("a\tb", 2), vec!["a ", "  ", " b"]);
    }
}
