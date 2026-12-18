//! Session discovery for `/resume` (spec section 10.7).
//!
//! Listing never takes a session lock: files are read for their header and
//! entries only, so a session that is open in another picro process still shows
//! up. Only files whose header records this cwd (or no cwd at all) are listed.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{SecondsFormat, Utc};

use super::entry::SessionMessage;
use super::store;

/// One session file shown by `/resume`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub path: PathBuf,
    pub id: String,
    pub modified: SystemTime,
    /// Latest `session_info` name, when the session has one.
    pub name: Option<String>,
    /// First user message, flattened to one line and truncated.
    pub first_user_message: Option<String>,
    /// Number of `message` entries in the file.
    pub message_count: usize,
}

impl SessionSummary {
    /// `2026-01-01T00:00:00Z` for display.
    pub fn modified_label(&self) -> String {
        let modified: chrono::DateTime<Utc> = self.modified.into();
        modified.to_rfc3339_opts(SecondsFormat::Secs, true)
    }

    /// Name when present, otherwise the first user message, otherwise the ID.
    pub fn label(&self) -> &str {
        self.name
            .as_deref()
            .or(self.first_user_message.as_deref())
            .unwrap_or(&self.id)
    }
}

/// List sessions for `cwd` in `dir`, newest first.
pub fn list_sessions(dir: &Path, cwd: &Path) -> Vec<SessionSummary> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let cwd_text = cwd.to_string_lossy();
    let mut sessions = Vec::new();

    for item in entries.flatten() {
        let path = item.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(header) = store::read_header(&path) else {
            continue;
        };
        if !header.cwd.is_empty() && header.cwd != cwd_text {
            continue;
        }
        let Ok(entries) = store::read_entries(&path) else {
            continue;
        };

        let name = entries
            .iter()
            .rev()
            .find(|entry| entry.entry_type == "session_info")
            .and_then(|entry| entry.data.get("name"))
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let first_user_message = entries.iter().find_map(|entry| match entry.message() {
            Some(SessionMessage::User { content, .. }) => {
                let text = flatten(&content.text());
                (!text.is_empty()).then_some(text)
            }
            _ => None,
        });
        let message_count = entries
            .iter()
            .filter(|entry| {
                // A role the transcript cannot render is not a message the
                // count promises: the sidebar's number and the history that
                // opens must agree.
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
        let modified = item
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);

        sessions.push(SessionSummary {
            path,
            id: header.id,
            modified,
            name,
            first_user_message,
            message_count,
        });
    }

    sessions.sort_by(|left, right| {
        right
            .modified
            .cmp(&left.modified)
            .then_with(|| right.path.cmp(&left.path))
    });
    sessions
}

/// One line, trimmed, truncated to 60 characters.
fn flatten(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= 60 {
        text
    } else {
        let mut truncated = text.chars().take(59).collect::<String>();
        truncated.push('…');
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Diagnostics;
    use crate::session::Session;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn lists_only_sessions_for_the_requested_cwd() {
        let root = temp();
        let dir = root.path().join("sessions");
        let cwd = root.path().join("cwd");
        let other = root.path().join("other");

        let mut mine =
            Session::create_in(&dir, &cwd, Some("mine-1"), &mut Diagnostics::new()).unwrap();
        mine.append_user("hello from this project").unwrap();
        mine.append_session_info("project session").unwrap();
        let mine_file = mine.file().unwrap().to_path_buf();
        drop(mine);

        let mut unrelated =
            Session::create_in(&dir, &other, Some("other-1"), &mut Diagnostics::new()).unwrap();
        unrelated.append_user("other cwd").unwrap();
        drop(unrelated);

        let sessions = list_sessions(&dir, &cwd);
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.path, mine_file);
        assert_eq!(session.id, "mine-1");
        assert_eq!(session.name.as_deref(), Some("project session"));
        assert_eq!(
            session.first_user_message.as_deref(),
            Some("hello from this project")
        );
        assert_eq!(session.message_count, 1);
        assert_eq!(session.label(), "project session");
        assert!(session.modified_label().ends_with('Z'));
    }

    #[test]
    fn first_user_messages_are_flattened_and_truncated() {
        let root = temp();
        let dir = root.path().join("sessions");
        let cwd = root.path().join("cwd");
        let mut session =
            Session::create_in(&dir, &cwd, Some("long-1"), &mut Diagnostics::new()).unwrap();
        session
            .append_user(&format!("first line\nsecond line {}", "x".repeat(100)))
            .unwrap();
        drop(session);

        let sessions = list_sessions(&dir, &cwd);
        let message = sessions[0].first_user_message.as_deref().unwrap();
        assert!(!message.contains('\n'));
        assert!(message.chars().count() <= 60);
        assert!(message.ends_with('…'));
        assert_eq!(sessions[0].label(), message);
    }

    #[test]
    fn a_missing_directory_lists_nothing() {
        let root = temp();
        assert!(list_sessions(&root.path().join("none"), root.path()).is_empty());
    }
}
