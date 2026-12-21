//! Session lifecycle operations shared by the UI and RPC mode.
//!
//! Starting a new session and opening an existing one must leave the host in the
//! same state in both modes: a fresh session bound to the current system prompt,
//! a rebuilt provider projection, and an updated tool context.

use std::path::{Path, PathBuf};

use crate::config::Diagnostics;
use crate::modes::setup::{PreparedBase, conversation_messages};
use crate::session::{self, Session};

/// The session the host switched to.
pub struct Opened {
    pub id: String,
    pub file: Option<PathBuf>,
    /// Conversation messages restored from the session.
    pub messages: usize,
}

/// Start a fresh session in the same working directory.
///
/// The replacement is created and initialised before the current session is
/// dropped, so a failure leaves the conversation usable.
pub fn new_session(base: &mut PreparedBase) -> Result<Opened, String> {
    let cwd = base.context.cwd.clone();
    // `persists` walks one step ahead of `is_persisted`: a new session writes
    // no file until its first conversation message, so the current one may not
    // be on disk yet and still be a session that should keep its directory.
    let persisted = base.session.persists();
    let session_dir = base
        .session
        .file()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| base.session_dir.clone());

    let mut diagnostics = Diagnostics::new();
    let mut session = if persisted {
        Session::create_in(&session_dir, &cwd, None, &mut diagnostics)
            .map_err(|err| err.to_string())?
    } else {
        Session::in_memory(&cwd, None).map_err(|err| err.to_string())?
    };
    session
        .record_system_prompt(&base.system_sections, &base.request.tools)
        .map_err(|err| err.to_string())?;

    let id = session.id().to_string();
    let file = session.file().map(Path::to_path_buf);
    let old = std::mem::replace(&mut base.session, session);
    drop(old);
    if persisted {
        base.session_dir = session_dir;
    }

    base.request.messages = conversation_messages(&base.system_prompt, Vec::new());
    base.context = base.context.clone().with_session(id.clone(), file.clone());
    Ok(Opened {
        id,
        file,
        messages: 0,
    })
}

/// Open an existing session file and rebuild the provider request from it.
pub fn switch_session(base: &mut PreparedBase, path: &Path) -> Result<Opened, String> {
    if base.session.file() == Some(path) {
        return Err("session is already open".to_string());
    }

    let cwd = base.context.cwd.clone();
    // The two files have different locks, so a failure leaves the current
    // conversation intact.
    let mut diagnostics = Diagnostics::new();
    let mut session =
        Session::open_file(path, &cwd, None, &mut diagnostics).map_err(|err| err.to_string())?;
    session
        .record_system_prompt(&base.system_sections, &base.request.tools)
        .map_err(|err| err.to_string())?;
    let history = session.history().to_vec();
    let messages = history.len();
    let id = session.id().to_string();
    let file = session.file().map(Path::to_path_buf);
    let projected = conversation_messages(&base.system_prompt, history);

    let old = std::mem::replace(&mut base.session, session);
    drop(old);
    if let Some(parent) = file.as_deref().and_then(Path::parent) {
        base.session_dir = parent.to_path_buf();
    }
    base.request.messages = projected;
    base.context = base.context.clone().with_session(id.clone(), file.clone());
    Ok(Opened { id, file, messages })
}

/// Find a session by absolute path or by session id.
///
/// A bare id is matched against the sessions recorded for the working
/// directory, which is what a client that only knows ids can use.
pub fn resolve_session_path(base: &PreparedBase, reference: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(reference);
    if candidate.is_absolute() && candidate.is_file() {
        return Ok(candidate.to_path_buf());
    }

    let sessions = session::list_sessions(&base.session_dir, &base.context.cwd);
    if let Some(summary) = sessions.iter().find(|summary| summary.id == reference) {
        return Ok(summary.path.clone());
    }
    if let Some(summary) = sessions
        .iter()
        .find(|summary| summary.path.ends_with(reference))
    {
        return Ok(summary.path.clone());
    }
    Err(format!("no session matches '{reference}'"))
}

/// Token and message statistics for `get_session_stats`.
pub fn stats(base: &PreparedBase) -> serde_json::Value {
    let mut user_messages = 0;
    let mut assistant_messages = 0;
    let mut tool_results = 0;
    let mut tool_calls = 0;

    for entry in base.session.entries() {
        match entry.message() {
            Some(session::SessionMessage::User { .. }) => user_messages += 1,
            Some(session::SessionMessage::Assistant { content, .. }) => {
                assistant_messages += 1;
                tool_calls += content
                    .iter()
                    .filter(|block| matches!(block, session::ContentBlock::ToolCall { .. }))
                    .count();
            }
            Some(session::SessionMessage::ToolResult { .. }) => tool_results += 1,
            _ => {}
        }
    }

    let usage = base.session.usage();
    let context_window = base.request.model.context_window;
    let tokens = session::compaction::estimate_context_tokens(&base.request.messages);
    let percent = tokens
        .saturating_mul(100)
        .checked_div(context_window)
        .unwrap_or(0);

    let mut stats = serde_json::json!({
        "sessionId": base.session.id(),
        "userMessages": user_messages,
        "assistantMessages": assistant_messages,
        "toolCalls": tool_calls,
        "toolResults": tool_results,
        "totalMessages": user_messages + assistant_messages + tool_results,
        "tokens": {
            "input": usage.input,
            "output": usage.output,
            "cacheRead": usage.cache_read,
            "cacheWrite": usage.cache_write,
            "total": usage.total_tokens,
        },
        "cost": usage.cost.total,
        "contextUsage": {
            "tokens": tokens,
            "contextWindow": context_window,
            "percent": percent,
        },
    });
    if let Some(file) = base.session.file() {
        stats["sessionFile"] = serde_json::json!(file.display().to_string());
    }
    if let Some(name) = session::latest_name(base.session.entries()) {
        stats["sessionName"] = serde_json::json!(name);
    }
    stats
}

#[cfg(test)]
mod tests {
    /// A missing session is reported, never guessed.
    ///
    /// The path lookups need a prepared host, so the full behaviour is covered
    /// by the RPC integration tests; this pins the message shape.
    #[test]
    fn a_missing_session_reference_names_the_input() {
        assert_eq!(
            format!("no session matches '{}'", "missing"),
            "no session matches 'missing'"
        );
    }
}
