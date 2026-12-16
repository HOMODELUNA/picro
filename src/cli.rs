//! Command-line parsing, validation, and run-mode selection.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;

use clap::Parser;

use crate::error::AppError;

pub use crate::model::ThinkingLevel;

/// picro command line.
#[derive(Debug, Parser, Clone)]
#[command(
    name = "picro",
    version,
    about = "A minimal LLM coding agent compatible with pi",
    override_usage = "picro [OPTIONS] [--] [@files...] [messages...]",
    disable_help_subcommand = true,
    disable_version_flag = true
)]
pub struct Cli {
    /// Execute the given prompt and print the final assistant text.
    #[arg(short = 'p', long = "print", help_heading = "Output")]
    pub print: bool,

    /// Print version information and exit.
    #[arg(short = 'v', long = "version", help_heading = "Output")]
    pub version: bool,

    /// Output mode: text, json, rpc, or http.
    #[arg(
        long = "mode",
        value_name = "text|json|rpc|http",
        help_heading = "Output"
    )]
    pub mode: Option<String>,

    /// List models from models.json and exit.
    #[arg(
        long = "list-models",
        value_name = "search",
        num_args = 0..=1,
        default_missing_value = "",
        help_heading = "Model"
    )]
    pub list_models: Option<String>,

    /// Restrict --model lookup to this provider.
    #[arg(long = "provider", value_name = "name", help_heading = "Model")]
    pub provider: Option<String>,

    /// Model ID, provider/id, or fuzzy pattern, with optional :thinking suffix.
    #[arg(long = "model", value_name = "pattern", help_heading = "Model")]
    pub model: Option<String>,

    /// Override the API key for this process. Requires --model or --models.
    #[arg(long = "api-key", value_name = "key", help_heading = "Model")]
    pub api_key: Option<String>,

    /// Thinking level.
    #[arg(
        long = "thinking",
        value_enum,
        value_name = "level",
        help_heading = "Model"
    )]
    pub thinking: Option<ThinkingLevel>,

    /// Comma-separated models available for startup and switching.
    #[arg(long = "models", value_name = "patterns", help_heading = "Model")]
    pub models: Option<String>,

    /// HTTP bind host (HTTP mode only).
    #[arg(long = "host", value_name = "host", help_heading = "Web UI")]
    pub host: Option<String>,

    /// HTTP bind port (HTTP mode only).
    #[arg(long = "port", value_name = "port", help_heading = "Web UI")]
    pub port: Option<u16>,

    /// Directory containing the built Web UI (HTTP mode only).
    #[arg(long = "webui-assets", value_name = "dir", help_heading = "Web UI")]
    pub webui_assets: Option<PathBuf>,

    /// Continue the most recent session in the current directory.
    #[arg(short = 'c', long = "continue", help_heading = "Session")]
    pub continue_session: bool,

    /// Open a session by path or full/partial ID.
    #[arg(long = "session", value_name = "path|id", help_heading = "Session")]
    pub session: Option<String>,

    /// Open or create a session with this ID in the current directory.
    #[arg(long = "session-id", value_name = "id", help_heading = "Session")]
    pub session_id: Option<String>,

    /// Override the session directory.
    #[arg(long = "session-dir", value_name = "dir", help_heading = "Session")]
    pub session_dir: Option<PathBuf>,

    /// Override the agent directory.
    #[arg(long = "agent-dir", value_name = "dir", help_heading = "Session")]
    pub agent_dir: Option<PathBuf>,

    /// Keep the session in memory instead of writing it to disk.
    #[arg(long = "no-session", help_heading = "Session")]
    pub no_session: bool,

    /// Set the session display name.
    #[arg(
        short = 'n',
        long = "name",
        value_name = "name",
        help_heading = "Session"
    )]
    pub name: Option<String>,

    /// Replace the tool selection.
    #[arg(
        short = 't',
        long = "tools",
        value_name = "list",
        help_heading = "Tools"
    )]
    pub tools: Option<String>,

    /// Exclude tools after selection (alias: -xt).
    #[arg(long = "exclude-tools", value_name = "list", help_heading = "Tools")]
    pub exclude_tools: Option<String>,

    /// Disable all built-in tools (alias: -nbt).
    #[arg(long = "no-builtin-tools", help_heading = "Tools")]
    pub no_builtin_tools: bool,

    /// Disable all tools (alias: -nt).
    #[arg(long = "no-tools", help_heading = "Tools")]
    pub no_tools: bool,

    /// Replace the default system preamble with text or a file's contents.
    #[arg(
        long = "system-prompt",
        value_name = "text|path",
        help_heading = "Prompt & resources"
    )]
    pub system_prompt: Option<String>,

    /// Append to the system prompt. May be repeated.
    #[arg(
        long = "append-system-prompt",
        value_name = "text|path",
        help_heading = "Prompt & resources"
    )]
    pub append_system_prompt: Vec<String>,

    /// Load an additional skill file or directory. May be repeated.
    #[arg(
        long = "skill",
        value_name = "path",
        help_heading = "Prompt & resources"
    )]
    pub skill: Vec<String>,

    /// Load an additional prompt template. May be repeated.
    #[arg(
        long = "prompt-template",
        value_name = "path",
        help_heading = "Prompt & resources"
    )]
    pub prompt_template: Vec<String>,

    /// Disable skill discovery and configuration (alias: -ns).
    #[arg(long = "no-skills", help_heading = "Prompt & resources")]
    pub no_skills: bool,

    /// Disable prompt template discovery and configuration (alias: -np).
    #[arg(long = "no-prompt-templates", help_heading = "Prompt & resources")]
    pub no_prompt_templates: bool,

    /// Disable AGENTS.md and CLAUDE.md discovery (alias: -nc).
    #[arg(long = "no-context-files", help_heading = "Prompt & resources")]
    pub no_context_files: bool,

    /// Trust project resources for this run.
    #[arg(short = 'a', long = "approve", help_heading = "Prompt & resources")]
    pub approve: bool,

    /// Do not trust project resources for this run (alias: -na).
    #[arg(long = "no-approve", help_heading = "Prompt & resources")]
    pub no_approve: bool,

    /// Compatibility flag; v1 performs no model-catalog network requests.
    #[arg(long = "offline", help_heading = "Compatibility")]
    pub offline: bool,

    /// Positional arguments: @files followed by messages.
    #[arg(value_name = "ARG")]
    pub positionals: Vec<String>,

    // The following flags are rejected after parsing. They are hidden from
    // --help, but defining them lets us emit a clear v1 compatibility error.
    #[arg(short = 'r', long = "resume", hide = true)]
    pub resume: bool,

    #[arg(long = "fork", hide = true)]
    pub fork: bool,

    #[arg(long = "export", hide = true)]
    pub export: bool,

    #[arg(short = 'e', long = "extension", value_name = "path", hide = true)]
    pub extensions: Vec<String>,

    #[arg(long = "no-extensions", hide = true)]
    pub no_extensions: bool,

    #[arg(
        long = "theme",
        value_name = "name",
        num_args = 0..=1,
        default_missing_value = "",
        hide = true
    )]
    pub theme: Option<String>,

    #[arg(
        long = "use-theme",
        value_name = "name",
        num_args = 0..=1,
        default_missing_value = "",
        hide = true
    )]
    pub use_theme: Option<String>,

    #[arg(long = "no-themes", hide = true)]
    pub no_themes: bool,

    #[arg(
        long = "tui-mode",
        value_name = "mode",
        num_args = 0..=1,
        default_missing_value = "",
        hide = true
    )]
    pub tui_mode: Option<String>,

    #[arg(
        long = "mcp",
        value_name = "config",
        num_args = 0..=1,
        default_missing_value = "",
        hide = true
    )]
    pub mcp: Option<String>,

    #[arg(long = "no-mcp", hide = true)]
    pub no_mcp: bool,
}

impl Cli {
    /// Parse arguments after expanding pi's multi-character short flags.
    pub fn try_parse_normalized_from<I, T>(itr: I) -> Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
    {
        let args: Vec<OsString> = itr.into_iter().map(Into::into).collect();
        <Self as Parser>::try_parse_from(normalize_args(args))
    }

    /// Validate combinations and reject v1-unsupported features.
    pub fn validate(&self) -> Result<(), AppError> {
        if let Some(mode) = self.mode.as_deref() {
            match mode {
                "text" | "json" | "rpc" | "http" => {}
                other => {
                    return Err(AppError::argument(format!(
                        "invalid value '{other}' for '--mode <text|json|rpc|http>'"
                    )));
                }
            }
        }

        let http_mode = self.mode.as_deref() == Some("http");
        if !http_mode {
            for (used, flag) in [
                (self.host.is_some(), "--host"),
                (self.port.is_some(), "--port"),
                (self.webui_assets.is_some(), "--webui-assets"),
            ] {
                if used {
                    return Err(AppError::argument(format!("{flag} requires --mode http")));
                }
            }
        }

        if self.print && self.mode.as_deref() == Some("json") {
            return Err(AppError::argument(
                "--print cannot be used with --mode json",
            ));
        }

        if self.mode.as_deref() == Some("rpc") {
            if self.print {
                return Err(AppError::argument("--print cannot be used with --mode rpc"));
            }
            if !self.message_args().next().is_none() {
                return Err(AppError::argument(
                    "--mode rpc reads commands from stdin and takes no prompt argument",
                ));
            }
        }

        if self.mode.as_deref() == Some("http") {
            if self.print {
                return Err(AppError::argument(
                    "--print cannot be used with --mode http",
                ));
            }
            if !self.message_args().next().is_none() {
                return Err(AppError::argument("--mode http takes no prompt argument"));
            }
        }

        if self.provider.is_some() && self.model.is_none() {
            return Err(AppError::argument("--provider requires --model"));
        }

        if self.api_key.is_some() && self.model.is_none() && self.models.is_none() {
            return Err(AppError::argument("--api-key requires --model or --models"));
        }

        if self.session.is_some() && self.session_id.is_some() {
            return Err(AppError::argument(
                "--session cannot be used with --session-id",
            ));
        }

        if self.no_session {
            for (used, flag) in [
                (self.continue_session, "--continue"),
                (self.session.is_some(), "--session"),
                (self.session_id.is_some(), "--session-id"),
            ] {
                if used {
                    return Err(AppError::argument(format!(
                        "--no-session cannot be used with {flag}"
                    )));
                }
            }
        }

        if self.continue_session {
            for (used, flag) in [
                (self.session.is_some(), "--session"),
                (self.session_id.is_some(), "--session-id"),
            ] {
                if used {
                    return Err(AppError::argument(format!(
                        "--continue cannot be used with {flag}"
                    )));
                }
            }
        }

        if let Some(id) = &self.session_id {
            crate::session::validate_id(id)?;
        }

        if let Some(tui_mode) = self.tui_mode.as_deref() {
            if crate::tui::viewport::ViewportMode::parse(tui_mode).is_none() {
                return Err(AppError::argument(format!(
                    "invalid value '{tui_mode}' for '--tui-mode <fullscreen|inline|regular>'"
                )));
            }
        }

        for (used, flag) in [
            (self.resume, "--resume"),
            (self.fork, "--fork"),
            (self.export, "--export"),
            (self.no_extensions, "--no-extensions"),
            (self.no_themes, "--no-themes"),
            (self.no_mcp, "--no-mcp"),
        ] {
            if used {
                return Err(AppError::unsupported(flag));
            }
        }

        if !self.extensions.is_empty() {
            return Err(AppError::unsupported("--extension"));
        }
        if self.theme.is_some() {
            return Err(AppError::unsupported("--theme"));
        }
        if self.use_theme.is_some() {
            return Err(AppError::unsupported("--use-theme"));
        }
        if self.mcp.is_some() {
            return Err(AppError::unsupported("--mcp"));
        }

        Ok(())
    }

    /// Positional `@file` arguments, without the leading `@`.
    pub fn file_args(&self) -> impl Iterator<Item = &str> {
        self.positionals
            .iter()
            .filter_map(|arg| arg.strip_prefix('@'))
    }

    /// Positional message arguments.
    pub fn message_args(&self) -> impl Iterator<Item = &str> {
        self.positionals
            .iter()
            .filter(|arg| !arg.starts_with('@'))
            .map(String::as_str)
    }
}

/// Expand pi's multi-character short flags before clap sees them.
fn normalize_args(args: Vec<OsString>) -> Vec<OsString> {
    args.into_iter()
        .enumerate()
        .map(|(index, arg)| {
            if index == 0 {
                return arg;
            }

            let Some(value) = arg.to_str() else {
                return arg;
            };

            let replacement = match value {
                "-ns" => Some("--no-skills"),
                "-np" => Some("--no-prompt-templates"),
                "-nc" => Some("--no-context-files"),
                "-na" => Some("--no-approve"),
                "-nbt" => Some("--no-builtin-tools"),
                "-nt" => Some("--no-tools"),
                "-xt" => Some("--exclude-tools"),
                "-ne" => Some("--no-extensions"),
                _ if value.starts_with("-xt=") => {
                    return OsString::from(format!("--exclude-tools={}", &value[4..]));
                }
                _ => None,
            };

            replacement
                .map(OsString::from)
                .unwrap_or_else(|| arg.clone())
        })
        .collect()
}

/// Recognize pi subcommands that v1 does not implement.
pub fn unsupported_subcommand(args: &[OsString]) -> Option<String> {
    const COMMANDS: &[&str] = &[
        "install",
        "remove",
        "uninstall",
        "update",
        "list",
        "config",
        "auth",
        "mcp",
    ];

    let command = args.get(1)?.to_str()?;
    COMMANDS.contains(&command).then(|| command.to_string())
}

/// Extract the first line of a clap error, without clap's `error: ` prefix.
pub fn clap_error_message(err: &clap::Error) -> String {
    let text = err.to_string();
    let line = text.lines().next().unwrap_or("invalid arguments");
    line.strip_prefix("error: ").unwrap_or(line).to_string()
}

/// Run mode selected from flags and terminal attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    Interactive,
    Print,
    Json,
    Rpc,
    Http,
    ListModels,
}

/// Whether stdin and stdout are terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stdio {
    pub stdin_is_tty: bool,
    pub stdout_is_tty: bool,
}

impl Stdio {
    pub fn detect() -> Self {
        Self {
            stdin_is_tty: std::io::stdin().is_terminal(),
            stdout_is_tty: std::io::stdout().is_terminal(),
        }
    }

    pub fn both_tty(self) -> bool {
        self.stdin_is_tty && self.stdout_is_tty
    }
}

/// Select the run mode according to spec section 3.1.
pub fn select_mode(cli: &Cli, stdio: Stdio) -> Result<RunMode, AppError> {
    if cli.list_models.is_some() {
        return Ok(RunMode::ListModels);
    }

    if let Some(mode) = cli.mode.as_deref() {
        return match mode {
            "json" => Ok(RunMode::Json),
            "text" => {
                if cli.print || !stdio.both_tty() {
                    Ok(RunMode::Print)
                } else {
                    Ok(RunMode::Interactive)
                }
            }
            "rpc" => Ok(RunMode::Rpc),
            "http" => Ok(RunMode::Http),
            other => Err(AppError::argument(format!(
                "invalid value '{other}' for '--mode <text|json|rpc|http>'"
            ))),
        };
    }

    if cli.print || !stdio.both_tty() {
        Ok(RunMode::Print)
    } else {
        Ok(RunMode::Interactive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        let mut values = vec!["picro"];
        values.extend_from_slice(args);
        Cli::try_parse_normalized_from(values).expect("arguments should parse")
    }

    fn tty() -> Stdio {
        Stdio {
            stdin_is_tty: true,
            stdout_is_tty: true,
        }
    }

    fn redirected() -> Stdio {
        Stdio {
            stdin_is_tty: false,
            stdout_is_tty: false,
        }
    }

    #[test]
    fn parses_print_and_messages() {
        let cli = parse(&["-p", "hello", "world"]);
        assert!(cli.print);
        assert_eq!(cli.positionals, ["hello", "world"]);
    }

    #[test]
    fn double_dash_stops_option_parsing() {
        let cli = parse(&["--", "-p", "hello"]);
        assert!(!cli.print);
        assert_eq!(cli.positionals, ["-p", "hello"]);
    }

    #[test]
    fn normalizes_pi_multi_character_short_flags() {
        let cli = parse(&["-ns", "-np", "-nc", "-na", "-nbt", "-nt", "-xt", "read"]);
        assert!(!cli.approve);
        assert!(cli.no_approve);
        assert!(cli.no_skills);
        assert!(cli.no_prompt_templates);
        assert!(cli.no_context_files);
        assert!(cli.no_approve);
        assert!(cli.no_builtin_tools);
        assert!(cli.no_tools);
        assert_eq!(cli.exclude_tools.as_deref(), Some("read"));

        let cli = parse(&["-xt=read,write"]);
        assert_eq!(cli.exclude_tools.as_deref(), Some("read,write"));

        let cli = parse(&["-a"]);
        assert!(cli.approve);
        assert!(!cli.no_approve);
    }

    #[test]
    fn does_not_confuse_name_with_multi_character_flags() {
        let cli = parse(&["-n", "session-name"]);
        assert_eq!(cli.name.as_deref(), Some("session-name"));
        assert!(!cli.no_skills);
    }

    #[test]
    fn parses_optional_list_models_search() {
        assert_eq!(parse(&["--list-models"]).list_models.as_deref(), Some(""));
        assert_eq!(
            parse(&["--list-models", "gpt"]).list_models.as_deref(),
            Some("gpt")
        );
        assert!(parse(&[]).list_models.is_none());
    }

    #[test]
    fn parses_thinking_levels() {
        assert_eq!(
            parse(&["--thinking", "xhigh"]).thinking,
            Some(ThinkingLevel::Xhigh)
        );
    }

    #[test]
    fn selects_interactive_only_when_both_streams_are_ttys() {
        assert_eq!(
            select_mode(&parse(&[]), tty()).unwrap(),
            RunMode::Interactive
        );
        assert_eq!(
            select_mode(&parse(&[]), redirected()).unwrap(),
            RunMode::Print
        );
        assert_eq!(
            select_mode(
                &parse(&[]),
                Stdio {
                    stdin_is_tty: false,
                    stdout_is_tty: true,
                }
            )
            .unwrap(),
            RunMode::Print
        );
        assert_eq!(
            select_mode(
                &parse(&[]),
                Stdio {
                    stdin_is_tty: true,
                    stdout_is_tty: false,
                }
            )
            .unwrap(),
            RunMode::Print
        );
    }

    #[test]
    fn explicit_modes_override_terminal_detection() {
        assert_eq!(select_mode(&parse(&["-p"]), tty()).unwrap(), RunMode::Print);
        assert_eq!(
            select_mode(&parse(&["--mode", "json"]), tty()).unwrap(),
            RunMode::Json
        );
        assert_eq!(
            select_mode(&parse(&["--mode", "text"]), tty()).unwrap(),
            RunMode::Interactive
        );
        assert_eq!(
            select_mode(&parse(&["--mode", "text"]), redirected()).unwrap(),
            RunMode::Print
        );
        assert_eq!(
            select_mode(&parse(&["--list-models"]), tty()).unwrap(),
            RunMode::ListModels
        );
    }

    #[test]
    fn parses_http_mode_options() {
        let cli = parse(&[
            "--mode",
            "http",
            "--host",
            "0.0.0.0",
            "--port",
            "8080",
            "--webui-assets",
            "web/dist",
        ]);
        assert_eq!(cli.host.as_deref(), Some("0.0.0.0"));
        assert_eq!(cli.port, Some(8080));
        assert_eq!(cli.webui_assets, Some(PathBuf::from("web/dist")));
        assert!(cli.validate().is_ok());
        assert_eq!(select_mode(&cli, tty()).unwrap(), RunMode::Http);
    }

    #[test]
    fn webui_options_require_http_mode() {
        for args in [
            vec!["--host", "127.0.0.1"],
            vec!["--port", "8080"],
            vec!["--webui-assets", "web/dist"],
        ] {
            let err = parse(&args).validate().unwrap_err();
            assert!(
                err.to_string().contains("requires --mode http"),
                "{args:?}: {err}"
            );
        }
    }

    #[test]
    fn http_mode_rejects_print_and_prompt_arguments() {
        assert!(
            parse(&["--mode", "http", "-p"])
                .validate()
                .unwrap_err()
                .to_string()
                .contains("--print cannot be used with --mode http")
        );
        assert!(
            parse(&["--mode", "http", "hi"])
                .validate()
                .unwrap_err()
                .to_string()
                .contains("takes no prompt argument")
        );
        assert!(parse(&["--mode", "http"]).validate().is_ok());
    }

    #[test]
    fn accepts_rpc_mode_and_rejects_prompt_arguments() {
        assert!(
            parse(&["--mode", "rpc"]).validate().is_ok(),
            "rpc mode is supported"
        );
        assert_eq!(
            select_mode(&parse(&["--mode", "rpc"]), tty()).unwrap(),
            RunMode::Rpc
        );
        assert_eq!(
            select_mode(&parse(&["--mode", "rpc"]), redirected()).unwrap(),
            RunMode::Rpc
        );
        let err = parse(&["--mode", "rpc", "hello"]).validate().unwrap_err();
        assert_eq!(
            err.to_string(),
            "picro: argument: --mode rpc reads commands from stdin and takes no prompt argument"
        );
        let err = parse(&["--mode", "rpc", "-p"]).validate().unwrap_err();
        assert_eq!(
            err.to_string(),
            "picro: argument: --print cannot be used with --mode rpc"
        );
        assert_eq!(err.exit_code(), 1);
    }

    #[test]
    fn validates_flag_combinations() {
        assert!(parse(&["--provider", "openai"]).validate().is_err());
        assert!(parse(&["--api-key", "secret"]).validate().is_err());
        assert!(
            parse(&["--print", "--mode", "json", "hi"])
                .validate()
                .is_err()
        );
        assert!(
            parse(&["--session", "a", "--session-id", "b"])
                .validate()
                .is_err()
        );
        assert!(parse(&["--mode", "text", "-p", "hi"]).validate().is_ok());
    }

    #[test]
    fn rejects_conflicting_session_flags() {
        for args in [
            vec!["--no-session", "--continue"],
            vec!["--no-session", "--session", "a"],
            vec!["--no-session", "--session-id", "a"],
            vec!["--continue", "--session", "a"],
            vec!["--continue", "--session-id", "a"],
        ] {
            let err = parse(&args).validate().unwrap_err();
            assert_eq!(err.exit_code(), 1, "{args:?}");
            assert!(
                err.to_string().contains("cannot be used with"),
                "{args:?}: {err}"
            );
        }

        assert!(parse(&["--no-session", "hi"]).validate().is_ok());
        assert!(parse(&["--continue"]).validate().is_ok());
        assert!(parse(&["--session", "a"]).validate().is_ok());
    }

    #[test]
    fn rejects_v1_unsupported_flags() {
        for args in [
            vec!["--fork"],
            vec!["--export"],
            vec!["-r"],
            vec!["-e", "extension.ts"],
            vec!["--no-extensions"],
            vec!["--theme", "dark"],
            vec!["--use-theme", "dark"],
            vec!["--no-themes"],
            vec!["--mcp"],
            vec!["--no-mcp"],
        ] {
            let cli = parse(&args);
            assert!(cli.validate().is_err(), "{args:?} should be rejected");
        }

        assert!(parse(&["--tui-mode", "fullscreen"]).validate().is_ok());
        assert!(parse(&["--tui-mode", "inline"]).validate().is_ok());
        assert!(parse(&["--tui-mode", "regular"]).validate().is_ok());
        assert!(parse(&["--tui-mode", "split"]).validate().is_err());
        assert!(parse(&["--tui-mode"]).validate().is_err());
    }

    #[test]
    fn recognizes_unsupported_subcommands_only_as_the_first_argument() {
        let args = |values: &[&str]| values.iter().map(OsString::from).collect::<Vec<OsString>>();
        assert_eq!(
            unsupported_subcommand(&args(&["picro", "install"])),
            Some("install".to_string())
        );
        assert_eq!(
            unsupported_subcommand(&args(&["picro", "--", "install"])),
            None
        );
        assert_eq!(
            unsupported_subcommand(&args(&["picro", "-p", "install"])),
            None
        );
    }

    #[test]
    fn double_dash_keeps_leading_dash_messages_and_files() {
        let cli = parse(&["-p", "--", "-hello", "@notes.txt"]);
        assert!(cli.print);
        assert_eq!(cli.message_args().collect::<Vec<_>>(), ["-hello"]);
        assert_eq!(cli.file_args().collect::<Vec<_>>(), ["notes.txt"]);
    }

    #[test]
    fn separates_file_and_message_positionals() {
        let cli = parse(&["@one.txt", "hello", "@two.txt"]);
        assert_eq!(cli.file_args().collect::<Vec<_>>(), ["one.txt", "two.txt"]);
        assert_eq!(cli.message_args().collect::<Vec<_>>(), ["hello"]);
    }
}
