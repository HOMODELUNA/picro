//! End-to-end print-mode tests driven by a faux provider.
//!
//! The provider seam is injected directly, so these tests never open a socket
//! or need an API key; `models.json` still comes from a temporary agent
//! directory so selection and credential resolution run for real.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Mutex;

use picro::cli::Cli;
use picro::config::Diagnostics;
use picro::error::AppError;
use picro::model::ThinkingLevel;
use picro::modes::print;
use picro::provider::{
    ChatRequest, EventStream, Message, Provider, StopReason, StreamEvent, Usage,
};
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

struct FauxProvider {
    events: Vec<StreamEvent>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl FauxProvider {
    fn new(events: Vec<StreamEvent>) -> Self {
        Self {
            events,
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
        self.requests.lock().unwrap().push(request.clone());
        let events = self.events.clone();
        Box::pin(async move { Ok(Box::pin(futures::stream::iter(events)) as EventStream) })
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
        "--agent-dir".to_string(),
        agent.display().to_string(),
        "--model".to_string(),
        "faux-1".to_string(),
    ];
    args.extend(extra.iter().map(|value| value.to_string()));
    Cli::try_parse_normalized_from(args).expect("arguments should parse")
}

fn run(cli: &Cli, stdin: Option<&str>, provider: &FauxProvider) -> (Result<i32, AppError>, String) {
    let mut diagnostics = Diagnostics::new();
    let mut out = Vec::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let result = runtime.block_on(print::run(
        cli,
        stdin.map(str::to_string),
        provider,
        &mut diagnostics,
        &mut out,
    ));
    (result, String::from_utf8(out).expect("utf-8 output"))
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

fn user_messages(request: &ChatRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .filter_map(|message| match message {
            Message::User { content } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

fn system_message(request: &ChatRequest) -> String {
    request
        .messages
        .iter()
        .find_map(|message| match message {
            Message::System { content } => Some(content.clone()),
            _ => None,
        })
        .expect("system message")
}

#[test]
fn a_text_turn_writes_only_the_assistant_text() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["--thinking", "high", "hi"]);
    let provider = FauxProvider::new(vec![
        StreamEvent::Start,
        StreamEvent::TextDelta {
            index: 0,
            delta: "Hel".to_string(),
        },
        StreamEvent::TextDelta {
            index: 0,
            delta: "lo".to_string(),
        },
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

    let (result, stdout) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "Hello\n");

    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.model.provider, "faux");
    assert!(request.tools.is_empty());
    assert_eq!(request.thinking, ThinkingLevel::High);
    assert_eq!(user_messages(request), ["hi"]);

    let system = system_message(request);
    assert!(system.contains("<tools>\n(none)\n\nAdditional tools may be available.\n</tools>"));
    assert!(system.contains("<rules>\n- Be concise in your responses\n"));
    assert!(system.contains("</docs>\n<cwd>"));
}

#[test]
fn thinking_never_reaches_stdout() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![
        StreamEvent::ThinkingDelta {
            index: 0,
            delta: "internal ".to_string(),
        },
        StreamEvent::ThinkingEnd {
            index: 0,
            thinking: "internal reasoning".to_string(),
            signature: None,
        },
        text_end("answer"),
        done(StopReason::Stop),
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "answer\n");
    assert!(!stdout.contains("internal"));
}

#[test]
fn a_provider_error_keeps_stdout_empty() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![
        text_end("partial"),
        StreamEvent::Error {
            message: "boom".to_string(),
            retryable: false,
        },
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("provider error: boom"));
    assert_eq!(stdout, "");
}

#[test]
fn a_length_stop_writes_the_text_and_fails() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("cut short"), done(StopReason::Length)]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("truncated"));
    assert_eq!(stdout, "cut short\n");
}

#[test]
fn a_tool_call_without_tools_is_an_error() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![
        StreamEvent::ToolCallEnd {
            index: 1,
            id: "call-1".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": "a.txt" }),
        },
        done(StopReason::ToolUse),
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("no tools are registered"));
    assert_eq!(stdout, "");
}

#[test]
fn a_stream_without_a_terminal_event_is_an_error() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![StreamEvent::TextDelta {
        index: 0,
        delta: "never finishes".to_string(),
    }]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("without a Done or Error event"));
    assert_eq!(stdout, "");
}

#[test]
fn aborted_exits_with_130() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![done(StopReason::Aborted)]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 130);
    assert_eq!(stdout, "");
}

#[test]
fn stdin_then_the_first_message_then_later_messages() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["first", "second", "third"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, stdout) = run(&cli, Some("from stdin\n"), &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "ok\n");

    let requests = provider.requests();
    assert_eq!(
        user_messages(&requests[0]),
        ["from stdin\n\nfirst", "second", "third"]
    );
}

#[test]
fn prompt_flags_replace_and_extend_the_system_prompt() {
    let agent = agent_dir();
    let cli = cli(
        agent.path(),
        &[
            "--system-prompt",
            "Custom preamble.",
            "--append-system-prompt",
            "Extra.",
            "hi",
        ],
    );
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let system = system_message(&provider.requests()[0]);
    assert!(system.starts_with("Custom preamble.\n<tools>"));
    assert!(system.contains("</docs>\n<addendum>\nExtra.\n</addendum>\n<cwd>"));
    assert!(!system.contains("You are a coding assistant"));
}

#[test]
fn a_missing_prompt_is_an_argument_error() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &[]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("no prompt provided"));
    assert_eq!(stdout, "");
    assert!(provider.requests().is_empty());
}

#[test]
fn file_arguments_are_not_implemented_yet() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["@notes.txt", "hi"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(
        err.to_string()
            .contains("@file arguments are not implemented")
    );
    assert_eq!(stdout, "");
    assert!(provider.requests().is_empty());
}
