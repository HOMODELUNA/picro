use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn picro() -> Command {
    Command::cargo_bin("picro").expect("picro binary should build")
}

fn dist_with_index(dir: &TempDir) -> std::path::PathBuf {
    let dist = dir.path().join("dist");
    std::fs::create_dir_all(&dist).expect("create dist");
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><title>picro</title>",
    )
    .expect("write index.html");
    dist
}

#[test]
fn explicit_missing_assets_fail_with_an_actionable_error() {
    let dir = tempfile::tempdir().expect("temp dir");
    let missing = dir.path().join("missing-dist");

    picro()
        .args(["--mode", "http", "--webui-assets"])
        .arg(&missing)
        .env_remove("PICRO_WEBUI_ASSETS")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("does not exist"))
        .stderr(predicate::str::contains(missing.display().to_string()))
        .stderr(predicate::str::contains("pnpm --dir web build"));
}

#[test]
fn cli_assets_path_wins_over_the_environment() {
    let dir = tempfile::tempdir().expect("temp dir");
    let valid = dist_with_index(&dir);
    let missing = dir.path().join("missing-cli-dist");

    picro()
        .args(["--mode", "http", "--webui-assets"])
        .arg(&missing)
        .env("PICRO_WEBUI_ASSETS", &valid)
        .assert()
        .code(2)
        .stderr(predicate::str::contains(missing.display().to_string()))
        .stderr(predicate::str::contains(valid.display().to_string()).not());
}

#[test]
fn environment_assets_are_used_when_the_flag_is_absent() {
    let dir = tempfile::tempdir().expect("temp dir");
    let missing = dir.path().join("missing-env-dist");

    picro()
        .args(["--mode", "http"])
        .env("PICRO_WEBUI_ASSETS", &missing)
        .assert()
        .code(2)
        .stderr(predicate::str::contains(missing.display().to_string()));
}

#[test]
fn explicit_assets_directory_without_index_html_fails() {
    let dir = tempfile::tempdir().expect("temp dir");
    let assets = dir.path().join("dist");
    std::fs::create_dir_all(&assets).expect("create assets");

    picro()
        .args(["--mode", "http", "--webui-assets"])
        .arg(&assets)
        .env_remove("PICRO_WEBUI_ASSETS")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("does not contain index.html"));
}

#[test]
fn invalid_environment_port_fails_before_startup() {
    picro()
        .args(["--mode", "http"])
        .env("PICRO_WEB_PORT", "not-a-port")
        .env_remove("PICRO_WEBUI_ASSETS")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("PICRO_WEB_PORT"))
        .stderr(predicate::str::contains("not-a-port"));
}

#[test]
fn webui_flags_require_http_mode() {
    for flag in [
        vec!["--host", "127.0.0.1"],
        vec!["--port", "8080"],
        vec!["--webui-assets", "web/dist"],
    ] {
        picro()
            .args(&flag)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("requires --mode http"));
    }
}
