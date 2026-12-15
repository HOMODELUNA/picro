//! Built-in tools: declarations, selection, and ordered parallel execution
//! (spec sections 8.1–8.7).
//!
//! v1 registers four built-in tools: [`ReadTool`], [`BashTool`], [`EditTool`],
//! and [`WriteTool`]. `edit` and `write` share one in-process lock per file, so
//! mutations of the same path never interleave. There is no permission system
//! and no sandbox: tools run with the privileges of the process user, and
//! relative paths resolve against the session working directory (spec section
//! 8.7).

mod atomic;
mod bash;
mod edit;
mod lock;
mod path;
mod read;
pub mod truncate;
mod write;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use futures::future::join_all;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, ErrorCategory};
use crate::model::ThinkingLevel;
use crate::provider::{ToolCall, ToolDeclaration};

pub use bash::{BASH_DESCRIPTION, BASH_SUMMARY, BashTool, ShellSettings, resolve_shell};
pub use edit::{EDIT_DESCRIPTION, EDIT_SUMMARY, EditTool, edit_parameters};
pub use read::{READ_DESCRIPTION, READ_SUMMARY, ReadTool};
pub use truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, GREP_MAX_LINE_LENGTH};
pub use write::{WRITE_DESCRIPTION, WRITE_SUMMARY, WriteTool, write_parameters};

/// Built-in tool names, in canonical declaration order (spec section 8.1).
pub const BUILTIN_NAMES: [&str; 4] = ["read", "bash", "edit", "write"];

/// Result of one tool execution.
///
/// The model only sees [`ToolOutput::content`]; `is_error` marks failures for
/// the caller (print mode does not fail the process on them). `details` carries
/// structured results for the UI, such as the `edit` diff (spec section 8.4); it
/// is never part of the tool result sent to the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
    pub details: Option<Value>,
}

impl ToolOutput {
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
            details: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            content: message.into(),
            is_error: true,
            details: None,
        }
    }

    /// Attach UI-only details to a result (they are not sent to the model).
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}

/// Where tools run.
///
/// `cwd` is the session working directory. The remaining fields carry the
/// context that `bash` injects into child processes (spec section 5.7): the
/// selected model, an optional session, the shell settings from `settings.json`,
/// and the cancellation token used by Esc/Ctrl+C.
#[derive(Debug, Clone, Default)]
pub struct ToolContext {
    /// Session working directory; relative tool paths resolve against it.
    pub cwd: PathBuf,
    /// Provider ID of the selected model, injected as `PI_PROVIDER`.
    pub provider: Option<String>,
    /// Model ID of the selected model, injected as `PI_MODEL`.
    pub model: Option<String>,
    /// Selected thinking level, injected as `PI_REASONING_LEVEL`.
    pub thinking: Option<ThinkingLevel>,
    /// Session ID, injected as `PI_SESSION_ID`; unset without a session.
    pub session_id: Option<String>,
    /// Session file path, injected as `PI_SESSION_FILE`; unset for in-memory
    /// sessions.
    pub session_file: Option<PathBuf>,
    /// `settings.shellPath` and `settings.shellCommandPrefix`.
    pub shell: ShellSettings,
    /// Cancelling this token terminates a running command and its process
    /// group, and the tool reports `Command aborted`.
    pub cancel: Option<CancellationToken>,
}

impl ToolContext {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            ..Self::default()
        }
    }

    /// Record the selected model for `PI_PROVIDER`, `PI_MODEL`, and
    /// `PI_REASONING_LEVEL`.
    pub fn with_model(
        mut self,
        provider: impl Into<String>,
        model: impl Into<String>,
        thinking: ThinkingLevel,
    ) -> Self {
        self.provider = Some(provider.into());
        self.model = Some(model.into());
        self.thinking = Some(thinking);
        self
    }

    /// Record the session identity for `PI_SESSION_ID` and `PI_SESSION_FILE`.
    pub fn with_session(mut self, id: impl Into<String>, file: Option<PathBuf>) -> Self {
        self.session_id = Some(id.into());
        self.session_file = file;
        self
    }

    /// Apply the shell settings from `settings.json`.
    pub fn with_shell(mut self, shell: ShellSettings) -> Self {
        self.shell = shell;
        self
    }

    /// Make the context abortable.
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = Some(cancel);
        self
    }
}

/// Boxed tool future, so [`Tool`] stays object safe and `bash` can become
/// asynchronous without reshaping the agent loop.
pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>>;

/// One built-in tool.
pub trait Tool: Send + Sync {
    /// Name used in declarations and tool calls.
    fn name(&self) -> &str;
    /// Short summary used in the `<tools>` section (spec section 9.3).
    fn summary(&self) -> &str;
    /// Long description advertised in the provider declaration (spec appendix
    /// B); it is not used in the system prompt.
    fn description(&self) -> &str;
    /// JSON schema of the arguments object.
    fn parameters(&self) -> Value;

    /// Execute one call. Argument validation belongs to the tool so failures
    /// become `isError` results instead of process errors.
    fn execute<'a>(&'a self, context: ToolContext, arguments: Value) -> ToolFuture<'a>;
}

/// All built-in tools in canonical order.
pub fn builtin_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ReadTool),
        Arc::new(BashTool),
        Arc::new(EditTool),
        Arc::new(WriteTool),
    ]
}

/// Tool selection inputs from settings and the command line (spec section 8.1).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// `settings.defaultTools`; project settings already merged into it.
    pub default_tools: Option<Vec<String>>,
    /// `--tools`: comma-separated names and `+name`/`-name` adjustments.
    pub cli_tools: Option<String>,
    /// `--exclude-tools`: comma-separated names and `*` patterns.
    pub exclude_tools: Option<String>,
    /// `--no-tools`.
    pub no_tools: bool,
    /// `--no-builtin-tools`.
    pub no_builtin_tools: bool,
}

impl Selection {
    /// Build the selection from parsed CLI flags and loaded settings.
    pub fn from_cli(cli: &crate::cli::Cli, default_tools: Option<&[String]>) -> Self {
        Self {
            default_tools: default_tools.map(<[String]>::to_vec),
            cli_tools: cli.tools.clone(),
            exclude_tools: cli.exclude_tools.clone(),
            no_tools: cli.no_tools,
            no_builtin_tools: cli.no_builtin_tools,
        }
    }
}

/// Resolve the selected tool names, in selection order.
///
/// Pure names replace the inherited selection; `+name`/`-name` entries adjust
/// it in order. `--exclude-tools` runs after every list and supports `*`
/// patterns. `--no-builtin-tools` then removes the built-ins and `--no-tools`
/// clears everything, so neither flag can be undone by `defaultTools`,
/// `--tools`, or `--exclude-tools` (spec section 8.1). Unknown names are
/// rejected.
pub fn select_names(selection: &Selection) -> Result<Vec<String>, AppError> {
    let mut selected = BUILTIN_NAMES.map(str::to_string).to_vec();

    if let Some(entries) = &selection.default_tools {
        selected = apply_entries(selected, entries, ErrorCategory::Config)?;
    }

    if let Some(list) = &selection.cli_tools {
        let entries = split_list(list);
        selected = apply_entries(selected, &entries, ErrorCategory::Argument)?;
    }

    if let Some(list) = &selection.exclude_tools {
        let patterns = split_list(list);
        selected.retain(|name| !patterns.iter().any(|pattern| glob_match(pattern, name)));
    }

    if selection.no_builtin_tools {
        selected.retain(|name| !BUILTIN_NAMES.contains(&name.as_str()));
    }

    if selection.no_tools {
        selected.clear();
    }

    Ok(selected)
}

/// Resolve the selected tools, ordered as selected.
pub fn select(selection: &Selection) -> Result<Vec<Arc<dyn Tool>>, AppError> {
    let names = select_names(selection)?;
    let mut tools = builtin_tools()
        .into_iter()
        .map(|tool| (tool.name().to_string(), tool))
        .collect::<BTreeMap<_, _>>();
    Ok(names
        .into_iter()
        .filter_map(|name| tools.remove(&name))
        .collect())
}

/// The tools advertised to, and callable by, the model.
#[derive(Clone, Default)]
pub struct ToolSet {
    tools: Vec<Arc<dyn Tool>>,
}

impl ToolSet {
    pub fn new(tools: Vec<Arc<dyn Tool>>) -> Self {
        Self { tools }
    }

    /// Resolve and wrap a [`Selection`].
    pub fn from_selection(selection: &Selection) -> Result<Self, AppError> {
        Ok(Self::new(select(selection)?))
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Selected tool names, in selection order.
    pub fn names(&self) -> Vec<&str> {
        self.tools.iter().map(|tool| tool.name()).collect()
    }

    /// Declarations in selection order (spec appendix B).
    pub fn declarations(&self) -> Vec<ToolDeclaration> {
        self.tools
            .iter()
            .map(|tool| ToolDeclaration {
                name: tool.name().to_string(),
                summary: tool.summary().to_string(),
                description: tool.description().to_string(),
                parameters: tool.parameters(),
            })
            .collect()
    }

    /// Execute calls in parallel and return the results in call order.
    ///
    /// The model's results may complete out of order; the caller relies on this
    /// ordering to append tool results in the original `toolCall` order.
    pub async fn execute(&self, context: &ToolContext, calls: &[ToolCall]) -> Vec<ToolOutput> {
        join_all(calls.iter().map(|call| self.execute_one(context, call))).await
    }

    /// Execute one call, turning unknown tools and non-object arguments into
    /// `isError` results.
    pub async fn execute_one(&self, context: &ToolContext, call: &ToolCall) -> ToolOutput {
        let Some(tool) = self
            .tools
            .iter()
            .find(|tool| tool.name() == call.name.as_str())
        else {
            let available = match self.names().as_slice() {
                [] => "(none)".to_string(),
                names => names.join(", "),
            };
            return ToolOutput::error(format!(
                "Unknown tool: {}. Available tools: {available}",
                call.name
            ));
        };

        if !call.arguments.is_object() {
            return ToolOutput::error(format!(
                "Invalid arguments for tool {}: expected a JSON object",
                call.name
            ));
        }

        tool.execute(context.clone(), call.arguments.clone()).await
    }
}

/// Split a comma-separated CLI list, dropping empty entries.
fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}

/// Apply one tool list to an inherited selection (spec section 8.1).
fn apply_entries(
    inherited: Vec<String>,
    entries: &[String],
    category: ErrorCategory,
) -> Result<Vec<String>, AppError> {
    let entries = entries
        .iter()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .collect::<Vec<_>>();

    for entry in &entries {
        let name = entry.trim_start_matches(['+', '-']);
        if name.is_empty() {
            continue;
        }
        if !BUILTIN_NAMES.contains(&name) {
            return Err(AppError::new(
                category,
                format!(
                    "unknown tool '{name}'; built-in tools are {}",
                    BUILTIN_NAMES.join(", ")
                ),
            ));
        }
    }

    let pure = entries
        .iter()
        .filter(|entry| !entry.starts_with('+') && !entry.starts_with('-'))
        .map(|entry| entry.to_string())
        .collect::<Vec<_>>();

    let mut selected = if pure.is_empty() { inherited } else { pure };

    for entry in &entries {
        if let Some(name) = entry.strip_prefix('+') {
            if !name.is_empty() && !selected.iter().any(|item| item == name) {
                selected.push(name.to_string());
            }
        } else if let Some(name) = entry.strip_prefix('-') {
            selected.retain(|item| item != name);
        }
    }

    let mut deduped: Vec<String> = Vec::with_capacity(selected.len());
    for name in selected {
        if !deduped.contains(&name) {
            deduped.push(name);
        }
    }
    Ok(deduped)
}

/// Minimal glob matcher for `--exclude-tools`: `*` matches any run of
/// characters (including none), `?` matches one character.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    fn go(pattern: &[char], name: &[char]) -> bool {
        match pattern.first() {
            None => name.is_empty(),
            Some('*') => (0..=name.len()).any(|index| go(&pattern[1..], &name[index..])),
            Some('?') => !name.is_empty() && go(&pattern[1..], &name[1..]),
            Some(expected) => name.first() == Some(expected) && go(&pattern[1..], &name[1..]),
        }
    }

    let pattern = pattern.chars().collect::<Vec<_>>();
    let name = name.chars().collect::<Vec<_>>();
    go(&pattern, &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(selection: Selection) -> Vec<String> {
        select_names(&selection).expect("selection should resolve")
    }

    fn cli_list(value: &str) -> Option<String> {
        Some(value.to_string())
    }

    #[test]
    fn defaults_are_all_builtin_tools_in_order() {
        assert_eq!(
            names(Selection::default()),
            ["read", "bash", "edit", "write"]
        );
    }

    #[test]
    fn pure_names_replace_the_selection() {
        assert_eq!(
            names(Selection {
                cli_tools: cli_list("write,read"),
                ..Selection::default()
            }),
            ["write", "read"]
        );
    }

    #[test]
    fn adjustments_modify_the_inherited_selection_in_order() {
        assert_eq!(
            names(Selection {
                cli_tools: cli_list("-bash,-edit"),
                ..Selection::default()
            }),
            ["read", "write"]
        );

        // A pure name list followed by adjustments first replaces, then adjusts.
        assert_eq!(
            names(Selection {
                cli_tools: cli_list("read,write,-write,+bash"),
                ..Selection::default()
            }),
            ["read", "bash"]
        );
    }

    #[test]
    fn default_tools_apply_before_the_command_line() {
        assert_eq!(
            names(Selection {
                default_tools: Some(vec!["read".to_string(), "+bash".to_string()]),
                cli_tools: cli_list("-bash"),
                ..Selection::default()
            }),
            ["read"]
        );
    }

    #[test]
    fn exclude_globs_run_last() {
        assert_eq!(
            names(Selection {
                exclude_tools: cli_list("b*,?rite"),
                ..Selection::default()
            }),
            ["read", "edit"]
        );

        assert_eq!(
            names(Selection {
                cli_tools: cli_list("read"),
                exclude_tools: cli_list("*"),
                ..Selection::default()
            }),
            Vec::<String>::new()
        );
    }

    #[test]
    fn no_tools_clears_everything_and_no_builtin_tools_clears_the_defaults() {
        assert_eq!(
            names(Selection {
                no_tools: true,
                ..Selection::default()
            }),
            Vec::<String>::new()
        );
        assert_eq!(
            names(Selection {
                no_builtin_tools: true,
                ..Selection::default()
            }),
            Vec::<String>::new()
        );
    }

    #[test]
    fn no_flags_override_every_tool_list() {
        // `defaultTools` cannot re-add a built-in after `--no-builtin-tools`.
        assert_eq!(
            names(Selection {
                default_tools: Some(vec!["read".to_string()]),
                no_builtin_tools: true,
                ..Selection::default()
            }),
            Vec::<String>::new()
        );

        // Neither `defaultTools` nor `--tools` survives `--no-tools`.
        assert_eq!(
            names(Selection {
                default_tools: Some(vec!["read".to_string()]),
                no_tools: true,
                ..Selection::default()
            }),
            Vec::<String>::new()
        );
        assert_eq!(
            names(Selection {
                default_tools: Some(vec!["read".to_string()]),
                cli_tools: cli_list("bash,edit"),
                no_tools: true,
                ..Selection::default()
            }),
            Vec::<String>::new()
        );

        // `--no-builtin-tools` also wins over an explicit `--tools` list.
        assert_eq!(
            names(Selection {
                cli_tools: cli_list("+read"),
                no_builtin_tools: true,
                ..Selection::default()
            }),
            Vec::<String>::new()
        );
    }

    #[test]
    fn unknown_names_are_argument_errors_on_the_command_line() {
        let err = select_names(&Selection {
            cli_tools: cli_list("read,bogus"),
            ..Selection::default()
        })
        .unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("unknown tool 'bogus'"));
    }

    #[test]
    fn unknown_names_are_config_errors_in_settings() {
        let err = select_names(&Selection {
            default_tools: Some(vec!["bogus".to_string()]),
            ..Selection::default()
        })
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(err.to_string().contains("unknown tool 'bogus'"));
    }

    #[test]
    fn selected_tools_keep_selection_order_and_declarations_match() {
        let tools = select(&Selection {
            cli_tools: cli_list("write,read"),
            ..Selection::default()
        })
        .unwrap();
        let set = ToolSet::new(tools);
        assert_eq!(set.names(), ["write", "read"]);
        let declarations = set.declarations();
        assert_eq!(declarations.len(), 2);
        assert_eq!(declarations[0].name, "write");
        assert_eq!(declarations[1].name, "read");
        assert_eq!(
            declarations[1].parameters["required"],
            serde_json::json!(["path"])
        );
    }

    #[test]
    fn declarations_carry_the_summary_and_the_long_description() {
        let set = ToolSet::from_selection(&Selection::default()).unwrap();
        let declarations = set.declarations();
        let read = &declarations[0];
        assert_eq!(read.summary, "Read file contents");
        assert_eq!(read.description, READ_DESCRIPTION);
        let bash = &declarations[1];
        assert_eq!(bash.summary, "Execute bash commands (ls, grep, find, etc.)");
        assert_eq!(bash.description, BASH_DESCRIPTION);
        // The real `edit` tool keeps the declared summary and description.
        assert_eq!(declarations[2].summary, EDIT_SUMMARY);
        assert_eq!(declarations[2].description, EDIT_DESCRIPTION);
        assert_eq!(declarations[2].parameters, edit_parameters());
        assert_eq!(declarations[3].summary, WRITE_SUMMARY);
        assert_eq!(declarations[3].description, WRITE_DESCRIPTION);
        assert_eq!(declarations[3].parameters, write_parameters());
    }

    #[test]
    fn empty_selection_is_allowed() {
        let set = ToolSet::from_selection(&Selection {
            no_tools: true,
            ..Selection::default()
        })
        .unwrap();
        assert!(set.is_empty());
        assert!(set.declarations().is_empty());
    }

    #[test]
    fn glob_matches_plain_names_and_wildcards() {
        assert!(glob_match("read", "read"));
        assert!(!glob_match("read", "reads"));
        assert!(glob_match("*", "read"));
        assert!(glob_match("b*", "bash"));
        assert!(glob_match("?rite", "write"));
        assert!(!glob_match("?rite", "rite"));
    }

    #[tokio::test]
    async fn unknown_tools_and_bad_arguments_become_error_results() {
        let set = ToolSet::from_selection(&Selection::default()).unwrap();
        let context = ToolContext::new("/tmp");

        let unknown = set
            .execute_one(
                &context,
                &ToolCall {
                    id: "c1".to_string(),
                    name: "nope".to_string(),
                    arguments: serde_json::json!({}),
                },
            )
            .await;
        assert!(unknown.is_error);
        assert!(unknown.content.contains("Unknown tool: nope"));
        assert!(unknown.content.contains("read, bash, edit, write"));

        let bad_arguments = set
            .execute_one(
                &context,
                &ToolCall {
                    id: "c2".to_string(),
                    name: "read".to_string(),
                    arguments: serde_json::json!("not an object"),
                },
            )
            .await;
        assert!(bad_arguments.is_error);
        assert!(bad_arguments.content.contains("expected a JSON object"));
    }

    #[tokio::test]
    async fn the_selected_write_tool_creates_files() {
        let dir = tempfile::tempdir().unwrap();
        let set = ToolSet::from_selection(&Selection::default()).unwrap();
        let context = ToolContext::new(dir.path());

        let output = set
            .execute_one(
                &context,
                &ToolCall {
                    id: "c".to_string(),
                    name: "write".to_string(),
                    arguments: serde_json::json!({
                        "path": "sub/notes.txt",
                        "content": "alpha\n",
                    }),
                },
            )
            .await;

        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, "Successfully wrote to sub/notes.txt");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("sub/notes.txt")).unwrap(),
            "alpha\n"
        );
    }

    #[tokio::test]
    async fn the_selected_edit_tool_edits_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), "alpha\n").unwrap();
        let set = ToolSet::from_selection(&Selection::default()).unwrap();
        let context = ToolContext::new(dir.path());

        let output = set
            .execute_one(
                &context,
                &ToolCall {
                    id: "c".to_string(),
                    name: "edit".to_string(),
                    arguments: serde_json::json!({
                        "path": "notes.txt",
                        "edits": [{ "oldText": "alpha", "newText": "BETA" }],
                    }),
                },
            )
            .await;

        assert!(!output.is_error, "{}", output.content);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "BETA\n"
        );
        assert!(output.details.is_some());
    }

    #[tokio::test]
    async fn the_selected_bash_tool_executes_commands() {
        let dir = tempfile::tempdir().unwrap();
        let set = ToolSet::from_selection(&Selection::default()).unwrap();
        let context = ToolContext::new(dir.path());

        let output = set
            .execute_one(
                &context,
                &ToolCall {
                    id: "c".to_string(),
                    name: "bash".to_string(),
                    arguments: serde_json::json!({ "command": "echo selected" }),
                },
            )
            .await;

        assert!(!output.is_error, "{}", output.content);
        assert_eq!(output.content, "selected");
    }
}
