//! Line and byte truncation shared by tools (spec section 8.6).
//!
//! Two limits apply, whichever is hit first. Truncation never returns half a
//! line (the `bash` tail case is a later ticket). A first line that alone
//! exceeds the byte budget is reported so the caller can emit the
//! `bash: sed -n 'Np' ...` hint instead of an empty result.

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
}
