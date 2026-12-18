//! Session control driven without any transport.
//!
//! The RPC tests exercise the same semantics through the JSONL adapter. These
//! tests drive `modes::control::Control` through its `CommandSource` / `Output`
//! seams directly, which is the path the HTTP session actor uses: commands in
//! over a channel, events and responses out through an `Output` implementation.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use picro::cli::Cli;
use picro::config::Diagnostics;
use picro::config::trust::TrustContext;
use picro::error::AppError;
use picro::modes::control::{self, CommandSource, Commands, Control, Input, Output, Response};
use picro::modes::setup;
use picro::provider::{ChatRequest, EventStream, Provider, StopReason, StreamEvent, Usage};
use serde_json::{Value, json};
use tempfile::TempDir;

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

/// A provider whose streams stay open until the test sends events.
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
            tokio::time::sleep(Duration::from_millis(1)).await;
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

/// A gated provider whose first stream never ends, so mid-turn commands are
/// deterministic instead of racing an instantly-ready stream.
fn blocked_provider() -> Arc<GatedProvider> {
    GatedProvider::new()
}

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

/// Every record an `Output` was given, in order.
#[derive(Default)]
struct Recorder {
    records: Mutex<Vec<Value>>,
}

impl Recorder {
    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.records.lock().unwrap())
    }
}

impl Output for Recorder {
    fn event(&self, value: &Value) -> Result<(), AppError> {
        self.records.lock().unwrap().push(value.clone());
        Ok(())
    }

    fn respond(&self, response: &Response) -> Result<(), AppError> {
        self.records.lock().unwrap().push(response.to_record());
        Ok(())
    }
}

fn agent_dir() -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("models.json"), MODELS).expect("write models.json");
    dir
}

fn cli(agent: &Path) -> Cli {
    let args = vec![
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
    Cli::try_parse_normalized_from(args).expect("arguments should parse")
}

fn prepare(cli: &Cli) -> setup::PreparedBase {
    let mut diagnostics = Diagnostics::new();
    setup::prepare_base(cli, TrustContext::NON_INTERACTIVE, &mut diagnostics)
        .expect("prepare session")
}

/// Run a future on a current-thread runtime with a `LocalSet`.
///
/// The agent turn loop is not `Send`, so the control layer runs inside
/// `spawn_local`, the same way the RPC harness drives it.
fn run_local<F: Future>(future: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let local = tokio::task::LocalSet::new();
    runtime.block_on(local.run_until(future))
}

/// A control layer running on its own task, plus the test's handle to it.
struct Harness {
    commands: tokio::sync::mpsc::UnboundedSender<Input>,
    output: Arc<Recorder>,
    task: tokio::task::JoinHandle<Result<i32, AppError>>,
}

impl Harness {
    fn start(cli: &Cli, provider: Arc<dyn Provider>) -> Self {
        let base = prepare(cli);
        let (commands, served) = Commands::channel();
        let output = Arc::new(Recorder::default());
        let out = output.clone();
        let task = tokio::task::spawn_local(async move {
            let mut control = Control::new(base, &*provider, &*out, None);
            control.serve(&mut { served }).await
        });
        Self {
            commands,
            output,
            task,
        }
    }

    /// Send one raw command object, exactly as a transport would decode it.
    fn send(&self, line: &str) {
        let command = control::Command::parse(line).expect("command parses");
        self.commands
            .send(Input::Command(command))
            .expect("control layer is running");
    }

    fn records(&self) -> Vec<Value> {
        self.output.take()
    }

    /// Wait until a record satisfies `predicate`.
    async fn wait_for(&self, what: &str, predicate: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..2000 {
            for record in self.output.records.lock().unwrap().iter() {
                if predicate(record) {
                    return record.clone();
                }
            }
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("timed out waiting for {what}: {:?}", self.records());
    }

    /// Close the command stream and return the exit code with every record.
    async fn finish(self) -> (Result<i32, AppError>, Vec<Value>) {
        let Self {
            commands,
            output,
            task,
        } = self;
        drop(commands);
        let result = task.await.expect("task");
        (result, output.take())
    }
}

fn responses(records: &[Value]) -> Vec<&Value> {
    records
        .iter()
        .filter(|record| record["type"] == json!("response"))
        .collect()
}

fn event_types(records: &[Value]) -> Vec<String> {
    records
        .iter()
        .filter_map(|record| record["type"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn a_transport_can_drive_a_prompt_without_stdin_or_stdout() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path());
        let provider = blocked_provider();
        let harness = Harness::start(&cli, provider.clone());

        harness.send(r#"{"id":"p","type":"prompt","message":"hello"}"#);
        provider.wait_for_request(0).await;
        for event in text_events("hi there") {
            provider.channel(0).send(event).unwrap();
        }

        let settled = harness
            .wait_for("agent_settled", |record| {
                record["type"] == json!("agent_settled")
            })
            .await;
        assert_eq!(settled["aborted"], json!(false));

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);

        let types = event_types(&records);
        for expected in ["agent_start", "message_end", "agent_end", "agent_settled"] {
            assert!(
                types.iter().any(|event| event == expected),
                "missing {expected} in {types:?}"
            );
        }

        let prompt = responses(&records)
            .into_iter()
            .find(|response| response["id"] == json!("p"))
            .expect("prompt response");
        assert_eq!(prompt["success"], json!(true));
    });
}

#[test]
fn abort_settles_the_run_and_stays_usable() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path());
        let provider = blocked_provider();
        let harness = Harness::start(&cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#);
        provider.wait_for_request(0).await;
        provider
            .channel(0)
            .send(StreamEvent::TextDelta {
                index: 0,
                delta: "partial".to_string(),
            })
            .unwrap();
        harness
            .wait_for("agent_start", |record| {
                record["type"] == json!("agent_start")
            })
            .await;

        harness.send(r#"{"id":"stop","type":"abort"}"#);
        let settled = harness
            .wait_for("aborted settle", |record| {
                record["type"] == json!("agent_settled") && record["aborted"] == json!(true)
            })
            .await;
        assert_eq!(settled["aborted"], json!(true));

        // The layer keeps serving after an abort.
        harness.send(r#"{"type":"prompt","message":"two"}"#);
        provider.wait_for_request(1).await;
        for event in text_events("second") {
            provider.channel(1).send(event).unwrap();
        }
        harness
            .wait_for("second settle", |record| {
                record["type"] == json!("agent_settled") && record["aborted"] == json!(false)
            })
            .await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);

        let abort = responses(&records)
            .into_iter()
            .find(|response| response["command"] == json!("abort"))
            .expect("abort response");
        assert_eq!(abort["id"], json!("stop"));
        assert_eq!(abort["success"], json!(true));

        let settled_events = records
            .iter()
            .filter(|record| record["type"] == json!("agent_settled"))
            .collect::<Vec<_>>();
        assert_eq!(settled_events.len(), 2, "one per run");
    });
}

#[test]
fn follow_ups_queue_and_run_as_their_own_turn() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path());
        let provider = blocked_provider();
        let harness = Harness::start(&cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#);
        provider.wait_for_request(0).await;
        harness
            .wait_for("agent_start", |record| {
                record["type"] == json!("agent_start")
            })
            .await;

        harness.send(r#"{"id":"f","type":"follow_up","message":"and then"}"#);
        let queue = harness
            .wait_for("queue_update", |record| {
                record["type"] == json!("queue_update")
            })
            .await;
        assert_eq!(queue["followUp"], json!(["and then"]));
        assert_eq!(queue["steering"], json!([]));

        for event in text_events("first") {
            provider.channel(0).send(event).unwrap();
        }
        // The queued follow-up starts on its own once the first run settles.
        provider.wait_for_request(1).await;
        for event in text_events("second") {
            provider.channel(1).send(event).unwrap();
        }
        harness
            .wait_for("second end", |record| {
                record["type"] == json!("message_end")
                    && record["message"]["stopReason"] == json!("stop")
                    && record["message"]["role"] == json!("assistant")
            })
            .await;

        let (result, records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
        assert_eq!(
            event_types(&records)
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
fn a_command_that_needs_an_idle_session_is_refused_while_streaming() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path());
        let provider = blocked_provider();
        let harness = Harness::start(&cli, provider.clone());

        harness.send(r#"{"type":"prompt","message":"one"}"#);
        provider.wait_for_request(0).await;
        harness
            .wait_for("agent_start", |record| {
                record["type"] == json!("agent_start")
            })
            .await;

        harness.send(r#"{"id":"set","type":"set_model","provider":"faux","modelId":"faux-1"}"#);
        let refused = harness
            .wait_for("refused set_model", |record| {
                record["type"] == json!("response") && record["id"] == json!("set")
            })
            .await;
        assert_eq!(refused["success"], json!(false));
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains("cannot run while the agent is running"),
            "{}",
            refused["error"]
        );

        // `get_state` stays available mid-turn.
        harness.send(r#"{"id":"state","type":"get_state"}"#);
        let state = harness
            .wait_for("state response", |record| {
                record["type"] == json!("response") && record["id"] == json!("state")
            })
            .await;
        assert_eq!(state["success"], json!(true));
        assert_eq!(state["data"]["isStreaming"], json!(true));

        // `get_commands` is answered mid-turn as well: the composer's `/` menu
        // asks for the same list and the answer does not depend on the turn.
        harness.send(r#"{"id":"cmds","type":"get_commands"}"#);
        let commands = harness
            .wait_for("commands response", |record| {
                record["type"] == json!("response") && record["id"] == json!("cmds")
            })
            .await;
        assert_eq!(commands["success"], json!(true), "{commands}");
        assert!(
            commands["data"]["commands"].is_array(),
            "the list is answered, not refused: {commands}"
        );

        // Nothing is left running once the stream ends.
        for event in text_events("done") {
            provider.channel(0).send(event).unwrap();
        }
        harness
            .wait_for("settle", |record| record["type"] == json!("agent_settled"))
            .await;
        let (result, _records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
    });
}

#[test]
fn an_invalid_record_is_reported_without_stopping_the_layer() {
    run_local(async {
        let agent = agent_dir();
        let cli = cli(agent.path());
        let provider = blocked_provider();
        let harness = Harness::start(&cli, provider.clone());

        harness
            .commands
            .send(Input::Invalid("not json".to_string()))
            .unwrap();
        let failure = harness
            .wait_for("parse failure", |record| {
                record["command"] == json!("parse")
            })
            .await;
        assert_eq!(failure["success"], json!(false));

        harness.send(r#"{"id":"state","type":"get_state"}"#);
        let state = harness
            .wait_for("state response", |record| record["id"] == json!("state"))
            .await;
        assert_eq!(state["success"], json!(true));

        let (result, _records) = harness.finish().await;
        assert_eq!(result.expect("clean exit"), 0);
    });
}

#[test]
fn the_source_seam_can_be_driven_by_any_transport() {
    run_local(async {
        // A source that yields one command and then ends, with no channel and
        // no I/O: the same `Control` code the RPC and HTTP adapters share.
        struct Scripted {
            items: std::collections::VecDeque<Input>,
        }

        impl CommandSource for Scripted {
            async fn next(&mut self) -> Input {
                self.items.pop_front().unwrap_or(Input::End)
            }
        }

        let agent = agent_dir();
        let cli = cli(agent.path());
        let base = prepare(&cli);
        let provider = blocked_provider();
        let output = Arc::new(Recorder::default());
        let mut scripted = Scripted {
            items: std::collections::VecDeque::from([Input::Command(
                control::Command::parse(r#"{"id":"state","type":"get_state"}"#).unwrap(),
            )]),
        };
        let out = output.clone();

        let result = {
            let mut control = Control::new(base, &*provider, &*out, None);
            control.serve(&mut scripted).await
        };

        assert_eq!(result.expect("clean exit"), 0);
        let records = output.take();
        assert_eq!(event_types(&records), vec!["response".to_string()]);
        assert_eq!(responses(&records)[0]["success"], json!(true));
    });
}
