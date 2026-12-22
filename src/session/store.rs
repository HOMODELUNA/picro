//! Append-only session file access (spec section 10.6).
//!
//! A [`Store`] owns one open file handle and its exclusive `flock` for the
//! lifetime of the session. Every entry is one `write_all` of a complete line;
//! the file is never rewritten. Reads tolerate a truncated final line, which is
//! the normal result of a crash in the middle of an append.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use fs2::FileExt;
use serde_json::Value;

use crate::error::AppError;

use super::entry::{Entry, SessionHeader, SessionMessage};

/// An exclusively locked session file opened for appending.
#[derive(Debug)]
pub struct Store {
    file: File,
    path: PathBuf,
}

impl Drop for Store {
    fn drop(&mut self) {
        // Closing the descriptor releases a `flock`, but unlock explicitly so a
        // test or caller that immediately reopens the same file never observes a
        // stale lock while the old descriptor is being torn down.
        let _ = fs2::FileExt::unlock(&self.file);
    }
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

        file.try_lock_exclusive().map_err(|err| {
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
        match classify_header_line(line) {
            HeaderLine::Header(header) => return Some(header),
            HeaderLine::Skip => continue,
            HeaderLine::NotHeader => return None,
        }
    }
    None
}

/// Read a session file's header and entries in one pass.
///
/// A reader that needs both — the detail page needs the header for the listing
/// facts and the entries for the window — must not read the file twice: the
/// second read costs the whole file again for a header that was already in the
/// first one.
pub fn read_session(path: &Path) -> Result<(SessionHeader, Vec<Entry>), AppError> {
    let text = read_text(path)?;
    let header = parse_header(&text).ok_or_else(|| {
        AppError::runtime(format!(
            "the file has no session header: {}",
            path.display()
        ))
    })?;
    Ok((header, parse_entries(&text)))
}

/// Read a session header without locking; discovery is best effort.
///
/// Only as many lines as it takes to reach the header are read: everything
/// after it is conversation, which says nothing about which session this is.
pub fn read_header(path: &Path) -> Option<SessionHeader> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) => {}
        }
        match classify_header_line(&line) {
            HeaderLine::Header(header) => return Some(header),
            HeaderLine::Skip => continue,
            HeaderLine::NotHeader => return None,
        }
    }
}

/// A whole session file as text; the caller keeps the entries it parses.
fn read_text(path: &Path) -> Result<String, AppError> {
    std::fs::read_to_string(path).map_err(|err| unreadable(path, err))
}

fn unreadable(path: &Path, err: std::io::Error) -> AppError {
    AppError::runtime(format!(
        "cannot read the session file {}: {err}",
        path.display()
    ))
}

/// What one line of a session file says about being its header.
enum HeaderLine {
    /// The session header.
    Header(SessionHeader),
    /// Blank or malformed: a later line may still be the header.
    Skip,
    /// A JSON document that is not a session header.
    NotHeader,
}

fn classify_header_line(line: &str) -> HeaderLine {
    if line.trim().is_empty() {
        return HeaderLine::Skip;
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return HeaderLine::Skip;
    };
    if value.get("type").and_then(Value::as_str) != Some("session") {
        return HeaderLine::NotHeader;
    }
    match serde_json::from_value::<SessionHeader>(value)
        .ok()
        .filter(SessionHeader::is_valid)
    {
        Some(header) => HeaderLine::Header(header),
        None => HeaderLine::NotHeader,
    }
}

/// What a listing shows of a session file.
///
/// The Web UI's catalog and the terminal's `/resume` both show the newest name,
/// the first user message and how many messages a session holds. A long session
/// is tens of megabytes of message bodies, and none of them is shown twice, so
/// the file is streamed line by line and only these facts survive it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOverview {
    pub id: String,
    pub cwd: String,
    /// The header's timestamp: when the session started.
    pub created: String,
    /// Latest `session_info` name, when the session has one.
    pub name: Option<String>,
    /// First user message, flattened to one line and cut to `width` characters.
    pub first_user_message: Option<String>,
    pub message_count: usize,
}

impl SessionOverview {
    /// Read `path` once, keeping only the facts a listing shows.
    ///
    /// Each line is parsed and dropped before the next one is read, so a pass
    /// needs one line of memory rather than the whole file's entry tree.
    pub fn read(path: &Path, width: usize) -> Result<Self, AppError> {
        let file = File::open(path).map_err(|err| unreadable(path, err))?;
        let mut reader = BufReader::new(file);
        let mut line = String::new();
        let mut header = None;
        let mut tally = Tally::new(width);
        loop {
            line.clear();
            let read = reader
                .read_line(&mut line)
                .map_err(|err| unreadable(path, err))?;
            if read == 0 {
                break;
            }
            if header.is_none() {
                match classify_header_line(&line) {
                    HeaderLine::Header(found) => header = Some(found),
                    HeaderLine::Skip => {}
                    HeaderLine::NotHeader => {
                        return Err(AppError::runtime(format!(
                            "the session header is not valid: {}",
                            path.display()
                        )));
                    }
                }
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<Entry>(&line) {
                // A second header line is not an entry; `parse_entries` skips
                // it too, so both reads of a file agree on what it holds.
                if entry.entry_type != "session" {
                    tally.push(&entry);
                }
            }
        }
        let header = header.ok_or_else(|| {
            AppError::runtime(format!(
                "the file has no session header: {}",
                path.display()
            ))
        })?;
        Ok(Self {
            id: header.id,
            cwd: header.cwd,
            created: header.timestamp,
            name: tally.name,
            first_user_message: tally.first_user_message,
            message_count: tally.message_count,
        })
    }

    /// Gather the same facts from entries that were parsed for another reason.
    ///
    /// The detail page reads a session file whole to cut a window out of it; it
    /// takes the listing facts from that parse instead of reading the file again.
    pub fn from_entries(header: &SessionHeader, entries: &[Entry], width: usize) -> Self {
        let mut tally = Tally::new(width);
        for entry in entries {
            tally.push(entry);
        }
        Self {
            id: header.id.clone(),
            cwd: header.cwd.clone(),
            created: header.timestamp.clone(),
            name: tally.name,
            first_user_message: tally.first_user_message,
            message_count: tally.message_count,
        }
    }
}

/// Running total of the facts a listing shows, fed one entry at a time.
struct Tally {
    width: usize,
    name: Option<String>,
    first_user_message: Option<String>,
    message_count: usize,
}

impl Tally {
    fn new(width: usize) -> Self {
        Self {
            width,
            name: None,
            first_user_message: None,
            message_count: 0,
        }
    }

    fn push(&mut self, entry: &Entry) {
        // The newest name wins: renaming a session appends a `session_info`
        // entry, so the first one is the stale one.
        if entry.entry_type == "session_info" {
            self.name = entry
                .data
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        let Some(message) = entry.message() else {
            return;
        };
        if message.counted() {
            self.message_count += 1;
        }
        if self.first_user_message.is_none() {
            if let SessionMessage::User { content, .. } = &message {
                let text = flatten(&content.text(), self.width);
                if !text.is_empty() {
                    self.first_user_message = Some(text);
                }
            }
        }
    }
}

/// One line, trimmed, cut to `width` characters.
fn flatten(text: &str, width: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= width {
        text
    } else {
        let mut truncated = text
            .chars()
            .take(width.saturating_sub(1))
            .collect::<String>();
        truncated.push('…');
        truncated
    }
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
    fn a_header_is_read_from_the_top_of_the_file_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        // A long conversation below the header: the header is the first line,
        // and nothing after it changes what `read_header` answers.
        let mut text =
            String::from(r#"{"type":"session","version":3,"id":"x","timestamp":"t","cwd":"/w"}"#);
        text.push('\n');
        text.push_str("{ broken\n");
        for index in 0..100 {
            text.push_str(&format!(
                "{{\"type\":\"message\",\"id\":\"{index}\",\"parentId\":null,\"timestamp\":\"t\",\"message\":{{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1}}}}\n"
            ));
        }
        std::fs::write(&path, text).unwrap();

        let header = read_header(&path).expect("a header");
        assert_eq!(header.id, "x");
        assert_eq!(header.cwd, "/w");
    }

    #[test]
    fn the_overview_matches_a_full_parse_of_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        let mut text =
            String::from(r#"{"type":"session","version":3,"id":"x","timestamp":"t","cwd":"/w"}"#);
        text.push('\n');
        // Two names: the newer one wins, which is what the sidebar shows.
        text.push_str(
            "{\"type\":\"session_info\",\"id\":\"i1\",\"parentId\":null,\"timestamp\":\"t\",\"name\":\"old name\"}\n",
        );
        text.push_str(
            "{\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"timestamp\":\"t\",\"message\":{\"role\":\"user\",\"content\":\"  first\\n  message \",\"timestamp\":1}}\n",
        );
        text.push_str(
            "{\"type\":\"message\",\"id\":\"m2\",\"parentId\":\"m1\",\"timestamp\":\"t\",\"message\":{\"role\":\"system\",\"content\":\"ignored\"}}\n",
        );
        text.push_str(
            "{\"type\":\"message\",\"id\":\"m3\",\"parentId\":\"m2\",\"timestamp\":\"t\",\"message\":{\"role\":\"unknown-role\"}}\n",
        );
        text.push_str(
            "{\"type\":\"message\",\"id\":\"m4\",\"parentId\":\"m3\",\"timestamp\":\"t\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"ok\"}],\"timestamp\":2}}\n",
        );
        text.push_str(
            "{\"type\":\"session_info\",\"id\":\"i2\",\"parentId\":\"m4\",\"timestamp\":\"t\",\"name\":\"new name\"}\n",
        );
        std::fs::write(&path, text).unwrap();

        let overview = SessionOverview::read(&path, 80).unwrap();
        assert_eq!(overview.id, "x");
        assert_eq!(overview.cwd, "/w");
        assert_eq!(overview.created, "t");
        assert_eq!(overview.name.as_deref(), Some("new name"));
        assert_eq!(
            overview.first_user_message.as_deref(),
            Some("first message")
        );
        // The system message and the unknown role are not messages the
        // transcript can render, so the count leaves them out.
        assert_eq!(overview.message_count, 2);

        // What the streaming pass found is what parsing the whole file finds.
        let text = std::fs::read_to_string(&path).unwrap();
        let header = parse_header(&text).unwrap();
        let entries = parse_entries(&text);
        let parsed = SessionOverview::from_entries(&header, &entries, 80);
        assert_eq!(parsed, overview);
    }

    #[test]
    fn the_overview_cuts_a_long_first_message_to_the_label_width() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.jsonl");
        let mut text =
            String::from(r#"{"type":"session","version":3,"id":"x","timestamp":"t","cwd":"/w"}"#);
        text.push('\n');
        text.push_str(&format!(
            "{{\"type\":\"message\",\"id\":\"m1\",\"parentId\":null,\"timestamp\":\"t\",\"message\":{{\"role\":\"user\",\"content\":\"{}\",\"timestamp\":1}}}}\n",
            "x".repeat(300)
        ));
        std::fs::write(&path, text).unwrap();

        let overview = SessionOverview::read(&path, 60).unwrap();
        let first = overview.first_user_message.unwrap();
        assert_eq!(first.chars().count(), 60);
        assert!(first.ends_with('…'));
    }

    #[test]
    fn an_unreadable_session_has_no_overview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.jsonl");
        std::fs::write(&path, "not json\n").unwrap();
        assert!(SessionOverview::read(&path, 80).is_err());

        let path = dir.path().join("missing.jsonl");
        assert!(SessionOverview::read(&path, 80).is_err());
    }

    #[test]
    fn one_read_gives_both_the_header_and_the_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.jsonl");
        std::fs::write(
            &path,
            concat!(
                r#"{"type":"session","version":3,"id":"x","timestamp":"t","cwd":"/w"}"#,
                "\n",
                r#"{"type":"message","id":"m1","parentId":null,"timestamp":"t","message":{"role":"user","content":"hi","timestamp":1}}"#,
                "\n",
            ),
        )
        .unwrap();

        let (header, entries) = read_session(&path).unwrap();
        assert_eq!(header.id, "x");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "m1");

        // A file without a header is an error that names what is missing.
        let broken = dir.path().join("broken.jsonl");
        std::fs::write(&broken, "not json\n").unwrap();
        let error = read_session(&broken).unwrap_err().to_string();
        assert!(error.contains("header"), "{error}");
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
