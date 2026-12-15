//! Interactive mode: the inline ratatui chat UI (spec section 11).
//!
//! Run setup is shared with print/JSON mode through [`super::setup`]. This
//! module only owns the runtime and the HTTP provider; the terminal event loop
//! lives in [`crate::tui`].

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::error::AppError;
use crate::provider::{HttpProvider, Provider};
use crate::tui;

use super::setup;

/// Build and run the interactive UI with the real HTTP provider.
pub fn run_blocking(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    if cli.file_args().next().is_some() {
        return Err(AppError::runtime("@file arguments are not implemented yet"));
    }

    let provider = HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(run(cli, &provider, diagnostics))
}

/// Run the interactive UI against an injected provider.
///
/// Initial positional messages are preloaded into the editor as one editable
/// buffer (joined with newlines) rather than sent automatically.
pub async fn run(
    cli: &Cli,
    provider: &dyn Provider,
    diagnostics: &mut Diagnostics,
) -> Result<i32, AppError> {
    let base = setup::prepare_base(
        cli,
        crate::config::trust::TrustContext::INTERACTIVE,
        diagnostics,
    )?;
    let initial_input = cli.message_args().collect::<Vec<_>>().join("\n");
    tui::run(provider, base, initial_input).await
}
