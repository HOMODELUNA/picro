//! JSON mode: one pi-compatible event per line on stdout (spec section 12).
//!
//! stdout carries only JSONL records, one per line and LF-terminated;
//! diagnostics go to stderr. The event sequence, field names, and exit codes
//! follow spec sections 12.1–12.3. Run setup is shared with print mode through
//! [`super::setup`]; this module only renders the observer callbacks and applies
//! the final exit rules.

use std::io::Write;

use serde_json::json;

use crate::agent::{self, AssistantResult};
use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::error::AppError;
use crate::exit;
use crate::provider::{HttpProvider, Provider, StopReason};

use super::records;
use super::setup;

/// Build and run one JSON-mode turn with the real HTTP provider.
pub fn run_blocking(
    cli: &Cli,
    diagnostics: &mut Diagnostics,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let stdin = setup::read_stdin()?;
    let provider = HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(run(cli, stdin, &provider, diagnostics, out))
}

/// Run one JSON-mode turn against an injected provider.
///
/// Events are written as they happen, including on provider errors, aborts, and
/// truncation; the returned error carries the spec's exit code after the final
/// `agent_settled` record.
pub async fn run(
    cli: &Cli,
    stdin: Option<String>,
    provider: &dyn Provider,
    diagnostics: &mut Diagnostics,
    out: &mut (dyn Write + Send),
) -> Result<i32, AppError> {
    let mut prepared = setup::prepare(
        cli,
        stdin,
        crate::config::trust::TrustContext::NON_INTERACTIVE,
        diagnostics,
    )?;

    let writer = records::BorrowedWriter::new(out);
    let mode = records::EventSink::new(&writer, &prepared.request, prepared.user_messages.clone());
    mode.emit_session(prepared.session.header());
    mode.emit(json!({ "type": "agent_start" }));

    let result = agent::run_with_observer(
        provider,
        &prepared.request,
        &prepared.tools,
        &prepared.context,
        Some(&mut prepared.session),
        Some(&mode),
    )
    .await;

    let result = match result {
        Ok(result) => result,
        Err(err) => {
            // The run failed outside the provider stream (for example a truncated
            // stream); still emit a complete failure turn, then the closing
            // records, before reporting (pi's `handleRunFailure`).
            mode.fail(&err);
            mode.check()?;
            return Err(err);
        }
    };

    mode.finish(result.stop_reason == Some(StopReason::Aborted));
    mode.check()?;
    outcome(&result)
}

/// Apply the spec's exit-code rules after the events are written (12.3).
fn outcome(result: &AssistantResult) -> Result<i32, AppError> {
    if result.stop_reason == Some(StopReason::Aborted) {
        return Err(AppError::interrupted("aborted"));
    }

    if let Some(message) = result.error_message.as_deref() {
        return Err(AppError::runtime(format!("provider error: {message}")));
    }

    match result.stop_reason {
        Some(StopReason::Stop) => Ok(exit::OK),
        Some(StopReason::Length) => Err(AppError::runtime(
            "response was truncated (stopReason: length)",
        )),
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
