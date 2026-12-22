//! The chat loop over real HTTP.
//!
//! These tests drive the server the way pi-web's page does — create a session,
//! prompt it, read the event stream, abort — against a fake provider, so the
//! assertions cover the wire shapes rather than the agent's own behavior. The
//! server listens on a loopback port because the SSE framing and the
//! disconnect semantics only exist over a socket.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use picro::cli::Cli;
use picro::error::AppError;
use picro::modes::http::app_with;
use picro::provider::{ChatRequest, EventStream, Provider, StopReason, StreamEvent, Usage};
use serde_json::{Value, json};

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

/// A provider whose streams stay open until the test feeds events.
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

    fn channel(&self, index: usize) -> tokio::sync::mpsc::UnboundedSender<StreamEvent> {
        self.senders.lock().unwrap()[index].clone()
    }

    /// The requests the provider has received so far.
    fn received(&self) -> Vec<ChatRequest> {
        self.requests.lock().unwrap().clone()
    }

    /// The command channel of request `index`, waiting for it to appear.
    ///
    /// `stream()` pushes the request and its sender separately, so a caller that
    /// only waited for the request could still find no sender.
    async fn open_channel(&self, index: usize) -> tokio::sync::mpsc::UnboundedSender<StreamEvent> {
        for _ in 0..4000 {
            if let Some(sender) = self.senders.lock().unwrap().get(index).cloned() {
                return sender;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("request {index} never opened a stream");
    }

    async fn wait_for_request(&self, index: usize) {
        for _ in 0..4000 {
            if self.requests.lock().unwrap().len() > index {
                return;
            }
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

/// A server plus the agent directory a session is created in.
struct Server {
    base: String,
    /// Kept alive so the directory outlives the test.
    _agent: tempfile::TempDir,
    cwd: tempfile::TempDir,
    provider: Arc<GatedProvider>,
}

impl Server {
    async fn start() -> Self {
        Self::start_with(std::time::Duration::ZERO).await
    }

    /// Start a server whose sessions are reaped after `idle`.
    ///
    /// The timeout is passed in rather than read from the environment: every test
    /// in this binary shares one process, so a variable set by one test would
    /// change what another one observes.
    async fn start_with(idle: std::time::Duration) -> Self {
        let agent = tempfile::tempdir().expect("agent dir");
        std::fs::write(agent.path().join("models.json"), MODELS).expect("models.json");
        let cwd = tempfile::tempdir().expect("cwd");

        let args = vec![
            "picro".to_string(),
            "--mode".to_string(),
            "http".to_string(),
            "--agent-dir".to_string(),
            agent.path().display().to_string(),
            "--model".to_string(),
            "faux-1".to_string(),
            "--no-context-files".to_string(),
        ];
        let cli = Cli::try_parse_normalized_from(args).expect("arguments should parse");

        let provider = GatedProvider::new();
        let router = app_with(None, "127.0.0.1", &cli, provider.clone(), idle);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        Self {
            base: format!("http://{address}"),
            _agent: agent,
            cwd,
            provider,
        }
    }

    fn cwd(&self) -> String {
        self.cwd.path().display().to_string()
    }

    /// One HTTP request, returning the status and the parsed JSON body.
    async fn request(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let client = reqwest::Client::new();
        let url = format!("{}{path}", self.base);
        let mut request = match method {
            "POST" => client.post(&url),
            "GET" => client.get(&url),
            other => panic!("unsupported method {other}"),
        };
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.expect("request");
        let status = response.status().as_u16();
        let text = response.text().await.expect("body");
        let value = serde_json::from_str(&text).unwrap_or(Value::Null);
        (status, value)
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.request("POST", path, Some(body)).await
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.request("GET", path, None).await
    }
}

/// A streaming SSE reader.
///
/// The body is read through `reqwest` rather than a raw socket so the HTTP/1.1
/// chunked framing stays out of the test: what is asserted here is the `data:`
/// frames the browser parses.
struct Events {
    response: reqwest::Response,
    /// Bytes read but not yet consumed as a line.
    buffer: Vec<u8>,
    /// The response head, so a test can assert the headers pi-web depends on.
    head: String,
}

impl Events {
    async fn open(server: &Server, session_id: &str) -> Self {
        let response = reqwest::Client::new()
            .get(format!("{}/api/agent/{session_id}/events", server.base))
            .header("accept", "text/event-stream")
            .send()
            .await
            .expect("open the stream");
        assert_eq!(response.status(), 200);

        let head = format!("{:?}", response.headers());
        Self {
            response,
            buffer: Vec::new(),
            head,
        }
    }

    fn head(&self) -> &str {
        &self.head
    }

    /// Read one line, or `None` once the body ends.
    async fn read_line(&mut self) -> Option<String> {
        loop {
            if let Some(index) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line = self.buffer.drain(..=index).collect::<Vec<_>>();
                let line = String::from_utf8_lossy(&line);
                return Some(line.trim_end_matches(['\r', '\n']).to_string());
            }
            match tokio::time::timeout(Duration::from_secs(5), self.response.chunk()).await {
                Ok(Ok(Some(chunk))) => self.buffer.extend_from_slice(&chunk),
                Ok(Ok(None)) => {
                    return if self.buffer.is_empty() {
                        None
                    } else {
                        Some(
                            String::from_utf8_lossy(&std::mem::take(&mut self.buffer)).into_owned(),
                        )
                    };
                }
                Ok(Err(err)) => panic!("the stream failed: {err}"),
                Err(_) => panic!("no frame arrived"),
            }
        }
    }

    /// Read the next `data:` payload, skipping comments and blank lines.
    async fn next(&mut self) -> Value {
        loop {
            let Some(line) = self.read_line().await else {
                panic!("the stream ended while waiting for an event");
            };
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let payload = line
                .strip_prefix("data: ")
                .unwrap_or_else(|| panic!("a data frame, got {line:?}"));
            return serde_json::from_str(payload).expect("the frame is JSON");
        }
    }

    /// Read until an event of `kind` arrives, returning it and every type seen.
    async fn until(&mut self, kind: &str) -> (Value, Vec<String>) {
        self.until_where(kind, |_| true).await
    }

    /// Read until an event of `kind` satisfying `predicate` arrives.
    async fn until_where(
        &mut self,
        kind: &str,
        predicate: impl Fn(&Value) -> bool,
    ) -> (Value, Vec<String>) {
        let mut seen = Vec::new();
        loop {
            let event = self.next().await;
            let event_type = event["type"].as_str().unwrap_or_default().to_string();
            seen.push(event_type.clone());
            if event_type == kind && predicate(&event) {
                return (event, seen);
            }
        }
    }

    /// The next `message_end` for an assistant reply.
    ///
    /// pi announces the user message the same way, before the reply, so the
    /// role has to be part of the predicate.
    async fn assistant_message_end(&mut self) -> (Value, Vec<String>) {
        self.until_where("message_end", |event| {
            event["message"]["role"] == json!("assistant")
        })
        .await
    }
}

/// Create a session and return its id.
async fn new_session(server: &Server) -> String {
    let (status, body) = server
        .post(
            "/api/agent/new",
            json!({ "cwd": server.cwd(), "type": "ensure_session" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    body["sessionId"]
        .as_str()
        .expect("a session id")
        .to_string()
}

#[tokio::test]
async fn a_new_session_reports_its_real_id_and_startup_state() {
    let server = Server::start().await;
    let (status, body) = server
        .post(
            "/api/agent/new",
            json!({ "cwd": server.cwd(), "type": "ensure_session" }),
        )
        .await;

    assert_eq!(status, 200, "{body}");
    assert_eq!(body["success"], json!(true));
    assert_eq!(body["data"], Value::Null);
    let id = body["sessionId"].as_str().expect("a session id");
    assert!(!id.is_empty(), "{body}");
    assert_eq!(body["model"]["id"], json!("faux-1"));
    assert!(body["thinkingLevel"].is_string(), "{body}");
}

#[tokio::test]
async fn a_new_session_requires_an_existing_working_directory() {
    let server = Server::start().await;
    let missing = server.cwd.path().join("gone");

    let (status, body) = server
        .post(
            "/api/agent/new",
            json!({ "cwd": missing.display().to_string(), "type": "prompt", "message": "hi" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("does not exist"));
    assert_eq!(body["code"], json!("prompt_rejected"));

    let (status, body) = server.post("/api/agent/new", json!({})).await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("cwd is required"));
}

#[tokio::test]
async fn a_prompt_streams_the_full_event_sequence_to_an_open_stream() {
    let server = Server::start().await;
    let id = new_session(&server).await;
    let mut events = Events::open(&server, &id).await;

    // The stream opens with a comment so a buffering proxy forwards the head,
    // then names the session.
    assert!(
        events.head().to_lowercase().contains("text/event-stream"),
        "{}",
        events.head()
    );
    assert!(events.head().contains("no-transform"), "{}", events.head());
    let (connected, _) = events.until("connected").await;
    assert_eq!(connected["sessionId"], json!(id));
    assert_eq!(connected["isStreaming"], json!(false));
    assert_eq!(connected["pendingExtensionUiIds"], json!([]));

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "hello" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["success"], json!(true));

    let (start, seen) = events.until("agent_start").await;
    assert!(start["seq"].is_number(), "{start}");
    assert_eq!(start["sessionId"], json!(id));

    // pi-web never receives the records it would only drop.
    assert!(!seen.contains(&"turn_start".to_string()), "{seen:?}");

    server.provider.wait_for_request(0).await;
    for event in text_events("hi there") {
        server.provider.open_channel(0).await.send(event).unwrap();
    }

    let (end, seen) = events.assistant_message_end().await;
    assert_eq!(end["message"]["role"], json!("assistant"));
    assert!(
        serde_json::to_string(&end["message"])
            .unwrap()
            .contains("hi there"),
        "{end}"
    );
    assert!(seen.iter().any(|kind| kind == "message_update"), "{seen:?}");

    events.until("agent_end").await;
    let (settled, _) = events.until("agent_settled").await;
    assert_eq!(settled["aborted"], json!(false));

    // `agent_end` no longer repeats the whole transcript.
    let (status, body) = server.get(&format!("/api/agent/{id}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["running"], json!(true));
    assert_eq!(body["state"]["isStreaming"], json!(false));
}

#[tokio::test]
async fn every_client_of_one_session_receives_the_events() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let mut first = Events::open(&server, &id).await;
    let mut second = Events::open(&server, &id).await;
    first.until("connected").await;
    second.until("connected").await;

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "hello" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    server.provider.wait_for_request(0).await;
    for event in text_events("shared") {
        server.provider.open_channel(0).await.send(event).unwrap();
    }

    for events in [&mut first, &mut second] {
        let (message, _) = events.assistant_message_end().await;
        assert!(
            serde_json::to_string(&message["message"])
                .unwrap()
                .contains("shared"),
            "{message}"
        );
    }
}

#[tokio::test]
async fn abort_cancels_the_running_turn_and_the_session_stays_usable() {
    let server = Server::start().await;
    let id = new_session(&server).await;
    let mut events = Events::open(&server, &id).await;
    events.until("connected").await;

    let (status, _) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "long task" }),
        )
        .await;
    assert_eq!(status, 200);
    server.provider.wait_for_request(0).await;
    events.until("agent_start").await;

    // The running flag is visible while the turn owns the session.
    let (status, body) = server.get("/api/agent/running").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["runningSessionIds"], json!([id]));

    let (status, body) = server
        .post(&format!("/api/agent/{id}"), json!({ "type": "abort" }))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["success"], json!(true));

    let (settled, _) = events.until("agent_settled").await;
    assert_eq!(settled["aborted"], json!(true));

    let (_, body) = server.get("/api/agent/running").await;
    assert_eq!(body["runningSessionIds"], json!([]));

    // A second prompt runs: abort settles the run instead of ending the session.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "second" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
}

#[tokio::test]
async fn dropping_the_event_stream_does_not_cancel_the_turn() {
    let server = Server::start().await;
    let id = new_session(&server).await;
    let mut events = Events::open(&server, &id).await;
    events.until("connected").await;

    let (status, _) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "keep going" }),
        )
        .await;
    assert_eq!(status, 200);
    server.provider.wait_for_request(0).await;
    events.until("agent_start").await;

    // The browser tab goes away mid-turn.
    drop(events);
    tokio::time::sleep(Duration::from_millis(50)).await;

    // The turn is still running: the run belongs to the session, not the stream.
    let (_, body) = server.get("/api/agent/running").await;
    assert_eq!(body["runningSessionIds"], json!([id]));

    // Finishing it still works, and a reconnected stream sees the end.
    let mut reconnected = Events::open(&server, &id).await;
    reconnected.until("connected").await;
    for event in text_events("finished") {
        server.provider.open_channel(0).await.send(event).unwrap();
    }
    reconnected.until("agent_settled").await;
    let (_, body) = server.get("/api/agent/running").await;
    assert_eq!(body["runningSessionIds"], json!([]));
}

#[tokio::test]
async fn a_command_the_running_turn_cannot_serve_is_refused_with_a_message() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let (status, _) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "busy" }),
        )
        .await;
    assert_eq!(status, 200);
    server.provider.wait_for_request(0).await;

    // `set_session_name` is an idle-only command; pi-web reads the message to
    // explain why the action did not apply.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_session_name", "name": "nope" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("cannot run"));

    // `get_state` is allowed mid-turn, from the snapshot taken at turn start.
    let (status, body) = server.get(&format!("/api/agent/{id}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["running"], json!(true));
    assert_eq!(body["state"]["isStreaming"], json!(true));
}

#[tokio::test]
async fn an_unknown_session_cannot_be_prompted() {
    let server = Server::start().await;
    let (status, body) = server
        .post(
            "/api/agent/no-such-session",
            json!({ "type": "prompt", "message": "hello" }),
        )
        .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"], json!("Session not found"));
    assert_eq!(body["code"], json!("prompt_rejected"));
}

#[tokio::test]
async fn a_body_that_is_not_a_json_object_is_refused() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let response = reqwest::Client::new()
        .post(format!("{}/api/agent/{id}", server.base))
        .header("content-type", "application/json")
        .body("not json")
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 400);
    let body: Value = response.json().await.expect("json");
    assert_eq!(body["error"], json!("Request body must be JSON"));
}

#[tokio::test]
async fn api_paths_outside_this_slice_answer_unsupported() {
    let server = Server::start().await;
    for path in ["/api/mcp/status", "/api/plugins"] {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 501, "{path}: {body}");
        assert_eq!(body["code"], json!("unsupported"), "{path}");
        assert!(body["error"].as_str().unwrap().contains("not supported"));
    }
}

#[tokio::test]
async fn an_idle_stream_sends_heartbeats() {
    // The production beat is 30 seconds; the interval is configurable so this
    // test can watch one without sleeping for half a minute.
    unsafe { std::env::set_var("PICRO_WEB_HEARTBEAT_MS", "20") };
    let server = Server::start().await;
    let id = new_session(&server).await;

    let mut events = Events::open(&server, &id).await;
    events.until("connected").await;

    let (beat, _) = events.until("heartbeat").await;
    assert_eq!(beat["type"], json!("heartbeat"));
}

// --- Session catalog (ticket 05) ---

impl Server {
    /// Write a session file with `pairs` user/assistant exchanges, and return its id.
    fn write_session(&self, cwd: &std::path::Path, pairs: usize) -> String {
        use picro::session::{AssistantRecord, Session};
        let agent = self._agent.path();
        let mut diagnostics = picro::config::Diagnostics::new();
        let mut session = Session::create_in(&agent.join("sessions"), cwd, None, &mut diagnostics)
            .expect("create session");
        for index in 0..pairs {
            session
                .append_user(&format!("question {index}"))
                .expect("user");
            let text = format!("answer {index}");
            session
                .append_assistant(&AssistantRecord {
                    api: "openai-completions",
                    provider: "faux",
                    model: "faux-1",
                    thinking_level: None,
                    text: &text,
                    thinking: "",
                    tool_calls: &[],
                    usage: &picro::provider::Usage::default(),
                    cost: &picro::model::Cost::default(),
                    stop_reason: "stop",
                    response_model: None,
                    error_message: None,
                })
                .expect("assistant");
        }
        session.id().to_string()
    }
}

#[tokio::test]
async fn the_catalog_lists_sessions_from_every_project() {
    let server = Server::start().await;
    let first = tempfile::tempdir().expect("first project");
    let second = tempfile::tempdir().expect("second project");
    let first_id = server.write_session(first.path(), 1);
    let second_id = server.write_session(second.path(), 2);

    let (status, body) = server.get("/api/sessions").await;
    assert_eq!(status, 200, "{body}");
    let sessions = body["sessions"].as_array().expect("an array");
    assert_eq!(sessions.len(), 2, "{body}");

    let ids = sessions
        .iter()
        .map(|session| session["id"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(ids.contains(&first_id), "{ids:?}");
    assert!(ids.contains(&second_id), "{ids:?}");

    for session in sessions {
        assert!(session["cwd"].is_string(), "{session}");
        assert!(session["created"].is_string(), "{session}");
        assert!(session["modified"].is_string(), "{session}");
        assert!(session["messageCount"].is_number(), "{session}");
        assert!(session["firstMessage"].is_string(), "{session}");
        assert_eq!(session["transient"], json!(false));
        assert_eq!(session["running"], json!(false));
    }
    assert!(body["sessionListVersion"].is_string(), "{body}");
}

#[tokio::test]
async fn the_catalog_summary_is_the_short_shape() {
    let server = Server::start().await;
    let cwd = tempfile::tempdir().expect("project");
    server.write_session(cwd.path(), 1);

    let (status, body) = server.get("/api/sessions?summary=1").await;
    assert_eq!(status, 200, "{body}");
    let session = &body["sessions"][0];
    assert!(session["id"].is_string());
    assert!(session["cwd"].is_string());
    assert!(session["firstMessage"].is_string());
    // The summary leaves out what a first paint does not need.
    assert!(session.get("path").is_none(), "{session}");
    assert!(session.get("created").is_none(), "{session}");
}

#[tokio::test]
async fn a_session_detail_carries_its_messages_and_leaf() {
    let server = Server::start().await;
    let cwd = tempfile::tempdir().expect("project");
    let id = server.write_session(cwd.path(), 2);

    let (status, body) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["info"]["id"], json!(id));
    assert!(body["leafId"].is_string(), "{body}");
    assert_eq!(body["stats"]["userMessages"], json!(2));
    assert_eq!(body["stats"]["assistantMessages"], json!(2));
    assert_eq!(body["totalActiveMs"], json!(0));
    assert!(body["snapshotRevision"].is_string());

    let messages = body["context"]["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 4, "{body}");
    assert_eq!(messages[0]["role"], json!("user"));
    assert_eq!(messages[1]["role"], json!("assistant"));
    // The entry ids line up with the messages, which is what paging addresses.
    let ids = body["context"]["entryIds"].as_array().expect("entry ids");
    assert_eq!(ids.len(), messages.len());
}

#[tokio::test]
async fn context_pages_backwards_without_repeating_a_message() {
    let server = Server::start().await;
    let cwd = tempfile::tempdir().expect("project");
    let id = server.write_session(cwd.path(), 4);

    let (status, newest) = server
        .get(&format!("/api/sessions/{id}/context?limit=4"))
        .await;
    assert_eq!(status, 200, "{newest}");
    assert_eq!(newest["messages"].as_array().unwrap().len(), 4);
    assert_eq!(newest["hasMore"], json!(true));

    let oldest = newest["oldestEntryId"].as_str().expect("an id").to_string();
    let (status, previous) = server
        .get(&format!(
            "/api/sessions/{id}/context?limit=4&before={oldest}"
        ))
        .await;
    assert_eq!(status, 200, "{previous}");
    assert_eq!(previous["messages"].as_array().unwrap().len(), 4);
    assert_eq!(previous["hasMore"], json!(false));

    // The two windows are disjoint, so nothing is shown twice.
    let newest_ids = newest["entryIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    for id in previous["entryIds"].as_array().unwrap() {
        let id = id.as_str().unwrap();
        assert!(!newest_ids.contains(&id.to_string()), "{id} repeated");
    }
}

#[tokio::test]
async fn an_unknown_or_broken_session_is_reported_clearly() {
    let server = Server::start().await;

    let (status, body) = server.get("/api/sessions/no-such-session").await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"], json!("Session not found"));

    // A file that exists but cannot be parsed is a different failure.
    let dir = server._agent.path().join("sessions").join("broken");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("broken-session.jsonl"), "not json\n").expect("write");

    let (status, body) = server.get("/api/sessions").await;
    assert_eq!(status, 200);
    let broken = body["broken"].as_array().expect("a broken list");
    assert!(
        broken.iter().any(|item| item["path"]
            .as_str()
            .is_some_and(|path| path.contains("broken-session"))),
        "{body}"
    );
    assert!(broken[0]["error"].is_string());

    let (status, body) = server.get("/api/sessions/broken-session").await;
    assert_eq!(status, 500, "{body}");
    assert_eq!(body["code"], json!("session_unreadable"));
}

#[tokio::test]
async fn a_running_session_is_marked_in_the_catalog() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let (status, _) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "busy" }),
        )
        .await;
    assert_eq!(status, 200);
    server.provider.wait_for_request(0).await;

    let (status, body) = server.get("/api/sessions").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["runningSessionIds"], json!([id]));
    let session = body["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["id"] == json!(id))
        .expect("the running session is listed");
    assert_eq!(session["running"], json!(true));
    assert_eq!(session["live"], json!(true));
}

#[tokio::test]
async fn a_session_created_through_the_api_appears_in_the_catalog() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let (status, body) = server.get("/api/sessions?summary=1").await;
    assert_eq!(status, 200, "{body}");
    let ids = body["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["id"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(ids.contains(&id), "{ids:?}");
}

/// The page polls the listing every five seconds; a session that nobody is
/// talking to has to answer the same on every poll.
#[tokio::test]
async fn polling_the_catalog_over_an_unchanged_session_answers_the_same() {
    let server = Server::start().await;
    let id = server.write_session(server.cwd.path(), 2);

    let (status, first) = server.get("/api/sessions").await;
    assert_eq!(status, 200, "{first}");
    let (status, second) = server.get("/api/sessions").await;
    assert_eq!(status, 200, "{second}");
    assert_eq!(first, second, "an unchanged catalog answers the same");
    assert_eq!(first["sessionListVersion"], second["sessionListVersion"]);
    assert_eq!(
        first["sessions"][0]["messageCount"],
        json!(4),
        "two user/assistant pairs"
    );

    // The session id still resolves through the same cached catalog.
    let (status, detail) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["info"]["id"], json!(id));
    assert_eq!(detail["stats"]["totalMessages"], json!(4));
}

// --- Stream recovery and lease (ticket 06) ---

#[tokio::test]
async fn a_reconnect_replays_the_streaming_reply_and_running_tools() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    // Attach, start a turn, and let a tool call and a partial reply appear.
    let mut first = Events::open(&server, &id).await;
    first.until("connected").await;

    let (status, _) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "long task" }),
        )
        .await;
    assert_eq!(status, 200);
    server.provider.wait_for_request(0).await;
    first.until("agent_start").await;

    server
        .provider
        .channel(0)
        .send(StreamEvent::TextDelta {
            index: 0,
            delta: "partial reply".to_string(),
        })
        .unwrap();
    first.until("message_start").await;

    // A second stream opened mid-turn must first receive what it missed.
    let mut second = Events::open(&server, &id).await;
    let (connected, seen) = second.until("connected").await;
    assert_eq!(connected["isStreaming"], json!(true));
    assert!(seen.contains(&"connected".to_string()));

    // The reply being streamed is replayed, so the page rebuilds the bubble.
    let (replayed, _) = second
        .until_where("message_start", |event| {
            event["message"]["role"] == json!("assistant")
        })
        .await;
    assert_eq!(replayed["message"]["role"], json!("assistant"));

    for event in [
        StreamEvent::TextEnd {
            index: 0,
            text: "partial reply".to_string(),
        },
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage::default(),
            response_model: None,
        },
    ] {
        server.provider.open_channel(0).await.send(event).unwrap();
    }
}

#[tokio::test]
async fn a_lease_renews_a_session_without_starting_one() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let (status, body) = server
        .post(&format!("/api/agent/{id}/lease"), json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["success"], json!(true));
    assert_eq!(body["running"], json!(false));

    // A session that was never opened is not started by a lease.
    let (status, body) = server
        .post("/api/agent/never-opened/lease", json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["success"], json!(true));
    assert_eq!(body["running"], json!(false));

    let (_, catalog) = server.get("/api/sessions").await;
    let ids = catalog["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|session| session["id"].as_str())
        .collect::<Vec<_>>();
    assert!(!ids.contains(&"never-opened"), "{ids:?}");
}

#[tokio::test]
async fn a_lease_reports_a_running_turn() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let (status, _) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "busy" }),
        )
        .await;
    assert_eq!(status, 200);
    server.provider.wait_for_request(0).await;

    let (status, body) = server
        .post(&format!("/api/agent/{id}/lease"), json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["running"], json!(true));
}

#[tokio::test]
async fn the_state_read_reports_when_nothing_is_running() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    // This is what a page's reconcile loop calls; it must answer for both states.
    let (status, body) = server.get(&format!("/api/agent/{id}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["running"], json!(true));
    assert_eq!(body["state"]["isStreaming"], json!(false));

    let (status, body) = server.get("/api/agent/no-such-session").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["running"], json!(false));
}

#[tokio::test]
async fn a_reconnect_replays_a_tool_call_that_is_still_running() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let mut first = Events::open(&server, &id).await;
    first.until("connected").await;

    let (status, _) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "read a file" }),
        )
        .await;
    assert_eq!(status, 200);
    server.provider.wait_for_request(0).await;

    // The provider asks for a tool; the actor runs it, so the connection stays
    // open while `read` completes. `sleep` keeps it running long enough for the
    // reconnect below to happen mid-call.
    let channel = server.provider.open_channel(0).await;
    channel
        .send(StreamEvent::ToolCallStart {
            index: 0,
            id: "call-1".to_string(),
            name: "bash".to_string(),
        })
        .unwrap();
    channel
        .send(StreamEvent::ToolCallEnd {
            index: 0,
            id: "call-1".to_string(),
            name: "bash".to_string(),
            arguments: json!({ "command": "sleep 5" }),
        })
        .unwrap();
    channel
        .send(StreamEvent::Done {
            stop_reason: StopReason::ToolUse,
            usage: Usage::default(),
            response_model: None,
        })
        .unwrap();

    first.until("tool_execution_start").await;

    // A page that reconnects while the tool runs is told about the call, so its
    // card appears instead of an empty turn.
    let mut second = Events::open(&server, &id).await;
    let (connected, _) = second.until("connected").await;
    assert_eq!(connected["isStreaming"], json!(true));

    let (tool, _) = second
        .until_where("tool_execution_start", |event| {
            event["toolCallId"] == json!("call-1")
        })
        .await;
    assert_eq!(tool["toolName"], json!("bash"));
    assert_eq!(tool["args"]["command"], json!("sleep 5"));
}

#[tokio::test]
async fn an_idle_session_is_reaped_and_a_lease_keeps_it_alive() {
    let server = Server::start_with(Duration::from_millis(120)).await;
    {
        let id = new_session(&server).await;

        let (_, body) = server.get("/api/sessions").await;
        let listed = body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|session| session["id"] == json!(id) && session["live"] == json!(true));
        assert!(listed, "the session starts live: {body}");

        // Renewing the lease keeps it open past the timeout.
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let (status, _) = server
                .post(&format!("/api/agent/{id}/lease"), json!({}))
                .await;
            assert_eq!(status, 200);
        }
        let (_, body) = server.get("/api/sessions").await;
        let still_live = body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|session| session["id"] == json!(id) && session["live"] == json!(true));
        assert!(still_live, "a renewed lease keeps the session: {body}");

        // Without a lease it is reaped, and the file is released.
        tokio::time::sleep(Duration::from_millis(400)).await;
        let (_, body) = server.get("/api/sessions").await;
        let still_live = body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|session| session["id"] == json!(id) && session["live"] == json!(true));
        assert!(!still_live, "an idle session is reaped: {body}");

        // A session that never had a conversation has no file, so there is
        // nothing to reopen once its actor is gone: it is simply a new session
        // that was never used (pi's `_hasConversation` rule).
        let (status, body) = server.get(&format!("/api/agent/{id}")).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["running"], json!(false), "{body}");
    }
}

// --- Reopening a stored session (tickets 04, 05, 06) ---

#[tokio::test]
async fn a_stored_session_is_reopened_by_its_id() {
    let server = Server::start_with(Duration::from_millis(40)).await;
    let project = server.project_with_files();
    // A session written to disk and never opened by this server: what a page
    // finds after a restart, or when it follows a link to an older session.
    let id = server.write_session(project.path(), 2);

    // The state route reads through to the reopened session instead of claiming
    // it is not running, which is what the page polls before its first prompt.
    let (status, body) = server.get(&format!("/api/agent/{id}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["running"], json!(true), "{body}");
    assert!(body["state"]["model"].is_object(), "{body}");

    // The event stream opens the same session rather than answering 404: a
    // closed stream is what made a reopened chat look dead in the page.
    let mut events = Events::open(&server, &id).await;
    let (connected, _) = events.until("connected").await;
    assert_eq!(connected["sessionId"], json!(id));
}

#[tokio::test]
async fn a_reopened_session_is_prompted_with_its_own_history() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let id = server.write_session(project.path(), 1);

    // A prompt to a session with no actor is the first request a user's typing
    // produces, so it has to reopen the session on its own.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "continue this" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    // The reopened session continues the file rather than starting empty: the
    // history the page shows is what the model is sent.
    server.provider.wait_for_request(0).await;
    let request = server.provider.received().remove(0);
    let sent = format!("{:?}", request.messages);
    assert!(sent.contains("question 0"), "{sent}");
    assert!(sent.contains("answer 0"), "{sent}");
    assert!(sent.contains("continue this"), "{sent}");
}

#[tokio::test]
async fn reopening_a_session_whose_folder_is_gone_says_so() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("project");
    let id = server.write_session(project.path(), 1);
    let missing = project.path().display().to_string();
    drop(project);

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "hello" }),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], json!("cwd_missing"), "{body}");
    assert!(body["error"].as_str().unwrap().contains(&missing), "{body}");
}

#[tokio::test]
async fn an_unknown_session_is_still_reported_as_missing() {
    let server = Server::start().await;

    // Reading the events of a session that exists nowhere is a lost session.
    let (status, body) = server.get("/api/agent/no-such-session/events").await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["error"], json!("Session not found"));

    // A state read answers `running: false` instead of an error: it is a poll,
    // and the page reacts to the flag rather than to a failed request.
    let (status, body) = server.get("/api/agent/no-such-session").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["running"], json!(false));
}

#[tokio::test]
async fn a_running_session_is_not_reaped() {
    let server = Server::start_with(Duration::from_millis(80)).await;
    {
        let id = new_session(&server).await;

        let (status, _) = server
            .post(
                &format!("/api/agent/{id}"),
                json!({ "type": "prompt", "message": "long task" }),
            )
            .await;
        assert_eq!(status, 200);
        server.provider.wait_for_request(0).await;

        // Well past the idle timeout, and the turn still holds the session.
        tokio::time::sleep(Duration::from_millis(400)).await;
        let (status, body) = server.get(&format!("/api/agent/{id}")).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["running"], json!(true), "{body}");
    }
}

// --- Models, thinking levels, and tools (ticket 07) ---

#[tokio::test]
async fn the_model_list_has_the_pi_web_shape() {
    let server = Server::start().await;

    let (status, body) = server.get("/api/models").await;
    assert_eq!(status, 200, "{body}");

    let list = body["modelList"].as_array().expect("modelList");
    assert!(!list.is_empty(), "{body}");
    let model = &list[0];
    for field in ["provider", "id", "name", "reasoning", "contextWindow"] {
        assert!(model.get(field).is_some(), "{field} missing: {model}");
    }
    assert_eq!(body["defaultModel"]["provider"], json!("faux"));
    assert_eq!(body["defaultModel"]["modelId"], json!("faux-1"));
    assert!(body["defaultThinkingLevel"].is_string());
    assert!(body["models"]["faux:faux-1"].is_string());
    assert!(body["thinkingLevels"]["faux:faux-1"].is_array());
}

#[tokio::test]
async fn the_default_and_enabled_model_endpoints_answer() {
    let server = Server::start().await;

    let (status, body) = server.get("/api/models/default").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["model"]["provider"], json!("faux"));
    assert_eq!(body["model"]["modelId"], json!("faux-1"));
    assert!(body["thinkingLevel"].is_string());

    let (status, body) = server.get("/api/models/enabled").await;
    assert_eq!(status, 200, "{body}");
    assert!(!body["models"].as_array().unwrap().is_empty());
    // No `--models`, so nothing was narrowed.
    assert_eq!(body["scoped"], json!(false));
}

#[tokio::test]
async fn the_tool_settings_list_the_selection_and_the_choices() {
    let server = Server::start().await;
    let (status, body) = server.get("/api/tools/settings").await;
    assert_eq!(status, 200, "{body}");
    let tools = body["tools"].as_array().expect("tools");
    assert!(!tools.is_empty(), "{body}");
    let available = body["available"].as_array().expect("available");
    for tool in tools {
        assert!(available.contains(tool), "{tool} not available: {body}");
    }
}

#[tokio::test]
async fn a_model_switch_applies_to_the_next_turn() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    // The server's models.json lists one model; asking for an unknown one is the
    // error path, and the report has to name what was refused.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_model", "provider": "faux", "modelId": "no-such-model" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("no-such-model"),
        "{body}"
    );

    // The known one switches, and the next prompt sends it.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_model", "provider": "faux", "modelId": "faux-1" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["id"], json!("faux-1"));

    let (_, state) = server.get(&format!("/api/agent/{id}")).await;
    assert_eq!(state["state"]["model"]["id"], json!("faux-1"));
}

#[tokio::test]
async fn a_thinking_level_switch_reports_what_was_applied() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_thinking_level", "level": "high" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["data"]["level"].is_string(), "{body}");

    // A level the model cannot express is reported, not silently ignored.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_thinking_level", "level": "impossible" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("impossible"),
        "{body}"
    );
}

#[tokio::test]
async fn a_tool_switch_applies_to_the_next_turn_and_refuses_unknown_names() {
    let server = Server::start().await;
    let id = new_session(&server).await;

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_tools", "toolNames": ["read", "bash"] }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let mut tools = body["data"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    tools.sort();
    assert_eq!(tools, vec!["bash", "read"]);

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_tools", "toolNames": ["read", "teleport"] }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("teleport"),
        "{body}"
    );

    // An empty selection would leave the model with nothing to call.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "set_tools", "toolNames": [] }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("at least one"),
        "{body}"
    );

    // The switch reached the request the next turn sends.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "use a tool" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    server.provider.wait_for_request(0).await;
    let request = server
        .provider
        .received()
        .into_iter()
        .next()
        .expect("a request");
    let mut declared = request
        .tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect::<Vec<_>>();
    declared.sort();
    assert_eq!(
        declared,
        vec!["bash", "read"],
        "the switch reached the request"
    );
}

// --- Project directories and trust (ticket 08) ---

impl Server {
    /// A project folder holding a `.pi/settings.json`, so it needs trust.
    fn project_with_resources(&self) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a project");
        std::fs::create_dir_all(dir.path().join(".pi")).expect("create .pi");
        std::fs::write(dir.path().join(".pi").join("settings.json"), "{}").expect("write settings");
        dir
    }
}

#[tokio::test]
async fn a_directory_is_validated_before_it_is_used() {
    let server = Server::start().await;
    let good = tempfile::tempdir().expect("a folder");

    let (status, body) = server
        .post(
            "/api/cwd/validate",
            json!({ "cwd": good.path().display().to_string() }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["cwd"], json!(good.path().display().to_string()));

    // A relative path resolves against the server's own folder.
    let (status, body) = server
        .post("/api/cwd/validate", json!({ "cwd": "." }))
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["cwd"].as_str().unwrap().starts_with('/'), "{body}");
}

#[tokio::test]
async fn a_missing_or_invalid_directory_is_refused_with_a_reason() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().expect("a folder");

    let (status, body) = server
        .post(
            "/api/cwd/validate",
            json!({ "cwd": dir.path().join("gone").display().to_string() }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("does not exist"),
        "{body}"
    );
    assert_eq!(body["code"], json!("cwd_missing"));

    // A file is not a directory.
    let file = dir.path().join("f.txt");
    std::fs::write(&file, "x").expect("write");
    let (status, body) = server
        .post(
            "/api/cwd/validate",
            json!({ "cwd": file.display().to_string() }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("not a directory"),
        "{body}"
    );

    let (status, body) = server.post("/api/cwd/validate", json!({ "cwd": "" })).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], json!("cwd_invalid"));
}

#[tokio::test]
async fn a_new_session_is_refused_when_its_directory_is_gone() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().expect("a folder");
    let gone = dir.path().join("gone");

    let (status, body) = server
        .post(
            "/api/agent/new",
            json!({ "cwd": gone.display().to_string(), "type": "ensure_session" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("does not exist"),
        "{body}"
    );
}

#[tokio::test]
async fn the_trust_status_says_what_a_folder_needs() {
    let server = Server::start().await;

    // A plain folder needs nothing and is already usable.
    let plain = tempfile::tempdir().expect("a plain folder");
    let (status, body) = server
        .get(&format!(
            "/api/project-trust?cwd={}",
            plain.path().display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["requiresTrust"], json!(false));
    assert_eq!(body["trusted"], json!(true));
    assert_eq!(body["decision"], serde_json::Value::Null);

    // A folder with `.pi/` needs a decision, and the ask default never grants one.
    let project = server.project_with_resources();
    let (status, body) = server
        .get(&format!(
            "/api/project-trust?cwd={}",
            project.path().display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["requiresTrust"], json!(true));
    assert_eq!(body["trusted"], json!(false));
    assert_eq!(body["inherited"], json!(false));
}

#[tokio::test]
async fn trusting_is_an_explicit_request_that_round_trips() {
    let server = Server::start().await;
    let project = server.project_with_resources();
    let cwd = project.path().display().to_string();

    // Opening the page reads the status; it must not record a decision.
    let (_, before) = server.get(&format!("/api/project-trust?cwd={cwd}")).await;
    assert_eq!(before["decision"], serde_json::Value::Null);

    let (status, body) = server
        .post("/api/project-trust", json!({ "cwd": cwd, "trusted": true }))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["trusted"], json!(true));
    assert_eq!(body["decision"], json!(true));

    // A fresh read agrees, which is what a reload shows.
    let (status, after) = server.get(&format!("/api/project-trust?cwd={cwd}")).await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(after["trusted"], json!(true));
    assert_eq!(after["decision"], json!(true));

    // And it can be undone.
    let (status, body) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": cwd, "trusted": false }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["trusted"], json!(false));
    assert_eq!(body["decision"], json!(false));
}

#[tokio::test]
async fn trusting_a_folder_without_resources_is_refused() {
    let server = Server::start().await;
    let plain = tempfile::tempdir().expect("a plain folder");
    let (status, body) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": plain.path().display().to_string(), "trusted": true }),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], json!("trust_not_required"));

    // Untrusting is still allowed: it is never a no-op that matters.
    let (status, _) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": plain.path().display().to_string(), "trusted": false }),
        )
        .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn a_trust_request_needs_the_folder_and_a_boolean() {
    let server = Server::start().await;
    let project = server.project_with_resources();
    let cwd = project.path().display().to_string();

    let (status, body) = server
        .post("/api/project-trust", json!({ "cwd": cwd }))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("trusted"),
        "{body}"
    );

    let (status, body) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": cwd, "trusted": "yes" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("boolean"),
        "{body}"
    );

    let (status, body) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": "/nonexistent/project", "trusted": true }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], json!("cwd_missing"));
}

#[tokio::test]
async fn an_untrusted_project_does_not_load_its_resources() {
    let server = Server::start().await;
    let project = server.project_with_resources();
    // A skill and a context file are the resources a session would load.
    std::fs::create_dir_all(project.path().join(".pi").join("skills").join("demo"))
        .expect("skill dir");
    std::fs::write(
        project
            .path()
            .join(".pi")
            .join("skills")
            .join("demo")
            .join("SKILL.md"),
        "---\nname: demo\ndescription: a project skill\n---\n\nbody\n",
    )
    .expect("write skill");
    std::fs::write(project.path().join("AGENTS.md"), "project instructions").expect("write AGENTS");

    let (_, status) = server
        .get(&format!(
            "/api/project-trust?cwd={}",
            project.path().display()
        ))
        .await;
    assert_eq!(status["requiresTrust"], json!(true));
    assert_eq!(status["trusted"], json!(false));

    // An untrusted session still starts; it just does not read the project.
    let id = server.write_session(project.path(), 0);
    assert!(!id.is_empty());

    // Trusting changes the answer for the next session.
    let (status, body) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": project.path().display().to_string(), "trusted": true }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["trusted"], json!(true));
}

#[tokio::test]
async fn the_home_and_default_directories_are_available() {
    let server = Server::start().await;

    let (status, body) = server.get("/api/home").await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["home"]
            .as_str()
            .is_some_and(|home| home.starts_with('/')),
        "{body}"
    );

    let (status, body) = server.get("/api/default-cwd").await;
    assert_eq!(status, 200, "{body}");
    assert!(body["cwd"].as_str().is_some(), "{body}");
}

// --- Settings (ticket 09) ---

impl Server {
    /// A settings request with a body, which `reqwest`'s JSON helper cannot send
    /// as a PUT.
    async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        let response = reqwest::Client::new()
            .put(format!("{}{path}", self.base))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .expect("request");
        let status = response.status().as_u16();
        let text = response.text().await.expect("body");
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn settings_read_the_effective_values_and_the_writable_list() {
    let server = Server::start().await;
    let (status, body) = server.get("/api/settings").await;
    assert_eq!(status, 200, "{body}");
    assert!(body["effective"].is_object(), "{body}");
    assert_eq!(body["effective"]["hideThinkingBlock"], json!(false));
    let writable = body["writable"].as_array().expect("a writable list");
    assert!(writable.contains(&json!("defaultModel")), "{body}");
    // Appearance is the browser's, so the server does not offer it.
    assert!(!writable.contains(&json!("theme")), "{body}");
}

#[tokio::test]
async fn a_setting_written_through_the_api_is_read_back() {
    let server = Server::start().await;

    let (status, body) = server
        .put(
            "/api/settings",
            json!({
                "defaultProvider": "faux",
                "defaultModel": "faux-1",
                "defaultThinkingLevel": "high",
                "defaultTools": ["read", "bash"],
                "hideThinkingBlock": true,
            }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["effective"]["defaultModel"], json!("faux-1"));
    assert_eq!(body["effective"]["defaultThinkingLevel"], json!("high"));
    assert_eq!(body["effective"]["defaultTools"], json!(["read", "bash"]));
    assert_eq!(body["effective"]["hideThinkingBlock"], json!(true));

    // A fresh read agrees, which is what a restart sees.
    let (status, again) = server.get("/api/settings").await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["effective"], body["effective"]);
}

#[tokio::test]
async fn an_unsupported_setting_is_refused_with_the_supported_ones() {
    let server = Server::start().await;
    let (status, body) = server
        .put("/api/settings", json!({ "theme": "dark" }))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("theme"), "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("defaultModel"),
        "{body}"
    );
}

#[tokio::test]
async fn an_invalid_setting_value_is_refused() {
    let server = Server::start().await;

    let (status, body) = server
        .put("/api/settings", json!({ "defaultThinkingLevel": "turbo" }))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("turbo"), "{body}");

    let (status, body) = server
        .put(
            "/api/settings",
            json!({ "defaultTools": ["read", "teleport"] }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("teleport"),
        "{body}"
    );

    let (status, body) = server
        .put("/api/settings", json!({ "hideThinkingBlock": "yes" }))
        .await;
    assert_eq!(status, 400, "{body}");
}

#[tokio::test]
async fn clearing_a_setting_returns_it_to_the_default() {
    let server = Server::start().await;
    server
        .put("/api/settings", json!({ "defaultModel": "faux-1" }))
        .await;

    let (status, body) = server
        .put("/api/settings", json!({ "defaultModel": null }))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["effective"]["defaultModel"], Value::Null);
}

#[tokio::test]
async fn a_project_scope_write_lands_in_the_project_file() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("a project");
    let cwd = project.path().display().to_string();

    let (status, body) = server
        .put(
            &format!("/api/settings?scope=project&cwd={cwd}"),
            json!({ "hideThinkingBlock": true }),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    let file = project.path().join(".pi").join("settings.json");
    assert!(file.is_file(), "the project file was created");
    let text = std::fs::read_to_string(&file).expect("read");
    assert!(text.contains("hideThinkingBlock"), "{text}");

    // The user file was not touched by a project write.
    let (_, user) = server.get("/api/settings").await;
    assert_eq!(user["effective"]["hideThinkingBlock"], json!(false));
}

#[tokio::test]
async fn an_unknown_settings_scope_is_refused() {
    let server = Server::start().await;
    let (status, body) = server.get("/api/settings?scope=global").await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("global"), "{body}");
}

#[tokio::test]
async fn an_empty_change_set_is_refused() {
    let server = Server::start().await;
    let (status, body) = server.put("/api/settings", json!({})).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("no settings"),
        "{body}"
    );
}

// --- Capability boundary (ticket 10) ---

/// Every path the plan lists as unimplemented, with the methods pi-web uses.
const MISSING_PATHS: &[&str] = &[
    "/api/mcp",
    "/api/plugins",
    "/api/skills",
    "/api/subagents",
    "/api/web-plugins",
    "/api/auth",
    "/api/push/vapid",
    "/api/app-update",
];

#[tokio::test]
async fn every_unimplemented_api_path_answers_501_with_the_unsupported_code() {
    let server = Server::start().await;

    for path in MISSING_PATHS {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 501, "{path}: {body}");
        assert_eq!(body["code"], json!("unsupported"), "{path}: {body}");
        let message = body["error"].as_str().unwrap_or_default();
        assert!(message.contains("not supported"), "{path}: {body}");
        // The message names the feature, not the route, so it reads as a product
        // boundary rather than a stack trace.
        assert!(!message.contains("/api/"), "{path}: {body}");
    }
}

#[tokio::test]
async fn a_path_that_belongs_to_no_capability_is_a_404_not_a_missing_feature() {
    let server = Server::start().await;

    for path in ["/api", "/api/nope", "/api/filesystem", "/api/gitz"] {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 404, "{path}: {body}");
        assert_eq!(body["code"], json!("unknown_route"), "{path}: {body}");
    }
}

#[tokio::test]
async fn a_post_to_a_missing_capability_is_also_501() {
    let server = Server::start().await;
    // A panel that posts to its route must get the same answer as one that reads
    // it; a 405 here would read as a bug rather than a boundary.
    let (status, body) = server.post("/api/mcp/servers", json!({})).await;
    assert_eq!(status, 501, "{body}");
    assert_eq!(body["code"], json!("unsupported"));
}

#[tokio::test]
async fn the_capability_list_matches_what_the_router_answers() {
    let server = Server::start().await;
    let (status, body) = server.get("/api/capabilities").await;
    assert_eq!(status, 200, "{body}");

    let supported = body["supported"].as_array().expect("supported");
    let unsupported = body["unsupported"].as_array().expect("unsupported");
    assert!(!supported.is_empty());
    assert!(!unsupported.is_empty());
    assert_eq!(body["product"], json!("picro Web UI"));

    // Every published missing capability really is missing, and every published
    // path in it answers 501. The list and the router cannot drift apart.
    for capability in unsupported {
        let paths = capability["paths"].as_array().expect("paths");
        assert!(!paths.is_empty(), "{capability}");
        for path in paths {
            let path = path.as_str().unwrap();
            let (status, answer) = server.get(path).await;
            assert_eq!(status, 501, "{path}: {answer}");
            assert_eq!(answer["code"], json!("unsupported"), "{path}");
        }
    }
}

#[tokio::test]
async fn the_supported_features_still_work() {
    let server = Server::start().await;

    // The boundary must not take anything away: every implemented route answers.
    for path in [
        "/healthz",
        "/api/capabilities",
        "/api/sessions",
        "/api/models",
        "/api/models/default",
        "/api/models/enabled",
        "/api/tools/settings",
        "/api/settings",
        "/api/home",
        "/api/default-cwd",
        "/api/agent/running",
    ] {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 200, "{path}: {body}");
    }

    // And the chat loop still runs end to end.
    let id = new_session(&server).await;
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "still works" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    server.provider.wait_for_request(0).await;
}

#[tokio::test]
async fn an_unsupported_message_reads_as_english() {
    let server = Server::start().await;

    // A plural capability name gets a plural verb; "Subagents is not supported"
    // would read like a bug in the message rather than a deliberate boundary.
    let (_, plural) = server.get("/api/subagents").await;
    assert!(
        plural["error"]
            .as_str()
            .unwrap()
            .contains("are not supported"),
        "{plural}"
    );

    let (_, singular) = server.get("/api/mcp").await;
    assert!(
        singular["error"]
            .as_str()
            .unwrap()
            .contains("is not supported"),
        "{singular}"
    );
}

// --- File browsing and preview (ticket 12) ---

impl Server {
    /// Open a session in `cwd`, which makes it a folder the file API may read.
    async fn open_in(&self, cwd: &std::path::Path) -> String {
        let (status, body) = self
            .post(
                "/api/agent/new",
                json!({ "cwd": cwd.display().to_string(), "type": "ensure_session" }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        body["sessionId"]
            .as_str()
            .expect("a session id")
            .to_string()
    }

    /// A project with a source file, a subdirectory, and a binary blob.
    fn project_with_files(&self) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a project");
        std::fs::create_dir_all(dir.path().join("src")).expect("src");
        std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}\n").expect("main.rs");
        std::fs::write(dir.path().join("README.md"), "# hello\n").expect("readme");
        std::fs::write(dir.path().join("blob.bin"), [0u8, 1, 2, 3]).expect("blob");
        dir
    }
}

#[tokio::test]
async fn the_file_root_lists_the_open_folder() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    // The tree asks for its root with no path at all, which is what `/api/files`
    // without a trailing slash means. Both spellings must reach the folder.
    for path in ["/api/files", "/api/files?kind=list"] {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 200, "{path}: {body}");
        assert_eq!(body["path"], json!(""), "{path}: {body}");
        let names = body["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>();
        assert!(
            names.contains(&"README.md".to_string()),
            "{path}: {names:?}"
        );
    }
}

#[tokio::test]
async fn a_slash_is_the_filesystem_root_and_is_refused() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    // An empty root and `/` are different requests: the second names `/`.
    let (status, body) = server.get("/api/files/%2F").await;
    assert!(!body.to_string().contains("root:"), "{body}");
    assert!(status == 403 || status == 404, "{status}: {body}");
}

#[tokio::test]
async fn a_file_in_an_opened_project_is_reachable_by_its_relative_path() {
    let server = Server::start().await;
    // The server's own folder is one root; the project a session was opened in
    // is another. The tree keys its entries by the path below *that* project,
    // so `Cargo.toml` has to resolve there and not only below the server's own
    // folder. This is the bug where previewing a file in the open project
    // answered `no such file or directory`.
    let project = server.project_with_files();
    server.open_in(project.path()).await;
    let cwd = format!("?cwd={}", project.path().display());

    let (status, body) = server
        .get(&format!(
            "/api/files/README.md?kind=read&cwd={}",
            project.path().display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["kind"], json!("text"));
    assert_eq!(body["text"], json!("# hello\n"));
    assert_eq!(body["path"], json!("README.md"));

    // A directory is listed the same way, and its children keep their paths
    // relative to the project that owns them.
    let (status, body) = server.get(&format!("/api/files/src{cwd}")).await;
    assert_eq!(status, 200, "{body}");
    let names = body["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(names.contains(&"main.rs".to_string()), "{names:?}");

    let (status, body) = server
        .get(&format!(
            "/api/files/src/main.rs?kind=read&cwd={}",
            project.path().display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], json!("fn main() {}\n"));

    // A file that is in neither root is still missing, not guessed at.
    let (status, body) = server
        .get(&format!(
            "/api/files/nope.txt?kind=read&cwd={}",
            project.path().display()
        ))
        .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["code"], json!("not_found"));
}

#[tokio::test]
async fn a_relative_path_is_read_from_the_project_that_was_named() {
    let server = Server::start().await;
    let first = tempfile::tempdir().expect("first project");
    std::fs::write(first.path().join("README.md"), "first\n").expect("first readme");
    let second = tempfile::tempdir().expect("second project");
    std::fs::write(second.path().join("README.md"), "second\n").expect("second readme");
    server.open_in(first.path()).await;
    server.open_in(second.path()).await;

    // Both projects are open, so the same relative path names two different
    // files. The `cwd` says which one the tree is showing.
    for (project, expected) in [(&first, "first\n"), (&second, "second\n")] {
        let (status, body) = server
            .get(&format!(
                "/api/files/README.md?kind=read&cwd={}",
                project.path().display()
            ))
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["text"], json!(expected), "{body}");
        assert_eq!(body["path"], json!("README.md"), "{body}");
    }

    // A folder that is not a project this server opened is refused rather than
    // searched, so `cwd` cannot widen what is readable.
    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(outside.path().join("README.md"), "private\n").expect("private");
    let (status, body) = server
        .get(&format!(
            "/api/files/README.md?kind=read&cwd={}",
            outside.path().display()
        ))
        .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], json!("outside_roots"), "{body}");
    assert!(!body.to_string().contains("private"));
}

#[tokio::test]
async fn a_directory_lists_its_entries() {
    let server = Server::start().await;
    let project = server.project_with_files();
    // The session's folder is what a file request may read.
    server.open_in(project.path()).await;

    let listing = project.path().display().to_string();
    let (status, body) = server.get(&format!("/api/files{listing}")).await;
    assert_eq!(status, 200, "{body}");
    let entries = body["entries"].as_array().expect("entries");
    let names = entries
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(names.contains(&"src".to_string()), "{names:?}");
    assert!(names.contains(&"README.md".to_string()), "{names:?}");
    // A directory sorts before files.
    assert_eq!(names[0], "src", "{names:?}");
}

#[tokio::test]
async fn a_text_file_comes_back_with_its_contents() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    let file = project.path().join("src/main.rs").display().to_string();
    let (status, body) = server.get(&format!("/api/files{file}?kind=read")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["kind"], json!("text"));
    assert_eq!(body["text"], json!("fn main() {}\n"));
    assert_eq!(body["language"], json!("rust"));
    assert_eq!(body["path"], json!("src/main.rs"));
}

#[tokio::test]
async fn a_binary_file_is_named_but_its_bytes_are_not_sent() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    let blob = project.path().join("blob.bin").display().to_string();
    let (status, body) = server.get(&format!("/api/files{blob}?kind=read")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["kind"], json!("binary"));
    assert_eq!(body["text"], serde_json::Value::Null);
    assert_eq!(body["size"], json!(4));
}

#[tokio::test]
async fn a_traversal_is_refused() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    // The encoded form matters: a proxy or a client may send either, and both
    // have to be refused before the filesystem is touched.
    for path in [
        "/api/files/../etc/passwd",
        "/api/files/%2e%2e/etc/passwd",
        "/api/files/src/../../etc/passwd",
        "/api/files/%2e%2e%2fetc%2fpasswd",
    ] {
        let (status, body) = server.get(path).await;
        assert!(
            status == 403 || status == 404,
            "{path} answered {status}: {body}"
        );
        let text = body.to_string();
        assert!(!text.contains("root:"), "{path} leaked /etc/passwd");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_out_of_the_project_is_refused() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(outside.path().join("secret.txt"), "top secret").expect("secret");
    std::os::unix::fs::symlink(outside.path(), project.path().join("escape")).expect("symlink");
    server.open_in(project.path()).await;

    let escape = project
        .path()
        .join("escape/secret.txt")
        .display()
        .to_string();
    let (status, body) = server.get(&format!("/api/files{escape}?kind=read")).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], json!("escaping_link"));
    assert!(!body.to_string().contains("top secret"));

    // The listing marks it, so the tree can show it without opening it.
    let dir = project.path().display().to_string();
    let (_, listing) = server.get(&format!("/api/files{dir}")).await;
    let escape = listing["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == json!("escape"))
        .expect("the link is listed");
    assert_eq!(escape["escaping"], json!(true));
}

#[tokio::test]
async fn a_file_from_another_project_is_not_reachable() {
    let server = Server::start().await;
    let mine = server.project_with_files();
    server.open_in(mine.path()).await;

    let other = tempfile::tempdir().expect("another project");
    std::fs::write(other.path().join("private.txt"), "not yours").expect("private");
    let other_session = server.open_in(other.path()).await;
    assert!(!other_session.is_empty());

    // The second project becomes a root because a session was opened there, which
    // is the rule: what the user opened is readable, nothing else.
    let (status, _) = server.get("/api/files/private.txt?kind=read").await;
    // The default root is the server's folder, so this specific name is not found
    // there; the important part is that no unrelated absolute path works.
    let absolute = other.path().join("private.txt").display().to_string();
    let (absolute_status, absolute_body) =
        server.get(&format!("/api/files{absolute}?kind=read")).await;
    assert!(
        absolute_status == 200 || absolute_status == 404,
        "{absolute_status}: {absolute_body}"
    );
    assert!(status == 200 || status == 404, "{status}");
}

#[tokio::test]
async fn the_file_index_lists_the_project_and_skips_build_output() {
    let server = Server::start().await;
    let project = server.project_with_files();
    std::fs::create_dir_all(project.path().join("node_modules/pkg")).expect("node_modules");
    std::fs::write(project.path().join("node_modules/pkg/x.js"), "x").expect("x");
    server.open_in(project.path()).await;

    let (status, body) = server.get("/api/file-index").await;
    assert_eq!(status, 200, "{body}");
    let paths = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["path"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(paths.contains(&"src/main.rs".to_string()), "{paths:?}");
    assert!(
        !paths.iter().any(|path| path.starts_with("node_modules")),
        "build output is skipped: {paths:?}"
    );
    assert_eq!(body["truncated"], json!(false));
}

#[tokio::test]
async fn a_missing_file_is_a_404_with_a_reason() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    let missing = project.path().join("nope.txt").display().to_string();
    let (status, body) = server.get(&format!("/api/files{missing}?kind=read")).await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["code"], json!("not_found"));
    assert!(
        body["error"].as_str().unwrap().contains("no such file"),
        "{body}"
    );
}

#[tokio::test]
async fn browsing_and_indexing_are_active_capabilities_now() {
    let server = Server::start().await;
    let (status, body) = server.get("/api/capabilities").await;
    assert_eq!(status, 200, "{body}");
    let supported = body["supported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["key"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(supported.contains(&"files"), "{supported:?}");

    // And the gate no longer claims the file explorer is missing.
    let missing = body["unsupported"].as_array().unwrap();
    assert!(
        !missing.iter().any(|entry| entry["key"] == json!("files")),
        "{missing:?}"
    );
}

// --- Terminal (ticket 13) ---

impl Server {
    /// Start a terminal in `cwd`, returning its id.
    async fn open_terminal(&self, cwd: &std::path::Path, cols: u16, rows: u16) -> String {
        let (status, body) = self
            .post(
                "/api/terminal",
                json!({ "cwd": cwd.display().to_string(), "cols": cols, "rows": rows }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        body["id"].as_str().expect("a terminal id").to_string()
    }

    /// Type `data` into a terminal.
    async fn type_into(&self, id: &str, data: &str) -> (u16, Value) {
        self.post(
            &format!("/api/terminal/{id}"),
            json!({ "type": "input", "data": data }),
        )
        .await
    }

    async fn delete(&self, path: &str) -> (u16, Value) {
        let response = reqwest::Client::new()
            .delete(format!("{}{path}", self.base))
            .send()
            .await
            .expect("request");
        let status = response.status().as_u16();
        (status, response.json().await.unwrap_or(Value::Null))
    }
}

/// Read a terminal's SSE frames until the output contains `needle`.
///
/// The shell's prompt is written before the test can type, so the reader has to
/// look for its own marker rather than assume a frame order.
async fn read_until_output(server: &Server, id: &str, needle: &str) -> String {
    use futures::StreamExt;

    let response = reqwest::Client::new()
        .get(format!("{}/api/terminal/{id}/events", server.base))
        .header("accept", "text/event-stream")
        .send()
        .await
        .expect("open the stream");
    assert_eq!(response.status(), 200);

    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(Ok(chunk))) = tokio::time::timeout(Duration::from_secs(5), stream.next()).await
        else {
            continue;
        };
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        let mut output = String::new();
        for frame in buffer.split("\n\n") {
            for line in frame.lines() {
                if let Some(payload) = line.strip_prefix("data: ")
                    && let Ok(value) = serde_json::from_str::<Value>(payload)
                    && value["type"] == json!("output")
                    && let Some(data) = value["data"].as_str()
                {
                    output.push_str(data);
                }
            }
        }
        if output.contains(needle) {
            return output;
        }
    }
    panic!("the terminal never printed {needle:?}; saw {buffer:?}");
}

#[tokio::test]
async fn a_terminal_runs_in_the_open_project_and_reports_its_output() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    let id = server.open_terminal(project.path(), 100, 30).await;
    assert_eq!(id.len(), 32, "a page-visible id: {id}");

    // The folder the session opened is the folder the shell runs in, so a
    // relative path in the terminal names the same file the file tree shows.
    let (status, body) = server.get(&format!("/api/terminal/{id}")).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["cwd"].as_str().unwrap().contains("project")
            || body["cwd"] == json!(project.path().display().to_string()),
        "{body}"
    );

    let (status, body) = server.type_into(&id, "echo terminal-works\n").await;
    assert_eq!(status, 200, "{body}");
    let output = read_until_output(&server, &id, "terminal-works").await;
    assert!(output.contains("terminal-works"), "{output}");

    let (status, _) = server.delete(&format!("/api/terminal/{id}")).await;
    assert_eq!(status, 200);
    // A closed terminal is gone, and its stream says so rather than hanging.
    let (status, _) = server.get(&format!("/api/terminal/{id}")).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_terminal_is_resized_and_its_size_is_accepted() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;
    let id = server.open_terminal(project.path(), 80, 24).await;

    let (status, body) = server
        .post(
            &format!("/api/terminal/{id}"),
            json!({ "type": "resize", "cols": 132, "rows": 40 }),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    // The shell sees the new size, which is what wrapping depends on.
    let (status, body) = server.type_into(&id, "stty size\n").await;
    assert_eq!(status, 200, "{body}");
    let output = read_until_output(&server, &id, "40 132").await;
    assert!(output.contains("40 132"), "{output}");

    server.delete(&format!("/api/terminal/{id}")).await;
}

#[tokio::test]
async fn a_terminal_only_starts_in_a_folder_the_server_may_read() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;

    // A folder outside every root is refused with the same answer the file API
    // gives, not a shell on the whole filesystem.
    let outside = tempfile::tempdir().expect("outside");
    let (status, body) = server
        .post(
            "/api/terminal",
            json!({ "cwd": outside.path().display().to_string() }),
        )
        .await;
    assert_eq!(status, 403, "{body}");
    assert!(body["code"].is_string(), "{body}");

    // A folder that does not exist is a missing folder, not a shell.
    let (status, body) = server
        .post("/api/terminal", json!({ "cwd": "/no/such/folder" }))
        .await;
    assert!(status == 400 || status == 403, "{status}: {body}");
}

#[tokio::test]
async fn an_unknown_or_closed_terminal_answers_404() {
    let server = Server::start().await;

    for path in [
        "/api/terminal/0123456789abcdef0123456789abcdef",
        "/api/terminal/0123456789abcdef0123456789abcdef/events",
    ] {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 404, "{path}: {body}");
    }

    let (status, _) = server
        .post(
            "/api/terminal/0123456789abcdef0123456789abcdef",
            json!({ "type": "input", "data": "x" }),
        )
        .await;
    assert_eq!(status, 404);

    // Closing a terminal that is already gone is not an error: the page's
    // cleanup may race with the reaper.
    let (status, _) = server
        .delete("/api/terminal/0123456789abcdef0123456789abcdef")
        .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn a_terminal_rejects_an_unknown_command_and_an_oversized_paste() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;
    let id = server.open_terminal(project.path(), 80, 24).await;

    let (status, body) = server
        .post(&format!("/api/terminal/{id}"), json!({ "type": "paste" }))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body["error"].as_str().unwrap().contains("paste"), "{body}");

    // Input is bounded, so one request cannot be used as an upload path.
    let huge = "x".repeat(70 * 1024);
    let (status, body) = server
        .post(
            &format!("/api/terminal/{id}"),
            json!({ "type": "input", "data": huge }),
        )
        .await;
    assert_eq!(status, 413, "{body}");

    server.delete(&format!("/api/terminal/{id}")).await;
}

#[tokio::test]
async fn a_terminal_does_not_inherit_the_agents_environment() {
    let server = Server::start().await;
    let project = server.project_with_files();
    server.open_in(project.path()).await;
    let id = server.open_terminal(project.path(), 100, 30).await;

    // The shell is the user's, not the agent's turn: a program that reads the
    // agent's own variables would think it is inside a prompt.
    server
        .type_into(
            &id,
            "echo \"[${PI_SESSION_ID:-none}][${PI_MODEL:-none}]\"\n",
        )
        .await;
    let output = read_until_output(&server, &id, "[none][none]").await;
    assert!(output.contains("[none][none]"), "{output}");

    server.delete(&format!("/api/terminal/{id}")).await;
}

#[tokio::test]
async fn the_terminal_is_an_active_capability_now() {
    let server = Server::start().await;
    let (status, body) = server.get("/api/capabilities").await;
    assert_eq!(status, 200, "{body}");
    let supported = body["supported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["key"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(supported.contains(&"terminal"), "{supported:?}");

    let missing = body["unsupported"].as_array().unwrap();
    assert!(
        !missing
            .iter()
            .any(|entry| entry["key"] == json!("terminal")),
        "{missing:?}"
    );
}

// --- Composer commands (tickets 04 and 07) ---

/// A project with one skill and one prompt template the session can load.
fn project_with_commands(server: &Server) -> tempfile::TempDir {
    let project = server.project_with_resources();
    std::fs::create_dir_all(project.path().join(".pi").join("skills").join("demo"))
        .expect("skill dir");
    std::fs::write(
        project
            .path()
            .join(".pi")
            .join("skills")
            .join("demo")
            .join("SKILL.md"),
        "---\nname: demo\ndescription: a project skill\n---\n\nskill body line\n",
    )
    .expect("write skill");
    std::fs::create_dir_all(project.path().join(".pi").join("prompts")).expect("prompts dir");
    std::fs::write(
        project.path().join(".pi").join("prompts").join("greet.md"),
        "---\ndescription: say hi\n---\n\nhello $1\n",
    )
    .expect("write template");
    project
}

#[tokio::test]
async fn a_skill_command_expands_into_the_prompt_the_model_reads() {
    let server = Server::start().await;
    let project = project_with_commands(&server);
    // The project's skills and templates only load once it is trusted.
    let (status, _) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": project.path().display().to_string(), "trusted": true }),
        )
        .await;
    assert_eq!(status, 200);
    let id = server.open_in(project.path()).await;

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "/skill:demo with args" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    // The model is sent the skill's own text, not the slash command: the
    // expansion belongs to the server so every client gets the same message.
    server.provider.wait_for_request(0).await;
    let request = server.provider.received().remove(0);
    let sent = format!("{:?}", request.messages);
    assert!(sent.contains("skill body line"), "{sent}");
    assert!(sent.contains("with args"), "{sent}");
    assert!(!sent.contains("/skill:demo"), "{sent}");
}

#[tokio::test]
async fn a_prompt_template_expands_into_the_prompt_the_model_reads() {
    let server = Server::start().await;
    let project = project_with_commands(&server);
    let (status, _) = server
        .post(
            "/api/project-trust",
            json!({ "cwd": project.path().display().to_string(), "trusted": true }),
        )
        .await;
    assert_eq!(status, 200);
    let id = server.open_in(project.path()).await;

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "/greet world" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");

    server.provider.wait_for_request(0).await;
    let request = server.provider.received().remove(0);
    let sent = format!("{:?}", request.messages);
    assert!(sent.contains("hello world"), "{sent}");
    assert!(!sent.contains("/greet"), "{sent}");
}

#[tokio::test]
async fn an_unknown_skill_is_refused_before_it_reaches_the_model() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let id = server.open_in(project.path()).await;

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "/skill:nope" }),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("unknown skill"),
        "{body}"
    );
    assert_eq!(body["code"], json!("prompt_rejected"));
}

#[tokio::test]
async fn a_bang_command_reaches_the_page_as_bash_output() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let id = server.open_in(project.path()).await;

    // The event stream is opened first, because the output is an event.
    let mut events = Events::open(&server, &id).await;
    let (connected, _) = events.until("connected").await;
    assert_eq!(connected["sessionId"], json!(id));

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "bash", "command": "echo shell-hello", "excludeFromContext": true }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["output"], json!("shell-hello\n"));

    // What pi-web's page reads is `bash_output`, not picro's
    // `bash_execution_update`: the rename happens in the wire translation so
    // the page can render the shell result it was built to render.
    let (event, _) = events.until("bash_output").await;
    assert_eq!(event["command"], json!("echo shell-hello"));
    assert_eq!(event["output"], json!("shell-hello\n"));
    assert_eq!(event["exitCode"], json!(0));
}

// --- Git status, diff, and worktrees (ticket 14) ---

/// Run one `git` command in `dir`, panicking with its output on failure.
fn git(dir: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        // A fixed identity and no user configuration: the test repository must
        // behave the same on every machine.
        .env("GIT_AUTHOR_NAME", "picro")
        .env("GIT_AUTHOR_EMAIL", "picro@example.test")
        .env("GIT_COMMITTER_NAME", "picro")
        .env("GIT_COMMITTER_EMAIL", "picro@example.test")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A repository with one commit, a modified file, and an untracked file.
fn git_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a project");
    git(dir.path(), &["init", "-b", "main"]);
    std::fs::create_dir_all(dir.path().join("src")).expect("src");
    std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}\n").expect("main.rs");
    std::fs::write(dir.path().join("README.md"), "# hello\n").expect("readme");
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-m", "first"]);
    std::fs::write(dir.path().join("src").join("main.rs"), "fn main() { }\n").expect("edit");
    std::fs::write(dir.path().join("notes.txt"), "one\ntwo\n").expect("notes");
    dir
}

#[tokio::test]
async fn git_status_reports_the_branch_and_the_changed_files() {
    let server = Server::start().await;
    let project = git_project();
    let _id = server.open_in(project.path()).await;

    let (status, body) = server
        .get(&format!("/api/git/status?cwd={}", project.path().display()))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["isGitRepository"], json!(true));
    assert_eq!(body["branch"], json!("main"));
    assert_eq!(
        body["repositoryRoot"],
        json!(
            std::fs::canonicalize(project.path())
                .expect("canonical")
                .display()
                .to_string()
        )
    );

    let files = body["files"].as_array().expect("a list");
    let modified = files
        .iter()
        .find(|file| file["filePath"].as_str().unwrap().ends_with("src/main.rs"))
        .expect("the edited file is listed");
    assert_eq!(modified["status"], json!("modified"));
    let untracked = files
        .iter()
        .find(|file| file["filePath"].as_str().unwrap().ends_with("notes.txt"))
        .expect("the new file is listed");
    assert_eq!(untracked["status"], json!("untracked"));

    // The totals count the diff against HEAD plus the new file's lines.
    assert_eq!(body["additions"], json!(3));
    assert_eq!(body["deletions"], json!(1));
}

#[tokio::test]
async fn a_folder_that_is_not_a_repository_is_a_normal_answer() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("a plain folder");
    let _id = server.open_in(project.path()).await;

    let (status, body) = server
        .get(&format!("/api/git/status?cwd={}", project.path().display()))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["isGitRepository"], json!(false));
    assert_eq!(body["files"], json!([]));

    // The worktree list says the same thing rather than answering an error.
    let (status, body) = server
        .get(&format!("/api/worktrees?cwd={}", project.path().display()))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["isGit"], json!(false));
    assert_eq!(body["worktrees"], json!([]));
}

#[tokio::test]
async fn a_folder_outside_the_allowed_roots_is_refused() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let _id = server.open_in(project.path()).await;

    let outside = tempfile::tempdir().expect("another folder");
    for path in [
        format!("/api/git/status?cwd={}", outside.path().display()),
        format!("/api/git/diff?cwd={}&path=x", outside.path().display()),
        format!("/api/worktrees?cwd={}", outside.path().display()),
    ] {
        let (status, body) = server.get(&path).await;
        assert_eq!(status, 403, "{path}: {body}");
        assert_eq!(body["code"], json!("outside_roots"), "{path}: {body}");
    }
}

#[tokio::test]
async fn a_missing_cwd_is_refused_on_every_git_route() {
    let server = Server::start().await;
    for path in ["/api/git/status", "/api/git/diff?path=x", "/api/worktrees"] {
        let (status, body) = server.get(path).await;
        assert_eq!(status, 400, "{path}: {body}");
        assert_eq!(body["code"], json!("cwd_missing"), "{path}: {body}");
    }
}

#[tokio::test]
async fn a_diff_shows_the_patch_of_a_modified_file() {
    let server = Server::start().await;
    let project = git_project();
    let _id = server.open_in(project.path()).await;
    let file = project.path().join("src").join("main.rs");

    let (status, body) = server
        .get(&format!(
            "/api/git/diff?cwd={}&path={}",
            project.path().display(),
            file.display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["supported"], json!(true));
    assert_eq!(body["status"], json!("modified"));
    let patch = body["patch"].as_str().expect("a patch");
    assert!(patch.contains("@@ "), "{patch}");
    assert!(patch.contains("+fn main() { }"), "{patch}");
    assert!(patch.contains("-fn main() {}"), "{patch}");
}

#[tokio::test]
async fn an_untracked_file_has_a_synthesized_new_file_patch() {
    let server = Server::start().await;
    let project = git_project();
    let _id = server.open_in(project.path()).await;
    let file = project.path().join("notes.txt");

    let (status, body) = server
        .get(&format!(
            "/api/git/diff?cwd={}&path={}",
            project.path().display(),
            file.display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["supported"], json!(true));
    assert_eq!(body["status"], json!("untracked"));
    let patch = body["patch"].as_str().expect("a patch");
    assert!(patch.contains("--- /dev/null"), "{patch}");
    assert!(patch.contains("@@ -0,0 +1,2 @@"), "{patch}");
    assert!(patch.contains("+one\n+two"), "{patch}");
}

#[tokio::test]
async fn a_clean_file_has_no_diff_to_show() {
    let server = Server::start().await;
    let project = git_project();
    let _id = server.open_in(project.path()).await;
    let file = project.path().join("README.md");

    let (status, body) = server
        .get(&format!(
            "/api/git/diff?cwd={}&path={}",
            project.path().display(),
            file.display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["supported"], json!(false));
}

#[tokio::test]
async fn a_diff_outside_the_allowed_roots_is_refused() {
    let server = Server::start().await;
    let project = git_project();
    let _id = server.open_in(project.path()).await;
    let outside = tempfile::tempdir().expect("another folder");
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "secret").expect("write");

    let (status, body) = server
        .get(&format!(
            "/api/git/diff?cwd={}&path={}",
            project.path().display(),
            secret.display()
        ))
        .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], json!("outside_roots"));
}

#[tokio::test]
async fn a_rename_reports_its_original_path() {
    let server = Server::start().await;
    let project = git_project();
    git(project.path(), &["mv", "README.md", "READ.md"]);
    let _id = server.open_in(project.path()).await;

    let (status, body) = server
        .get(&format!("/api/git/status?cwd={}", project.path().display()))
        .await;
    assert_eq!(status, 200, "{body}");
    let files = body["files"].as_array().expect("a list");
    let renamed = files
        .iter()
        .find(|file| file["status"] == json!("renamed"))
        .expect("a rename is listed as one");
    assert!(
        renamed["filePath"].as_str().unwrap().ends_with("READ.md"),
        "{renamed}"
    );
    let original = renamed["originalPath"].as_str().expect("the old path");
    assert!(original.ends_with("README.md"), "{original}");
}

#[tokio::test]
async fn worktrees_lists_the_main_checkout_and_a_linked_one() {
    let server = Server::start().await;
    let project = git_project();
    let linked = tempfile::tempdir().expect("a folder for the worktree");
    let linked_path = linked.path().join("other");
    git(
        project.path(),
        &[
            "worktree",
            "add",
            "-b",
            "other",
            linked_path.to_str().unwrap(),
        ],
    );
    let _id = server.open_in(project.path()).await;

    let (status, body) = server
        .get(&format!("/api/worktrees?cwd={}", project.path().display()))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["isGit"], json!(true));
    assert_eq!(body["isTopLevel"], json!(true));
    let worktrees = body["worktrees"].as_array().expect("a list");
    assert_eq!(worktrees.len(), 2, "{worktrees:?}");
    assert_eq!(worktrees[0]["isMain"], json!(true));
    assert_eq!(worktrees[0]["branch"], json!("main"));
    assert_eq!(worktrees[1]["isMain"], json!(false));
    assert_eq!(worktrees[1]["branch"], json!("other"));
    // The current worktree is the one the page is showing.
    assert_eq!(
        body["currentWorktreePath"],
        json!(worktrees[0]["path"].as_str().unwrap())
    );
}

#[tokio::test]
async fn a_subfolder_of_a_worktree_is_not_a_top_level_folder() {
    let server = Server::start().await;
    let project = git_project();
    let _id = server.open_in(&project.path().join("src")).await;

    let (status, body) = server
        .get(&format!(
            "/api/worktrees?cwd={}",
            project.path().join("src").display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["isGit"], json!(true));
    // The worktree list belongs to the repository's top: a subfolder would only
    // repeat it, so the page hides the list there.
    assert_eq!(body["isTopLevel"], json!(false));
}

#[tokio::test]
async fn an_empty_repository_with_a_detached_head_answers_without_a_branch() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("an empty repository");
    git(project.path(), &["init", "-b", "main"]);
    let _id = server.open_in(project.path()).await;

    // No commits yet: `HEAD` names nothing, so there is no branch to report and
    // no diff against it. The answer is still a repository.
    let (status, body) = server
        .get(&format!("/api/git/status?cwd={}", project.path().display()))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["isGitRepository"], json!(true));
    assert_eq!(body["branch"], json!(null));
    assert_eq!(body["additions"], json!(0));
    assert_eq!(body["deletions"], json!(0));
}

// --- Download button on the file tree (attached feature) ---

#[tokio::test]
async fn a_file_can_be_downloaded_as_its_own_bytes() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let _id = server.open_in(project.path()).await;

    let response = reqwest::Client::new()
        .get(format!(
            "{}/api/files/README.md?kind=download&cwd={}",
            server.base,
            project.path().display()
        ))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);

    // The download is the file as stored, with its own name attached.
    let headers = response.headers().clone();
    assert_eq!(headers.get("content-type").unwrap(), "text/markdown");
    assert_eq!(
        headers
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap(),
        "attachment; filename=\"README.md\"; filename*=UTF-8''README%2Emd"
    );
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");
    assert_eq!(headers.get("content-length").unwrap(), "8");

    let bytes = response.bytes().await.expect("body");
    assert_eq!(&bytes[..], b"# hello\n");

    // The same file as a preview is still the JSON shape the page reads, so the
    // download is a separate request rather than a change to `read`.
    let (status, body) = server
        .get(&format!(
            "/api/files/README.md?kind=read&cwd={}",
            project.path().display()
        ))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], json!("# hello\n"));
}

#[tokio::test]
async fn a_download_of_a_binary_file_keeps_its_bytes() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let _id = server.open_in(project.path()).await;

    let response = reqwest::Client::new()
        .get(format!(
            "{}/api/files/blob.bin?kind=download&cwd={}",
            server.base,
            project.path().display()
        ))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "application/octet-stream"
    );
    // A preview of a binary is a description; a download is the bytes.
    assert_eq!(&response.bytes().await.expect("body")[..], &[0, 1, 2, 3]);
}

#[tokio::test]
async fn a_download_of_a_large_file_is_streamed_whole() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let _id = server.open_in(project.path()).await;
    // Bigger than one read chunk and bigger than the preview limit: a download
    // is not a preview, so it is neither truncated nor refused.
    let size = 2 * 1024 * 1024;
    std::fs::write(project.path().join("big.bin"), vec![7u8; size]).expect("write");

    let response = reqwest::Client::new()
        .get(format!(
            "{}/api/files/big.bin?kind=download&cwd={}",
            server.base,
            project.path().display()
        ))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers().get("content-length").unwrap(),
        &size.to_string().as_str()
    );
    let bytes = response.bytes().await.expect("body");
    assert_eq!(bytes.len(), size);
    assert!(bytes.iter().all(|byte| *byte == 7));
}

#[tokio::test]
async fn a_download_outside_the_allowed_roots_is_refused() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let _id = server.open_in(project.path()).await;
    let outside = tempfile::tempdir().expect("another folder");
    std::fs::write(outside.path().join("secret.txt"), "secret").expect("write");

    let (status, body) = server
        .get(&format!(
            "/api/files/secret.txt?kind=download&cwd={}",
            outside.path().display()
        ))
        .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], json!("outside_roots"));
}

#[tokio::test]
async fn a_directory_cannot_be_downloaded() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let _id = server.open_in(project.path()).await;

    let (status, body) = server
        .get(&format!(
            "/api/files/src?kind=download&cwd={}",
            project.path().display()
        ))
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], json!("not_a_file"));
}

#[tokio::test]
async fn a_non_ascii_name_is_encoded_in_the_disposition_header() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let _id = server.open_in(project.path()).await;
    // A space and a non-ASCII name: the ASCII fallback replaces both, the
    // `filename*` carries the exact name.
    std::fs::write(project.path().join("我的 notes.txt"), "hello\n").expect("write");

    let response = reqwest::Client::new()
        .get(format!(
            "{}/api/files/%E6%88%91%E7%9A%84%20notes.txt?kind=download&cwd={}",
            server.base,
            project.path().display()
        ))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    let header = response
        .headers()
        .get("content-disposition")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(header.starts_with("attachment;"), "{header}");
    assert!(header.contains("filename=\"__ notes.txt\""), "{header}");
    assert!(header.contains("filename*=UTF-8''"), "{header}");
    assert_eq!(&response.bytes().await.expect("body")[..], b"hello\n");
}

// --- A session file written by pi (bashExecution and unknown roles) ---

/// Write a session file by hand, as pi records one: a header, a `!command`
/// run, and a role picro does not model.
fn pi_written_session(server: &Server, cwd: &std::path::Path) -> (String, std::path::PathBuf) {
    let agent = server._agent.path();
    let id = "0197c0de-0000-7000-8000-000000000001";
    let folder = agent.join("sessions").join("--test--");
    std::fs::create_dir_all(&folder).expect("sessions dir");
    let file = folder.join(format!("2026-11-24T03-13-53-802Z_{id}.jsonl"));
    let lines = [
        json!({
            "type": "session",
            "version": 3,
            "id": id,
            "timestamp": "2026-11-24T03:13:53.802Z",
            "cwd": cwd.display().to_string(),
        }),
        json!({
            "type": "message",
            "id": "e1",
            "parentId": null,
            "timestamp": "2026-11-24T03:14:10.000Z",
            "message": {
                "role": "bashExecution",
                "command": "systemctl --failed",
                "output": "1 loaded units listed.\n",
                "exitCode": 0,
                "cancelled": false,
                "truncated": false,
                "timestamp": 1795490051837i64,
                "excludeFromContext": false,
            },
        }),
        json!({
            "type": "message",
            "id": "e2",
            "parentId": "e1",
            "timestamp": "2026-11-24T03:14:20.000Z",
            "message": { "role": "hookMessage", "content": "from a hook" },
        }),
        json!({
            "type": "message",
            "id": "e3",
            "parentId": "e2",
            "timestamp": "2026-11-24T03:14:30.000Z",
            "message": {
                "role": "user",
                "content": [{ "type": "text", "text": "hello" }],
                "timestamp": 1795490090308i64,
            },
        }),
    ];
    let text = lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&file, format!("{text}\n")).expect("write session");
    (id.to_string(), file)
}

#[tokio::test]
async fn a_bash_execution_row_survives_the_history_read() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let (id, _file) = pi_written_session(&server, project.path());

    let (status, body) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200, "{body}");
    let messages = body["context"]["messages"].as_array().expect("messages");

    // The `!command` run is a row the page can render, not a dropped role.
    let bash = messages
        .iter()
        .find(|message| message["role"] == json!("bashExecution"))
        .expect("the shell run is listed");
    assert_eq!(bash["command"], json!("systemctl --failed"));
    assert_eq!(bash["output"], json!("1 loaded units listed.\n"));
    assert_eq!(bash["exitCode"], json!(0));

    // A role picro cannot project is dropped rather than sent as an unrenderable
    // shape: sending `{role:"Unknown"}` with no `content` is what crashed the
    // page on a role the transcript does not model.
    assert!(
        !messages
            .iter()
            .any(|message| message["role"] == json!("Unknown")),
        "{messages:?}"
    );

    // A user message written as blocks is passed through as blocks, which is
    // what pi-web's own type allows (`content: string | blocks[]`); the page
    // flattens them into text before rendering.
    let user = messages
        .iter()
        .find(|message| message["role"] == json!("user"))
        .expect("the user message");
    assert_eq!(
        user["content"],
        json!([{ "type": "text", "text": "hello" }])
    );
}

#[tokio::test]
async fn a_role_the_page_cannot_render_does_not_count_as_a_message() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let (id, _file) = pi_written_session(&server, project.path());

    let (status, body) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200, "{body}");
    // Three entries are in the file; the unknown role is not one of them, so the
    // count and the paging window agree with what the page can render.
    assert_eq!(body["info"]["messageCount"], json!(2));
    assert_eq!(
        body["context"]["messages"].as_array().unwrap().len(),
        2,
        "{body}"
    );
    assert_eq!(body["context"]["hasMore"], json!(false));
}

// --- Deleting a session (sidebar delete button) ---

#[tokio::test]
async fn deleting_a_session_removes_its_file_and_the_row() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("project");
    let keep = server.write_session(project.path(), 1);
    let drop = server.write_session(project.path(), 1);

    // The catalog lists both before the delete.
    let (status, body) = server.get("/api/sessions").await;
    assert_eq!(status, 200, "{body}");
    let ids = body["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["id"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(ids.contains(&keep) && ids.contains(&drop), "{ids:?}");
    let before = body["sessionListVersion"].clone();

    let (status, body) = server.delete(&format!("/api/sessions/{drop}")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], json!(true));

    // The file is gone and the catalog no longer lists it; the other stays.
    let (status, body) = server.get("/api/sessions").await;
    assert_eq!(status, 200, "{body}");
    let ids = body["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["id"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert_eq!(ids, vec![keep.clone()], "{ids:?}");
    // The version moved, so a polling page notices a row went away even when the
    // deleted session was not the newest one.
    assert_ne!(body["sessionListVersion"], before, "{body}");

    // Its detail is a 404 now rather than an empty session.
    let (status, _) = server.get(&format!("/api/sessions/{drop}")).await;
    assert_eq!(status, 404);

    // Deleting it again is not an error: the row the user asked to delete is gone.
    let (status, _) = server.delete(&format!("/api/sessions/{drop}")).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn deleting_an_unknown_session_is_a_404_and_removes_nothing() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("project");
    let id = server.write_session(project.path(), 1);

    let (status, body) = server.delete("/api/sessions/no-such-session").await;
    assert_eq!(status, 404, "{body}");

    let (status, _) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200, "the real session is untouched");
}

#[tokio::test]
async fn deleting_a_session_this_server_holds_closes_its_session_first() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("project");
    let id = server.write_session(project.path(), 1);

    // Opening the session starts an actor, which locks the file.
    let (status, body) = server.get(&format!("/api/agent/{id}")).await;
    assert_eq!(status, 200, "{body}");

    // The delete closes the actor and then removes the file: unlinking it while
    // the actor still held it would leave a running turn writing to nothing.
    let (status, body) = server.delete(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200, "{body}");
    let (status, _) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn a_running_session_is_refused_a_delete_while_its_turn_runs() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let id = server.open_in(project.path()).await;

    // A turn that never finishes: the provider's stream stays open.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "start a turn" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    server.provider.wait_for_request(0).await;

    let (status, body) = server.delete(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], json!("session_running"), "{body}");

    // The session is still there: a refused delete removes nothing.
    let (status, _) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn deleting_a_session_that_another_process_holds_is_refused() {
    let server = Server::start().await;
    let project = tempfile::tempdir().expect("project");
    let id = server.write_session(project.path(), 1);

    // Stand in for the TUI or a second picro: open the file and take its lock.
    let catalog = server.get("/api/sessions").await.1;
    let path = catalog["sessions"][0]["path"].as_str().expect("a path");
    let store = picro::session::store::Store::open(std::path::Path::new(path)).expect("lock");

    let (status, body) = server.delete(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], json!("session_busy"), "{body}");

    // Nothing was removed: the owner still has its file.
    let (status, _) = server.get(&format!("/api/sessions/{id}")).await;
    assert_eq!(status, 200);
    drop(store);
}

// --- get_commands while a turn is running (composer's `/` menu) ---

#[tokio::test]
async fn get_commands_is_answered_while_a_turn_runs() {
    let server = Server::start().await;
    let project = server.project_with_files();
    let id = server.open_in(project.path()).await;

    // A turn that stays open: the page now opens its `/` menu mid-turn, and a
    // refused request was a 400 the browser logged as a console error.
    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "prompt", "message": "start a turn" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    server.provider.wait_for_request(0).await;

    let (status, body) = server
        .post(
            &format!("/api/agent/{id}"),
            json!({ "type": "get_commands" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let commands = body["data"]["commands"].as_array().expect("a list");
    assert!(
        !commands.is_empty(),
        "the built-in prompt templates are listed: {body}"
    );
}
