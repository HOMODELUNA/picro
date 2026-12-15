//! Interop tests: rebuild the model context from pi 1.10.0 session fixtures.
//!
//! Every fixture is a real v3 session file under
//! `tests/fixtures/pi-1.10.0/sessions/`. Each test copies one into a temporary
//! directory (opening a session takes an exclusive lock) and compares the
//! projected provider messages with the exact expectation.

use std::path::{Path, PathBuf};

use picro::config::Diagnostics;
use picro::provider::{Message, ToolCall};
use picro::session::{Entry, Session};
use serde_json::json;
use tempfile::TempDir;

/// Wrapper pi puts around a compaction summary that reaches the model.
const COMPACTION_SUMMARY_PREFIX: &str = "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";

/// Wrapper pi puts around a branch summary that reaches the model.
const BRANCH_SUMMARY_PREFIX: &str =
    "The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
const BRANCH_SUMMARY_SUFFIX: &str = "</summary>";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pi-1.10.0")
        .join("sessions")
}

/// Copy a fixture into a temporary directory and open it.
fn open_fixture(name: &str) -> (Session, Diagnostics, TempDir) {
    let source = fixtures_dir().join(name);
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(name);
    std::fs::copy(&source, &path).expect("copy fixture");

    let mut diagnostics = Diagnostics::new();
    let session = Session::open_file(&path, Path::new("/work/project"), None, &mut diagnostics)
        .expect("session opens");
    (session, diagnostics, dir)
}

fn user(content: &str) -> Message {
    Message::User {
        content: content.to_string(),
    }
}

fn assistant(content: &str) -> Message {
    Message::Assistant {
        content: Some(content.to_string()),
        tool_calls: Vec::new(),
    }
}

fn compaction_summary(summary: &str) -> Message {
    Message::User {
        content: format!("{COMPACTION_SUMMARY_PREFIX}{summary}{COMPACTION_SUMMARY_SUFFIX}"),
    }
}

fn branch_summary(summary: &str) -> Message {
    Message::User {
        content: format!("{BRANCH_SUMMARY_PREFIX}{summary}{BRANCH_SUMMARY_SUFFIX}"),
    }
}

fn message_text(entry: &Entry) -> Option<String> {
    entry.message()?.text()
}

#[test]
fn a_linear_session_projects_its_messages() {
    let (session, diagnostics, _dir) = open_fixture("linear.jsonl");

    assert_eq!(
        session.history(),
        [
            user("List the files."),
            Message::Assistant {
                content: Some("Running ls.".to_string()),
                tool_calls: vec![ToolCall {
                    id: "call_1".to_string(),
                    name: "bash".to_string(),
                    arguments: json!({ "command": "ls" }),
                }],
            },
            Message::ToolResult {
                tool_call_id: "call_1".to_string(),
                name: "bash".to_string(),
                content: "a.txt\nb.txt".to_string(),
                is_error: false,
            },
            assistant("Two files: a.txt and b.txt."),
        ]
    );
    assert!(diagnostics.is_empty());

    // Usage is restored from the full branch, not the projected context.
    assert_eq!(session.usage().input, 35);
    assert_eq!(session.usage().output, 13);
    assert_eq!(session.usage().total_tokens, 48);
    assert_eq!(session.entries().len(), 9);
}

#[test]
fn a_compaction_replaces_the_summarized_prefix_with_a_checkpoint() {
    let (session, diagnostics, _dir) = open_fixture("compaction.jsonl");

    assert_eq!(
        session.history(),
        [
            Message::System {
                content: "You are pi.\n\n<tools>\n- bash: Run a command\n</tools>".to_string(),
            },
            compaction_summary("The parser was refactored and lexer tests were added."),
            user("Now add tests."),
            assistant("Added tests for the lexer."),
            user("Now run the tests."),
            assistant("All tests pass."),
        ]
    );
    assert!(diagnostics.is_empty());

    // Summarized messages are still stored, just not part of the context.
    assert_eq!(session.entries().len(), 8);
    let stored = session
        .entries()
        .iter()
        .filter_map(message_text)
        .collect::<Vec<_>>();
    assert!(
        stored
            .iter()
            .any(|text| text == "Help me refactor the parser.")
    );
    assert!(
        !session
            .history()
            .iter()
            .any(|message| format!("{message:?}").contains("Help me refactor the parser."))
    );
    // Usage still covers the whole branch, including the compaction call.
    assert_eq!(session.usage().input, 1230);
    assert_eq!(session.usage().output, 315);
    assert_eq!(session.usage().total_tokens, 1545);
}

#[test]
fn only_the_latest_compaction_on_the_branch_contributes() {
    let (session, diagnostics, _dir) = open_fixture("compaction-latest.jsonl");

    assert_eq!(
        session.history(),
        [
            Message::System {
                content: "Checkpoint two.".to_string(),
            },
            compaction_summary("Summary two."),
            user("Second question."),
            assistant("Second answer."),
            user("Third question."),
            assistant("Third answer."),
        ]
    );
    assert!(diagnostics.is_empty());

    let projected = format!("{:?}", session.history());
    assert!(!projected.contains("Summary one."));
    assert!(!projected.contains("Checkpoint one."));
    assert!(!projected.contains("First question."));
    assert!(!projected.contains("First answer."));

    // The older compaction and its summary survive in the file.
    assert_eq!(session.entries().len(), 8);
    assert!(
        session
            .entries()
            .iter()
            .any(|entry| entry.entry_type == "compaction" && entry.id == "00000003")
    );
}

#[test]
fn a_branch_summary_becomes_a_user_message() {
    let (session, diagnostics, _dir) = open_fixture("branch-summary.jsonl");

    assert_eq!(
        session.history(),
        [
            user("Start here."),
            assistant("Working on it."),
            branch_summary("The abandoned branch renamed the module and broke imports."),
            user("Continue on the main branch."),
        ]
    );
    assert!(diagnostics.is_empty());
}

#[test]
fn context_edits_change_only_the_model_context() {
    let (session, diagnostics, _dir) = open_fixture("context-edit.jsonl");

    assert_eq!(
        session.history(),
        [
            Message::Assistant {
                content: Some("Calling bash.".to_string()),
                tool_calls: vec![ToolCall {
                    id: "call_1".to_string(),
                    name: "bash".to_string(),
                    arguments: json!({ "command": "false" }),
                }],
            },
            Message::ToolResult {
                tool_call_id: "call_1".to_string(),
                name: "bash".to_string(),
                content: "latest output".to_string(),
                is_error: true,
            },
            assistant("Final answer."),
            user("Follow-up."),
        ]
    );
    assert!(diagnostics.is_empty());

    // The omitted user message and the replaced tool result are unchanged in the
    // file, and both edits are stored as entries.
    assert_eq!(session.entries().len(), 8);
    assert_eq!(
        session.entries()[0].message().unwrap().text().unwrap(),
        "First question."
    );
    assert_eq!(
        session.entries()[2].message().unwrap().text().unwrap(),
        "old output"
    );
    assert_eq!(
        session
            .entries()
            .iter()
            .filter(|entry| entry.entry_type == "context_edit")
            .count(),
        3
    );
}

#[test]
fn custom_messages_enter_context_while_bookkeeping_and_pending_entries_do_not() {
    let (session, diagnostics, _dir) = open_fixture("misc.jsonl");

    assert_eq!(
        session.history(),
        [
            user("Hello."),
            user("Remember to run tests."),
            user("And update docs."),
            assistant("Done."),
        ]
    );
    assert_eq!(
        diagnostics.messages(),
        ["unknown session entry type 'mystery' is ignored"]
    );

    // Pending assistant, usage, custom, label, model/thinking changes, and the
    // session name are all stored but never reach the model.
    assert_eq!(session.entries().len(), 13);
    let stored = session
        .entries()
        .iter()
        .filter_map(message_text)
        .collect::<Vec<_>>();
    assert!(stored.iter().any(|text| text == "Partial"));
    // The pending assistant and the usage entry still count toward the totals.
    assert_eq!(session.usage().input, 27);
    assert_eq!(session.usage().output, 13);
}
