use std::ffi::OsString;
use std::io::{self, Write};

use clap::error::ErrorKind;
use picro::cli::{self, Cli, RunMode, Stdio};
use picro::config::{self, Diagnostics};
use picro::error::AppError;
use picro::exit;
use picro::model::resolve;
use picro::modes::{http, interactive, json, list_models, print, rpc};
use picro::prompt;

fn main() {
    let code = run();
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
    std::process::exit(code);
}

fn run() -> i32 {
    let args: Vec<OsString> = std::env::args_os().collect();

    if let Some(command) = cli::unsupported_subcommand(&args) {
        return report(AppError::unsupported(format!("command '{command}'")));
    }

    let cli = match Cli::try_parse_normalized_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                let _ = err.print();
                return exit::OK;
            }
            return report(AppError::argument(cli::clap_error_message(&err)));
        }
    };

    if cli.version {
        println!("picro {}", env!("CARGO_PKG_VERSION"));
        return exit::OK;
    }

    if let Err(err) = cli.validate() {
        return report(err);
    }

    let mode = match cli::select_mode(&cli, Stdio::detect()) {
        Ok(mode) => mode,
        Err(err) => return report(err),
    };

    match execute(&cli, mode) {
        Ok(code) => code,
        Err(err) => report(err),
    }
}

fn execute(cli: &Cli, mode: RunMode) -> Result<i32, AppError> {
    let mut diagnostics = Diagnostics::new();
    let result = match mode {
        RunMode::ListModels => run_list_models(cli, &mut diagnostics).map(|()| exit::OK),
        RunMode::Interactive => run_interactive(cli, &mut diagnostics),
        RunMode::Print => run_print(cli, &mut diagnostics),
        RunMode::Json => run_json(cli, &mut diagnostics),
        RunMode::Rpc => run_rpc(cli, &mut diagnostics),
        RunMode::Http => run_http(cli, &mut diagnostics),
    };
    // Diagnostics always go to stderr so JSON-mode stdout stays clean.
    diagnostics.emit();
    result
}

fn run_interactive(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    interactive::run_blocking(cli, diagnostics)
}

fn run_print(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    let mut stdout = io::stdout().lock();
    print::run_blocking(cli, diagnostics, &mut stdout)
}

fn run_json(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    // `StdoutLock` is not `Send`; the plain handle is, and JSON mode writes
    // through one locked writer anyway.
    let mut stdout = io::stdout();
    json::run_blocking(cli, diagnostics, &mut stdout)
}

fn run_rpc(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    // stdout carries protocol records only; every diagnostic goes to stderr.
    rpc::run_blocking(cli, diagnostics)
}

fn run_http(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    http::run_blocking(cli, diagnostics)
}

fn run_list_models(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<(), AppError> {
    let cwd = prompt::current_dir()?;
    let run = config::load_for_run(
        cli.agent_dir.as_deref(),
        &cwd,
        config::trust::cli_override(cli.approve, cli.no_approve),
        config::trust::TrustContext::NON_INTERACTIVE,
        diagnostics,
    )?;
    let models = resolve::filter_candidates(
        &run.config.registry,
        &run.config.settings,
        cli.models.as_deref(),
    )?;

    let search = cli.list_models.as_deref().unwrap_or("");
    let json = cli.mode.as_deref() == Some("json");

    let mut stdout = io::stdout().lock();
    list_models::write(&mut stdout, &models, search, json)?;
    stdout
        .flush()
        .map_err(|err| AppError::runtime(format!("cannot write model list: {err}")))
}

fn report(err: AppError) -> i32 {
    eprintln!("{err}");
    err.exit_code()
}
