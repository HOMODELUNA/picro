//! Server-sent events decoding for OpenAI-compatible streams.
//!
//! The decoder is fed raw byte chunks and returns the `data` payload of every
//! completed event. It accepts LF and CRLF line endings, ignores comments and
//! unknown fields, and joins multiple `data:` lines with `\n` as the SSE
//! specification requires.
//!
//! Incomplete trailing events are intentionally not emitted: a stream that ends
//! mid-event is reported by the caller as an interrupted stream, not as a
//! successful chunk.

/// Incremental SSE decoder.
#[derive(Debug, Default, Clone)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    data_lines: Vec<String>,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a byte chunk and return every event completed by it.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();

        while let Some((line, consumed)) = next_line(&self.buffer) {
            let line = String::from_utf8_lossy(&line).into_owned();
            self.buffer.drain(..consumed);
            if let Some(data) = self.accept_line(&line) {
                events.push(data);
            }
        }

        events
    }

    /// Whether a partial event is still buffered.
    pub fn has_partial_event(&self) -> bool {
        !self.data_lines.is_empty() || !self.buffer.is_empty()
    }

    fn accept_line(&mut self, line: &str) -> Option<String> {
        if line.is_empty() {
            if self.data_lines.is_empty() {
                return None;
            }
            return Some(std::mem::take(&mut self.data_lines).join("\n"));
        }

        // Comment (":" ...) and unknown fields are ignored.
        let (field, value) = line.split_once(':')?;
        if field != "data" {
            return None;
        }
        let value = value.strip_prefix(' ').unwrap_or(value);
        self.data_lines.push(value.to_string());
        None
    }
}

/// Split the first complete line off `buffer`.
///
/// Returns the line without its terminator and how many bytes it occupied.
fn next_line(buffer: &[u8]) -> Option<(Vec<u8>, usize)> {
    let newline = buffer.iter().position(|byte| *byte == b'\n')?;
    let mut end = newline;
    if end > 0 && buffer[end - 1] == b'\r' {
        end -= 1;
    }
    Some((buffer[..end].to_vec(), newline + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(chunks: &[&[u8]]) -> Vec<String> {
        let mut decoder = SseDecoder::new();
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(decoder.push(chunk));
        }
        events
    }

    #[test]
    fn decodes_lf_terminated_events() {
        let events = decode(&[b"data: one\n\ndata: two\n\n"]);
        assert_eq!(events, ["one", "two"]);
    }

    #[test]
    fn decodes_crlf_terminated_events() {
        let events = decode(&[b"data: one\r\n\r\ndata: two\r\n\r\n"]);
        assert_eq!(events, ["one", "two"]);
    }

    #[test]
    fn tolerates_split_chunks_and_line_boundaries() {
        let events = decode(&[b"da", b"ta: he", b"llo\n", b"\nda", b"ta: [DONE]", b"\n\n"]);
        assert_eq!(events, ["hello", "[DONE]"]);
    }

    #[test]
    fn ignores_comments_and_unknown_fields() {
        let events = decode(&[
            b": keep-alive\n",
            b"event: message\n",
            b"id: 7\n",
            b"retry: 1000\n",
            b"data: payload\n\n",
        ]);
        assert_eq!(events, ["payload"]);
    }

    #[test]
    fn joins_multiple_data_lines() {
        let events = decode(&[b"data: {\"a\":\ndata: 1}\n\n"]);
        assert_eq!(events, ["{\"a\":\n1}"]);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&events[0]).unwrap(),
            serde_json::json!({ "a": 1 })
        );
    }

    #[test]
    fn blank_lines_without_data_do_not_emit_events() {
        let events = decode(&[b"\n\n\n", b"data: only\n\n"]);
        assert_eq!(events, ["only"]);
    }

    #[test]
    fn strips_only_one_leading_space_after_the_colon() {
        let events = decode(&[b"data:  two spaces\n\n", b"data:none\n\n"]);
        assert_eq!(events, [" two spaces", "none"]);
    }

    #[test]
    fn incomplete_trailing_events_are_held_back() {
        let mut decoder = SseDecoder::new();
        assert!(decoder.push(b"data: {\"partial\":").is_empty());
        assert!(decoder.has_partial_event());
        let events = decoder.push(b"true}\n\n");
        assert_eq!(events, ["{\"partial\":true}"]);
        assert!(!decoder.has_partial_event());
    }

    #[test]
    fn invalid_utf8_is_replaced_instead_of_failing() {
        let events = decode(&[b"data: caf\xc3\x28\n\n"]);
        assert_eq!(events.len(), 1);
        assert!(events[0].starts_with("caf"));
    }
}
