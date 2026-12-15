//! Strict LF-delimited JSONL framing for RPC mode (spec section 18.2).
//!
//! Records are split on `\n` only, and a trailing `\r` on the record is
//! tolerated. Other Unicode separators such as `U+2028`/`U+2029` are data, not
//! framing, because they are legal inside a JSON string. That is why this
//! module does not use a generic text line reader.

use std::io::Write;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

use crate::error::AppError;

/// Largest command record accepted, in bytes (spec section 18.2).
pub const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;

/// One line read from the command stream.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// A complete record, with the LF (and an optional trailing CR) removed.
    Record(String),
    /// The record exceeded [`MAX_RECORD_BYTES`] and was discarded.
    TooLong,
    /// The record was not valid UTF-8 and was discarded.
    InvalidUtf8,
}

/// An asynchronous LF-only reader.
pub struct Lines<R> {
    inner: R,
    buffer: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> Lines<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buffer: Vec::new(),
        }
    }

    /// Read the next record, or `None` at end of input.
    ///
    /// A final record without a trailing newline is still returned, matching
    /// pi's EOF handling.
    pub async fn next_line(&mut self) -> Result<Option<Line>, AppError> {
        self.buffer.clear();
        let mut too_long = false;
        let mut reached_eof = false;

        loop {
            let available = self.inner.fill_buf().await.map_err(|err| {
                AppError::runtime(format!("cannot read the command stream: {err}"))
            })?;

            if available.is_empty() {
                reached_eof = true;
                break;
            }

            match available.iter().position(|byte| *byte == b'\n') {
                Some(position) => {
                    if !too_long {
                        if self.buffer.len() + position > MAX_RECORD_BYTES {
                            too_long = true;
                            self.buffer.clear();
                        } else {
                            self.buffer.extend_from_slice(&available[..position]);
                        }
                    }
                    self.inner.consume(position + 1);
                    break;
                }
                None => {
                    let length = available.len();
                    if !too_long {
                        if self.buffer.len() + length > MAX_RECORD_BYTES {
                            too_long = true;
                            self.buffer.clear();
                        } else {
                            self.buffer.extend_from_slice(available);
                        }
                    }
                    self.inner.consume(length);
                }
            }
        }

        if too_long {
            return Ok(Some(Line::TooLong));
        }
        if reached_eof && self.buffer.is_empty() {
            return Ok(None);
        }
        if self.buffer.last() == Some(&b'\r') {
            self.buffer.pop();
        }

        match std::str::from_utf8(&self.buffer) {
            Ok(text) => Ok(Some(Line::Record(text.to_string()))),
            Err(_) => Ok(Some(Line::InvalidUtf8)),
        }
    }
}

/// Write one record as compact JSON followed by a single LF, then flush.
///
/// Flushing per record keeps a client that reads line by line from blocking on
/// buffered output.
pub fn write_record(out: &mut dyn Write, value: &Value) -> Result<(), AppError> {
    let mut line = serde_json::to_vec(value)
        .map_err(|err| AppError::runtime(format!("cannot encode a JSON record: {err}")))?;
    line.push(b'\n');
    out.write_all(&line)
        .and_then(|()| out.flush())
        .map_err(|err| AppError::runtime(format!("cannot write JSON output: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn collect(input: &str) -> Vec<Line> {
        let mut lines = Lines::new(tokio::io::BufReader::new(input.as_bytes()));
        let mut out = Vec::new();
        while let Some(line) = lines.next_line().await.expect("read") {
            out.push(line);
        }
        out
    }

    fn records(lines: Vec<Line>) -> Vec<String> {
        lines
            .into_iter()
            .map(|line| match line {
                Line::Record(text) => text,
                other => panic!("expected a record, got {other:?}"),
            })
            .collect()
    }

    #[tokio::test]
    async fn splits_records_on_lf_only() {
        let lines = collect("{\"a\":1}\n{\"b\":2}\n").await;
        assert_eq!(records(lines), vec!["{\"a\":1}", "{\"b\":2}"]);
    }

    #[tokio::test]
    async fn returns_a_final_record_without_a_newline() {
        let lines = collect("{\"a\":1}\n{\"b\":2}").await;
        assert_eq!(records(lines), vec!["{\"a\":1}", "{\"b\":2}"]);
    }

    #[tokio::test]
    async fn tolerates_a_trailing_carriage_return() {
        let lines = collect("{\"a\":1}\r\n{\"b\":2}\r\n").await;
        assert_eq!(records(lines), vec!["{\"a\":1}", "{\"b\":2}"]);
    }

    #[tokio::test]
    async fn keeps_unicode_line_separators_inside_a_record() {
        let lines = collect("{\"text\":\"a\u{2028}b\u{2029}c\"}\n").await;
        assert_eq!(records(lines), vec!["{\"text\":\"a\u{2028}b\u{2029}c\"}"]);
    }

    #[tokio::test]
    async fn keeps_empty_records_between_newlines() {
        let lines = collect("\n\n{\"a\":1}\n").await;
        assert_eq!(records(lines), vec!["", "", "{\"a\":1}"]);
    }

    #[tokio::test]
    async fn reports_an_over_long_record_and_keeps_reading() {
        let mut input = "x".repeat(MAX_RECORD_BYTES + 1);
        input.push('\n');
        input.push_str("{\"a\":1}\n");
        let lines = collect(&input).await;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], Line::TooLong);
        assert_eq!(lines[1], Line::Record("{\"a\":1}".to_string()));
    }

    #[tokio::test]
    async fn reports_invalid_utf8_and_keeps_reading() {
        let mut input = vec![0xff, 0xfe, b'\n'];
        input.extend_from_slice(b"{\"a\":1}\n");
        let mut lines = Lines::new(tokio::io::BufReader::new(input.as_slice()));
        assert_eq!(lines.next_line().await.unwrap(), Some(Line::InvalidUtf8));
        assert_eq!(
            lines.next_line().await.unwrap(),
            Some(Line::Record("{\"a\":1}".to_string()))
        );
        assert_eq!(lines.next_line().await.unwrap(), None);
    }

    #[tokio::test]
    async fn returns_none_at_end_of_input() {
        assert!(collect("").await.is_empty());
    }

    #[test]
    fn writes_one_lf_terminated_record() {
        let mut out = Vec::new();
        write_record(&mut out, &serde_json::json!({"a": 1})).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "{\"a\":1}\n");
    }
}
