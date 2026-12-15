//! Runtime actions behind slash commands and the new keyboard shortcuts.
//!
//! These functions touch [`PreparedBase`] and [`UiState`] but never a terminal,
//! so model switching, thinking changes, and session operations are tested with
//! fixture models, temp directories, and `TestBackend`-free assertions.

use std::path::Path;

use crate::config::Diagnostics;
use crate::config::auth;
use crate::model::{Model, ThinkingLevel, thinking};
use crate::modes::setup::{PreparedBase, conversation_messages};
use crate::provider::Message;
use crate::session::compaction::{self, CompactionPlan, CompactionResult, CompactionSummary};
use crate::session::{self, Session, SessionSummary};

use super::UiState;
use super::commands::{self, ModelMatchError};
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

/// `/new`: start a fresh session in the same cwd while keeping the transcript.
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

    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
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
    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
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
pub fn set_session_name(base: &mut PreparedBase, ui: &UiState, name: &str) -> Result<(), String> {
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
        .unwrap_or(name);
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
        };
        let context = ToolContext::new(&cwd)
            .with_model(selected.provider.clone(), selected.id.clone(), thinking)
            .with_session(session.id(), session.file().map(Path::to_path_buf));

        let base = PreparedBase {
            request,
            tools: ToolSet::new(Vec::new()),
            context,
            session,
            models,
            auth: AuthFile::default(),
            settings: Settings::default(),
            system_prompt: "sys".to_string(),
            system_sections: vec![("preamble".to_string(), "sys".to_string())],
            session_dir,
            context_files: Vec::new(),
            hide_thinking_block: false,
            quiet_startup: crate::config::settings::QuietStartup::False,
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
        assert_eq!(
            base.session.entries().last().unwrap().entry_type,
            "model_change"
        );

        let text = texts(&ui).join("\n");
        assert!(text.contains("model: alpha/two  thinking=medium"));
        assert!(!text.contains("sk-test"), "credentials must not be printed");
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
        let ui = ui(&models[0]);

        set_session_name(&mut base, &ui, "  named session  ").unwrap();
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

        let err = set_session_name(&mut base, &ui, "   ").unwrap_err();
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
        assert!(texts(&ui).join("\n").contains("resumed session: resume-me"));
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
}
