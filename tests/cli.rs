use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

const TEXT_FIXTURE: &str = include_str!("fixtures/sse/openai-text.sse");

const LENGTH_FIXTURE: &str = concat!(
    "data: {\"model\":\"faux-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut short\"},\"finish_reason\":null}]}\n\n",
    "data: {\"model\":\"faux-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
    "data: [DONE]\n\n",
);

fn picro() -> Command {
    Command::cargo_bin("picro").expect("picro binary should build")
}

fn start_faux_server(body: &'static str) -> (tokio::runtime::Runtime, wiremock::MockServer) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let server = runtime.block_on(wiremock::MockServer::start());
    runtime.block_on(async {
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(body.as_bytes().to_vec(), "text/event-stream"),
            )
            .mount(&server)
            .await;
    });
    (runtime, server)
}

fn agent_for(server: &wiremock::MockServer) -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let models = format!(
        r#"{{"providers":{{"faux":{{"api":"openai-completions","baseUrl":"{}/v1","apiKey":"test-key","models":[{{"id":"faux-1"}}]}}}}}}"#,
        server.uri()
    );
    std::fs::write(dir.path().join("models.json"), models).expect("write models.json");
    dir
}

#[test]
fn version_prints_binary_name_and_semver() {
    // Read the version from the crate so a release bump cannot leave this
    // assertion behind.
    let expected = format!("picro {}", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-v"] {
        picro()
            .arg(flag)
            .assert()
            .success()
            .stdout(predicate::str::starts_with(expected.clone()));
    }
}

#[test]
fn help_lists_supported_argument_groups() {
    picro()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Usage:"))
        .stdout(predicate::str::contains("Output"))
        .stdout(predicate::str::contains("Model"))
        .stdout(predicate::str::contains("Session"))
        .stdout(predicate::str::contains("Tools"))
        .stdout(predicate::str::contains("Prompt & resources"));
}

#[test]
fn serves_rpc_mode_until_stdin_closes() {
    let (_runtime, server) = start_faux_server(TEXT_FIXTURE);
    let agent = agent_for(&server);
    let output = picro()
        .args([
            "--mode",
            "rpc",
            "--agent-dir",
            &agent.path().display().to_string(),
            "--model",
            "faux-1",
            "--no-context-files",
            "--no-session",
        ])
        .write_stdin("{\"id\":\"req-1\",\"type\":\"get_state\"}\n")
        .assert()
        .code(0)
        .get_output()
        .clone();

    let stdout = String::from_utf8(output.stdout).expect("utf-8 stdout");
    let records = stdout
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("each line is JSON"))
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 1, "stdout carries only protocol records");
    assert_eq!(records[0]["id"], serde_json::json!("req-1"));
    assert_eq!(records[0]["command"], serde_json::json!("get_state"));
    assert_eq!(records[0]["success"], serde_json::json!(true));
    assert!(
        output.stderr.is_empty(),
        "diagnostics are not expected: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn rejects_known_pi_flags() {
    for (args, flag) in [
        (vec!["--fork"], "--fork"),
        (vec!["--export"], "--export"),
        (vec!["-r"], "--resume"),
        (vec!["-e", "extension.ts"], "--extension"),
        (vec!["--theme", "dark"], "--theme"),
        (vec!["--mcp"], "--mcp"),
    ] {
        picro()
            .args(&args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "picro: {flag} is not supported in this build"
            )));
    }
}

#[test]
fn rejects_unsupported_subcommands() {
    picro()
        .arg("install")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: command 'install' is not supported in this build",
        ));
}

#[test]
fn rejects_invalid_mode_as_an_argument_error() {
    picro()
        .args(["--mode", "nonsense"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: argument: invalid value 'nonsense' for '--mode <text|json|rpc|http>'",
        ));
}

#[test]
fn rejects_print_with_json_mode() {
    picro()
        .args(["--print", "--mode", "json", "hi"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: argument: --print cannot be used with --mode json",
        ));
}

#[test]
fn validates_provider_and_api_key_combinations() {
    picro()
        .args(["--provider", "openai"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: argument: --provider requires --model",
        ));

    picro()
        .args(["--api-key", "secret"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: argument: --api-key requires --model or --models",
        ));
}

#[test]
fn rejects_conflicting_session_flags() {
    for (args, message) in [
        (
            vec!["--no-session", "--continue"],
            "--no-session cannot be used with --continue",
        ),
        (
            vec!["--no-session", "--session", "a"],
            "--no-session cannot be used with --session",
        ),
        (
            vec!["--no-session", "--session-id", "a"],
            "--no-session cannot be used with --session-id",
        ),
        (
            vec!["--continue", "--session", "a"],
            "--continue cannot be used with --session",
        ),
        (
            vec!["--continue", "--session-id", "a"],
            "--continue cannot be used with --session-id",
        ),
    ] {
        picro()
            .args(&args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!(
                "picro: argument: {message}"
            )));
    }
}

#[test]
fn json_mode_is_wired_and_reports_config_errors_without_a_not_implemented_message() {
    let agent = tempfile::tempdir().expect("temp dir");
    picro()
        .args(["--mode", "json", "hi"])
        .env("PI_CODING_AGENT_DIR", agent.path())
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("picro: config:"))
        .stderr(predicate::str::contains("not implemented").not());
}

#[test]
fn print_mode_does_not_prompt_and_ignores_untrusted_project_settings() {
    let (_runtime, server) = start_faux_server(TEXT_FIXTURE);
    let agent = agent_for(&server);
    let project = tempfile::tempdir().expect("project dir");
    std::fs::create_dir_all(project.path().join(".pi")).expect("create .pi");
    // A non-interactive run treats `ask` as `never`, so this broken file is
    // ignored instead of making startup fail.
    std::fs::write(project.path().join(".pi/settings.json"), "{ not json")
        .expect("write project settings");

    picro()
        .current_dir(project.path())
        .env("PI_CODING_AGENT_DIR", agent.path())
        .args(["-p", "--model", "faux-1", "--no-context-files", "hi"])
        .assert()
        .success()
        .stdout("Hello, world\n")
        .stderr(predicate::str::is_empty());
}

#[test]
fn approve_loads_project_settings_and_reports_their_errors() {
    let (_runtime, server) = start_faux_server(TEXT_FIXTURE);
    let agent = agent_for(&server);
    let project = tempfile::tempdir().expect("project dir");
    std::fs::create_dir_all(project.path().join(".pi")).expect("create .pi");
    std::fs::write(project.path().join(".pi/settings.json"), "{ not json")
        .expect("write project settings");

    picro()
        .current_dir(project.path())
        .env("PI_CODING_AGENT_DIR", agent.path())
        .args(["-p", "--approve", "--model", "faux-1", "hi"])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("settings.json"));
}

#[test]
fn json_mode_also_never_prompts_for_trust() {
    let (_runtime, server) = start_faux_server(TEXT_FIXTURE);
    let agent = agent_for(&server);
    let project = tempfile::tempdir().expect("project dir");
    std::fs::create_dir_all(project.path().join(".pi/skills/demo")).expect("create .pi");
    std::fs::write(
        project.path().join(".pi/skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: Demo.\n---\n\nBody.\n",
    )
    .expect("write skill");

    picro()
        .current_dir(project.path())
        .env("PI_CODING_AGENT_DIR", agent.path())
        .args([
            "--mode",
            "json",
            "--model",
            "faux-1",
            "--no-context-files",
            "hi",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Hello, world"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn print_mode_without_a_prompt_is_an_argument_error() {
    let agent = tempfile::tempdir().expect("temp dir");
    picro()
        .env("PI_CODING_AGENT_DIR", agent.path())
        .arg("-p")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("no prompt provided"));
}

#[test]
fn print_mode_reports_missing_file_arguments_with_exit_one() {
    let agent = tempfile::tempdir().expect("temp dir");
    let missing = agent.path().join("notes.txt");
    picro()
        .env("PI_CODING_AGENT_DIR", agent.path())
        .args(["-p", &format!("@{}", missing.display()), "hi"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("picro: argument: file not found"))
        .stderr(predicate::str::contains(missing.display().to_string()));
}

#[test]
fn print_mode_rejects_image_file_arguments_with_the_spec_message() {
    let agent = tempfile::tempdir().expect("temp dir");
    let image = agent.path().join("image.png");
    std::fs::write(
        &image,
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13],
    )
    .expect("write image");
    picro()
        .env("PI_CODING_AGENT_DIR", agent.path())
        .args(["-p", &format!("@{}", image.display()), "hi"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "picro: image input is not supported",
        ));
}

#[test]
fn print_mode_streams_the_final_text() {
    let (_runtime, server) = start_faux_server(TEXT_FIXTURE);
    let agent = agent_for(&server);

    picro()
        .env("PI_CODING_AGENT_DIR", agent.path())
        .args(["-p", "--model", "faux-1", "--no-context-files", "hi"])
        .assert()
        .success()
        .stdout("Hello, world\n")
        .stderr("");
}

#[test]
fn print_mode_reports_truncation_but_keeps_the_text() {
    let (_runtime, server) = start_faux_server(LENGTH_FIXTURE);
    let agent = agent_for(&server);

    picro()
        .env("PI_CODING_AGENT_DIR", agent.path())
        .args(["-p", "--model", "faux-1", "--no-context-files", "hi"])
        .assert()
        .code(1)
        .stdout("cut short\n")
        .stderr(predicate::str::contains(
            "picro: runtime: response was truncated (stopReason: length)",
        ));
}

#[test]
fn clap_syntax_errors_use_the_argument_category() {
    picro()
        .args(["--model"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("picro: argument:"));
}
