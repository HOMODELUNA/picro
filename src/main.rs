use std::ffi::OsString;
use std::io::{self, Write};

use clap::error::ErrorKind;
use picro::cli::{self, Cli, RunMode, Stdio};
use picro::error::AppError;
use picro::exit;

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
        Ok(()) => exit::OK,
        Err(err) => report(err),
    }
}

fn execute(_cli: &Cli, mode: RunMode) -> Result<(), AppError> {
    match mode {
        RunMode::Interactive => Err(AppError::runtime("interactive mode is not implemented yet")),
        RunMode::Print => Err(AppError::runtime("print mode is not implemented yet")),
        RunMode::Json => Err(AppError::runtime("json mode is not implemented yet")),
        RunMode::ListModels => Err(AppError::runtime("model listing is not implemented yet")),
    }
}

fn report(err: AppError) -> i32 {
    eprintln!("{err}");
    err.exit_code()
}
