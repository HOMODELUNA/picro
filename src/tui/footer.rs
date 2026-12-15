//! The two-line fullscreen footer (spec section 11.11.3).
//!
//! ```text
//! ~/src/project (main) • session-name
//! ↑1.2k ↓300 R5k W0 12.3%/$0.004                    openai/gpt-5.1 • medium
//! ```
//!
//! Everything here is a pure function of the footer state, the status values,
//! and the available width so the layout can be unit-tested without a terminal.
//! `draw` only turns the computed lines into a `ratatui` widget.
//!
//! Width rules:
//!
//! - Line one is truncated with `…` when the location is too wide.
//! - Line two keeps the model side on the right while the usage side still has
//!   [`MIN_USAGE_WIDTH`] columns; if not, the model side is omitted and the
//!   usage side gets the whole line. Either way the usage side is truncated
//!   first.

use std::path::{Path, PathBuf};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Widget};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::status::{Status, format_cost, format_tokens};
use super::theme::Theme;

/// Footer rows reserved by the dock.
pub const ROWS: u16 = 2;

/// Context usage above this percentage is shown as a warning.
pub const WARNING_PERCENT: f64 = 70.0;

/// Context usage above this percentage is shown as an error.
pub const ERROR_PERCENT: f64 = 90.0;

/// Narrowest usage column that still keeps the model side; below this the
/// model side is omitted instead of squeezing the usage numbers.
pub const MIN_USAGE_WIDTH: usize = 12;

/// Separator between the location parts.
pub const PART_SEPARATOR: &str = " • ";

/// Values the footer needs beyond [`Status`]: where the session runs and which
/// slice of history is loaded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FooterState {
    pub cwd: PathBuf,
    /// Home directory used to shorten `cwd` to `~`.
    pub home: Option<PathBuf>,
    /// Current git branch, when the working directory is a checkout.
    pub branch: Option<String>,
    /// Session display name (`/name`), when one was recorded.
    pub session: Option<String>,
    /// Thinking level shown next to the model.
    pub thinking: String,
}

impl FooterState {
    /// State without filesystem probes; used by tests and snapshots.
    pub fn new(cwd: impl Into<PathBuf>, thinking: impl Into<String>) -> Self {
        Self {
            cwd: cwd.into(),
            home: None,
            branch: None,
            session: None,
            thinking: thinking.into(),
        }
    }

    /// Resolve the home directory and the git branch.
    ///
    /// Both probes tolerate failure: without a home directory the cwd stays
    /// absolute, and without a repository the branch is simply omitted.
    pub fn detect(cwd: &Path, thinking: &str) -> Self {
        Self {
            cwd: cwd.to_path_buf(),
            home: dirs::home_dir(),
            branch: super::git::branch(cwd),
            session: None,
            thinking: thinking.to_string(),
        }
    }
}

/// Severity of the context-usage percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextLevel {
    Normal,
    Warning,
    Error,
}

/// One styled run of the usage row. `level` marks the context percentage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub level: Option<ContextLevel>,
}

impl Segment {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            level: None,
        }
    }

    fn context(text: impl Into<String>, level: ContextLevel) -> Self {
        Self {
            text: text.into(),
            level: Some(level),
        }
    }

    fn width(&self) -> usize {
        UnicodeWidthStr::width(self.text.as_str())
    }
}

/// The latest `session_info` name recorded in a session's entries.
pub fn session_name(entries: &[crate::session::Entry]) -> Option<&str> {
    entries
        .iter()
        .rev()
        .find(|entry| entry.entry_type == "session_info")
        .and_then(|entry| entry.data.get("name"))
        .and_then(|value| value.as_str())
        .filter(|name| !name.is_empty())
}

/// Shorten `cwd` with `~` when it is the home directory or below it.
pub fn display_path(cwd: &Path, home: Option<&Path>) -> String {
    let text = cwd.display().to_string();
    let Some(home) = home else {
        return text;
    };
    let home_text = home.display().to_string();
    if home_text.is_empty() {
        return text;
    }
    if text == home_text {
        return "~".to_string();
    }
    match text.strip_prefix(&home_text) {
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => text,
    }
}

/// Line one: `~/src/project (main) • session-name`.
pub fn location_text(state: &FooterState) -> String {
    let mut text = display_path(&state.cwd, state.home.as_deref());
    if let Some(branch) = state.branch.as_deref().filter(|branch| !branch.is_empty()) {
        text.push_str(&format!(" ({branch})"));
    }
    if let Some(session) = state
        .session
        .as_deref()
        .filter(|session| !session.is_empty())
    {
        text.push_str(PART_SEPARATOR);
        text.push_str(session);
    }
    text
}

/// Context usage as a percentage, capped at 100.
pub fn context_percent(status: &Status) -> f64 {
    if status.context_window == 0 {
        return 0.0;
    }
    let percent = status.context_tokens as f64 * 100.0 / status.context_window as f64;
    percent.min(100.0)
}

/// Warning above 70%, error above 90%.
pub fn context_level(percent: f64) -> ContextLevel {
    if percent > ERROR_PERCENT {
        ContextLevel::Error
    } else if percent > WARNING_PERCENT {
        ContextLevel::Warning
    } else {
        ContextLevel::Normal
    }
}

/// Usage segments: `↑1.2k ↓300 R5k W0 12.3%/$0.004`.
pub fn usage_segments(status: &Status) -> Vec<Segment> {
    let percent = context_percent(status);
    vec![
        Segment::plain(format!(
            "↑{} ↓{} R{} W{} ",
            format_tokens(status.input),
            format_tokens(status.output),
            format_tokens(status.cache_read),
            format_tokens(status.cache_write),
        )),
        Segment::context(format!("{percent:.1}%"), context_level(percent)),
        Segment::plain(format!("/{}", format_cost(status.cost))),
    ]
}

/// Model and thinking level shown on the right of line two.
pub fn model_text(state: &FooterState, status: &Status) -> String {
    let thinking = state.thinking.trim();
    if thinking.is_empty() {
        status.label()
    } else {
        format!("{} • {thinking}", status.label())
    }
}

/// Truncate `text` to `width` display columns, appending `…` when cut.
pub fn truncate_text(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    let mut kept = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let grapheme_width = UnicodeWidthStr::width(grapheme);
        if used + grapheme_width > width - 1 {
            break;
        }
        kept.push_str(grapheme);
        used += grapheme_width;
    }
    kept.push('…');
    kept
}

/// Truncate styled segments to `width` columns, appending `…` when cut.
pub fn truncate_segments(segments: &[Segment], width: usize) -> Vec<Segment> {
    if width == 0 {
        return Vec::new();
    }
    let total = segments.iter().map(Segment::width).sum::<usize>();
    if total <= width {
        return segments.to_vec();
    }

    let mut kept = Vec::new();
    let mut used = 0;
    'segments: for segment in segments {
        if used >= width - 1 {
            break;
        }
        let mut text = String::new();
        for grapheme in segment.text.graphemes(true) {
            let grapheme_width = UnicodeWidthStr::width(grapheme);
            if used + grapheme_width > width - 1 {
                kept.push(Segment {
                    text,
                    level: segment.level,
                });
                break 'segments;
            }
            text.push_str(grapheme);
            used += grapheme_width;
        }
        kept.push(Segment {
            text,
            level: segment.level,
        });
    }

    match kept.last_mut() {
        Some(last) => last.text.push('…'),
        None => kept.push(Segment::plain("…")),
    }
    kept
}

fn segment_width(segments: &[Segment]) -> usize {
    segments.iter().map(Segment::width).sum()
}

fn segment_spans(segments: &[Segment], no_color: bool) -> Vec<Span<'static>> {
    let theme = Theme::new(no_color);
    segments
        .iter()
        .map(|segment| {
            let style = match segment.level {
                Some(ContextLevel::Warning) => theme.warning(),
                Some(ContextLevel::Error) => theme.error(),
                Some(ContextLevel::Normal) | None => theme.text(),
            };
            Span::styled(segment.text.clone(), style)
        })
        .collect()
}

/// The two footer lines for `width` columns.
pub fn lines(
    state: &FooterState,
    status: &Status,
    width: usize,
    no_color: bool,
) -> [Line<'static>; 2] {
    let dim = Theme::new(no_color).muted();

    let location = truncate_text(&location_text(state), width);
    let location_line = Line::from(Span::styled(location, dim));

    let mut spans = Vec::new();
    let right = model_text(state, status);
    let right_width = UnicodeWidthStr::width(right.as_str());
    let usage = usage_segments(status);
    let keep_right = right_width > 0 && width >= right_width + 1 + MIN_USAGE_WIDTH;

    if keep_right {
        let budget = width - right_width - 1;
        let left = truncate_segments(&usage, budget);
        let used = segment_width(&left);
        spans.extend(segment_spans(&left, no_color));
        let padding = width.saturating_sub(used + right_width);
        if padding > 0 {
            spans.push(Span::raw(" ".repeat(padding)));
        }
        spans.push(Span::styled(right, dim));
    } else {
        spans.extend(segment_spans(&truncate_segments(&usage, width), no_color));
    }

    [location_line, Line::from(spans)]
}

/// Render both footer lines into `area`.
///
/// The dock shrinks the footer to one row on a very short terminal. That row
/// is the usage/model side, because the model and context percentage are the
/// critical status while the location line is repeated by the session itself.
pub fn draw(frame: &mut Frame, area: Rect, state: &FooterState, status: &Status, no_color: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let rows = lines(state, status, area.width as usize, no_color);
    let shown = if area.height >= ROWS {
        rows.to_vec()
    } else {
        let skip = (ROWS - area.height) as usize;
        rows.iter().skip(skip).cloned().collect()
    };
    let text = Text::from(shown);
    Paragraph::new(text).render(area, frame.buffer_mut());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Api, Compat, Cost, Model};
    use ratatui::style::Style;

    fn model() -> Model {
        Model {
            provider: "openai".to_string(),
            id: "gpt-5.1".to_string(),
            name: "GPT-5.1".to_string(),
            api: Api::OpenAiCompletions,
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key: None,
            headers: Default::default(),
            auth_header: None,
            reasoning: false,
            thinking_level_map: Default::default(),
            input: vec!["text".to_string()],
            cost: Cost::default(),
            context_window: 10_000,
            max_tokens: 100,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn status() -> Status {
        let mut status = Status::new(&model());
        status.context_tokens = 1_200;
        status.input = 1_200;
        status.output = 300;
        status.cache_read = 5_000;
        status.cache_write = 0;
        status.cost = 0.004;
        status
    }

    fn state() -> FooterState {
        FooterState {
            cwd: PathBuf::from("/home/user/src/picro"),
            home: Some(PathBuf::from("/home/user")),
            branch: Some("feat/tui".to_string()),
            session: Some("parity run".to_string()),
            thinking: "medium".to_string(),
        }
    }

    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>()
    }

    #[test]
    fn the_location_line_shows_cwd_branch_and_session() {
        assert_eq!(
            location_text(&state()),
            "~/src/picro (feat/tui) • parity run"
        );
    }

    #[test]
    fn home_is_replaced_with_a_tilde_only_at_a_path_boundary() {
        assert_eq!(
            display_path(Path::new("/home/user"), Some(Path::new("/home/user"))),
            "~"
        );
        assert_eq!(
            display_path(Path::new("/home/user/src"), Some(Path::new("/home/user"))),
            "~/src"
        );
        assert_eq!(
            display_path(Path::new("/home/user2"), Some(Path::new("/home/user"))),
            "/home/user2"
        );
        assert_eq!(display_path(Path::new("/work"), None), "/work");
        assert_eq!(
            display_path(Path::new("/work"), Some(Path::new(""))),
            "/work"
        );
    }

    #[test]
    fn location_parts_are_optional() {
        let mut state = state();
        state.branch = None;
        state.session = None;
        assert_eq!(location_text(&state), "~/src/picro");

        state.branch = Some(String::new());
        state.session = Some(String::new());
        assert_eq!(location_text(&state), "~/src/picro");
    }

    #[test]
    fn the_usage_and_model_lines_are_laid_out() {
        let lines = lines(&state(), &status(), 80, false);
        assert_eq!(text(&lines[0]), "~/src/picro (feat/tui) • parity run");
        assert_eq!(
            text(&lines[1]),
            format!(
                "↑1.2k ↓300 R5k W0 12.0%/$0.004{}openai/gpt-5.1 • medium",
                " ".repeat(80 - 30 - 23)
            )
        );
    }

    #[test]
    fn the_model_side_keeps_at_least_the_minimum_usage_width() {
        let status = status();
        let state = state();
        // Exactly wide enough: usage gets MIN_USAGE_WIDTH and the gap is one.
        // `usage` is 30 columns, so this width truncates it.
        let right = model_text(&state, &status);
        let exact = MIN_USAGE_WIDTH + 1 + UnicodeWidthStr::width(right.as_str());
        let exact_lines = lines(&state, &status, exact, true);
        let row = text(&exact_lines[1]);
        assert!(row.ends_with(&right), "{row:?}");
        assert!(row.contains('…'), "{row:?}");

        // One column narrower: the model side is dropped and usage fills it.
        let narrower = lines(&state, &status, exact - 1, true);
        let row = text(&narrower[1]);
        assert!(!row.contains("openai/gpt-5.1"), "{row:?}");
        assert!(row.starts_with("↑1.2k"), "{row:?}");
    }

    #[test]
    fn line_one_is_truncated_with_an_ellipsis() {
        let lines = lines(&state(), &status(), 20, true);
        let row = text(&lines[0]);
        assert_eq!(row, "~/src/picro (feat/t…");
        assert_eq!(UnicodeWidthStr::width(row.as_str()), 20);
    }

    #[test]
    fn truncation_is_width_aware_for_wide_graphemes() {
        assert_eq!(truncate_text("abcdef", 10), "abcdef");
        assert_eq!(truncate_text("abcdef", 4), "abc…");
        assert_eq!(truncate_text("abcdef", 1), "…");
        assert_eq!(truncate_text("abcdef", 0), "");
        assert_eq!(truncate_text("你好世界", 5), "你好…");
        assert!(UnicodeWidthStr::width(truncate_text("你好世界", 4).as_str()) <= 4);
    }

    #[test]
    fn segment_truncation_keeps_the_styled_context_marker() {
        let segments = usage_segments(&status());
        let kept = truncate_segments(&segments, 100);
        assert_eq!(kept, segments);

        let cut = truncate_segments(&segments, 8);
        let text = cut
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<String>();
        assert_eq!(text, "↑1.2k ↓…");
        assert!(cut.iter().all(|segment| segment.level.is_none()));
        assert_eq!(truncate_segments(&segments, 0), Vec::new());
    }

    #[test]
    fn context_thresholds_switch_at_seventy_and_ninety() {
        assert_eq!(context_level(0.0), ContextLevel::Normal);
        assert_eq!(context_level(70.0), ContextLevel::Normal);
        assert_eq!(context_level(70.1), ContextLevel::Warning);
        assert_eq!(context_level(90.0), ContextLevel::Warning);
        assert_eq!(context_level(90.1), ContextLevel::Error);
        assert_eq!(context_level(100.0), ContextLevel::Error);

        let mut status = status();
        status.context_tokens = 8_000;
        assert_eq!(
            usage_segments(&status)[1].level,
            Some(ContextLevel::Warning)
        );
        status.context_tokens = 9_500;
        assert_eq!(usage_segments(&status)[1].level, Some(ContextLevel::Error));
        status.context_window = 0;
        assert_eq!(context_percent(&status), 0.0);
        status.context_window = 1;
        status.context_tokens = 10;
        assert_eq!(context_percent(&status), 100.0);
    }

    #[test]
    fn no_color_keeps_the_structure_but_drops_the_styles() {
        let status = status();
        let state = state();
        let colored = lines(&state, &status, 80, false);
        let plain = lines(&state, &status, 80, true);
        assert_eq!(text(&colored[0]), text(&plain[0]));
        assert_eq!(text(&colored[1]), text(&plain[1]));
        assert!(
            plain
                .iter()
                .flat_map(|line| line.spans.iter())
                .all(|span| span.style == Style::default())
        );
        assert!(
            colored
                .iter()
                .flat_map(|line| line.spans.iter())
                .any(|span| span.style != Style::default())
        );

        let mut warning = status;
        warning.context_tokens = 8_000;
        let colored = lines(&state, &warning, 80, false);
        assert!(
            colored[1]
                .spans
                .iter()
                .any(|span| span.style.fg == Theme::new(false).warning().fg),
            "context percentage is highlighted as a warning"
        );
        warning.context_tokens = 9_500;
        let colored = lines(&state, &warning, 80, false);
        assert!(
            colored[1]
                .spans
                .iter()
                .any(|span| span.style.fg == Theme::new(false).error().fg),
            "context percentage is highlighted as an error"
        );
    }

    #[test]
    fn the_session_name_comes_from_the_latest_session_info_entry() {
        let entries = vec![
            crate::session::Entry {
                entry_type: "session_info".to_string(),
                id: "1".to_string(),
                parent_id: None,
                timestamp: "2026-01-01T00:00:00.000Z".to_string(),
                data: serde_json::json!({ "name": "first" })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
            crate::session::Entry {
                entry_type: "message".to_string(),
                id: "2".to_string(),
                parent_id: Some("1".to_string()),
                timestamp: "2026-01-01T00:00:01.000Z".to_string(),
                data: serde_json::json!({}).as_object().unwrap().clone(),
            },
            crate::session::Entry {
                entry_type: "session_info".to_string(),
                id: "3".to_string(),
                parent_id: Some("2".to_string()),
                timestamp: "2026-01-01T00:00:02.000Z".to_string(),
                data: serde_json::json!({ "name": "latest" })
                    .as_object()
                    .unwrap()
                    .clone(),
            },
        ];
        assert_eq!(session_name(&entries), Some("latest"));
        assert_eq!(session_name(&[]), None);
    }
}
