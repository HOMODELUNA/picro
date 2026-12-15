//! Append-only session file access (spec section 10.6).
//!
//! A [`Store`] owns one open file handle and its exclusive `flock` for the
//! lifetime of the session. Every entry is one `write_all` of a complete line;
//! the file is never rewritten. Reads tolerate a truncated final line, which is
//! the normal result of a crash in the middle of an append.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fs2::FileExt;

use crate::error::AppError;

use super::entry::{Entry, SessionHeader};

/// How long to keep retrying a busy lock before reporting a conflict.
///
/// A short retry covers the window in which a child process forked by this
/// process (for example from the `bash` tool) still shares the open file
/// description. A real second process still fails with an error.
const LOCK_RETRY: Duration = Duration::from_millis(250);
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// An exclusively locked session file opened for appending.
#[derive(Debug)]
pub struct Store {
    file: File,
    path: PathBuf,
}

impl Store {
    /// Open (or create) `path`, take the exclusive lock, and return the existing
    /// file contents.
    ///
    /// A second process opening the same file fails here instead of interleaving
    /// appends with the first one.
    pub fn open(path: &Path) -> Result<(Self, String), AppError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                AppError::runtime(format!(
                    "cannot create the session directory {}: {err}",
                    parent.display()
                ))
            })?;
        }

        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path)
            .map_err(|err| {
                AppError::runtime(format!(
                    "cannot open the session file {}: {err}",
                    path.display()
                ))
            })?;

        lock_exclusive(&file).map_err(|err| {
            AppError::runtime(format!(
                "session file is in use by another process: {} ({err})",
                path.display()
            ))
        })?;

        let mut text = String::new();
        file.read_to_string(&mut text).map_err(|err| {
            AppError::runtime(format!(
                "cannot read the session file {}: {err}",
                path.display()
            ))
        })?;

        Ok((
            Self {
                file,
                path: path.to_path_buf(),
            },
            text,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one complete line with a single `write_all`.
    pub fn append_line(&mut self, line: &str) -> Result<(), AppError> {
        let mut buffer = Vec::with_capacity(line.len() + 1);
        buffer.extend_from_slice(line.as_bytes());
        buffer.push(b'\n');
        self.file.write_all(&buffer).map_err(|err| {
            AppError::runtime(format!(
                "cannot append to the session file {}: {err}",
                self.path.display()
            ))
        })
    }

    /// Append a bare newline so the next entry starts on its own line.
    pub fn terminate_last_line(&mut self) -> Result<(), AppError> {
        self.file.write_all(b"\n").map_err(|err| {
            AppError::runtime(format!(
                "cannot append to the session file {}: {err}",
                self.path.display()
            ))
        })
    }
}

/// Take the exclusive lock, retrying a transient busy result briefly.
fn lock_exclusive(file: &File) -> std::io::Result<()> {
    let deadline = Instant::now() + LOCK_RETRY;
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(LOCK_RETRY_INTERVAL);
            }
            Err(err) => return Err(err),
        }
    }
}

/// Parse every well-formed non-header entry in `text`, skipping malformed
/// lines.
pub fn parse_entries(text: &str) -> Vec<Entry> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Entry>(line).ok())
        .filter(|entry| entry.entry_type != "session")
        .collect()
}

/// Find the first parsed session header in `text`.
///
/// Blank and malformed lines before the header are skipped, matching the
/// tolerance pi applies when reading.
pub fn parse_header(text: &str) -> Option<SessionHeader> {
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value.get("type").and_then(|kind| kind.as_str()) != Some("session") {
            return None;
        }
        return serde_json::from_value::<SessionHeader>(value)
            .ok()
            .filter(SessionHeader::is_valid);
    }
    None
}

/// Read a session file without locking; used for discovery.
pub fn read_entries(path: &Path) -> Result<Vec<Entry>, AppError> {
    let text = std::fs::read_to_string(path).map_err(|err| {
        AppError::runtime(format!(
            "cannot read the session file {}: {err}",
            path.display()
        ))
    })?;
    Ok(parse_entries(&text))
}

/// Read a session header without locking; discovery is best effort.
pub fn read_header(path: &Path) -> Option<SessionHeader> {
    let text = std::fs::read_to_string(path).ok()?;
    parse_header(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let (store, text) = Store::open(&dir.path().join("s.jsonl")).unwrap();
        assert!(text.is_empty());
        (dir, store)
    }

    #[test]
    fn append_writes_one_line_per_entry_and_never_rewrites() {
        let (dir, mut store) = temp_store();
        store.append_line(r#"{"type":"a"}"#).unwrap();
        store.append_line(r#"{"type":"b"}"#).unwrap();

        let text = std::fs::read_to_string(dir.path().join("s.jsonl")).unwrap();
        assert_eq!(text, "{\"type\":\"a\"}\n{\"type\":\"b\"}\n");
    }

    #[test]
    fn a_second_open_fails_while_the_first_holds_the_lock() {
        let (dir, _store) = temp_store();
        let err = Store::open(&dir.path().join("s.jsonl")).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("in use by another process"));
    }

    #[test]
    fn the_lock_is_released_when_the_store_is_dropped() {
        let (dir, store) = temp_store();
        drop(store);
        assert!(Store::open(&dir.path().join("s.jsonl")).is_ok());
    }

    #[test]
    fn malformed_lines_are_skipped_but_the_header_is_found() {
        let text = concat!(
            r#"{"type":"session","version":3,"id":"x","timestamp":"t","cwd":"/w"}"#,
            "\n",
            "{ broken\n",
            r#"{"type":"message","id":"11111111","parentId":null,"timestamp":"t"}"#,
            "\n",
        );
        let entries = parse_entries(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry_type, "message");
        assert_eq!(parse_header(text).unwrap().id, "x");
    }

    #[test]
    fn a_non_session_document_has_no_header() {
        assert!(parse_header(r#"{"type":"message","id":"1"}"#).is_none());
        assert!(parse_header("{ broken\n").is_none());
    }

    #[test]
    fn entry_json_keeps_extra_members() {
        let entry: Entry = serde_json::from_value(json!({
            "type": "message",
            "id": "12345678",
            "parentId": null,
            "timestamp": "2026-01-01T00:00:00.000Z",
            "message": { "role": "user", "content": "hi", "timestamp": 1 }
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(&entry).unwrap(),
            json!({
                "type": "message",
                "id": "12345678",
                "parentId": null,
                "timestamp": "2026-01-01T00:00:00.000Z",
                "message": { "role": "user", "content": "hi", "timestamp": 1 }
            })
        );
    }
}
