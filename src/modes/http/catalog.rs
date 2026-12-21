//! The session catalog: every session file the agent directory holds.
//!
//! `/resume` in the terminal lists one working directory, because that is what
//! `picro --continue` means there. The Web UI shows every project at once, so it
//! needs the whole set, grouped by the `cwd` each session recorded.
//!
//! Listing never takes a session lock: a session open in another picro process,
//! or in the TUI, still has to appear. A file that cannot be parsed is counted,
//! not silently dropped, so the page can say why a session is missing.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::session::Entry;
use crate::session::entry::SessionMessage;
use crate::session::store;

/// One session, in the shape pi-web's sidebar reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub path: PathBuf,
    pub cwd: String,
    pub name: Option<String>,
    pub created: String,
    pub modified: String,
    pub message_count: usize,
    pub first_message: Option<String>,
}

impl SessionInfo {
    /// The JSON shape `GET /api/sessions` returns.
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "path": self.path.display().to_string(),
            "cwd": self.cwd,
            "name": self.name,
            "created": self.created,
            "modified": self.modified,
            "messageCount": self.message_count,
            "firstMessage": self.first_message,
            // picro never creates a transient session: every one is on disk.
            "transient": false,
            "detailsPending": false,
        })
    }

    /// The short shape `?summary=1` returns, for a fast first paint.
    pub fn to_summary_json(&self) -> Value {
        json!({
            "id": self.id,
            "cwd": self.cwd,
            "name": self.name,
            "modified": self.modified,
            "messageCount": self.message_count,
            "firstMessage": self.first_message,
        })
    }
}

/// A session file that exists but could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    pub path: PathBuf,
    pub error: String,
}

/// The catalog: what was found, and what could not be read.
#[derive(Debug, Default)]
pub struct Catalog {
    pub sessions: Vec<SessionInfo>,
    pub broken: Vec<Broken>,
}

impl SessionInfo {
    /// The entry for a live session that has not written its file yet.
    ///
    /// A new session writes nothing until its first conversation message, so
    /// the file scan cannot see it; the sidebar still has to list it, with the
    /// path it will have and its name from the actor.
    pub fn live_unwritten(id: &str, path: PathBuf, cwd: &str, name: Option<&str>) -> Self {
        Self {
            id: id.to_string(),
            path,
            cwd: cwd.to_string(),
            name: name.map(str::to_string),
            created: String::new(),
            modified: String::new(),
            message_count: 0,
            first_message: None,
        }
    }
}

impl Catalog {
    /// A value that changes whenever the list does, for change polling.
    ///
    /// The newest timestamp alone is not enough: deleting a session that is not
    /// the newest would leave the version untouched and the page would keep
    /// showing the row the user just removed. The count and the ids are part of
    /// it for that reason — a session removed anywhere in the list changes it.
    pub fn version(&self) -> String {
        let newest = self
            .sessions
            .first()
            .map(|session| session.modified.as_str())
            .unwrap_or_default();
        let ids = self
            .sessions
            .iter()
            .map(|session| session.id.as_str())
            .collect::<Vec<_>>()
            .join(",");
        format!("{newest}:{}:{ids}", self.sessions.len())
    }
}

/// Read every session under `agent_dir`, for every project.
///
/// `sessions_root` is where picro writes sessions by default; `extra` holds an
/// explicit `--session-dir`, which may be outside the agent directory.
pub fn scan(agent_dir: &Path, extra: Option<&Path>) -> Catalog {
    let mut roots = vec![agent_dir.join("sessions")];
    if let Some(extra) = extra {
        if !roots.contains(&extra.to_path_buf()) {
            roots.push(extra.to_path_buf());
        }
    }

    let mut catalog = Catalog::default();
    for root in roots {
        scan_root(&root, &mut catalog);
    }
    catalog.sessions.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| right.id.cmp(&left.id))
    });
    catalog
}

/// Scan one directory tree of session files.
fn scan_root(root: &Path, catalog: &mut Catalog) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for item in entries.flatten() {
        let path = item.path();
        if path.is_dir() {
            // picro writes `<agent>/sessions/<encoded-cwd>/<file>.jsonl`.
            scan_root(&path, catalog);
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("jsonl") {
            continue;
        }
        match read_one(&path) {
            Ok(session) => catalog.sessions.push(session),
            Err(error) => catalog.broken.push(Broken { path, error }),
        }
    }
}

/// Read one session file into a [`SessionInfo`].
fn read_one(path: &Path) -> Result<SessionInfo, String> {
    let header =
        store::read_header(path).ok_or_else(|| "the file has no session header".to_string())?;
    if !header.is_valid() {
        return Err("the session header is not valid".to_string());
    }
    let entries = store::read_entries(path).map_err(|err| err.to_string())?;
    Ok(info_from(path, &header, &entries))
}

/// Build a [`SessionInfo`] from a parsed file.
pub fn info_from(
    path: &Path,
    header: &crate::session::SessionHeader,
    entries: &[Entry],
) -> SessionInfo {
    let modified = std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    // The header timestamp is when the session started, which is what a sidebar
    // shows as its creation time; the file's mtime is its last activity.
    let created = header.timestamp.clone();

    let name = entries
        .iter()
        .rev()
        .find(|entry| entry.entry_type == "session_info")
        .and_then(|entry| entry.data.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string);

    let first_message = entries.iter().find_map(|entry| match entry.message() {
        Some(SessionMessage::User { content, .. }) => {
            let text = flatten(&content.text());
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    });

    let message_count = entries
        .iter()
        .filter(|entry| {
            // A role the transcript cannot render is not a message the count
            // promises: the sidebar's number and the history that opens must
            // agree.
            matches!(
                entry.message(),
                Some(message)
                    if !matches!(
                        message,
                        SessionMessage::System { .. } | SessionMessage::Unknown
                    )
            )
        })
        .count();

    SessionInfo {
        id: header.id.clone(),
        path: path.to_path_buf(),
        cwd: header.cwd.clone(),
        name,
        created,
        modified: rfc3339(modified),
        message_count,
        first_message,
    }
}

fn rfc3339(time: SystemTime) -> String {
    let time: DateTime<Utc> = time.into();
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// One line, trimmed, truncated to 80 characters.
fn flatten(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 80 {
        text
    } else {
        let mut truncated = text.chars().take(79).collect::<String>();
        truncated.push('…');
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Diagnostics;
    use crate::session::Session;

    fn agent() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    /// Write a session with one user message in `cwd`.
    fn write_session(agent: &Path, cwd: &Path, message: &str) -> (PathBuf, String) {
        let mut diagnostics = Diagnostics::new();
        let dir = cwd;
        let mut session = Session::create_in(&agent.join("sessions"), dir, None, &mut diagnostics)
            .expect("create session");
        session.append_user(message).expect("append user");
        let id = session.id().to_string();
        let file = session.file().expect("persisted").to_path_buf();
        drop(session);
        (file, id)
    }

    #[test]
    fn a_session_appears_with_its_metadata() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        let (file, id) = write_session(store.path(), cwd.path(), "hello there");

        let catalog = scan(store.path(), None);
        assert_eq!(catalog.sessions.len(), 1);
        let session = &catalog.sessions[0];
        assert_eq!(session.id, id);
        assert_eq!(session.path, file);
        assert_eq!(session.cwd, cwd.path().to_string_lossy());
        assert_eq!(session.first_message.as_deref(), Some("hello there"));
        assert_eq!(session.message_count, 1);
        assert!(!session.created.is_empty());
        assert!(session.modified.ends_with('Z'));
    }

    #[test]
    fn sessions_from_several_projects_are_all_listed() {
        let store = agent();
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        write_session(store.path(), first.path(), "one");
        write_session(store.path(), second.path(), "two");

        let catalog = scan(store.path(), None);
        assert_eq!(catalog.sessions.len(), 2);
        let mut cwds = catalog
            .sessions
            .iter()
            .map(|session| session.cwd.clone())
            .collect::<Vec<_>>();
        cwds.sort();
        let mut expected = vec![
            first.path().to_string_lossy().to_string(),
            second.path().to_string_lossy().to_string(),
        ];
        expected.sort();
        assert_eq!(cwds, expected);
    }

    #[test]
    fn the_newest_session_comes_first() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        let (_, first) = write_session(store.path(), cwd.path(), "older");
        // A later write moves the file's mtime, which is the sort key.
        std::thread::sleep(std::time::Duration::from_millis(10));
        let (_, second) = write_session(store.path(), cwd.path(), "newer");

        let catalog = scan(store.path(), None);
        assert_eq!(catalog.sessions[0].id, second);
        assert_eq!(catalog.sessions[1].id, first);
    }

    #[test]
    fn a_named_session_reports_its_name() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        let mut diagnostics = Diagnostics::new();
        let mut session = Session::create_in(
            &store.path().join("sessions"),
            cwd.path(),
            None,
            &mut diagnostics,
        )
        .expect("create");
        session.append_user("hi").expect("append");
        session
            .append_session_info("Refactor the parser")
            .expect("name");
        drop(session);

        let catalog = scan(store.path(), None);
        assert_eq!(
            catalog.sessions[0].name.as_deref(),
            Some("Refactor the parser")
        );
    }

    #[test]
    fn an_unreadable_file_is_reported_rather_than_dropped() {
        let store = agent();
        let dir = store.path().join("sessions").join("project");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("broken.jsonl"), "not json\n").unwrap();

        let catalog = scan(store.path(), None);
        assert!(catalog.sessions.is_empty());
        assert_eq!(catalog.broken.len(), 1);
        assert!(catalog.broken[0].path.ends_with("broken.jsonl"));
        assert!(catalog.broken[0].error.contains("header"));
    }

    #[test]
    fn an_absent_agent_directory_is_an_empty_catalog_not_an_error() {
        let catalog = scan(Path::new("/nonexistent/agent"), None);
        assert!(catalog.sessions.is_empty());
        assert!(catalog.broken.is_empty());
    }

    #[test]
    fn an_extra_session_directory_is_scanned_too() {
        let store = agent();
        let extra = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let mut diagnostics = Diagnostics::new();
        let mut session =
            Session::create_in(extra.path(), cwd.path(), None, &mut diagnostics).expect("create");
        session.append_user("elsewhere").expect("append");
        let id = session.id().to_string();
        drop(session);

        let catalog = scan(store.path(), Some(extra.path()));
        assert_eq!(catalog.sessions.len(), 1);
        assert_eq!(catalog.sessions[0].id, id);
    }

    #[test]
    fn the_summary_shape_carries_what_the_sidebar_paints() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        let (_, id) = write_session(store.path(), cwd.path(), "hello");

        let catalog = scan(store.path(), None);
        let summary = catalog.sessions[0].to_summary_json();
        assert_eq!(summary["id"], json!(id));
        assert_eq!(summary["cwd"], json!(cwd.path().to_string_lossy()));
        assert_eq!(summary["firstMessage"], json!("hello"));
        assert_eq!(summary["messageCount"], json!(1));
        assert!(
            summary.get("path").is_none(),
            "the summary is the short shape"
        );

        let full = catalog.sessions[0].to_json();
        assert!(full.get("path").is_some());
        assert_eq!(full["transient"], json!(false));
        assert_eq!(full["detailsPending"], json!(false));
    }

    #[test]
    fn the_version_changes_when_the_newest_session_does() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        write_session(store.path(), cwd.path(), "old");
        let before = scan(store.path(), None).version();

        std::thread::sleep(std::time::Duration::from_millis(10));
        write_session(store.path(), cwd.path(), "new");
        let after = scan(store.path(), None).version();

        assert_ne!(before, after);
    }

    #[test]
    fn the_version_changes_when_a_session_is_deleted() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        write_session(store.path(), cwd.path(), "one");
        write_session(store.path(), cwd.path(), "two");
        let catalog = scan(store.path(), None);
        let before = catalog.version();

        // An older session: its timestamp is not the newest one, so only the
        // count and the ids can tell the page that the list moved.
        let oldest = catalog
            .sessions
            .last()
            .expect("the older session")
            .path
            .clone();
        std::fs::remove_file(&oldest).unwrap();
        let after = scan(store.path(), None);
        assert_eq!(after.sessions.len(), 1);
        assert_ne!(before, after.version());
    }
}
