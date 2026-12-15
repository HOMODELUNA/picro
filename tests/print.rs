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

/// CLI for tests that do not care about project context.
///
/// `--no-context-files` keeps the suite from picking up this repository's real
/// `AGENTS.md`.
fn cli(agent: &Path, extra: &[&str]) -> Cli {
    cli_with(agent, extra, true)
}

/// CLI that still discovers project context files, for the tests that assert on
/// that section.
fn cli_with_context_files(agent: &Path, extra: &[&str]) -> Cli {
    cli_with(agent, extra, false)
}

fn cli_with(agent: &Path, extra: &[&str], no_context_files: bool) -> Cli {
    cli_args(agent, extra, no_context_files, true)
}

/// CLI for tests that exercise session persistence.
fn cli_with_session(agent: &Path, session_dir: &Path, extra: &[&str]) -> Cli {
    let mut args = vec![
        "--session-dir".to_string(),
        session_dir.display().to_string(),
    ];
    args.extend(extra.iter().map(|value| value.to_string()));
    let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
    cli_args(agent, &refs, true, false)
}

fn cli_args(agent: &Path, extra: &[&str], no_context_files: bool, no_session: bool) -> Cli {
    let mut args = vec![
        "picro".to_string(),
        "--agent-dir".to_string(),
        agent.display().to_string(),
        "--model".to_string(),
        "faux-1".to_string(),
    ];
    if no_context_files {
        args.push("--no-context-files".to_string());
    }
    if no_session {
        // Existing tests care about prompts, tools, and output, not the file.
        args.push("--no-session".to_string());
    }
    // Keep the suite from picking up the user's real `~/.agents/skills`. The
    // skills test below builds its own CLI.
    args.push("--no-skills".to_string());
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

fn tool_call(id: &str, name: &str, arguments: serde_json::Value) -> StreamEvent {
    StreamEvent::ToolCallEnd {
        index: 0,
        id: id.to_string(),
        name: name.to_string(),
        arguments,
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
    assert_eq!(
        request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["read", "bash", "edit", "write"]
    );
    assert_eq!(request.thinking, ThinkingLevel::High);
    assert_eq!(user_messages(request), ["hi"]);

    let system = system_message(request);
    assert!(system.contains("<tools>\n- read: Read file contents"));
    assert!(system.contains("- bash: Execute bash commands (ls, grep, find, etc.)"));
    assert!(system.contains(
        "- edit: Make precise file edits with exact text replacement, including multiple disjoint edits in one call"
    ));
    assert!(system.contains("- write: Create or overwrite files"));
    // Declarations keep the long description; the prompt uses the summary.
    assert!(
        request.tools[0]
            .description
            .starts_with("Read the contents of a file.")
    );
    assert!(!system.contains("Read the contents of a file."));
    assert!(system.contains("\n\nAdditional tools may be available.\n</tools>"));
    assert!(system.contains("<rules>\n- Use bash for file operations like ls, rg, find\n"));
    assert!(system.contains("- Be concise in your responses\n"));
    assert!(system.contains("</docs>\n"));
    assert!(system.contains("<cwd>"));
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
            retry_after: None,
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
fn a_read_tool_call_is_executed_and_the_loop_continues() {
    let file = tempfile::tempdir().expect("file dir");
    let path = file.path().join("notes.txt");
    std::fs::write(&path, "alpha\nbeta\n").expect("write notes");
    let path_arg = path.display().to_string();

    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![
            tool_call("call-1", "read", serde_json::json!({ "path": path_arg })),
            done(StopReason::ToolUse),
        ],
        vec![text_end("all read"), done(StopReason::Stop)],
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "all read\n");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["read", "bash", "edit", "write"]
    );

    let messages = &requests[1].messages;
    assert_eq!(messages.len(), 4);
    assert!(matches!(messages[0], Message::System { .. }));
    assert_eq!(user_messages(&requests[1]), ["hi"]);
    match &messages[2] {
        Message::Assistant {
            content,
            tool_calls,
        } => {
            assert!(content.is_none());
            assert_eq!(tool_calls.len(), 1);
            assert_eq!(tool_calls[0].name, "read");
        }
        other => panic!("expected an assistant message, got {other:?}"),
    }
    match &messages[3] {
        Message::ToolResult {
            tool_call_id,
            name,
            content,
            is_error,
        } => {
            assert_eq!(tool_call_id, "call-1");
            assert_eq!(name, "read");
            assert_eq!(content, "alpha\nbeta");
            assert!(!is_error);
        }
        other => panic!("expected a tool result, got {other:?}"),
    }
}

#[test]
fn read_failures_are_results_not_process_failures() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![
            tool_call(
                "call-1",
                "read",
                serde_json::json!({ "path": "/definitely/not/here.txt" }),
            ),
            done(StopReason::ToolUse),
        ],
        vec![text_end("the file is missing"), done(StopReason::Stop)],
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "the file is missing\n");

    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    match &requests[1].messages[3] {
        Message::ToolResult {
            content, is_error, ..
        } => {
            assert!(content.contains("File not found"));
            assert!(is_error);
        }
        other => panic!("expected a tool result, got {other:?}"),
    }
}

#[test]
fn unknown_tools_and_bad_arguments_become_error_results() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![
            tool_call("call-1", "nope", serde_json::json!({})),
            tool_call("call-2", "read", serde_json::json!({ "path": 7 })),
            done(StopReason::ToolUse),
        ],
        vec![text_end("recovered"), done(StopReason::Stop)],
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "recovered\n");

    let messages = &provider.requests()[1].messages;
    match &messages[3] {
        Message::ToolResult { content, .. } => {
            assert!(content.contains("Unknown tool: nope"));
            assert!(content.contains("read, bash, edit, write"));
        }
        other => panic!("expected a tool result, got {other:?}"),
    }
    match &messages[4] {
        Message::ToolResult { content, .. } => {
            assert!(content.contains("Invalid arguments for tool read"));
        }
        other => panic!("expected a tool result, got {other:?}"),
    }
}

#[test]
fn parallel_tool_results_keep_the_call_order() {
    let files = tempfile::tempdir().expect("file dir");
    let first = files.path().join("first.txt");
    let second = files.path().join("second.txt");
    std::fs::write(&first, "one").expect("write first");
    std::fs::write(&second, "two").expect("write second");

    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![
            tool_call(
                "call-b",
                "read",
                serde_json::json!({ "path": second.display().to_string() }),
            ),
            tool_call(
                "call-a",
                "read",
                serde_json::json!({ "path": first.display().to_string() }),
            ),
            done(StopReason::ToolUse),
        ],
        vec![text_end("both read"), done(StopReason::Stop)],
    ]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let messages = &provider.requests()[1].messages;
    let results = messages
        .iter()
        .filter_map(|message| match message {
            Message::ToolResult {
                tool_call_id,
                content,
                ..
            } => Some((tool_call_id.as_str(), content.as_str())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results, [("call-b", "two"), ("call-a", "one")]);
}

#[test]
fn tool_selection_reaches_the_request_and_the_prompt() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["--tools", "read", "hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let request = &provider.requests()[0];
    assert_eq!(
        request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["read"]
    );
    let system = system_message(request);
    assert!(system.contains("<tools>\n- read: Read file contents"));
    assert!(!system.contains("- bash:"));
    assert!(!system.contains("- edit:"));
    assert!(!system.contains("- write:"));
    assert!(system.contains("- Use read to examine files instead of cat or sed."));
    assert!(!system.contains("Use bash for file operations"));
    assert!(!system.contains("Use edit for targeted changes"));
    assert!(!system.contains("Use write only for new files"));
}

#[test]
fn an_empty_tool_selection_starts_with_no_declarations() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["--no-tools", "hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let request = &provider.requests()[0];
    assert!(request.tools.is_empty());
    let system = system_message(request);
    assert!(system.contains("<tools>\n(none)\n\nAdditional tools may be available.\n</tools>"));
    assert!(!system.contains("Use bash for file operations"));
}

#[test]
fn excluded_tools_disappear_from_the_request() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["--exclude-tools", "b*,edit", "hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    assert_eq!(
        provider.requests()[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["read", "write"]
    );
}

#[test]
fn an_unknown_tool_name_is_an_argument_error() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["--tools", "read,bogus", "hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("unknown tool 'bogus'"));
    assert_eq!(stdout, "");
    assert!(provider.requests().is_empty());
}

#[test]
fn a_long_tool_loop_runs_to_the_end() {
    let file = tempfile::tempdir().expect("file dir");
    let path = file.path().join("notes.txt");
    std::fs::write(&path, "alpha").expect("write notes");

    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    // One round more than the old 32-round cap. picro has no round limit, so a
    // long task keeps going until the provider stops asking for tools.
    let rounds = 33;
    let mut scripts = (0..rounds)
        .map(|index| {
            vec![
                tool_call(
                    &format!("call-{index}"),
                    "read",
                    serde_json::json!({ "path": path.display().to_string() }),
                ),
                done(StopReason::ToolUse),
            ]
        })
        .collect::<Vec<_>>();
    scripts.push(vec![text_end("done"), done(StopReason::Stop)]);
    let provider = FauxProvider::scripted(scripts);

    let (result, stdout) = run(&cli, None, &provider);
    result.expect("the loop finishes when the provider stops asking for tools");
    assert!(stdout.contains("done"), "{stdout}");
    assert_eq!(provider.requests().len(), rounds + 1);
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
        ["from stdin\nfirst", "second", "third"]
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
    assert!(system.contains("</docs>\n<addendum>\nExtra.\n</addendum>\n"));
    assert!(system.contains("<cwd>"));
    assert!(!system.contains("You are a coding assistant"));
}

#[test]
fn agent_context_reaches_the_system_prompt() {
    let agent = agent_dir();
    std::fs::write(agent.path().join("AGENTS.md"), "Agent rules.\n").unwrap();
    let cli = cli_with_context_files(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let system = system_message(&provider.requests()[0]);
    let path = std::fs::canonicalize(agent.path().join("AGENTS.md")).unwrap();
    let block = format!(
        "<project_instructions path=\"{}\">\nAgent rules.\n</project_instructions>",
        path.display()
    );

    let section = system
        .find("</docs>\n<project_context>\nProject-specific instructions and guidelines:\n\n")
        .expect("project_context should follow docs");
    assert!(system[section..].contains(&block));
    assert!(system.contains("</project_context>\n<cwd>"));
}

/// CLI that loads skills, for the skills test only.
fn cli_with_skills(agent: &Path, extra: &[&str]) -> Cli {
    let mut args = vec![
        "picro".to_string(),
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

#[test]
fn skills_reach_the_system_prompt_and_no_skills_disables_them() {
    let agent = agent_dir();
    let skill = agent.path().join("skills/alpha/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(
        &skill,
        "---\nname: alpha\ndescription: Alpha skill.\n---\n\nDo alpha things.\n",
    )
    .unwrap();

    let with_skills = cli_with_skills(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);
    let (result, _) = run(&with_skills, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let system = system_message(&provider.requests()[0]);
    assert!(system.contains("<skills>\nThe following skills provide specialized instructions"));
    assert!(system.contains("<name>alpha</name>"));
    assert!(system.contains("<description>Alpha skill.</description>"));
    assert!(system.contains("</skills>\n<cwd>"));

    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);
    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert!(!system_message(&provider.requests()[0]).contains("<skills>"));
}

#[test]
fn no_context_files_removes_the_project_context_section() {
    let agent = agent_dir();
    std::fs::write(agent.path().join("AGENTS.md"), "Agent rules.\n").unwrap();
    let cli = cli_with_context_files(agent.path(), &["-nc", "hi"]);
    let provider = FauxProvider::new(vec![text_end("ok"), done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let system = system_message(&provider.requests()[0]);
    assert!(!system.contains("<project_context>"));
    assert!(!system.contains("Agent rules."));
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
fn file_arguments_become_text_blocks_in_the_first_message() {
    let agent = agent_dir();
    let files = tempfile::tempdir().expect("file dir");
    let notes = files.path().join("notes.txt");
    std::fs::write(&notes, "hello").unwrap();

    let arg = format!("@{}", notes.display());
    let cli = cli(agent.path(), &[&arg, "hi"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let request = &provider.requests()[0];
    assert_eq!(
        user_messages(request),
        [format!(
            "<file name=\"{}\">\nhello\n</file>\nhi",
            notes.display()
        )]
    );
}

#[test]
fn stdin_file_blocks_and_the_first_positional_keep_the_spec_order() {
    let agent = agent_dir();
    let files = tempfile::tempdir().expect("file dir");
    let notes = files.path().join("notes.txt");
    std::fs::write(&notes, "hello").unwrap();

    let arg = format!("@{}", notes.display());
    let cli = cli(agent.path(), &[&arg, "first", "second"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, _) = run(&cli, Some("piped\n"), &provider);
    assert_eq!(result.unwrap(), 0);

    assert_eq!(
        user_messages(&provider.requests()[0]),
        [
            format!(
                "piped\n<file name=\"{}\">\nhello\n</file>\nfirst",
                notes.display()
            ),
            "second".to_string()
        ]
    );
}

#[test]
fn empty_file_arguments_are_skipped() {
    let agent = agent_dir();
    let files = tempfile::tempdir().expect("file dir");
    let empty = files.path().join("empty.txt");
    std::fs::write(&empty, "").unwrap();

    let arg = format!("@{}", empty.display());
    let cli = cli(agent.path(), &[&arg, "hi"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(user_messages(&provider.requests()[0]), ["hi"]);
}

#[test]
fn a_missing_file_argument_fails_before_the_run() {
    let agent = agent_dir();
    let files = tempfile::tempdir().expect("file dir");
    let missing = files.path().join("missing.txt");

    let arg = format!("@{}", missing.display());
    let cli = cli(agent.path(), &[&arg, "hi"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert!(err.to_string().contains("file not found"));
    assert!(err.to_string().contains(&missing.display().to_string()));
    assert_eq!(stdout, "");
    assert!(provider.requests().is_empty());
}

#[test]
fn image_file_arguments_are_rejected_with_the_spec_message() {
    let agent = agent_dir();
    let files = tempfile::tempdir().expect("file dir");
    let image = files.path().join("image.png");
    std::fs::write(
        &image,
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13],
    )
    .unwrap();

    let arg = format!("@{}", image.display());
    let cli = cli(agent.path(), &[&arg, "hi"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert_eq!(err.to_string(), "picro: image input is not supported");
    assert_eq!(stdout, "");
    assert!(provider.requests().is_empty());
}

#[test]
fn double_dash_allows_a_message_that_starts_with_a_dash() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["--", "-hello"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(user_messages(&provider.requests()[0]), ["-hello"]);
}

#[test]
fn at_arguments_are_not_sent_as_message_text() {
    let agent = agent_dir();
    let files = tempfile::tempdir().expect("file dir");
    let notes = files.path().join("notes.txt");
    std::fs::write(&notes, "hello").unwrap();

    let arg = format!("@{}", notes.display());
    let cli = cli(agent.path(), &[&arg, "hi"]);
    let provider = FauxProvider::new(vec![done(StopReason::Stop)]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    let messages = user_messages(&provider.requests()[0]);
    assert_eq!(messages.len(), 1);
    assert!(!messages[0].contains(&format!("@{}", notes.display())));
}

// ---------------------------------------------------------------------------
// Session persistence (spec section 10)
// ---------------------------------------------------------------------------

fn session_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = std::fs::read_dir(dir)
        .expect("session directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect::<Vec<_>>();
    files.sort();
    files
}

fn session_lines(path: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(path)
        .expect("session file")
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON line"))
        .collect()
}

fn messages_with_role<'a>(
    lines: &'a [serde_json::Value],
    role: &str,
) -> Vec<&'a serde_json::Value> {
    lines
        .iter()
        .filter(|line| line["type"] == "message" && line["message"]["role"] == role)
        .collect()
}

#[test]
fn a_run_persists_a_pi_v3_session_by_default() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let cli = cli_with_session(agent.path(), sessions.path(), &["--name", "my run", "hi"]);
    let provider = FauxProvider::new(vec![
        text_end("Hello"),
        StreamEvent::Done {
            stop_reason: StopReason::Stop,
            usage: Usage {
                input: 7,
                output: 2,
                total_tokens: 9,
                ..Usage::default()
            },
            response_model: Some("faux-1-2026".to_string()),
        },
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "Hello\n");

    let files = session_files(sessions.path());
    assert_eq!(files.len(), 1);
    let name = files[0].file_name().unwrap().to_string_lossy().to_string();
    assert!(name.ends_with(".jsonl"));
    assert!(!name.trim_end_matches(".jsonl").contains([':', '.']));

    let lines = session_lines(&files[0]);
    let header = &lines[0];
    assert_eq!(header["type"], "session");
    assert_eq!(header["version"], 3);
    assert_eq!(
        header["cwd"].as_str().unwrap(),
        std::env::current_dir().unwrap().display().to_string()
    );
    assert!(name.ends_with(&format!("_{}.jsonl", header["id"].as_str().unwrap())));

    // session_info comes right after the header, before the system entry.
    assert_eq!(lines[1]["type"], "session_info");
    assert_eq!(lines[1]["name"], "my run");

    // The first system entry carries every section and every tool declaration.
    let system = &lines[2]["message"];
    assert_eq!(system["role"], "system");
    assert_eq!(system["content"], "");
    let section_keys = system["sections"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    for key in ["preamble", "tools", "rules", "docs", "cwd"] {
        assert!(section_keys.iter().any(|value| value == key), "{key}");
    }
    assert_eq!(system["toolsAdded"].as_array().unwrap().len(), 4);
    for tool in system["toolsAdded"].as_array().unwrap() {
        assert!(tool.get("name").is_some());
        assert!(tool.get("description").is_some());
        assert!(tool.get("parameters").is_some());
        assert!(tool.get("summary").is_none());
    }

    let user = &lines[3]["message"];
    assert_eq!(user["role"], "user");
    assert_eq!(user["content"], "hi");
    assert!(user["timestamp"].is_i64());

    let assistant = &lines[4]["message"];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["api"], "openai-completions");
    assert_eq!(assistant["provider"], "faux");
    assert_eq!(assistant["model"], "faux-1");
    assert_eq!(assistant["responseModel"], "faux-1-2026");
    assert_eq!(assistant["stopReason"], "stop");
    assert_eq!(assistant["content"][0]["type"], "text");
    assert_eq!(assistant["content"][0]["text"], "Hello");
    assert_eq!(assistant["usage"]["input"], 7);
    assert_eq!(assistant["usage"]["totalTokens"], 9);
    assert_eq!(assistant["usage"]["cost"]["total"], 0.0);
    assert!(assistant["timestamp"].is_i64());

    // Usage lives on the assistant message; pi totals it from there.
    assert_eq!(lines.len(), 5);
    assert_eq!(
        lines.iter().filter(|line| line["type"] == "usage").count(),
        0
    );

    // Every entry is an 8-character hex ID in one linear parent chain.
    for (index, line) in lines.iter().enumerate().skip(1) {
        let id = line["id"].as_str().unwrap();
        assert_eq!(id.len(), 8);
        assert!(id.chars().all(|character| character.is_ascii_hexdigit()));
        let expected_parent = if index == 1 {
            None
        } else {
            Some(lines[index - 1]["id"].as_str().unwrap())
        };
        assert_eq!(line["parentId"].as_str(), expected_parent, "line {index}");
    }
}

#[test]
fn continue_sends_the_persisted_history() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");

    let first = cli_with_session(agent.path(), sessions.path(), &["first"]);
    let provider = FauxProvider::new(vec![text_end("one"), done(StopReason::Stop)]);
    let (result, stdout) = run(&first, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "one\n");

    let second = cli_with_session(agent.path(), sessions.path(), &["--continue", "second"]);
    let provider = FauxProvider::new(vec![text_end("two"), done(StopReason::Stop)]);
    let (result, stdout) = run(&second, None, &provider);
    assert_eq!(result.unwrap(), 0);
    assert_eq!(stdout, "two\n");

    let request = &provider.requests()[0];
    assert_eq!(user_messages(request), ["first", "second"]);
    assert_eq!(
        request
            .messages
            .iter()
            .filter(|message| matches!(message, Message::System { .. }))
            .count(),
        1
    );
    match &request.messages[2] {
        Message::Assistant { content, .. } => assert_eq!(content.as_deref(), Some("one")),
        other => panic!("expected the previous assistant message, got {other:?}"),
    }

    // The second run appended to the same file and did not repeat the system
    // entry, because the prompt did not change.
    let files = session_files(sessions.path());
    assert_eq!(files.len(), 1);
    let lines = session_lines(&files[0]);
    assert_eq!(messages_with_role(&lines, "system").len(), 1);
    assert_eq!(messages_with_role(&lines, "user").len(), 2);
    assert_eq!(messages_with_role(&lines, "assistant").len(), 2);
    assert_eq!(
        lines.iter().filter(|line| line["type"] == "usage").count(),
        0
    );
}

#[test]
fn the_bash_tool_sees_the_pi_session_variables() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let cli = cli_with_session(agent.path(), sessions.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![
            tool_call(
                "call-1",
                "bash",
                serde_json::json!({
                    "command": r#"printf '%s|%s' "$PI_SESSION_ID" "${PI_SESSION_FILE:-unset}""#
                }),
            ),
            done(StopReason::ToolUse),
        ],
        vec![text_end("ok"), done(StopReason::Stop)],
    ]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let file = session_files(sessions.path()).pop().expect("session file");
    let lines = session_lines(&file);
    let id = lines[0]["id"].as_str().unwrap().to_string();
    let output = messages_with_role(&lines, "toolResult")[0]["message"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(output, format!("{id}|{}", file.display()));
}

#[test]
fn a_memory_session_exports_only_the_session_id() {
    let agent = agent_dir();
    let cli = cli(agent.path(), &["hi"]);
    let provider = FauxProvider::scripted(vec![
        vec![
            tool_call(
                "call-1",
                "bash",
                serde_json::json!({
                    "command": r#"printf '%s|%s' "$PI_SESSION_ID" "${PI_SESSION_FILE:-unset}""#
                }),
            ),
            done(StopReason::ToolUse),
        ],
        vec![text_end("ok"), done(StopReason::Stop)],
    ]);

    let (result, _) = run(&cli, None, &provider);
    assert_eq!(result.unwrap(), 0);

    let output = match &provider.requests()[1].messages[3] {
        Message::ToolResult { content, .. } => content.clone(),
        other => panic!("expected a tool result, got {other:?}"),
    };
    let (id, file) = output.split_once('|').expect("id|file");
    assert_eq!(id.len(), 36);
    assert!(id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    assert_eq!(file, "unset");
}

#[test]
fn a_provider_error_still_persists_the_assistant_message() {
    let agent = agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let cli = cli_with_session(agent.path(), sessions.path(), &["hi"]);
    let provider = FauxProvider::new(vec![
        text_end("partial"),
        StreamEvent::Error {
            message: "boom".to_string(),
            retryable: false,
            retry_after: None,
        },
    ]);

    let (result, stdout) = run(&cli, None, &provider);
    let err = result.unwrap_err();
    assert_eq!(err.exit_code(), 1);
    assert_eq!(stdout, "");

    let file = session_files(sessions.path()).pop().expect("session file");
    let lines = session_lines(&file);
    let assistant = messages_with_role(&lines, "assistant");
    assert_eq!(assistant.len(), 1);
    assert_eq!(assistant[0]["message"]["errorMessage"], "boom");
    assert_eq!(assistant[0]["message"]["stopReason"], "error");
    assert_eq!(assistant[0]["message"]["content"][0]["text"], "partial");
    assert_eq!(
        lines.iter().filter(|line| line["type"] == "usage").count(),
        0
    );
}
