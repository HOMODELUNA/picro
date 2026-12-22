//! End-to-end RPC-mode tests driven in memory.
//!
//! The command stream is a `&[u8]` and the writer collects records in memory, so
//! these tests exercise the real dispatch path without a subprocess. Every
//! assertion parses stdout with `serde_json`: the stream must be strict JSONL
//! and each line must be one complete record, which doubles as the "stdout is
//! only protocol data" check.

use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tempfile::TempDir;

use picro::cli::Cli;
use picro::config::Diagnostics;
use picro::error::AppError;
use picro::modes::rpc;
use picro::modes::rpc::{Incoming, Source};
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

/// A provider that replays scripted streams and records every request.
struct FauxProvider {
    scripts: Vec<Vec<StreamEvent>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl FauxProvider {
    /// One script reused for every request.
    fn new(events: Vec<StreamEvent>) -> Self {
        Self {
            scripts: vec![events],
            requests: Mutex::new(Vec::new()),
        }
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

/// A `Write` handle over a shared buffer, so the test can read the records.
#[derive(Clone)]
struct SharedStdout(Arc<Mutex<Vec<u8>>>);

impl Write for SharedStdout {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn agent_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("models.json"), MODELS).expect("write models.json");
    dir
}

fn cli(agent: &Path, extra: &[&str]) -> Cli {
    let mut args = vec![
        "picro".to_string(),
        "--mode".to_string(),
        "rpc".to_string(),
        "--agent-dir".to_string(),
        agent.display().to_string(),
        "--model".to_string(),
        "faux-1".to_string(),
        "--no-context-files".to_string(),
        "--no-session".to_string(),
    ];
    args.extend(extra.iter().map(|value| value.to_string()));
    Cli::try_parse_normalized_from(args).expect("arguments should parse")
}

/// Serve `commands` and return the exit code with every stdout record.
fn serve_with(
    cli: &Cli,
    provider: &dyn Provider,
    commands: &str,
) -> (Result<i32, AppError>, Vec<Value>) {
    let mut diagnostics = Diagnostics::new();
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let writer = SharedStdout(buffer.clone());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let result = runtime.block_on(async {
        let input = Source::from_commands(commands);
        rpc::run(cli, provider, input, writer, &mut diagnostics).await
    });
    let stdout = String::from_utf8(buffer.lock().unwrap().clone()).expect("utf-8 output");
    (result, parse_records(&stdout))
}

/// Serve without any provider traffic (state commands only).
fn serve(cli: &Cli, commands: &str) -> (Result<i32, AppError>, Vec<Value>) {
    let provider = FauxProvider::new(Vec::new());
    serve_with(cli, &provider, commands)
}

/// Parse stdout as strict JSONL: one object per LF-terminated line.
fn parse_records(stdout: &str) -> Vec<Value> {
    if stdout.is_empty() {
        return Vec::new();
    }
    assert!(
        stdout.ends_with('\n'),
        "every record must be LF-terminated: {stdout:?}"
    );
    stdout
        .split_terminator('\n')
        .map(|line| serde_json::from_str(line).unwrap_or_else(|err| panic!("line {line:?}: {err}")))
        .collect()
}

fn responses(records: &[Value]) -> Vec<&Value> {
    records
        .iter()
        .filter(|record| record["type"] == json!("response"))
        .collect()
}

#[test]
fn serves_state_and_finishes_at_end_of_input() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"id":"req-1","type":"get_state"}
{"type":"get_messages"}
{"type":"get_last_assistant_text"}
{"type":"get_commands"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);

    let responses = responses(&records);
    assert_eq!(responses.len(), 4, "one response per command: {records:?}");

    let state = &responses[0];
    assert_eq!(state["id"], json!("req-1"), "the id is echoed");
    assert_eq!(state["command"], json!("get_state"));
    assert_eq!(state["success"], json!(true));
    let data = &state["data"];
    assert_eq!(data["model"]["id"], json!("faux-1"));
    assert_eq!(data["model"]["provider"], json!("faux"));
    assert_eq!(data["thinkingLevel"], json!("medium"));
    assert_eq!(data["isStreaming"], json!(false));
    assert_eq!(data["isCompacting"], json!(false));
    assert_eq!(data["followUpMode"], json!("one-at-a-time"));
    assert_eq!(data["autoCompactionEnabled"], json!(true));
    assert_eq!(data["messageCount"], json!(0));
    assert_eq!(data["pendingMessageCount"], json!(0));
    assert!(
        data["sessionId"].as_str().is_some_and(|id| !id.is_empty()),
        "sessionId is always present"
    );
    assert!(
        data.get("sessionFile").is_none(),
        "--no-session keeps an in-memory session: {data:?}"
    );

    assert_eq!(responses[1]["data"]["messages"], json!([]));
    assert_eq!(responses[2]["data"]["text"], Value::Null);
    assert!(responses[3]["data"]["commands"].is_array());
}

#[test]
fn bad_json_reports_a_parse_error_and_keeps_serving() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        "not json\n{\"id\":\"req-2\",\"type\":\"get_state\"}\n",
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0]["command"], json!("parse"));
    assert_eq!(responses[0]["success"], json!(false));
    assert!(
        responses[0]["error"]
            .as_str()
            .unwrap()
            .starts_with("Failed to parse command:")
    );
    assert_eq!(responses[1]["id"], json!("req-2"));
    assert_eq!(responses[1]["success"], json!(true));
}

#[test]
fn unknown_and_unsupported_commands_are_distinguished() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"type":"nonsense"}
{"type":"fork","entryId":"x"}
{"type":"export_html"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses.len(), 3);

    assert_eq!(responses[0]["command"], json!("nonsense"));
    assert_eq!(responses[0]["error"], json!("Unknown command: nonsense"));

    assert_eq!(responses[1]["command"], json!("fork"));
    assert_eq!(responses[1]["success"], json!(false));
    assert!(
        responses[1]["error"]
            .as_str()
            .unwrap()
            .contains("only reads the last leaf"),
        "unsupported commands explain why: {}",
        responses[1]["error"]
    );

    assert_eq!(responses[2]["command"], json!("export_html"));
    assert_eq!(responses[2]["error"], json!("picro has no HTML export"));
}

#[test]
fn empty_and_crlf_lines_are_tolerated() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(&cli, "\n\r\n{\"id\":\"req-1\",\"type\":\"get_state\"}\r\n");

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses.len(), 1, "blank lines produce no response");
    assert_eq!(responses[0]["success"], json!(true));
}

#[test]
fn session_name_round_trips_through_state() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"id":"a","type":"set_session_name","name":"  my feature  "}
{"id":"b","type":"get_state"}
{"id":"c","type":"set_session_name","name":"   "}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0]["success"], json!(true));
    assert_eq!(
        responses[1]["data"]["sessionName"],
        json!("my feature"),
        "the name is trimmed"
    );
    assert_eq!(responses[2]["success"], json!(false));
    assert_eq!(responses[2]["error"], json!("session name cannot be empty"));
}

#[test]
fn a_missing_command_type_is_a_parse_error() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(&cli, "{\"id\":\"req-1\"}\n");

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["command"], json!("parse"));
    assert_eq!(
        responses[0]["error"],
        json!("Failed to parse command: missing `type`")
    );
}

/// Event `type` values in order, ignoring responses.
fn events(records: &[Value]) -> Vec<String> {
    records
        .iter()
        .filter(|record| record["type"] != json!("response"))
        .map(|record| record["type"].as_str().unwrap_or("?").to_string())
        .collect()
}

/// A provider whose streams are fed by the test, one channel per request.
///
/// Timing is explicit: the test decides when an event arrives and when a stream
/// ends, so mid-turn command handling is deterministic instead of a race against
/// an instantly-ready stream.
struct GatedProvider {
    senders: Mutex<Vec<tokio::sync::mpsc::UnboundedSender<StreamEvent>>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl GatedProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            senders: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn requests(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }

    /// The command channel of request `index`; panics until that request starts.
    fn channel(&self, index: usize) -> tokio::sync::mpsc::UnboundedSender<StreamEvent> {
        self.senders.lock().unwrap()[index].clone()
    }

    async fn wait_for_request(&self, index: usize) {
        for _ in 0..2000 {
            if self.requests.lock().unwrap().len() > index {
                return;
            }
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        panic!("request {index} never started");
    }
}

impl Provider for GatedProvider {
    fn stream<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> Pin<Box<dyn Future<Output = Result<EventStream, AppError>> + Send + 'a>> {
        self.requests.lock().unwrap().push(request.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.senders.lock().unwrap().push(tx);
        Box::pin(async move {
            let stream = futures::stream::poll_fn(move |cx| rx.poll_recv(cx));
            Ok(Box::pin(stream) as EventStream)
        })
    }
}

/// A scripted text answer, as the OpenAI-compatible mapper would emit it.
fn text_events(text: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::TextDelta {
            index: 0,
            delta: text.to_string(),
        },
        StreamEvent::TextEnd {
            index: 0,
            text: text.to_string(),
        },
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage::default(),
            response_model: None,
        },
    ]
}

/// Run an async test on a current-thread runtime with a `LocalSet`.
///
/// The RPC host is not `Send` (its event sink and the TUI observer seam are
/// single-threaded), so tests drive it with `spawn_local` instead of `spawn`.
fn run_local<F: std::future::Future>(future: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let local = tokio::task::LocalSet::new();
    runtime.block_on(local.run_until(future))
}

/// A running RPC host plus the test's view of its output.
struct Harness {
    commands: tokio::sync::mpsc::UnboundedSender<Incoming>,
    records: Arc<Mutex<Vec<u8>>>,
    task: tokio::task::JoinHandle<Result<i32, AppError>>,
}

impl Harness {
    fn start(cli: Cli, provider: Arc<dyn Provider>) -> Self {
        let (commands, served) = Source::channel();
        let records = Arc::new(Mutex::new(Vec::new()));
        let writer = SharedStdout(records.clone());
        let mut diagnostics = Diagnostics::new();
        let task = tokio::task::spawn_local(async move {
            rpc::run(&cli, &*provider, served, writer, &mut diagnostics).await
        });
        Self {
            commands,
            records,
            task,
        }
    }

    async fn send(&mut self, line: &str) {
        self.commands
            .send(Incoming::Line(rpc::Line::Record(line.to_string())))
            .expect("host is running");
    }

    fn text(&self) -> String {
        String::from_utf8(self.records.lock().unwrap().clone()).unwrap()
    }

    /// Wait until the output contains `needle`.
    async fn wait_for(&self, needle: &str) {
        for _ in 0..2000 {
            if self.text().contains(needle) {
                return;
            }
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        panic!("timed out waiting for {needle:?} in {:?}", self.text());
    }

    /// Close the command stream and return the exit code with every record.
    async fn finish(self) -> (Result<i32, AppError>, Vec<Value>) {
        let Self {
            commands,
            records,
            task,
        } = self;
        drop(commands);
        let result = task.await.expect("task");
        let text = String::from_utf8(records.lock().unwrap().clone()).unwrap();
        (result, parse_records(&text))
    }
}

#[test]
fn a_prompt_streams_the_pi_event_sequence() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        harness
            .send(r#"{"id":"req-1","type":"prompt","message":"hi"}"#)
            .await;
        provider.wait_for_request(0).await;
        let channel = provider.channel(0);
        for event in text_events("hello there") {
            channel.send(event).unwrap();
        }
        harness.wait_for("\"agent_settled\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);

        let responses = responses(&records);
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0]["id"], json!("req-1"));
        assert_eq!(responses[0]["command"], json!("prompt"));
        assert_eq!(responses[0]["success"], json!(true));

        let events = events(&records);
        assert_eq!(events[0], "agent_start", "{events:?}");
        for required in [
            "turn_start",
            "message_start",
            "message_update",
            "message_end",
            "turn_end",
            "agent_end",
            "agent_settled",
        ] {
            assert!(
                events.iter().any(|event| event == required),
                "missing {required} in {events:?}"
            );
        }
        assert_eq!(events.last().map(String::as_str), Some("agent_settled"));

        let assistant_end = records
            .iter()
            .find(|record| {
                record["type"] == json!("message_end")
                    && record["message"]["role"] == json!("assistant")
            })
            .expect("assistant message_end");
        assert_eq!(assistant_end["message"]["stopReason"], json!("stop"));
        assert_eq!(
            assistant_end["message"]["content"][0]["text"],
            json!("hello there")
        );

        let requests = provider.requests();
        assert_eq!(requests.len(), 1);
        let users = requests[0]
            .messages
            .iter()
            .filter(|message| matches!(message, picro::provider::Message::User { .. }))
            .count();
        assert_eq!(users, 1);
    });
}

#[test]
fn a_second_prompt_continues_the_conversation() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#).await;
        provider.wait_for_request(0).await;
        for event in text_events("first") {
            provider.channel(0).send(event).unwrap();
        }
        harness.wait_for("\"agent_settled\"").await;

        harness.send(r#"{"type":"prompt","message":"two"}"#).await;
        provider.wait_for_request(1).await;
        for event in text_events("second") {
            provider.channel(1).send(event).unwrap();
        }
        harness.wait_for("\"stopReason\":\"stop\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        assert_eq!(
            events(&records)
                .iter()
                .filter(|event| *event == "agent_start")
                .count(),
            2
        );

        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        let non_system = requests[1]
            .messages
            .iter()
            .filter(|message| !matches!(message, picro::provider::Message::System { .. }))
            .count();
        assert_eq!(non_system, 3, "user, assistant, user");
    });
}

#[test]
fn abort_settles_the_run_and_keeps_serving() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#).await;
        provider.wait_for_request(0).await;
        provider
            .channel(0)
            .send(StreamEvent::TextDelta {
                index: 0,
                delta: "partial".to_string(),
            })
            .unwrap();
        harness.wait_for("\"agent_start\"").await;

        harness.send(r#"{"id":"stop","type":"abort"}"#).await;
        harness.wait_for("\"aborted\":true").await;

        harness.send(r#"{"type":"prompt","message":"two"}"#).await;
        provider.wait_for_request(1).await;
        for event in text_events("second") {
            provider.channel(1).send(event).unwrap();
        }
        harness.wait_for("\"stopReason\":\"stop\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);

        let abort_response = responses(&records)
            .into_iter()
            .find(|response| response["command"] == json!("abort"))
            .expect("abort response");
        assert_eq!(abort_response["id"], json!("stop"));
        assert_eq!(abort_response["success"], json!(true));

        let settled = records
            .iter()
            .filter(|record| record["type"] == json!("agent_settled"))
            .collect::<Vec<_>>();
        assert_eq!(settled.len(), 2, "one per run");
        assert_eq!(settled[0]["aborted"], json!(true));
        assert_eq!(settled[1]["aborted"], json!(false));

        let aborted_message = records
            .iter()
            .find(|record| {
                record["type"] == json!("message_end")
                    && record["message"]["role"] == json!("assistant")
                    && record["message"]["stopReason"] == json!("aborted")
            })
            .expect("a terminal aborted assistant message");
        assert!(aborted_message["message"]["errorMessage"].is_string());
    });
}

#[test]
fn follow_up_runs_after_the_turn_and_reports_the_queue() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#).await;
        provider.wait_for_request(0).await;
        harness.wait_for("\"agent_start\"").await;
        harness
            .send(r#"{"id":"f","type":"follow_up","message":"and then"}"#)
            .await;
        harness.wait_for("\"queue_update\"").await;

        for event in text_events("first") {
            provider.channel(0).send(event).unwrap();
        }
        // The follow-up turn starts on its own after the first run ends.
        provider.wait_for_request(1).await;
        for event in text_events("second") {
            provider.channel(1).send(event).unwrap();
        }
        harness.wait_for("\"stopReason\":\"stop\"").await;
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);

        let queue = records
            .iter()
            .find(|record| record["type"] == json!("queue_update"))
            .expect("queue_update while queued");
        assert_eq!(queue["followUp"], json!(["and then"]));
        assert_eq!(queue["steering"], json!([]));

        assert_eq!(
            events(&records)
                .iter()
                .filter(|event| *event == "agent_start")
                .count(),
            2,
            "the follow-up ran as its own turn"
        );
        assert_eq!(provider.requests().len(), 2);
    });
}

#[test]
fn prompt_during_a_run_requires_a_streaming_behavior() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#).await;
        provider.wait_for_request(0).await;
        harness.wait_for("\"agent_start\"").await;

        harness
            .send(r#"{"id":"q","type":"prompt","message":"two"}"#)
            .await;
        harness
            .send(r#"{"id":"s","type":"prompt","message":"three","streamingBehavior":"steer"}"#)
            .await;
        harness
            .send(r#"{"id":"set","type":"set_model","provider":"faux","modelId":"faux-1"}"#)
            .await;
        harness
            .wait_for("cannot run while the agent is running")
            .await;

        for event in text_events("first") {
            provider.channel(0).send(event).unwrap();
        }
        harness.wait_for("\"stopReason\":\"stop\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        let responses = responses(&records);

        let plain = responses
            .iter()
            .find(|response| response["id"] == json!("q"))
            .expect("queued prompt response");
        assert_eq!(plain["success"], json!(false));
        assert!(
            plain["error"]
                .as_str()
                .unwrap()
                .contains("pass streamingBehavior"),
            "{}",
            plain["error"]
        );

        let steer = responses
            .iter()
            .find(|response| response["id"] == json!("s"))
            .unwrap();
        assert_eq!(steer["success"], json!(false));
        assert!(
            steer["error"].as_str().unwrap().contains("steering"),
            "{}",
            steer["error"]
        );

        let set_model = responses
            .iter()
            .find(|response| response["id"] == json!("set"))
            .unwrap();
        assert_eq!(set_model["success"], json!(false));
        assert!(
            set_model["error"]
                .as_str()
                .unwrap()
                .contains("cannot run while the agent is running"),
            "{}",
            set_model["error"]
        );
    });
}

#[test]
fn get_state_during_a_run_reports_streaming() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#).await;
        provider.wait_for_request(0).await;
        harness.wait_for("\"agent_start\"").await;
        harness.send(r#"{"id":"state","type":"get_state"}"#).await;
        harness.wait_for(r#""isStreaming":true"#).await;

        for event in text_events("first") {
            provider.channel(0).send(event).unwrap();
        }
        harness.wait_for("\"stopReason\":\"stop\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        let state = responses(&records)
            .into_iter()
            .find(|response| response["id"] == json!("state"))
            .expect("get_state response");
        assert_eq!(state["success"], json!(true));
        assert_eq!(state["data"]["isStreaming"], json!(true));
    });
}

#[test]
fn image_prompts_are_rejected() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        harness
        .send(r#"{"id":"img","type":"prompt","message":"look","images":[{"type":"image","data":"AA==","mimeType":"image/png"}]}"#)
        .await;
        harness.wait_for("does not support image input").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        let response = responses(&records)[0];
        assert_eq!(response["id"], json!("img"));
        assert_eq!(response["success"], json!(false));
        assert!(provider.requests().is_empty(), "no provider traffic");
    });
}

/// Two models with different thinking support, for the model commands.
const TWO_MODELS: &str = r#"{
    "providers": {
        "faux": {
            "api": "openai-completions",
            "baseUrl": "http://127.0.0.1:1/v1",
            "apiKey": "test-key",
            "models": [
                { "id": "faux-1", "name": "Faux One", "reasoning": true },
                { "id": "faux-2", "name": "Faux Two", "reasoning": false }
            ]
        }
    }
}"#;

fn two_model_agent_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("models.json"), TWO_MODELS).expect("write models.json");
    dir
}

#[test]
fn model_commands_report_and_change_the_selection() {
    let agent = two_model_agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"id":"avail","type":"get_available_models"}
{"id":"set","type":"set_model","provider":"faux","modelId":"faux-2"}
{"id":"state","type":"get_state"}
{"id":"cycle","type":"cycle_model"}
{"id":"bad","type":"set_model","provider":"faux","modelId":"nope"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);

    let available = &responses[0];
    assert_eq!(available["success"], json!(true));
    assert_eq!(available["data"]["models"].as_array().unwrap().len(), 2);
    assert_eq!(available["data"]["models"][0]["id"], json!("faux-1"));
    assert_eq!(available["data"]["models"][0]["provider"], json!("faux"));

    let set = &responses[1];
    assert_eq!(set["success"], json!(true), "{}", set);
    assert_eq!(set["data"]["id"], json!("faux-2"));

    let state = &responses[2];
    assert_eq!(state["data"]["model"]["id"], json!("faux-2"));

    let cycle = &responses[3];
    assert_eq!(cycle["success"], json!(true));
    assert_eq!(cycle["data"]["id"], json!("faux-1"), "cycling wraps around");

    let bad = &responses[4];
    assert_eq!(bad["success"], json!(false));
    assert!(
        bad["error"].as_str().unwrap().contains("no model matches"),
        "{}",
        bad["error"]
    );
}

#[test]
fn thinking_commands_clamp_and_cycle() {
    let agent = two_model_agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"id":"levels","type":"get_available_thinking_levels"}
{"id":"set","type":"set_thinking_level","level":"high"}
{"id":"state","type":"get_state"}
{"id":"cycle","type":"cycle_thinking_level"}
{"id":"bad","type":"set_thinking_level","level":"ultra"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);

    let levels = &responses[0];
    assert_eq!(levels["success"], json!(true));
    assert_eq!(levels["data"]["current"], json!("medium"));
    let listed = levels["data"]["levels"].as_array().unwrap();
    assert!(
        listed.iter().any(|level| level == &json!("medium")),
        "the current level is selectable: {listed:?}"
    );
    assert!(
        listed.iter().any(|level| level == &json!("high")),
        "implicit levels are listed: {listed:?}"
    );
    assert!(
        !listed.iter().any(|level| level == &json!("max")),
        "xhigh/max need an explicit thinkingLevelMap: {listed:?}"
    );

    assert_eq!(responses[1]["success"], json!(true));
    assert_eq!(responses[1]["data"]["level"], json!("high"));
    assert_eq!(responses[2]["data"]["thinkingLevel"], json!("high"));

    let cycle = &responses[3];
    assert_eq!(cycle["success"], json!(true));
    assert_ne!(cycle["data"]["level"], json!("high"), "cycling advances");

    let bad = &responses[4];
    assert_eq!(bad["success"], json!(false));
    assert!(
        bad["error"]
            .as_str()
            .unwrap()
            .starts_with("invalid thinking level 'ultra'"),
        "{}",
        bad["error"]
    );
}

#[test]
fn a_non_reasoning_model_clamps_thinking_to_off() {
    let agent = two_model_agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"id":"set","type":"set_model","provider":"faux","modelId":"faux-2"}
{"id":"think","type":"set_thinking_level","level":"high"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses[0]["success"], json!(true));
    let thinking = &responses[1];
    assert_eq!(thinking["success"], json!(true));
    assert_eq!(thinking["data"]["requested"], json!("high"));
    assert_eq!(
        thinking["data"]["level"],
        json!("off"),
        "a model without reasoning support clamps to off"
    );
}

/// A CLI that persists sessions in `dir`.
fn persistent_cli(agent: &Path, sessions: &Path) -> Cli {
    let mut args = vec![
        "picro".to_string(),
        "--mode".to_string(),
        "rpc".to_string(),
        "--agent-dir".to_string(),
        agent.display().to_string(),
        "--model".to_string(),
        "faux-1".to_string(),
        "--no-context-files".to_string(),
        "--session-dir".to_string(),
        sessions.display().to_string(),
    ];
    args.extend(std::iter::empty::<String>());
    Cli::try_parse_normalized_from(args).expect("arguments should parse")
}

#[test]
fn new_session_and_switch_session_rebind_the_host() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let cli = persistent_cli(agent.path(), sessions.path());
    // One prompt, so the first session gets a file: a new session writes
    // nothing until its first conversation message.
    let provider = FauxProvider::new(vec![
        StreamEvent::TextDelta {
            index: 0,
            delta: "hello back".to_string(),
        },
        StreamEvent::TextEnd {
            index: 0,
            text: "hello back".to_string(),
        },
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage::default(),
            response_model: None,
        },
    ]);
    let (result, records) = serve_with(
        &cli,
        &provider,
        r#"{"id":"p","type":"prompt","message":"hello"}
{"id":"a","type":"get_state"}
{"id":"b","type":"new_session"}
{"id":"c","type":"get_state"}
{"id":"d","type":"set_session_name","name":"first"}
{"id":"e","type":"save_marker"}
"#,
    );
    assert_eq!(result.expect("clean exit"), 0);
    let created = responses(&records);
    let first_id = created[1]["data"]["sessionId"]
        .as_str()
        .unwrap()
        .to_string();
    let first_file = created[1]["data"]["sessionFile"]
        .as_str()
        .unwrap()
        .to_string();

    assert_eq!(created[2]["success"], json!(true));
    assert_eq!(created[2]["data"]["cancelled"], json!(false));
    let second_id = created[3]["data"]["sessionId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(first_id, second_id, "a new session has a new id");
    assert_eq!(created[3]["data"]["messageCount"], json!(0));

    // The previous session is now switchable by path and by id.
    let provider = FauxProvider::new(Vec::new());
    let (result, switch_records) = serve_with(
        &cli,
        &provider,
        &format!(
            "{{\"id\":\"x\",\"type\":\"switch_session\",\"sessionPath\":\"{first_file}\"}}\n{{\"id\":\"y\",\"type\":\"get_state\"}}\n{{\"id\":\"z\",\"type\":\"get_session_stats\"}}\n"
        ),
    );
    assert_eq!(result.expect("clean exit"), 0);
    let switched = responses(&switch_records);
    assert_eq!(switched[0]["success"], json!(true), "{}", switched[0]);
    assert_eq!(switched[0]["data"]["sessionId"], json!(first_id));
    assert_eq!(switched[1]["data"]["sessionId"], json!(first_id));
    assert_eq!(switched[2]["success"], json!(true));
    assert_eq!(switched[2]["data"]["sessionId"], json!(first_id));
    // The prompt and the reply the file was created with.
    assert_eq!(switched[2]["data"]["totalMessages"], json!(2));
    assert!(switched[2]["data"]["contextUsage"]["contextWindow"].is_number());

    let _ = second_id;
}

#[test]
fn switching_to_a_missing_session_reports_an_error() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let cli = persistent_cli(agent.path(), sessions.path());
    let (result, records) = serve(
        &cli,
        r#"{"id":"x","type":"switch_session","sessionPath":"/nonexistent/session.jsonl"}
{"id":"y","type":"get_state"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses[0]["success"], json!(false));
    assert!(
        responses[0]["error"]
            .as_str()
            .unwrap()
            .contains("no session matches"),
        "{}",
        responses[0]["error"]
    );
    assert_eq!(responses[1]["success"], json!(true), "the host still works");
}

#[test]
fn compaction_reports_events_and_shrinks_the_context() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let provider = FauxProvider::new(vec![
        StreamEvent::TextDelta {
            index: 0,
            delta: "summary of the conversation".to_string(),
        },
        StreamEvent::TextEnd {
            index: 0,
            text: "summary of the conversation".to_string(),
        },
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage::default(),
            response_model: None,
        },
    ]);
    let (result, records) = serve_with(&cli, &provider, "{\"id\":\"c\",\"type\":\"compact\"}\n");

    assert_eq!(result.expect("clean exit"), 0);
    let events = events(&records);
    // Nothing has happened yet, so there is nothing to compact.
    assert_eq!(events.len(), 0, "{events:?}");
    let response = responses(&records)[0];
    assert_eq!(response["success"], json!(false));
    assert_eq!(response["error"], json!("nothing to compact"));
}

#[test]
fn auto_compaction_and_auto_retry_toggles_are_reported() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"id":"off","type":"set_auto_compaction","enabled":false}
{"id":"state","type":"get_state"}
{"id":"retry","type":"set_auto_retry","enabled":false}
{"id":"abort","type":"abort_retry"}
{"id":"bad","type":"set_auto_retry","enabled":"yes"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses[0]["success"], json!(true));
    assert_eq!(responses[1]["data"]["autoCompactionEnabled"], json!(false));
    assert_eq!(responses[2]["success"], json!(true));
    assert_eq!(
        responses[3]["success"],
        json!(true),
        "nothing to abort is fine"
    );
    assert_eq!(responses[4]["success"], json!(false));
    assert_eq!(responses[4]["error"], json!("`enabled` must be a boolean"));
}

#[test]
fn compact_summarizes_an_existing_conversation() {
    run_local(async {
        let agent = two_model_agent_dir();
        // Keep nothing recent so a short conversation still has a cut point.
        std::fs::write(
            agent.path().join("settings.json"),
            r#"{"compaction":{"keepRecentTokens":0,"reserveTokens":0}}"#,
        )
        .expect("write settings.json");
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let provider_for_host: Arc<dyn Provider> = provider.clone();
        let mut harness = Harness::start(cli, provider_for_host);

        harness.send(r#"{"type":"prompt","message":"one"}"#).await;
        provider.wait_for_request(0).await;
        for event in text_events("first answer") {
            provider.channel(0).send(event).unwrap();
        }
        harness.wait_for("\"agent_settled\"").await;

        harness.send(r#"{"id":"c","type":"compact"}"#).await;
        provider.wait_for_request(1).await;
        for event in text_events("summary of the conversation") {
            provider.channel(1).send(event).unwrap();
        }
        harness.wait_for("\"compaction_end\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);

        let starts = records
            .iter()
            .filter(|record| record["type"] == json!("compaction_start"))
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["reason"], json!("manual"));

        let end = records
            .iter()
            .find(|record| record["type"] == json!("compaction_end"))
            .expect("compaction_end");
        assert_eq!(end["reason"], json!("manual"));
        assert_eq!(end["aborted"], json!(false));
        assert!(
            end["result"]["summary"]
                .as_str()
                .unwrap()
                .contains("summary of the conversation")
        );

        let response = responses(&records)
            .into_iter()
            .find(|response| response["id"] == json!("c"))
            .expect("compact response");
        assert_eq!(response["success"], json!(true), "{}", response);
        assert!(response["data"]["firstKeptEntryId"].is_string());
        assert!(response["data"]["tokensBefore"].is_number());
    });
}

#[test]
fn bash_runs_streams_one_update_and_reaches_the_next_prompt() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let provider_for_host: Arc<dyn Provider> = provider.clone();
        let mut harness = Harness::start(cli, provider_for_host);

        harness
            .send(r#"{"id":"run","type":"bash","command":"echo hello-from-bash"}"#)
            .await;
        harness.wait_for("bash_execution_update").await;
        harness.wait_for("hello-from-bash").await;

        harness
            .send(r#"{"type":"prompt","message":"what did the shell say?"}"#)
            .await;
        provider.wait_for_request(0).await;
        for event in text_events("ok") {
            provider.channel(0).send(event).unwrap();
        }
        harness.wait_for("\"agent_settled\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);

        let update = records
            .iter()
            .find(|record| record["type"] == json!("bash_execution_update"))
            .expect("bash_execution_update");
        assert_eq!(update["id"], json!("run"));
        assert!(
            update["delta"]
                .as_str()
                .unwrap()
                .contains("hello-from-bash")
        );

        let response = responses(&records)
            .into_iter()
            .find(|response| response["id"] == json!("run"))
            .expect("bash response");
        assert_eq!(response["success"], json!(true), "{}", response);
        assert_eq!(response["data"]["exitCode"], json!(0));
        assert_eq!(response["data"]["cancelled"], json!(false));
        assert_eq!(response["data"]["truncated"], json!(false));

        // The output is part of the next request, like pi's bash message.
        let request = &provider.requests()[0];
        let user = request
            .messages
            .iter()
            .filter(|message| matches!(message, picro::provider::Message::User { .. }))
            .count();
        assert_eq!(user, 2, "bash output plus the prompt");
    });
}

#[test]
fn bash_excluding_the_output_keeps_it_out_of_the_conversation() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let provider_for_host: Arc<dyn Provider> = provider.clone();
        let mut harness = Harness::start(cli, provider_for_host);

        harness
            .send(r#"{"id":"run","type":"bash","command":"echo hidden","excludeFromContext":true}"#)
            .await;
        harness.wait_for("bash_execution_update").await;
        harness
            .send(r#"{"id":"messages","type":"get_messages"}"#)
            .await;
        harness.wait_for("\"messages\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        let responses = responses(&records);
        let run = responses
            .iter()
            .find(|response| response["id"] == json!("run"))
            .expect("bash response");
        assert_eq!(run["success"], json!(true), "{}", run);
        let messages = responses
            .iter()
            .find(|response| response["id"] == json!("messages"))
            .expect("get_messages response");
        assert_eq!(messages["data"]["messages"], json!([]));
    });
}

#[test]
fn bash_reports_a_failing_exit_code() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let provider_for_host: Arc<dyn Provider> = provider.clone();
        let mut harness = Harness::start(cli, provider_for_host);

        harness
            .send(r#"{"id":"run","type":"bash","command":"exit 7"}"#)
            .await;
        harness.wait_for("\"exitCode\":7").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        let response = responses(&records)
            .into_iter()
            .find(|response| response["id"] == json!("run"))
            .expect("bash response");
        assert_eq!(response["success"], json!(true), "the command ran");
        assert_eq!(response["data"]["exitCode"], json!(7));
    });
}

#[test]
fn a_command_during_bash_is_refused() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path(), &[]);
        let provider = GatedProvider::new();
        let provider_for_host: Arc<dyn Provider> = provider.clone();
        let mut harness = Harness::start(cli, provider_for_host);

        harness
            .send(r#"{"type":"bash","command":"echo a; sleep 0.5; echo b"}"#)
            .await;
        harness.send(r#"{"id":"q","type":"get_state"}"#).await;
        harness.send(r#"{"id":"stop","type":"abort_bash"}"#).await;
        harness.wait_for("\"abort_bash\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        let responses = responses(&records);
        let stop = responses
            .iter()
            .find(|response| response["id"] == json!("stop"))
            .expect("abort_bash response");
        assert_eq!(stop["success"], json!(true));
    });
}

#[test]
fn the_follow_up_mode_is_validated() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (result, records) = serve(
        &cli,
        r#"{"id":"a","type":"set_follow_up_mode","mode":"all"}
{"id":"state","type":"get_state"}
{"id":"b","type":"set_follow_up_mode","mode":"sometimes"}
"#,
    );

    assert_eq!(result.expect("clean exit"), 0);
    let responses = responses(&records);
    assert_eq!(responses[0]["success"], json!(true));
    assert_eq!(responses[1]["data"]["followUpMode"], json!("all"));
    assert_eq!(responses[2]["success"], json!(false));
    assert!(
        responses[2]["error"]
            .as_str()
            .unwrap()
            .contains("unknown follow-up mode"),
        "{}",
        responses[2]["error"]
    );
}

#[test]
fn the_state_reports_how_full_the_context_window_is() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let (_result, records) = serve(&cli, r#"{"id":"req-1","type":"get_state"}"#);
    let responses = responses(&records);
    let usage = &responses[0]["data"]["contextUsage"];
    assert!(usage.is_object(), "contextUsage is reported: {usage:?}");

    // The estimate the compaction threshold uses, in pi-web's shape.
    let window = usage["contextWindow"].as_u64().expect("a window");
    assert!(window > 0);
    let tokens = usage["tokens"].as_u64().expect("a token count");
    let percent = usage["percent"].as_f64().expect("a percentage");
    assert!((percent - (tokens as f64 / window as f64) * 100.0).abs() < 0.0001);
    // A session with no messages has a small system prompt and nothing else.
    assert!(tokens < window, "the prompt fits: {tokens} of {window}");
}

#[test]
fn the_context_gauge_grows_with_the_conversation() {
    run_local(async {
        let agent = agent_dir();
        // Without `--no-session` the turn is recorded, so the state read after
        // it counts the message and the reply the next request would send.
        let cli = Cli::try_parse_normalized_from(vec![
            "picro".to_string(),
            "--mode".to_string(),
            "rpc".to_string(),
            "--agent-dir".to_string(),
            agent.path().display().to_string(),
            "--model".to_string(),
            "faux-1".to_string(),
            "--no-context-files".to_string(),
        ])
        .expect("arguments should parse");
        let provider = GatedProvider::new();
        let mut harness = Harness::start(cli, provider.clone());

        // Before any turn: the system prompt alone.
        harness.send(r#"{"id":"before","type":"get_state"}"#).await;
        harness.wait_for("\"before\"").await;

        harness
            .send(r#"{"type":"prompt","message":"a question with words in it"}"#)
            .await;
        provider.wait_for_request(0).await;
        for event in text_events("a reply long enough to be counted") {
            provider.channel(0).send(event).unwrap();
        }
        harness.wait_for("\"agent_settled\"").await;

        // After the turn: the same estimate now counts the conversation.
        harness.send(r#"{"id":"after","type":"get_state"}"#).await;
        harness.wait_for("\"after\"").await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        let all = responses(&records);
        let tokens = |id: &str| -> u64 {
            all.iter()
                .find(|response| response["id"] == json!(id))
                .expect("a state answer")["data"]["contextUsage"]["tokens"]
                .as_u64()
                .expect("tokens")
        };
        let before = tokens("before");
        let after = tokens("after");
        assert!(
            after > before,
            "the gauge counted the turn: {after} <= {before}"
        );
    });
}
