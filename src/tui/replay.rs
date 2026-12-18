//! Session replay: rebuild transcript blocks from stored session entries
//! (TUI-08).
//!
//! `/resume`, `--continue`, and opening an existing session show the restored
//! conversation instead of a one-line status message. Replay reads the same
//! compaction-aware branch the provider projection uses
//! ([`Session::replay_entries`]) and renders:
//!
//! - user messages,
//! - assistant thinking and text,
//! - tool calls paired with their stored results,
//! - `compaction` and `branch_summary` entries as dedicated blocks,
//! - `error`, `aborted`, and `length` states recorded on assistant messages.
//!
//! Tool calls that never got a result (an aborted turn or a crash) go through
//! the existing [`super::repair_missing_tool_results`] helper, so replay uses
//! exactly the result the provider request gets. Replay never writes to the
//! session file and never runs a provider request: it only appends to a
//! [`Transcript`], so Inline keeps committing the tail and Fullscreen keeps
//! rendering the same blocks as a live turn.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::blocks;
use super::tools::{self, ToolDisplay};
use super::transcript::{LineKind, Transcript};
use crate::provider::{Message, ToolCall};
use crate::session::{ContentBlock, Entry, Session, SessionMessage};
use crate::tools::ToolOutput;

/// Replay one session's active branch into `transcript`.
pub fn replay_session(transcript: &mut Transcript, session: &Session, hide_thinking: bool) {
    let entries = session.replay_entries();
    replay_entries(transcript, &entries, hide_thinking);
}

/// Replay one compaction-aware entry list, oldest first.
///
/// `hide_thinking` mirrors `hideThinkingBlock`: hidden thinking never enters
/// the transcript, matching a live turn.
pub fn replay_entries(transcript: &mut Transcript, entries: &[&Entry], hide_thinking: bool) {
    let recorded = recorded_results(entries);
    let called = called_tool_ids(entries);

    for entry in entries {
        match entry.entry_type.as_str() {
            "message" => replay_message(transcript, entry, &recorded, &called, hide_thinking),
            "compaction" => replay_summary(transcript, entry, LineKind::Compaction),
            "branch_summary" => replay_summary(transcript, entry, LineKind::BranchSummary),
            _ => {}
        }
    }
}

/// One stored tool result, keyed by tool-call id.
#[derive(Debug, Clone, PartialEq)]
struct ReplayedResult {
    content: String,
    is_error: bool,
    details: Option<Value>,
}

impl ReplayedResult {
    fn output(&self) -> ToolOutput {
        ToolOutput {
            content: self.content.clone(),
            is_error: self.is_error,
            details: self.details.clone(),
        }
    }
}

fn replay_message(
    transcript: &mut Transcript,
    entry: &Entry,
    recorded: &BTreeMap<String, ReplayedResult>,
    called: &BTreeSet<String>,
    hide_thinking: bool,
) {
    let Some(message) = entry.message() else {
        return;
    };
    let text = message.text().unwrap_or_default();

    match message {
        SessionMessage::User { .. } => {
            if !text.trim().is_empty() {
                transcript.push_user(&text);
            }
        }
        SessionMessage::Assistant {
            content,
            stop_reason,
            error_message,
            ..
        } => {
            // A `pending` assistant message never completed; the projection
            // drops it, so replay does too.
            if stop_reason == "pending" {
                return;
            }

            let calls = tool_calls(&content);
            let results = paired_results(&calls, recorded);

            for block in &content {
                match block {
                    ContentBlock::Thinking { thinking, .. } => {
                        if !hide_thinking && !thinking.trim().is_empty() {
                            transcript.push_thinking(thinking);
                        }
                    }
                    ContentBlock::Text { text } => {
                        if !text.is_empty() {
                            transcript.push_multiline(LineKind::Assistant, text);
                        }
                    }
                    ContentBlock::ToolCall { .. } | ContentBlock::Unknown => {}
                }
            }

            for call in &calls {
                replay_tool_call(transcript, call, results.get(&call.id));
            }
            replay_stop_status(transcript, &stop_reason, error_message.as_deref());
        }
        SessionMessage::ToolResult {
            tool_call_id,
            tool_name,
            is_error,
            details,
            ..
        } => {
            // Results of a replayed call are attached to its card. A result
            // whose call is gone (dropped by a context edit, for example) still
            // gets a card so stored output never disappears from history.
            if called.contains(&tool_call_id) {
                return;
            }
            let call = ToolCall {
                id: tool_call_id,
                name: tool_name,
                arguments: Value::Object(Default::default()),
            };
            let result = ReplayedResult {
                content: text,
                is_error,
                details,
            };
            replay_tool_call(transcript, &call, Some(&result));
        }
        SessionMessage::BashExecution {
            command,
            exit_code,
            cancelled,
            ..
        } => {
            // A `!command` run: replayed the way the live shell loop shows it —
            // the command line, then its recorded output.
            if cancelled {
                return;
            }
            transcript.push(LineKind::Tool, format!("$ {command}"));
            let kind = if exit_code.unwrap_or(0) == 0 {
                LineKind::ToolResult
            } else {
                LineKind::ToolError
            };
            if text.is_empty() {
                transcript.push(kind, "  (no output)");
            } else {
                for line in text.split('\n') {
                    transcript.push(kind, format!("  {line}"));
                }
            }
        }
        SessionMessage::System { .. } | SessionMessage::Unknown => {}
    }
}

/// Render one tool call and, when known, its result.
///
/// The Inline call/result lines and the Fullscreen card both come from here, so
/// a replayed turn looks exactly like a live one (minus the elapsed time, which
/// session entries do not store).
fn replay_tool_call(transcript: &mut Transcript, call: &ToolCall, result: Option<&ReplayedResult>) {
    let block = transcript.push(LineKind::Tool, tools::call_line(call));
    transcript.start_tool(&call.id, &call.name, call.arguments.clone(), block);
    let Some(result) = result else {
        return;
    };

    let output = result.output();
    let blocks = replay_result_lines(transcript, call, &output);
    transcript.restore_tool(&call.id, &call.name, &call.arguments, &output, blocks);
}

/// Inline preview lines for a replayed result, mirroring a live `tool_end`.
fn replay_result_lines(
    transcript: &mut Transcript,
    call: &ToolCall,
    output: &ToolOutput,
) -> Vec<usize> {
    let display = ToolDisplay::new(call, output);
    let kind = if display.is_error {
        LineKind::ToolError
    } else {
        LineKind::ToolResult
    };
    let (preview, hidden) = display.preview();

    let mut blocks = Vec::new();
    if preview.is_empty() {
        blocks.push(transcript.push(kind, "  (no output)"));
    } else {
        for line in preview {
            blocks.push(transcript.push(kind, format!("  {line}")));
        }
    }
    if hidden > 0 {
        blocks.push(transcript.push(kind, format!("  {}", tools::truncation_hint(hidden))));
    }
    blocks
}

/// Recorded `error`, `aborted`, and `length` states of one assistant message.
fn replay_stop_status(transcript: &mut Transcript, stop_reason: &str, error_message: Option<&str>) {
    if let Some(message) = error_message {
        transcript.push(LineKind::Error, format!("error: {message}"));
        return;
    }
    match stop_reason {
        "aborted" => {
            transcript.push(LineKind::Aborted, "aborted");
        }
        "length" => {
            transcript.push(
                LineKind::Truncated,
                "error: response was truncated (stopReason: length)",
            );
        }
        _ => {}
    }
}

/// A compaction or branch summary entry as its dedicated block.
fn replay_summary(transcript: &mut Transcript, entry: &Entry, kind: LineKind) {
    let Some(summary) = entry
        .data
        .get("summary")
        .and_then(Value::as_str)
        .filter(|summary| !summary.trim().is_empty())
    else {
        return;
    };
    transcript.push_multiline(kind, &blocks::summary_text(kind, summary));
}

/// Every tool result stored on the replayed branch, keyed by call id.
fn recorded_results(entries: &[&Entry]) -> BTreeMap<String, ReplayedResult> {
    let mut results = BTreeMap::new();
    for entry in entries {
        let Some(message) = entry.message() else {
            continue;
        };
        let text = message.text().unwrap_or_default();
        let SessionMessage::ToolResult {
            tool_call_id,
            is_error,
            details,
            ..
        } = message
        else {
            continue;
        };
        results.insert(
            tool_call_id,
            ReplayedResult {
                content: text,
                is_error,
                details,
            },
        );
    }
    results
}

/// Tool-call ids of every assistant message, so results are never duplicated.
fn called_tool_ids(entries: &[&Entry]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for entry in entries {
        let Some(SessionMessage::Assistant { content, .. }) = entry.message() else {
            continue;
        };
        for call in tool_calls(&content) {
            ids.insert(call.id);
        }
    }
    ids
}

fn tool_calls(content: &[ContentBlock]) -> Vec<ToolCall> {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => Some(ToolCall {
                id: id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// Results for every call, repaired through the shared history repair.
///
/// The recorded results are handed to [`super::repair_missing_tool_results`]
/// together with the assistant message, so a call without a stored result gets
/// the same error result the next provider request would see.
fn paired_results(
    calls: &[ToolCall],
    recorded: &BTreeMap<String, ReplayedResult>,
) -> BTreeMap<String, ReplayedResult> {
    if calls.is_empty() {
        return BTreeMap::new();
    }

    let mut messages = vec![Message::Assistant {
        content: None,
        tool_calls: calls.to_vec(),
    }];
    for call in calls {
        if let Some(result) = recorded.get(&call.id) {
            messages.push(Message::ToolResult {
                tool_call_id: call.id.clone(),
                name: call.name.clone(),
                content: result.content.clone(),
                is_error: result.is_error,
            });
        }
    }
    super::repair_missing_tool_results(&mut messages);

    messages
        .into_iter()
        .filter_map(|message| match message {
            Message::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } => {
                let details = recorded
                    .get(&tool_call_id)
                    .and_then(|result| result.details.clone());
                Some((
                    tool_call_id,
                    ReplayedResult {
                        content,
                        is_error,
                        details,
                    },
                ))
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;
    use crate::config::Diagnostics;
    use crate::model::Cost;
    use crate::provider::Usage;
    use crate::session::AssistantRecord;

    /// Append one assistant message through the production session path.
    #[allow(clippy::too_many_arguments)]
    fn append_assistant(
        session: &mut Session,
        text: &str,
        thinking: &str,
        calls: &[ToolCall],
        stop_reason: &str,
        error_message: Option<&str>,
    ) {
        let usage = Usage::default();
        let cost = Cost::default();
        session
            .append_assistant(&AssistantRecord {
                api: "openai-completions",
                provider: "openai",
                model: "gpt-5.1",
                thinking_level: None,
                text,
                thinking,
                tool_calls: calls,
                usage: &usage,
                cost: &cost,
                stop_reason,
                response_model: None,
                error_message,
            })
            .unwrap();
    }

    fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments,
        }
    }

    /// Copy a pi 1.10.0 session fixture into a temp dir and open it.
    fn open_fixture(name: &str) -> (tempfile::TempDir, Session) {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("pi-1.10.0")
            .join("sessions")
            .join(name);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::copy(&source, &path).unwrap();
        let session = Session::open_file(
            &path,
            Path::new("/work/project"),
            None,
            &mut Diagnostics::new(),
        )
        .unwrap();
        (dir, session)
    }

    fn replayed(entries: &[&Entry], hide_thinking: bool) -> Transcript {
        let mut transcript = Transcript::new();
        replay_entries(&mut transcript, entries, hide_thinking);
        transcript
    }

    fn blocks(transcript: &Transcript) -> Vec<(LineKind, String)> {
        transcript
            .blocks()
            .into_iter()
            .map(|block| (block.kind, block.text))
            .collect()
    }

    #[test]
    fn a_linear_session_replays_user_messages_assistant_text_and_tools() {
        let mut session = Session::in_memory(Path::new("/work/project"), Some("replay")).unwrap();
        session.append_user("List the files.").unwrap();
        let call = call("call_1", "bash", json!({ "command": "ls" }));
        append_assistant(
            &mut session,
            "Running ls.",
            "",
            std::slice::from_ref(&call),
            "toolUse",
            None,
        );
        session
            .append_tool_result(&call, "a.txt\nb.txt", false, None)
            .unwrap();
        append_assistant(
            &mut session,
            "Two files: a.txt and b.txt.",
            "",
            &[],
            "stop",
            None,
        );

        let entries = session.replay_entries();
        let transcript = replayed(&entries, false);

        assert_eq!(
            blocks(&transcript),
            vec![
                (LineKind::User, "List the files.".to_string()),
                (LineKind::Assistant, "Running ls.".to_string()),
                (LineKind::Tool, r#"bash({"command":"ls"})"#.to_string()),
                (LineKind::ToolResult, "  a.txt".to_string()),
                (LineKind::ToolResult, "  b.txt".to_string()),
                (
                    LineKind::Assistant,
                    "Two files: a.txt and b.txt.".to_string()
                ),
            ]
        );

        // The call and its result share one card, and the elapsed time is
        // unknown because a session entry does not store it.
        let tools = transcript.tools();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "bash");
        assert_eq!(
            tools[0].state,
            super::super::tool_render::ToolState::Success
        );
        assert_eq!(tools[0].result, "a.txt\nb.txt");
        assert_eq!(tools[0].duration, None);
    }

    /// The ticket asks for a replay-order test on the pi session fixture, not
    /// just on a session this test process built: the fixture is what a real
    /// `pi` 1.10.0 file looks like.
    #[test]
    fn the_pi_linear_fixture_replays_in_entry_order() {
        let (_dir, session) = open_fixture("linear.jsonl");

        let transcript = replayed(&session.replay_entries(), false);

        assert_eq!(
            blocks(&transcript),
            vec![
                (LineKind::User, "List the files.".to_string()),
                (LineKind::Assistant, "Running ls.".to_string()),
                (LineKind::Tool, r#"bash({"command":"ls"})"#.to_string()),
                (LineKind::ToolResult, "  a.txt".to_string()),
                (LineKind::ToolResult, "  b.txt".to_string()),
                (
                    LineKind::Assistant,
                    "Two files: a.txt and b.txt.".to_string()
                ),
            ]
        );

        let tools = transcript.tools();
        assert_eq!(tools.len(), 1, "the call and its result share one card");
        assert_eq!(tools[0].result, "a.txt\nb.txt");
        assert_eq!(
            tools[0].state,
            super::super::tool_render::ToolState::Success
        );
    }

    #[test]
    fn thinking_replays_unless_it_is_hidden() {
        let mut session = Session::in_memory(Path::new("/work/project"), Some("thinking")).unwrap();
        session.append_user("why").unwrap();
        append_assistant(&mut session, "answer", "because", &[], "stop", None);

        let entries = session.replay_entries();
        assert_eq!(
            blocks(&replayed(&entries, false))
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>(),
            vec![LineKind::User, LineKind::Thinking, LineKind::Assistant]
        );

        // `hideThinkingBlock` keeps thinking out of the transcript, exactly as
        // a live turn does.
        assert_eq!(
            blocks(&replayed(&entries, true))
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>(),
            vec![LineKind::User, LineKind::Assistant]
        );
    }

    #[test]
    fn missing_tool_results_use_the_shared_repair_and_do_not_panic() {
        let mut session = Session::in_memory(Path::new("/work/project"), Some("repair")).unwrap();
        session.append_user("run it").unwrap();
        let call = call("call_missing", "bash", json!({ "command": "false" }));
        append_assistant(&mut session, "Running.", "", &[call], "aborted", None);

        let entries = session.replay_entries();
        let transcript = replayed(&entries, false);

        let tools = transcript.tools();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].id, 0);
        assert_eq!(tools[0].state, super::super::tool_render::ToolState::Error);
        assert_eq!(tools[0].result, super::super::MISSING_TOOL_RESULT);
        // One call line, one error result line, and the aborted status.
        assert_eq!(
            blocks(&transcript)
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>(),
            vec![
                LineKind::User,
                LineKind::Assistant,
                LineKind::Tool,
                LineKind::ToolError,
                LineKind::Aborted,
            ]
        );
    }

    #[test]
    fn an_orphan_result_still_renders_as_a_card() {
        let mut session = Session::in_memory(Path::new("/work/project"), Some("orphan")).unwrap();
        let call = call("call_orphan", "read", json!({ "path": "a.txt" }));
        session
            .append_tool_result(&call, "file contents", false, None)
            .unwrap();

        let entries = session.replay_entries();
        let transcript = replayed(&entries, false);
        let tools = transcript.tools();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "read");
        assert_eq!(tools[0].result, "file contents");
    }

    #[test]
    fn an_aborted_turn_keeps_its_partial_text_and_status() {
        let mut session = Session::in_memory(Path::new("/work/project"), Some("aborted")).unwrap();
        session.append_user("ask").unwrap();
        append_assistant(&mut session, "partial answer", "", &[], "aborted", None);

        let transcript = replayed(&session.replay_entries(), false);
        assert_eq!(
            blocks(&transcript),
            vec![
                (LineKind::User, "ask".to_string()),
                (LineKind::Assistant, "partial answer".to_string()),
                (LineKind::Aborted, "aborted".to_string()),
            ]
        );
    }

    #[test]
    fn length_and_error_states_replay_as_status_blocks() {
        let mut session = Session::in_memory(Path::new("/work/project"), Some("status")).unwrap();
        session.append_user("ask").unwrap();
        append_assistant(&mut session, "", "", &[], "length", None);
        append_assistant(&mut session, "", "", &[], "error", Some("provider failed"));

        assert_eq!(
            blocks(&replayed(&session.replay_entries(), false)),
            vec![
                (LineKind::User, "ask".to_string()),
                (
                    LineKind::Truncated,
                    "error: response was truncated (stopReason: length)".to_string(),
                ),
                (LineKind::Error, "error: provider failed".to_string()),
            ]
        );
    }

    #[test]
    fn a_compaction_replays_the_summary_before_the_retained_history() {
        let (_dir, session) = open_fixture("compaction.jsonl");
        let transcript = replayed(&session.replay_entries(), false);
        let blocks = blocks(&transcript);

        assert_eq!(
            blocks.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            vec![
                LineKind::Compaction,
                LineKind::User,
                LineKind::Assistant,
                LineKind::User,
                LineKind::Assistant,
            ]
        );
        assert_eq!(
            blocks[0].1,
            "▸ compacted context\n\nThe parser was refactored and lexer tests were added."
        );
        // The summarized prefix is gone; the retained entries follow it.
        let text = blocks
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Now add tests."), "{text}");
        assert!(text.contains("All tests pass."), "{text}");
        assert!(!text.contains("Help me refactor the parser."), "{text}");
    }

    #[test]
    fn a_branch_summary_replays_as_its_own_block() {
        let (_dir, session) = open_fixture("branch-summary.jsonl");
        let blocks = blocks(&replayed(&session.replay_entries(), false));

        assert_eq!(
            blocks.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            vec![
                LineKind::User,
                LineKind::Assistant,
                LineKind::BranchSummary,
                LineKind::User,
            ]
        );
        assert_eq!(
            blocks[2].1,
            "▸ branch summary\n\nThe abandoned branch renamed the module and broke imports."
        );
    }

    #[test]
    fn replay_ordering_matches_the_entry_order() {
        let mut session = Session::in_memory(Path::new("/work/project"), Some("order")).unwrap();
        for index in 0..3 {
            session.append_user(&format!("question {index}")).unwrap();
            append_assistant(
                &mut session,
                &format!("answer {index}"),
                "",
                &[],
                "stop",
                None,
            );
        }

        assert_eq!(
            blocks(&replayed(&session.replay_entries(), false)),
            vec![
                (LineKind::User, "question 0".to_string()),
                (LineKind::Assistant, "answer 0".to_string()),
                (LineKind::User, "question 1".to_string()),
                (LineKind::Assistant, "answer 1".to_string()),
                (LineKind::User, "question 2".to_string()),
                (LineKind::Assistant, "answer 2".to_string()),
            ]
        );
    }
}
