//! Logical transcript lines, streaming text, and the inline tail/commit rules
//! (spec sections 11.2 and 11.6).
//!
//! A [`Transcript`] stores completed logical lines plus at most one incomplete
//! streaming line. Display wrapping is computed on demand, so a terminal resize
//! only rewraps the uncommitted tail: rows already handed to the terminal are
//! never rewritten. [`Transcript::commit`] returns the physical lines that have
//! left the tail, in order, ready for `Terminal::insert_before`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use serde_json::Value;

use super::tool_render::ToolExecution;
use crate::tools::ToolOutput;

/// Number of physical transcript lines kept in the inline viewport (spec 11.2).
pub const TAIL_LINES: usize = 8;

/// Fixed prefix of a thinking line (spec section 11.6).
pub const THINKING_PREFIX: &str = "[thinking] ";

/// Visual role of one transcript line.
///
/// `Warning`, `Aborted`, and `Truncated` are the dedicated status blocks of
/// spec section 11.6: Inline renders them as colored lines, Fullscreen renders
/// them through [`super::blocks::status`].
///
/// `Compaction` and `BranchSummary` are the summary blocks a replayed session
/// restores (TUI-08); Fullscreen renders them through
/// [`super::blocks::summary`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Startup,
    Info,
    Warning,
    User,
    Assistant,
    Thinking,
    Tool,
    ToolResult,
    ToolError,
    Error,
    Aborted,
    Truncated,
    Compaction,
    BranchSummary,
}

/// One logical transcript line. `text` is already display-ready: user and
/// thinking prefixes are applied when the line is created, so wrapping and
/// committing never have to know the role.
///
/// `block` groups consecutive lines that belong to the same message. Inline
/// rendering keeps using the flat line list, while Fullscreen groups lines by
/// block so user messages and assistant Markdown are rendered as one unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    pub text: String,
    block: usize,
}

impl Line {
    pub fn new(kind: LineKind, text: impl Into<String>) -> Self {
        Self::in_block(kind, text, 0)
    }

    fn in_block(kind: LineKind, text: impl Into<String>, block: usize) -> Self {
        let text = text.into().replace('\t', "    ");
        Self { kind, text, block }
    }

    /// Identifier shared by every logical line of one message.
    pub fn block(&self) -> usize {
        self.block
    }
}

/// One message-sized group of logical lines.
///
/// Fullscreen block renderers consume these instead of the flat line list.
/// `text` is the un-prefixed logical text: user messages lose their Inline
/// `> ` marker so Fullscreen can draw its own background block, and thinking
/// lines lose the `[thinking] ` prefix so the block renders as Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: LineKind,
    pub text: String,
    /// True for the block that is still receiving provider deltas.
    pub streaming: bool,
    /// Stable identity of the message this block belongs to.
    ///
    /// Fullscreen keeps per-block view state (for example a collapsed thinking
    /// block) under this id, so state survives streaming updates and resizes.
    pub id: usize,
}

/// Completed and streaming transcript lines.
#[derive(Debug, Clone, Default)]
pub struct Transcript {
    lines: Vec<Line>,
    streaming: Option<Line>,
    committed: usize,
    next_block: usize,
    /// Fullscreen tool cards, oldest first. Inline keeps rendering the flat
    /// `Tool`/`ToolResult` lines those cards replace.
    tools: Vec<ToolExecution>,
    next_tool: usize,
    /// Bumped on every mutation. The Fullscreen renderer caches its assembled
    /// document against this value, so a scroll-only frame does no layout work.
    revision: Cell<u64>,
    /// Derived message blocks for the current revision. Frames reuse the same
    /// `Rc` instead of rebuilding every block from the line list.
    blocks_cache: RefCell<Option<(u64, Rc<Vec<Block>>)>>,
}

impl Transcript {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop every logical line and tool card.
    ///
    /// `/new` and `/resume` replace the conversation, so stale blocks must not
    /// survive. Physical rows Inline already handed to the terminal scrollback
    /// cannot be taken back; only the tail and the Fullscreen document are
    /// cleared. Block and card ids keep increasing so per-block view state can
    /// never attach to a recycled id.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.streaming = None;
        self.tools.clear();
        self.touch();
    }

    /// Increment the content revision so derived caches rebuild.
    fn touch(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    /// Monotonic content revision of the transcript.
    ///
    /// Every mutation (lines, streaming text, tool cards) bumps it, so a cache
    /// keyed on the revision can never serve stale layout.
    pub fn revision(&self) -> u64 {
        self.revision.get()
    }

    fn allocate_block(&mut self) -> usize {
        let block = self.next_block;
        self.next_block += 1;
        block
    }

    /// Append one completed logical line as its own block and return its block
    /// id. Fullscreen tool cards use the id to claim the lines they replace.
    pub fn push(&mut self, kind: LineKind, text: impl Into<String>) -> usize {
        let block = self.allocate_block();
        self.lines.push(Line::in_block(kind, text, block));
        self.touch();
        block
    }

    /// Append one completed line per newline-separated part of `text`.
    ///
    /// Every part belongs to the same block so Fullscreen renders the message
    /// as one Markdown document.
    pub fn push_multiline(&mut self, kind: LineKind, text: &str) {
        let block = self.allocate_block();
        for part in text.split('\n') {
            self.lines.push(Line::in_block(kind, part, block));
        }
        self.touch();
    }

    /// Append a user message with the spec's `> ` prefix. Continuation lines
    /// keep the two-column indent instead of repeating the prompt marker.
    pub fn push_user(&mut self, text: &str) {
        let block = self.allocate_block();
        for (index, part) in text.split('\n').enumerate() {
            let prefix = if index == 0 { "> " } else { "  " };
            self.lines.push(Line::in_block(
                LineKind::User,
                format!("{prefix}{part}"),
                block,
            ));
        }
        self.touch();
    }

    /// Append thinking text with the dark `[thinking] ` prefix on every logical
    /// line.
    pub fn push_thinking(&mut self, text: &str) {
        let block = self.allocate_block();
        for part in text.split('\n') {
            self.lines.push(Line::in_block(
                LineKind::Thinking,
                format!("{THINKING_PREFIX}{part}"),
                block,
            ));
        }
        self.touch();
    }

    /// Start streaming a new block. A partially streamed block is finished first.
    pub fn begin_stream(&mut self, kind: LineKind) {
        self.finish_stream();
        let block = self.allocate_block();
        self.streaming = Some(Line::in_block(kind, String::new(), block));
        self.touch();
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

        let mut current = match self.streaming.take() {
            Some(line) => line,
            None => {
                let block = self.allocate_block();
                Line::in_block(kind, String::new(), block)
            }
        };
        if current.text.is_empty() && kind == LineKind::Thinking {
            current.text.push_str(THINKING_PREFIX);
        }

        for (index, part) in delta.split('\n').enumerate() {
            if index > 0 {
                self.lines.push(Line::in_block(
                    kind,
                    std::mem::take(&mut current.text),
                    current.block,
                ));
                if kind == LineKind::Thinking {
                    current.text.push_str(THINKING_PREFIX);
                }
            }
            current.text.push_str(part);
        }
        self.streaming = Some(current);
        self.touch();
    }

    /// Finish the streaming block, if any. The partial line becomes a regular
    /// completed line.
    pub fn finish_stream(&mut self) {
        if let Some(line) = self.streaming.take() {
            self.lines.push(line);
            self.touch();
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

    /// Message-sized blocks, oldest first.
    ///
    /// Fullscreen uses these for Markdown and background-block rendering. The
    /// streaming block is last and keeps its partial text so a redraw always
    /// replaces the current block instead of appending to it.
    pub fn blocks(&self) -> Vec<Block> {
        self.blocks_shared().as_ref().clone()
    }

    /// Message blocks for one frame, rebuilt only when the revision changed.
    ///
    /// The `Rc` makes the cache cheap to read: a frame that only scrolls gets
    /// the same allocation back without touching the line list.
    pub fn blocks_shared(&self) -> Rc<Vec<Block>> {
        let revision = self.revision();
        if let Some((cached, blocks)) = self.blocks_cache.borrow().as_ref() {
            if *cached == revision {
                return Rc::clone(blocks);
            }
        }
        let blocks = Rc::new(self.derive_blocks());
        *self.blocks_cache.borrow_mut() = Some((revision, Rc::clone(&blocks)));
        blocks
    }

    fn derive_blocks(&self) -> Vec<Block> {
        let mut blocks: Vec<Block> = Vec::new();
        let mut current: Option<(usize, LineKind)> = None;
        let mut append = |line: &Line, streaming: bool| {
            let text = block_line_text(line);
            if current == Some((line.block, line.kind)) {
                let block = blocks.last_mut().expect("a grouped line has a block");
                block.text.push('\n');
                block.text.push_str(&text);
                block.streaming |= streaming;
            } else {
                blocks.push(Block {
                    kind: line.kind,
                    text,
                    streaming,
                    id: line.block,
                });
                current = Some((line.block, line.kind));
            }
        };
        for line in &self.lines {
            append(line, false);
        }
        if let Some(line) = &self.streaming {
            append(line, true);
        }
        blocks
    }

    /// Identifier of the newest thinking block, streaming or completed.
    ///
    /// `Ctrl+T` in Fullscreen toggles this block, so "the current thinking"
    /// means the block the user is looking at rather than the global setting
    /// only.
    pub fn last_thinking_block(&self) -> Option<usize> {
        self.streaming
            .iter()
            .chain(self.lines.iter().rev())
            .find(|line| line.kind == LineKind::Thinking)
            .map(Line::block)
    }

    /// Record a tool call that has not produced a result yet.
    ///
    /// `call_block` is the block id of the Inline call line; Fullscreen replaces
    /// that line with the card. The returned id is the stable card identity used
    /// by [`super::tool_render::ToolExpandState`].
    pub fn start_tool(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: Value,
        call_block: usize,
    ) -> usize {
        let id = self.next_tool;
        self.next_tool += 1;
        let mut tool = ToolExecution::pending(id, call_id, name, arguments);
        tool.blocks.push(call_block);
        self.tools.push(tool);
        self.touch();
        id
    }

    /// Attach a result to the card for `call_id`, creating the card if the call
    /// was never recorded (Inline shows the result lines either way).
    ///
    /// `duration` is the measured tool runtime; replay passes `None` because a
    /// session entry stores no elapsed time.
    fn attach_tool(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &Value,
        output: &ToolOutput,
        duration: Option<Duration>,
        result_blocks: impl IntoIterator<Item = usize>,
    ) {
        let index = match self.tools.iter().rposition(|tool| tool.call_id == call_id) {
            Some(index) => index,
            None => {
                let id = self.next_tool;
                self.next_tool += 1;
                self.tools
                    .push(ToolExecution::pending(id, call_id, name, arguments.clone()));
                self.tools.len() - 1
            }
        };
        let tool = &mut self.tools[index];
        match duration {
            Some(duration) => tool.finish(output, duration),
            None => tool.restore(output),
        }
        tool.blocks.extend(result_blocks);
        self.touch();
    }

    /// Record a tool result that came from a session entry.
    ///
    /// The elapsed time is unknown, so the card header omits it. Every other
    /// field matches [`Self::finish_tool`], including the card that is created
    /// when the result has no recorded call.
    pub fn restore_tool(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &Value,
        output: &ToolOutput,
        result_blocks: impl IntoIterator<Item = usize>,
    ) {
        self.attach_tool(call_id, name, arguments, output, None, result_blocks);
    }

    /// Record the measured result of a tool that just finished.
    pub fn finish_tool(
        &mut self,
        call_id: &str,
        name: &str,
        arguments: &Value,
        output: &ToolOutput,
        duration: Duration,
        result_blocks: impl IntoIterator<Item = usize>,
    ) {
        self.attach_tool(
            call_id,
            name,
            arguments,
            output,
            Some(duration),
            result_blocks,
        );
    }

    /// Recorded tool cards, oldest first.
    pub fn tools(&self) -> &[ToolExecution] {
        &self.tools
    }

    /// The newest tool card, pending or finished.
    ///
    /// Fullscreen `Ctrl+O` toggles this card's expansion state.
    pub fn last_tool(&self) -> Option<&ToolExecution> {
        self.tools.last()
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
                committed.push(Line::in_block(line.kind, line.text, line.block));
            } else {
                let kind = first.kind;
                let block = first.block;
                self.committed += 1;
                committed.push(Line::in_block(kind, chunks[0].clone(), block));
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

/// Logical text of one line inside its block.
///
/// Inline user lines carry the `> ` prompt marker (two-space continuation);
/// Fullscreen draws its own block so the marker is stripped here. Inline
/// thinking lines carry `[thinking] ` on every line; Fullscreen renders the
/// block as Markdown, so that prefix is stripped too.
fn block_line_text(line: &Line) -> String {
    match line.kind {
        LineKind::User => line
            .text
            .strip_prefix("> ")
            .or_else(|| line.text.strip_prefix("  "))
            .unwrap_or(&line.text)
            .to_string(),
        LineKind::Thinking => line
            .text
            .strip_prefix(THINKING_PREFIX)
            .unwrap_or(&line.text)
            .to_string(),
        _ => line.text.clone(),
    }
}

/// Wrap one logical line into physical lines at `width` display columns.
pub fn wrap_line(line: &Line, width: usize) -> Vec<Line> {
    wrap_text(&line.text, width)
        .into_iter()
        .map(|text| Line::in_block(line.kind, text, line.block))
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
    fn blocks_group_message_lines_and_strip_the_inline_user_prefix() {
        let mut transcript = Transcript::new();
        transcript.push_user("hello\nworld");
        assert_eq!(
            transcript.blocks(),
            vec![Block {
                kind: LineKind::User,
                text: "hello\nworld".to_string(),
                streaming: false,
                id: 0,
            }]
        );
        // Inline still sees the `> ` marker.
        assert_eq!(texts(transcript.lines()), vec!["> hello", "  world"]);
    }

    #[test]
    fn fullscreen_blocks_strip_the_thinking_prefix_and_keep_their_id() {
        let mut transcript = Transcript::new();
        transcript.push_thinking("why\nbecause");
        let blocks = transcript.blocks();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, LineKind::Thinking);
        assert_eq!(blocks[0].text, "why\nbecause");
        // Inline still sees the `[thinking] ` marker on every line.
        assert_eq!(
            texts(transcript.lines()),
            vec!["[thinking] why", "[thinking] because"]
        );
    }

    #[test]
    fn every_block_has_a_distinct_id_and_streaming_keeps_it() {
        let mut transcript = Transcript::new();
        transcript.push_user("ask");
        transcript.stream(LineKind::Thinking, "first");
        let streaming = transcript.blocks().pop().unwrap();
        assert!(transcript.blocks()[0].id != streaming.id);
        assert_eq!(transcript.last_thinking_block(), Some(streaming.id));

        // A delta update must not change the id, so per-block view state (a
        // collapsed thinking block) survives streaming.
        transcript.stream(LineKind::Thinking, "\nsecond");
        let grown = transcript.blocks().pop().unwrap();
        assert_eq!(grown.id, streaming.id);
        assert_eq!(grown.text, "first\nsecond");
        transcript.finish_stream();
        assert_eq!(transcript.blocks().pop().unwrap().id, streaming.id);
        assert_eq!(transcript.last_thinking_block(), Some(streaming.id));
    }

    #[test]
    fn last_thinking_block_prefers_the_newest_thinking_block() {
        assert_eq!(Transcript::new().last_thinking_block(), None);

        let mut transcript = Transcript::new();
        transcript.push_thinking("one");
        transcript.push(LineKind::Assistant, "answer");
        let first = transcript.last_thinking_block().unwrap();

        transcript.push_thinking("two");
        let second = transcript.last_thinking_block().unwrap();
        assert!(second > first);

        // A newer assistant line does not hide the latest thinking block.
        transcript.push(LineKind::Assistant, "answer two");
        assert_eq!(transcript.last_thinking_block(), Some(second));
    }

    #[test]
    fn separate_pushes_start_new_blocks() {
        let mut transcript = Transcript::new();
        transcript.push_multiline(LineKind::Assistant, "one\ntwo");
        transcript.push(LineKind::Info, "note");
        transcript.push(LineKind::Assistant, "three");
        assert_eq!(
            transcript
                .blocks()
                .iter()
                .map(|block| (block.kind, block.text.as_str(), block.streaming))
                .collect::<Vec<_>>(),
            vec![
                (LineKind::Assistant, "one\ntwo", false),
                (LineKind::Info, "note", false),
                (LineKind::Assistant, "three", false),
            ]
        );
    }

    #[test]
    fn the_streaming_block_is_last_and_flagged() {
        let mut transcript = Transcript::new();
        transcript.push_user("ask");
        transcript.stream(LineKind::Assistant, "partial\nsecond");
        let blocks = transcript.blocks();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1].text, "partial\nsecond");
        assert!(blocks[1].streaming);
        transcript.stream(LineKind::Assistant, " more");
        transcript.finish_stream();
        assert!(!transcript.blocks()[1].streaming);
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

    #[test]
    fn tool_calls_are_recorded_in_order_and_own_their_inline_lines() {
        assert_eq!(Transcript::new().last_tool(), None);

        let mut transcript = Transcript::new();
        let first = transcript.push(LineKind::Tool, r#"read({"path":"a.txt"})"#);
        let first_id = transcript.start_tool(
            "call-1",
            "read",
            serde_json::json!({ "path": "a.txt" }),
            first,
        );
        let result = transcript.push(LineKind::ToolResult, "  one");
        transcript.finish_tool(
            "call-1",
            "read",
            &serde_json::json!({ "path": "a.txt" }),
            &ToolOutput::success("one"),
            Duration::from_millis(4),
            [result],
        );

        let second = transcript.push(LineKind::Tool, r#"bash({"command":"true"})"#);
        let second_id = transcript.start_tool(
            "call-2",
            "bash",
            serde_json::json!({ "command": "true" }),
            second,
        );

        let tools = transcript.tools();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].id, first_id);
        assert_eq!(tools[0].blocks, vec![first, result]);
        assert_eq!(
            tools[0].state,
            super::super::tool_render::ToolState::Success
        );
        assert_eq!(tools[1].id, second_id);
        assert_eq!(tools[1].name, "bash");
        assert_eq!(tools[1].blocks, vec![second]);
        assert_eq!(transcript.last_tool().map(|tool| tool.id), Some(second_id));

        // A later result keeps the stable card id instead of creating a copy.
        transcript.finish_tool(
            "call-2",
            "bash",
            &serde_json::json!({ "command": "true" }),
            &ToolOutput::error("Command exited with code 1"),
            Duration::from_millis(9),
            std::iter::empty(),
        );
        let tools = transcript.tools();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[1].id, second_id);
        assert_eq!(tools[1].state, super::super::tool_render::ToolState::Error);
    }

    #[test]
    fn tool_details_are_kept_for_the_ui_only() {
        let mut transcript = Transcript::new();
        let block = transcript.push(LineKind::ToolResult, "  edited");
        transcript.finish_tool(
            "call-1",
            "edit",
            &serde_json::json!({ "path": "a.rs" }),
            &ToolOutput::success("Successfully replaced 1 block(s) in a.rs.")
                .with_details(serde_json::json!({ "diff": "+1 added row" })),
            Duration::from_millis(3),
            [block],
        );

        let tool = transcript.last_tool().expect("an edit card");
        assert_eq!(
            tool.details.as_ref().expect("details")["diff"],
            serde_json::json!("+1 added row")
        );
        // Inline only ever sees the flat result lines; details never become
        // transcript text or model context.
        assert!(
            !transcript
                .lines()
                .iter()
                .any(|line| line.text.contains("added row"))
        );

        // A tool without details keeps `None`, so the write card can build its
        // own preview from the call arguments.
        let block = transcript.push(LineKind::ToolResult, "  wrote");
        transcript.finish_tool(
            "call-2",
            "write",
            &serde_json::json!({ "path": "a.rs", "content": "hello" }),
            &ToolOutput::success("Successfully wrote to a.rs"),
            Duration::from_millis(1),
            [block],
        );
        assert!(transcript.last_tool().unwrap().details.is_none());
    }

    #[test]
    fn a_result_without_a_recorded_call_still_gets_a_card() {
        let mut transcript = Transcript::new();
        let block = transcript.push(LineKind::ToolResult, "  short");
        transcript.finish_tool(
            "call-9",
            "read",
            &serde_json::json!({ "path": "a.txt" }),
            &ToolOutput::success("short"),
            Duration::from_millis(1),
            [block],
        );
        let tool = transcript.last_tool().expect("a card");
        assert_eq!(tool.name, "read");
        assert_eq!(tool.blocks, vec![block]);
        assert_eq!(tool.result, "short");
    }
}
