//! First-pass Markdown rendering for Fullscreen messages (spec 11.11.2).
//!
//! Everything here is pure: [`render`] turns assistant Markdown into a
//! [`StyledLine`] list for a given content width, and [`user_message`] renders a
//! Fullscreen user block with a background and one column of horizontal
//! padding. Wrapping is grapheme-aware and measured with `unicode-width`, so a
//! wide character, a long link, or a code line never overflows the requested
//! width.
//!
//! The first version intentionally implements structure, not syntax
//! highlighting: paragraphs, headings, ordered/unordered lists, fenced code
//! blocks, inline code, bold, italic, links (text only), line breaks, and blank
//! lines.

use std::collections::VecDeque;

use ratatui::style::{Color, Modifier, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Background used by Fullscreen user message blocks.
pub const USER_BACKGROUND: Color = Color::DarkGray;

/// One styled run of text inside a rendered line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    pub text: String,
    pub style: Style,
}

impl StyledSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            style: Style::default(),
        }
    }

    pub fn styled(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

/// One rendered physical line.
///
/// `background` is set for Fullscreen user blocks; the renderer fills the rest
/// of the row with spaces so the block reaches both edges at any width.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyledLine {
    pub spans: Vec<StyledSpan>,
    pub background: Option<Color>,
}

impl StyledLine {
    pub fn blank() -> Self {
        Self::default()
    }

    pub fn with_background(mut self, background: Color) -> Self {
        self.background = Some(background);
        self
    }

    pub fn text(&self) -> String {
        let mut text = String::new();
        for span in &self.spans {
            text.push_str(&span.text);
        }
        text
    }

    pub fn width(&self) -> usize {
        spans_width(&self.spans)
    }

    pub fn is_blank(&self) -> bool {
        self.spans.iter().all(|span| span.text.trim().is_empty())
    }
}

/// Render a Markdown document into physical lines of at most `width` columns.
pub fn render(text: &str, width: usize) -> Vec<StyledLine> {
    render_with_base(text, width, Style::default())
}

/// [`render`] with a base style applied to every run of text.
///
/// Fullscreen thinking blocks pass a gray italic base so the Markdown
/// structure (headings, lists, code, emphasis) is layered on top of the
/// thinking style instead of replacing it.
pub fn render_with_base(text: &str, width: usize, base: Style) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut in_code = false;

    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r');

        if in_code {
            if is_fence(line) {
                in_code = false;
            } else {
                lines.extend(code_line(line, width, base));
            }
            continue;
        }

        if is_fence(line) {
            flush_paragraph(&mut paragraph, &mut lines, width, base);
            in_code = true;
            continue;
        }

        if line.trim().is_empty() {
            flush_paragraph(&mut paragraph, &mut lines, width, base);
            push_blank(&mut lines);
            continue;
        }

        if let Some((level, content)) = heading(line) {
            flush_paragraph(&mut paragraph, &mut lines, width, base);
            let style = base.add_modifier(heading_modifier(level));
            let spans = inline_spans(content, style);
            lines.extend(wrap(&spans, width));
            continue;
        }

        if let Some(content) = unordered_item(line) {
            flush_paragraph(&mut paragraph, &mut lines, width, base);
            let marker = StyledSpan::styled("• ", marker_style(base));
            let indent = StyledSpan::styled("  ", base);
            let spans = inline_spans(content, base);
            lines.extend(wrap_with_prefix(
                &spans,
                width,
                std::slice::from_ref(&marker),
                std::slice::from_ref(&indent),
                true,
            ));
            continue;
        }

        if let Some((number, content)) = ordered_item(line) {
            flush_paragraph(&mut paragraph, &mut lines, width, base);
            let marker_text = format!("{number}. ");
            let marker = StyledSpan::styled(marker_text.clone(), marker_style(base));
            let indent = StyledSpan::styled(" ".repeat(marker_text.len()), base);
            let spans = inline_spans(content, base);
            lines.extend(wrap_with_prefix(
                &spans,
                width,
                std::slice::from_ref(&marker),
                std::slice::from_ref(&indent),
                true,
            ));
            continue;
        }

        // A non-blank line continues the current paragraph; Markdown soft line
        // breaks inside a paragraph become a single space at wrap time.
        paragraph.push(line.trim().to_string());
    }

    flush_paragraph(&mut paragraph, &mut lines, width, base);
    while lines.last().is_some_and(StyledLine::is_blank) {
        lines.pop();
    }
    lines
}

/// Render plain text (no Markdown parsing) one source line at a time.
///
/// Used by the startup header and the loaded-resources block so their data
/// still comes from [`super::startup`] rather than from a second source.
pub fn plain_lines(text: &str, width: usize, style: Style) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r').replace('\t', "    ");
        if line.is_empty() {
            lines.push(StyledLine::blank());
        } else {
            let spans = vec![StyledSpan::styled(line, style)];
            lines.extend(wrap(&spans, width));
        }
    }
    lines
}

/// Render a Fullscreen user message: a background block with one column of
/// horizontal padding and no `> ` prompt marker.
pub fn user_message(text: &str, width: usize) -> Vec<StyledLine> {
    let width = width.max(1);
    let padding = usize::from(width > 2);
    let content_width = width.saturating_sub(padding * 2).max(1);

    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let line = raw.trim_end_matches('\r').replace('\t', "    ");
        let mut rows = if line.is_empty() {
            vec![StyledLine::blank()]
        } else {
            wrap(&[StyledSpan::plain(line)], content_width)
        };
        for row in &mut rows {
            if padding > 0 {
                row.spans.insert(0, StyledSpan::plain(" "));
                row.spans.push(StyledSpan::plain(" "));
            }
            row.background = Some(USER_BACKGROUND);
        }
        lines.extend(rows);
    }

    if lines.is_empty() {
        lines.push(StyledLine::blank().with_background(USER_BACKGROUND));
    }
    lines
}

/// Wrap spans at `width` display columns without a prefix.
pub fn wrap(spans: &[StyledSpan], width: usize) -> Vec<StyledLine> {
    wrap_with_prefix(spans, width, &[], &[], true)
}

/// Wrap spans with a distinct prefix on the first and every continuation row.
///
/// Status blocks use this to keep a gutter marker on the first row and an
/// alignment indent on the rows that continue it.
pub fn wrap_hanging(
    spans: &[StyledSpan],
    width: usize,
    first_prefix: &[StyledSpan],
    rest_prefix: &[StyledSpan],
) -> Vec<StyledLine> {
    wrap_with_prefix(spans, width, first_prefix, rest_prefix, true)
}

fn wrap_with_prefix(
    spans: &[StyledSpan],
    width: usize,
    first_prefix: &[StyledSpan],
    rest_prefix: &[StyledSpan],
    word_wrap: bool,
) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut graphemes: VecDeque<(&str, Style)> = VecDeque::new();
    for span in spans {
        for grapheme in span.text.graphemes(true) {
            graphemes.push_back((grapheme, span.style));
        }
    }

    let mut lines = Vec::new();
    let mut first = true;

    loop {
        let requested = if first { first_prefix } else { rest_prefix };
        let requested_width = spans_width(requested);
        // A prefix wider than the line cannot be shown without overflowing, so
        // it is dropped and the content still wraps inside the requested width.
        let (prefix, prefix_width) = if requested_width >= width {
            (&[][..], 0)
        } else {
            (requested, requested_width)
        };
        let available = width.saturating_sub(prefix_width).max(1);

        // A break at a space leaves the space at the front of the next row;
        // drop it so prose does not gain a leading column on continuation rows.
        if word_wrap && !first {
            while graphemes
                .front()
                .is_some_and(|(text, _)| text.chars().all(char::is_whitespace))
            {
                graphemes.pop_front();
            }
        }

        let mut content: Vec<(&str, Style)> = Vec::new();
        let mut content_width = 0;
        while let Some(&(grapheme, style)) = graphemes.front() {
            let grapheme_width = UnicodeWidthStr::width(grapheme);
            if !content.is_empty() && content_width + grapheme_width > available {
                if word_wrap {
                    // Break at the space and carry the partial word to the next
                    // row instead of splitting it mid-word.
                    break_at_last_space(&mut content, &mut graphemes);
                }
                break;
            }
            graphemes.pop_front();
            content.push((grapheme, style));
            content_width += grapheme_width;
            if content_width >= available {
                break;
            }
        }

        // The row filled exactly inside a word. Move that word to the next row
        // when there is a space to break at, so wrapping stays word-aligned.
        if word_wrap
            && content_width >= available
            && graphemes
                .front()
                .is_some_and(|(text, _)| !text.chars().all(char::is_whitespace))
        {
            break_at_last_space(&mut content, &mut graphemes);
        }

        let mut row = prefix.to_vec();
        for (grapheme, style) in &content {
            push_span(&mut row, grapheme, *style);
        }
        trim_trailing_spaces(&mut row);
        lines.push(StyledLine {
            spans: row,
            background: None,
        });
        first = false;

        if graphemes.is_empty() {
            break;
        }
    }

    lines
}

/// Move the last partial word of a row back to the pending grapheme queue.
fn break_at_last_space<'a>(
    content: &mut Vec<(&'a str, Style)>,
    graphemes: &mut VecDeque<(&'a str, Style)>,
) -> bool {
    let Some(split) = content
        .iter()
        .rposition(|(text, _)| text.chars().all(char::is_whitespace))
    else {
        return false;
    };
    if split == 0 {
        return false;
    }
    let tail = content.split_off(split);
    for item in tail.into_iter().skip(1).rev() {
        graphemes.push_front(item);
    }
    true
}

fn flush_paragraph(
    buffer: &mut Vec<String>,
    lines: &mut Vec<StyledLine>,
    width: usize,
    base: Style,
) {
    if buffer.is_empty() {
        return;
    }
    let text = buffer.join(" ");
    buffer.clear();
    let spans = inline_spans(&text, base);
    lines.extend(wrap(&spans, width));
}

fn push_blank(lines: &mut Vec<StyledLine>) {
    if lines.last().is_some_and(|line| !line.is_blank()) {
        lines.push(StyledLine::blank());
    }
}

fn code_line(line: &str, width: usize, base: Style) -> Vec<StyledLine> {
    let padding = if width > 2 { 2 } else { 0 };
    let style = base.fg(Color::DarkGray);
    let spans = vec![StyledSpan::styled(line.to_string(), style)];
    let prefix = vec![StyledSpan::styled(" ".repeat(padding), style)];
    wrap_with_prefix(&spans, width, &prefix, &prefix, false)
}

/// Drop trailing spaces from a wrapped row so a break at a space does not leave
/// padding that hides the real content width.
fn trim_trailing_spaces(spans: &mut Vec<StyledSpan>) {
    while let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end_matches(' ').len();
        if trimmed == last.text.len() {
            break;
        }
        last.text.truncate(trimmed);
        if last.text.is_empty() {
            spans.pop();
        } else {
            break;
        }
    }
}

fn is_fence(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let level = trimmed.chars().take_while(|&ch| ch == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.starts_with(' ') {
        return None;
    }
    Some((level, rest.trim()))
}

fn heading_modifier(level: usize) -> Modifier {
    if level <= 2 {
        Modifier::BOLD
    } else {
        Modifier::BOLD | Modifier::ITALIC
    }
}

fn unordered_item(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let mut chars = trimmed.chars();
    let marker = chars.next()?;
    if !matches!(marker, '-' | '*' | '+') || !chars.next().is_some_and(char::is_whitespace) {
        return None;
    }
    Some(chars.as_str().trim())
}

fn ordered_item(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = &trimmed[digits..];
    let punctuation = rest.chars().next()?;
    if !matches!(punctuation, '.' | ')') {
        return None;
    }
    let after = &rest[punctuation.len_utf8()..];
    if !after.starts_with(' ') {
        return None;
    }
    Some((&trimmed[..digits], after.trim()))
}

fn marker_style(base: Style) -> Style {
    base.fg(Color::DarkGray)
}

fn inline_spans(text: &str, base: Style) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let mut literal = String::new();
    let mut index = 0;

    while index < text.len() {
        let rest = &text[index..];

        if let Some(escaped) = rest.strip_prefix('\\') {
            if let Some(ch) = escaped.chars().next() {
                literal.push(ch);
                index += 1 + ch.len_utf8();
                continue;
            }
        }

        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                flush_literal(&mut spans, &mut literal, base);
                let code = &after[..end];
                push_span(&mut spans, code, inline_code_style(base));
                index += 1 + end + 1;
                continue;
            }
        }

        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                flush_literal(&mut spans, &mut literal, base);
                let inner = &after[..end];
                spans.extend(inline_spans(inner, base.add_modifier(Modifier::BOLD)));
                index += 2 + end + 2;
                continue;
            }
        }

        if let Some(after) = rest.strip_prefix('*') {
            if let Some(end) = after.find('*') {
                let inner = &after[..end];
                if !inner.is_empty() {
                    flush_literal(&mut spans, &mut literal, base);
                    spans.extend(inline_spans(inner, base.add_modifier(Modifier::ITALIC)));
                    index += 1 + end + 1;
                    continue;
                }
            }
        }

        if let Some(after) = rest.strip_prefix('_') {
            let starts_word = index == 0
                || !text[..index]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
            if starts_word {
                if let Some(end) = after.find('_') {
                    let inner = &after[..end];
                    let after_italics = index + 1 + end + 1;
                    let ends_word = after_italics >= text.len()
                        || !text[after_italics..]
                            .chars()
                            .next()
                            .is_some_and(char::is_alphanumeric);
                    if !inner.is_empty() && ends_word {
                        flush_literal(&mut spans, &mut literal, base);
                        spans.extend(inline_spans(inner, base.add_modifier(Modifier::ITALIC)));
                        index = after_italics;
                        continue;
                    }
                }
            }
        }

        if let Some(after) = rest.strip_prefix('[') {
            if let Some(label_end) = after.find("](") {
                let label = &after[..label_end];
                let remainder = &after[label_end + 2..];
                if let Some(url_end) = remainder.find(')') {
                    flush_literal(&mut spans, &mut literal, base);
                    spans.extend(inline_spans(label, link_style(base)));
                    // The URL is never displayed and never opened.
                    index += 1 + label_end + 2 + url_end + 1;
                    continue;
                }
            }
        }

        let grapheme = rest
            .graphemes(true)
            .next()
            .expect("a non-empty remainder has a grapheme");
        literal.push_str(grapheme);
        index += grapheme.len();
    }

    flush_literal(&mut spans, &mut literal, base);
    spans
}

fn inline_code_style(base: Style) -> Style {
    base.fg(Color::Cyan)
}

fn link_style(base: Style) -> Style {
    base.fg(Color::Blue).add_modifier(Modifier::UNDERLINED)
}

fn flush_literal(spans: &mut Vec<StyledSpan>, literal: &mut String, style: Style) {
    if literal.is_empty() {
        return;
    }
    let text = std::mem::take(literal);
    push_span(spans, &text, style);
}

fn push_span(spans: &mut Vec<StyledSpan>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.style == style {
            last.text.push_str(text);
            return;
        }
    }
    spans.push(StyledSpan::styled(text, style));
}

fn spans_width(spans: &[StyledSpan]) -> usize {
    spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.text.as_str()))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(text: &str, width: usize) -> Vec<String> {
        render(text, width).iter().map(StyledLine::text).collect()
    }

    fn assert_fits(lines: &[StyledLine], width: usize) {
        for line in lines {
            assert!(
                line.width() <= width,
                "line {:?} is {} wide, limit {width}",
                line.text(),
                line.width()
            );
        }
    }

    #[test]
    fn paragraphs_wrap_and_blank_lines_survive() {
        let lines = render("first line stays\none paragraph\n\nsecond paragraph", 80);
        assert_eq!(
            lines.iter().map(StyledLine::text).collect::<Vec<_>>(),
            vec!["first line stays one paragraph", "", "second paragraph"]
        );
        assert_eq!(render("", 80), Vec::<StyledLine>::new());
        assert_eq!(rendered("a\n\n\n\nb", 80), vec!["a", "", "b"]);
    }

    #[test]
    fn headings_drop_the_marker_and_are_bold() {
        let lines = render("# Title\n\n## Sub\n\n### Third", 80);
        assert_eq!(
            lines.iter().map(StyledLine::text).collect::<Vec<_>>(),
            vec!["Title", "", "Sub", "", "Third"]
        );
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert!(
            lines[2].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        let italic = render("### Third", 80);
        assert!(
            italic[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::ITALIC)
        );
        // `#hashtag` is a paragraph, not a heading.
        assert_eq!(rendered("#hashtag", 80), vec!["#hashtag"]);
    }

    #[test]
    fn unordered_and_ordered_lists_keep_their_markers() {
        let lines = render("- one\n- two\n\n1. first\n2. second", 80);
        assert_eq!(
            lines.iter().map(StyledLine::text).collect::<Vec<_>>(),
            vec!["• one", "• two", "", "1. first", "2. second"]
        );
    }

    #[test]
    fn list_wrapping_keeps_a_hanging_indent() {
        let lines = render("- alpha beta gamma", 12);
        let texts: Vec<String> = lines.iter().map(StyledLine::text).collect();
        assert_eq!(texts[0], "• alpha beta");
        assert!(texts[1].starts_with("  "));
        assert_fits(&lines, 12);
    }

    #[test]
    fn fenced_code_blocks_are_indented_and_never_overflow() {
        let text = "```\nlet value = \"a very long code line that must wrap\";\n```";
        let lines = render(text, 40);
        assert_fits(&lines, 40);
        assert!(lines[0].text().starts_with("  let value"));
        assert!(lines.len() > 1);

        let narrow = render("```\n你好世界你好世界你好世界\n```", 40);
        assert_fits(&narrow, 40);
        assert!(narrow.iter().all(|line| line.text().starts_with("  ")));
    }

    #[test]
    fn inline_code_bold_and_italic_are_styled() {
        let lines = render("use `cargo test` with **bold** and *italic*", 80);
        assert_eq!(lines[0].text(), "use cargo test with bold and italic");
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|span| span.text == "cargo test" && span.style.fg == Some(Color::Cyan))
        );
        assert!(lines[0].spans.iter().any(|span| {
            span.text == "bold" && span.style.add_modifier.contains(Modifier::BOLD)
        }));
        assert!(lines[0].spans.iter().any(|span| {
            span.text == "italic" && span.style.add_modifier.contains(Modifier::ITALIC)
        }));

        let underscore = render("an _emphasis_ stays emphasis", 80);
        assert_eq!(underscore[0].text(), "an emphasis stays emphasis");
        // Intra-word underscores are literal.
        assert_eq!(rendered("snake_case_name", 80), vec!["snake_case_name"]);
    }

    #[test]
    fn links_show_only_their_text_at_eighty_and_forty_columns() {
        let text =
            "[the documentation](https://example.com/a/very/long/path/that/should/never/print)";
        for width in [80, 40] {
            let lines = render(text, width);
            assert_fits(&lines, width);
            let joined = lines.iter().map(StyledLine::text).collect::<String>();
            assert!(joined.contains("the documentation"), "{joined:?}");
            assert!(!joined.contains("example.com"), "{joined:?}");
            assert!(!joined.contains("http"), "{joined:?}");
            assert!(
                lines
                    .iter()
                    .flat_map(|line| &line.spans)
                    .any(|span| span.style.fg == Some(Color::Blue))
            );
        }

        let long_label = format!("[{}](https://example.com)", "链接".repeat(30));
        let lines = render(&long_label, 40);
        assert_fits(&lines, 40);
    }

    #[test]
    fn wide_characters_and_overlong_words_wrap_by_display_width() {
        for width in [80, 40] {
            let lines = render("你好世界你好世界你好世界", width);
            assert_fits(&lines, width);
            let joined = lines.iter().map(StyledLine::text).collect::<String>();
            assert_eq!(joined, "你好世界你好世界你好世界");

            let word = "x".repeat(100);
            let lines = render(&word, width);
            assert_fits(&lines, width);
            assert!(lines.len() >= word.len().div_ceil(width));
        }
    }

    #[test]
    fn the_first_version_structure_fits_at_eighty_and_forty_columns() {
        let text = "# Heading\n\nParagraph with **bold**, *italic*, `code`, and [link](https://example.com/very/long/url).\n\n- unordered item\n\n1. ordered item\n\n```\nlet total = \"a long code line that wraps inside the block\";\n```";
        for width in [80, 40] {
            let lines = render(text, width);
            assert_fits(&lines, width);
            let texts: Vec<String> = lines.iter().map(StyledLine::text).collect();
            assert!(texts.iter().any(|line| line == "Heading"), "{width}");
            assert!(
                texts.iter().any(|line| line.starts_with("• unordered")),
                "{width}"
            );
            assert!(
                texts.iter().any(|line| line.starts_with("1. ordered")),
                "{width}"
            );
            assert!(
                texts.iter().any(|line| line.starts_with("  let total")),
                "{width}"
            );
            assert!(texts.iter().any(|line| line.contains("link")), "{width}");
            assert!(
                !texts.iter().any(|line| line.contains("example.com")),
                "{width}"
            );
            assert!(texts.iter().any(String::is_empty), "{width}");
        }
    }

    #[test]
    fn code_and_links_fit_at_forty_columns() {
        let text = "# Heading with a long title that wraps\n\n- item one\n- item two\n\n```\ncode line that is definitely longer than forty columns\n```\n\n[docs](https://example.com/really/long/url)";
        let lines = render(text, 40);
        assert_fits(&lines, 40);
        let joined = lines.iter().map(StyledLine::text).collect::<Vec<_>>();
        assert!(
            joined
                .iter()
                .any(|line| line.starts_with("Heading with a long title"))
        );
        assert!(joined.iter().any(|line| line.starts_with("• item")));
        assert!(joined.iter().any(|line| line.starts_with("  code line")));
        assert!(joined.iter().any(|line| line == "docs"));
    }

    #[test]
    fn empty_code_block_and_trailing_blank_lines_do_not_pad_the_output() {
        assert_eq!(render("```\n```\n", 80), Vec::<StyledLine>::new());
        assert_eq!(rendered("text\n\n\n", 80), vec!["text"]);
    }

    #[test]
    fn user_messages_have_padding_background_and_no_prompt_prefix() {
        let lines = user_message("hello\nworld", 20);
        assert_eq!(
            lines.iter().map(StyledLine::text).collect::<Vec<_>>(),
            vec![" hello ", " world "]
        );
        assert!(
            lines
                .iter()
                .all(|line| line.background == Some(USER_BACKGROUND))
        );
        assert!(lines.iter().all(|line| !line.text().contains("> ")));

        let narrow = user_message("你好世界你好世界", 10);
        assert_fits(&narrow, 10);
        assert!(narrow.iter().all(|line| line.background.is_some()));
    }

    #[test]
    fn plain_lines_preserve_source_lines_and_wrap() {
        let lines = plain_lines("one\ntwo two two two", 8, Style::default());
        assert_eq!(
            lines.iter().map(StyledLine::text).collect::<Vec<_>>(),
            vec!["one", "two two", "two two"]
        );
        assert_fits(&lines, 8);
    }

    #[test]
    fn a_base_style_layers_under_the_markdown_structure() {
        let base = Style::default()
            .fg(Color::DarkGray)
            .add_modifier(Modifier::ITALIC);
        let text = "# Title\n\n- item with **bold**\n```\ncode\n```";
        let lines = render_with_base(text, 40, base);
        assert_eq!(
            lines.iter().map(StyledLine::text).collect::<Vec<_>>(),
            vec!["Title", "", "• item with bold", "  code"]
        );
        for span in lines.iter().flat_map(|line| &line.spans) {
            assert!(
                span.style.add_modifier.contains(Modifier::ITALIC),
                "{span:?} lost the base modifier"
            );
            // Code lines and list markers keep the base color; inline code is
            // the only run that switches to the code color.
            if span.text != "code" {
                assert_eq!(span.style.fg, Some(Color::DarkGray), "{span:?}");
            }
        }
        // `render` still uses the plain style.
        let plain = render("# Title", 40);
        assert!(
            !plain[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::ITALIC)
        );
    }
}
