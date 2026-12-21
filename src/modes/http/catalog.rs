//! The session catalog: every session file the agent directory holds.
//!
//! `/resume` in the terminal lists one working directory, because that is what
//! `picro --continue` means there. The Web UI shows every project at once, so it
//! needs the whole set, grouped by the `cwd` each session recorded.
//!
//! Listing never takes a session lock: a session open in another picro process,
//! or in the TUI, still has to appear. A file that cannot be parsed is counted,
//! not silently dropped, so the page can say why a session is missing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

use crate::session::{Entry, SessionHeader, store};

/// How wide a sidebar label is: one line, cut to this many characters.
pub const LABEL_WIDTH: usize = 80;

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

/// The contents of every session file a scan has read, keyed by what the
/// directory listing can tell about a file without opening it.
///
/// The Web UI polls `GET /api/sessions` every five seconds while a session file
/// changes only when somebody talks to it: 19 files, 17 MB, once per poll, for
/// an answer that is the same as the last one. A file whose path, mtime and
/// size are unchanged has not changed, so it is not read again.
#[derive(Debug, Default)]
pub struct CatalogCache {
    entries: HashMap<FileKey, SessionInfo>,
}

/// What a file looked like when it was read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileKey {
    path: PathBuf,
    /// Nanoseconds since the epoch; zero when the file system gave no mtime.
    mtime: u128,
    size: u64,
}

impl FileKey {
    /// The identity of a file from `metadata`, which the scan already has.
    fn of(path: &Path, metadata: &std::fs::Metadata) -> Self {
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        Self {
            path: path.to_path_buf(),
            mtime,
            size: metadata.len(),
        }
    }
}

/// Read the catalog, reusing every file `cache` already read and that has not
/// changed since.
///
/// `cache` is what makes the page's five-second poll cheap: an unchanged file is
/// one `stat`, not a full read of the session's message bodies. Pass a fresh
/// cache for a one-off scan.
pub fn scan_cached(agent_dir: &Path, extra: Option<&Path>, cache: &mut CatalogCache) -> Catalog {
    let mut roots = vec![agent_dir.join("sessions")];
    if let Some(extra) = extra {
        if !roots.contains(&extra.to_path_buf()) {
            roots.push(extra.to_path_buf());
        }
    }

    let mut catalog = Catalog::default();
    let mut seen = Vec::new();
    for root in roots {
        scan_root(&root, cache, &mut seen, &mut catalog);
    }
    // A file that is gone is dropped from the cache with it: a session deleted
    // and another created at its path must not answer with the deleted one.
    cache.entries.retain(|key, _| seen.contains(&key.path));
    catalog.sessions.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| right.id.cmp(&left.id))
    });
    catalog
}

/// Scan one directory tree of session files.
fn scan_root(
    root: &Path,
    cache: &mut CatalogCache,
    seen: &mut Vec<PathBuf>,
    catalog: &mut Catalog,
) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for item in entries.flatten() {
        let path = item.path();
        if path.is_dir() {
            // picro writes `<agent>/sessions/<encoded-cwd>/<file>.jsonl`.
            scan_root(&path, cache, seen, catalog);
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("jsonl") {
            continue;
        }
        seen.push(path.clone());
        let Ok(metadata) = item.metadata() else {
            catalog.broken.push(Broken {
                path,
                error: "the session file cannot be inspected".to_string(),
            });
            continue;
        };
        let key = FileKey::of(&path, &metadata);
        if let Some(cached) = cache.entries.get(&key) {
            catalog.sessions.push(cached.clone());
            continue;
        }
        match read_one(&path, &metadata) {
            Ok(session) => {
                cache.entries.insert(key, session.clone());
                catalog.sessions.push(session);
            }
            Err(error) => catalog.broken.push(Broken { path, error }),
        }
    }
}

/// Read one session file into a [`SessionInfo`].
///
/// The file is read once and streamed: the sidebar needs a name, a first line
/// and a count, which is three facts out of a session that can be tens of
/// megabytes of message bodies.
fn read_one(path: &Path, metadata: &std::fs::Metadata) -> Result<SessionInfo, String> {
    let overview =
        store::SessionOverview::read(path, LABEL_WIDTH).map_err(|err| err.to_string())?;
    Ok(SessionInfo {
        id: overview.id,
        path: path.to_path_buf(),
        cwd: overview.cwd,
        name: overview.name,
        // The header timestamp is when the session started, which is what a
        // sidebar shows as its creation time; the file's mtime is its last
        // activity.
        created: overview.created,
        modified: rfc3339(metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH)),
        message_count: overview.message_count,
        first_message: overview.first_user_message,
    })
}

/// Build a [`SessionInfo`] from a parsed file.
///
/// The detail page has already read the file whole to cut a message window out
/// of it; the listing facts come from that parse rather than a second read.
pub fn info_from(path: &Path, header: &SessionHeader, entries: &[Entry]) -> SessionInfo {
    let modified = std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let overview = store::SessionOverview::from_entries(header, entries, LABEL_WIDTH);
    SessionInfo {
        id: overview.id,
        path: path.to_path_buf(),
        cwd: overview.cwd,
        name: overview.name,
        created: overview.created,
        modified: rfc3339(modified),
        message_count: overview.message_count,
        first_message: overview.first_user_message,
    }
}

fn rfc3339(time: SystemTime) -> String {
    let time: DateTime<Utc> = time.into();
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Diagnostics;
    use crate::session::Session;

    /// A one-off scan: nothing is reused from an earlier one.
    fn scan(agent_dir: &Path, extra: Option<&Path>) -> Catalog {
        scan_cached(agent_dir, extra, &mut CatalogCache::default())
    }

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

    #[test]
    fn an_unchanged_file_is_answered_from_the_cache() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        let (file, id) = write_session(store.path(), cwd.path(), "hello");

        let mut cache = CatalogCache::default();
        let first = scan_cached(store.path(), None, &mut cache);
        assert_eq!(first.sessions.len(), 1);

        // The second scan answers from the cache. Touching nothing, the answer
        // is the same session with the same facts.
        let second = scan_cached(store.path(), None, &mut cache);
        assert_eq!(second.sessions, first.sessions);

        // A file whose content changed is read again: the count follows it.
        let mut diagnostics = Diagnostics::new();
        let mut session = Session::open_file(&file, cwd.path(), None, &mut diagnostics).unwrap();
        session.append_user("another").unwrap();
        drop(session);

        let third = scan_cached(store.path(), None, &mut cache);
        assert_eq!(third.sessions.len(), 1);
        assert_eq!(third.sessions[0].id, id);
        assert_eq!(
            third.sessions[0].message_count, 2,
            "the appended message is counted"
        );
    }

    #[test]
    fn a_removed_file_leaves_the_cache_and_its_id_is_gone() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        write_session(store.path(), cwd.path(), "one");
        let (file, id) = write_session(store.path(), cwd.path(), "two");

        let mut cache = CatalogCache::default();
        assert_eq!(
            scan_cached(store.path(), None, &mut cache).sessions.len(),
            2
        );
        std::fs::remove_file(&file).unwrap();

        let after = scan_cached(store.path(), None, &mut cache);
        assert_eq!(after.sessions.len(), 1);
        assert!(after.sessions.iter().all(|session| session.id != id));
        assert!(
            cache.entries.keys().all(|key| key.path != file),
            "the removed file is not kept in the cache"
        );
    }

    #[test]
    fn a_file_replaced_at_the_same_path_is_read_again() {
        let store = agent();
        let cwd = tempfile::tempdir().unwrap();
        let (file, first_id) = write_session(store.path(), cwd.path(), "one");

        let mut cache = CatalogCache::default();
        scan_cached(store.path(), None, &mut cache);

        // Rewrite the same path with a different session. The mtime and size
        // may land on the same second, so the test sets a later mtime itself:
        // what matters is that a changed file is never answered from the cache.
        std::fs::write(
            &file,
            concat!(
                r#"{"type":"session","version":3,"id":"other","timestamp":"t","cwd":"/w"}"#,
                "\n",
                r#"{"type":"message","id":"m1","parentId":null,"timestamp":"t","message":{"role":"user","content":"hi","timestamp":1}}"#,
                "\n",
            ),
        )
        .unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        let touched = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
        touched.set_modified(later).unwrap();
        drop(touched);

        let after = scan_cached(store.path(), None, &mut cache);
        assert_eq!(after.sessions.len(), 1);
        assert_ne!(after.sessions[0].id, first_id);
        assert_eq!(after.sessions[0].id, "other");
    }

    #[test]
    fn a_broken_file_is_reported_every_time_and_kept_out_of_the_cache() {
        let store = agent();
        let dir = store.path().join("sessions").join("project");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("broken.jsonl"), "not json\n").unwrap();

        let mut cache = CatalogCache::default();
        for _ in 0..2 {
            let catalog = scan_cached(store.path(), None, &mut cache);
            assert!(catalog.sessions.is_empty());
            assert_eq!(catalog.broken.len(), 1);
        }
        assert!(cache.entries.is_empty());
    }
}
