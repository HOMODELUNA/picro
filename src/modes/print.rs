//! Print mode: run one turn and write the final assistant text
//! (spec sections 3.1, 4.7, and 7.1).
//!
//! All non-stdout behavior follows the spec's exit codes: `stop` exits 0,
//! `length`, provider errors, and missing prompts exit 1, and `aborted` exits
//! 130. Tool calls are executed locally, so only the final assistant text ever
//! reaches stdout.

use std::io::{IsTerminal, Read, Write};

use crate::agent;
use crate::cli::Cli;
use crate::config::auth::{self, AuthFile};
use crate::config::{self, Diagnostics};
use crate::error::AppError;
use crate::exit;
use crate::model::resolve::{self, Selection};
use crate::prompt;
use crate::provider::{ChatRequest, HttpProvider, Message, Provider, StopReason};
use crate::session;
use crate::tools::{self, ShellSettings, ToolContext, ToolSet};

/// Read stdin when it is redirected, otherwise report no piped input.
pub fn read_stdin() -> Result<Option<String>, AppError> {
    if std::io::stdin().is_terminal() {
        return Ok(None);
    }

    let mut buffer = String::new();
    std::io::stdin()
        .read_to_string(&mut buffer)
        .map_err(|err| AppError::runtime(format!("cannot read stdin: {err}")))?;
    Ok(Some(buffer))
}

/// Build and run one print-mode turn with the real HTTP provider.
pub fn run_blocking(
    cli: &Cli,
    diagnostics: &mut Diagnostics,
    out: &mut dyn Write,
) -> Result<i32, AppError> {
    let stdin = read_stdin()?;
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
    if cli.file_args().next().is_some() {
        return Err(AppError::runtime("@file arguments are not implemented yet"));
    }

    let messages = collect_messages(stdin.as_deref(), &cli.positionals)?;

    let config = config::load(cli.agent_dir.as_deref(), diagnostics)?;
    let selection = Selection {
        provider: cli.provider.as_deref(),
        model: cli.model.as_deref(),
        models: cli.models.as_deref(),
        thinking: cli.thinking,
    };
    let selected = resolve::select(&config.registry, &config.settings, &selection)?;

    let auth_file = AuthFile::load(&config.agent_dir)?;
    let credentials =
        auth::resolve_with_process(&selected.model, &auth_file, cli.api_key.as_deref())?;

    let tool_selection = tools::Selection::from_cli(cli, config.settings.default_tools.as_deref());
    let tool_set = ToolSet::from_selection(&tool_selection)?;
    let declarations = tool_set.declarations();
    let prompt_options = prompt::options_from_cli(
        cli,
        declarations.clone(),
        &config.agent_dir,
        cli.no_context_files,
        diagnostics,
    )?;
    let mut tool_context = ToolContext::new(prompt_options.cwd.clone())
        .with_model(
            selected.model.provider.clone(),
            selected.model.id.clone(),
            selected.thinking,
        )
        .with_shell(ShellSettings::new(
            config.settings.shell_path.clone(),
            config.settings.shell_command_prefix.clone(),
        ));

    // Open the session before the first request so its file, lock, and ID are
    // stable for the whole run (spec sections 10.6 and 10.7).
    let mut session_options =
        session::OpenOptions::new(prompt_options.cwd.clone(), &config.agent_dir).with_process_env();
    session_options.cli_session_dir = cli.session_dir.clone();
    session_options.settings_session_dir = config.settings.session_dir.clone();
    session_options.continue_session = cli.continue_session;
    session_options.session = cli.session.as_deref();
    session_options.session_id = cli.session_id.as_deref();
    session_options.no_session = cli.no_session;
    let mut session = session::open(&session_options, diagnostics)?;
    tool_context = tool_context.with_session(
        session.id(),
        session.file().map(std::path::Path::to_path_buf),
    );

    if let Some(name) = cli.name.as_deref() {
        session.append_session_info(name)?;
    }

    // The system entry precedes this turn's user messages; only changed sections
    // and tools are written when continuing a session.
    session.record_system_prompt(&prompt::sections(&prompt_options), &declarations)?;

    let history = session.history().to_vec();
    for message in &messages {
        session.append_user(message)?;
    }

    let mut provider_messages = Vec::with_capacity(history.len() + messages.len() + 1);
    provider_messages.push(Message::System {
        content: prompt::build(&prompt_options),
    });
    provider_messages.extend(history);
    provider_messages.extend(
        messages
            .into_iter()
            .map(|content| Message::User { content }),
    );

    let request = ChatRequest {
        model: selected.model,
        credentials,
        messages: provider_messages,
        tools: declarations,
        thinking: selected.thinking,
    };

    let result = agent::run(
        provider,
        &request,
        &tool_set,
        &tool_context,
        Some(&mut session),
    )
    .await?;
    finish(&result, out)
}

/// Merge piped stdin, the first positional, and the remaining positionals per
/// spec section 4.7.
///
/// Piped stdin is used verbatim, including trailing whitespace, because the spec
/// sends "all of stdin". Whitespace-only stdin counts as no stdin. The first
/// user message is stdin followed directly by the first positional, with no
/// inserted separator, and every later positional becomes its own user message.
pub fn collect_messages(stdin: Option<&str>, messages: &[String]) -> Result<Vec<String>, AppError> {
    let stdin = stdin.filter(|text| !text.trim().is_empty());

    let mut result = Vec::new();
    let mut rest = messages.iter();
    match (stdin, rest.next()) {
        (Some(stdin), Some(first)) => result.push(format!("{stdin}{first}")),
        (Some(stdin), None) => result.push(stdin.to_string()),
        (None, Some(first)) => result.push(first.clone()),
        (None, None) => {}
    }
    result.extend(rest.cloned());

    if result.iter().all(|message| message.trim().is_empty()) {
        return Err(AppError::argument(
            "no prompt provided; pass a message argument or pipe stdin",
        ));
    }

    Ok(result)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdin_comes_before_the_first_message() {
        let messages = vec!["first".to_string(), "second".to_string()];
        assert_eq!(
            collect_messages(Some("piped\n"), &messages).unwrap(),
            ["piped\nfirst", "second"]
        );
    }

    #[test]
    fn stdin_without_trailing_newline_is_concatenated_directly() {
        let messages = vec!["first".to_string()];
        assert_eq!(
            collect_messages(Some("piped"), &messages).unwrap(),
            ["pipedfirst"]
        );
    }

    #[test]
    fn later_positionals_become_their_own_messages() {
        let messages = vec!["one".to_string(), "two".to_string(), "three".to_string()];
        assert_eq!(
            collect_messages(None, &messages).unwrap(),
            ["one", "two", "three"]
        );
    }

    #[test]
    fn stdin_alone_is_one_message() {
        assert_eq!(
            collect_messages(Some("  piped  \n"), &[]).unwrap(),
            ["  piped  \n"]
        );
        assert_eq!(collect_messages(Some("only"), &[]).unwrap(), ["only"]);
    }

    #[test]
    fn empty_stdin_is_ignored() {
        let messages = vec!["hello".to_string()];
        assert_eq!(
            collect_messages(Some(" \n\n"), &messages).unwrap(),
            ["hello"]
        );
    }

    #[test]
    fn no_prompt_is_an_argument_error() {
        let err = collect_messages(None, &[]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("no prompt provided"));

        let err = collect_messages(Some("\n"), &["  ".to_string()]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
    }
}
