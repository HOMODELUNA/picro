//! Pure ratatui rendering for the inline and fullscreen viewports.
//!
//! [`draw`] renders the inline viewport and [`draw_fullscreen`] renders the
//! transcript-fill plus dock layout. Both only read [`super::UiState`] (the
//! fullscreen renderer also updates its scroll range) and the frame area, so the
//! same code renders into a real crossterm backend and into `TestBackend`
//! snapshots.

use std::collections::BTreeMap;
use std::rc::Rc;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Clear, Paragraph, Widget};

use super::UiState;
use super::blocks;
use super::completion::CompletionState;
use super::dock;
use super::editor::{Editor, MAX_EDITOR_LINES};
use super::footer;
use super::markdown::{self, StyledLine, StyledSpan};
use super::mouse::{HitRegion, HitTarget};
use super::selector;
use super::status::Status;
use super::theme::Theme;
use super::tool_render;
use super::transcript::{self, Line as TranscriptLine, LineKind, TAIL_LINES, Transcript};
use super::viewport::Scrollbar;

/// Row allocation inside the fixed inline viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Unused rows at the top of the viewport; they keep the total height
    /// constant while the editor grows.
    pub spacer: u16,
    pub tail: u16,
    /// Completion overlay rows directly above the editor.
    pub completion: u16,
    pub editor: u16,
    pub status: u16,
    pub total: u16,
}

/// One rendered fullscreen document plus the clickable regions it contains.
///
/// `lines` are the logical document rows, independent of the scroll position;
/// `hits` record which document rows belong to a tool card, a thinking block,
/// or the header/resources block. The renderer stores the regions on
/// [`UiState`] so a mouse click can be resolved without knowing the layout.
///
/// The cache hands out an [`Rc`] so a frame that only scrolls reuses the
/// document instead of copying every row.
#[derive(Debug, Default, Clone)]
pub struct FullscreenDocument {
    pub lines: Vec<StyledLine>,
    pub hits: Vec<HitRegion>,
}

/// Split a viewport into tail, completion, editor, and status rows.
///
/// The tail keeps [`TAIL_LINES`] rows whenever the viewport is tall enough for
/// the editor's current size. The completion overlay is drawn over the bottom
/// of the spacer/tail region so opening it never changes the number of tail
/// rows: typing `/` must not commit transcript history that would otherwise
/// stay visible after the overlay closes.
pub fn layout(viewport_height: u16, editor_lines: usize) -> Layout {
    layout_with_completion(viewport_height, editor_lines, 0)
}

/// [`layout`] with a completion overlay of up to five rows.
pub fn layout_with_completion(
    viewport_height: u16,
    editor_lines: usize,
    completion_lines: usize,
) -> Layout {
    let total = viewport_height.max(3);
    let editor_capacity = total.saturating_sub(2).clamp(1, MAX_EDITOR_LINES as u16);
    let editor = (editor_lines.max(1) as u16).min(editor_capacity);
    let remaining = total.saturating_sub(editor + 1);
    let tail = (TAIL_LINES as u16).min(remaining);
    let spacer = remaining.saturating_sub(tail);
    let completion = (completion_lines as u16)
        .min(5)
        .min(tail.saturating_add(spacer));
    Layout {
        spacer,
        tail,
        completion,
        editor,
        status: 1,
        total,
    }
}

/// Draw the whole inline viewport.
pub fn draw(frame: &mut Frame, ui: &UiState) {
    if let Some(selector) = ui.selector.as_ref() {
        draw_parts_with_selector(
            frame,
            &ui.transcript.borrow(),
            &ui.editor,
            selector,
            &ui.status,
            ui.no_color,
        );
        return;
    }
    draw_parts_with_completion(
        frame,
        &ui.transcript.borrow(),
        &ui.editor,
        &ui.completion,
        &ui.status,
        ui.no_color,
    );
}

/// Rows the overlay above the editor wants, whichever kind is open.
///
/// A picker panel is taller than the completion list: it carries a title, its
/// rows, and a hint line. The dock's overlay rows are shared with the
/// completion list, so the two never argue for space at once.
pub fn overlay_rows(ui: &UiState) -> usize {
    match ui.selector.as_ref() {
        Some(selector) => selector_window_rows(selector) + SELECTOR_CHROME_ROWS,
        None => ui.completion.len(),
    }
}

/// The rows a picker shows, capped by the selector's own window.
fn selector_window_rows(selector: &selector::Selector) -> usize {
    selector.window().2.len().max(1)
}

/// Title and hint rows around a picker's own rows.
const SELECTOR_CHROME_ROWS: usize = 2;

/// Inline viewport with a picker open: same layout, the panel in place of the
/// completion list.
fn draw_parts_with_selector(
    frame: &mut Frame,
    transcript: &Transcript,
    editor: &Editor,
    selector: &selector::Selector,
    status: &Status,
    no_color: bool,
) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    let width = area.width as usize;
    let layout = layout_with_completion(
        area.height,
        editor.line_count(),
        selector_window_rows(selector) + SELECTOR_CHROME_ROWS,
    );

    let tail = transcript.tail(width, layout.tail as usize);
    draw_tail(frame.buffer_mut(), area, &layout, &tail, no_color);

    let panel_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail - layout.completion,
        width: area.width,
        height: layout.completion,
    };
    draw_selector(frame, panel_area, selector, no_color);

    let editor_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail,
        width: area.width,
        height: layout.editor,
    };
    draw_editor(frame, editor_area, editor);

    let status_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail + layout.editor,
        width: area.width,
        height: 1,
    };
    draw_status(frame, status_area, status, no_color);
}

/// Draw one picker: a title, its rows with the selected one marked, and a hint.
///
/// The panel covers the rows the completion list would use, so opening a picker
/// never moves the editor or the transcript below it.
fn draw_selector(frame: &mut Frame, area: Rect, selector: &selector::Selector, no_color: bool) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let buf = frame.buffer_mut();
    Clear.render(area, buf);
    let theme = Theme::new(no_color);
    let selected_style = theme.completion_selected();
    let description_style = theme.completion_description();

    let (start, selected, rows) = selector.window();
    let mut lines: Vec<Line> = Vec::with_capacity(area.height as usize);
    lines.push(Line::from(Span::styled(selector.title(), theme.title())));

    // The hint takes the last row, leaving the rows between for the entries.
    let entry_rows = (area.height as usize).saturating_sub(SELECTOR_CHROME_ROWS);
    for (offset, entry) in rows.iter().take(entry_rows).enumerate() {
        let index = start + offset;
        let marker = if index == selected { "> " } else { "  " };
        let current = if entry.current { " (current)" } else { "" };
        lines.push(Line::from(vec![
            Span::styled(
                format!("{marker}{}", entry.label),
                if index == selected {
                    selected_style
                } else {
                    Style::default()
                },
            ),
            Span::styled(format!("{current} "), description_style),
            Span::styled(entry.description.clone(), description_style),
        ]));
    }
    if selector.is_empty() {
        lines.push(Line::from(Span::styled("  no match", description_style)));
    }
    if area.height as usize > SELECTOR_CHROME_ROWS {
        lines.push(Line::from(Span::styled(selector::hint(), theme.muted())));
    }
    Paragraph::new(Text::from(lines)).render(area, buf);
}

/// Draw the fullscreen viewport: a transcript that fills the area above the
/// dock, with the editor, completion list, and footer at the bottom (spec
/// 11.11.1 and 11.11.3).
///
/// The dock is laid out by [`dock::dock_layout`], so this function only walks
/// the sections in their fixed order. The scroll model is updated from the
/// measured frame so a resize, a new output row, or a scroll key always works
/// against the same range.
pub fn draw_fullscreen(frame: &mut Frame, ui: &mut UiState) {
    let area = frame.area();
    frame.render_widget(Clear, area);

    let content_rows = ui
        .editor
        .wrapped_line_count(dock::editor_content_width(area.width) as usize);
    let pending_rows = ui.pending.lines(area.width as usize).len();
    let layout = dock::dock_layout(
        area.height,
        dock::DockRequest::new(content_rows, overlay_rows(ui))
            .with_pending(pending_rows)
            .with_selector(ui.selector.is_some()),
    );

    let transcript_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: area.height.saturating_sub(layout.height()),
    };
    draw_fullscreen_transcript(frame, transcript_area, ui);

    // Walk the dock in its fixed order. Sections with zero rows are skipped by
    // the zero-height rectangles; keeping the walk explicit documents the
    // contract and makes a misplaced section a visible regression.
    let mut y = transcript_area.y + transcript_area.height;
    draw_pending(
        frame,
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: layout.pending,
        },
        ui,
    );
    y += layout.pending + layout.status + layout.widgets_above;

    draw_fullscreen_editor(
        frame,
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: layout.editor,
        },
        ui,
    );
    y += layout.editor;

    let overlay_area = Rect {
        x: area.x,
        y,
        width: area.width,
        height: layout.completion,
    };
    if let Some(selector) = ui.selector.as_ref() {
        draw_selector(frame, overlay_area, selector, ui.no_color);
    } else {
        draw_completion(
            frame.buffer_mut(),
            overlay_area,
            &ui.completion,
            ui.no_color,
        );
    }
    y += layout.completion + layout.widgets_below;

    footer::draw(
        frame,
        Rect {
            x: area.x,
            y,
            width: area.width,
            height: layout.footer,
        },
        &ui.footer,
        &ui.status,
        ui.no_color,
    );
}

/// Draw the pending-message block at the top of the dock.
///
/// The dock only allocates the rows measured by [`super::pending::PendingState::lines`],
/// so an empty block draws nothing and the transcript keeps those rows.
fn draw_pending(frame: &mut Frame, area: Rect, ui: &UiState) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let lines = ui
        .pending
        .lines(width)
        .into_iter()
        .take(area.height as usize)
        .map(|line| styled_line(&line, width, ui.no_color))
        .collect::<Vec<_>>();
    Paragraph::new(Text::from(lines)).render(area, frame.buffer_mut());
}

/// Draw the bordered fullscreen editor and place the cursor.
///
/// The editor has horizontal top and bottom borders, no side borders, one
/// column of horizontal padding, and scroll indicators on the borders (`↑N`
/// above, `↓N` below). The agent activity is embedded in the top border on the
/// right; the completion list is drawn by the caller directly under the dock's
/// editor section, never over the transcript.
fn draw_fullscreen_editor(frame: &mut Frame, area: Rect, ui: &UiState) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let bordered = area.height >= dock::MIN_EDITOR_ROWS;
    let content_rows = if bordered {
        area.height - dock::EDITOR_BORDER_ROWS
    } else {
        area.height
    };
    let content_width = dock::editor_content_width(area.width);
    let view = ui
        .editor
        .view(content_width as usize, content_rows as usize);

    if bordered {
        let up = (view.hidden_above() > 0).then(|| format!("↑{}", view.hidden_above()));
        let activity = ui.activity.get().border_label(ui.spinner_frame);
        draw_editor_border(
            frame,
            area,
            area.y,
            up.as_deref(),
            activity.as_deref(),
            ui.no_color,
        );

        let down = (view.hidden_below() > 0).then(|| format!("↓{}", view.hidden_below()));
        draw_editor_border(
            frame,
            area,
            area.y + area.height - 1,
            None,
            down.as_deref(),
            ui.no_color,
        );
    }

    let content_area = Rect {
        x: area.x + dock::EDITOR_PADDING.min(area.width),
        y: area.y + u16::from(bordered),
        width: content_width,
        height: content_rows,
    };
    let lines = view
        .lines
        .iter()
        .map(|text| Line::from(text.clone()))
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Text::from(lines)), content_area);

    frame.set_cursor_position(Position {
        x: content_area.x + view.cursor_col.min(content_width.saturating_sub(1)),
        y: content_area.y + view.cursor_row.min(content_rows.saturating_sub(1) as usize) as u16,
    });
}

/// Draw one horizontal editor border, optionally with a left and right label.
///
/// The border is a plain run of `─`; labels overwrite border cells, so no
/// vertical side borders are ever drawn. A label that cannot fit is truncated
/// with `…`, and the right label is dropped when the left one leaves no room.
fn draw_editor_border(
    frame: &mut Frame,
    area: Rect,
    y: u16,
    left: Option<&str>,
    right: Option<&str>,
    no_color: bool,
) {
    let border_style = Theme::new(no_color).border();
    let row = Rect {
        x: area.x,
        y,
        width: area.width,
        height: 1,
    };
    let border = Line::from(Span::styled("─".repeat(area.width as usize), border_style));
    frame.render_widget(Paragraph::new(border), row);

    let mut used_from_left = 0u16;
    if let Some(left) = left {
        let text = footer::truncate_text(left, area.width.saturating_sub(2) as usize);
        let width = text_width(&text);
        if width > 0 {
            frame.render_widget(
                Paragraph::new(Line::from(text)),
                Rect {
                    x: area.x + 1,
                    y,
                    width,
                    height: 1,
                },
            );
            used_from_left = 1 + width + 1;
        }
    }

    if let Some(right) = right {
        let available = area.width.saturating_sub(used_from_left + 1) as usize;
        let text = footer::truncate_text(right, available);
        let width = text_width(&text);
        if width > 0 {
            frame.render_widget(
                Paragraph::new(Line::from(text)),
                Rect {
                    x: area.right() - width,
                    y,
                    width,
                    height: 1,
                },
            );
        }
    }
}

fn text_width(text: &str) -> u16 {
    u16::try_from(unicode_width::UnicodeWidthStr::width(text)).unwrap_or(u16::MAX)
}

/// Content identity of a cached Fullscreen document, independent of width.
///
/// The transcript revision covers appended lines, streaming deltas, and tool
/// results. The header revision covers `/resume` replacement and a resources
/// toggle. The two small maps cover per-block thinking collapse and per-card
/// tool expansion.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DocumentKey {
    revision: u64,
    header: u64,
    thinking: Vec<(usize, bool)>,
    expanded: Vec<(usize, bool)>,
}

/// Cache key of one physical block layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BlockKey {
    width: usize,
    id: usize,
    kind: u8,
    collapsed: bool,
}

/// Cache key of one rendered tool card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ToolKey {
    width: usize,
    id: usize,
    expanded: bool,
    state: u8,
}

/// Assembled Fullscreen documents and the cached physical lines behind them.
///
/// Scrolling never re-lays a block: the document for a width is reused until
/// the transcript revision, the header, or a collapse state changes. A
/// streaming block is the only part re-rendered per frame, so a long history
/// costs one cached lookup per block instead of a Markdown layout.
#[derive(Debug, Default)]
pub struct DocumentCache {
    key: Option<DocumentKey>,
    documents: Vec<(usize, Rc<FullscreenDocument>)>,
    blocks: BTreeMap<BlockKey, Vec<StyledLine>>,
    tools: BTreeMap<ToolKey, Vec<StyledLine>>,
    block_renders: usize,
}

impl DocumentCache {
    /// Number of block/card layouts performed since the cache was created.
    ///
    /// Tests use this as a deterministic cache-hit signal instead of timing.
    pub fn block_renders(&self) -> usize {
        self.block_renders
    }

    /// Cached document count; at most one per measured width.
    pub fn document_count(&self) -> usize {
        self.documents.len()
    }

    fn prepare(&mut self, ui: &UiState) {
        let revision = ui.transcript.borrow().revision();
        let key = DocumentKey {
            revision,
            header: ui.header.revision(),
            thinking: ui.thinking.borrow().entries(),
            expanded: ui.tools_expanded.borrow().entries(),
        };
        if self.key.as_ref() != Some(&key) {
            self.key = Some(key);
            self.documents.clear();
        }
    }

    fn cached_document(&self, width: usize) -> Option<Rc<FullscreenDocument>> {
        self.documents
            .iter()
            .find(|(cached, _)| *cached == width)
            .map(|(_, document)| Rc::clone(document))
    }

    fn store_document(&mut self, width: usize, document: Rc<FullscreenDocument>) {
        self.documents.push((width, document));
        // A frame measures at most two widths (with and without the scrollbar
        // column). Keeping a small window bounds memory without thrashing.
        while self.documents.len() > MAX_CACHED_DOCUMENTS {
            self.documents.remove(0);
        }
    }
}

/// Cached document widths kept per content revision.
const MAX_CACHED_DOCUMENTS: usize = 4;

/// Render the Fullscreen document: the startup header and loaded resources
/// followed by the transcript blocks.
///
/// User messages become padded background blocks (no `> ` marker), assistant
/// blocks go through [`markdown::render`], thinking blocks are gray italic
/// Markdown with their per-block collapse state, status blocks use their
/// dedicated marker and color, and tool calls become their own cards. The
/// result is one physical-line list, so the streaming block is re-rendered in
/// place every frame while the scroll model keeps the user's position unless
/// the view follows the end.
pub fn fullscreen_lines(ui: &UiState, width: usize) -> Vec<StyledLine> {
    fullscreen_document(ui, width).lines.clone()
}

/// Render the Fullscreen document together with its clickable regions.
///
/// The regions are document-relative row ranges; a click resolves through
/// [`super::UiState::apply_mouse`] after mapping the screen row through the
/// scroll view. Keeping the mapping separate from the draw means a click can
/// never change the editor buffer.
///
/// The assembled document and every finished block layout are cached on
/// [`super::UiState`], so a scroll-only frame returns the previous document.
pub fn fullscreen_document(ui: &UiState, width: usize) -> Rc<FullscreenDocument> {
    let width = width.max(1);
    let mut cache = ui.document_cache.borrow_mut();
    cache.prepare(ui);
    if let Some(document) = cache.cached_document(width) {
        return document;
    }
    let document = Rc::new(build_fullscreen_document(ui, width, &mut cache));
    cache.store_document(width, Rc::clone(&document));
    document
}

fn build_fullscreen_document(
    ui: &UiState,
    width: usize,
    cache: &mut DocumentCache,
) -> FullscreenDocument {
    let width = width.max(1);
    let mut document = FullscreenDocument::default();

    let header = ui.header.render(width);
    if !header.is_empty() {
        let start = document.lines.len();
        document.lines.extend(header);
        if ui.header.show_resources {
            document.hits.push(HitRegion::new(
                HitTarget::Resources,
                start..document.lines.len(),
            ));
        }
    }

    let transcript = ui.transcript.borrow();
    let blocks = transcript.blocks_shared();
    let tools = transcript.tools();

    // Tool cards claim the block ids of their Inline call/result lines. The
    // card is drawn once, at the first claimed block, and the remaining lines
    // are skipped so a call is never rendered twice.
    let mut owners: BTreeMap<usize, usize> = BTreeMap::new();
    let mut anchors: BTreeMap<usize, usize> = BTreeMap::new();
    for (index, tool) in tools.iter().enumerate() {
        for block in &tool.blocks {
            owners.insert(*block, index);
        }
        if let Some(first) = tool.blocks.iter().min() {
            anchors.insert(*first, index);
        }
    }

    let expanded = ui.tools_expanded.borrow();
    let thinking = ui.thinking.borrow();
    let mut previous: Option<LineKind> = None;

    for block in blocks.iter() {
        if let Some(&index) = owners.get(&block.id) {
            previous = Some(block.kind);
            if anchors.get(&block.id) != Some(&index) {
                continue;
            }
            let tool = &tools[index];
            let is_expanded = expanded.is_expanded(tool.id);
            separate_block(&mut document.lines);
            let start = document.lines.len();
            let card = cached_tool_lines(cache, tool, width, is_expanded);
            document.lines.extend(card);
            document.hits.push(HitRegion::new(
                HitTarget::Tool(tool.id),
                start..document.lines.len(),
            ));
            // Cards are separated from the next block by one blank row; the
            // trailing trim at the end removes it after the last card.
            document.lines.push(StyledLine::blank());
            continue;
        }

        // One blank row between messages, and one row around status and tool
        // blocks. `separate_block` never doubles an existing blank row, so
        // consecutive tool lines do not grow an empty row each.
        if wants_gap(block.kind) || previous.is_some_and(wants_gap) {
            separate_block(&mut document.lines);
        }
        previous = Some(block.kind);

        let start = document.lines.len();
        let collapsed = block.kind == LineKind::Thinking && thinking.is_collapsed(block.id);
        let lines = cached_block_lines(cache, block, width, collapsed);
        document.lines.extend(lines);
        // A collapsed summary row stays clickable, so the same click that
        // folded the block can expand it again.
        if block.kind == LineKind::Thinking && document.lines.len() > start {
            document.hits.push(HitRegion::new(
                HitTarget::Thinking(block.id),
                start..document.lines.len(),
            ));
        }
    }

    drop(thinking);
    drop(expanded);
    drop(transcript);
    while document.lines.last().is_some_and(StyledLine::is_blank) {
        document.lines.pop();
    }
    // A trimmed trailing blank can shorten the last region; never point past
    // the document.
    let len = document.lines.len();
    for region in &mut document.hits {
        region.lines.end = region.lines.end.min(len);
    }
    document
        .hits
        .retain(|region| region.lines.start < region.lines.end);
    document
}

/// Physical lines of one block, from the cache when the block is finished.
fn cached_block_lines(
    cache: &mut DocumentCache,
    block: &transcript::Block,
    width: usize,
    collapsed: bool,
) -> Vec<StyledLine> {
    let key = BlockKey {
        width,
        id: block.id,
        kind: block.kind as u8,
        collapsed,
    };
    // Only the streaming block can change between frames, so it always
    // re-renders while finished blocks are immutable and cacheable.
    if !block.streaming {
        if let Some(lines) = cache.blocks.get(&key) {
            return lines.clone();
        }
    }
    cache.block_renders += 1;
    let lines = render_block(block, width, collapsed);
    if !block.streaming {
        cache.blocks.insert(key, lines.clone());
    }
    lines
}

/// Render one block's Markdown or status shape at `width` columns.
fn render_block(block: &transcript::Block, width: usize, collapsed: bool) -> Vec<StyledLine> {
    match block.kind {
        LineKind::User => markdown::user_message(&block.text, width),
        LineKind::Assistant => markdown::render(&block.text, width),
        LineKind::Thinking => blocks::thinking(&block.text, width, collapsed),
        kind @ (LineKind::Compaction | LineKind::BranchSummary) => {
            blocks::summary(kind, &block.text, width)
        }
        kind if blocks::is_status(kind) => blocks::status(kind, &block.text, width),
        kind => {
            let style = line_style(kind, false);
            let mut lines = Vec::new();
            for part in block.text.split('\n') {
                if part.is_empty() {
                    lines.push(StyledLine::blank());
                } else {
                    lines.extend(markdown::wrap(&[StyledSpan::styled(part, style)], width));
                }
            }
            lines
        }
    }
}

/// Rendered tool card, cached until its state, expansion, or width changes.
fn cached_tool_lines(
    cache: &mut DocumentCache,
    tool: &tool_render::ToolExecution,
    width: usize,
    expanded: bool,
) -> Vec<StyledLine> {
    let key = ToolKey {
        width,
        id: tool.id,
        expanded,
        state: tool.state as u8,
    };
    if let Some(lines) = cache.tools.get(&key) {
        return lines.clone();
    }
    cache.block_renders += 1;
    let lines = tool_render::render(tool, width, expanded);
    cache.tools.insert(key, lines.clone());
    lines
}

/// Whether a block keeps one blank row before it in the Fullscreen document.
///
/// Messages and status blocks get a readable gap on both sides; tool call and
/// tool result lines stay adjacent so one call never renders two empty rows.
fn wants_gap(kind: LineKind) -> bool {
    matches!(
        kind,
        LineKind::User
            | LineKind::Assistant
            | LineKind::Thinking
            | LineKind::Warning
            | LineKind::Error
            | LineKind::Aborted
            | LineKind::Truncated
            | LineKind::Compaction
            | LineKind::BranchSummary
    )
}

/// Insert one blank row between two chat blocks.
fn separate_block(lines: &mut Vec<StyledLine>) {
    if lines.last().is_some_and(|line| !line.is_blank()) {
        lines.push(StyledLine::blank());
    }
}

fn draw_fullscreen_transcript(frame: &mut Frame, area: Rect, ui: &mut UiState) {
    if area.height == 0 || area.width == 0 {
        ui.scroll.set_layout(0, area.height as usize);
        ui.hit_regions.clear();
        return;
    }

    // The scrollbar takes the rightmost column once the transcript overflows.
    // Measure with the full width first, then rewrap when the column is needed
    // so lines never run under the scrollbar.
    let mut width = area.width as usize;
    let mut document = fullscreen_document(ui, width);
    let scrollbar = document.lines.len() > area.height as usize;
    if scrollbar && width > 1 {
        width -= 1;
        document = fullscreen_document(ui, width);
    }

    ui.scroll
        .set_layout(document.lines.len(), area.height as usize);
    let range = ui.scroll.visible_range();
    let visible = document
        .lines
        .get(range.clone())
        .unwrap_or_default()
        .iter()
        .map(|line| styled_line(line, width, ui.no_color))
        .collect::<Vec<_>>();
    let text_area = Rect {
        width: width as u16,
        ..area
    };
    Paragraph::new(Text::from(visible)).render(text_area, frame.buffer_mut());
    ui.hit_regions.clone_from(&document.hits);

    if scrollbar && area.width > 1 {
        if let Some(bar) = ui.scroll.scrollbar() {
            draw_scrollbar(frame.buffer_mut(), area, bar, ui.no_color);
        }
    }
}

/// Convert one Markdown/block line to a ratatui line at `width` columns.
///
/// Background blocks are padded with spaces so the background reaches both
/// edges, and the background is also applied to the text spans: a span with no
/// background of its own would otherwise leave the glyph cells on the terminal
/// default and only the padding gray. `NO_COLOR` drops foreground and
/// background colors but keeps text modifiers.
fn styled_line(line: &StyledLine, width: usize, no_color: bool) -> Line<'static> {
    let theme = Theme::new(no_color);
    let mut spans = line
        .spans
        .iter()
        .map(|span| {
            let style = theme.apply(span.style);
            Span::styled(span.text.clone(), style)
        })
        .collect::<Vec<_>>();

    if let Some(background) = line.background {
        let style = theme.background(background);
        if style.bg.is_some() {
            for span in &mut spans {
                span.style = span.style.bg(background);
            }
        }
        let used = line.width().min(width);
        if used < width {
            spans.push(Span::styled(" ".repeat(width - used), style));
        }
    }

    Line::from(spans)
}

fn draw_scrollbar(buf: &mut Buffer, area: Rect, bar: Scrollbar, no_color: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = Theme::new(no_color);
    let track_style = theme.border();
    let thumb_style = theme.scrollbar_thumb();
    let x = area.right() - 1;
    for row in 0..area.height as usize {
        let in_thumb = row >= bar.start && row < bar.start + bar.len;
        let (symbol, style) = if in_thumb {
            ("█", thumb_style)
        } else {
            ("│", track_style)
        };
        let cell = &mut buf[(x, area.y + row as u16)];
        cell.set_symbol(symbol);
        cell.set_style(style);
    }
}

/// Render lines that left the tail into a buffer for `insert_before`.
pub fn draw_committed(buf: &mut Buffer, lines: &[TranscriptLine], no_color: bool) {
    let text = Text::from(
        lines
            .iter()
            .map(|line| transcript_line(line, no_color))
            .collect::<Vec<_>>(),
    );
    Paragraph::new(text).render(buf.area, buf);
}

fn draw_tail(
    buf: &mut Buffer,
    area: Rect,
    layout: &Layout,
    tail: &[TranscriptLine],
    no_color: bool,
) {
    let tail_area = Rect {
        x: area.x,
        y: area.y + layout.spacer,
        width: area.width,
        height: layout.tail,
    };
    // Bottom-align the tail so the newest line is always just above the editor.
    let visible = tail.len().min(layout.tail as usize);
    let start = tail.len() - visible;
    let text = Text::from(
        tail[start..]
            .iter()
            .map(|line| transcript_line(line, no_color))
            .collect::<Vec<_>>(),
    );
    let render_area = Rect {
        x: tail_area.x,
        y: tail_area.y + layout.tail.saturating_sub(visible as u16),
        width: tail_area.width,
        height: visible as u16,
    };
    Paragraph::new(text).render(render_area, buf);
}

/// Draw the candidate overlay immediately above the editor.
fn draw_completion(buf: &mut Buffer, area: Rect, completion: &CompletionState, no_color: bool) {
    if area.height == 0 || completion.is_empty() {
        return;
    }

    // The overlay shares rows with the bottom of the transcript tail. Clear
    // those rows first so a shorter candidate line cannot leave old transcript
    // text visible after the description.
    Clear.render(area, buf);

    let theme = Theme::new(no_color);
    let selected_style = theme.completion_selected();
    let description_style = theme.completion_description();

    // On a very short viewport the overlay may have fewer rows than there are
    // candidates. Show the window that contains the selected row instead of
    // always starting at the first candidate.
    let height = area.height as usize;
    let start = completion
        .selected()
        .saturating_sub(height.saturating_sub(1));
    let lines = completion
        .candidates()
        .iter()
        .skip(start)
        .take(height)
        .enumerate()
        .map(|(offset, candidate)| {
            let index = start + offset;
            let marker = if index == completion.selected() {
                "> "
            } else {
                "  "
            };
            Line::from(vec![
                Span::styled(
                    format!("{marker}{:<14}", candidate.label()),
                    if index == completion.selected() {
                        selected_style
                    } else {
                        Style::default()
                    },
                ),
                Span::raw(" "),
                Span::styled(candidate.description.clone(), description_style),
            ])
        })
        .collect::<Vec<_>>();
    Paragraph::new(Text::from(lines)).render(area, buf);
}

/// Convert one logical transcript line to a styled ratatui line.
pub fn transcript_line(line: &TranscriptLine, no_color: bool) -> Line<'static> {
    Line::from(Span::styled(
        line.text.clone(),
        line_style(line.kind, no_color),
    ))
}

fn line_style(kind: LineKind, no_color: bool) -> Style {
    let theme = Theme::new(no_color);
    match kind {
        LineKind::Startup => theme.text(),
        LineKind::Info => theme.info(),
        LineKind::Warning | LineKind::Aborted => theme.warning(),
        LineKind::User => theme.user(),
        LineKind::Assistant => theme.assistant(),
        // Inline keeps the v1 dark thinking lines; the gray italic block style
        // belongs to the Fullscreen thinking block (see `blocks::thinking`).
        LineKind::Thinking => theme.muted(),
        LineKind::Tool => theme.tool_pending(),
        LineKind::ToolResult => theme.text(),
        LineKind::Compaction => theme.summary_compaction(),
        LineKind::BranchSummary => theme.summary_branch(),
        LineKind::ToolError | LineKind::Error | LineKind::Truncated => theme.error(),
    }
}

fn status_style(no_color: bool) -> Style {
    Theme::new(no_color).muted()
}

/// Helper for tests and callers that need to know the viewport height cap.
pub fn viewport_height(terminal_height: u16) -> u16 {
    let half = terminal_height / 2;
    half.clamp(3, TAIL_LINES as u16 + 7)
}

/// Convenience wrapper for callers that render no completion overlay.
pub fn draw_parts(
    frame: &mut Frame,
    transcript: &Transcript,
    editor: &Editor,
    status: &Status,
    no_color: bool,
) {
    draw_parts_with_completion(
        frame,
        transcript,
        editor,
        &CompletionState::default(),
        status,
        no_color,
    );
}

/// Render the viewport with a completion overlay; the editor, overlay, and
/// status are supplied separately so tests do not need a full [`UiState`].
pub fn draw_parts_with_completion(
    frame: &mut Frame,
    transcript: &Transcript,
    editor: &Editor,
    completion: &CompletionState,
    status: &Status,
    no_color: bool,
) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    let width = area.width as usize;
    let layout = layout_with_completion(area.height, editor.line_count(), completion.len());

    let tail = transcript.tail(width, layout.tail as usize);
    draw_tail(frame.buffer_mut(), area, &layout, &tail, no_color);

    let completion_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail - layout.completion,
        width: area.width,
        height: layout.completion,
    };
    draw_completion(frame.buffer_mut(), completion_area, completion, no_color);

    let editor_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail,
        width: area.width,
        height: layout.editor,
    };
    draw_editor(frame, editor_area, editor);

    let status_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail + layout.editor,
        width: area.width,
        height: 1,
    };
    draw_status(frame, status_area, status, no_color);
}

fn draw_editor(frame: &mut Frame, area: Rect, editor: &Editor) {
    let view = editor.view(area.width as usize, area.height as usize);
    let lines = view
        .lines
        .iter()
        .map(|text| Line::from(text.clone()))
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Text::from(lines)), area);
    frame.set_cursor_position(Position {
        x: area.x + view.cursor_col.min(area.width.saturating_sub(1)),
        y: area.y + view.cursor_row as u16,
    });
}

fn draw_status(frame: &mut Frame, area: Rect, status: &Status, no_color: bool) {
    let status_line = Line::from(Span::styled(status.display_line(), status_style(no_color)));
    frame.render_widget(Paragraph::new(Text::from(vec![status_line])), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    #[test]
    fn a_line_background_paints_the_text_spans_too() {
        // A user message carries a line background and unstyled spans. The
        // glyph cells must get that background as well, otherwise only the
        // trailing padding turns gray and the typed text sits on the terminal
        // default.
        let line = StyledLine {
            spans: vec![StyledSpan::plain("hello")],
            background: Some(Color::DarkGray),
        };
        let rendered = styled_line(&line, 10, false);
        assert_eq!(rendered.width(), 10);
        assert!(
            rendered
                .spans
                .iter()
                .all(|span| span.style.bg == Some(Color::DarkGray)),
            "{:?}",
            rendered.spans
        );
        // The text span keeps its own foreground and modifiers.
        assert_eq!(rendered.spans[0].content.as_ref(), "hello");

        // `NO_COLOR` drops the background everywhere, including the padding.
        let plain = styled_line(&line, 10, true);
        assert!(plain.spans.iter().all(|span| span.style.bg.is_none()));
    }

    #[test]
    fn tall_viewports_keep_eight_tail_lines() {
        let first = layout(15, 1);
        assert_eq!(
            first,
            Layout {
                spacer: 5,
                tail: 8,
                completion: 0,
                editor: 1,
                status: 1,
                total: 15,
            }
        );
        let tall = layout(15, 6);
        assert_eq!(tall.spacer, 0);
        assert_eq!(tall.tail, 8);
        assert_eq!(tall.editor, 6);
    }

    #[test]
    fn completion_rows_overlay_the_tail_without_changing_it() {
        let overlay = layout_with_completion(15, 1, 3);
        assert_eq!(overlay.completion, 3);
        assert_eq!(overlay.spacer, 5);
        assert_eq!(overlay.tail, 8);
        assert_eq!(overlay.editor, 1);

        let capped = layout_with_completion(15, 1, 9);
        assert_eq!(capped.completion, 5);
        assert_eq!(capped.tail, 8);
        assert_eq!(capped.spacer, 5);

        let short = layout_with_completion(10, 6, 5);
        assert_eq!(short.completion, 3);
        assert_eq!(short.tail, 3);
        assert_eq!(short.spacer, 0);
        assert_eq!(short.editor, 6);
    }

    #[test]
    fn short_viewports_shrink_the_tail_first() {
        let short = layout(10, 1);
        assert_eq!(short.tail, 8);
        assert_eq!(short.spacer, 0);

        let grown = layout(10, 6);
        assert_eq!(grown.editor, 6);
        assert_eq!(grown.tail, 3);
        assert_eq!(grown.spacer, 0);

        let tiny = layout(4, 6);
        assert_eq!(tiny.editor, 2);
        assert_eq!(tiny.tail, 1);
        assert_eq!(tiny.spacer, 0);
    }
}
