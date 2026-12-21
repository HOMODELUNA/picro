//! Session persistence, selection, and restore tests.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Value, json};

use super::*;
use crate::config::Diagnostics;
use crate::provider::{StopReason, ToolDeclaration, Usage};

fn temp() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp dir")
}

/// Options that put sessions in `<root>/sessions` and use `<root>/cwd`.
fn open_options_session(root: &Path) -> OpenOptions<'static> {
    let mut options = OpenOptions::new(root.join("cwd"), root);
    options.cli_session_dir = Some(root.join("sessions"));
    options
}

fn open_session(options: &OpenOptions<'_>) -> (Session, Diagnostics) {
    let mut diagnostics = Diagnostics::new();
    let session = open(options, &mut diagnostics).expect("session opens");
    (session, diagnostics)
}

/// `create_in` plus one user message.
///
/// A new session writes no file until its first conversation message, so a
/// test that reads the file must give it something to write. `first_message` is
/// the user text; the session id is used as the text when it is `""`.
fn create_with_message(dir: &Path, cwd: &Path, id: &str) -> Session {
    let mut session =
        Session::create_in(dir, cwd, Some(id), &mut Diagnostics::new()).expect("create");
    session.append_user("hi").expect("user");
    session
}

/// [`open_session`] plus one user message, for a test that reads the file.
fn open_with_message(options: &OpenOptions<'_>) -> Session {
    let (mut session, _) = open_session(options);
    session.append_user("hi").expect("user");
    session
}

/// Reopen a session file, tolerating the short window in which a concurrently
/// forked test child still shares the parent's exclusive lock descriptor.
fn reopen_with(path: &Path, cwd: &Path, diagnostics: &mut Diagnostics) -> Session {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match Session::open_file(path, cwd, None, diagnostics) {
            Ok(session) => return session,
            Err(err)
                if Instant::now() < deadline
                    && err.to_string().contains("in use by another process") =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(err) => panic!("session reopens: {err}"),
        }
    }
}

fn reopen(path: &Path, cwd: &Path) -> Session {
    reopen_with(path, cwd, &mut Diagnostics::new())
}

fn read_lines(path: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(path).expect("session file");
    text.lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON line"))
        .collect()
}

fn append_raw(path: &Path, line: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open for append");
    file.write_all(line.as_bytes()).expect("append");
}

fn sections(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn declaration(name: &str, description: &str) -> ToolDeclaration {
    ToolDeclaration {
        name: name.to_string(),
        summary: format!("{name} summary"),
        description: description.to_string(),
        parameters: json!({ "type": "object", "properties": {} }),
    }
}

#[test]
fn ids_follow_the_spec_pattern() {
    for valid in ["a", "A1", "abc-123", "a.b_c-d", "0abc", "x.y.z"] {
        assert!(validate_id(valid).is_ok(), "{valid} should be valid");
    }
    for invalid in ["", "-abc", "abc-", ".abc", "abc.", "a b", "a/b", "ünicode"] {
        let err = validate_id(invalid).unwrap_err();
        assert_eq!(err.exit_code(), 1, "{invalid}");
        assert!(err.to_string().contains("invalid session id"));
    }
    assert_eq!(new_session_id().len(), 36);
}

#[test]
fn new_sessions_write_a_v3_header_and_a_named_file() {
    let root = temp();
    let options = open_options_session(root.path());
    let (mut session, _) = open_session(&options);

    // A new session keeps its id and path in memory; the file appears at the
    // first conversation message (pi's `_hasConversation` rule).
    let file = session.file().expect("a session path").to_path_buf();
    assert!(!file.exists(), "no file until the first message");
    assert!(!session.is_persisted());
    assert!(session.persists());
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.ends_with(&format!("_{}.jsonl", session.id())));
    let timestamp = name.trim_end_matches(".jsonl");
    assert!(!timestamp.contains(':') && !timestamp.contains('.'));
    assert_eq!(name.matches('_').count(), 1);

    session.append_user("hi").unwrap();
    assert!(file.exists(), "the first message creates the file");
    assert!(session.is_persisted());
    let lines = read_lines(&file);
    // header + the user message
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0],
        json!({
            "type": "session",
            "version": 3,
            "id": session.id(),
            "timestamp": lines[0]["timestamp"],
            "cwd": root.path().join("cwd").display().to_string()
        })
    );
    let timestamp = lines[0]["timestamp"].as_str().unwrap();
    assert!(timestamp.ends_with('Z'));
    assert!(timestamp.contains('.'));
}

#[test]
fn message_entries_match_the_pi_shapes() {
    let root = temp();
    let (mut session, _) = open_session(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();

    session.append_user("hello").unwrap();

    let cost = Cost {
        input: 3.0,
        output: 15.0,
        ..Cost::default()
    };
    let usage = Usage {
        input: 10,
        output: 2,
        cache_read: 1,
        cache_write: 3,
        total_tokens: 16,
    };
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: json!({ "path": "a.txt" }),
    };
    session
        .append_assistant(&AssistantRecord {
            api: "openai-completions",
            provider: "faux",
            model: "faux-1",
            thinking_level: Some("high"),
            text: "answer",
            thinking: "why",
            tool_calls: std::slice::from_ref(&call),
            usage: &usage,
            cost: &cost,
            stop_reason: StopReason::ToolUse.as_str(),
            response_model: Some("faux-1-2026"),
            error_message: None,
        })
        .unwrap();
    session
        .append_tool_result(
            &call,
            "boom",
            true,
            Some(json!({ "diff": "-old\n+new", "firstChangedLine": 1 })),
        )
        .unwrap();
    session.append_model_change("faux", "faux-2").unwrap();
    session.append_thinking_level_change("low").unwrap();
    session
        .append_session_info("  my\nsession\r\nname  ")
        .unwrap();

    let lines = read_lines(&file);
    // header + 6 entries
    assert_eq!(lines.len(), 7);

    let user = &lines[1];
    assert_eq!(user["type"], "message");
    assert_eq!(user["id"].as_str().unwrap().len(), 8);
    assert_eq!(user["parentId"], Value::Null);
    assert!(user["timestamp"].as_str().unwrap().ends_with('Z'));
    assert_eq!(user["message"]["role"], "user");
    assert_eq!(user["message"]["content"], "hello");
    assert!(user["message"]["timestamp"].is_i64());

    let assistant = &lines[2];
    assert_eq!(assistant["parentId"], user["id"]);
    let message = &assistant["message"];
    assert_eq!(message["role"], "assistant");
    assert_eq!(message["api"], "openai-completions");
    assert_eq!(message["provider"], "faux");
    assert_eq!(message["model"], "faux-1");
    assert_eq!(message["responseModel"], "faux-1-2026");
    assert_eq!(message["stopReason"], "toolUse");
    assert_eq!(message["thinkingLevel"], "high");
    assert!(message["errorMessage"].is_null());
    assert!(message["timestamp"].is_i64());
    assert_eq!(
        message["usage"],
        json!({
            "input": 10,
            "output": 2,
            "cacheRead": 1,
            "cacheWrite": 3,
            "totalTokens": 16,
            "cost": {
                "input": 0.000_03,
                "output": 0.000_03,
                "cacheRead": 0.0,
                "cacheWrite": 0.0,
                "total": 0.000_06
            }
        })
    );
    assert_eq!(
        message["content"],
        json!([
            { "type": "thinking", "thinking": "why" },
            { "type": "text", "text": "answer" },
            { "type": "toolCall", "id": "call-1", "name": "read", "arguments": { "path": "a.txt" } }
        ])
    );

    let result = &lines[3];
    assert_eq!(result["type"], "message");
    assert_eq!(result["message"]["role"], "toolResult");
    assert_eq!(result["message"]["toolCallId"], "call-1");
    assert_eq!(result["message"]["toolName"], "read");
    assert_eq!(result["message"]["isError"], true);
    assert_eq!(
        result["message"]["content"],
        json!([{ "type": "text", "text": "boom" }])
    );

    assert_eq!(lines[4]["type"], "model_change");
    assert_eq!(lines[4]["provider"], "faux");
    assert_eq!(lines[4]["modelId"], "faux-2");

    assert_eq!(lines[5]["type"], "thinking_level_change");
    assert_eq!(lines[5]["thinkingLevel"], "low");

    assert_eq!(lines[6]["type"], "session_info");
    assert_eq!(lines[6]["name"], "my session name");

    assert_eq!(lines[6]["type"], "session_info");
}

#[test]
fn the_system_prompt_is_written_in_full_then_as_a_diff() {
    let root = temp();
    let mut session = open_with_message(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();

    let read = declaration("read", "Read a file");
    let bash = declaration("bash", "Run a command");
    let first = sections(&[
        ("preamble", "You are picro."),
        ("tools", "<tools>\n(none)\n</tools>"),
        ("cwd", "<cwd>/w</cwd>"),
    ]);

    assert!(
        session
            .record_system_prompt(&first, std::slice::from_ref(&read))
            .unwrap()
    );

    let lines = read_lines(&file);
    // header, user message, system prompt
    assert_eq!(lines.len(), 3);
    let system = &lines[2];
    assert_eq!(system["type"], "message");
    assert_eq!(system["message"]["role"], "system");
    assert_eq!(system["message"]["content"], "");
    assert_eq!(
        system["message"]["sections"],
        json!({
            "preamble": "You are picro.",
            "tools": "<tools>\n(none)\n</tools>",
            "cwd": "<cwd>/w</cwd>"
        })
    );
    // Sections are persisted in prompt order, not alphabetically.
    assert_eq!(
        system["message"]["sections"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["preamble", "tools", "cwd"]
    );
    assert_eq!(
        system["message"]["toolsAdded"],
        json!([{
            "name": "read",
            "description": "Read a file",
            "parameters": { "type": "object", "properties": {} }
        }])
    );
    assert_eq!(system["message"]["toolsRemoved"], json!([]));

    // Unchanged state writes nothing.
    assert!(
        !session
            .record_system_prompt(&first, std::slice::from_ref(&read))
            .unwrap()
    );
    assert_eq!(read_lines(&file).len(), 3);

    // Only the changed section and the removed section are written.
    let second = sections(&[
        ("preamble", "You are picro."),
        ("tools", "<tools>\n(none)\n</tools>"),
    ]);
    assert!(
        session
            .record_system_prompt(&second, std::slice::from_ref(&read))
            .unwrap()
    );
    let lines = read_lines(&file);
    let diff = &lines[3]["message"];
    assert_eq!(
        diff["sections"],
        json!({ "cwd": null }),
        "the deleted section uses null"
    );
    assert_eq!(diff["toolsAdded"], json!([]));

    // A changed description re-adds the tool; a new tool and a removal are both
    // recorded against the declarations stored earlier.
    let read2 = declaration("read", "Read a file, v2");
    let added = [read2.clone(), bash.clone()];
    assert!(session.record_system_prompt(&second, &added).unwrap());
    let lines = read_lines(&file);
    let diff = &lines[4]["message"];
    assert_eq!(diff["toolsAdded"][0]["name"], "read");
    assert_eq!(diff["toolsAdded"][0]["description"], "Read a file, v2");
    assert_eq!(diff["toolsAdded"][1]["name"], "bash");
    assert_eq!(diff["toolsRemoved"], json!([]));

    assert!(
        session
            .record_system_prompt(&second, std::slice::from_ref(&read2))
            .unwrap()
    );
    let lines = read_lines(&file);
    assert_eq!(
        lines[5]["message"]["toolsRemoved"],
        json!([{ "name": "bash" }])
    );

    // The effective state is restored from the file, so a reopened session with
    // the same prompt writes nothing.
    drop(session);
    let reopened = reopen(&file, &root.path().join("cwd"));
    let expected: std::collections::BTreeMap<String, String> = sections(&[
        ("preamble", "You are picro."),
        ("tools", "<tools>\n(none)\n</tools>"),
    ])
    .into_iter()
    .collect();
    assert_eq!(reopened.system_sections(), &expected);
    assert_eq!(reopened.tools().len(), 1);
    assert!(reopened.tools().contains_key("read"));
}

#[test]
fn usage_entries_match_the_pi_shape_and_add_up() {
    let root = temp();
    let mut session = open_with_message(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();
    let cost = Cost {
        input: 3.0,
        output: 15.0,
        ..Cost::default()
    };

    let first = Usage {
        input: 10,
        output: 2,
        cache_read: 1,
        cache_write: 0,
        total_tokens: 13,
    };
    session
        .append_usage(
            "cache_warm",
            "faux",
            "faux-1",
            &first,
            &cost,
            Some("warm up"),
        )
        .unwrap();
    let second = Usage {
        input: 5,
        output: 7,
        cache_read: 0,
        cache_write: 3,
        total_tokens: 15,
    };
    session
        .append_usage("cache_warm", "faux", "faux-1", &second, &cost, None)
        .unwrap();

    let lines = read_lines(&file);
    assert_eq!(
        lines[2],
        json!({
            "type": "usage",
            "id": lines[2]["id"],
            // The usage entry follows the user message the flush wrote first.
            "parentId": lines[1]["id"],
            "timestamp": lines[2]["timestamp"],
            "kind": "cache_warm",
            "provider": "faux",
            "model": "faux-1",
            "usage": {
                "input": 10,
                "output": 2,
                "cacheRead": 1,
                "cacheWrite": 0,
                "totalTokens": 13,
                "cost": {
                    "input": 0.000_03,
                    "output": 0.000_03,
                    "cacheRead": 0.0,
                    "cacheWrite": 0.0,
                    "total": 0.000_06
                }
            },
            "note": "warm up"
        })
    );
    // Each entry is incremental and the note is optional.
    assert_eq!(lines[3]["usage"]["input"], 5);
    assert!(lines[3].get("note").is_none());
    assert_eq!(session.usage().input, 15);
    assert_eq!(session.usage().total_tokens, 28);

    drop(session);
    let reopened = reopen(&file, &root.path().join("cwd"));
    assert_eq!(reopened.usage().input, 15);
    assert_eq!(reopened.usage().output, 9);
    assert_eq!(reopened.usage().total_tokens, 28);
}

#[test]
fn usage_totals_sum_assistant_messages_and_usage_entries() {
    let root = temp();
    let (mut session, _) = open_session(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();

    let usage = Usage {
        input: 10,
        output: 2,
        cache_read: 1,
        cache_write: 0,
        total_tokens: 13,
    };
    session
        .append_assistant(&AssistantRecord {
            api: "openai-completions",
            provider: "faux",
            model: "faux-1",
            thinking_level: None,
            text: "answer",
            thinking: "",
            tool_calls: &[],
            usage: &usage,
            cost: &Cost::default(),
            stop_reason: StopReason::Stop.as_str(),
            response_model: None,
            error_message: None,
        })
        .unwrap();
    let extra = Usage {
        input: 5,
        output: 0,
        cache_read: 0,
        cache_write: 0,
        total_tokens: 5,
    };
    session
        .append_usage(
            "cache_warm",
            "faux",
            "faux-1",
            &extra,
            &Cost::default(),
            None,
        )
        .unwrap();

    // The assistant message contributes directly; there is no cumulative entry.
    assert_eq!(session.usage().input, 15);
    let lines = read_lines(&file);
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1]["message"]["role"], "assistant");
    assert_eq!(lines[1]["message"]["usage"]["input"], 10);
    assert_eq!(lines[2]["type"], "usage");
    assert_eq!(lines[2]["usage"]["input"], 5);

    drop(session);
    let reopened = reopen(&file, &root.path().join("cwd"));
    assert_eq!(reopened.usage().input, 15);
    assert_eq!(reopened.usage().total_tokens, 18);
}

#[test]
fn history_is_restored_from_the_linear_parent_chain() {
    let root = temp();
    let (mut session, _) = open_session(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();

    session.append_user("hi").unwrap();
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "bash".to_string(),
        arguments: json!({ "command": "echo ok" }),
    };
    let record = AssistantRecord {
        api: "openai-completions",
        provider: "faux",
        model: "faux-1",
        thinking_level: None,
        text: "thinking out loud",
        thinking: "internal",
        tool_calls: std::slice::from_ref(&call),
        usage: &Usage::default(),
        cost: &Cost::default(),
        stop_reason: "toolUse",
        response_model: None,
        error_message: None,
    };
    session.append_assistant(&record).unwrap();
    session
        .append_tool_result(&call, "ok", false, None)
        .unwrap();
    session.append_user("thanks").unwrap();
    drop(session);

    let reopened = reopen(&file, &root.path().join("cwd"));

    assert_eq!(
        reopened.history(),
        [
            Message::User {
                content: "hi".to_string()
            },
            Message::Assistant {
                content: Some("thinking out loud".to_string()),
                tool_calls: vec![call],
            },
            Message::ToolResult {
                tool_call_id: "call-1".to_string(),
                name: "bash".to_string(),
                content: "ok".to_string(),
                is_error: false,
            },
            Message::User {
                content: "thanks".to_string()
            },
        ]
    );
}

#[test]
fn an_empty_error_assistant_is_skipped_on_restore() {
    let root = temp();
    let (mut session, _) = open_session(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();

    session.append_user("hi").unwrap();
    session
        .append_assistant(&AssistantRecord {
            api: "openai-completions",
            provider: "faux",
            model: "faux-1",
            thinking_level: None,
            text: "",
            thinking: "",
            tool_calls: &[],
            usage: &Usage::default(),
            cost: &Cost::default(),
            stop_reason: StopReason::Error.as_str(),
            response_model: None,
            error_message: Some("provider failed before the first token"),
        })
        .unwrap();
    session.append_user("again").unwrap();
    drop(session);

    let mut diagnostics = Diagnostics::new();
    let reopened = reopen_with(&file, root.path(), &mut diagnostics);
    assert_eq!(
        reopened.history(),
        [
            Message::User {
                content: "hi".to_string()
            },
            Message::User {
                content: "again".to_string()
            },
        ]
    );
    assert_eq!(
        diagnostics.messages(),
        ["ignoring an empty assistant session message"]
    );

    // Persisting after the repair keeps the usable history.
    let mut reopened = reopened;
    reopened.append_user("third").unwrap();
    drop(reopened);
    let reopened = reopen(&file, root.path());
    assert_eq!(reopened.history().len(), 3);
}

#[test]
fn missing_tool_results_are_synthesized_before_the_next_message() {
    let root = temp();
    let (mut session, _) = open_session(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();

    session.append_user("run both").unwrap();
    let first = ToolCall {
        id: "call-a".to_string(),
        name: "bash".to_string(),
        arguments: json!({ "command": "echo a" }),
    };
    let second = ToolCall {
        id: "call-b".to_string(),
        name: "read".to_string(),
        arguments: json!({ "path": "b.txt" }),
    };
    session
        .append_assistant(&AssistantRecord {
            api: "openai-completions",
            provider: "faux",
            model: "faux-1",
            thinking_level: None,
            text: "running",
            thinking: "",
            tool_calls: &[first.clone(), second.clone()],
            usage: &Usage::default(),
            cost: &Cost::default(),
            stop_reason: StopReason::ToolUse.as_str(),
            response_model: None,
            error_message: None,
        })
        .unwrap();
    // Only the first call finished before the process was interrupted.
    session
        .append_tool_result(&first, "a done", false, None)
        .unwrap();
    session.append_user("continue").unwrap();
    drop(session);

    let reopened = reopen(&file, root.path());
    assert_eq!(
        reopened.history(),
        [
            Message::User {
                content: "run both".to_string()
            },
            Message::Assistant {
                content: Some("running".to_string()),
                tool_calls: vec![first, second],
            },
            Message::ToolResult {
                tool_call_id: "call-a".to_string(),
                name: "bash".to_string(),
                content: "a done".to_string(),
                is_error: false,
            },
            Message::ToolResult {
                tool_call_id: "call-b".to_string(),
                name: "read".to_string(),
                content: MISSING_TOOL_RESULT.to_string(),
                is_error: true,
            },
            Message::User {
                content: "continue".to_string()
            },
        ]
    );

    // A second open and append keeps the repaired history stable.
    let mut reopened = reopened;
    reopened.append_user("later").unwrap();
    drop(reopened);
    let reopened = reopen(&file, root.path());
    assert_eq!(reopened.history().len(), 6);
}

#[test]
fn pending_assistants_are_skipped_and_unknown_types_warn_once() {
    let root = temp();
    let session = open_with_message(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();
    let id = session.id().to_string();
    drop(session);

    append_raw(
        &file,
        "{\"type\":\"message\",\"id\":\"aaaaaaaa\",\"parentId\":null,\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1}}\n",
    );
    append_raw(
        &file,
        "{\"type\":\"message\",\"id\":\"bbbbbbbb\",\"parentId\":\"aaaaaaaa\",\"timestamp\":\"2026-01-01T00:00:00.000Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"partial\"}],\"stopReason\":\"pending\",\"timestamp\":2}}\n",
    );
    append_raw(
        &file,
        "{\"type\":\"mystery\",\"id\":\"cccccccc\",\"parentId\":\"bbbbbbbb\",\"timestamp\":\"2026-01-01T00:00:00.000Z\"}\n",
    );

    let mut diagnostics = Diagnostics::new();
    let reopened = reopen_with(&file, root.path(), &mut diagnostics);
    assert_eq!(reopened.id(), id);
    assert_eq!(
        reopened.history(),
        [Message::User {
            content: "hi".to_string()
        }]
    );
    assert_eq!(
        diagnostics.messages(),
        ["unknown session entry type 'mystery' is ignored"]
    );

    // A second read does not repeat the warning within the same diagnostics sink.
    drop(reopened);
    reopen_with(&file, root.path(), &mut diagnostics);
    assert_eq!(diagnostics.messages().len(), 1);
}

#[test]
fn a_truncated_last_line_is_tolerated_and_terminated_before_appending() {
    let root = temp();
    let (mut session, _) = open_session(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();
    session.append_user("one").unwrap();
    drop(session);

    append_raw(&file, "{\"type\":\"message\",\"id\":\"trunc");

    let mut diagnostics = Diagnostics::new();
    let mut reopened = reopen_with(&file, root.path(), &mut diagnostics);
    assert_eq!(reopened.history().len(), 1);
    reopened.append_user("two").unwrap();
    drop(reopened);

    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("{\"type\":\"message\",\"id\":\"trunc\n"));
    let valid = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["type"] == "message")
        .count();
    // The first and the newly appended user message parse; the truncated line
    // stays unreadable and untouched.
    assert_eq!(valid, 2);
}

#[test]
fn an_empty_file_gets_a_header_and_a_foreign_file_is_not_overwritten() {
    let root = temp();
    let empty = root.path().join("empty.jsonl");
    std::fs::write(&empty, "").unwrap();
    let session =
        Session::open_file(&empty, root.path(), Some("my-id"), &mut Diagnostics::new()).unwrap();
    assert_eq!(session.id(), "my-id");
    let lines = read_lines(&empty);
    assert_eq!(lines[0]["type"], "session");
    assert_eq!(lines[0]["id"], "my-id");

    let foreign = root.path().join("foreign.jsonl");
    let contents = "not a session\n";
    std::fs::write(&foreign, contents).unwrap();
    let err = Session::open_file(&foreign, root.path(), None, &mut Diagnostics::new()).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("not a valid pi session"));
    assert_eq!(std::fs::read_to_string(&foreign).unwrap(), contents);
}

#[test]
fn an_in_memory_session_writes_nothing() {
    let root = temp();
    let options = OpenOptions {
        no_session: true,
        session_id: Some("mem-1"),
        ..open_options_session(root.path())
    };
    let (mut session, _) = open_session(&options);
    assert_eq!(session.id(), "mem-1");
    assert!(session.file().is_none());
    assert!(!session.is_persisted());
    session.append_user("hello").unwrap();
    assert_eq!(session.entries().len(), 1);
    assert!(!root.path().join("sessions").exists());
}

#[test]
fn continue_picks_the_most_recent_matching_session_without_sleeping() {
    let root = temp();
    let dir = root.path().join("sessions");
    let cwd = root.path().join("cwd");
    let other_cwd = root.path().join("other");

    let older = create_with_message(&dir, &cwd, "older-1");
    let older_file = older.file().unwrap().to_path_buf();
    drop(older);
    let newer = create_with_message(&dir, &cwd, "newer-1");
    let newer_file = newer.file().unwrap().to_path_buf();
    drop(newer);
    let unrelated = create_with_message(&dir, &other_cwd, "other-1");
    let unrelated_file = unrelated.file().unwrap().to_path_buf();
    drop(unrelated);

    set_mtime(&older_file, 1_000);
    set_mtime(&newer_file, 2_000);
    // The unrelated cwd is newest, but there is no fallback to it.
    set_mtime(&unrelated_file, 3_000);

    let mut options = open_options_session(root.path());
    options.continue_session = true;
    let (session, _) = open_session(&options);
    assert_eq!(session.file(), Some(newer_file.as_path()));
    assert_eq!(session.id(), "newer-1");

    // With no matching cwd, --continue reports that nothing can be continued.
    drop(session);
    let err = {
        let mut options = open_options_session(root.path());
        options.cwd = root.path().join("elsewhere");
        options.continue_session = true;
        open(&options, &mut Diagnostics::new()).unwrap_err()
    };
    assert!(err.to_string().contains("no session to continue"));
}

#[test]
fn continue_uses_the_file_name_to_break_mtime_ties() {
    let root = temp();
    let dir = root.path().join("sessions");
    let cwd = root.path().join("cwd");

    let first = create_with_message(&dir, &cwd, "tie-a");
    let first_file = first.file().unwrap().to_path_buf();
    drop(first);
    let second = create_with_message(&dir, &cwd, "tie-b");
    let second_file = second.file().unwrap().to_path_buf();
    drop(second);

    set_mtime(&first_file, 1_000);
    set_mtime(&second_file, 1_000);

    let expected = [&first_file, &second_file]
        .into_iter()
        .min_by_key(|path| path.file_name().map(|name| name.to_os_string()))
        .unwrap()
        .clone();

    let mut options = open_options_session(root.path());
    options.continue_session = true;
    let (session, _) = open_session(&options);
    assert_eq!(session.file(), Some(expected.as_path()));
}

/// Set a file's mtime without touching its contents.
fn set_mtime(path: &Path, seconds: u64) {
    use std::fs::FileTimes;

    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("open session file");
    file.set_times(
        FileTimes::new().set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds),
        ),
    )
    .expect("set mtime");
}

#[test]
fn continue_reports_when_there_is_no_session() {
    let root = temp();
    let mut options = open_options_session(root.path());
    options.continue_session = true;
    let err = open(&options, &mut Diagnostics::new()).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("no session to continue"));
}

#[test]
fn session_looks_up_ids_by_path_full_prefix_and_reports_ambiguity() {
    let root = temp();
    let dir = root.path().join("sessions");
    let cwd = root.path().join("cwd");

    let created = create_with_message(&dir, &cwd, "abc-111");
    let created_file = created.file().unwrap().to_path_buf();
    drop(created);

    // Full ID.
    let mut options = open_options_session(root.path());
    options.session = Some("abc-111");
    let (session, _) = open_session(&options);
    assert_eq!(session.file(), Some(created_file.as_path()));
    drop(session);

    // Prefix ID.
    let mut options = open_options_session(root.path());
    options.session = Some("abc");
    let (session, _) = open_session(&options);
    assert_eq!(session.file(), Some(created_file.as_path()));
    drop(session);

    // Ambiguous prefix.
    let second = create_with_message(&dir, &cwd, "abc-222");
    drop(second);
    let err = open(&options, &mut Diagnostics::new()).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("ambiguous"));
    assert!(err.to_string().contains("abc-111"));
    assert!(err.to_string().contains("abc-222"));

    // A prefix that matches nothing creates a session with that ID.
    let mut options = open_options_session(root.path());
    options.session = Some("zzz");
    let (mut session, _) = open_session(&options);
    assert_eq!(session.id(), "zzz");
    // The file is created by the first message, not by naming the session.
    session.append_user("hello").unwrap();
    assert!(session.file().unwrap().exists());
}

#[test]
fn session_paths_create_a_new_file_and_resolve_against_the_cwd() {
    let root = temp();
    let mut options = open_options_session(root.path());
    let path = root.path().join("custom").join("s.jsonl");
    options.session = Some(path.to_str().unwrap());

    // The path is remembered; the file appears at the first message.
    let (mut session, _) = open_session(&options);
    assert_eq!(session.file(), Some(path.as_path()));
    assert!(!path.exists(), "no file for a session with no conversation");
    session.append_user("hello").unwrap();
    assert!(path.exists());
    assert_eq!(read_lines(&path)[0]["type"], "session");
    assert_eq!(read_lines(&path)[0]["id"], session.id());

    // A relative path resolves against the cwd.
    let mut options = open_options_session(root.path());
    options.session = Some("custom/s.jsonl");
    let expected = root.path().join("cwd").join("custom").join("s.jsonl");
    let (created, _) = open_session(&options);
    assert_eq!(created.file(), Some(expected.as_path()));
    assert!(created.history().is_empty());
}

#[test]
fn session_id_opens_an_existing_file_or_creates_one() {
    let root = temp();
    let mut options = open_options_session(root.path());
    options.session_id = Some("fixed-1");
    let (mut session, _) = open_session(&options);
    let file = session.file().unwrap().to_path_buf();
    session.append_user("hello").unwrap();
    drop(session);

    let (reopened, _) = open_session(&options);
    assert_eq!(reopened.file(), Some(file.as_path()));
    assert_eq!(reopened.id(), "fixed-1");

    options.session_id = Some("bad id");
    let err = open(&options, &mut Diagnostics::new()).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("invalid session id"));
}

#[test]
fn the_name_flag_writes_a_session_info_entry() {
    let root = temp();
    let mut session = open_with_message(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();
    session.append_session_info("named\nsession").unwrap();
    drop(session);

    let lines = read_lines(&file);
    assert_eq!(lines[2]["type"], "session_info");
    assert_eq!(lines[2]["name"], "named session");
}

#[test]
fn a_new_session_writes_nothing_until_its_first_message() {
    let root = temp();
    let options = open_options_session(root.path());
    let (mut session, _) = open_session(&options);
    let file = session.file().expect("a path").to_path_buf();

    // Setup entries alone (system prompt, model, thinking, name) stay in memory.
    session
        .record_system_prompt(&sections(&[("preamble", "hi")]), &[])
        .unwrap();
    session.append_model_change("faux", "faux-2").unwrap();
    session.append_thinking_level_change("low").unwrap();
    session.append_session_info("draft").unwrap();
    drop(session);
    assert!(!file.exists(), "no conversation, no file");

    // The same file is still free for the next run: nothing was created, so
    // `--continue` sees no session and the id is not on disk.
    let mut options = open_options_session(root.path());
    options.continue_session = true;
    assert!(open(&options, &mut Diagnostics::new()).is_err());

    // With a message, the setup entries are flushed ahead of it.
    let mut session = open_with_message(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();
    session.append_session_info("named").unwrap();
    drop(session);
    let lines = read_lines(&file);
    assert_eq!(lines[0]["type"], "session");
    assert_eq!(lines[1]["message"]["role"], "user");
    assert_eq!(lines[2]["type"], "session_info");
}

#[test]
fn a_tool_result_alone_does_not_create_the_file() {
    // pi's rule names user and assistant only: a tool result is never the
    // first thing a session legitimately holds, and flushing on it would let a
    // stray record create a file with no conversation in it.
    let root = temp();
    let options = open_options_session(root.path());
    let (mut session, _) = open_session(&options);
    assert!(!session.is_persisted());
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: json!({}),
    };
    session
        .append_tool_result(&call, "out", false, None)
        .unwrap();
    assert!(!session.is_persisted());
}

#[test]
fn the_session_directory_precedence_is_cli_then_env_then_settings() {
    let root = temp();
    let cwd = root.path().join("cwd");
    let agent = root.path().join("agent");

    let mut options = OpenOptions::new(&cwd, &agent);
    options.settings_session_dir = Some(root.path().join("settings"));
    options.env_session_dir = Some(root.path().join("env"));
    options.cli_session_dir = Some(root.path().join("cli"));
    let (session, _) = open_session(&options);
    assert!(session.file().unwrap().starts_with(root.path().join("cli")));
    drop(session);

    options.cli_session_dir = None;
    let (session, _) = open_session(&options);
    assert!(session.file().unwrap().starts_with(root.path().join("env")));
    drop(session);

    options.env_session_dir = None;
    let (session, _) = open_session(&options);
    assert!(
        session
            .file()
            .unwrap()
            .starts_with(root.path().join("settings"))
    );
    drop(session);

    options.settings_session_dir = None;
    let (session, _) = open_session(&options);
    assert!(
        session
            .file()
            .unwrap()
            .starts_with(agent.join("sessions").join(encode_session_cwd(&cwd)))
    );
}

#[test]
fn the_default_session_directory_encodes_the_cwd() {
    let root = temp();
    let cwd = PathBuf::from("/home/u/proj");
    let options = OpenOptions::new(&cwd, root.path());
    let (session, _) = open_session(&options);

    assert_eq!(
        session.file().unwrap(),
        root.path()
            .join("sessions")
            .join("--home-u-proj--")
            .join(session.file().unwrap().file_name().unwrap())
    );
}

#[test]
fn a_second_session_on_the_same_file_fails() {
    let root = temp();
    // The first session must have written its file: an unflushed session holds
    // no lock yet, so there would be nothing for the second to fail on.
    let first = open_with_message(&open_options_session(root.path()));
    let file = first.file().unwrap().to_path_buf();

    let mut options = open_options_session(root.path());
    let path = file.to_str().unwrap();
    options.session = Some(path);
    let err = open(&options, &mut Diagnostics::new()).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("in use by another process"));
    drop(first);
}

#[test]
fn session_file_paths_are_absolute_even_with_relative_directories() {
    let root = temp();
    let cwd = root.path().join("cwd");
    let mut options = OpenOptions::new(&cwd, "relative-agent");
    options.cli_session_dir = Some(PathBuf::from("sessions"));
    let (session, _) = open_session(&options);

    let file = session.file().expect("persisted session");
    assert!(file.is_absolute());
    assert_eq!(
        file,
        cwd.join("sessions")
            .join(file.file_name().expect("file name"))
    );
}

#[test]
fn tool_result_details_are_persisted_for_the_ui() {
    let root = temp();
    let mut session = open_with_message(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();
    let call = ToolCall {
        id: "call-details".to_string(),
        name: "edit".to_string(),
        arguments: json!({ "path": "a.txt", "edits": [] }),
    };
    session
        .append_tool_result(
            &call,
            "Successfully replaced 1 block(s) in a.txt.",
            false,
            Some(json!({ "patch": "--- a\n+++ b\n@@ -1 +1 @@\n-a\n+b", "firstChangedLine": 1 })),
        )
        .unwrap();
    drop(session);

    let lines = read_lines(&file);
    assert_eq!(lines[2]["message"]["role"], "toolResult");
    assert_eq!(lines[2]["message"]["details"]["firstChangedLine"], 1);
    assert!(
        lines[2]["message"]["details"]["patch"]
            .as_str()
            .unwrap()
            .contains("@@")
    );
}

// ---------------------------------------------------------------------------
// Context projection (compaction, branch summaries, context edits)
// ---------------------------------------------------------------------------

/// Build session entries from JSON objects, as stored in a session file.
fn json_entries(values: Value) -> Vec<Entry> {
    values
        .as_array()
        .expect("entry array")
        .iter()
        .map(|value| serde_json::from_value(value.clone()).expect("entry"))
        .collect()
}

fn project_json(values: Value) -> (Vec<Message>, Diagnostics) {
    let entries = json_entries(values);
    let chain = entries.iter().collect::<Vec<_>>();
    let mut diagnostics = Diagnostics::new();
    let history = project(&chain, &mut diagnostics);
    (history, diagnostics)
}

fn message_entry(id: &str, parent: Option<&str>, message: Value) -> Value {
    json!({
        "type": "message",
        "id": id,
        "parentId": parent,
        "timestamp": "2026-01-01T00:00:00.000Z",
        "message": message,
    })
}

fn user_entry(id: &str, parent: Option<&str>, content: &str) -> Value {
    message_entry(
        id,
        parent,
        json!({ "role": "user", "content": content, "timestamp": 1 }),
    )
}

fn assistant_entry(id: &str, parent: Option<&str>, content: Value, stop_reason: &str) -> Value {
    message_entry(
        id,
        parent,
        json!({
            "role": "assistant",
            "content": content,
            "api": "openai-completions",
            "provider": "openai",
            "model": "gpt-5.1",
            "usage": {},
            "stopReason": stop_reason,
            "timestamp": 1,
        }),
    )
}

fn tool_calls(id: &str, parent: Option<&str>, calls: Value) -> Value {
    assistant_entry(id, parent, calls, "toolUse")
}

fn tool_result_entry(
    id: &str,
    parent: Option<&str>,
    call_id: &str,
    content: &str,
    is_error: bool,
) -> Value {
    message_entry(
        id,
        parent,
        json!({
            "role": "toolResult",
            "toolCallId": call_id,
            "toolName": "bash",
            "content": [{ "type": "text", "text": content }],
            "isError": is_error,
            "timestamp": 1,
        }),
    )
}

fn compaction_entry(
    id: &str,
    parent: Option<&str>,
    summary: &str,
    first_kept: &str,
    system_message: Option<Value>,
) -> Value {
    let mut entry = json!({
        "type": "compaction",
        "id": id,
        "parentId": parent,
        "timestamp": "2026-01-01T00:00:00.000Z",
        "summary": summary,
        "firstKeptEntryId": first_kept,
        "tokensBefore": 1000,
    });
    if let Some(system_message) = system_message {
        entry["systemMessage"] = system_message;
    }
    entry
}

fn edit_entry(id: &str, parent: Option<&str>, target: &str, replacement: Value) -> Value {
    json!({
        "type": "context_edit",
        "id": id,
        "parentId": parent,
        "timestamp": "2026-01-01T00:00:00.000Z",
        "targetId": target,
        "replacement": replacement,
    })
}

fn compaction_summary(summary: &str) -> Message {
    Message::User {
        content: format!("{COMPACTION_SUMMARY_PREFIX}{summary}{COMPACTION_SUMMARY_SUFFIX}"),
    }
}

fn branch_summary_message(summary: &str) -> Message {
    Message::User {
        content: format!("{BRANCH_SUMMARY_PREFIX}{summary}{BRANCH_SUMMARY_SUFFIX}"),
    }
}

fn assistant_text(text: &str) -> Message {
    Message::Assistant {
        content: Some(text.to_string()),
        tool_calls: Vec::new(),
    }
}

fn user_message(content: &str) -> Message {
    Message::User {
        content: content.to_string(),
    }
}

#[test]
fn compaction_keeps_entries_from_the_first_kept_id_onward() {
    let (history, diagnostics) = project_json(json!([
        user_entry("u1", None, "one"),
        assistant_entry(
            "a1",
            Some("u1"),
            json!([{ "type": "text", "text": "reply one" }]),
            "stop"
        ),
        user_entry("u2", Some("a1"), "two"),
        assistant_entry(
            "a2",
            Some("u2"),
            json!([{ "type": "text", "text": "reply two" }]),
            "stop"
        ),
        compaction_entry("c1", Some("a2"), "the summary", "u2", None),
        user_entry("u3", Some("c1"), "three"),
    ]));

    assert_eq!(
        history,
        [
            compaction_summary("the summary"),
            user_message("two"),
            assistant_text("reply two"),
            user_message("three"),
        ]
    );
    assert!(diagnostics.is_empty());
}

#[test]
fn the_latest_compaction_on_the_branch_wins() {
    let (history, _) = project_json(json!([
        user_entry("u1", None, "first question"),
        assistant_entry(
            "a1",
            Some("u1"),
            json!([{ "type": "text", "text": "first answer" }]),
            "stop"
        ),
        compaction_entry(
            "c1",
            Some("a1"),
            "summary one",
            "a1",
            Some(json!({ "role": "system", "content": "checkpoint one" })),
        ),
        user_entry("u2", Some("c1"), "second question"),
        assistant_entry(
            "a2",
            Some("u2"),
            json!([{ "type": "text", "text": "second answer" }]),
            "stop"
        ),
        // The newer compaction keeps the older compaction entry inside its range.
        compaction_entry(
            "c2",
            Some("a2"),
            "summary two",
            "c1",
            Some(json!({ "role": "system", "content": "checkpoint two" })),
        ),
        user_entry("u3", Some("c2"), "third question"),
    ]));

    assert_eq!(
        history,
        [
            Message::System {
                content: "checkpoint two".to_string()
            },
            compaction_summary("summary two"),
            user_message("second question"),
            assistant_text("second answer"),
            user_message("third question"),
        ]
    );
    assert!(
        !history
            .iter()
            .any(|message| format!("{message:?}").contains("summary one")),
        "the older compaction summary must disappear"
    );
    assert!(
        !history
            .iter()
            .any(|message| format!("{message:?}").contains("checkpoint one")),
        "an older compaction retained in the kept range contributes nothing"
    );
}

#[test]
fn a_compaction_system_message_accepts_text_blocks() {
    let (history, _) = project_json(json!([
        user_entry("u1", None, "hi"),
        compaction_entry(
            "c1",
            Some("u1"),
            "summary",
            "u1",
            Some(json!({
                "role": "system",
                "content": [{ "type": "text", "text": "part one. " }, { "type": "text", "text": "part two." }],
            })),
        ),
    ]));

    assert_eq!(
        history,
        [
            Message::System {
                content: "part one. part two.".to_string()
            },
            compaction_summary("summary"),
            user_message("hi"),
        ]
    );
}

#[test]
fn system_messages_before_the_first_kept_entry_are_excluded() {
    let (history, _) = project_json(json!([
        message_entry(
            "s1",
            None,
            json!({ "role": "system", "content": "", "sections": { "preamble": "p" } }),
        ),
        user_entry("u1", Some("s1"), "old"),
        user_entry("u2", Some("u1"), "kept"),
        compaction_entry(
            "c1",
            Some("u2"),
            "summary",
            "u2",
            Some(json!({ "role": "system", "content": "snapshot" })),
        ),
    ]));

    // The old system message is not part of the model context anyway; the
    // compaction's checkpoint replaces it.
    assert_eq!(
        history,
        [
            Message::System {
                content: "snapshot".to_string()
            },
            compaction_summary("summary"),
            user_message("kept"),
        ]
    );
}

#[test]
fn branch_summaries_and_custom_messages_become_user_messages() {
    let (history, diagnostics) = project_json(json!([
        user_entry("u1", None, "hello"),
        {
            "type": "branch_summary",
            "id": "b1",
            "parentId": "u1",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "fromId": "gone",
            "summary": "the other branch broke imports",
        },
        {
            "type": "custom_message",
            "id": "m1",
            "parentId": "b1",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "customType": "reminder",
            "content": "remember the docs",
            "display": true,
        },
        {
            "type": "custom_message",
            "id": "m2",
            "parentId": "m1",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "customType": "reminder",
            "content": [{ "type": "text", "text": "and the tests" }],
            "display": false,
        },
        // A branch summary without text contributes nothing.
        {
            "type": "branch_summary",
            "id": "b2",
            "parentId": "m2",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "fromId": "gone",
            "summary": "",
        },
    ]));

    assert_eq!(
        history,
        [
            user_message("hello"),
            branch_summary_message("the other branch broke imports"),
            user_message("remember the docs"),
            user_message("and the tests"),
        ]
    );
    assert!(diagnostics.is_empty());
}

#[test]
fn context_edits_omit_and_replace_only_model_context() {
    let entries = json_entries(json!([
        user_entry("u1", None, "original question"),
        tool_calls(
            "a1",
            Some("u1"),
            json!([
                { "type": "text", "text": "calling bash" },
                { "type": "toolCall", "id": "call_1", "name": "bash", "arguments": { "command": "false" } },
            ]),
        ),
        tool_result_entry("t1", Some("a1"), "call_1", "old output", true),
        edit_entry("e1", Some("t1"), "u1", Value::Null),
        edit_entry("e2", Some("e1"), "t1", json!({ "content": "new output" })),
        edit_entry(
            "e3",
            Some("e2"),
            "t1",
            json!({ "content": [{ "type": "text", "text": "latest output" }] }),
        ),
        user_entry("u2", Some("e3"), "follow-up"),
    ]));
    let chain = entries.iter().collect::<Vec<_>>();
    let mut diagnostics = Diagnostics::new();
    let history = project(&chain, &mut diagnostics);

    assert_eq!(
        history,
        [
            Message::Assistant {
                content: Some("calling bash".to_string()),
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
            user_message("follow-up"),
        ]
    );

    // The edit changed only the projection; the stored entries are untouched.
    assert_eq!(entries.len(), 7);
    assert_eq!(
        entries[2].message(),
        Some(SessionMessage::tool_result(
            "call_1",
            "bash",
            "old output",
            true,
            None,
            1
        ))
    );
    assert_eq!(
        entries[0].message(),
        Some(SessionMessage::user("original question", 1))
    );
}

#[test]
fn edits_cannot_touch_summaries_or_entries_outside_the_context() {
    let (history, _) = project_json(json!([
        user_entry("u1", None, "summarized away"),
        user_entry("u2", Some("u1"), "kept"),
        compaction_entry("c1", Some("u2"), "the summary", "u2", None),
        edit_entry("e1", Some("c1"), "u1", Value::Null),
        edit_entry(
            "e2",
            Some("e1"),
            "c1",
            json!({ "content": "rewritten checkpoint" }),
        ),
    ]));

    assert_eq!(
        history,
        [compaction_summary("the summary"), user_message("kept"),]
    );
}

#[test]
fn replacing_assistant_content_drops_its_tool_calls() {
    // pi replaces only `content`; an assistant's tool calls live inside it, so a
    // string replacement leaves a plain text message.
    let (history, _) = project_json(json!([
        user_entry("u1", None, "go"),
        tool_calls(
            "a1",
            Some("u1"),
            json!([
                { "type": "text", "text": "calling bash" },
                { "type": "toolCall", "id": "call_1", "name": "bash", "arguments": { "command": "true" } },
            ]),
        ),
        edit_entry(
            "e1",
            Some("a1"),
            "a1",
            json!({ "content": "edited without the call" }),
        ),
        tool_result_entry("t1", Some("e1"), "call_1", "ok", false),
    ]));

    assert_eq!(
        history,
        [
            user_message("go"),
            assistant_text("edited without the call"),
            Message::ToolResult {
                tool_call_id: "call_1".to_string(),
                name: "bash".to_string(),
                content: "ok".to_string(),
                is_error: false,
            },
        ]
    );
}

#[test]
fn missing_tool_results_are_not_synthesized_for_omitted_calls() {
    let call = json!([
        { "type": "text", "text": "running both" },
        { "type": "toolCall", "id": "call_a", "name": "bash", "arguments": { "command": "a" } },
        { "type": "toolCall", "id": "call_b", "name": "read", "arguments": { "path": "b" } },
    ]);

    // Without an edit the interrupted assistant still gets its missing results.
    let (repaired, _) = project_json(json!([
        user_entry("u1", None, "run both"),
        tool_calls("a1", Some("u1"), call.clone()),
    ]));
    assert_eq!(repaired.len(), 4);
    assert_eq!(
        repaired[2],
        Message::ToolResult {
            tool_call_id: "call_a".to_string(),
            name: "bash".to_string(),
            content: MISSING_TOOL_RESULT.to_string(),
            is_error: true,
        }
    );
    assert_eq!(
        repaired[3],
        Message::ToolResult {
            tool_call_id: "call_b".to_string(),
            name: "read".to_string(),
            content: MISSING_TOOL_RESULT.to_string(),
            is_error: true,
        }
    );

    // An omitted assistant contributes no calls, so no results are invented.
    let (omitted, _) = project_json(json!([
        user_entry("u1", None, "run both"),
        tool_calls("a1", Some("u1"), call),
        edit_entry("e1", Some("a1"), "a1", Value::Null),
    ]));
    assert_eq!(omitted, [user_message("run both")]);
}

#[test]
fn pending_assistants_and_bookkeeping_entries_do_not_enter_context() {
    let stamp = "2026-01-01T00:00:00.000Z";
    let (history, diagnostics) = project_json(json!([
        {
            "type": "usage",
            "id": "x1",
            "parentId": null,
            "timestamp": stamp,
            "kind": "cache_warm",
            "provider": "openai",
            "model": "gpt-5.1",
            "usage": {},
        },
        {
            "type": "custom",
            "id": "x2",
            "parentId": "x1",
            "timestamp": stamp,
            "customType": "demo.state",
            "data": { "step": 1 },
        },
        {
            "type": "label",
            "id": "x3",
            "parentId": "x2",
            "timestamp": stamp,
            "targetId": "x1",
            "label": "start",
        },
        {
            "type": "model_change",
            "id": "x4",
            "parentId": "x3",
            "timestamp": stamp,
            "provider": "openai",
            "modelId": "gpt-5.2",
        },
        {
            "type": "thinking_level_change",
            "id": "x5",
            "parentId": "x4",
            "timestamp": stamp,
            "thinkingLevel": "high",
        },
        {
            "type": "session_info",
            "id": "x6",
            "parentId": "x5",
            "timestamp": stamp,
            "name": "demo",
        },
        assistant_entry("a1", Some("x6"), json!([{ "type": "text", "text": "partial" }]), "pending"),
        {
            "type": "custom_message",
            "id": "m1",
            "parentId": "a1",
            "timestamp": stamp,
            "customType": "reminder",
            "content": "remember the tests",
            "display": true,
        },
        user_entry("u1", Some("m1"), "final"),
    ]));

    assert_eq!(
        history,
        [user_message("remember the tests"), user_message("final")]
    );
    assert!(diagnostics.is_empty());
}

#[test]
fn unknown_context_entry_types_warn_once() {
    let stamp = "2026-01-01T00:00:00.000Z";
    let (history, diagnostics) = project_json(json!([
        user_entry("u1", None, "hi"),
        { "type": "mystery", "id": "z1", "parentId": "u1", "timestamp": stamp },
        { "type": "mystery", "id": "z2", "parentId": "z1", "timestamp": stamp },
    ]));

    assert_eq!(history, [user_message("hi")]);
    assert_eq!(
        diagnostics.messages(),
        ["unknown session entry type 'mystery' is ignored"]
    );
}
