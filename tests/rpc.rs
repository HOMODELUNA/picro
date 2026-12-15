//! End-to-end RPC-mode tests driven in memory.
//!
//! The command stream is a `&[u8]` and the output is a `Vec<u8>`, so these
//! tests exercise the real dispatch path without a subprocess. Every assertion
//! parses stdout with `serde_json`: the stream must be strict JSONL and each
//! line must be one complete record, which doubles as the "stdout is only
//! protocol data" check.

use std::path::Path;

use serde_json::{Value, json};
use tempfile::TempDir;

use picro::cli::Cli;
use picro::config::Diagnostics;
use picro::error::AppError;
use picro::modes::rpc;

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
fn serve(cli: &Cli, commands: &str) -> (Result<i32, AppError>, Vec<Value>) {
    let mut diagnostics = Diagnostics::new();
    let mut out = Vec::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let result = runtime.block_on(async {
        let mut input = rpc::Lines::new(tokio::io::BufReader::new(commands.as_bytes()));
        rpc::run(cli, &mut input, &mut out, &mut diagnostics).await
    });
    let stdout = String::from_utf8(out).expect("utf-8 output");
    (result, parse_records(&stdout))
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
