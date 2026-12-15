//! RPC mode (spec section 18): a headless JSONL protocol over stdin/stdout.
//!
//! stdin carries one command object per line; stdout carries `response` records
//! and, while a turn runs, agent `event` records. Diagnostics stay on stderr, and
//! this module is the only writer of protocol records.
//!
//! Commands are read by a small task and delivered over a channel so the loop can
//! keep answering `abort`, `follow_up`, and `get_state` while a turn streams.
//! Everything that needs the session is handled while the host is idle, because a
//! running turn owns the session for its whole duration.

mod jsonl;
mod signals;
mod source;
mod turn;
mod writer;

use std::io::Write;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::config::trust::TrustContext;
use crate::error::AppError;
use crate::exit;
use crate::modes::model_ops;
use crate::modes::records::{EventSink, RecordWriter};
use crate::modes::session_ops;
use crate::modes::setup::{self, PreparedBase};
use crate::provider::Provider;
use crate::session;

pub use jsonl::Line;
use signals::Signals;
pub use source::{Incoming, Source};
use writer::SharedWriter;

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
    let provider = crate::provider::HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    let input = Source::from_reader(jsonl::Lines::new(std::io::BufReader::new(std::io::stdin())));
    runtime.block_on(run(cli, &provider, input, std::io::stdout(), diagnostics))
}

/// Serve commands until the command stream ends.
pub async fn run<W>(
    cli: &Cli,
    provider: &dyn Provider,
    mut input: Source,
    out: W,
    diagnostics: &mut Diagnostics,
) -> Result<i32, AppError>
where
    W: Write + Send + 'static,
{
    let base = setup::prepare_base(cli, TrustContext::NON_INTERACTIVE, diagnostics)?;
    let out = Arc::new(SharedWriter::new(Box::new(out)));
    let mut host = Host::new(base, provider, out, Signals::install());
    host.serve(&mut input).await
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

    /// Reject `prompt.images`: picro has no image support.
    fn reject_images(&self) -> Result<(), String> {
        match self.body.get("images") {
            Some(Value::Array(images)) if !images.is_empty() => {
                Err("picro does not support image input".to_string())
            }
            _ => Ok(()),
        }
    }
}

/// The state the host tracks across commands.
struct HostState {
    streaming: bool,
    compacting: bool,
    auto_compaction: bool,
    follow_up_mode: String,
    pending_follow_ups: Vec<String>,
    /// `get_state` value captured when a turn starts, so clients can still read
    /// the state while the turn owns the session.
    snapshot: Option<Value>,
    /// Cancels the retry backoff of the running turn.
    retry_cancel: Option<CancellationToken>,
    /// Set while a `bash` command runs.
    bash_cancel: Option<CancellationToken>,
}

/// The command loop.
struct Host<'a> {
    base: PreparedBase,
    provider: &'a dyn Provider,
    out: Arc<SharedWriter>,
    state: HostState,
    signals: Option<Arc<Signals>>,
}

impl<'a> Host<'a> {
    fn new(
        base: PreparedBase,
        provider: &'a dyn Provider,
        out: Arc<SharedWriter>,
        signals: Option<Arc<Signals>>,
    ) -> Self {
        let auto_compaction = base.settings.compaction.enabled;
        Self {
            base,
            provider,
            out,
            signals,
            state: HostState {
                streaming: false,
                compacting: false,
                auto_compaction,
                follow_up_mode: "one-at-a-time".to_string(),
                pending_follow_ups: Vec::new(),
                snapshot: None,
                retry_cancel: None,
                bash_cancel: None,
            },
        }
    }

    async fn serve(&mut self, input: &mut Source) -> Result<i32, AppError> {
        loop {
            if let Some(signals) = &self.signals {
                if signals.shutting_down() {
                    return Ok(signals.exit_code());
                }
            }
            let item = match &self.signals {
                Some(signals) => tokio::select! {
                    item = input.next() => item,
                    () = signals.stopped() => return Ok(signals.exit_code()),
                },
                None => input.next().await,
            };
            match item {
                Incoming::Line(line) => {
                    if self.dispatch(line, input).await? {
                        break;
                    }
                    // Follow-ups queued during a turn run only once the host is
                    // idle again, like pi's settled-run continuation.
                    if !self.state.streaming
                        && !self.state.pending_follow_ups.is_empty()
                        && self.run_follow_ups(input).await?
                    {
                        break;
                    }
                    self.maybe_compact().await?;
                }
                Incoming::End => break,
                Incoming::Error(message) => {
                    failure(&*self.out, None, "parse", message)?;
                    break;
                }
            }
        }
        Ok(exit::OK)
    }

    /// Handle one line while idle; returns true when the input ended mid-turn.
    async fn dispatch(&mut self, line: Line, input: &mut Source) -> Result<bool, AppError> {
        let command = match line {
            Line::Record(text) if text.trim().is_empty() => return Ok(false),
            Line::Record(text) => match Command::parse(&text) {
                Ok(command) => command,
                Err(message) => {
                    failure(&*self.out, None, "parse", message)?;
                    return Ok(false);
                }
            },
            Line::TooLong => {
                failure(
                    &*self.out,
                    None,
                    "parse",
                    format!(
                        "Failed to parse command: the line exceeds {} bytes",
                        jsonl::MAX_RECORD_BYTES
                    ),
                )?;
                return Ok(false);
            }
            Line::InvalidUtf8 => {
                failure(
                    &*self.out,
                    None,
                    "parse",
                    "Failed to parse command: the line is not valid UTF-8",
                )?;
                return Ok(false);
            }
        };

        match command.name.clone().as_str() {
            "prompt" => self.prompt(command, input).await,
            "bash" => self.bash(command, input).await,
            "follow_up" => {
                let message = match command.string("message") {
                    Ok(message) => message.to_string(),
                    Err(message) => {
                        self.respond_failure(command.id, "follow_up", message)?;
                        return Ok(false);
                    }
                };
                self.state.pending_follow_ups.push(message);
                self.emit_queue();
                success(&*self.out, command.id.as_ref(), "follow_up", Value::Null)?;
                Ok(false)
            }
            other => {
                self.idle_command(&command, other).await?;
                Ok(false)
            }
        }
    }

    /// Handle `prompt`, including any follow-ups it queues.
    async fn prompt(&mut self, command: Command, input: &mut Source) -> Result<bool, AppError> {
        let message = match command.string("message") {
            Ok(message) => message.to_string(),
            Err(message) => {
                self.respond_failure(command.id, "prompt", message)?;
                return Ok(false);
            }
        };
        if let Err(message) = command.reject_images() {
            self.respond_failure(command.id, "prompt", message)?;
            return Ok(false);
        }
        success(&*self.out, command.id.as_ref(), "prompt", Value::Null)?;
        self.run_turn(message, input).await
    }

    /// Queue and run any follow-up messages that arrived during the last turn.
    async fn run_follow_ups(&mut self, input: &mut Source) -> Result<bool, AppError> {
        if self.state.pending_follow_ups.is_empty() {
            return Ok(false);
        }
        let mut closed = false;
        while let Some(next) = self.pop_follow_up() {
            closed = self.run_turn(next, input).await?;
            if closed {
                break;
            }
        }
        Ok(closed)
    }

    fn pop_follow_up(&mut self) -> Option<String> {
        if self.state.pending_follow_ups.is_empty() {
            return None;
        }
        let next = self.state.pending_follow_ups.remove(0);
        self.emit_queue();
        Some(next)
    }

    /// Run one turn while still accepting the streaming commands.
    async fn run_turn(&mut self, message: String, input: &mut Source) -> Result<bool, AppError> {
        self.state.streaming = true;
        self.state.snapshot = Some(self.state_value());
        let cancel = CancellationToken::new();
        self.state.retry_cancel = Some(cancel.clone());
        if let Some(signals) = &self.signals {
            signals.watch(&cancel);
        }

        // Disjoint borrows: the turn owns the session, the streaming branch owns
        // the queue state.
        let aborted = {
            let Host {
                base,
                provider,
                out,
                state,
                ..
            } = self;
            let PreparedBase {
                request,
                session,
                tools,
                context,
                system_prompt,
                ..
            } = base;
            let mut future = Box::pin(turn::run_turn(
                request,
                session,
                system_prompt,
                *provider,
                tools,
                context,
                &**out,
                &message,
                cancel.clone(),
            ));

            let mut closed = false;
            let outcome = loop {
                tokio::select! {
                    result = &mut future => break result,
                    item = input.next(), if !closed => {
                        match item {
                            Incoming::Line(line) => {
                                handle_streaming(line, state, out, &cancel)?;
                            }
                            Incoming::End => {
                                closed = true;
                                cancel.cancel();
                            }
                            Incoming::Error(message) => {
                                failure(&**out, None, "parse", message)?;
                                closed = true;
                                cancel.cancel();
                            }
                        }
                    }
                }
            };

            let aborted = matches!(outcome?, turn::TurnOutcome::Aborted);
            state.streaming = false;
            state.retry_cancel = None;
            drop(future);
            state.snapshot = None;
            Self::turn_closed(closed, aborted)
        };

        if let Some(signals) = &self.signals {
            signals.release();
        }
        if self.state.pending_follow_ups.is_empty() {
            let settled =
                crate::modes::records::EventSink::new(&*self.out, &self.base.request, Vec::new());
            settled.agent_settled(aborted.1);
        }
        Ok(aborted.0)
    }

    /// Pack the two facts a finished turn reports.
    fn turn_closed(closed: bool, aborted: bool) -> (bool, bool) {
        (closed, aborted)
    }

    /// `bash`: run a shell command, stream one update, and record the result.
    ///
    /// The command runs outside the agent turn, like `!command` in the UI: it
    /// has no `PI_*` injection and keeps the untruncated output. Its output
    /// reaches the model on the next `prompt`, exactly like pi's
    /// `BashExecutionMessage`.
    async fn bash(&mut self, command: Command, input: &mut Source) -> Result<bool, AppError> {
        let text = match command.string("command") {
            Ok(text) => text.to_string(),
            Err(message) => {
                self.respond_failure(command.id.clone(), "bash", message)?;
                return Ok(false);
            }
        };
        let into_context = !command
            .body
            .get("excludeFromContext")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let cancel = CancellationToken::new();
        self.state.bash_cancel = Some(cancel.clone());
        if let Some(signals) = &self.signals {
            signals.watch(&cancel);
        }
        let cwd = self.base.context.cwd.clone();
        let shell = self.base.context.shell.clone();
        let mut future = Box::pin(crate::shell::execute(&cwd, &shell, &text, cancel.clone()));

        let mut closed = false;
        let outcome = loop {
            tokio::select! {
                result = &mut future => break result,
                item = input.next(), if !closed => {
                    match item {
                        Incoming::Line(line) => {
                            if handle_during_bash(line, &self.out)? {
                                cancel.cancel();
                            }
                        }
                        Incoming::End => {
                            closed = true;
                            cancel.cancel();
                        }
                        Incoming::Error(message) => {
                            failure(&*self.out, None, "parse", message)?;
                            closed = true;
                            cancel.cancel();
                        }
                    }
                }
            }
        };
        self.state.bash_cancel = None;
        if let Some(signals) = &self.signals {
            signals.release();
        }

        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(err) => {
                self.respond_failure(command.id, "bash", err.to_string())?;
                return Ok(closed);
            }
        };

        self.out.record(&json!({
            "type": "bash_execution_update",
            "id": command.id,
            "delta": outcome.output,
        }))?;

        if into_context && !outcome.output.is_empty() {
            let message = crate::shell::context_message(&text, &outcome);
            match self.base.session.append_user(&message) {
                Ok(_) => {
                    self.base
                        .request
                        .messages
                        .push(crate::provider::Message::User { content: message });
                }
                Err(err) => {
                    self.respond_failure(command.id, "bash", err.to_string())?;
                    return Ok(closed);
                }
            }
        }

        success(
            &*self.out,
            command.id.as_ref(),
            "bash",
            json!({
                "output": outcome.output,
                "exitCode": outcome.exit_code,
                "cancelled": outcome.cancelled,
                "truncated": false,
            }),
        )?;
        Ok(closed)
    }

    /// Handle a command that only runs while idle.
    async fn idle_command(&mut self, command: &Command, name: &str) -> Result<(), AppError> {
        match name {
            "get_state" => success(
                &*self.out,
                command.id.as_ref(),
                "get_state",
                self.state_value(),
            ),
            "get_messages" => success(
                &*self.out,
                command.id.as_ref(),
                "get_messages",
                self.messages(),
            ),
            "get_last_assistant_text" => success(
                &*self.out,
                command.id.as_ref(),
                "get_last_assistant_text",
                json!({ "text": self.last_assistant_text() }),
            ),
            "get_commands" => success(
                &*self.out,
                command.id.as_ref(),
                "get_commands",
                json!({ "commands": self.commands() }),
            ),
            "set_session_name" => match command.string("name") {
                Ok(name) => self.set_session_name(name, command.id.as_ref()),
                Err(message) => {
                    self.respond_failure(command.id.clone(), "set_session_name", message)
                }
            },
            "get_available_models" => success(
                &*self.out,
                command.id.as_ref(),
                "get_available_models",
                json!({
                    "models": self
                        .base
                        .models
                        .iter()
                        .map(crate::model::to_json)
                        .collect::<Vec<_>>(),
                }),
            ),
            "set_model" => match self.set_model(command.id.as_ref(), &command.body) {
                Ok(()) => Ok(()),
                Err(message) => self.respond_failure(command.id.clone(), "set_model", message),
            },
            "cycle_model" => {
                let data = self.cycle_model();
                success(&*self.out, command.id.as_ref(), "cycle_model", data)
            }
            "get_available_thinking_levels" => success(
                &*self.out,
                command.id.as_ref(),
                "get_available_thinking_levels",
                json!({
                    "levels": model_ops::available_thinking_levels(&self.base)
                        .into_iter()
                        .map(|level| level.as_str())
                        .collect::<Vec<_>>(),
                    "current": self.base.request.thinking.as_str(),
                }),
            ),
            "set_thinking_level" => match command.string("level") {
                Ok(level) => match model_ops::set_thinking_named(&mut self.base, level) {
                    Ok(thinking) => success(
                        &*self.out,
                        command.id.as_ref(),
                        "set_thinking_level",
                        json!({
                            "level": thinking.resolved.as_str(),
                            "requested": thinking.requested.as_str(),
                        }),
                    ),
                    Err(message) => {
                        self.respond_failure(command.id.clone(), "set_thinking_level", message)
                    }
                },
                Err(message) => {
                    self.respond_failure(command.id.clone(), "set_thinking_level", message)
                }
            },
            "new_session" => match session_ops::new_session(&mut self.base) {
                Ok(opened) => {
                    self.emit_session_header();
                    success(
                        &*self.out,
                        command.id.as_ref(),
                        "new_session",
                        json!({ "cancelled": false, "sessionId": opened.id }),
                    )
                }
                Err(message) => self.respond_failure(command.id.clone(), "new_session", message),
            },
            "switch_session" => match command.string("sessionPath") {
                Ok(reference) => match session_ops::resolve_session_path(&self.base, reference) {
                    Ok(path) => match session_ops::switch_session(&mut self.base, &path) {
                        Ok(opened) => {
                            self.emit_session_header();
                            self.emit_history();
                            success(
                                &*self.out,
                                command.id.as_ref(),
                                "switch_session",
                                json!({ "cancelled": false, "sessionId": opened.id }),
                            )
                        }
                        Err(message) => {
                            self.respond_failure(command.id.clone(), "switch_session", message)
                        }
                    },
                    Err(message) => {
                        self.respond_failure(command.id.clone(), "switch_session", message)
                    }
                },
                Err(message) => self.respond_failure(command.id.clone(), "switch_session", message),
            },
            "get_session_stats" => success(
                &*self.out,
                command.id.as_ref(),
                "get_session_stats",
                session_ops::stats(&self.base),
            ),
            "set_auto_compaction" => match bool_field(&command.body, "enabled") {
                Ok(enabled) => {
                    self.state.auto_compaction = enabled;
                    self.base.settings.compaction.enabled = enabled;
                    success(
                        &*self.out,
                        command.id.as_ref(),
                        "set_auto_compaction",
                        Value::Null,
                    )
                }
                Err(message) => {
                    self.respond_failure(command.id.clone(), "set_auto_compaction", message)
                }
            },
            "set_follow_up_mode" => match command.string("mode") {
                Ok(mode @ ("one-at-a-time" | "all")) => {
                    self.state.follow_up_mode = mode.to_string();
                    success(
                        &*self.out,
                        command.id.as_ref(),
                        "set_follow_up_mode",
                        Value::Null,
                    )
                }
                Ok(other) => self.respond_failure(
                    command.id.clone(),
                    "set_follow_up_mode",
                    format!("unknown follow-up mode '{other}'; use one-at-a-time or all"),
                ),
                Err(message) => {
                    self.respond_failure(command.id.clone(), "set_follow_up_mode", message)
                }
            },
            "abort_retry" => {
                if let Some(token) = self.state.retry_cancel.take() {
                    token.cancel();
                }
                success(&*self.out, command.id.as_ref(), "abort_retry", Value::Null)
            }
            "compact" => {
                let instructions = command
                    .body
                    .get("customInstructions")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                self.compact(command.id.clone(), "manual", instructions.as_deref())
                    .await
            }
            "set_auto_retry" => match bool_field(&command.body, "enabled") {
                Ok(enabled) => {
                    self.base.request.retry.enabled = enabled;
                    success(
                        &*self.out,
                        command.id.as_ref(),
                        "set_auto_retry",
                        Value::Null,
                    )
                }
                Err(message) => self.respond_failure(command.id.clone(), "set_auto_retry", message),
            },
            "cycle_thinking_level" => match model_ops::cycle_thinking(&mut self.base) {
                Ok(thinking) => success(
                    &*self.out,
                    command.id.as_ref(),
                    "cycle_thinking_level",
                    json!({
                        "level": thinking.resolved.as_str(),
                        "requested": thinking.requested.as_str(),
                    }),
                ),
                Err(message) => {
                    self.respond_failure(command.id.clone(), "cycle_thinking_level", message)
                }
            },
            other => match UNSUPPORTED.iter().find(|(name, _)| *name == other) {
                Some((name, reason)) => self.respond_failure(command.id.clone(), name, *reason),
                None => self.respond_failure(
                    command.id.clone(),
                    other,
                    format!("Unknown command: {other}"),
                ),
            },
        }
    }

    /// Emit the session header record after the session changed.
    fn emit_session_header(&self) {
        let sink = EventSink::new(&*self.out, &self.base.request, Vec::new());
        sink.emit_session(self.base.session.header());
    }

    /// Emit the restored conversation for `switch_session`.
    ///
    /// Clients rebuild their transcript from these records instead of calling
    /// `get_messages`, matching how a resumed session is announced.
    fn emit_history(&self) {
        let sink = EventSink::new(&*self.out, &self.base.request, Vec::new());
        for entry in self.base.session.entries() {
            let Some(message) = entry.message() else {
                continue;
            };
            if matches!(message, session::SessionMessage::System { .. }) {
                continue;
            }
            let Ok(value) = serde_json::to_value(&message) else {
                continue;
            };
            sink.emit(json!({ "type": "message_start", "message": value }));
            sink.emit(json!({ "type": "message_end", "message": value }));
        }
    }

    /// `set_model`: switch by `provider`/`modelId`, or by a pattern.
    fn set_model(&mut self, id: Option<&Value>, body: &Map<String, Value>) -> Result<(), String> {
        let pattern = match (body.get("provider"), body.get("modelId")) {
            (Some(Value::String(provider)), Some(Value::String(model))) => {
                format!("{provider}/{model}")
            }
            (None, Some(Value::String(model))) => model.clone(),
            (Some(_), _) | (_, Some(_)) => {
                return Err("`provider` and `modelId` must be strings".to_string());
            }
            (None, None) => match body.get("model") {
                Some(Value::String(pattern)) => pattern.clone(),
                Some(_) => return Err("`model` must be a string".to_string()),
                None => return Err("`provider` and `modelId` are required".to_string()),
            },
        };
        let _ = id;
        let switched = model_ops::switch_model(&mut self.base, &pattern)?;
        success(
            &*self.out,
            id,
            "set_model",
            crate::model::to_json(&switched.model),
        )
        .map_err(|err| err.to_string())
    }

    /// `cycle_model`: advance to the next available model.
    fn cycle_model(&mut self) -> Value {
        let current = self.base.request.model.qualified_id();
        let index = self
            .base
            .models
            .iter()
            .position(|model| model.qualified_id() == current);
        let next = match (index, self.base.models.len()) {
            (Some(index), len) if len > 0 => self.base.models[(index + 1) % len].clone(),
            (None, len) if len > 0 => self.base.models[0].clone(),
            _ => {
                return json!({
                    "success": false,
                    "error": "no models available",
                });
            }
        };
        match model_ops::switch_model(&mut self.base, &next.qualified_id()) {
            Ok(switched) => crate::model::to_json(&switched.model),
            Err(message) => json!({ "success": false, "error": message }),
        }
    }

    /// Compact automatically once a settled run pushes past the threshold.
    async fn maybe_compact(&mut self) -> Result<(), AppError> {
        if !self.state.auto_compaction || self.state.streaming {
            return Ok(());
        }
        let context_window = self.base.request.model.context_window;
        let tokens = session::compaction::estimate_context_tokens(&self.base.request.messages);
        if !session::compaction::should_compact(
            tokens,
            context_window,
            &self.base.settings.compaction,
        ) {
            return Ok(());
        }
        self.compact(None, "threshold", None).await?;
        Ok(())
    }

    /// Run a manual or automatic compaction and emit the `compaction_*` events.
    ///
    /// The plan is prepared before the summary request, so a failure or an abort
    /// never writes an entry.
    async fn compact(
        &mut self,
        id: Option<Value>,
        reason: &str,
        instructions: Option<&str>,
    ) -> Result<(), AppError> {
        let tokens_before =
            session::compaction::estimate_context_tokens(&self.base.request.messages);
        let Some(plan) = session::compaction::prepare_with_tokens(
            &self.base.session,
            &self.base.settings.compaction,
            tokens_before,
        ) else {
            // Automatic compaction can lose the race with the threshold check;
            // only a client request gets a response.
            return match id {
                Some(_) => self.respond_failure(id, "compact", "nothing to compact"),
                None => Ok(()),
            };
        };

        let sink = EventSink::new(&*self.out, &self.base.request, Vec::new());
        sink.emit(json!({ "type": "compaction_start", "reason": reason }));

        let summary =
            session::compaction::summarize(self.provider, &self.base.request, &plan, instructions)
                .await;
        let summary = match summary {
            Ok(summary) => summary,
            Err(err) => {
                sink.emit(json!({
                    "type": "compaction_end",
                    "reason": reason,
                    "result": Value::Null,
                    "aborted": false,
                    "willRetry": false,
                    "errorMessage": err.to_string(),
                }));
                return self.respond_failure(id, "compact", err.to_string());
            }
        };

        let result = match session::compaction::apply(
            &mut self.base.session,
            plan,
            summary,
            &self.base.system_prompt,
        ) {
            Ok(result) => result,
            Err(err) => {
                sink.emit(json!({
                    "type": "compaction_end",
                    "reason": reason,
                    "result": Value::Null,
                    "aborted": false,
                    "willRetry": false,
                    "errorMessage": err.to_string(),
                }));
                return self.respond_failure(id, "compact", err.to_string());
            }
        };

        self.base.session.refresh_projection();
        self.base.request.messages = setup::conversation_messages(
            &self.base.system_prompt,
            self.base.session.history().to_vec(),
        );

        sink.emit(json!({
            "type": "compaction_end",
            "reason": reason,
            "result": {
                "summary": result.summary,
                "firstKeptEntryId": result.first_kept_entry_id,
                "tokensBefore": result.tokens_before,
                "estimatedTokensAfter": result.tokens_after,
                "usage": result.usage,
            },
            "aborted": false,
            "willRetry": false,
        }));

        success(
            &*self.out,
            id.as_ref(),
            "compact",
            json!({
                "summary": result.summary,
                "firstKeptEntryId": result.first_kept_entry_id,
                "tokensBefore": result.tokens_before,
                "estimatedTokensAfter": result.tokens_after,
                "usage": result.usage,
            }),
        )
    }

    fn respond_failure(
        &self,
        id: Option<Value>,
        command: &str,
        message: impl Into<String>,
    ) -> Result<(), AppError> {
        failure(&*self.out, id.as_ref(), command, message)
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

    fn set_session_name(&mut self, name: &str, id: Option<&Value>) -> Result<(), AppError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return failure(
                &*self.out,
                id,
                "set_session_name",
                "session name cannot be empty",
            );
        }
        match self.base.session.append_session_info(trimmed) {
            Ok(_) => success(&*self.out, id, "set_session_name", Value::Null),
            Err(err) => failure(&*self.out, id, "set_session_name", err.to_string()),
        }
    }

    fn emit_queue(&self) {
        let _ = emit_queue(&self.state, &self.out);
    }
}

/// Answer a command that arrives while `bash` runs.
///
/// Only `abort_bash` does anything; the token it carries stops the process
/// group. Every other command is refused so the client knows the host is busy.
fn handle_during_bash(line: Line, out: &SharedWriter) -> Result<bool, AppError> {
    let Line::Record(text) = line else {
        failure(out, None, "parse", "Failed to parse command: bad record")?;
        return Ok(false);
    };
    if text.trim().is_empty() {
        return Ok(false);
    }
    let command = match Command::parse(&text) {
        Ok(command) => command,
        Err(message) => {
            failure(out, None, "parse", message)?;
            return Ok(false);
        }
    };
    match command.name.as_str() {
        "abort_bash" => {
            success(out, command.id.as_ref(), "abort_bash", Value::Null)?;
            Ok(true)
        }
        other if UNSUPPORTED.iter().any(|(name, _)| *name == other) => {
            let (_, reason) = UNSUPPORTED
                .iter()
                .find(|(name, _)| *name == other)
                .expect("checked above");
            failure(out, command.id.as_ref(), other, *reason)?;
            Ok(false)
        }
        other => {
            failure(
                out,
                command.id.as_ref(),
                other,
                format!("`{other}` cannot run while a bash command is running"),
            )?;
            Ok(false)
        }
    }
}

/// Emit `queue_update` for the pending follow-up queue.
fn emit_queue(state: &HostState, out: &SharedWriter) -> Result<(), AppError> {
    out.record(&json!({
        "type": "queue_update",
        "steering": [],
        "followUp": state.pending_follow_ups,
    }))
}

/// Answer the commands that are allowed while a turn runs.
fn handle_streaming(
    line: Line,
    state: &mut HostState,
    out: &SharedWriter,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let Line::Record(text) = line else {
        return failure(out, None, "parse", "Failed to parse command: bad record");
    };
    if text.trim().is_empty() {
        return Ok(());
    }
    let command = match Command::parse(&text) {
        Ok(command) => command,
        Err(message) => return failure(out, None, "parse", message),
    };

    match command.name.as_str() {
        "abort" => {
            cancel.cancel();
            success(out, command.id.as_ref(), "abort", Value::Null)
        }
        "prompt" => {
            let behavior = command
                .body
                .get("streamingBehavior")
                .and_then(Value::as_str);
            match behavior {
                Some("followUp") => match command.string("message") {
                    Ok(message) => {
                        state.pending_follow_ups.push(message.to_string());
                        emit_queue(state, out)?;
                        success(out, command.id.as_ref(), "prompt", Value::Null)
                    }
                    Err(message) => failure(out, command.id.as_ref(), "prompt", message),
                },
                Some("steer") => failure(
                    out,
                    command.id.as_ref(),
                    "prompt",
                    "picro does not support in-turn steering; use streamingBehavior \"followUp\"",
                ),
                _ => failure(
                    out,
                    command.id.as_ref(),
                    "prompt",
                    "the agent is running; pass streamingBehavior to queue the message",
                ),
            }
        }
        "follow_up" => match command.string("message") {
            Ok(message) => {
                state.pending_follow_ups.push(message.to_string());
                emit_queue(state, out)?;
                success(out, command.id.as_ref(), "follow_up", Value::Null)
            }
            Err(message) => failure(out, command.id.as_ref(), "follow_up", message),
        },
        "get_state" => match &state.snapshot {
            Some(snapshot) => success(out, command.id.as_ref(), "get_state", snapshot.clone()),
            None => failure(
                out,
                command.id.as_ref(),
                "get_state",
                "the agent is running; retry get_state after agent_settled",
            ),
        },
        "abort_bash" => match &state.bash_cancel {
            Some(token) => {
                token.cancel();
                success(out, command.id.as_ref(), "abort_bash", Value::Null)
            }
            None => failure(
                out,
                command.id.as_ref(),
                "abort_bash",
                "no bash command is running",
            ),
        },
        other if UNSUPPORTED.iter().any(|(name, _)| *name == other) => {
            let (_, reason) = UNSUPPORTED
                .iter()
                .find(|(name, _)| *name == other)
                .expect("checked above");
            failure(out, command.id.as_ref(), other, *reason)
        }
        other => failure(
            out,
            command.id.as_ref(),
            other,
            format!("`{other}` cannot run while the agent is running"),
        ),
    }
}

/// Read a required boolean field.
fn bool_field(body: &Map<String, Value>, field: &str) -> Result<bool, String> {
    match body.get(field) {
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("`{field}` must be a boolean")),
        None => Err(format!("`{field}` is required")),
    }
}

/// Write a successful response.
///
/// `data` of `Value::Null` is omitted, matching pi's commands that return no
/// payload.
fn success(
    out: &dyn crate::modes::records::RecordWriter,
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
    out.record(&Value::Object(record))
}

/// Write a failed response.
fn failure(
    out: &dyn crate::modes::records::RecordWriter,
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
    out.record(&Value::Object(record))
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
            ("turn.rs", include_str!("turn.rs")),
            ("writer.rs", include_str!("writer.rs")),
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
    fn images_are_rejected() {
        let command =
            Command::parse(r#"{"type":"prompt","message":"hi","images":[{"type":"image"}]}"#)
                .unwrap();
        assert_eq!(
            command.reject_images().unwrap_err(),
            "picro does not support image input"
        );
        let command = Command::parse(r#"{"type":"prompt","message":"hi"}"#).unwrap();
        assert!(command.reject_images().is_ok());
    }

    #[test]
    fn a_response_without_data_omits_the_field() {
        let mut out = Vec::new();
        let writer = crate::modes::records::BorrowedWriter::new(&mut out);
        success(
            &writer,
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
        let writer = crate::modes::records::BorrowedWriter::new(&mut out);
        failure(&writer, None, "parse", "boom").unwrap();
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
