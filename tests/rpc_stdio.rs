//! RPC mode as a real subprocess: stdin/stdout pipes, a fake provider over HTTP.
//!
//! These tests check the parts only a real process can show: stdout is pure
//! JSONL (diagnostics never leak into it), EOF ends the process with exit 0, and
//! `abort` works while the wire is streaming. The in-process suite in
//! `tests/rpc.rs` covers command semantics.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child as StdChild, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;

const TEXT_FIXTURE: &str = concat!(
    "data: {\"model\":\"faux-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello from the model\"},\"finish_reason\":null}]}\n\n",
    "data: {\"model\":\"faux-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

fn picro_binary() -> PathBuf {
    assert_cmd::cargo::cargo_bin("picro")
}

struct Server {
    /// Kept alive so the mock server keeps running for the whole test.
    _runtime: tokio::runtime::Runtime,
    server: wiremock::MockServer,
}

impl Server {
    fn start(delay: Option<Duration>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let server = runtime.block_on(wiremock::MockServer::start());
        runtime.block_on(async {
            let mut template = wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_raw(TEXT_FIXTURE.as_bytes().to_vec(), "text/event-stream");
            if let Some(delay) = delay {
                template = template.set_delay(delay);
            }
            wiremock::Mock::given(wiremock::matchers::method("POST"))
                .respond_with(template)
                .mount(&server)
                .await;
        });
        Self {
            _runtime: runtime,
            server,
        }
    }

    fn agent_dir(&self) -> TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(
            dir.path().join("models.json"),
            format!(
                r#"{{"providers":{{"faux":{{"api":"openai-completions","baseUrl":"{}/v1","apiKey":"test-key","models":[{{"id":"faux-1"}}]}}}}}}"#,
                self.server.uri()
            ),
        )
        .expect("write models.json");
        dir
    }
}

/// A running `picro --mode rpc` child with line-oriented access.
struct Child {
    process: StdChild,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Child {
    fn spawn(agent: &Path, sessions: Option<&Path>) -> Self {
        let mut command = Command::new(picro_binary());
        command
            .args([
                "--mode",
                "rpc",
                "--agent-dir",
                &agent.display().to_string(),
                "--model",
                "faux-1",
                "--no-context-files",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_remove("PI_MODEL")
            .env_remove("PI_PROVIDER")
            .env_remove("PI_SESSION_ID")
            .env_remove("PI_SESSION_FILE")
            .env_remove("PI_REASONING_LEVEL");
        match sessions {
            Some(dir) => {
                command.args(["--session-dir", &dir.display().to_string()]);
            }
            None => {
                command.arg("--no-session");
            }
        }
        let mut process = command.spawn().expect("spawn picro");
        let stdin = process.stdin.take().expect("stdin");
        let stdout = BufReader::new(process.stdout.take().expect("stdout"));
        Self {
            process,
            stdin,
            stdout,
        }
    }

    fn send(&mut self, command: Value) {
        self.send_raw(&serde_json::to_string(&command).expect("encode command"));
    }

    fn send_raw(&mut self, line: &str) {
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush())
            .expect("write command");
    }

    /// Read the next record, asserting that stdout stays pure JSONL.
    fn next(&mut self) -> Value {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).expect("read record");
        assert!(read > 0, "stdout ended before a record arrived");
        assert!(
            line.ends_with('\n'),
            "every record is LF-terminated: {line:?}"
        );
        serde_json::from_str(line.trim_end()).unwrap_or_else(|err| panic!("line {line:?}: {err}"))
    }

    /// Read records until one matches `predicate`.
    fn next_where(&mut self, predicate: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..500 {
            let record = self.next();
            if predicate(&record) {
                return record;
            }
        }
        panic!("no matching record");
    }

    /// Close stdin and wait for a clean exit.
    fn finish(self) -> (i32, String) {
        drop(self.stdin);
        let output = self.process.wait_with_output().expect("wait for the child");
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code().unwrap_or(-1), stderr)
    }
}

#[test]
fn serves_state_and_exits_zero_at_end_of_input() {
    let server = Server::start(None);
    let agent = server.agent_dir();
    let mut child = Child::spawn(agent.path(), None);

    child.send(json!({"id": "req-1", "type": "get_state"}));
    let response = child.next();
    assert_eq!(response["id"], json!("req-1"));
    assert_eq!(response["command"], json!("get_state"));
    assert_eq!(response["success"], json!(true));
    assert_eq!(response["data"]["isStreaming"], json!(false));

    let (code, stderr) = child.finish();
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "no diagnostics were expected: {stderr}");
}

#[test]
fn bad_json_reports_a_parse_error_and_the_process_keeps_serving() {
    let server = Server::start(None);
    let agent = server.agent_dir();
    let mut child = Child::spawn(agent.path(), None);

    child.send_raw("this is not json");
    let parse = child.next();
    assert_eq!(parse["command"], json!("parse"));
    assert_eq!(parse["success"], json!(false));

    child.send(json!({"id": "after", "type": "get_state"}));
    let response = child.next();
    assert_eq!(response["id"], json!("after"));
    assert_eq!(response["success"], json!(true));

    assert_eq!(child.finish().0, 0);
}

#[test]
fn streams_a_turn_over_the_wire() {
    let server = Server::start(None);
    let agent = server.agent_dir();
    let mut child = Child::spawn(agent.path(), None);

    child.send(json!({"id": "p", "type": "prompt", "message": "hi"}));
    let accepted = child.next();
    assert_eq!(accepted["command"], json!("prompt"));
    assert_eq!(accepted["success"], json!(true));

    let settled = child.next_where(|record| record["type"] == json!("agent_settled"));
    assert_eq!(settled["aborted"], json!(false));

    child.send(json!({"id": "text", "type": "get_last_assistant_text"}));
    let text = child.next_where(|record| record["id"] == json!("text"));
    assert_eq!(text["data"]["text"], json!("hello from the model"));

    assert_eq!(child.finish().0, 0);
}

#[test]
fn abort_cancels_a_streaming_turn_and_the_host_recovers() {
    let server = Server::start(Some(Duration::from_secs(1)));
    let agent = server.agent_dir();
    let mut child = Child::spawn(agent.path(), None);

    child.send(json!({"type": "prompt", "message": "slow please"}));
    let started = child.next_where(|record| record["type"] == json!("agent_start"));
    assert_eq!(started["type"], json!("agent_start"));
    child.send(json!({"id": "stop", "type": "abort"}));

    let settled = child.next_where(|record| record["type"] == json!("agent_settled"));
    assert_eq!(settled["aborted"], json!(true), "abort must settle the run");

    child.send(json!({"id": "alive", "type": "get_state"}));
    let state = child.next_where(|record| record["id"] == json!("alive"));
    assert_eq!(state["success"], json!(true));
    assert_eq!(state["data"]["isStreaming"], json!(false));

    assert_eq!(child.finish().0, 0);
}

#[test]
fn bash_runs_as_a_subprocess_command() {
    let server = Server::start(None);
    let agent = server.agent_dir();
    let mut child = Child::spawn(agent.path(), None);

    child.send(json!({"id": "run", "type": "bash", "command": "echo subprocess-bash"}));
    let update = child.next_where(|record| record["type"] == json!("bash_execution_update"));
    assert_eq!(update["id"], json!("run"));
    let response = child.next_where(|record| record["id"] == json!("run"));
    assert_eq!(response["success"], json!(true));
    assert_eq!(response["data"]["exitCode"], json!(0));
    assert!(
        response["data"]["output"]
            .as_str()
            .unwrap()
            .contains("subprocess-bash")
    );

    assert_eq!(child.finish().0, 0);
}

#[test]
fn new_session_reports_a_new_session_id() {
    let server = Server::start(None);
    let agent = server.agent_dir();
    let sessions = tempfile::tempdir().expect("session dir");
    let mut child = Child::spawn(agent.path(), Some(sessions.path()));

    child.send(json!({"id": "before", "type": "get_state"}));
    let before = child.next();
    let first = before["data"]["sessionId"].as_str().unwrap().to_string();
    assert!(
        before["data"]["sessionFile"].is_string(),
        "a persistent session has a file"
    );

    child.send(json!({"id": "new", "type": "new_session"}));
    let created = child.next_where(|record| record["id"] == json!("new"));
    assert_eq!(created["success"], json!(true));

    child.send(json!({"id": "after", "type": "get_state"}));
    let after = child.next_where(|record| record["id"] == json!("after"));
    assert_ne!(after["data"]["sessionId"], json!(first));
    assert_eq!(after["data"]["messageCount"], json!(0));

    assert_eq!(child.finish().0, 0);
}
