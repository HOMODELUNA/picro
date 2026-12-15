//! Pure ratatui rendering for the inline viewport.
//!
//! [`draw`] only reads [`super::UiState`] and the frame area, so the same code
//! renders into a real crossterm backend and into `TestBackend` snapshots.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Clear, Paragraph, Widget};

use super::UiState;
use super::editor::{Editor, MAX_EDITOR_LINES};
use super::status::Status;
use super::transcript::{Line as TranscriptLine, LineKind, TAIL_LINES, Transcript};

/// Row allocation inside the fixed inline viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Unused rows at the top of the viewport; they keep the total height
    /// constant while the editor grows.
    pub spacer: u16,
    pub tail: u16,
    pub editor: u16,
    pub status: u16,
    pub total: u16,
}

/// Split a viewport into tail, editor, and status rows.
///
/// The tail keeps [`TAIL_LINES`] rows whenever the viewport is tall enough for
/// the editor's current size. When the terminal half-height cap (applied by the
/// caller when choosing the viewport height) leaves less room, the tail loses
/// rows first, then the editor scrolls internally.
pub fn layout(viewport_height: u16, editor_lines: usize) -> Layout {
    let total = viewport_height.max(3);
    let editor_capacity = total.saturating_sub(2).clamp(1, MAX_EDITOR_LINES as u16);
    let editor = (editor_lines.max(1) as u16).min(editor_capacity);
    let tail = (TAIL_LINES as u16).min(total.saturating_sub(editor + 1));
    let spacer = total.saturating_sub(tail + editor + 1);
    Layout {
        spacer,
        tail,
        editor,
        status: 1,
        total,
    }
}

/// Draw the whole inline viewport.
pub fn draw(frame: &mut Frame, ui: &UiState) {
    draw_parts(
        frame,
        &ui.transcript.borrow(),
        &ui.editor,
        &ui.status,
        ui.no_color,
    );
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

/// Convert one logical transcript line to a styled ratatui line.
pub fn transcript_line(line: &TranscriptLine, no_color: bool) -> Line<'static> {
    Line::from(Span::styled(
        line.text.clone(),
        line_style(line.kind, no_color),
    ))
}

fn line_style(kind: LineKind, no_color: bool) -> Style {
    if no_color {
        return match kind {
            LineKind::User => Style::default().add_modifier(Modifier::BOLD),
            _ => Style::default(),
        };
    }

    match kind {
        LineKind::Startup => Style::default(),
        LineKind::Info => Style::default().fg(Color::Green),
        LineKind::User => Style::default().add_modifier(Modifier::BOLD),
        LineKind::Assistant => Style::default(),
        LineKind::Thinking => Style::default().fg(Color::DarkGray),
        LineKind::Tool => Style::default().fg(Color::Yellow),
        LineKind::ToolResult => Style::default(),
        LineKind::ToolError | LineKind::Error => Style::default().fg(Color::Red),
    }
}

fn status_style(no_color: bool) -> Style {
    if no_color {
        Style::default()
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

/// Helper for tests and callers that need to know the viewport height cap.
pub fn viewport_height(terminal_height: u16) -> u16 {
    let half = terminal_height / 2;
    half.clamp(3, TAIL_LINES as u16 + 7)
}

/// Convenience wrapper used by snapshots: the editor and status are supplied
/// separately so tests do not need a full [`UiState`].
pub fn draw_parts(
    frame: &mut Frame,
    transcript: &Transcript,
    editor: &Editor,
    status: &Status,
    no_color: bool,
) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    let width = area.width as usize;
    let layout = layout(area.height, editor.line_count());

    let tail = transcript.tail(width, layout.tail as usize);
    draw_tail(frame.buffer_mut(), area, &layout, &tail, no_color);

    let editor_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail,
        width: area.width,
        height: layout.editor,
    };
    let view = editor.view(width, layout.editor as usize);
    let lines = view
        .lines
        .iter()
        .map(|text| Line::from(text.clone()))
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Text::from(lines)), editor_area);

    let status_area = Rect {
        x: area.x,
        y: area.y + layout.spacer + layout.tail + layout.editor,
        width: area.width,
        height: 1,
    };
    let status_line = Line::from(Span::styled(status.display_line(), status_style(no_color)));
    frame.render_widget(Paragraph::new(Text::from(vec![status_line])), status_area);

    frame.set_cursor_position(Position {
        x: editor_area.x + view.cursor_col.min(editor_area.width.saturating_sub(1)),
        y: editor_area.y + view.cursor_row as u16,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tall_viewports_keep_eight_tail_lines() {
        let first = layout(15, 1);
        assert_eq!(
            first,
            Layout {
                spacer: 5,
                tail: 8,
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
