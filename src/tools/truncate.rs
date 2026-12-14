//! Line and byte truncation shared by tools (spec section 8.6).
//!
//! Two limits apply, whichever is hit first. Truncation never returns half a
//! line, with one exception: a `bash` command may end mid-line, so the tail case
//! keeps the final partial line (and clips it to the byte budget when that one
//! line is larger than the budget). A first line that alone exceeds the byte
//! budget is reported so the caller can emit the `bash: sed -n 'Np' ...` hint
//! instead of an empty result.

/// Default maximum number of lines in a tool result.
pub const DEFAULT_MAX_LINES: usize = 2000;
/// Default maximum number of bytes in a tool result (50KB).
pub const DEFAULT_MAX_BYTES: usize = 50 * 1024;
/// Maximum line length for the future grep tool; kept for compatibility.
pub const GREP_MAX_LINE_LENGTH: usize = 500;

/// Result of a head truncation over already-selected lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeadTruncation {
    /// Included lines, joined with `\n` and without a trailing newline.
    pub content: String,
    /// Number of lines included.
    pub line_count: usize,
    /// True when the first line alone exceeds the byte budget, so no line fits.
    pub first_line_exceeds_limit: bool,
}

/// Keep as many leading lines as fit within both limits.
pub fn truncate_head(lines: &[&str], max_lines: usize, max_bytes: usize) -> HeadTruncation {
    let mut content = String::new();
    let mut line_count = 0;

    for line in lines.iter().take(max_lines) {
        let separator = usize::from(line_count > 0);
        if content.len() + separator + line.len() > max_bytes {
            if line_count == 0 {
                return HeadTruncation {
                    content: String::new(),
                    line_count: 0,
                    first_line_exceeds_limit: true,
                };
            }
            break;
        }
        if line_count > 0 {
            content.push('\n');
        }
        content.push_str(line);
        line_count += 1;
    }

    HeadTruncation {
        content,
        line_count,
        first_line_exceeds_limit: false,
    }
}

/// Result of a tail truncation over a command's merged output.
///
/// The included lines keep their original order and are joined with `\n`, so
/// the result never starts with half a line. `clipped` marks the one exception:
/// a final line that alone exceeds the byte budget is cut to its last bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailTruncation {
    /// Included lines, joined with `\n` and without a trailing newline.
    pub content: String,
    /// 1-based number of the first included line.
    pub start_line: usize,
    /// Number of included lines.
    pub line_count: usize,
    /// Number of lines in the input.
    pub total_lines: usize,
    /// True when the first included line is a clipped final line.
    pub clipped: bool,
}

impl Default for TailTruncation {
    fn default() -> Self {
        Self {
            content: String::new(),
            start_line: 1,
            line_count: 0,
            total_lines: 0,
            clipped: false,
        }
    }
}

impl TailTruncation {
    /// Whether anything was dropped, so the caller must report the log path.
    pub fn truncated(&self) -> bool {
        self.clipped || self.start_line > 1
    }
}

/// Keep as many trailing lines as fit within both limits.
pub fn truncate_tail(text: &str, max_lines: usize, max_bytes: usize) -> TailTruncation {
    if text.is_empty() {
        return TailTruncation::default();
    }

    let mut lines = text.split('\n').collect::<Vec<_>>();
    if text.ends_with('\n') {
        lines.pop();
    }
    let total_lines = lines.len();

    if max_lines == 0 || max_bytes == 0 {
        return TailTruncation {
            total_lines,
            clipped: true,
            ..TailTruncation::default()
        };
    }

    let mut start = total_lines;
    let mut bytes = 0;
    while start > 0 && total_lines - start < max_lines {
        let line = lines[start - 1];
        let separator = usize::from(start < total_lines);
        if bytes + separator + line.len() > max_bytes {
            break;
        }
        bytes += separator + line.len();
        start -= 1;
    }

    if start == total_lines {
        // Not even the last line fits, so clip it and mark the result.
        return TailTruncation {
            content: clip_end(lines[total_lines - 1], max_bytes).to_string(),
            start_line: total_lines,
            line_count: 1,
            total_lines,
            clipped: true,
        };
    }

    TailTruncation {
        content: lines[start..].join("\n"),
        start_line: start + 1,
        line_count: total_lines - start,
        total_lines,
        clipped: false,
    }
}

/// The last `max_bytes` of `line`, moved forward to a character boundary.
fn clip_end(line: &str, max_bytes: usize) -> &str {
    if line.len() <= max_bytes {
        return line;
    }
    let mut boundary = line.len() - max_bytes;
    while boundary < line.len() && !line.is_char_boundary(boundary) {
        boundary += 1;
    }
    &line[boundary..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_input_is_returned_whole() {
        let lines = ["a", "b", "c"];
        let truncated = truncate_head(&lines, DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
        assert_eq!(truncated.content, "a\nb\nc");
        assert_eq!(truncated.line_count, 3);
        assert!(!truncated.first_line_exceeds_limit);
    }

    #[test]
    fn the_line_limit_wins_first() {
        let lines = ["a", "b", "c", "d"];
        let truncated = truncate_head(&lines, 2, DEFAULT_MAX_BYTES);
        assert_eq!(truncated.content, "a\nb");
        assert_eq!(truncated.line_count, 2);
    }

    #[test]
    fn the_byte_limit_wins_first() {
        // "aa\nbb" is 5 bytes; adding "\ncc" would make 8.
        let lines = ["aa", "bb", "cc"];
        let truncated = truncate_head(&lines, DEFAULT_MAX_LINES, 5);
        assert_eq!(truncated.content, "aa\nbb");
        assert_eq!(truncated.line_count, 2);
    }

    #[test]
    fn an_oversized_first_line_is_reported() {
        let lines = ["abcdef", "b"];
        let truncated = truncate_head(&lines, DEFAULT_MAX_LINES, 5);
        assert_eq!(truncated.content, "");
        assert_eq!(truncated.line_count, 0);
        assert!(truncated.first_line_exceeds_limit);
    }

    #[test]
    fn empty_input_and_zero_line_limit_produce_nothing() {
        let empty = truncate_head(&[], DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
        assert_eq!(empty, HeadTruncation::default());

        let lines = ["a"];
        let truncated = truncate_head(&lines, 0, DEFAULT_MAX_BYTES);
        assert_eq!(truncated.content, "");
        assert_eq!(truncated.line_count, 0);
        assert!(!truncated.first_line_exceeds_limit);
    }

    #[test]
    fn a_line_exactly_at_the_byte_limit_is_kept() {
        let lines = ["abcd"];
        let truncated = truncate_head(&lines, DEFAULT_MAX_LINES, 4);
        assert_eq!(truncated.content, "abcd");
        assert_eq!(truncated.line_count, 1);
    }

    #[test]
    fn short_tail_input_is_returned_whole() {
        let truncated = truncate_tail("a\nb\nc\n", DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
        assert_eq!(truncated.content, "a\nb\nc");
        assert_eq!(truncated.start_line, 1);
        assert_eq!(truncated.line_count, 3);
        assert_eq!(truncated.total_lines, 3);
        assert!(!truncated.truncated());
    }

    #[test]
    fn the_tail_keeps_the_last_lines_and_reports_their_numbers() {
        let text = (1..=5)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");

        let truncated = truncate_tail(&text, 2, DEFAULT_MAX_BYTES);
        assert_eq!(truncated.content, "line 4\nline 5");
        assert_eq!(truncated.start_line, 4);
        assert_eq!(truncated.line_count, 2);
        assert_eq!(truncated.total_lines, 5);
        assert!(truncated.truncated());
    }

    #[test]
    fn the_byte_limit_wins_before_the_line_limit() {
        // "aa\nbb\ncc" is 8 bytes; the last two lines are 5.
        let truncated = truncate_tail("aa\nbb\ncc", DEFAULT_MAX_LINES, 5);
        assert_eq!(truncated.content, "bb\ncc");
        assert_eq!(truncated.start_line, 2);
        assert!(truncated.truncated());
    }

    #[test]
    fn a_final_line_over_the_byte_limit_is_clipped() {
        let text = "first\nabcdef";
        let truncated = truncate_tail(text, DEFAULT_MAX_LINES, 4);
        assert_eq!(truncated.content, "cdef");
        assert_eq!(truncated.start_line, 2);
        assert_eq!(truncated.line_count, 1);
        assert_eq!(truncated.total_lines, 2);
        assert!(truncated.clipped);
        assert!(truncated.truncated());
    }

    #[test]
    fn clipping_respects_character_boundaries() {
        let text = "你好";
        let truncated = truncate_tail(text, DEFAULT_MAX_LINES, 4);
        assert_eq!(truncated.content, "好");
        assert!(truncated.clipped);
    }

    #[test]
    fn a_partial_final_line_is_kept_as_is() {
        let truncated = truncate_tail("one\ntwo", DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
        assert_eq!(truncated.content, "one\ntwo");
        assert!(!truncated.truncated());
    }

    #[test]
    fn empty_tail_input_produces_nothing() {
        let truncated = truncate_tail("", DEFAULT_MAX_LINES, DEFAULT_MAX_BYTES);
        assert_eq!(truncated, TailTruncation::default());
        assert!(!truncated.truncated());

        let zero_lines = truncate_tail("a\nb", 0, DEFAULT_MAX_BYTES);
        assert_eq!(zero_lines.content, "");
        assert!(zero_lines.truncated());
    }
}
