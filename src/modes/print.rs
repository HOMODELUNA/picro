//! Print mode: run one turn and write the final assistant text
//! (spec sections 3.1, 4.7, and 7.1).
//!
//! All non-stdout behavior follows the spec's exit codes: `stop` exits 0,
//! `length`, provider errors, and missing prompts exit 1, and `aborted` exits
//! 130. Tool calls are executed locally, so only the final assistant text ever
//! reaches stdout. Setup is shared with JSON mode through [`super::setup`].

use std::io::Write;

use crate::agent;
use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::error::AppError;
use crate::exit;
use crate::provider::{HttpProvider, Provider, StopReason};

use super::setup;

/// Build and run one print-mode turn with the real HTTP provider.
pub fn run_blocking(
    cli: &Cli,
    diagnostics: &mut Diagnostics,
    out: &mut dyn Write,
) -> Result<i32, AppError> {
    let stdin = setup::read_stdin()?;
    let provider = HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(run(cli, stdin, &provider, diagnostics, out))
}

/// Run one print-mode turn against an injected provider.
///
/// `stdin` is passed in rather than read here so the message order is testable
/// without touching the process terminal.
pub async fn run(
    cli: &Cli,
    stdin: Option<String>,
    provider: &dyn Provider,
    diagnostics: &mut Diagnostics,
    out: &mut dyn Write,
) -> Result<i32, AppError> {
    let mut prepared = setup::prepare(
        cli,
        stdin,
        crate::config::trust::TrustContext::NON_INTERACTIVE,
        diagnostics,
    )?;

    let result = agent::run(
        provider,
        &prepared.request,
        &prepared.tools,
        &prepared.context,
        Some(&mut prepared.session),
    )
    .await?;
    finish(&result, out)
}

/// Apply the spec's output and exit-code rules to one assistant result.
fn finish(result: &agent::AssistantResult, out: &mut dyn Write) -> Result<i32, AppError> {
    if result.stop_reason == Some(StopReason::Aborted) {
        return Err(AppError::interrupted("aborted"));
    }

    if let Some(message) = result.error_message.as_deref() {
        return Err(AppError::runtime(format!("provider error: {message}")));
    }

    match result.stop_reason {
        Some(StopReason::Stop) => {
            write_text(out, &result.text)?;
            Ok(exit::OK)
        }
        Some(StopReason::Length) => {
            write_text(out, &result.text)?;
            Err(AppError::runtime(
                "response was truncated (stopReason: length)",
            ))
        }
        Some(StopReason::ToolUse) => Err(AppError::runtime(
            "provider requested a tool after the tool loop ended",
        )),
        Some(StopReason::Error) => Err(AppError::runtime(
            "provider reported an error without a message",
        )),
        Some(StopReason::Aborted) => Err(AppError::interrupted("aborted")),
        None => Err(AppError::runtime(
            "provider stream ended without a stop reason",
        )),
    }
}

/// Write assistant text to stdout, adding a final newline when needed.
fn write_text(out: &mut dyn Write, text: &str) -> Result<(), AppError> {
    if text.is_empty() {
        return out
            .flush()
            .map_err(|err| AppError::runtime(format!("cannot write output: {err}")));
    }

    out.write_all(text.as_bytes())
        .and_then(|()| {
            if text.ends_with('\n') {
                Ok(())
            } else {
                out.write_all(b"\n")
            }
        })
        .and_then(|()| out.flush())
        .map_err(|err| AppError::runtime(format!("cannot write output: {err}")))
}
