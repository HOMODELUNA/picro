//! One session in detail: its messages, its leaf, and its paging windows.
//!
//! The page needs as much of a session as it is showing, not all of it: a long
//! session is megabytes of tool output, and a phone should not download it to
//! paint the last twenty messages. `before` pages backwards through the entries,
//! which is the direction a chat scrolls when the user asks for older history.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::session::entry::SessionMessage;
use crate::session::{Entry, store};

use super::catalog::{self, SessionInfo};

/// How many messages one page returns when the caller does not say.
pub const DEFAULT_PAGE: usize = 40;
/// The largest page a caller may request.
pub const MAX_PAGE: usize = 400;

/// A window of a session's conversation.
#[derive(Debug)]
pub struct Window {
    /// Messages in provider order, oldest first.
    pub messages: Vec<Value>,
    /// The entry id of each message, one for one with `messages`.
    pub entry_ids: Vec<String>,
    /// The oldest entry in this window, or `null` when it is empty.
    pub oldest_entry_id: Option<String>,
    /// Whether entries exist before this window.
    pub has_more: bool,
}

/// Read a session file and its window.
pub fn load(path: &Path, before: Option<&str>, limit: usize) -> Result<Loaded, String> {
    let header =
        store::read_header(path).ok_or_else(|| "the file has no session header".to_string())?;
    let entries = store::read_entries(path).map_err(|err| err.to_string())?;
    let info = catalog::info_from(path, &header, &entries);
    let window = window(&entries, before, limit);
    Ok(Loaded {
        info,
        entries,
        window,
    })
}

/// What a session file holds once read.
#[derive(Debug)]
pub struct Loaded {
    pub info: SessionInfo,
    pub entries: Vec<Entry>,
    pub window: Window,
}

impl Loaded {
    /// `GET /api/sessions/:id`, in pi-web's `SessionData` shape.
    pub fn to_json(&self) -> Value {
        let stats = self.stats();
        json!({
            "info": self.info.to_json(),
            // picro reads the last leaf only, so the tree is the single chain of
            // entries the window was cut from. A branch picker needs a real tree;
            // picro cannot fork, so it never has one to show.
            "tree": self.tree_summary(),
            "leafId": self.leaf_id(),
            "context": {
                "messages": self.window.messages,
                "entryIds": self.window.entry_ids,
                "oldestEntryId": self.window.oldest_entry_id,
                "hasMore": self.window.has_more,
                "turnsBefore": 0,
            },
            "stats": stats,
            // picro records no per-turn wall time yet; the field stays at zero
            // rather than a number the page would show as real.
            "totalActiveMs": 0,
            "snapshotRevision": self.revision(),
        })
    }

    /// `GET /api/sessions/:id/context`, the paging-only shape.
    pub fn context_json(&self) -> Value {
        json!({
            "messages": self.window.messages,
            "entryIds": self.window.entry_ids,
            "oldestEntryId": self.window.oldest_entry_id,
            "hasMore": self.window.has_more,
            "turnsBefore": 0,
        })
    }

    fn leaf_id(&self) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|entry| !entry.id.is_empty())
            .map(|entry| entry.id.as_str())
    }

    /// The linear tree: one node per entry, chained by `parentId`.
    fn tree_summary(&self) -> Value {
        Value::Array(
            self.entries
                .iter()
                .filter(|entry| !entry.id.is_empty())
                .map(|entry| {
                    json!({
                        "id": entry.id,
                        "parentId": entry.parent_id,
                        "type": entry.entry_type,
                    })
                })
                .collect(),
        )
    }

    /// Counts and usage, in pi-web's `stats` shape.
    fn stats(&self) -> Value {
        let mut user_messages = 0;
        let mut assistant_messages = 0;
        let mut tool_results = 0;
        let mut tool_calls = 0;
        let mut tokens = Map::new();
        let mut cost = 0.0;

        for entry in &self.entries {
            match entry.message() {
                Some(SessionMessage::User { .. }) => user_messages += 1,
                Some(SessionMessage::Assistant { content, usage, .. }) => {
                    assistant_messages += 1;
                    tool_calls += content
                        .iter()
                        .filter(|block| {
                            matches!(block, crate::session::ContentBlock::ToolCall { .. })
                        })
                        .count();
                    for (key, value) in usage_json(&usage) {
                        let slot = tokens.entry(key).or_insert_with(|| json!(0));
                        *slot = json!(slot.as_i64().unwrap_or(0) + value);
                    }
                    // The session's own `usage` total is authoritative; this
                    // loop only fills in the per-field breakdown.
                }
                Some(SessionMessage::ToolResult { .. }) => tool_results += 1,
                _ => {}
            }
        }
        for entry in &self.entries {
            if let Some(SessionMessage::Assistant { usage, .. }) = entry.message() {
                cost += usage.cost.total;
            }
        }

        json!({
            "userMessages": user_messages,
            "assistantMessages": assistant_messages,
            "toolCalls": tool_calls,
            "toolResults": tool_results,
            "totalMessages": user_messages + assistant_messages + tool_results,
            "tokens": Value::Object(tokens),
            "cost": cost,
        })
    }

    /// A value that changes whenever the file's content does.
    ///
    /// The page polls the catalog to notice a session changed under it; the
    /// revision is what tells it whether an open transcript is still current.
    fn revision(&self) -> String {
        format!(
            "{}:{}:{}",
            self.info.path.display(),
            self.info.modified,
            self.entries.len()
        )
    }
}

fn usage_json(usage: &crate::session::SessionUsage) -> Vec<(String, i64)> {
    vec![
        ("input".to_string(), usage.input as i64),
        ("output".to_string(), usage.output as i64),
        ("cacheRead".to_string(), usage.cache_read as i64),
        ("cacheWrite".to_string(), usage.cache_write as i64),
    ]
}

/// Cut a window of messages out of the entries.
///
/// `before` names the oldest entry the caller already has: the window ends just
/// before it. Without `before`, the window is the newest `limit` messages.
fn window(entries: &[Entry], before: Option<&str>, limit: usize) -> Window {
    let limit = limit.clamp(1, MAX_PAGE);

    // Only messages with an id can be addressed, so only they can be paged.
    let addressable = entries
        .iter()
        .filter(|entry| !entry.id.is_empty())
        .filter(|entry| {
            matches!(
                entry.message(),
                // A role the page cannot render is not addressable either: paging
                // past it would make a window that renders nothing for one entry.
                Some(message)
                    if !matches!(
                        message,
                        SessionMessage::System { .. } | SessionMessage::Unknown
                    )
            )
        })
        .collect::<Vec<_>>();

    let end = match before {
        Some(before) => addressable
            .iter()
            .position(|entry| entry.id == before)
            .unwrap_or(addressable.len()),
        None => addressable.len(),
    };
    let start = end.saturating_sub(limit);
    let page = &addressable[start..end];

    let mut messages = Vec::with_capacity(page.len());
    let mut entry_ids = Vec::with_capacity(page.len());
    for entry in page {
        let Some(message) = entry.message() else {
            continue;
        };
        // A role picro cannot project is skipped rather than shown as an empty
        // bubble the page cannot render.
        let Ok(value) = serde_json::to_value(&message) else {
            continue;
        };
        messages.push(value);
        entry_ids.push(entry.id.clone());
    }

    Window {
        oldest_entry_id: entry_ids.first().cloned(),
        has_more: start > 0,
        messages,
        entry_ids,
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

    /// A session with `count` user/assistant pairs.
    fn session_with(count: usize) -> (tempfile::TempDir, tempfile::TempDir, std::path::PathBuf) {
        let agent = temp();
        let cwd = temp();
        let mut diagnostics = Diagnostics::new();
        let mut session = Session::create_in(
            &agent.path().join("sessions"),
            cwd.path(),
            None,
            &mut diagnostics,
        )
        .expect("create");
        for index in 0..count {
            session.append_user(&format!("user {index}")).expect("user");
            let text = format!("answer {index}");
            session
                .append_assistant(&crate::session::AssistantRecord {
                    api: "openai-completions",
                    provider: "faux",
                    model: "faux-1",
                    thinking_level: None,
                    text: &text,
                    thinking: "",
                    tool_calls: &[],
                    usage: &crate::provider::Usage::default(),
                    cost: &crate::model::Cost::default(),
                    stop_reason: "stop",
                    response_model: None,
                    error_message: None,
                })
                .expect("assistant");
        }
        let file = session.file().expect("persisted").to_path_buf();
        (agent, cwd, file)
    }

    fn messages(loaded: &Loaded) -> Vec<String> {
        loaded
            .window
            .messages
            .iter()
            .map(|message| {
                message
                    .get("content")
                    .map(|content| content.to_string())
                    .unwrap_or_default()
            })
            .collect()
    }

    #[test]
    fn a_window_holds_the_newest_messages_by_default() {
        let (_agent, _cwd, file) = session_with(3);
        let loaded = load(&file, None, 2).expect("load");
        assert_eq!(loaded.window.messages.len(), 2);
        assert_eq!(loaded.window.entry_ids.len(), 2);
        // The newest pair, so the last answer is in the window.
        assert!(messages(&loaded).last().unwrap().contains("answer 2"));
        assert!(loaded.window.has_more);
    }

    #[test]
    fn before_pages_backwards_without_repeating_an_entry() {
        let (_agent, _cwd, file) = session_with(3);
        let newest = load(&file, None, 2).expect("load");
        let oldest = newest.window.oldest_entry_id.clone().expect("an id");

        let previous = load(&file, Some(&oldest), 2).expect("load");
        assert_eq!(previous.window.messages.len(), 2);

        // No entry appears in both windows.
        for id in &previous.window.entry_ids {
            assert!(
                !newest.window.entry_ids.contains(id),
                "{id} repeated across pages"
            );
        }
        // The first window of a session reports that nothing precedes it.
        let first = load(
            &file,
            Some(&previous.window.oldest_entry_id.clone().unwrap()),
            2,
        )
        .expect("load");
        assert!(!first.window.has_more);
        assert_eq!(first.window.messages.len(), 2);
    }

    #[test]
    fn an_unknown_before_returns_the_newest_window() {
        let (_agent, _cwd, file) = session_with(2);
        let loaded = load(&file, Some("no-such-entry"), 2).expect("load");
        assert_eq!(loaded.window.messages.len(), 2);
    }

    #[test]
    fn the_page_size_is_bounded() {
        let (_agent, _cwd, file) = session_with(1);
        // A caller asking for everything gets the cap, not the whole file.
        let loaded = load(&file, None, usize::MAX).expect("load");
        assert_eq!(
            loaded.window.messages.len(),
            2,
            "one user and one assistant"
        );

        let loaded = load(&file, None, 0).expect("load");
        assert_eq!(
            loaded.window.messages.len(),
            1,
            "a zero page still shows one"
        );
    }

    #[test]
    fn the_session_shape_matches_pi_web() {
        let (_agent, _cwd, file) = session_with(1);
        let loaded = load(&file, None, DEFAULT_PAGE).expect("load");
        let json = loaded.to_json();

        assert!(json["info"]["id"].is_string());
        assert!(json["info"]["path"].is_string());
        assert!(json["info"]["cwd"].is_string());
        assert!(json["leafId"].is_string(), "{}", json["leafId"]);
        assert_eq!(json["stats"]["userMessages"], json!(1));
        assert_eq!(json["stats"]["assistantMessages"], json!(1));
        assert_eq!(json["stats"]["totalMessages"], json!(2));
        assert!(json["stats"]["tokens"]["input"].is_number());
        assert!(json["stats"]["cost"].is_number());
        assert_eq!(json["totalActiveMs"], json!(0));
        assert!(json["snapshotRevision"].as_str().unwrap().contains(':'));
        assert_eq!(json["tree"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn the_context_shape_carries_only_the_window() {
        let (_agent, _cwd, file) = session_with(2);
        let loaded = load(&file, None, 2).expect("load");
        let json = loaded.context_json();
        assert_eq!(
            json["entryIds"].as_array().unwrap().len(),
            json["messages"].as_array().unwrap().len()
        );
        assert!(json["oldestEntryId"].is_string());
        assert!(json.get("info").is_none());
        assert!(json.get("tree").is_none());
    }

    #[test]
    fn a_file_without_a_header_is_an_error_the_page_can_show() {
        let dir = temp();
        let path = dir.path().join("broken.jsonl");
        std::fs::write(&path, "not json\n").unwrap();
        let error = load(&path, None, DEFAULT_PAGE).unwrap_err();
        assert!(error.contains("header"), "{error}");
    }

    #[test]
    fn the_revision_changes_when_the_session_grows() {
        let (_agent, cwd, file) = session_with(1);
        let before = load(&file, None, DEFAULT_PAGE).expect("load").to_json();
        let first = before["snapshotRevision"].as_str().unwrap().to_string();

        let mut diagnostics = Diagnostics::new();
        let mut session =
            Session::open_file(&file, cwd.path(), None, &mut diagnostics).expect("open");
        session.append_user("another").expect("append");
        drop(session);

        let after = load(&file, None, DEFAULT_PAGE).expect("load").to_json();
        assert_ne!(first, after["snapshotRevision"].as_str().unwrap());
    }
}
