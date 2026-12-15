//! Shared one-shot run setup for print and JSON modes (spec sections 3.1,
//! 4.7, 7.1, and 10.6).
//!
//! The two modes differ only in how they render a run, so message collection,
//! configuration, model and credential resolution, tool selection, prompt
//! options, and session opening live here. [`super::print::run`] and
//! [`super::json::run`] add their own output handling on top of [`Prepared`].

use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};

use crate::cli::Cli;
use crate::config::auth::{self, AuthFile};
use crate::config::settings::{self, QuietStartup, Settings};
use crate::config::{self, Diagnostics, trust};
use crate::error::AppError;
use crate::model::Model;
use crate::model::resolve::{self, Selection};
use crate::prompt;
use crate::provider::{ChatRequest, Message};
use crate::session;
use crate::tools::{self, ShellSettings, ToolContext, ToolSet};

use super::files;

/// One user message of this run, with the timestamp recorded in the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMessage {
    pub content: String,
    pub timestamp: i64,
}

/// Everything needed to run one agent turn, with the session already open and
/// this run's user messages appended.
pub struct Prepared {
    pub request: ChatRequest,
    pub tools: ToolSet,
    pub context: ToolContext,
    pub session: session::Session,
    pub user_messages: Vec<UserMessage>,
}

/// A prepared conversation that is not tied to one user message.
///
/// Interactive mode uses this in place of [`Prepared`]: it appends a user
/// message per turn and keeps the request messages in sync with the session, so
/// every request carries the whole conversation.
pub struct PreparedBase {
    pub request: ChatRequest,
    pub tools: ToolSet,
    pub context: ToolContext,
    pub session: session::Session,
    /// Resolved agent directory, used by `/trust` and `/reload`.
    pub agent_dir: PathBuf,
    /// Whether project settings and resources were trusted for this run.
    /// `/trust` never changes this mid-session; restart picro to apply it.
    pub project_trusted: bool,
    /// Filtered models available to `/model` and `Ctrl+L` (respects
    /// `--models`/`enabledModels`).
    pub models: Vec<Model>,
    /// Parsed `auth.json`, reused when switching models.
    pub auth: AuthFile,
    /// Settings used to resolve thinking levels and shell behavior.
    pub settings: Settings,
    /// The complete system prompt, used when `/new` or `/resume` rebuilds the
    /// request messages.
    pub system_prompt: String,
    /// Ordered system prompt sections, recorded in a new session.
    pub system_sections: Vec<(String, String)>,
    /// Directory where persisted sessions for this cwd are created.
    pub session_dir: PathBuf,
    /// Project context files loaded for the system prompt, shown by the startup
    /// summary (spec section 11.7).
    pub context_files: Vec<PathBuf>,
    /// Skills loaded for the system prompt and `/skill:<name>` commands.
    pub skills: Vec<prompt::skills::Skill>,
    /// Prompt templates loaded for `/<name>` expansion and completion.
    pub prompt_templates: Vec<prompt::templates::PromptTemplate>,
    /// `enableSkillCommands`: whether `/skill:<name>` commands appear in
    /// completion. Manually typed skill commands work either way.
    pub enable_skill_commands: bool,
    pub hide_thinking_block: bool,
    pub quiet_startup: QuietStartup,
    /// The parsed command line, kept so `/reload` can rerun discovery with the
    /// same flags without reopening the session.
    pub cli: Cli,
}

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

/// Build the request, tools, context, and session for one run.
pub fn prepare(
    cli: &Cli,
    stdin: Option<String>,
    trust_context: trust::TrustContext,
    diagnostics: &mut Diagnostics,
) -> Result<Prepared, AppError> {
    // Resolve `@file` arguments before loading configuration so a missing or
    // unreadable file is reported as an argument error (spec section 4.7).
    let file_text = files::process_cli(cli)?;
    let positionals = cli.message_args().map(str::to_string).collect::<Vec<_>>();
    let messages = collect_messages(stdin.as_deref(), &file_text, &positionals)?;

    let mut base = prepare_base(cli, trust_context, diagnostics)?;
    // Prompt templates expand in print/JSON mode too, so a `/<name> args`
    // message is the same normal user message as in the TUI (spec 9.8).
    let messages = messages
        .into_iter()
        .map(|message| {
            prompt::templates::expand(&message, &base.prompt_templates).unwrap_or(message)
        })
        .collect::<Vec<_>>();
    let mut user_messages = Vec::with_capacity(messages.len());
    for message in messages {
        let timestamp = session::now_ms();
        base.session.append_user_at(&message, timestamp)?;
        base.request.messages.push(Message::User {
            content: message.clone(),
        });
        user_messages.push(UserMessage {
            content: message,
            timestamp,
        });
    }

    Ok(Prepared {
        request: base.request,
        tools: base.tools,
        context: base.context,
        session: base.session,
        user_messages,
    })
}

/// Build the conversation-independent part of a run.
///
/// The request messages are the system prompt followed by the session history;
/// callers append this turn's user message (and, for interactive mode, the
/// assistant and tool-result messages the agent produced).
pub fn prepare_base(
    cli: &Cli,
    trust_context: trust::TrustContext,
    diagnostics: &mut Diagnostics,
) -> Result<PreparedBase, AppError> {
    let cwd = prompt::current_dir()?;
    prepare_base_at(cli, &cwd, trust_context, diagnostics)
}

/// Testable form of [`prepare_base`] with an explicit working directory.
///
/// Trust is resolved before any project settings or resources are loaded. The
/// project `sessionDir` is the one exception from spec 5.2: it is read before
/// trust because pi selects the session before asking.
pub fn prepare_base_at(
    cli: &Cli,
    cwd: &Path,
    trust_context: trust::TrustContext,
    diagnostics: &mut Diagnostics,
) -> Result<PreparedBase, AppError> {
    let project_session_dir = settings::read_project_session_dir(cwd);
    let run = config::load_for_run(
        cli.agent_dir.as_deref(),
        cwd,
        trust::cli_override(cli.approve, cli.no_approve),
        trust_context,
        diagnostics,
    )?;
    let config = run.config;
    let project_trusted = run.project_trusted;
    let selection = Selection {
        provider: cli.provider.as_deref(),
        model: cli.model.as_deref(),
        models: cli.models.as_deref(),
        thinking: cli.thinking,
    };
    let selected = resolve::select(&config.registry, &config.settings, &selection)?;
    let models =
        resolve::filter_candidates(&config.registry, &config.settings, cli.models.as_deref())?
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();

    let auth_file = AuthFile::load(&config.agent_dir)?;
    let credentials =
        auth::resolve_with_process(&selected.model, &auth_file, cli.api_key.as_deref())?;

    let tool_selection = tools::Selection::from_cli(cli, config.settings.default_tools.as_deref());
    let tool_set = ToolSet::from_selection(&tool_selection)?;
    let declarations = tool_set.declarations();
    let skills = prompt::skills::load(
        &config.agent_dir,
        cwd,
        &cli.skill,
        &config.settings.skills,
        project_trusted,
        !cli.no_skills,
        diagnostics,
    );
    let prompt_templates = prompt::templates::load(
        &config.agent_dir,
        cwd,
        &cli.prompt_template,
        &config.settings.prompts,
        project_trusted,
        !cli.no_prompt_templates,
        diagnostics,
    );
    let mut prompt_options = prompt::options_from_cli_at(
        cli,
        declarations.clone(),
        &config.agent_dir,
        cwd,
        cli.no_context_files,
        skills.clone(),
        diagnostics,
    )?;
    prompt::apply_system_prompt_files(
        &mut prompt_options,
        &config.agent_dir,
        cwd,
        project_trusted,
    )?;
    let context_files = prompt_options
        .project_context
        .iter()
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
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
    // The project `sessionDir` applies before trust (spec 5.2); for a trusted
    // project the merged settings already contain it.
    session_options.settings_session_dir =
        project_session_dir.or_else(|| config.settings.session_dir.clone());
    session_options.continue_session = cli.continue_session;
    session_options.session = cli.session.as_deref();
    session_options.session_id = cli.session_id.as_deref();
    session_options.no_session = cli.no_session;
    let session_dir = session::paths::resolve_session_dir_with(
        session_options.cli_session_dir.as_deref(),
        session_options.env_session_dir.as_deref(),
        session_options.settings_session_dir.as_deref(),
        &config.agent_dir,
        &prompt_options.cwd,
    );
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
    let system_sections = prompt::sections(&prompt_options);
    let system_prompt = prompt::build(&prompt_options);
    session.record_system_prompt(&system_sections, &declarations)?;

    let history = session.history().to_vec();
    let provider_messages = conversation_messages(&system_prompt, history);

    let request = ChatRequest {
        model: selected.model,
        credentials,
        messages: provider_messages,
        tools: declarations,
        thinking: selected.thinking,
        retry: config.settings.retry,
    };

    let hide_thinking_block = config.settings.hide_thinking_block;
    let quiet_startup = config.settings.quiet_startup;
    let enable_skill_commands = config.settings.enable_skill_commands;

    Ok(PreparedBase {
        request,
        tools: tool_set,
        context: tool_context,
        session,
        agent_dir: config.agent_dir,
        project_trusted,
        models,
        auth: auth_file,
        settings: config.settings,
        system_prompt,
        system_sections,
        session_dir,
        context_files,
        skills,
        prompt_templates,
        enable_skill_commands,
        hide_thinking_block,
        quiet_startup,
        cli: cli.clone(),
    })
}

/// Build the request messages from the current system prompt and session
/// history.
///
/// A compaction checkpoint is itself a leading system message, so the current
/// prompt is only prepended when the projection does not already start with a
/// system checkpoint. This keeps exactly one leading system message after
/// compaction and on resume.
pub fn conversation_messages(system_prompt: &str, mut history: Vec<Message>) -> Vec<Message> {
    if let Some(Message::System { content }) = history.first_mut() {
        // A restored compaction carries a system checkpoint from the time it
        // was created. The current prompt may have changed since then (for
        // example after /reload or a resource edit), so replace its content
        // instead of keeping a stale checkpoint or adding a second system
        // message.
        *content = system_prompt.to_string();
        history
    } else {
        let mut messages = Vec::with_capacity(history.len() + 1);
        messages.push(Message::System {
            content: system_prompt.to_string(),
        });
        messages.extend(history);
        messages
    }
}

/// Merge piped stdin, `@file` blocks, the first positional, and the remaining
/// positionals per spec section 4.7.
///
/// Piped stdin is used verbatim, including trailing whitespace, because the spec
/// sends "all of stdin". Whitespace-only stdin counts as no stdin. Empty file
/// text is ignored. The first user message is stdin followed directly by the
/// file blocks and then the first positional, with no inserted separator; every
/// later positional becomes its own user message.
pub fn collect_messages(
    stdin: Option<&str>,
    file_text: &str,
    messages: &[String],
) -> Result<Vec<String>, AppError> {
    let stdin = stdin.filter(|text| !text.trim().is_empty());
    let file_text = (!file_text.is_empty()).then_some(file_text);

    let mut first = String::new();
    if let Some(stdin) = stdin {
        first.push_str(stdin);
    }
    if let Some(file_text) = file_text {
        first.push_str(file_text);
    }

    let mut rest = messages.iter();
    if let Some(message) = rest.next() {
        first.push_str(message);
    }

    let mut result = Vec::new();
    if !first.is_empty() {
        result.push(first);
    }
    result.extend(rest.cloned());

    if result.iter().all(|message| message.trim().is_empty()) {
        return Err(AppError::argument(
            "no prompt provided; pass a message argument or pipe stdin",
        ));
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdin_comes_before_the_first_message() {
        let messages = vec!["first".to_string(), "second".to_string()];
        assert_eq!(
            collect_messages(Some("piped\n"), "", &messages).unwrap(),
            ["piped\nfirst", "second"]
        );
    }

    #[test]
    fn stdin_without_trailing_newline_is_concatenated_directly() {
        let messages = vec!["first".to_string()];
        assert_eq!(
            collect_messages(Some("piped"), "", &messages).unwrap(),
            ["pipedfirst"]
        );
    }

    #[test]
    fn file_blocks_follow_stdin_and_precede_the_first_message() {
        let messages = vec!["first".to_string(), "second".to_string()];
        let files = "<file name=\"/w/a.txt\">\nA\n</file>\n";

        assert_eq!(
            collect_messages(Some("piped\n"), files, &messages).unwrap(),
            [
                "piped\n<file name=\"/w/a.txt\">\nA\n</file>\nfirst".to_string(),
                "second".to_string()
            ]
        );
        assert_eq!(
            collect_messages(None, files, &messages).unwrap(),
            [
                "<file name=\"/w/a.txt\">\nA\n</file>\nfirst".to_string(),
                "second".to_string()
            ]
        );
    }

    #[test]
    fn file_text_alone_is_the_first_message() {
        let files = "<file name=\"/w/a.txt\">\nA\n</file>\n";
        assert_eq!(
            collect_messages(None, files, &[]).unwrap(),
            [files.to_string()]
        );
        // Empty file text is exactly like having no file arguments, keeping the
        // existing prompt with stdin and positionals unchanged.
        assert_eq!(
            collect_messages(None, "", &["hi".to_string()]).unwrap(),
            ["hi"]
        );
    }

    #[test]
    fn later_positionals_become_their_own_messages() {
        let messages = vec!["one".to_string(), "two".to_string(), "three".to_string()];
        assert_eq!(
            collect_messages(None, "", &messages).unwrap(),
            ["one", "two", "three"]
        );
    }

    #[test]
    fn stdin_alone_is_one_message() {
        assert_eq!(
            collect_messages(Some("  piped  \n"), "", &[]).unwrap(),
            ["  piped  \n"]
        );
        assert_eq!(collect_messages(Some("only"), "", &[]).unwrap(), ["only"]);
    }

    #[test]
    fn empty_stdin_is_ignored() {
        let messages = vec!["hello".to_string()];
        assert_eq!(
            collect_messages(Some(" \n\n"), "", &messages).unwrap(),
            ["hello"]
        );
    }

    #[test]
    fn conversation_messages_prepend_one_system_prompt_only_without_a_checkpoint() {
        let plain = conversation_messages(
            "current prompt",
            vec![
                Message::User {
                    content: "hello".to_string(),
                },
                Message::Assistant {
                    content: Some("hi".to_string()),
                    tool_calls: Vec::new(),
                },
            ],
        );
        assert_eq!(plain.len(), 3);
        assert!(matches!(
            &plain[0],
            Message::System { content } if content == "current prompt"
        ));

        // A compaction checkpoint is replaced with the current prompt, not
        // duplicated.
        let compacted = conversation_messages(
            "current prompt",
            vec![
                Message::System {
                    content: "stale checkpoint".to_string(),
                },
                Message::User {
                    content: "summary".to_string(),
                },
            ],
        );
        assert_eq!(compacted.len(), 2);
        assert!(matches!(
            &compacted[0],
            Message::System { content } if content == "current prompt"
        ));

        // An empty history starts with exactly one system message.
        let fresh = conversation_messages("current prompt", Vec::new());
        assert_eq!(fresh.len(), 1);
        assert!(matches!(&fresh[0], Message::System { .. }));
    }

    #[test]
    fn no_prompt_is_an_argument_error() {
        let err = collect_messages(None, "", &[]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("no prompt provided"));

        let err = collect_messages(Some("\n"), "", &["  ".to_string()]).unwrap_err();
        assert_eq!(err.exit_code(), 1);
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    fn skill(name: &str) -> String {
        format!("---\nname: {name}\ndescription: The {name} skill.\n---\n\nBody.\n")
    }

    /// Agent resources plus a project with settings, skills, prompts, an
    /// ancestor `.agents/skills`, `AGENTS.md`, and a custom session directory.
    fn project_fixture() -> (tempfile::TempDir, Cli, PathBuf, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        let project = root.path().join("project");
        let sessions = root.path().join("custom-sessions");

        write(
            &agent.join("models.json"),
            r#"{"providers":{"alpha":{"api":"openai-completions","baseUrl":"http://127.0.0.1:1/v1","apiKey":"test-key","models":[{"id":"user-model"},{"id":"project-model"}]}}}"#,
        );
        write(
            &agent.join("settings.json"),
            r#"{"defaultModel":"user-model"}"#,
        );
        write(
            &agent.join("skills/agent-skill/SKILL.md"),
            &skill("agent-skill"),
        );

        write(&project.join("AGENTS.md"), "Project rules.\n");
        write(
            &project.join(".pi/settings.json"),
            &format!(
                r#"{{"defaultModel":"project-model","sessionDir":"{}"}}"#,
                sessions.display()
            ),
        );
        write(
            &project.join(".pi/skills/project-skill/SKILL.md"),
            &skill("project-skill"),
        );
        write(
            &project.join(".pi/prompts/project-template.md"),
            "Project template.",
        );
        write(&project.join(".pi/SYSTEM.md"), "Project system.\n");
        write(&project.join(".pi/APPEND_SYSTEM.md"), "Project append.\n");
        write(
            &project.join(".agents/skills/ancestor-skill/SKILL.md"),
            &skill("ancestor-skill"),
        );

        let cli = Cli::try_parse_normalized_from([
            "picro",
            "--agent-dir",
            agent.to_str().unwrap(),
            "--no-session",
        ])
        .unwrap();
        (root, cli, agent, project, sessions)
    }

    fn skill_names(base: &PreparedBase) -> Vec<&str> {
        base.skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect()
    }

    #[test]
    fn untrusted_projects_load_only_user_resources_but_still_load_agents_md() {
        let (_root, cli, agent, project, sessions) = project_fixture();
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::NON_INTERACTIVE,
            &mut diagnostics,
        )
        .unwrap();

        assert!(!base.project_trusted);
        assert_eq!(base.request.model.id, "user-model");
        let skills = skill_names(&base);
        assert!(skills.contains(&"agent-skill"), "{skills:?}");
        assert!(!skills.contains(&"project-skill"), "{skills:?}");
        assert!(!skills.contains(&"ancestor-skill"), "{skills:?}");
        assert!(base.prompt_templates.is_empty());
        assert!(
            !agent.join("trust.json").exists(),
            "a non-interactive ask must not write trust.json"
        );

        // AGENTS.md is never gated.
        assert!(
            base.context_files
                .iter()
                .any(|path| path.ends_with("AGENTS.md")),
            "{:?}",
            base.context_files
        );
        assert!(base.system_prompt.contains("Project rules."));
        assert!(!base.system_prompt.contains("Project system."));
        assert!(!base.system_prompt.contains("Project append."));

        // The project sessionDir is read before trust (spec 5.2).
        assert_eq!(base.session_dir, sessions);
    }

    #[test]
    fn approve_flag_loads_project_settings_skills_and_prompts() {
        let (_root, cli, _agent, project, _sessions) = project_fixture();
        let cli = Cli::try_parse_normalized_from([
            "picro",
            "--agent-dir",
            cli.agent_dir.as_ref().unwrap().to_str().unwrap(),
            "--no-session",
            "--approve",
        ])
        .unwrap();
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::NON_INTERACTIVE,
            &mut diagnostics,
        )
        .unwrap();

        assert!(base.project_trusted);
        assert_eq!(base.request.model.id, "project-model");
        let skills = skill_names(&base);
        for name in ["agent-skill", "project-skill", "ancestor-skill"] {
            assert!(skills.contains(&name), "missing {name}: {skills:?}");
        }
        assert_eq!(base.prompt_templates.len(), 1);
        assert_eq!(base.prompt_templates[0].name, "project-template");
        assert!(base.system_prompt.contains("The project-skill skill."));
        assert!(base.system_prompt.contains("Project system."));
        assert!(base.system_prompt.contains("Project append."));
    }

    #[test]
    fn no_approve_overrides_a_saved_trusted_decision() {
        let (_root, cli, agent, project, _sessions) = project_fixture();
        let store = trust::TrustStore::new(&agent);
        store.set(&project, true).unwrap();
        let cli = Cli::try_parse_normalized_from([
            "picro",
            "--agent-dir",
            cli.agent_dir.as_ref().unwrap().to_str().unwrap(),
            "--no-session",
            "--no-approve",
        ])
        .unwrap();
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::NON_INTERACTIVE,
            &mut diagnostics,
        )
        .unwrap();

        assert!(!base.project_trusted);
        assert_eq!(base.request.model.id, "user-model");
        let skills = skill_names(&base);
        assert!(skills.contains(&"agent-skill"), "{skills:?}");
        assert!(!skills.contains(&"project-skill"), "{skills:?}");
    }

    #[test]
    fn a_saved_untrusted_decision_blocks_project_resources() {
        let (_root, cli, agent, project, _sessions) = project_fixture();
        trust::TrustStore::new(&agent).set(&project, false).unwrap();
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::NON_INTERACTIVE,
            &mut diagnostics,
        )
        .unwrap();

        assert!(!base.project_trusted);
        assert_eq!(base.request.model.id, "user-model");
        let skills = skill_names(&base);
        assert!(skills.contains(&"agent-skill"), "{skills:?}");
        assert!(!skills.contains(&"project-skill"), "{skills:?}");
    }

    #[test]
    fn default_project_trust_always_applies_without_a_prompt() {
        let (_root, cli, agent, project, _sessions) = project_fixture();
        write(
            &agent.join("settings.json"),
            r#"{"defaultModel":"user-model","defaultProjectTrust":"always"}"#,
        );
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::with_answer(false),
            &mut diagnostics,
        )
        .unwrap();

        assert!(base.project_trusted);
        assert_eq!(base.request.model.id, "project-model");
        assert!(!agent.join("trust.json").exists());
    }

    #[test]
    fn default_project_trust_never_ignores_interactive_yes() {
        let (_root, cli, agent, project, _sessions) = project_fixture();
        write(
            &agent.join("settings.json"),
            r#"{"defaultModel":"user-model","defaultProjectTrust":"never"}"#,
        );
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::with_answer(true),
            &mut diagnostics,
        )
        .unwrap();

        assert!(!base.project_trusted);
        assert_eq!(base.request.model.id, "user-model");
        assert!(!agent.join("trust.json").exists());
    }

    #[test]
    fn an_interactive_yes_saves_trust_and_loads_project_resources() {
        let (_root, cli, agent, project, _sessions) = project_fixture();
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::with_answer(true),
            &mut diagnostics,
        )
        .unwrap();

        assert!(base.project_trusted);
        assert_eq!(base.request.model.id, "project-model");
        assert_eq!(
            trust::TrustStore::new(&agent)
                .get(&project)
                .unwrap()
                .map(|entry| entry.decision),
            Some(true)
        );
    }

    #[test]
    fn a_project_without_protected_resources_needs_no_trust_file() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        let project = root.path().join("project");
        write(
            &agent.join("models.json"),
            r#"{"providers":{"alpha":{"api":"openai-completions","baseUrl":"http://127.0.0.1:1/v1","apiKey":"test-key","models":[{"id":"only"}]}}}"#,
        );
        write(&project.join("AGENTS.md"), "rules\n");
        let cli = Cli::try_parse_normalized_from([
            "picro",
            "--agent-dir",
            agent.to_str().unwrap(),
            "--no-session",
        ])
        .unwrap();
        let mut diagnostics = Diagnostics::new();

        let base = prepare_base_at(
            &cli,
            &project,
            trust::TrustContext::with_answer(false),
            &mut diagnostics,
        )
        .unwrap();

        assert!(base.project_trusted);
        assert!(!agent.join("trust.json").exists());
        assert!(
            base.context_files
                .iter()
                .any(|path| path.ends_with("AGENTS.md"))
        );
    }
}
