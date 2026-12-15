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
    let (session, _) = open_session(&options);

    let file = session.file().expect("persisted session").to_path_buf();
    assert!(session.is_persisted());
    let name = file.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.ends_with(&format!("_{}.jsonl", session.id())));
    let timestamp = name.trim_end_matches(".jsonl");
    assert!(!timestamp.contains(':') && !timestamp.contains('.'));
    assert_eq!(name.matches('_').count(), 1);

    let lines = read_lines(&file);
    assert_eq!(lines.len(), 1);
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
    let (mut session, _) = open_session(&open_options_session(root.path()));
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
    assert_eq!(lines.len(), 2);
    let system = &lines[1];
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
    assert_eq!(read_lines(&file).len(), 2);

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
    let diff = &lines[2]["message"];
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
    let diff = &lines[3]["message"];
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
        lines[4]["message"]["toolsRemoved"],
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
    let (mut session, _) = open_session(&open_options_session(root.path()));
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
        lines[1],
        json!({
            "type": "usage",
            "id": lines[1]["id"],
            "parentId": null,
            "timestamp": lines[1]["timestamp"],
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
    assert_eq!(lines[2]["usage"]["input"], 5);
    assert!(lines[2].get("note").is_none());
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
    let (session, _) = open_session(&open_options_session(root.path()));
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

    let older = Session::create_in(&dir, &cwd, Some("older-1"), &mut Diagnostics::new()).unwrap();
    let older_file = older.file().unwrap().to_path_buf();
    drop(older);
    let newer = Session::create_in(&dir, &cwd, Some("newer-1"), &mut Diagnostics::new()).unwrap();
    let newer_file = newer.file().unwrap().to_path_buf();
    drop(newer);
    let unrelated =
        Session::create_in(&dir, &other_cwd, Some("other-1"), &mut Diagnostics::new()).unwrap();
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

    let first = Session::create_in(&dir, &cwd, Some("tie-a"), &mut Diagnostics::new()).unwrap();
    let first_file = first.file().unwrap().to_path_buf();
    drop(first);
    let second = Session::create_in(&dir, &cwd, Some("tie-b"), &mut Diagnostics::new()).unwrap();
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

    let created = Session::create_in(&dir, &cwd, Some("abc-111"), &mut Diagnostics::new()).unwrap();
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
    let second = Session::create_in(&dir, &cwd, Some("abc-222"), &mut Diagnostics::new()).unwrap();
    drop(second);
    let err = open(&options, &mut Diagnostics::new()).unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("ambiguous"));
    assert!(err.to_string().contains("abc-111"));
    assert!(err.to_string().contains("abc-222"));

    // A prefix that matches nothing creates a session with that ID.
    let mut options = open_options_session(root.path());
    options.session = Some("zzz");
    let (session, _) = open_session(&options);
    assert_eq!(session.id(), "zzz");
    assert!(session.file().unwrap().exists());
}

#[test]
fn session_paths_create_a_new_file_and_resolve_against_the_cwd() {
    let root = temp();
    let mut options = open_options_session(root.path());
    let path = root.path().join("custom").join("s.jsonl");
    options.session = Some(path.to_str().unwrap());

    let (session, _) = open_session(&options);
    assert_eq!(session.file(), Some(path.as_path()));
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
    let (session, _) = open_session(&options);
    let file = session.file().unwrap().to_path_buf();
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
    let (mut session, _) = open_session(&open_options_session(root.path()));
    let file = session.file().unwrap().to_path_buf();
    session.append_session_info("named\nsession").unwrap();
    drop(session);

    let lines = read_lines(&file);
    assert_eq!(lines[1]["type"], "session_info");
    assert_eq!(lines[1]["name"], "named session");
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
    let (first, _) = open_session(&open_options_session(root.path()));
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
    let (mut session, _) = open_session(&open_options_session(root.path()));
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
    assert_eq!(lines[1]["message"]["role"], "toolResult");
    assert_eq!(lines[1]["message"]["details"]["firstChangedLine"], 1);
    assert!(
        lines[1]["message"]["details"]["patch"]
            .as_str()
            .unwrap()
            .contains("@@")
    );
}
