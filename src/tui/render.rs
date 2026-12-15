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
use super::completion::CompletionState;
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
    /// Completion overlay rows directly above the editor.
    pub completion: u16,
    pub editor: u16,
    pub status: u16,
    pub total: u16,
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
    draw_parts_with_completion(
        frame,
        &ui.transcript.borrow(),
        &ui.editor,
        &ui.completion,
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

/// Draw the candidate overlay immediately above the editor.
fn draw_completion(buf: &mut Buffer, area: Rect, completion: &CompletionState, no_color: bool) {
    if area.height == 0 || completion.is_empty() {
        return;
    }

    // The overlay shares rows with the bottom of the transcript tail. Clear
    // those rows first so a shorter candidate line cannot leave old transcript
    // text visible after the description.
    Clear.render(area, buf);

    let selected_style = if no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    };
    let description_style = if no_color {
        Style::default()
    } else {
        Style::default().fg(Color::DarkGray)
    };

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
