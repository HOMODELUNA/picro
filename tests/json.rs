//! End-to-end JSON-mode tests driven by a faux provider.
//!
//! The provider seam is injected directly, so these tests never open a socket
//! or need an API key. Every assertion parses stdout with `serde_json`: the
//! stream must be strict JSONL with one LF-terminated record per event, the
//! session header first and `agent_settled` last.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Mutex;

use serde_json::{Value, json};
use tempfile::TempDir;

use picro::cli::Cli;
use picro::config::Diagnostics;
use picro::error::AppError;
use picro::modes::json;
use picro::provider::{ChatRequest, EventStream, Provider, StopReason, StreamEvent, Usage};

const MODELS: &str = r#"{
    "providers": {
        "faux": {
            "api": "openai-completions",
            "baseUrl": "http://127.0.0.1:1/v1",
            "apiKey": "test-key",
            "models": [
                { "id": "faux-1", "name": "Faux One", "reasoning": true }
            ]
        }
    }
}"#;

struct FauxProvider {
    scripts: Vec<Vec<StreamEvent>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl FauxProvider {
    /// One script reused for every request.
    fn new(events: Vec<StreamEvent>) -> Self {
        Self::scripted(vec![events])
    }

    /// One script per request; the last script repeats after it runs out.
    fn scripted(scripts: Vec<Vec<StreamEvent>>) -> Self {
        Self {
            scripts,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Provider for FauxProvider {
    fn stream<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> Pin<Box<dyn Future<Output = Result<EventStream, AppError>> + Send + 'a>> {
        let index = {
            let mut requests = self.requests.lock().unwrap();
            let index = requests.len();
            requests.push(request.clone());
            index
        };
        let events = self
            .scripts
            .get(index)
            .or_else(|| self.scripts.last())
            .cloned()
            .unwrap_or_default();
        Box::pin(async move { Ok(Box::pin(futures::stream::iter(events)) as EventStream) })
    }
}

fn agent_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("models.json"), MODELS).expect("write models.json");
    dir
}

/// CLI for tests that do not care about session persistence.
///
/// `--no-context-files` keeps the suite from picking up this repository's real
/// `AGENTS.md`.
fn cli(agent: &Path, extra: &[&str]) -> Cli {
    cli_args(agent, extra, true)
}

/// CLI for tests that exercise session persistence.
fn cli_with_session(agent: &Path, session_dir: &Path, extra: &[&str]) -> Cli {
    let mut args = vec![
        "--session-dir".to_string(),
        session_dir.display().to_string(),
    ];
    args.extend(extra.iter().map(|value| value.to_string()));
    let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    cli_args(agent, &refs, false)
}

fn cli_args(agent: &Path, extra: &[&str], no_session: bool) -> Cli {
    let mut args = vec![
        "picro".to_string(),
        "--mode".to_string(),
        "json".to_string(),
        "--agent-dir".to_string(),
        agent.display().to_string(),
        "--model".to_string(),
        "faux-1".to_string(),
        "--no-context-files".to_string(),
    ];
    if no_session {
        args.push("--no-session".to_string());
    }
    args.extend(extra.iter().map(|value| value.to_string()));
    Cli::try_parse_normalized_from(args).expect("arguments should parse")
}

fn run(cli: &Cli, provider: &FauxProvider) -> (Result<i32, AppError>, Vec<Value>, String) {
    let mut diagnostics = Diagnostics::new();
    let mut out = Vec::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let result = runtime.block_on(json::run(cli, None, provider, &mut diagnostics, &mut out));
    let stdout = String::from_utf8(out).expect("utf-8 output");
    let events = parse_events(&stdout);
    (result, events, stdout)
}

/// Parse stdout as strict JSONL.
///
/// Every record must be one JSON object on its own line, terminated by LF, and
/// judged only by LF (no `readline` separators). Any diagnostic on stdout would
/// fail to parse, so this doubles as the "stdout is only JSONL" check.
fn parse_events(stdout: &str) -> Vec<Value> {
    let body = stdout
        .strip_suffix('\n')
        .unwrap_or_else(|| panic!("stdout must end with LF: {stdout:?}"));
    assert!(!body.is_empty(), "stdout must contain at least the header");
    assert!(
        !body.contains('\r'),
        "records are LF-terminated: {stdout:?}"
    );

    body.split('\n')
        .map(|line| {
            assert!(!line.is_empty(), "blank line in JSONL stream: {stdout:?}");
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|err| panic!("line {line:?} is not JSON: {err}"));
            assert!(value.is_object(), "each record is an object: {line:?}");
            value
        })
        .collect()
}

/// Replace values that legitimately vary between runs so the whole event stream
/// can be compared against the golden fixture.
fn normalize_events(events: &[Value]) -> Value {
    let mut events = events.to_vec();
    for event in &mut events {
        normalize_event(event);
    }
    Value::Array(events)
}

fn normalize_event(value: &mut Value) {
    if let Value::Array(items) = value {
        for item in items {
            normalize_event(item);
        }
        return;
    }
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if object.get("type").and_then(Value::as_str) == Some("session") {
        object.insert("id".to_string(), json!("<session-id>"));
        object.insert("timestamp".to_string(), json!("<timestamp>"));
        object.insert("cwd".to_string(), json!("<cwd>"));
    }
    if matches!(
        object.get("role").and_then(Value::as_str),
        Some("user" | "assistant" | "toolResult")
    ) {
        object.insert("timestamp".to_string(), json!("<ms>"));
    }
    for nested in object.values_mut() {
        normalize_event(nested);
    }
}

#[test]
fn a_text_turn_matches_the_golden_event_snapshot() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![
        StreamEvent::Start,
        text_delta("Hello"),
        text_end("Hello"),
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage {
                input: 7,
                output: 2,
                total_tokens: 9,
                ..Usage::default()
            },
            response_model: None,
        },
    ]);

    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    let expected: Value =
        serde_json::from_str(include_str!("fixtures/json/text-turn.json")).expect("golden JSON");
    assert_eq!(normalize_events(&events), expected);
}

fn types(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event["type"].as_str().expect("type field"))
        .collect()
}

fn assistant_message_ends(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| event["type"] == "message_end" && event["message"]["role"] == "assistant")
        .map(|event| &event["message"])
        .collect()
}

fn done(stop_reason: StopReason) -> StreamEvent {
    StreamEvent::Done {
        stop_reason,
        usage: Usage::default(),
        response_model: None,
    }
}

fn text_end(text: &str) -> StreamEvent {
    StreamEvent::TextEnd {
        index: 0,
        text: text.to_string(),
    }
}

fn text_delta(delta: &str) -> StreamEvent {
    StreamEvent::TextDelta {
        index: 0,
        delta: delta.to_string(),
    }
}

fn tool_call(index: usize, id: &str, name: &str, arguments: Value) -> StreamEvent {
    StreamEvent::ToolCallEnd {
        index,
        id: id.to_string(),
        name: name.to_string(),
        arguments,
    }
}

fn session_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = std::fs::read_dir(dir)
        .expect("read session dir")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "jsonl").then_some(path)
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

fn session_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .expect("read session file")
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("session line is JSON"))
        .collect()
}

fn object_keys(value: &Value) -> Vec<String> {
    let mut keys = value
        .as_object()
        .expect("JSON object")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    keys
}

#[test]
fn json_events_match_the_pi_1_10_0_session_and_agent_shape() {
    let fixture_header: Value = serde_json::from_str(
        include_str!("fixtures/pi-1.10.0/sessions/linear.jsonl")
            .lines()
            .next()
            .expect("fixture header line"),
    )
    .expect("fixture header JSON");

    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("Hello"), done(StopReason::Stop)]);
    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    // The emitted session header uses the checked-in pi 1.10.0 v3 key set.
    let header = &events[0];
    assert_eq!(object_keys(header), object_keys(&fixture_header));
    assert_eq!(header["type"], "session");
    assert_eq!(header["version"], 3);
    assert!(header["id"].as_str().is_some_and(|id| !id.is_empty()));
    assert!(
        header["timestamp"]
            .as_str()
            .is_some_and(|timestamp| timestamp.ends_with('Z')),
        "ISO 8601 UTC header timestamp"
    );
    assert_eq!(fixture_header["version"], 3);

    // Agent lifecycle: header, agent_start, turns, agent_end, agent_settled.
    let event_types = types(&events);
    assert_eq!(event_types[0..2], ["session", "agent_start"]);
    assert_eq!(
        event_types[event_types.len() - 2..],
        ["agent_end", "agent_settled"]
    );
    assert_eq!(event_types.last(), Some(&"agent_settled"));
    assert_eq!(events.last().unwrap()["aborted"], false);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "agent_start")
            .count(),
        1
    );

    // Turn and message boundaries nest cleanly; one user and one assistant
    // message per turn.
    let mut open_message: Option<String> = None;
    let mut message_pairs = Vec::new();
    let mut turns = 0;
    for (index, event) in events.iter().enumerate() {
        match event["type"].as_str().expect("event type") {
            "turn_start" => {
                assert!(
                    open_message.is_none(),
                    "turn_start inside a message: {index}"
                );
                turns += 1;
            }
            "turn_end" => {
                assert!(open_message.is_none(), "turn_end inside a message: {index}");
            }
            "message_start" => {
                assert!(
                    open_message.is_none(),
                    "message_start before the previous message_end: {index}"
                );
                open_message = Some(
                    event["message"]["role"]
                        .as_str()
                        .expect("message role")
                        .to_string(),
                );
            }
            "message_end" => {
                let role = event["message"]["role"].as_str().expect("message role");
                assert_eq!(
                    open_message.take().as_deref(),
                    Some(role),
                    "message_end matches its message_start: {index}"
                );
                assert!(
                    event["message"]["timestamp"].is_i64(),
                    "pi message timestamps are epoch milliseconds"
                );
                message_pairs.push(role.to_string());
            }
            _ => {}
        }
    }
    assert!(open_message.is_none(), "every message is closed");
    assert_eq!(turns, 1, "one provider round is one turn");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn_end")
            .count(),
        1
    );
    assert_eq!(message_pairs, ["user", "assistant"]);

    let user_start = events
        .iter()
        .position(|event| event["type"] == "message_start")
        .expect("user message_start");
    let assistant_end = events
        .iter()
        .position(|event| event["type"] == "message_end" && event["message"]["role"] == "assistant")
        .expect("assistant message_end");
    assert!(user_start < assistant_end);
}

#[test]
fn stdout_is_strict_jsonl_with_the_session_header_first_and_settled_last() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("Hello"), done(StopReason::Stop)]);

    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    for event in &events {
        assert!(
            event["type"].as_str().is_some(),
            "every record has a type: {event}"
        );
    }

    let header = &events[0];
    assert_eq!(header["type"], "session");
    assert_eq!(header["version"], 3);
    assert!(
        header["id"].as_str().is_some_and(|id| !id.is_empty()),
        "session header carries an id"
    );
    assert!(
        header["timestamp"]
            .as_str()
            .is_some_and(|timestamp| timestamp.ends_with('Z')),
        "session header carries an ISO timestamp"
    );
    assert!(header["cwd"].as_str().is_some_and(|cwd| !cwd.is_empty()));

    assert_eq!(
        types(&events)[0..3],
        ["session", "agent_start", "turn_start"]
    );
    assert_eq!(events.last().unwrap()["type"], "agent_settled");
    assert_eq!(
        types(&events)[events.len() - 2..],
        ["agent_end", "agent_settled"]
    );
}

#[test]
fn a_text_turn_emits_the_documented_event_order() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![
        StreamEvent::Start,
        text_delta("Hel"),
        text_delta("lo"),
        text_end("Hello"),
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage {
                input: 7,
                output: 2,
                total_tokens: 9,
                ..Usage::default()
            },
            response_model: Some("faux-1".to_string()),
        },
    ]);

    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    assert_eq!(
        types(&events),
        [
            "session",
            "agent_start",
            "turn_start",
            "message_start",
            "message_end",
            "message_start",
            "message_update",
            "message_update",
            "message_update",
            "message_update",
            "message_update",
            "message_update",
            "message_end",
            "turn_end",
            "agent_end",
            "agent_settled",
        ]
    );

    let user_start = &events[3]["message"];
    assert_eq!(user_start["role"], "user");
    assert_eq!(user_start["content"], "hi");
    assert!(user_start["timestamp"].is_i64());
    assert_eq!(&events[4]["message"], user_start);

    let pending = &events[5]["message"];
    assert_eq!(pending["role"], "assistant");
    assert_eq!(pending["content"], json!([]));
    assert_eq!(pending["stopReason"], "pending");

    let update_types = events[6..12]
        .iter()
        .map(|event| {
            // `message_update` is delta-only: no cumulative message or partial.
            assert!(event.get("message").is_none(), "no top-level message");
            assert!(event.get("partial").is_none(), "no top-level partial");
            assert!(event["usage"].is_object(), "usage is present");
            let update = &event["assistantMessageEvent"];
            assert!(update.get("partial").is_none(), "no nested partial");
            update["type"].as_str().expect("assistantMessageEvent type")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        update_types,
        [
            "start",
            "text_start",
            "text_delta",
            "text_delta",
            "text_end",
            "done"
        ]
    );
    assert_eq!(events[6]["assistantMessageEvent"]["type"], "start");
    assert_eq!(events[7]["assistantMessageEvent"]["contentIndex"], json!(0));
    assert_eq!(events[8]["assistantMessageEvent"]["delta"], "Hel");
    assert_eq!(events[10]["assistantMessageEvent"]["content"], "Hello");
    assert_eq!(events[11]["assistantMessageEvent"]["reason"], "stop");
    assert_eq!(
        events[11]["assistantMessageEvent"]["message"],
        events[12]["message"]
    );

    let assistant = &events[12]["message"];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(
        assistant["content"],
        json!([{ "type": "text", "text": "Hello" }])
    );
    assert_eq!(assistant["api"], "openai-completions");
    assert_eq!(assistant["provider"], "faux");
    assert_eq!(assistant["model"], "faux-1");
    assert_eq!(assistant["stopReason"], "stop");
    assert_eq!(assistant["usage"]["input"], 7);
    assert_eq!(assistant["usage"]["output"], 2);
    assert_eq!(assistant["usage"]["totalTokens"], 9);

    // `message_end` is authoritative; `turn_end` repeats that message.
    assert_eq!(&events[13]["message"], assistant);
    assert_eq!(events[13]["toolResults"], json!([]));

    let agent_end = &events[14];
    assert_eq!(agent_end["willRetry"], false);
    let messages = agent_end["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0], *user_start);
    assert_eq!(messages[1], *assistant);

    assert_eq!(events[15]["aborted"], false);
}

#[test]
fn two_parallel_tool_calls_report_tool_results_in_call_order_and_continue() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    // The first call finishes last, so its execution events interleave while
    // `turn_end.toolResults` stays in call order.
    let provider = FauxProvider::scripted(vec![
        vec![
            tool_call(
                0,
                "call-a",
                "bash",
                json!({ "command": "sleep 0.05; printf slow" }),
            ),
            tool_call(1, "call-b", "bash", json!({ "command": "printf fast" })),
            StreamEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: Usage {
                    input: 5,
                    ..Usage::default()
                },
                response_model: None,
            },
        ],
        vec![
            text_end("both done"),
            StreamEvent::Done {
                stop_reason: StopReason::Stop,
                usage: Usage {
                    input: 7,
                    ..Usage::default()
                },
                response_model: None,
            },
        ],
    ]);

    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    let starts = events
        .iter()
        .filter(|event| event["type"] == "tool_execution_start")
        .map(|event| {
            assert_eq!(event["toolName"], "bash");
            assert!(event["args"].is_object());
            event["toolCallId"]
                .as_str()
                .expect("toolCallId")
                .to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(starts, ["call-a", "call-b"]);

    let ends = events
        .iter()
        .filter(|event| event["type"] == "tool_execution_end")
        .map(|event| {
            assert!(event["durationMs"].is_u64());
            assert_eq!(event["isError"], false);
            assert!(event["result"]["content"].is_array());
            event["toolCallId"]
                .as_str()
                .expect("toolCallId")
                .to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(ends, ["call-b", "call-a"], "ends follow completion order");

    let tool_result_starts = events
        .iter()
        .enumerate()
        .filter(|(_, event)| {
            event["type"] == "message_start" && event["message"]["role"] == "toolResult"
        })
        .collect::<Vec<_>>();
    assert_eq!(tool_result_starts.len(), 2);

    // Tool result messages are announced only after every execution finished, in
    // call order.
    let first_result_index = tool_result_starts[0].0;
    for (index, event) in events.iter().enumerate() {
        if event["type"] == "tool_execution_end" {
            assert!(index < first_result_index);
        }
    }
    let result_ids = tool_result_starts
        .iter()
        .map(|(index, event)| {
            assert_eq!(event["message"]["role"], "toolResult");
            assert_eq!(event["message"]["isError"], false);
            assert!(event["message"]["timestamp"].is_i64());
            // Each tool result also has a matching `message_end`.
            assert_eq!(events[index + 1]["type"], "message_end");
            assert_eq!(events[index + 1]["message"], event["message"]);
            event["message"]["toolCallId"]
                .as_str()
                .expect("toolCallId")
                .to_string()
        })
        .collect::<Vec<_>>();
    assert_eq!(result_ids, ["call-a", "call-b"]);

    let turn_ends = events
        .iter()
        .filter(|event| event["type"] == "turn_end")
        .collect::<Vec<_>>();
    assert_eq!(turn_ends.len(), 2, "one turn per provider round");
    let first_results = turn_ends[0]["toolResults"].as_array().expect("toolResults");
    assert_eq!(
        first_results
            .iter()
            .map(|result| result["toolCallId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["call-a", "call-b"]
    );
    assert_eq!(turn_ends[0]["message"]["stopReason"], "toolUse");
    assert_eq!(turn_ends[1]["toolResults"], json!([]));

    let assistant_ends = assistant_message_ends(&events);
    assert_eq!(assistant_ends.len(), 2);
    assert_eq!(
        assistant_ends[1]["content"],
        json!([{ "type": "text", "text": "both done" }])
    );
    assert_eq!(assistant_ends[1]["stopReason"], "stop");
    // Each assistant message carries its own turn usage, not the accumulated
    // total (`message_end` is authoritative per message).
    assert_eq!(assistant_ends[0]["usage"]["input"], 5);
    assert_eq!(assistant_ends[1]["usage"]["input"], 7);
    assert_eq!(turn_ends[0]["message"]["usage"]["input"], 5);
    assert_eq!(turn_ends[1]["message"]["usage"]["input"], 7);

    let agent_end = &events[events.len() - 2];
    assert_eq!(agent_end["type"], "agent_end");
    assert_eq!(agent_end["messages"].as_array().unwrap().len(), 5);
    // `agent_end.messages` repeats the per-message values unchanged.
    assert_eq!(agent_end["messages"][1], *assistant_ends[0]);
    assert_eq!(agent_end["messages"][4], *assistant_ends[1]);
    assert_eq!(events.last().unwrap()["type"], "agent_settled");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    let roles = requests[1]
        .messages
        .iter()
        .map(|message| match message {
            picro::provider::Message::System { .. } => "system",
            picro::provider::Message::User { .. } => "user",
            picro::provider::Message::Assistant { .. } => "assistant",
            picro::provider::Message::ToolResult { .. } => "toolResult",
        })
        .collect::<Vec<_>>();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "toolResult", "toolResult"]
    );
}

#[test]
fn a_provider_error_ends_with_an_error_message_and_exit_one() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![
        text_delta("partial"),
        StreamEvent::Error {
            message: "boom".to_string(),
            retryable: false,
            retry_after: None,
        },
    ]);

    let (result, events, stdout) = run(&cli, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("provider error: boom"));
    assert!(!stdout.contains("picro:"), "no diagnostics on stdout");

    assert_eq!(
        types(&events),
        [
            "session",
            "agent_start",
            "turn_start",
            "message_start",
            "message_end",
            "message_start",
            "message_update",
            "message_update",
            "message_update",
            "message_end",
            "turn_end",
            "agent_end",
            "agent_settled",
        ]
    );

    assert_eq!(events[6]["assistantMessageEvent"]["type"], "text_start");
    assert_eq!(events[7]["assistantMessageEvent"]["type"], "text_delta");
    assert_eq!(events[8]["assistantMessageEvent"]["type"], "error");
    assert_eq!(events[8]["assistantMessageEvent"]["reason"], "error");
    assert_eq!(
        events[8]["assistantMessageEvent"]["error"],
        events[9]["message"]
    );

    let assistant = &events[9]["message"];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["stopReason"], "error");
    assert_eq!(assistant["errorMessage"], "boom");
    assert_eq!(
        assistant["content"],
        json!([{ "type": "text", "text": "partial" }])
    );

    assert_eq!(events[10]["message"], *assistant);
    assert_eq!(events[10]["toolResults"], json!([]));
    assert_eq!(events[11]["type"], "agent_end");
    assert_eq!(events[11]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(events[12]["aborted"], false);
}

#[test]
fn an_aborted_turn_settles_with_aborted_true_and_exits_130() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("half"), done(StopReason::Aborted)]);

    let (result, events, _) = run(&cli, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 130);

    let assistant = assistant_message_ends(&events);
    assert_eq!(assistant.len(), 1);
    assert_eq!(assistant[0]["stopReason"], "aborted");
    assert_eq!(
        assistant[0]["content"],
        json!([{ "type": "text", "text": "half" }])
    );

    assert_eq!(events.last().unwrap()["type"], "agent_settled");
    assert_eq!(events.last().unwrap()["aborted"], true);
}

#[test]
fn a_length_stop_keeps_the_final_message_and_exits_one() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("cut short"), done(StopReason::Length)]);

    let (result, events, _) = run(&cli, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("truncated"));

    let assistant = assistant_message_ends(&events);
    assert_eq!(assistant.len(), 1);
    assert_eq!(assistant[0]["stopReason"], "length");
    assert_eq!(
        assistant[0]["content"],
        json!([{ "type": "text", "text": "cut short" }])
    );

    assert_eq!(events.last().unwrap()["type"], "agent_settled");
    assert_eq!(events.last().unwrap()["aborted"], false);
}

#[test]
fn a_truncated_stream_still_closes_with_a_complete_failure_turn() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    // No `Done`/`Error` terminal event, so the agent loop returns an error.
    let provider = FauxProvider::new(vec![text_delta("partial")]);

    let (result, events, _) = run(&cli, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);

    let types = types(&events);
    assert_eq!(
        types[types.len() - 5..],
        [
            "message_start",
            "message_end",
            "turn_end",
            "agent_end",
            "agent_settled",
        ]
    );

    let failure = &events[events.len() - 4]["message"];
    assert_eq!(failure["role"], "assistant");
    assert_eq!(failure["stopReason"], "error");
    assert!(
        failure["errorMessage"]
            .as_str()
            .is_some_and(|message| message.contains("without a Done or Error event"))
    );
    assert_eq!(events[events.len() - 3]["message"], *failure);
    assert_eq!(events[events.len() - 2]["type"], "agent_end");
    assert_eq!(events.last().unwrap()["aborted"], false);
}

#[test]
fn no_session_still_emits_a_session_header() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let session_dir = sessions.path().display().to_string();
    let cli = cli(agent.path(), &["--session-dir", &session_dir, "hi"]);

    let provider = FauxProvider::new(vec![text_end("Hello"), done(StopReason::Stop)]);
    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    let header = &events[0];
    assert_eq!(header["type"], "session");
    assert_eq!(header["version"], 3);
    assert_eq!(
        header["cwd"],
        json!(
            std::env::current_dir()
                .expect("cwd")
                .to_string_lossy()
                .to_string()
        )
    );
    assert!(session_files(sessions.path()).is_empty());
}

#[test]
fn the_persisted_session_header_matches_the_emitted_one() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let cli = cli_with_session(agent.path(), sessions.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("Hello"), done(StopReason::Stop)]);

    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    let file = session_files(sessions.path())
        .pop()
        .expect("one session file");
    let lines = session_lines(&file);
    assert_eq!(lines[0], events[0], "first line is the emitted header");
    assert_eq!(lines[0]["type"], "session");
    assert!(lines.iter().skip(1).all(|line| line["type"] != "session"));

    // The persisted conversation matches the messages JSON mode reported.
    let stored_roles = lines
        .iter()
        .filter(|line| line["type"] == "message")
        .map(|line| line["message"]["role"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(stored_roles, ["system", "user", "assistant"]);
    let agent_end = &events[events.len() - 2];
    assert_eq!(agent_end["messages"].as_array().unwrap().len(), 2);
}

fn agent_dir_with_retry(max_retries: usize, base_delay_ms: u64, enabled: bool) -> TempDir {
    let dir = agent_dir();
    let settings = json!({
        "retry": {
            "enabled": enabled,
            "maxRetries": max_retries,
            "baseDelayMs": base_delay_ms,
            "maxAgentDelayMs": 60_000
        }
    });
    std::fs::write(dir.path().join("settings.json"), settings.to_string())
        .expect("write settings.json");
    dir
}

fn retryable_error(message: &str) -> StreamEvent {
    StreamEvent::Error {
        message: message.to_string(),
        retryable: true,
        retry_after: None,
    }
}

fn auto_retry<'a>(events: &'a [Value], event_type: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|event| event["type"] == event_type)
        .collect()
}

#[test]
fn a_retryable_failure_emits_auto_retry_events_and_persists_only_the_recovery() {
    let agent = agent_dir_with_retry(3, 0, true);
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![text_delta("partial"), retryable_error("overloaded")],
        vec![text_end("Hello"), done(StopReason::Stop)],
    ]);

    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap(), 0);

    let starts = auto_retry(&events, "auto_retry_start");
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["attempt"], 1);
    assert_eq!(starts[0]["maxAttempts"], 3);
    assert_eq!(starts[0]["delayMs"], 0);
    assert_eq!(starts[0]["errorMessage"], "overloaded");

    let ends = auto_retry(&events, "auto_retry_end");
    assert_eq!(ends.len(), 1);
    assert_eq!(
        ends[0],
        &json!({ "type": "auto_retry_end", "success": true, "attempt": 1 })
    );

    // The failed attempt is not a completed assistant message; only the
    // recovered response is reported and persisted.
    let assistant_ends = assistant_message_ends(&events);
    assert_eq!(assistant_ends.len(), 1);
    assert_eq!(assistant_ends[0]["stopReason"], "stop");
    assert_eq!(
        assistant_ends[0]["content"],
        json!([{ "type": "text", "text": "Hello" }])
    );
    assert_eq!(provider.requests().len(), 2);

    let agent_end = &events[events.len() - 2];
    assert_eq!(agent_end["messages"].as_array().unwrap().len(), 2);
}

#[test]
fn exhausting_retries_emits_auto_retry_end_with_the_final_error() {
    let agent = agent_dir_with_retry(2, 0, true);
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![retryable_error("provider down")]);

    let (result, events, _) = run(&cli, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("provider error: provider down"));

    let starts = auto_retry(&events, "auto_retry_start");
    assert_eq!(
        starts
            .iter()
            .map(|event| event["attempt"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );
    for event in starts {
        assert_eq!(event["maxAttempts"], 2);
        assert_eq!(event["delayMs"], 0);
    }

    let ends = auto_retry(&events, "auto_retry_end");
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["success"], false);
    assert_eq!(ends[0]["attempt"], 2);
    assert_eq!(ends[0]["finalError"], "provider down");

    // Initial attempt plus two retries.
    assert_eq!(provider.requests().len(), 3);
    assert_eq!(assistant_message_ends(&events).len(), 1);
}

#[test]
fn a_disabled_retry_policy_fails_immediately_without_retry_events() {
    let agent = agent_dir_with_retry(3, 0, false);
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![retryable_error("overloaded")],
        vec![text_end("should not run"), done(StopReason::Stop)],
    ]);

    let (result, events, _) = run(&cli, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("provider error: overloaded"));
    assert_eq!(provider.requests().len(), 1);
    assert!(auto_retry(&events, "auto_retry_start").is_empty());
    assert!(auto_retry(&events, "auto_retry_end").is_empty());
}

#[test]
fn a_non_retryable_provider_error_does_not_emit_retry_events() {
    let agent = agent_dir_with_retry(3, 0, true);
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![StreamEvent::Error {
        message: "bad request".to_string(),
        retryable: false,
        retry_after: None,
    }]);

    let (result, events, _) = run(&cli, &provider);
    assert_eq!(result.unwrap_err().exit_code(), 1);
    assert_eq!(provider.requests().len(), 1);
    assert!(auto_retry(&events, "auto_retry_start").is_empty());
    assert!(auto_retry(&events, "auto_retry_end").is_empty());
}
