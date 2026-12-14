//! End-to-end tests for `models.json` loading and `--list-models`.
//!
//! Every test points `PI_CODING_AGENT_DIR` (or `--agent-dir`/`HOME`) at a
//! temporary directory; the user's real `~/.pi/agent` is never read.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::json;
use tempfile::TempDir;

const TWO_MODELS: &str = r#"{
    "providers": {
        "openai": {
            "models": [
                { "id": "gpt-5.1", "name": "GPT-5.1" },
                { "id": "plain" }
            ]
        }
    }
}"#;

fn picro() -> Command {
    Command::cargo_bin("picro").expect("picro binary should build")
}

fn agent_dir() -> TempDir {
    tempfile::tempdir().expect("temp dir")
}

fn write(agent: &Path, name: &str, contents: &str) {
    fs::write(agent.join(name), contents).expect("write config file");
}

fn command_for(agent: &Path) -> Command {
    let mut command = picro();
    command
        .env("PI_CODING_AGENT_DIR", agent)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY");
    command
}

fn run_list(agent: &Path, extra: &[&str]) -> assert_cmd::assert::Assert {
    command_for(agent).arg("--list-models").args(extra).assert()
}

#[test]
fn agent_dir_flag_wins_over_the_environment() {
    let env_dir = agent_dir();
    write(
        env_dir.path(),
        "models.json",
        r#"{ "providers": { "openai": { "models": [{ "id": "from-env" }] } } }"#,
    );

    let cli_dir = agent_dir();
    write(
        cli_dir.path(),
        "models.json",
        r#"{ "providers": { "openai": { "models": [{ "id": "from-cli" }] } } }"#,
    );

    command_for(env_dir.path())
        .arg("--agent-dir")
        .arg(cli_dir.path())
        .arg("--list-models")
        .assert()
        .success()
        .stdout("openai/from-cli\n");
}

#[test]
fn environment_variable_wins_over_home() {
    let home = agent_dir();
    fs::create_dir_all(home.path().join(".pi/agent")).unwrap();
    write(
        &home.path().join(".pi/agent"),
        "models.json",
        r#"{ "providers": { "openai": { "models": [{ "id": "from-home" }] } } }"#,
    );

    let env_dir = agent_dir();
    write(
        env_dir.path(),
        "models.json",
        r#"{ "providers": { "openai": { "models": [{ "id": "from-env" }] } } }"#,
    );

    picro()
        .env("HOME", home.path())
        .env("PI_CODING_AGENT_DIR", env_dir.path())
        .arg("--list-models")
        .assert()
        .success()
        .stdout("openai/from-env\n");
}

#[test]
fn agent_dir_defaults_to_home_dot_pi_agent() {
    let home = agent_dir();
    let agent = home.path().join(".pi/agent");
    fs::create_dir_all(&agent).unwrap();
    write(
        &agent,
        "models.json",
        r#"{ "providers": { "openai": { "models": [{ "id": "from-home" }] } } }"#,
    );

    picro()
        .env("HOME", home.path())
        .env_remove("PI_CODING_AGENT_DIR")
        .arg("--list-models")
        .assert()
        .success()
        .stdout("openai/from-home\n");
}

#[test]
fn lists_models_as_provider_ids_with_names() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);

    run_list(agent.path(), &[])
        .success()
        .stdout("openai/gpt-5.1 (GPT-5.1)\nopenai/plain\n")
        .stderr("");
}

#[test]
fn json_mode_writes_only_the_json_array_to_stdout() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);

    let output = command_for(agent.path())
        .args(["--list-models", "--mode", "json"])
        .output()
        .expect("run picro");

    assert!(output.status.success(), "picro failed: {output:?}");
    assert!(output.stderr.is_empty(), "unexpected stderr: {output:?}");

    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert_eq!(stdout.lines().count(), 1, "expected a single JSON line");

    let models: serde_json::Value = serde_json::from_str(&stdout).expect("JSON array");
    assert_eq!(
        models,
        json!([
            {
                "provider": "openai",
                "id": "gpt-5.1",
                "name": "GPT-5.1",
                "api": "openai-completions",
                "baseUrl": "https://api.openai.com/v1",
                "reasoning": false,
                "contextWindow": 128000,
                "maxTokens": 16384,
                "input": ["text"],
                "cost": { "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0 }
            },
            {
                "provider": "openai",
                "id": "plain",
                "name": "plain",
                "api": "openai-completions",
                "baseUrl": "https://api.openai.com/v1",
                "reasoning": false,
                "contextWindow": 128000,
                "maxTokens": 16384,
                "input": ["text"],
                "cost": { "input": 0.0, "output": 0.0, "cacheRead": 0.0, "cacheWrite": 0.0 }
            }
        ])
    );
}

#[test]
fn json_mode_keeps_diagnostics_on_stderr() {
    let agent = agent_dir();
    write(
        agent.path(),
        "models.json",
        r#"{
            "providers": {
                "anthropic": {
                    "baseUrl": "https://api.anthropic.com",
                    "api": "anthropic-messages",
                    "models": [{ "id": "claude-sonnet-4-5" }]
                },
                "openai": { "models": [{ "id": "gpt-5.1" }] }
            }
        }"#,
    );
    write(agent.path(), "settings.json", r#"{ "mysteryKey": 1 }"#);

    let output = command_for(agent.path())
        .args(["--list-models", "--mode", "json"])
        .output()
        .expect("run picro");

    assert!(output.status.success(), "picro failed: {output:?}");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let models: serde_json::Value = serde_json::from_str(stdout.trim()).expect("JSON array");
    assert_eq!(models[0]["id"], json!("gpt-5.1"));
    assert_eq!(models.as_array().unwrap().len(), 1);

    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(stderr.contains("warning: skipping provider 'anthropic'"));
    assert!(stderr.contains("warning: unknown settings key 'mysteryKey' is ignored"));
}

#[test]
fn anthropic_entries_are_skipped_not_listed() {
    let agent = agent_dir();
    write(
        agent.path(),
        "models.json",
        r#"{
            "providers": {
                "anthropic": {
                    "baseUrl": "https://api.anthropic.com",
                    "api": "anthropic-messages",
                    "models": [{ "id": "claude-sonnet-4-5" }]
                },
                "openai": { "models": [{ "id": "gpt-5.1" }] }
            }
        }"#,
    );

    run_list(agent.path(), &[])
        .success()
        .stdout("openai/gpt-5.1\n")
        .stderr(predicate::str::contains(
            "picro: warning: skipping provider 'anthropic'",
        ));
}

#[test]
fn no_usable_models_exits_with_the_example_pointer() {
    let agent = agent_dir();
    write(
        agent.path(),
        "models.json",
        r#"{ "providers": { "anthropic": {
            "baseUrl": "https://api.anthropic.com",
            "api": "anthropic-messages",
            "models": [{ "id": "claude-sonnet-4-5" }]
        } } }"#,
    );

    run_list(agent.path(), &[])
        .code(2)
        .stderr(predicate::str::contains("no models available"))
        .stderr(predicate::str::contains("docs/spec/02-config.md"));
}

#[test]
fn missing_models_file_is_a_config_error() {
    let agent = agent_dir();

    run_list(agent.path(), &[])
        .code(2)
        .stderr(predicate::str::contains("no models available"))
        .stderr(predicate::str::contains("docs/spec/02-config.md"));
}

#[test]
fn unsupported_provider_api_is_a_config_error() {
    let agent = agent_dir();
    write(
        agent.path(),
        "models.json",
        r#"{ "providers": { "openai": { "models": [
            { "id": "gpt-5.1", "api": "openai-responses" }
        ] } } }"#,
    );

    run_list(agent.path(), &[])
        .code(2)
        .stderr(predicate::str::contains("picro: config:"))
        .stderr(predicate::str::contains(
            "unsupported api 'openai-responses'",
        ));
}

#[test]
fn custom_providers_need_a_base_url() {
    let agent = agent_dir();
    write(
        agent.path(),
        "models.json",
        r#"{ "providers": { "local": {
            "api": "openai-completions",
            "models": [{ "id": "llama3" }]
        } } }"#,
    );

    run_list(agent.path(), &[])
        .code(2)
        .stderr(predicate::str::contains("must set \"baseUrl\""));
}

#[test]
fn unknown_settings_keys_warn_once() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);
    write(
        agent.path(),
        "settings.json",
        r#"{ "mysteryKey": true, "theme": "dark", "enabledModels": ["openai/gpt-5.1"] }"#,
    );

    command_for(agent.path())
        .arg("--list-models")
        .assert()
        .success()
        .stdout("openai/gpt-5.1 (GPT-5.1)\n")
        .stderr(predicate::str::contains(
            "unknown settings key 'mysteryKey'",
        ))
        .stderr(predicate::str::contains(
            "settings key 'theme' is ignored in this build",
        ));
}

#[test]
fn enabled_models_and_the_models_flag_filter_the_listing() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);
    write(
        agent.path(),
        "settings.json",
        r#"{ "enabledModels": ["openai/plain"] }"#,
    );

    run_list(agent.path(), &[])
        .success()
        .stdout("openai/plain\n");
    run_list(agent.path(), &["--models", "openai/gpt-5.1"])
        .success()
        .stdout("openai/gpt-5.1 (GPT-5.1)\n");
    run_list(agent.path(), &["--models", "openai/gpt-*"])
        .success()
        .stdout("openai/gpt-5.1 (GPT-5.1)\n");
}

#[test]
fn list_models_search_argument_filters_lines() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);

    run_list(agent.path(), &["plain"])
        .success()
        .stdout("openai/plain\n");
    run_list(agent.path(), &["missing"]).success().stdout("");
}

#[test]
fn filters_that_match_nothing_exit_with_a_config_error() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);

    run_list(agent.path(), &["--models", "nothing/*"])
        .code(2)
        .stderr(predicate::str::contains(
            "no models match --models 'nothing/*'",
        ));

    write(
        agent.path(),
        "settings.json",
        r#"{ "enabledModels": ["nothing/*"] }"#,
    );
    run_list(agent.path(), &[])
        .code(2)
        .stderr(predicate::str::contains("no models match enabledModels"));
}

#[test]
fn invalid_settings_json_exits_with_a_config_error() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);
    write(agent.path(), "settings.json", "{ oops");

    run_list(agent.path(), &[])
        .code(2)
        .stderr(predicate::str::contains("settings.json"));
}

#[test]
fn the_settings_file_supports_duplicate_and_override_warnings() {
    let agent = agent_dir();
    write(
        agent.path(),
        "models.json",
        r#"{ "providers": { "openai": {
            "models": [
                { "id": "m", "name": "First" },
                { "id": "m", "name": "Second" },
                { "id": "other" }
            ],
            "modelOverrides": { "other": { "name": "Other" }, "ghost": { "name": "Ghost" } }
        } } }"#,
    );

    let output = command_for(agent.path())
        .arg("--list-models")
        .output()
        .expect("run picro");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "openai/m (Second)\nopenai/other (Other)\n"
    );

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr.matches("duplicate model 'm'").count(), 1);
    assert_eq!(stderr.matches("unknown model 'ghost'").count(), 1);
}

#[test]
fn argument_errors_still_exit_with_one() {
    let agent = agent_dir();
    write(agent.path(), "models.json", TWO_MODELS);

    command_for(agent.path())
        .args(["--provider", "openai"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("--provider requires --model"));

    command_for(agent.path())
        .args(["--list-models", "--mode", "rpc"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("is not supported in this build"));
}
