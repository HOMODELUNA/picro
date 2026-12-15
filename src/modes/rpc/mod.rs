//! RPC mode (spec section 18): a headless JSONL protocol over stdin/stdout.
//!
//! stdin carries one command object per line; stdout carries `response` records
//! and, once a turn runs, agent `event` records. Diagnostics stay on stderr, and
//! this module is the only writer of protocol records — every branch goes
//! through [`jsonl::write_record`].
//!
//! The host keeps the same [`PreparedBase`] the interactive UI uses, so model
//! selection, tools, skills, and the session behave identically in both modes.

mod jsonl;

use std::collections::VecDeque;
use std::io::Write;

use serde_json::{Map, Value, json};
use tokio::io::AsyncBufRead;

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::config::trust::TrustContext;
use crate::error::AppError;
use crate::exit;
use crate::modes::setup::{self, PreparedBase};
use crate::session;

use jsonl::Line;
pub use jsonl::Lines;

/// Commands pi implements but picro cannot serve, with the reason reported back.
///
/// The list is part of the protocol contract: a client gets `success: false` and
/// an explanation instead of an `Unknown command` error.
const UNSUPPORTED: &[(&str, &str)] = &[
    (
        "steer",
        "picro does not support in-turn steering; queue the message with follow_up",
    ),
    ("set_steering_mode", "picro does not support steering modes"),
    (
        "fork",
        "picro only reads the last leaf of a session and cannot fork",
    ),
    (
        "clone",
        "picro only reads the last leaf of a session and cannot clone",
    ),
    (
        "get_fork_messages",
        "picro only reads the last leaf of a session",
    ),
    ("get_entries", "picro does not expose raw session entries"),
    ("get_tree", "picro does not expose a session tree"),
    ("export_html", "picro has no HTML export"),
    (
        "extension_ui_response",
        "picro has no extension system, so no extension UI request is pending",
    ),
];

/// Run RPC mode against the real HTTP provider.
pub fn run_blocking(cli: &Cli, diagnostics: &mut Diagnostics) -> Result<i32, AppError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(async {
        let mut input = Lines::new(tokio::io::BufReader::new(tokio::io::stdin()));
        let mut out = std::io::stdout();
        run(cli, &mut input, &mut out, diagnostics).await
    })
}

/// Serve commands until the command stream ends.
///
/// The writer is injected so tests can drive the protocol in memory; in the
/// binary it is the process's stdout.
pub async fn run<R, W>(
    cli: &Cli,
    input: &mut Lines<R>,
    out: &mut W,
    diagnostics: &mut Diagnostics,
) -> Result<i32, AppError>
where
    R: AsyncBufRead + Unpin,
    W: Write,
{
    let base = setup::prepare_base(cli, TrustContext::NON_INTERACTIVE, diagnostics)?;
    let mut host = Host::new(base);

    while let Some(line) = input.next_line().await? {
        match line {
            Line::Record(text) => {
                if text.trim().is_empty() {
                    continue;
                }
                match Command::parse(&text) {
                    Ok(command) => host.handle(command, out)?,
                    Err(message) => failure(out, None, "parse", message)?,
                }
            }
            Line::TooLong => failure(
                out,
                None,
                "parse",
                format!(
                    "Failed to parse command: the line exceeds {} bytes",
                    jsonl::MAX_RECORD_BYTES
                ),
            )?,
            Line::InvalidUtf8 => failure(
                out,
                None,
                "parse",
                "Failed to parse command: the line is not valid UTF-8",
            )?,
        }
    }

    Ok(exit::OK)
}

/// One parsed command record.
#[derive(Debug)]
struct Command {
    id: Option<Value>,
    name: String,
    body: Map<String, Value>,
}

impl Command {
    fn parse(text: &str) -> Result<Self, String> {
        let value: Value =
            serde_json::from_str(text).map_err(|err| format!("Failed to parse command: {err}"))?;
        let Value::Object(mut body) = value else {
            return Err("Failed to parse command: expected a JSON object".to_string());
        };
        let name = match body.remove("type") {
            Some(Value::String(name)) => name,
            Some(_) => return Err("Failed to parse command: `type` must be a string".to_string()),
            None => return Err("Failed to parse command: missing `type`".to_string()),
        };
        let id = body.remove("id");
        Ok(Self { id, name, body })
    }

    fn string(&self, field: &str) -> Result<&str, String> {
        match self.body.get(field) {
            Some(Value::String(value)) => Ok(value),
            Some(_) => Err(format!("`{field}` must be a string")),
            None => Err(format!("`{field}` is required")),
        }
    }
}

/// The state the host tracks across commands.
struct HostState {
    streaming: bool,
    compacting: bool,
    auto_compaction: bool,
    follow_up_mode: String,
    pending_follow_ups: VecDeque<String>,
}

/// The command loop's mutable state.
struct Host {
    base: PreparedBase,
    state: HostState,
}

impl Host {
    fn new(base: PreparedBase) -> Self {
        let auto_compaction = base.settings.compaction.enabled;
        Self {
            base,
            state: HostState {
                streaming: false,
                compacting: false,
                auto_compaction,
                follow_up_mode: "one-at-a-time".to_string(),
                pending_follow_ups: VecDeque::new(),
            },
        }
    }

    fn handle(&mut self, command: Command, out: &mut dyn Write) -> Result<(), AppError> {
        match command.name.as_str() {
            "get_state" => success(out, command.id.as_ref(), "get_state", self.state_value())?,
            "get_messages" => success(out, command.id.as_ref(), "get_messages", self.messages())?,
            "get_last_assistant_text" => success(
                out,
                command.id.as_ref(),
                "get_last_assistant_text",
                json!({ "text": self.last_assistant_text() }),
            )?,
            "get_commands" => success(
                out,
                command.id.as_ref(),
                "get_commands",
                json!({ "commands": self.commands() }),
            )?,
            "set_session_name" => match command.string("name") {
                Ok(name) => self.set_session_name(name, command.id.as_ref(), out)?,
                Err(message) => failure(out, command.id.as_ref(), "set_session_name", message)?,
            },
            other => match UNSUPPORTED.iter().find(|(name, _)| *name == other) {
                Some((name, reason)) => failure(out, command.id.as_ref(), name, *reason)?,
                None => failure(
                    out,
                    command.id.as_ref(),
                    other,
                    format!("Unknown command: {other}"),
                )?,
            },
        }
        Ok(())
    }

    /// `get_state` data, in pi's field names and shape.
    fn state_value(&self) -> Value {
        let mut state = Map::new();
        state.insert(
            "model".to_string(),
            crate::model::to_json(&self.base.request.model),
        );
        state.insert(
            "thinkingLevel".to_string(),
            json!(self.base.request.thinking.as_str()),
        );
        state.insert("isStreaming".to_string(), json!(self.state.streaming));
        state.insert("isCompacting".to_string(), json!(self.state.compacting));
        state.insert("followUpMode".to_string(), json!(self.state.follow_up_mode));
        state.insert(
            "autoCompactionEnabled".to_string(),
            json!(self.state.auto_compaction),
        );
        state.insert(
            "sessionId".to_string(),
            json!(self.base.session.id().to_string()),
        );
        state.insert("messageCount".to_string(), json!(self.message_count()));
        state.insert(
            "pendingMessageCount".to_string(),
            json!(self.state.pending_follow_ups.len()),
        );
        if let Some(file) = self.base.session.file() {
            state.insert("sessionFile".to_string(), json!(file.display().to_string()));
        }
        if let Some(name) = session::latest_name(self.base.session.entries()) {
            state.insert("sessionName".to_string(), json!(name));
        }
        Value::Object(state)
    }

    /// Conversation messages in pi's `AgentMessage` shape.
    ///
    /// The session stores the same message objects, so the entries are the
    /// source of truth: system entries are not conversation messages and are
    /// skipped.
    fn messages(&self) -> Value {
        let messages = self
            .base
            .session
            .entries()
            .iter()
            .filter_map(|entry| entry.message())
            .filter(|message| !matches!(message, session::SessionMessage::System { .. }))
            .filter_map(|message| serde_json::to_value(message).ok())
            .collect::<Vec<_>>();
        json!({ "messages": messages })
    }

    fn message_count(&self) -> usize {
        self.base
            .session
            .entries()
            .iter()
            .filter_map(|entry| entry.message())
            .filter(|message| !matches!(message, session::SessionMessage::System { .. }))
            .count()
    }

    fn last_assistant_text(&self) -> Option<String> {
        self.base
            .session
            .entries()
            .iter()
            .rev()
            .filter_map(|entry| entry.message())
            .find_map(|message| match message {
                session::SessionMessage::Assistant { .. } => message.text(),
                _ => None,
            })
    }

    /// Prompt templates and skills, in pi's `get_commands` shape.
    ///
    /// Built-in slash commands are interactive-only and deliberately excluded,
    /// matching pi.
    fn commands(&self) -> Vec<Value> {
        let mut commands = Vec::new();
        for template in &self.base.prompt_templates {
            commands.push(json!({
                "name": template.name,
                "description": template.description,
                "source": "prompt",
                "path": template.path.display().to_string(),
            }));
        }
        for skill in &self.base.skills {
            commands.push(json!({
                "name": format!("skill:{}", skill.name),
                "description": skill.description,
                "source": "skill",
                "path": skill.location.display().to_string(),
            }));
        }
        commands
    }

    fn set_session_name(
        &mut self,
        name: &str,
        id: Option<&Value>,
        out: &mut dyn Write,
    ) -> Result<(), AppError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return failure(out, id, "set_session_name", "session name cannot be empty");
        }
        match self.base.session.append_session_info(trimmed) {
            Ok(_) => success(out, id, "set_session_name", Value::Null),
            Err(err) => failure(out, id, "set_session_name", err.to_string()),
        }
    }
}

/// Write a successful response.
///
/// `data` of `Value::Null` is omitted, matching pi's commands that return no
/// payload.
fn success(
    out: &mut dyn Write,
    id: Option<&Value>,
    command: &str,
    data: Value,
) -> Result<(), AppError> {
    let mut record = Map::new();
    if let Some(id) = id {
        record.insert("id".to_string(), id.clone());
    }
    record.insert("type".to_string(), json!("response"));
    record.insert("command".to_string(), json!(command));
    record.insert("success".to_string(), json!(true));
    if !data.is_null() {
        record.insert("data".to_string(), data);
    }
    jsonl::write_record(out, &Value::Object(record))
}

/// Write a failed response.
fn failure(
    out: &mut dyn Write,
    id: Option<&Value>,
    command: &str,
    message: impl Into<String>,
) -> Result<(), AppError> {
    let mut record = Map::new();
    if let Some(id) = id {
        record.insert("id".to_string(), id.clone());
    }
    record.insert("type".to_string(), json!("response"));
    record.insert("command".to_string(), json!(command));
    record.insert("success".to_string(), json!(false));
    record.insert("error".to_string(), json!(message.into()));
    jsonl::write_record(out, &Value::Object(record))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Protocol records may only be written through the injected writer.
    ///
    /// A stray stdout print macro would interleave with JSONL and break every
    /// client, so this guard fails the build if one appears in the RPC module.
    #[test]
    fn rpc_module_never_prints_directly() {
        for (name, source) in [
            ("mod.rs", include_str!("mod.rs")),
            ("jsonl.rs", include_str!("jsonl.rs")),
        ] {
            // Assembled at runtime so this test's own source does not trip it.
            for needle in [["print", "ln!"].concat(), ["print", "!"].concat()] {
                assert!(
                    !source.contains(&needle),
                    "rpc/{name} must write protocol records through the injected writer, not {needle}"
                );
            }
        }
    }

    #[test]
    fn commands_require_a_type_and_a_string_id() {
        let command = Command::parse(r#"{"id":"req-1","type":"get_state"}"#).unwrap();
        assert_eq!(command.name, "get_state");
        assert_eq!(command.id, Some(Value::String("req-1".to_string())));

        assert_eq!(
            Command::parse(r#"{"id":1}"#).unwrap_err(),
            "Failed to parse command: missing `type`"
        );
        assert_eq!(
            Command::parse("[]").unwrap_err(),
            "Failed to parse command: expected a JSON object"
        );
        assert!(
            Command::parse("not json")
                .unwrap_err()
                .starts_with("Failed to parse command:")
        );
    }

    #[test]
    fn a_response_without_data_omits_the_field() {
        let mut out = Vec::new();
        success(
            &mut out,
            Some(&json!("req-1")),
            "set_session_name",
            Value::Null,
        )
        .unwrap();
        let record: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            record,
            json!({
                "id": "req-1",
                "type": "response",
                "command": "set_session_name",
                "success": true,
            })
        );
    }

    #[test]
    fn failures_carry_the_command_and_message() {
        let mut out = Vec::new();
        failure(&mut out, None, "parse", "boom").unwrap();
        let record: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            record,
            json!({
                "type": "response",
                "command": "parse",
                "success": false,
                "error": "boom",
            })
        );
    }

    #[test]
    fn unsupported_commands_explain_themselves() {
        for (name, reason) in UNSUPPORTED {
            assert!(
                !reason.is_empty(),
                "unsupported command {name} needs a reason"
            );
        }
    }
}
