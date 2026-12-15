//! Runtime actions behind slash commands and the new keyboard shortcuts.
//!
//! These functions touch [`PreparedBase`] and [`UiState`] but never a terminal,
//! so model switching, thinking changes, and session operations are tested with
//! fixture models, temp directories, and `TestBackend`-free assertions.

use std::path::Path;

use crate::config::auth;
use crate::config::{self, Diagnostics};
use crate::error::AppError;
use crate::model::resolve::{self, Selection};
use crate::model::{Model, ThinkingLevel, thinking};
use crate::modes::setup::{PreparedBase, conversation_messages};
use crate::prompt::{self, skills, templates};
use crate::provider::Message;
use crate::session::compaction::{self, CompactionPlan, CompactionResult, CompactionSummary};
use crate::session::{self, Session, SessionSummary};
use crate::tools::{self, ShellSettings, ToolSet};

use super::UiState;
use super::commands::{self, ModelMatchError};
use super::footer;
use super::shell;
use super::status::{format_cost, format_tokens};
use super::transcript::LineKind;

/// List available models as a numbered selection and return them.
pub fn list_models(base: &PreparedBase, ui: &UiState) -> Vec<Model> {
    if base.models.is_empty() {
        ui.push(LineKind::Error, "error: no models available");
        return Vec::new();
    }

    let current = base.request.model.qualified_id();
    for (index, model) in base.models.iter().enumerate() {
        let marker = if model.qualified_id() == current {
            " (current)"
        } else {
            ""
        };
        let name = model
            .display_name()
            .map(|name| format!(" — {name}"))
            .unwrap_or_default();
        ui.push(
            LineKind::Info,
            format!("  {}. {}{name}{marker}", index + 1, model.qualified_id()),
        );
    }
    ui.push(
        LineKind::Info,
        "select a model by number or use /model <pattern>",
    );
    base.models.clone()
}

/// Switch to the model matching `pattern` and refresh credentials/thinking.
pub fn switch_model(
    base: &mut PreparedBase,
    ui: &mut UiState,
    pattern: &str,
) -> Result<(), String> {
    let model = match commands::find_model(&base.models, pattern) {
        Ok(model) => model.clone(),
        Err(ModelMatchError::NoMatch) => {
            return Err(format!(
                "no model matches '{pattern}'; available models: {}",
                model_ids(&base.models)
            ));
        }
        Err(ModelMatchError::Ambiguous(found)) => {
            return Err(format!(
                "multiple models match '{pattern}': {}; use provider/model",
                found.join(", ")
            ));
        }
    };

    let credentials =
        auth::resolve_with_process(&model, &base.auth, None).map_err(|err| err.to_string())?;
    let thinking_level = thinking::resolve(&model, None, &base.settings);

    base.request.model = model.clone();
    base.request.credentials = credentials;
    base.request.thinking = thinking_level;
    base.context =
        base.context
            .clone()
            .with_model(model.provider.clone(), model.id.clone(), thinking_level);
    base.session
        .append_model_change(&model.provider, &model.id)
        .map_err(|err| err.to_string())?;

    ui.status.set_model(&model);
    ui.status.set_context(&base.request.messages);
    // `Ctrl+L` and `/model` share this path, so the footer's model and thinking
    // side must update here instead of only on the next turn (TUI-09).
    ui.footer.thinking = thinking_level.as_str().to_string();
    ui.push(
        LineKind::Info,
        format!(
            "model: {}  thinking={}",
            model.qualified_id(),
            thinking_level.as_str()
        ),
    );
    Ok(())
}

/// Set a thinking level by name, clamping to what the current model supports.
pub fn set_thinking_named(
    base: &mut PreparedBase,
    ui: &mut UiState,
    name: &str,
) -> Result<(), String> {
    let requested = ThinkingLevel::parse(name).ok_or_else(|| {
        format!(
            "invalid thinking level '{name}'; levels: {}",
            commands::thinking_levels()
        )
    })?;
    set_thinking(base, ui, requested)
}

/// Apply a thinking level through the shared clamp/session/status path.
pub fn set_thinking(
    base: &mut PreparedBase,
    ui: &mut UiState,
    requested: ThinkingLevel,
) -> Result<(), String> {
    let model = base.request.model.clone();
    let resolved = thinking::resolve(&model, Some(requested), &base.settings);
    if resolved != requested {
        ui.push(
            LineKind::Info,
            format!(
                "thinking level {} is unavailable for {}; using {}",
                requested.as_str(),
                model.qualified_id(),
                resolved.as_str()
            ),
        );
    }

    base.request.thinking = resolved;
    base.context =
        base.context
            .clone()
            .with_model(model.provider.clone(), model.id.clone(), resolved);
    base.session
        .append_thinking_level_change(resolved.as_str())
        .map_err(|err| err.to_string())?;
    // The fullscreen footer shows the level next to the model (spec 11.11.3).
    ui.footer.thinking = resolved.as_str().to_string();
    ui.push(LineKind::Info, format!("thinking: {}", resolved.as_str()));
    Ok(())
}

/// Shift+Tab: advance to the next available thinking level and apply it.
///
/// Levels the model clamps away are skipped, so a model without `xhigh`/`max`
/// cannot leave the cycle stuck on its highest supported level.
pub fn cycle_thinking(base: &mut PreparedBase, ui: &mut UiState) -> Result<(), String> {
    let model = base.request.model.clone();
    let current = base.request.thinking;
    let start = ThinkingLevel::ALL
        .iter()
        .position(|level| *level == current)
        .unwrap_or(0);

    for step in 1..=ThinkingLevel::ALL.len() {
        let candidate = ThinkingLevel::ALL[(start + step) % ThinkingLevel::ALL.len()];
        if thinking::resolve(&model, Some(candidate), &base.settings) != current {
            return set_thinking(base, ui, candidate);
        }
    }

    set_thinking(base, ui, current)
}

/// Append one user message to the transcript, the session, and the provider
/// request.
///
/// Skill and prompt template expansion both route through this helper, so the
/// expanded text is stored exactly once everywhere (spec sections 9.7/9.8).
pub fn record_prompt(base: &mut PreparedBase, ui: &UiState, prompt: &str) -> Result<(), AppError> {
    ui.transcript.borrow_mut().push_user(prompt);
    base.session.append_user(prompt)?;
    base.request.messages.push(Message::User {
        content: prompt.to_string(),
    });
    Ok(())
}

/// Expand a typed `/name [args]` into the user message text when `name` is a
/// loaded prompt template (spec section 9.8).
///
/// Built-in commands, skill commands, unsupported commands, and `!` input are
/// never expanded, so a template can only claim a name that would otherwise be
/// an unknown command. `None` leaves the caller's existing handling in place.
pub fn expand_template(base: &PreparedBase, text: &str) -> Option<String> {
    match commands::classify(text) {
        commands::Input::Prompt(_) | commands::Input::Command(commands::Command::Unknown(_)) => {
            templates::expand(text, &base.prompt_templates)
        }
        _ => None,
    }
}

/// Resolve `/skill:<name> [args]` into the user message text.
///
/// Returns `None` after reporting an error when the skill is unknown or its
/// file cannot be read, so nothing reaches the model. Skill scripts are never
/// executed; only the file text is returned.
pub fn expand_skill(
    base: &PreparedBase,
    ui: &UiState,
    name: &str,
    args: Option<&str>,
) -> Option<String> {
    let Some(skill) = base.skills.iter().find(|skill| skill.name == name) else {
        let available = skill_names(&base.skills);
        ui.push(
            LineKind::Error,
            format!("error: unknown skill '{name}'; available skills: {available}"),
        );
        return None;
    };

    match skills::expand(skill, args.unwrap_or("")) {
        Ok(text) => Some(text),
        Err(err) => {
            ui.push(LineKind::Error, format!("error: {err}"));
            None
        }
    }
}

/// `/reload`: reload settings, skills, prompt templates, and context files,
/// then rebuild the system prompt without touching the conversation.
///
/// Everything that can fail is resolved before `base` is modified, so a broken
/// `settings.json` or `models.json` leaves the previous configuration and
/// resources intact. A model that no longer resolves after the settings reload
/// keeps the previous model and credentials; the conversation is never dropped.
pub fn reload_resources(base: &mut PreparedBase, ui: &mut UiState) -> Result<(), String> {
    let cli = base.cli.clone();
    let cwd = base.context.cwd.clone();
    let mut diagnostics = Diagnostics::new();
    // Reuse this session's trust decision: `/trust` saves a decision but never
    // reloads project resources mid-session (pi asks for a restart).
    let config = config::load_with_project(
        &base.agent_dir,
        base.project_trusted.then_some(cwd.as_path()),
        &mut diagnostics,
    )
    .map_err(|err| err.to_string())?;

    // Resolve every fallible piece first.
    let tool_selection = tools::Selection::from_cli(&cli, config.settings.default_tools.as_deref());
    let tool_set = ToolSet::from_selection(&tool_selection).map_err(|err| err.to_string())?;
    let declarations = tool_set.declarations();
    let skills = skills::load(
        &config.agent_dir,
        &cwd,
        &cli.skill,
        &config.settings.skills,
        base.project_trusted,
        !cli.no_skills,
        &mut diagnostics,
    );
    let prompt_templates = templates::load(
        &config.agent_dir,
        &cwd,
        &cli.prompt_template,
        &config.settings.prompts,
        base.project_trusted,
        !cli.no_prompt_templates,
        &mut diagnostics,
    );
    let mut options = prompt::options_from_cli_at(
        &cli,
        declarations.clone(),
        &config.agent_dir,
        &cwd,
        cli.no_context_files,
        skills.clone(),
        &mut diagnostics,
    )
    .map_err(|err| err.to_string())?;
    prompt::apply_system_prompt_files(&mut options, &config.agent_dir, &cwd, base.project_trusted)
        .map_err(|err| err.to_string())?;
    let section_list = prompt::sections(&options);
    let system_prompt = prompt::build(&options);
    let context_files = options
        .project_context
        .iter()
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();

    let mut warnings = Vec::new();

    // Auth is reloaded first so model credentials can resolve against it.
    let auth = match auth::AuthFile::load(&config.agent_dir) {
        Ok(auth) => auth,
        Err(err) => {
            warnings.push(format!("kept the previous auth.json: {err}"));
            base.auth.clone()
        }
    };

    let selection = Selection {
        provider: cli.provider.as_deref(),
        model: cli.model.as_deref(),
        models: cli.models.as_deref(),
        thinking: cli.thinking,
    };
    let model_update = match resolve::select(&config.registry, &config.settings, &selection) {
        Ok(selected) => {
            match auth::resolve_with_process(&selected.model, &auth, cli.api_key.as_deref()) {
                Ok(credentials) => Some((selected.model, credentials, selected.thinking)),
                Err(err) => {
                    warnings.push(format!(
                        "kept the current model; credentials for {} could not be reloaded: {err}",
                        selected.model.qualified_id()
                    ));
                    None
                }
            }
        }
        Err(err) => {
            warnings.push(format!("kept the current model; {err}"));
            None
        }
    };
    let models =
        match resolve::filter_candidates(&config.registry, &config.settings, cli.models.as_deref())
        {
            Ok(models) => Some(models.into_iter().cloned().collect::<Vec<_>>()),
            Err(err) => {
                warnings.push(format!("kept the current model list; {err}"));
                None
            }
        };

    let shell = ShellSettings::new(
        config.settings.shell_path.clone(),
        config.settings.shell_command_prefix.clone(),
    );
    let enable_skill_commands = config.settings.enable_skill_commands;
    let hide_thinking_block = config.settings.hide_thinking_block;
    let quiet_startup = config.settings.quiet_startup;

    // From here on the reload succeeds; apply the new resources.
    let changed = base
        .session
        .record_system_prompt(&section_list, &declarations)
        .map_err(|err| err.to_string())?;

    base.settings = config.settings;
    base.auth = auth;
    base.tools = tool_set;
    base.request.tools = declarations;
    base.skills = skills;
    base.prompt_templates = prompt_templates;
    base.context_files = context_files;
    base.enable_skill_commands = enable_skill_commands;
    base.hide_thinking_block = hide_thinking_block;
    base.quiet_startup = quiet_startup;
    if let Some(models) = models {
        base.models = models;
    }
    let previous_model = base.request.model.clone();
    if let Some((model, credentials, thinking)) = model_update {
        base.request.model = model;
        base.request.credentials = credentials;
        base.request.thinking = thinking;
    }
    base.system_sections = section_list;
    base.system_prompt = system_prompt.clone();

    // Keep the conversation tail; only the system message is rebuilt.
    match base.request.messages.first_mut() {
        Some(Message::System { content }) => *content = system_prompt,
        _ => base.request.messages.insert(
            0,
            Message::System {
                content: system_prompt,
            },
        ),
    }

    base.context = base
        .context
        .clone()
        .with_model(
            base.request.model.provider.clone(),
            base.request.model.id.clone(),
            base.request.thinking,
        )
        .with_shell(shell);

    ui.hide_thinking.set(hide_thinking_block);
    ui.status.set_model(&base.request.model);
    ui.status.set_context(&base.request.messages);
    ui.completion.set_extras(commands::resource_candidates(
        &base.skills,
        &base.prompt_templates,
        base.enable_skill_commands,
    ));

    for warning in warnings.iter().chain(diagnostics.messages()) {
        ui.push(LineKind::Warning, format!("warning: {warning}"));
    }
    if previous_model.qualified_id() != base.request.model.qualified_id() {
        ui.push(
            LineKind::Info,
            format!(
                "model: {}  thinking={}",
                base.request.model.qualified_id(),
                base.request.thinking.as_str()
            ),
        );
    }
    ui.push(
        LineKind::Info,
        format!(
            "reloaded: {} skills, {} prompts, {} context files{}",
            base.skills.len(),
            base.prompt_templates.len(),
            base.context_files.len(),
            if changed {
                "; system prompt updated"
            } else {
                ""
            }
        ),
    );
    Ok(())
}

/// `/trust`: save a trusted decision for the current canonical directory.
///
/// Resources are not reloaded here. pi asks for a restart so the newly trusted
/// settings and resources cannot take effect behind the user's back.
pub fn save_project_trust(base: &PreparedBase, ui: &UiState) -> Result<(), String> {
    let cwd = base.context.cwd.clone();
    let store = crate::config::trust::TrustStore::new(&base.agent_dir);
    store
        .set(&cwd, true)
        .map_err(|err| format!("cannot save the trust decision: {err}"))?;
    ui.push(
        LineKind::Info,
        format!(
            "saved trust decision for {}; restart picro for it to take effect",
            cwd.display()
        ),
    );
    Ok(())
}

fn skill_names(skills: &[skills::Skill]) -> String {
    if skills.is_empty() {
        return "(none)".to_string();
    }
    skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Append a finished `!command` to the session and the next provider request.
pub fn append_shell_context(
    base: &mut PreparedBase,
    command: &str,
    outcome: &shell::Outcome,
) -> Result<(), String> {
    let message = shell::context_message(command, outcome);
    base.session
        .append_user(&message)
        .map_err(|err| err.to_string())?;
    base.request
        .messages
        .push(Message::User { content: message });
    Ok(())
}

/// `/new`: start a fresh session in the same cwd and clear the old chat.
///
/// The startup summary is preserved: the Fullscreen header state is untouched
/// and Inline re-emits its startup lines (see [`UiState::reset_transcript`]).
pub fn new_session(base: &mut PreparedBase, ui: &mut UiState) -> Result<(), String> {
    let cwd = base.context.cwd.clone();
    let persisted = base.session.is_persisted();
    let session_dir = base
        .session
        .file()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| base.session_dir.clone());

    // Create and initialise the replacement before dropping the current
    // session. A failure must leave the existing conversation usable.
    let mut diagnostics = Diagnostics::new();
    let mut session = if persisted {
        Session::create_in(&session_dir, &cwd, None, &mut diagnostics)
            .map_err(|err| err.to_string())?
    } else {
        Session::in_memory(&cwd, None).map_err(|err| err.to_string())?
    };
    session
        .record_system_prompt(&base.system_sections, &base.request.tools)
        .map_err(|err| err.to_string())?;

    let id = session.id().to_string();
    let file = session.file().map(Path::to_path_buf);
    let old = std::mem::replace(&mut base.session, session);
    drop(old);
    if persisted {
        base.session_dir = session_dir;
    }

    base.request.messages = conversation_messages(&base.system_prompt, Vec::new());
    base.context = base.context.clone().with_session(id.clone(), file.clone());
    // A new session has no `/name` yet, so the footer drops the old label.
    ui.footer.session = footer::session_name(base.session.entries()).map(str::to_string);

    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
    // The previous conversation must not survive into the new session.
    ui.reset_transcript();
    ui.push(
        LineKind::Info,
        format!("new session: {id}  {}", location(file.as_deref())),
    );
    Ok(())
}

/// List sessions for the current cwd as a numbered selection.
pub fn list_sessions(base: &PreparedBase, ui: &UiState) -> Vec<SessionSummary> {
    let sessions = session::list_sessions(&base.session_dir, &base.context.cwd);
    if sessions.is_empty() {
        ui.push(
            LineKind::Error,
            format!("error: no sessions in {}", base.session_dir.display()),
        );
        return Vec::new();
    }

    for (index, session) in sessions.iter().enumerate() {
        ui.push(
            LineKind::Info,
            format!("  {}. {}", index + 1, session.label()),
        );
        ui.push(
            LineKind::Info,
            format!(
                "     {}  {}  {} msgs  {}",
                session.id,
                session.modified_label(),
                session.message_count,
                session.path.display()
            ),
        );
    }
    ui.push(LineKind::Info, "select a session by number");
    sessions
}

/// Open a selected session and rebuild the provider request from its history.
pub fn resume_session(
    base: &mut PreparedBase,
    ui: &mut UiState,
    summary: &SessionSummary,
) -> Result<(), String> {
    let cwd = base.context.cwd.clone();
    if base.session.file() == Some(summary.path.as_path()) {
        ui.push(LineKind::Info, "session is already open");
        return Ok(());
    }

    // Open the selected session and refresh its system prompt before dropping
    // the current one. The two files have different locks, so a failure leaves
    // the current conversation intact.
    let mut diagnostics = Diagnostics::new();
    let mut session = Session::open_file(&summary.path, &cwd, None, &mut diagnostics)
        .map_err(|err| err.to_string())?;
    session
        .record_system_prompt(&base.system_sections, &base.request.tools)
        .map_err(|err| err.to_string())?;
    let history = session.history().to_vec();
    let history_len = history.len();
    let id = session.id().to_string();
    let file = session.file().map(Path::to_path_buf);

    let messages = conversation_messages(&base.system_prompt, history);

    let old = std::mem::replace(&mut base.session, session);
    drop(old);
    if let Some(parent) = file.as_deref().and_then(Path::parent) {
        base.session_dir = parent.to_path_buf();
    }
    base.request.messages = messages;
    base.context = base.context.clone().with_session(id.clone(), file.clone());
    ui.footer.session = footer::session_name(base.session.entries()).map(str::to_string);
    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
    // Replace the previous conversation with the selected session's history.
    // The startup header and resource summary stay: Fullscreen keeps its header
    // state and Inline re-emits the startup lines.
    ui.reset_transcript();
    ui.replay_session(&base.session);
    ui.push(
        LineKind::Info,
        format!(
            "resumed session: {id}  {}  {history_len} messages",
            location(file.as_deref())
        ),
    );
    Ok(())
}

/// Whether a completed turn pushes the conversation over the compaction
/// threshold.
///
/// The check is gated by `compaction.enabled` and needs a known context window;
/// callers run it at most once per turn.
pub fn auto_compaction_due(base: &PreparedBase) -> bool {
    let context_window = base.request.model.context_window;
    base.settings.compaction.enabled
        && context_window > 0
        && compaction::should_compact(
            compaction::estimate_context_tokens(&base.request.messages),
            context_window,
            &base.settings.compaction,
        )
}

/// Apply a successful compaction, rebuild the request from the new projection,
/// and report the size change.
///
/// The compaction entry is only written here, after the summary request has
/// succeeded. The request messages are replaced (not extended) so the next turn
/// starts with the checkpoint, the summary, and the retained entries.
pub fn apply_compaction(
    base: &mut PreparedBase,
    ui: &mut UiState,
    plan: CompactionPlan,
    summary: CompactionSummary,
) -> Result<CompactionResult, String> {
    let result = compaction::apply(&mut base.session, plan, summary, &base.system_prompt)
        .map_err(|err| err.to_string())?;
    base.request.messages =
        conversation_messages(&base.system_prompt, base.session.history().to_vec());
    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
    ui.push(
        LineKind::Info,
        format!(
            "compacted: {} → {} tokens · {}",
            format_tokens(result.tokens_before),
            format_tokens(result.tokens_after),
            format_cost(result.usage.cost.total),
        ),
    );
    Ok(result)
}

/// `/session`: show file, ID, message count, and usage.
pub fn session_info(base: &PreparedBase, ui: &UiState) {
    let usage = base.session.usage();
    ui.push(
        LineKind::Info,
        format!(
            "session: {}  {}",
            base.session.id(),
            location(base.session.file())
        ),
    );
    ui.push(
        LineKind::Info,
        format!(
            "messages: {}  input: {}  output: {}  cache read: {}  cache write: {}  cost: {}",
            message_count(&base.session),
            usage.input,
            usage.output,
            usage.cache_read,
            usage.cache_write,
            format_cost(usage.cost.total)
        ),
    );
}

/// `/name <name>`: record and report the session display name.
pub fn set_session_name(
    base: &mut PreparedBase,
    ui: &mut UiState,
    name: &str,
) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("usage: /name <name>".to_string());
    }
    base.session
        .append_session_info(name)
        .map_err(|err| err.to_string())?;
    let recorded = base
        .session
        .entries()
        .last()
        .and_then(|entry| entry.data.get("name"))
        .and_then(|value| value.as_str())
        .unwrap_or(name)
        .to_string();
    ui.footer.session = footer::session_name(base.session.entries()).map(str::to_string);
    ui.push(LineKind::Info, format!("session name: {recorded}"));
    Ok(())
}

fn message_count(session: &Session) -> usize {
    session
        .entries()
        .iter()
        .filter(|entry| {
            matches!(
                entry.message(),
                Some(crate::session::SessionMessage::User { .. })
                    | Some(crate::session::SessionMessage::Assistant { .. })
                    | Some(crate::session::SessionMessage::ToolResult { .. })
            )
        })
        .count()
}

fn location(file: Option<&Path>) -> String {
    file.map(|path| path.display().to_string())
        .unwrap_or_else(|| "in-memory".to_string())
}

fn model_ids(models: &[Model]) -> String {
    if models.is_empty() {
        return "(none)".to_string();
    }
    models
        .iter()
        .map(Model::qualified_id)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::Cli;
    use crate::config::auth::{AuthFile, Credentials};
    use crate::config::settings::Settings;
    use crate::model::{Api, Compat, Cost};
    use crate::provider::ChatRequest;
    use crate::tools::{ToolContext, ToolSet};

    use super::super::status::Status;

    fn model(provider: &str, id: &str, reasoning: bool) -> Model {
        Model {
            provider: provider.to_string(),
            id: id.to_string(),
            name: id.to_string(),
            api: Api::OpenAiCompletions,
            base_url: "http://127.0.0.1:1/v1".to_string(),
            api_key: Some("sk-test".to_string()),
            headers: Default::default(),
            auth_header: None,
            reasoning,
            thinking_level_map: Default::default(),
            input: vec!["text".to_string()],
            cost: Cost::default(),
            context_window: 10_000,
            max_tokens: 100,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn fixture(models: Vec<Model>, persisted: bool) -> (tempfile::TempDir, PreparedBase) {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let session_dir = root.path().join("sessions");
        let mut diagnostics = Diagnostics::new();
        let mut session = if persisted {
            Session::create_in(&session_dir, &cwd, Some("old-session"), &mut diagnostics).unwrap()
        } else {
            Session::in_memory(&cwd, Some("old-session")).unwrap()
        };
        session
            .record_system_prompt(&[("preamble".to_string(), "sys".to_string())], &[])
            .unwrap();

        let selected = models[0].clone();
        let thinking = ThinkingLevel::Off;
        let request = ChatRequest {
            model: selected.clone(),
            credentials: Credentials::default(),
            messages: vec![Message::System {
                content: "sys".to_string(),
            }],
            tools: Vec::new(),
            thinking,
            retry: crate::config::settings::RetrySettings::default(),
        };
        let context = ToolContext::new(&cwd)
            .with_model(selected.provider.clone(), selected.id.clone(), thinking)
            .with_session(session.id(), session.file().map(Path::to_path_buf));

        let base = PreparedBase {
            request,
            tools: ToolSet::new(Vec::new()),
            context,
            session,
            agent_dir: root.path().join("agent"),
            project_trusted: false,
            models,
            auth: AuthFile::default(),
            settings: Settings::default(),
            system_prompt: "sys".to_string(),
            system_sections: vec![("preamble".to_string(), "sys".to_string())],
            session_dir,
            context_files: Vec::new(),
            skills: Vec::new(),
            prompt_templates: Vec::new(),
            enable_skill_commands: true,
            hide_thinking_block: false,
            quiet_startup: crate::config::settings::QuietStartup::False,
            cli: Cli::try_parse_normalized_from(["picro"]).unwrap(),
        };
        (root, base)
    }

    fn ui(model: &Model) -> UiState {
        UiState::new(Status::new(model), false, true)
    }

    fn texts(ui: &UiState) -> Vec<String> {
        ui.transcript
            .borrow()
            .lines()
            .iter()
            .map(|line| line.text.clone())
            .collect()
    }

    /// Append one assistant message through the production session path.
    fn append_assistant(
        session: &mut Session,
        text: &str,
        thinking: &str,
        calls: &[crate::provider::ToolCall],
        stop_reason: &str,
    ) {
        let usage = crate::provider::Usage {
            input: 10,
            output: 5,
            total_tokens: 15,
            ..crate::provider::Usage::default()
        };
        let cost = crate::model::Cost::default();
        session
            .append_assistant(&crate::session::AssistantRecord {
                api: "openai-completions",
                provider: "openai",
                model: "gpt-5.1",
                thinking_level: None,
                text,
                thinking,
                tool_calls: calls,
                usage: &usage,
                cost: &cost,
                stop_reason,
                response_model: None,
                error_message: None,
            })
            .unwrap();
    }

    #[test]
    fn trust_saves_the_canonical_cwd_and_asks_for_a_restart() {
        let models = vec![model("alpha", "one", true)];
        let (_root, base) = fixture(models.clone(), false);
        let ui = ui(&models[0]);

        save_project_trust(&base, &ui).unwrap();

        let store = crate::config::trust::TrustStore::new(&base.agent_dir);
        let entry = store.get(&base.context.cwd).unwrap().unwrap();
        assert!(entry.decision);
        assert_eq!(
            entry.path,
            std::fs::canonicalize(&base.context.cwd).unwrap()
        );

        let text = std::fs::read_to_string(base.agent_dir.join("trust.json")).unwrap();
        assert!(text.contains(&entry.path.display().to_string()));

        let transcript = texts(&ui).join("\n");
        assert!(transcript.contains("saved trust decision"), "{transcript}");
        assert!(transcript.contains("restart picro"), "{transcript}");
        // The in-session trust state is unchanged.
        assert!(!base.project_trusted);
    }

    #[test]
    fn a_failed_trust_save_is_reported_and_leaves_no_file() {
        let models = vec![model("alpha", "one", true)];
        let (root, mut base) = fixture(models.clone(), false);
        let ui = ui(&models[0]);
        let not_a_directory = root.path().join("blocked");
        std::fs::write(&not_a_directory, "file").unwrap();
        base.agent_dir = not_a_directory;

        let err = save_project_trust(&base, &ui).unwrap_err();
        assert!(err.contains("cannot save the trust decision"), "{err}");
        assert!(texts(&ui).is_empty());
    }

    #[test]
    fn switching_models_updates_the_request_context_and_status() {
        let models = vec![model("alpha", "one", true), model("alpha", "two", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);
        ui.status.input = 42;
        ui.status.output = 7;

        switch_model(&mut base, &mut ui, "alpha/two").unwrap();

        assert_eq!(base.request.model.qualified_id(), "alpha/two");
        assert_eq!(base.request.thinking, ThinkingLevel::Medium);
        assert_eq!(base.context.model.as_deref(), Some("two"));
        assert_eq!(base.context.provider.as_deref(), Some("alpha"));
        assert_eq!(base.context.thinking, Some(ThinkingLevel::Medium));
        assert_eq!(ui.status.model, "two");
        assert_eq!(ui.status.input, 42, "cumulative usage is not reset");
        assert_eq!(ui.status.output, 7);
        // The footer's model side is driven by `status` and `footer.thinking`,
        // so a selection through `Ctrl+L` is visible immediately.
        assert_eq!(ui.footer.thinking, "medium");
        assert_eq!(
            footer::model_text(&ui.footer, &ui.status),
            "alpha/two • medium"
        );
        assert_eq!(
            base.session.entries().last().unwrap().entry_type,
            "model_change"
        );

        let text = texts(&ui).join("\n");
        assert!(text.contains("model: alpha/two  thinking=medium"));
        assert!(!text.contains("sk-test"), "credentials must not be printed");
    }

    #[test]
    fn the_model_selector_and_footer_share_the_switch_path() {
        let models = vec![model("alpha", "one", true), model("alpha", "two", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);
        ui.footer = footer::FooterState::new("/work", "off");

        let listed = list_models(&base, &ui);
        assert_eq!(listed, models);
        let text = texts(&ui).join("\n");
        assert!(text.contains("1. alpha/one (current)"), "{text}");
        assert!(text.contains("2. alpha/two"), "{text}");
        assert!(text.contains("select a model by number"), "{text}");

        // The numbered selection calls the same switch path as `/model`.
        switch_model(&mut base, &mut ui, &listed[1].qualified_id()).unwrap();
        assert_eq!(ui.footer.thinking, "medium");
        assert_eq!(
            footer::model_text(&ui.footer, &ui.status),
            "alpha/two • medium"
        );
    }

    #[test]
    fn model_switch_errors_do_not_change_the_selection() {
        let models = vec![model("alpha", "one", true), model("alpha", "two", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);

        let err = switch_model(&mut base, &mut ui, "missing").unwrap_err();
        assert!(err.contains("no model matches"));
        assert_eq!(base.request.model.qualified_id(), "alpha/one");

        let err = switch_model(&mut base, &mut ui, "alpha").unwrap_err();
        assert!(err.contains("multiple models match"));
        assert_eq!(base.request.model.qualified_id(), "alpha/one");
    }

    #[test]
    fn thinking_levels_are_clamped_and_recorded() {
        let models = vec![model("alpha", "reasoning", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);

        set_thinking_named(&mut base, &mut ui, "high").unwrap();
        assert_eq!(base.request.thinking, ThinkingLevel::High);
        assert_eq!(base.context.thinking, Some(ThinkingLevel::High));
        let entry = base.session.entries().last().unwrap();
        assert_eq!(entry.entry_type, "thinking_level_change");
        assert_eq!(entry.data["thinkingLevel"], "high");

        let err = set_thinking_named(&mut base, &mut ui, "impossible").unwrap_err();
        assert!(err.contains("invalid thinking level"));
    }

    #[test]
    fn non_reasoning_models_clamp_thinking_to_off() {
        let models = vec![model("alpha", "plain", false)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);

        set_thinking_named(&mut base, &mut ui, "high").unwrap();
        assert_eq!(base.request.thinking, ThinkingLevel::Off);
        let text = texts(&ui).join("\n");
        assert!(text.contains("unavailable"));
        assert!(text.contains("thinking: off"));
    }

    #[test]
    fn shift_tab_cycles_from_off_to_minimal() {
        let models = vec![model("alpha", "reasoning", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);

        cycle_thinking(&mut base, &mut ui).unwrap();
        assert_eq!(base.request.thinking, ThinkingLevel::Minimal);
        assert_eq!(base.context.thinking, Some(ThinkingLevel::Minimal));
    }

    #[test]
    fn shift_tab_skips_levels_the_model_clamps_away() {
        let models = vec![model("alpha", "reasoning", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);

        set_thinking_named(&mut base, &mut ui, "high").unwrap();
        cycle_thinking(&mut base, &mut ui).unwrap();
        assert_eq!(base.request.thinking, ThinkingLevel::Off);

        cycle_thinking(&mut base, &mut ui).unwrap();
        assert_eq!(base.request.thinking, ThinkingLevel::Minimal);
    }

    #[test]
    fn session_names_and_info_are_reported() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);

        set_session_name(&mut base, &mut ui, "  named session  ").unwrap();
        assert_eq!(
            base.session.entries().last().unwrap().entry_type,
            "session_info"
        );
        assert_eq!(
            base.session.entries().last().unwrap().data["name"],
            "named session"
        );

        session_info(&base, &ui);
        let text = texts(&ui).join("\n");
        assert!(text.contains("session name: named session"));
        assert!(text.contains("session: old-session  in-memory"));
        assert!(text.contains("messages: 0"));
        assert!(text.contains("cost: $0.000"));

        let err = set_session_name(&mut base, &mut ui, "   ").unwrap_err();
        assert!(err.contains("usage: /name"));
    }

    #[test]
    fn new_session_resets_the_request_and_status() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), true);
        let mut ui = ui(&models[0]);
        let old_id = base.session.id().to_string();
        ui.status.input = 99;
        ui.status.output = 5;
        ui.transcript.borrow_mut().push_user("stale previous chat");
        ui.push(LineKind::Info, "stale status line");

        new_session(&mut base, &mut ui).unwrap();

        assert_ne!(base.session.id(), old_id);
        assert!(base.session.is_persisted());
        assert!(base.session.file().unwrap().starts_with(&base.session_dir));
        assert_eq!(base.request.messages.len(), 1);
        assert!(matches!(
            &base.request.messages[0],
            Message::System { content } if content == "sys"
        ));
        assert_eq!(base.context.session_id.as_deref(), Some(base.session.id()));
        assert_eq!(ui.status.input, 0);
        assert_eq!(ui.status.output, 0);
        let text = texts(&ui).join("\n");
        assert!(text.contains("new session:"));
        // The previous session's blocks must not survive `/new`.
        assert!(!text.contains("stale previous chat"), "{text}");
        assert!(!text.contains("stale status line"), "{text}");
        assert_eq!(ui.footer.session, None);
    }

    #[test]
    fn new_session_stays_in_memory_without_a_session_file() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);
        let old_id = base.session.id().to_string();

        new_session(&mut base, &mut ui).unwrap();

        assert_ne!(base.session.id(), old_id);
        assert!(!base.session.is_persisted());
        assert!(texts(&ui).join("\n").contains("in-memory"));
    }

    #[test]
    fn sessions_are_listed_and_resumed_with_history() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), true);
        let mut ui = ui(&models[0]);

        let mut selected = Session::create_in(
            &base.session_dir,
            &base.context.cwd,
            Some("resume-me"),
            &mut Diagnostics::new(),
        )
        .unwrap();
        selected.append_user("hello history").unwrap();
        let selected_file = selected.file().unwrap().to_path_buf();
        drop(selected);

        let sessions = list_sessions(&base, &ui);
        let summary = sessions
            .iter()
            .find(|session| session.id == "resume-me")
            .expect("the created session is listed");
        assert_eq!(summary.first_user_message.as_deref(), Some("hello history"));
        assert!(texts(&ui).join("\n").contains("select a session by number"));

        resume_session(&mut base, &mut ui, summary).unwrap();
        assert_eq!(base.session.id(), "resume-me");
        assert_eq!(base.session.file(), Some(selected_file.as_path()));
        assert_eq!(base.request.messages.len(), 2);
        assert!(matches!(
            &base.request.messages[0],
            Message::System { content } if content == "sys"
        ));
        assert!(
            matches!(&base.request.messages[1], Message::User { content } if content == "hello history")
        );
        assert_eq!(base.context.session_id.as_deref(), Some("resume-me"));
        let transcript = texts(&ui).join("\n");
        assert!(transcript.contains("resumed session: resume-me"));
        // The restored conversation is replayed, not just reported.
        assert!(transcript.contains("> hello history"), "{transcript}");
        assert!(
            transcript.find("hello history").unwrap()
                < transcript.find("resumed session:").unwrap()
        );
    }

    #[test]
    fn resuming_a_session_clears_the_old_chat_and_replays_the_history() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), true);
        let mut ui = ui(&models[0]);

        let mut selected = Session::create_in(
            &base.session_dir,
            &base.context.cwd,
            Some("history-demo"),
            &mut Diagnostics::new(),
        )
        .unwrap();
        selected.append_user("hello history").unwrap();
        let call = crate::provider::ToolCall {
            id: "call-1".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": "notes.txt" }),
        };
        append_assistant(
            &mut selected,
            "reading the notes",
            "need the file first",
            std::slice::from_ref(&call),
            "toolUse",
        );
        selected
            .append_tool_result(&call, "note body", false, None)
            .unwrap();
        append_assistant(&mut selected, "finished reading", "", &[], "stop");
        selected.append_session_info("History demo").unwrap();
        drop(selected);

        // The previous conversation and the listing output must not survive.
        ui.transcript
            .borrow_mut()
            .push_user("stale previous conversation");
        ui.push(LineKind::Info, "stale status line");

        let sessions = list_sessions(&base, &ui);
        let summary = sessions
            .iter()
            .find(|session| session.id == "history-demo")
            .expect("the created session is listed");
        resume_session(&mut base, &mut ui, summary).unwrap();

        let transcript = texts(&ui).join("\n");
        assert!(
            !transcript.contains("stale previous conversation"),
            "{transcript}"
        );
        assert!(!transcript.contains("stale status line"), "{transcript}");
        assert!(
            !transcript.contains("select a session by number"),
            "{transcript}"
        );
        assert!(transcript.contains("> hello history"), "{transcript}");
        assert!(
            transcript.contains("[thinking] need the file first"),
            "{transcript}"
        );
        assert!(transcript.contains("reading the notes"), "{transcript}");
        assert!(transcript.contains("  note body"), "{transcript}");
        assert!(transcript.contains("finished reading"), "{transcript}");
        assert!(transcript.contains("resumed session: history-demo"));
        assert!(
            transcript.find("hello history").unwrap()
                < transcript.find("resumed session:").unwrap()
        );
        // The footer session name and usage are refreshed from the session.
        assert_eq!(ui.footer.session.as_deref(), Some("History demo"));
        assert_eq!(ui.status.input, 20);
        assert_eq!(ui.status.output, 10);
    }

    fn skill(name: &str, location: std::path::PathBuf) -> skills::Skill {
        skills::Skill {
            name: name.to_string(),
            description: "A test skill.".to_string(),
            location,
            disable_model_invocation: false,
        }
    }

    #[test]
    fn skill_commands_expand_to_file_text_and_report_errors() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let ui = ui(&models[0]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, "Do the thing.\n").unwrap();
        base.skills.push(skill("test-skill", path.clone()));

        assert_eq!(
            expand_skill(&base, &ui, "test-skill", None).unwrap(),
            "Do the thing."
        );
        assert_eq!(
            expand_skill(&base, &ui, "test-skill", Some("with args")).unwrap(),
            "Do the thing.\n\nwith args"
        );

        // Nothing reaches the model when the skill is unknown or unreadable.
        let before = ui.transcript.borrow().lines().len();
        assert!(expand_skill(&base, &ui, "missing-skill", None).is_none());
        assert!(
            texts(&ui)
                .join("\n")
                .contains("unknown skill 'missing-skill'")
        );
        assert!(ui.transcript.borrow().lines().len() > before);

        base.skills
            .push(skill("broken", dir.path().join("does-not-exist/SKILL.md")));
        assert!(expand_skill(&base, &ui, "broken", None).is_none());
        assert!(texts(&ui).join("\n").contains("cannot read skill file"));
    }

    #[test]
    fn shell_context_enters_the_session_and_request() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let outcome = shell::Outcome {
            output: "full output".to_string(),
            exit_code: Some(0),
            cancelled: false,
        };
        let before = base.request.messages.len();

        append_shell_context(&mut base, "echo full", &outcome).unwrap();

        assert_eq!(base.request.messages.len(), before + 1);
        match base.request.messages.last().unwrap() {
            Message::User { content } => {
                assert!(content.contains("<bashExecution>"));
                assert!(content.contains("<command>echo full</command>"));
                assert!(content.contains("full output"));
            }
            other => panic!("expected a user message, got {other:?}"),
        }
        let entry = base.session.entries().last().unwrap();
        assert_eq!(entry.entry_type, "message");
        assert!(matches!(
            entry.message(),
            Some(crate::session::SessionMessage::User { .. })
        ));

        let full = (0..250)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let outcome = shell::Outcome {
            output: full,
            exit_code: Some(0),
            cancelled: false,
        };
        append_shell_context(&mut base, "seq 1 250", &outcome).unwrap();
        match base.request.messages.last().unwrap() {
            Message::User { content } => {
                assert!(
                    content.contains("line 249"),
                    "the full output is in context"
                );
            }
            other => panic!("expected a user message, got {other:?}"),
        }

        // `!!` is classified without context, so nothing is appended.
        assert_eq!(
            commands::classify("!!echo full"),
            commands::Input::Shell {
                command: "echo full".to_string(),
                into_context: false
            }
        );
        let after = base.request.messages.len();
        assert_eq!(after, before + 2);
    }

    #[test]
    fn resuming_a_missing_file_keeps_the_current_session() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);
        let old_id = base.session.id().to_string();
        let old_messages = base.request.messages.clone();
        let missing_path = base.context.cwd.join("not-a-session");
        std::fs::create_dir_all(&missing_path).unwrap();
        let missing = SessionSummary {
            path: missing_path,
            id: "missing".to_string(),
            modified: std::time::SystemTime::UNIX_EPOCH,
            name: None,
            first_user_message: None,
            message_count: 0,
        };

        let err = resume_session(&mut base, &mut ui, &missing).unwrap_err();
        assert!(err.contains("cannot open the session file") || err.contains("not-a-session"));
        assert_eq!(base.session.id(), old_id);
        assert_eq!(base.request.messages, old_messages);
    }

    #[test]
    fn resuming_the_already_open_session_is_a_no_op() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), true);
        let mut ui = ui(&models[0]);
        let path = base.session.file().unwrap().to_path_buf();
        let old_id = base.session.id().to_string();
        let summary = SessionSummary {
            path,
            id: old_id.clone(),
            modified: std::time::SystemTime::UNIX_EPOCH,
            name: None,
            first_user_message: None,
            message_count: 0,
        };

        resume_session(&mut base, &mut ui, &summary).unwrap();
        assert_eq!(base.session.id(), old_id);
        assert!(texts(&ui).join("\n").contains("already open"));
    }

    #[test]
    fn automatic_compaction_due_checks_the_threshold_and_gates() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);

        base.request.model.context_window = 100;
        base.settings.compaction = crate::config::settings::CompactionSettings {
            enabled: true,
            reserve_tokens: 10,
            keep_recent_tokens: 20,
        };
        base.request.messages = vec![Message::User {
            content: "x".repeat(500),
        }];
        assert!(auto_compaction_due(&base));

        base.settings.compaction.enabled = false;
        assert!(!auto_compaction_due(&base));

        base.settings.compaction.enabled = true;
        base.request.model.context_window = 0;
        assert!(!auto_compaction_due(&base));
    }

    #[test]
    fn applying_a_compaction_rebuilds_the_request_from_the_session() {
        use crate::provider::Usage;
        use crate::session::SessionUsage;

        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let mut ui = ui(&models[0]);

        base.settings.compaction = crate::config::settings::CompactionSettings {
            enabled: true,
            reserve_tokens: 10,
            keep_recent_tokens: 4,
        };
        base.session
            .append_user(&"old question ".repeat(20))
            .unwrap();
        let kept = base.session.append_user("recent question").unwrap();
        let plan = compaction::prepare(&base.session, &base.settings.compaction).unwrap();
        assert_eq!(plan.first_kept_entry_id, kept);

        let usage = SessionUsage::from_turn(
            &Usage {
                input: 10,
                output: 5,
                total_tokens: 15,
                ..Usage::default()
            },
            &base.request.model.cost,
        );
        let result = apply_compaction(
            &mut base,
            &mut ui,
            plan,
            CompactionSummary {
                text: "the summary".to_string(),
                usage,
            },
        )
        .unwrap();

        assert_eq!(result.first_kept_entry_id, kept);
        assert_eq!(
            base.session.entries().last().unwrap().entry_type,
            "compaction"
        );

        // The request is replaced by the projection: exactly one system
        // checkpoint, then the summary, then the retained message.
        assert_eq!(base.request.messages.len(), 3);
        assert_eq!(
            base.request
                .messages
                .iter()
                .filter(|message| matches!(message, Message::System { .. }))
                .count(),
            1
        );
        assert!(matches!(
            &base.request.messages[0],
            Message::System { content } if content == "sys"
        ));
        assert!(matches!(
            &base.request.messages[1],
            Message::User { content } if content.contains("the summary")
        ));
        assert!(matches!(
            &base.request.messages[2],
            Message::User { content } if content == "recent question"
        ));

        assert_eq!(ui.status.input, 10);
        assert_eq!(ui.status.output, 5);
        assert!(ui.status.context_tokens > 0);
        assert!(texts(&ui).join("\n").contains("compacted:"));
    }

    fn prompt_template(name: &str, content: &str) -> templates::PromptTemplate {
        templates::PromptTemplate {
            name: name.to_string(),
            description: format!("{name} template"),
            argument_hint: None,
            content: content.to_string(),
            path: std::path::PathBuf::from(format!("/prompts/{name}.md")),
        }
    }

    #[test]
    fn a_template_command_expands_into_exactly_one_user_message() {
        let models = vec![model("alpha", "one", true)];
        let (_root, mut base) = fixture(models.clone(), false);
        let ui = ui(&models[0]);
        base.prompt_templates
            .push(prompt_template("greet", "Hello $1 and ${2:-everyone}."));

        let expanded = expand_template(&base, "/greet world").expect("template expands");
        assert_eq!(expanded, "Hello world and everyone.");

        let request_before = base.request.messages.len();
        let session_before = base.session.entries().len();
        record_prompt(&mut base, &ui, &expanded).unwrap();

        // Exactly one user message in both the request and the session.
        assert_eq!(base.request.messages.len(), request_before + 1);
        assert_eq!(base.session.entries().len(), session_before + 1);
        match base.request.messages.last().unwrap() {
            Message::User { content } => assert_eq!(content, "Hello world and everyone."),
            other => panic!("expected a user message, got {other:?}"),
        }
        assert_eq!(
            base.session
                .entries()
                .last()
                .unwrap()
                .message()
                .and_then(|message| message.text())
                .as_deref(),
            Some("Hello world and everyone.")
        );
    }

    #[test]
    fn template_expansion_never_claims_builtin_skill_or_shell_input() {
        let models = vec![model("alpha", "one", true)];
        let (_root, base) = fixture(models.clone(), false);
        let mut base = base;
        for name in ["help", "reload", "skill:demo", "tree", "nope"] {
            base.prompt_templates
                .push(prompt_template(name, "expanded"));
        }

        for text in [
            "/help",
            "/reload",
            "/skill:demo",
            "/tree",
            "!help",
            "!!help",
            "plain text",
        ] {
            assert_eq!(expand_template(&base, text), None, "{text} must not expand");
        }

        // Unknown slash commands with a matching template do expand.
        assert_eq!(expand_template(&base, "/nope").as_deref(), Some("expanded"));
        // The whole buffer is the argument string for multi-line input.
        assert_eq!(
            expand_template(&base, "/nope\nsecond line").as_deref(),
            Some("expanded")
        );
    }

    fn write_models_json(agent: &Path, id: &str) {
        std::fs::create_dir_all(agent).unwrap();
        let models = format!(
            r#"{{"providers":{{"alpha":{{"api":"openai-completions","baseUrl":"http://127.0.0.1:1/v1","apiKey":"test-key","models":[{{"id":"{id}"}}]}}}}}}"#
        );
        std::fs::write(agent.join("models.json"), models).unwrap();
    }

    #[test]
    fn reload_makes_a_new_prompt_template_available_and_keeps_the_conversation() {
        let models = vec![model("alpha", "one", true)];
        let (root, mut base) = fixture(models.clone(), true);
        let agent = root.path().join("agent");
        std::fs::create_dir_all(agent.join("prompts")).unwrap();
        write_models_json(&agent, "one");
        base.cli =
            Cli::try_parse_normalized_from(["picro", "--agent-dir", agent.to_str().unwrap()])
                .unwrap();

        base.session.append_user("hello").unwrap();
        base.request.messages.push(Message::User {
            content: "hello".to_string(),
        });
        let session_id = base.session.id().to_string();
        let mut ui = ui(&models[0]);

        reload_resources(&mut base, &mut ui).unwrap();
        assert!(base.prompt_templates.is_empty());
        assert_eq!(base.session.id(), session_id);
        assert_eq!(base.request.messages.len(), 2);
        assert!(matches!(
            &base.request.messages[1],
            Message::User { content } if content == "hello"
        ));

        std::fs::write(
            agent.join("prompts/greet.md"),
            "---\ndescription: Say hi.\n---\n\nHi $1\n",
        )
        .unwrap();
        reload_resources(&mut base, &mut ui).unwrap();

        assert_eq!(base.prompt_templates.len(), 1);
        assert_eq!(base.prompt_templates[0].name, "greet");
        assert_eq!(base.session.id(), session_id);
        assert_eq!(base.request.messages.len(), 2);
        assert_eq!(
            expand_template(&base, "/greet world").as_deref(),
            Some("Hi world")
        );

        // Completion shows the new template immediately.
        ui.editor.set_text("/gr");
        ui.refresh_completion(&base.context.cwd);
        assert_eq!(ui.completion.candidates()[0].text, "/greet ");
        let text = texts(&ui).join("\n");
        assert!(text.contains("reloaded:"), "{text}");
        assert!(text.contains("1 prompts,"), "{text}");
    }

    #[test]
    fn reload_keeps_the_current_session_and_transcript() {
        let models = vec![model("alpha", "one", true)];
        let (root, mut base) = fixture(models.clone(), true);
        let agent = root.path().join("agent");
        write_models_json(&agent, "one");
        base.cli =
            Cli::try_parse_normalized_from(["picro", "--agent-dir", agent.to_str().unwrap()])
                .unwrap();
        let session_id = base.session.id().to_string();
        let mut ui = ui(&models[0]);
        ui.transcript
            .borrow_mut()
            .push_user("keep this conversation");
        ui.push(LineKind::Info, "keep this status");

        reload_resources(&mut base, &mut ui).unwrap();

        assert_eq!(base.session.id(), session_id);
        let transcript = texts(&ui).join("\n");
        assert!(
            transcript.contains("> keep this conversation"),
            "{transcript}"
        );
        assert!(transcript.contains("keep this status"), "{transcript}");
        assert!(transcript.contains("reloaded:"), "{transcript}");
    }

    #[test]
    fn a_failed_reload_keeps_the_previous_configuration_and_conversation() {
        let models = vec![model("alpha", "one", true)];
        let (root, mut base) = fixture(models.clone(), true);
        let agent = root.path().join("agent");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(agent.join("models.json"), "{ not json").unwrap();
        base.cli =
            Cli::try_parse_normalized_from(["picro", "--agent-dir", agent.to_str().unwrap()])
                .unwrap();
        base.session.append_user("hello").unwrap();
        base.request.messages.push(Message::User {
            content: "hello".to_string(),
        });

        let settings_before = base.settings.clone();
        let session_id = base.session.id().to_string();
        let messages_before = base.request.messages.clone();
        let mut ui = ui(&models[0]);

        let err = reload_resources(&mut base, &mut ui).unwrap_err();
        assert!(err.contains("models.json"), "{err}");
        assert_eq!(base.settings, settings_before);
        assert_eq!(base.session.id(), session_id);
        assert_eq!(base.request.messages, messages_before);
        assert!(base.prompt_templates.is_empty());
    }

    #[test]
    fn reload_keeps_the_current_model_when_it_no_longer_resolves() {
        let models = vec![model("alpha", "one", true)];
        let (root, mut base) = fixture(models.clone(), false);
        let agent = root.path().join("agent");
        write_models_json(&agent, "two");
        base.cli = Cli::try_parse_normalized_from([
            "picro",
            "--agent-dir",
            agent.to_str().unwrap(),
            "--model",
            "alpha/one",
        ])
        .unwrap();
        let mut ui = ui(&models[0]);

        reload_resources(&mut base, &mut ui).unwrap();

        assert_eq!(base.request.model.qualified_id(), "alpha/one");
        assert_eq!(
            base.models
                .iter()
                .map(Model::qualified_id)
                .collect::<Vec<_>>(),
            ["alpha/two"]
        );
        let text = texts(&ui).join("\n");
        assert!(text.contains("kept the current model"));
        assert!(text.contains("warning:"));
    }
}
