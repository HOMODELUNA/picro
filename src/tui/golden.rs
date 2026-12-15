//! Frame-to-text helpers for TUI golden snapshots (spec section 11.11).
//!
//! Every TUI parity ticket compares the *visible* frame produced by a
//! `ratatui` `TestBackend` with a checked-in fixture under
//! `tests/fixtures/tui/<width>x<height>/`. Rows are right-trimmed and joined
//! with `\n` so a snapshot never depends on trailing padding cells, and the
//! terminal scrollback is never part of a snapshot: Inline mode commits
//! finished lines with `Terminal::insert_before`, and those rows are outside the
//! frame.
//!
//! Tests render through [`snapshot_frame`], compare with [`assert_matches`], and
//! resolve fixture paths with [`fixture_path`]. No test starts a real terminal,
//! touches the network, or reads the user's real agent directory.

use std::fs;
use std::path::{Path, PathBuf};

use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;

/// Environment variable that rewrites fixtures instead of comparing them.
///
/// This is a developer workflow only: CI and normal runs never set it, so a
/// snapshot test always compares against the committed fixture.
pub const UPDATE_ENV: &str = "UPDATE_TUI_GOLDEN";

/// Canonical text form of a rendered buffer.
///
/// Each frame row is trimmed of trailing whitespace and rows are joined with
/// `\n`. The result has no trailing newline; fixture files store one trailing
/// newline for normal text-file diffs and [`assert_matches`] removes it.
pub fn frame_text(buffer: &Buffer) -> String {
    let area = buffer.area;
    let mut text = String::new();
    for y in area.top()..area.bottom() {
        if y > area.top() {
            text.push('\n');
        }
        let mut row = String::new();
        for x in area.left()..area.right() {
            row.push_str(buffer[(x, y)].symbol());
        }
        text.push_str(row.trim_end());
    }
    text
}

/// Draw one frame into a `TestBackend` of `width` x `height` and return its
/// canonical text form.
pub fn snapshot_frame<F>(width: u16, height: u16, draw: F) -> String
where
    F: FnOnce(&mut Frame),
{
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("TestBackend terminal");
    terminal.draw(draw).expect("draw into TestBackend");
    frame_text(terminal.backend().buffer())
}

/// Path of a checked-in TUI fixture, e.g. `fixture_path("80x24", "startup.txt")`.
pub fn fixture_path(size: &str, name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("tui")
        .join(size)
        .join(name)
}

/// Compare `actual` with the fixture at `path`.
///
/// With [`UPDATE_ENV`] set to `1` the fixture is rewritten and the comparison is
/// skipped; otherwise a missing fixture is a failure, never a silent pass. Any
/// other value (including a stray `0`) compares as usual, so an inherited
/// environment cannot turn the whole suite green.
pub fn assert_matches(actual: &str, path: &Path) {
    if std::env::var(UPDATE_ENV).is_ok_and(|value| value == "1") {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture directory");
        }
        fs::write(path, format!("{actual}\n")).expect("write TUI fixture");
        return;
    }

    let committed = fs::read_to_string(path).unwrap_or_else(|error| {
        panic!(
            "missing TUI fixture {}: {error}\nrun with {UPDATE_ENV}=1 to create it",
            path.display()
        )
    });
    let expected = committed.strip_suffix('\n').unwrap_or(&committed);
    assert_eq!(
        expected,
        actual,
        "TUI frame differs from {}\nrun with {UPDATE_ENV}=1 to regenerate it",
        path.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;
    use ratatui::text::Line;
    use ratatui::widgets::{Paragraph, Widget};

    #[test]
    fn frame_text_trims_trailing_padding_and_keeps_blank_rows() {
        let mut buffer = Buffer::empty(Rect::new(0, 0, 6, 3));
        Paragraph::new("ab").render(buffer.area, &mut buffer);
        assert_eq!(frame_text(&buffer), "ab\n\n");

        let mut wide = Buffer::empty(Rect::new(0, 0, 4, 1));
        Paragraph::new("你好").render(wide.area, &mut wide);
        let text = frame_text(&wide);
        assert!(text.starts_with('你'), "{text:?}");
        assert_eq!(text.trim_end(), text, "trailing padding is trimmed");
    }

    #[test]
    fn snapshot_frame_matches_a_direct_testbackend_draw() {
        let text = snapshot_frame(10, 2, |frame| {
            frame.render_widget(
                Paragraph::new(Line::from("hello")),
                Rect::new(0, 0, frame.area().width, 1),
            );
        });
        assert_eq!(text, "hello\n");
    }
}
