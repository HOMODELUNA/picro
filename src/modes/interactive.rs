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

use super::files;
use super::resume::ResumeHint;
use super::setup;

/// Build and run the interactive UI with the real HTTP provider.
pub fn run_blocking(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    let provider = HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(run(cli, &provider, diagnostics))
}

/// Run the interactive UI against an injected provider.
///
/// Initial `@file` blocks and positional messages are preloaded into the editor
/// as one editable buffer (joined with newlines) rather than sent
/// automatically. Redirected stdin selects print mode before this runs, so
/// stdin is not read here.
pub async fn run(
    cli: &Cli,
    provider: &dyn Provider,
    diagnostics: &mut Diagnostics,
) -> Result<i32, AppError> {
    // Resolve `@file` arguments before configuration so a missing or unreadable
    // file is an argument error even when the configuration is broken.
    let file_text = files::process_cli(cli)?;
    let messages = cli.message_args().map(str::to_string).collect::<Vec<_>>();
    let initial_input = initial_input(&file_text, &messages);
    let base = setup::prepare_base(
        cli,
        crate::config::trust::TrustContext::INTERACTIVE,
        diagnostics,
    )?;
    // The hint needs the session id and directory before `tui::run` consumes
    // the prepared run; it is printed only after the UI restored the terminal.
    let resume = ResumeHint::capture(&base);
    let code = tui::run(provider, base, initial_input).await?;
    resume.print();
    Ok(code)
}

/// Build the initial editor buffer from `@file` text and positional messages.
///
/// The file blocks join the first message exactly as they do for the first
/// request, and later positionals stay separate user messages; the editor only
/// flattens them with newlines and never sends them.
pub fn initial_input(file_text: &str, messages: &[String]) -> String {
    let mut parts = Vec::new();
    let mut rest = messages.iter();

    let mut first = String::from(file_text);
    if let Some(message) = rest.next() {
        first.push_str(message);
    }
    if !first.is_empty() {
        parts.push(first);
    }
    parts.extend(rest.cloned());
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "<file name=\"/w/a.txt\">\nA\n</file>\n";

    #[test]
    fn file_blocks_precede_the_first_positional_in_the_editor() {
        let messages = vec!["first".to_string(), "second".to_string()];
        assert_eq!(
            initial_input(FILE, &messages),
            format!("{FILE}first\nsecond")
        );
    }

    #[test]
    fn later_positionals_stay_on_their_own_lines() {
        let messages = vec!["first".to_string(), "second".to_string()];
        assert_eq!(initial_input("", &messages), "first\nsecond");
    }

    #[test]
    fn file_text_alone_fills_the_buffer() {
        assert_eq!(initial_input(FILE, &[]), FILE);
    }

    #[test]
    fn an_empty_initial_state_leaves_the_editor_empty() {
        assert_eq!(initial_input("", &[]), "");
    }
}
