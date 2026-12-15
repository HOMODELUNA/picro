//! End-to-end tests for credential resolution and the OpenAI-compatible
//! streaming provider.
//!
//! Every test talks to a local `wiremock` server or a recorded SSE fixture; no
//! real provider is contacted and no API key is needed.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::time::Duration;

use futures::StreamExt;
use picro::config::auth::{self, AuthFile, CredentialSource, Credentials};
use picro::config::secret::{CommandCache, MapEnv};
use picro::model::{Api, Compat, Cost, Model, ThinkingLevel};
use picro::provider::http::MAX_ERROR_BODY;
use picro::provider::{
    ChatRequest, HttpProvider, Message, StopReason, StreamEvent, ToolDeclaration, Usage,
};
use serde_json::{Value, json};
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEXT_FIXTURE: &str = include_str!("fixtures/sse/openai-text.sse");
const THINKING_TOOLS_FIXTURE: &str = include_str!("fixtures/sse/openai-thinking-tools.sse");
const MULTILINE_FIXTURE: &str = include_str!("fixtures/sse/openai-multiline.sse");
const INTERRUPTED_FIXTURE: &str = include_str!("fixtures/sse/openai-interrupted.sse");

fn model(base_url: &str) -> Model {
    Model {
        provider: "openai".to_string(),
        id: "gpt-5.1".to_string(),
        name: "GPT-5.1".to_string(),
        api: Api::OpenAiCompletions,
        base_url: base_url.to_string(),
        api_key: None,
        headers: BTreeMap::new(),
        auth_header: None,
        reasoning: true,
        thinking_level_map: BTreeMap::new(),
        input: vec!["text".to_string()],
        cost: Cost::default(),
        context_window: 400_000,
        max_tokens: 1024,
        compat: Compat::default(),
        sampling_params: None,
        sampling_params_by_thinking_level: None,
    }
}

fn base_url(server: &MockServer) -> String {
    format!("{}/v1", server.uri())
}

fn credentials(api_key: Option<&str>) -> Credentials {
    Credentials {
        api_key: api_key.map(str::to_string),
        headers: BTreeMap::new(),
        source: if api_key.is_some() {
            CredentialSource::Cli
        } else {
            CredentialSource::None
        },
    }
}

fn request(model: Model, api_key: Option<&str>) -> ChatRequest {
    ChatRequest {
        model,
        credentials: credentials(api_key),
        messages: vec![
            Message::System {
                content: "sys".to_string(),
            },
            Message::User {
                content: "hi".to_string(),
            },
        ],
        tools: Vec::new(),
        thinking: ThinkingLevel::Off,
        retry: picro::config::settings::RetrySettings::default(),
    }
}

fn sse_template(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
}

async fn collect(mut stream: picro::provider::EventStream) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event);
    }
    events
}

async fn run(request: ChatRequest) -> Vec<StreamEvent> {
    let provider = HttpProvider::new().unwrap();
    let stream = provider.stream(&request).await.unwrap();
    collect(stream).await
}

#[tokio::test]
async fn streams_text_usage_and_done_from_a_recording() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_template(TEXT_FIXTURE))
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;

    assert_eq!(events[0], StreamEvent::Start);
    assert!(events.contains(&StreamEvent::TextDelta {
        index: 0,
        delta: "Hello".to_string()
    }));
    assert!(events.contains(&StreamEvent::TextEnd {
        index: 0,
        text: "Hello, world".to_string()
    }));
    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage {
                input: 21,
                output: 3,
                cache_read: 5,
                cache_write: 0,
                total_tokens: 24,
            },
            response_model: Some("gpt-5.1-2025".to_string()),
        })
    );
}

#[tokio::test]
async fn streams_thinking_and_multiple_tool_calls_over_crlf_with_comments() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_template(THINKING_TOOLS_FIXTURE))
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;

    let deltas = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ThinkingDelta { index, delta } => Some((*index, delta.as_str())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(deltas, [(0, "Let me "), (0, "check.")]);

    let text = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::TextEnd { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .expect("text end");
    assert_eq!(text, "Reading now.");

    let tool_calls = events
        .iter()
        .filter_map(|event| match event {
            StreamEvent::ToolCallEnd {
                id,
                name,
                arguments,
                ..
            } => Some((id.as_str(), name.as_str(), arguments.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        tool_calls,
        [
            ("call_a", "read", json!({ "path": "a.txt" })),
            ("call_b", "bash", json!({ "command": "ls" })),
        ]
    );

    assert_eq!(
        events.last(),
        Some(&StreamEvent::Done {
            stop_reason: StopReason::ToolUse,
            usage: Usage {
                input: 100,
                output: 20,
                cache_read: 0,
                cache_write: 0,
                total_tokens: 120,
            },
            response_model: Some("anthropic/claude-sonnet-4.5".to_string()),
        })
    );
}

#[tokio::test]
async fn accepts_multi_line_data_events() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_template(MULTILINE_FIXTURE))
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;
    assert!(events.contains(&StreamEvent::TextDelta {
        index: 0,
        delta: "split".to_string()
    }));
    assert!(events.iter().any(|event| matches!(
        event,
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            ..
        }
    )));
}

#[tokio::test]
async fn interrupted_streams_become_retryable_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_template(INTERRUPTED_FIXTURE))
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;
    assert!(events.contains(&StreamEvent::TextDelta {
        index: 0,
        delta: "half".to_string()
    }));
    match events.last() {
        Some(StreamEvent::Error {
            message, retryable, ..
        }) => {
            assert!(message.contains("before completion"), "{message}");
            assert!(retryable);
        }
        other => panic!("unexpected events: {other:?}"),
    }
}

#[tokio::test]
async fn http_errors_are_mapped_with_retryability_and_sanitized() {
    let cases = [
        (401, false, "invalid_api_key"),
        (403, false, "forbidden"),
        (404, false, "not_found"),
        (422, false, "invalid_request"),
        (408, true, "request_timeout"),
        (409, true, "conflict"),
        (429, true, "rate_limit_exceeded"),
        (500, true, "server_error"),
        (502, true, "bad_gateway"),
        (503, true, "unavailable"),
        (504, true, "gateway_timeout"),
    ];

    for (status, retryable, code) in cases {
        let server = MockServer::start().await;
        let body = format!(
            r#"{{"error":{{"message":"request failed for sk-leaked","type":"{code}","code":"{code}"}}}}"#
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;

        let events = run(request(model(&base_url(&server)), Some("sk-leaked"))).await;
        assert_eq!(events.len(), 1, "expected exactly one error event");
        match &events[0] {
            StreamEvent::Error {
                message,
                retryable: event_retryable,
                retry_after,
            } => {
                assert!(message.contains(&format!("HTTP {status}")), "{message}");
                assert!(!message.contains("sk-leaked"), "leaked key: {message}");
                assert!(message.contains("[redacted]"), "{message}");
                assert_eq!(*event_retryable, retryable);
                assert!(retry_after.is_none());
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}

#[tokio::test]
async fn retry_after_seconds_and_dates_survive_http_error_mapping() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "7")
                .set_body_string(r#"{"error":{"message":"slow down"}}"#),
        )
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;
    match &events[0] {
        StreamEvent::Error {
            retry_after: Some(delay),
            retryable: true,
            ..
        } => assert_eq!(*delay, Duration::from_secs(7)),
        other => panic!("unexpected event: {other:?}"),
    }

    let server = MockServer::start().await;
    let when = (chrono::Utc::now() + chrono::Duration::seconds(5)).to_rfc2822();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(503)
                .insert_header("retry-after", when.as_str())
                .set_body_string(r#"{"error":{"message":"busy"}}"#),
        )
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;
    match &events[0] {
        StreamEvent::Error {
            retry_after: Some(delay),
            retryable: true,
            ..
        } => {
            assert!(*delay > Duration::from_secs(1), "{delay:?}");
            assert!(*delay <= Duration::from_secs(5), "{delay:?}");
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[tokio::test]
async fn a_server_retry_after_is_capped_only_by_the_retry_policy() {
    let settings = picro::config::settings::RetrySettings {
        enabled: true,
        max_retries: 3,
        base_delay_ms: 1_000,
        max_agent_delay_ms: 2_000,
    };
    assert_eq!(
        picro::provider::retry::delay_for_attempt(&settings, 1, Some(Duration::from_secs(30))),
        Duration::from_secs(2)
    );
}

#[tokio::test]
async fn error_bodies_are_truncated_to_four_kibibytes() {
    let server = MockServer::start().await;
    let body = "x".repeat(MAX_ERROR_BODY * 4);
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(body))
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;
    match &events[0] {
        StreamEvent::Error { message, .. } => {
            assert!(message.len() <= MAX_ERROR_BODY + 64, "{}", message.len());
            assert!(message.ends_with('…'));
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[tokio::test]
async fn network_failures_are_retryable_errors() {
    // Bind an ephemeral port and release it so the connection is refused.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);

    let events = run(request(model(&format!("http://{address}/v1")), None)).await;
    match &events[0] {
        StreamEvent::Error {
            message,
            retryable: true,
            ..
        } => assert!(message.contains("cannot reach provider"), "{message}"),
        other => panic!("unexpected event: {other:?}"),
    }
}

#[tokio::test]
async fn sends_the_documented_request_shape() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-test"))
        .and(header("content-type", "application/json"))
        .and(header("x-extra", "from-models-json"))
        .and(body_json(json!({
            "model": "gpt-5.1",
            "messages": [
                { "role": "system", "content": "sys" },
                { "role": "user", "content": "hi" }
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "read",
                    "description": "Read a file",
                    "parameters": { "type": "object", "properties": {} }
                }
            }],
            "stream": true,
            "stream_options": { "include_usage": true },
            "max_tokens": 1024,
            "reasoning_effort": "high"
        })))
        .respond_with(sse_template(TEXT_FIXTURE))
        .mount(&server)
        .await;

    let mut model = model(&base_url(&server));
    model.compat.thinking_format = Some("openai".to_string());

    let mut request = request(model, Some("sk-test"));
    request.credentials.headers =
        BTreeMap::from([("X-Extra".to_string(), "from-models-json".to_string())]);
    request.tools = vec![ToolDeclaration {
        name: "read".to_string(),
        summary: "Read file contents".to_string(),
        description: "Read a file".to_string(),
        parameters: json!({ "type": "object", "properties": {} }),
    }];
    request.thinking = ThinkingLevel::High;

    let events = run(request).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::Done { .. }))
    );
}

#[tokio::test]
async fn auth_header_false_omits_the_authorization_header() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_template(TEXT_FIXTURE))
        .mount(&server)
        .await;

    let mut model = model(&base_url(&server));
    model.auth_header = Some(false);
    let _ = run(request(model, Some("sk-test"))).await;

    let requests = server.received_requests().await.expect("recorded requests");
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].headers.get("authorization").is_none(),
        "authorization must be omitted when authHeader is false"
    );
}

#[tokio::test]
async fn uses_auth_json_credentials_for_the_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer sk-from-auth"))
        .respond_with(sse_template(TEXT_FIXTURE))
        .mount(&server)
        .await;

    let auth =
        AuthFile::parse(r#"{ "openai": { "type": "api_key", "key": "!printf 'sk-from-auth'" } }"#)
            .unwrap();
    let model = model(&base_url(&server));
    let commands = CommandCache::new();
    let credentials = auth::resolve(
        &model,
        &auth::ResolveOptions {
            cli_api_key: None,
            auth: &auth,
            env: &MapEnv::from_pairs([("OPENAI_API_KEY", "sk-from-env")]),
            commands: &commands,
        },
    )
    .unwrap();
    assert_eq!(credentials.source, CredentialSource::AuthFile);

    let provider = HttpProvider::new().unwrap();
    let stream = provider
        .stream(&ChatRequest {
            model,
            credentials,
            messages: vec![Message::User {
                content: "hi".to_string(),
            }],
            tools: Vec::new(),
            thinking: ThinkingLevel::Off,
            retry: picro::config::settings::RetrySettings::default(),
        })
        .await
        .unwrap();
    let events = collect(stream).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::Done { .. }))
    );
}

#[tokio::test]
async fn invalid_base_urls_and_headers_are_config_errors() {
    let provider = HttpProvider::new().unwrap();

    let err = provider
        .stream(&request(model("not a url"), None))
        .await
        .err()
        .expect("invalid baseUrl must fail before the request");
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("invalid baseUrl"));

    let mut request = request(model("http://127.0.0.1:1/v1"), None);
    request.credentials.headers = BTreeMap::from([("Bad Header".to_string(), "value".to_string())]);
    let err = provider
        .stream(&request)
        .await
        .err()
        .expect("invalid header must fail before the request");
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("invalid header name"));
}

#[tokio::test]
async fn server_error_bodies_are_forwarded() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(500)
                .set_body_json(json!({ "error": { "message": "overloaded" } })),
        )
        .mount(&server)
        .await;

    let events = run(request(model(&base_url(&server)), None)).await;
    match &events[0] {
        StreamEvent::Error { message, .. } => assert!(message.contains("overloaded")),
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn errors_never_expose_credentials_in_request_bodies() {
    // Guard for future error paths: the sanitizer is reachable from the public
    // module surface used by the provider transport.
    let sanitized =
        picro::provider::http::sanitize(r#"{"error":"sk-secret"}"#, &["sk-secret".to_string()]);
    assert_eq!(sanitized, r#"{"error":"[redacted]"}"#);

    let value: Value = serde_json::from_str(&sanitized).unwrap();
    assert_eq!(value["error"], json!("[redacted]"));
}
