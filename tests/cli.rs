use assert_cmd::Command;
use predicates::prelude::*;

fn picro() -> Command {
    Command::cargo_bin("picro").expect("picro binary should build")
}

#[test]
fn version_prints_binary_name_and_semver() {
    for flag in ["--version", "-v"] {
        picro()
            .arg(flag)
            .assert()
            .success()
            .stdout(predicate::str::starts_with("picro 0.1.0"));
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
fn rejects_rpc_mode_with_the_spec_message() {
    picro()
        .args(["--mode", "rpc"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: --mode rpc is not supported in this build",
        ));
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
            "picro: argument: invalid value 'nonsense' for '--mode <text|json>'",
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
fn reports_not_implemented_modes_with_runtime_errors() {
    picro()
        .args(["-p", "hi"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: runtime: print mode is not implemented yet",
        ));

    picro()
        .args(["--mode", "json", "hi"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: runtime: json mode is not implemented yet",
        ));

    picro()
        .arg("--list-models")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "picro: runtime: model listing is not implemented yet",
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
