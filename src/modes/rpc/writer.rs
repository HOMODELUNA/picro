//! The RPC writer shared by the command loop and a running turn.
//!
//! Both sides hold the same handle, so a response and a streamed event can be
//! written from the same `select!` without borrowing the writer exclusively.
//! Each record is a single locked write, and it is flushed so a client reading
//! line by line never waits on buffered output.

use std::io::Write;
use std::sync::Mutex;

use serde_json::Value;

use crate::error::AppError;
use crate::modes::records::{RecordWriter, write_line};

/// A thread-safe record writer over an io sink.
pub struct SharedWriter {
    out: Mutex<Box<dyn Write + Send>>,
}

impl SharedWriter {
    pub fn new(out: Box<dyn Write + Send>) -> Self {
        Self {
            out: Mutex::new(out),
        }
    }

    /// A writer that collects records in memory, with a handle for the test.
    #[cfg(test)]
    pub fn buffer() -> (std::sync::Arc<Self>, std::sync::Arc<Mutex<Vec<u8>>>) {
        let buffer = std::sync::Arc::new(Mutex::new(Vec::new()));
        let writer = std::sync::Arc::new(Self::new(Box::new(SharedBuffer(buffer.clone()))));
        (writer, buffer)
    }
}

impl RecordWriter for SharedWriter {
    fn record(&self, value: &Value) -> Result<(), AppError> {
        let mut out = self
            .out
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        write_line(&mut *out, value)
    }
}

/// A `Write` handle over a shared byte buffer, used by tests.
#[cfg(test)]
struct SharedBuffer(std::sync::Arc<Mutex<Vec<u8>>>);

#[cfg(test)]
impl Write for SharedBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut buffer = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn records_are_lf_terminated_and_flushed() {
        let (writer, buffer) = SharedWriter::buffer();
        writer.record(&json!({"type": "response"})).unwrap();
        writer.record(&json!({"type": "event"})).unwrap();
        let text = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert_eq!(text, "{\"type\":\"response\"}\n{\"type\":\"event\"}\n");
    }

    #[tokio::test]
    async fn concurrent_records_never_interleave() {
        let (writer, buffer) = SharedWriter::buffer();
        let mut tasks = Vec::new();
        for index in 0..32 {
            let writer = writer.clone();
            tasks.push(tokio::spawn(async move {
                writer.record(&json!({"index": index})).unwrap();
            }));
        }
        for task in tasks {
            task.await.unwrap();
        }
        let text = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert_eq!(text.lines().count(), 32, "one record per line");
        for line in text.lines() {
            let value: Value = serde_json::from_str(line).expect("each line is JSON");
            assert!(value.get("index").is_some());
        }
    }
}
