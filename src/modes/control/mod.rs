//! Transport-neutral session control (plan section 5.1).
//!
//! RPC mode used to own the command loop, and with it stdin/stdout and JSONL
//! framing. The semantics every transport needs live here instead: command
//! dispatch, the streaming restrictions, the follow-up queue, turns, `bash`,
//! and compaction. A transport supplies three seams:
//!
//! - [`CommandSource`]: already-decoded [`Input`]s, instead of raw lines;
//! - [`Output`]: events and command [`Response`]s, instead of one JSONL stream;
//! - optionally [`Interrupts`]: process- or server-level shutdown, instead of
//!   installing its own signal handlers.
//!
//! RPC mode is a thin JSONL adapter over this module; the HTTP session actor
//! uses the same seams.

mod turn;

use std::future::Future;
use std::pin::Pin;

use serde_json::{Map, Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_util::sync::CancellationToken;

use crate::error::AppError;
use crate::exit;
use crate::modes::model_ops;
use crate::modes::records::{EventSink, RecordWriter};
use crate::modes::session_ops;
use crate::modes::setup::{self, PreparedBase};
use crate::provider::Provider;
use crate::session;

/// Commands pi implements but picro cannot serve, with the reason reported back.
///
/// The list is part of the protocol contract: a client gets `success: false` and
/// an explanation instead of an `Unknown command` error.
pub const UNSUPPORTED: &[(&str, &str)] = &[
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

/// One decoded command record.
///
/// A transport decodes its own framing; the control layer only sees the command
/// object itself.
#[derive(Debug)]
pub struct Command {
    id: Option<Value>,
    name: String,
    body: Map<String, Value>,
}

impl Command {
    /// Parse one command object, reporting the protocol error text on failure.
    pub fn parse(text: &str) -> Result<Self, String> {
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

    pub fn id(&self) -> Option<&Value> {
        self.id.as_ref()
    }

    pub fn name(&self) -> &str {
        &self.name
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

/// One item the control layer reads from its transport.
pub enum Input {
    /// A command ready to dispatch.
    Command(Command),
    /// One record could not be decoded; the stream stays open.
    Invalid(String),
    /// The transport's stream failed; no further input can arrive.
    Failed(String),
    /// The command stream ended.
    End,
}

/// The async command stream a transport feeds the control layer.
///
/// `rpc` implements this over JSONL on stdin; an HTTP adapter can implement it
/// over an `mpsc` channel, as [`Commands`] already does.
pub trait CommandSource {
    /// The next item, or [`Input::End`] when the stream is closed.
    fn next(&mut self) -> impl Future<Output = Input> + Send;
}

/// A [`CommandSource`] backed by an `mpsc` channel.
pub struct Commands {
    rx: UnboundedReceiver<Input>,
}

impl Commands {
    /// A source plus the handle a transport uses to deliver commands.
    pub fn channel() -> (UnboundedSender<Input>, Self) {
        let (tx, rx) = unbounded_channel();
        (tx, Self { rx })
    }
}

impl CommandSource for Commands {
    async fn next(&mut self) -> Input {
        self.rx.recv().await.unwrap_or(Input::End)
    }
}

/// A command response, in the shape both transports deliver.
///
/// RPC mode serializes it as a `response` record; an HTTP handler can return it
/// as the JSON body of the request.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub id: Option<Value>,
    pub command: String,
    /// `Ok(data)` for success, `Err(message)` for a rejected command.
    pub result: Result<Value, String>,
}

impl Response {
    pub fn success(id: Option<Value>, command: impl Into<String>, data: Value) -> Self {
        Self {
            id,
            command: command.into(),
            result: Ok(data),
        }
    }

    pub fn failure(
        id: Option<Value>,
        command: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            id,
            command: command.into(),
            result: Err(message.into()),
        }
    }

    /// The `response` record RPC mode writes, in pi's field shape.
    ///
    /// A `Null` data payload is omitted, matching pi's commands that return no
    /// payload.
    pub fn to_record(&self) -> Value {
        let mut record = Map::new();
        if let Some(id) = &self.id {
            record.insert("id".to_string(), id.clone());
        }
        record.insert("type".to_string(), json!("response"));
        record.insert("command".to_string(), json!(self.command));
        match &self.result {
            Ok(data) => {
                record.insert("success".to_string(), json!(true));
                if !data.is_null() {
                    record.insert("data".to_string(), data.clone());
                }
            }
            Err(message) => {
                record.insert("success".to_string(), json!(false));
                record.insert("error".to_string(), json!(message));
            }
        }
        Value::Object(record)
    }
}

/// Where the control layer sends records and responses.
///
/// RPC mode writes both to stdout as JSONL; an HTTP session actor will forward
/// events to subscribers and resolve the request that produced a response.
pub trait Output: Send + Sync {
    /// Write one event record (agent events, session headers, history).
    fn event(&self, value: &Value) -> Result<(), AppError>;

    /// Deliver one command response.
    fn respond(&self, response: &Response) -> Result<(), AppError>;
}

/// Adapts [`Output`] to the event sink's [`RecordWriter`] seam.
struct Events<'a>(&'a dyn Output);

impl RecordWriter for Events<'_> {
    fn record(&self, value: &Value) -> Result<(), AppError> {
        self.0.event(value)
    }
}

/// Transport-level shutdown, so the control layer does not install signals.
pub trait Interrupts {
    /// The exit code a terminating interrupt asked for, if one arrived.
    fn shutdown_code(&self) -> Option<i32>;

    /// Resolve once a terminating interrupt arrives.
    fn stopped(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    /// Register the token a signal should cancel.
    fn watch(&self, token: &CancellationToken);

    /// Stop watching the current token.
    fn release(&self);
}

/// The state the control layer tracks across commands.
struct State {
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
    /// The prompt templates and skills as `get_commands` reports them.
    ///
    /// Captured once when the session is prepared: they are a property of the
    /// folder and settings, not of a turn, and a page asks for them while a turn
    /// is running too (the composer's `/` menu). Without this the running turn
    /// had only `state` to answer from and refused the request, which the
    /// browser reports as a failed HTTP call even though the page recovered.
    commands: Vec<Value>,
}

/// Prompt templates and skills of one prepared session, in pi's `get_commands`
/// shape.
///
/// A free function so the list can be captured when the session is prepared: it
/// does not change during a turn, and a running session answers `get_commands`
/// from that capture (see [`State::commands`]).
fn commands_of(base: &PreparedBase) -> Vec<Value> {
    let mut commands = Vec::new();
    for template in &base.prompt_templates {
        commands.push(json!({
            "name": template.name,
            "description": template.description,
            "source": "prompt",
            "path": template.path.display().to_string(),
        }));
    }
    for skill in &base.skills {
        commands.push(json!({
            "name": format!("skill:{}", skill.name),
            "description": skill.description,
            "source": "skill",
            "path": skill.location.display().to_string(),
        }));
    }
    commands
}

/// The transport-neutral command loop.
pub struct Control<'a> {
    base: PreparedBase,
    provider: &'a dyn Provider,
    out: &'a dyn Output,
    interrupts: Option<&'a dyn Interrupts>,
    state: State,
}

impl<'a> Control<'a> {
    pub fn new(
        base: PreparedBase,
        provider: &'a dyn Provider,
        out: &'a dyn Output,
        interrupts: Option<&'a dyn Interrupts>,
    ) -> Self {
        let auto_compaction = base.settings.compaction.enabled;
        let commands = commands_of(&base);
        Self {
            base,
            provider,
            out,
            interrupts,
            state: State {
                streaming: false,
                compacting: false,
                auto_compaction,
                follow_up_mode: "one-at-a-time".to_string(),
                pending_follow_ups: Vec::new(),
                snapshot: None,
                retry_cancel: None,
                bash_cancel: None,
                commands,
            },
        }
    }

    /// Serve commands until the stream ends or an interrupt ends the process.
    pub async fn serve<S: CommandSource>(&mut self, input: &mut S) -> Result<i32, AppError> {
        loop {
            if let Some(code) = self.interrupts.and_then(|signals| signals.shutdown_code()) {
                return Ok(code);
            }
            let interrupts = self.interrupts;
            let item = match interrupts {
                Some(interrupts) => tokio::select! {
                    item = input.next() => item,
                    () = interrupts.stopped() => {
                        return Ok(interrupts.shutdown_code().unwrap_or(exit::OK));
                    }
                },
                None => input.next().await,
            };
            match item {
                Input::Command(command) => {
                    if self.dispatch(command, input).await? {
                        break;
                    }
                    // Follow-ups queued during a turn run only once the layer is
                    // idle again, like pi's settled-run continuation.
                    if !self.state.streaming
                        && !self.state.pending_follow_ups.is_empty()
                        && self.run_follow_ups(input).await?
                    {
                        break;
                    }
                    self.maybe_compact().await?;
                }
                Input::Invalid(message) => self.respond_failure(None, "parse", message)?,
                Input::Failed(message) => {
                    self.respond_failure(None, "parse", message)?;
                    break;
                }
                Input::End => break,
            }
        }
        Ok(exit::OK)
    }

    /// Handle one command while idle; returns true when the input ended mid-turn.
    async fn dispatch<S: CommandSource>(
        &mut self,
        command: Command,
        input: &mut S,
    ) -> Result<bool, AppError> {
        let name = command.name.clone();
        match name.as_str() {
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
                success(self.out, command.id.as_ref(), "follow_up", Value::Null)?;
                Ok(false)
            }
            other => {
                self.idle_command(&command, other).await?;
                Ok(false)
            }
        }
    }

    /// Handle `prompt`, including any follow-ups it queues.
    async fn prompt<S: CommandSource>(
        &mut self,
        command: Command,
        input: &mut S,
    ) -> Result<bool, AppError> {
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
        // A prompt that names a skill or a prompt template is the user message
        // that skill or template expands to. The browser composer sends what
        // was typed, the way the TUI does, so the expansion belongs here rather
        // than in each client.
        let message = match self.expand_command(&message) {
            Ok(message) => message,
            Err(message) => {
                self.respond_failure(command.id, "prompt", message)?;
                return Ok(false);
            }
        };
        success(self.out, command.id.as_ref(), "prompt", Value::Null)?;
        self.run_turn(message, input).await
    }

    /// Expand a `/skill:<name>` or `/<template>` message into its text.
    ///
    /// Only those two forms expand: a message that merely starts with a slash
    /// is the user's own text, and an unknown name is not an error here — the
    /// model sees what was typed, as it does in print mode.
    fn expand_command(&self, message: &str) -> Result<String, String> {
        // A multi-line message is never a command (spec section 9.8).
        if message.contains('\n') {
            return Ok(message.to_string());
        }
        let Some(rest) = message.strip_prefix('/') else {
            return Ok(message.to_string());
        };
        let (name, args) = match rest.split_once(char::is_whitespace) {
            Some((name, args)) => (name, args.trim()),
            None => (rest, ""),
        };
        if let Some(skill_name) = name.strip_prefix("skill:") {
            let Some(skill) = self
                .base
                .skills
                .iter()
                .find(|skill| skill.name == skill_name)
            else {
                let available = self
                    .base
                    .skills
                    .iter()
                    .map(|skill| format!("skill:{}", skill.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(format!(
                    "unknown skill '{skill_name}'; available skills: {available}"
                ));
            };
            return crate::prompt::skills::expand(skill, args).map_err(|err| err.to_string());
        }
        Ok(
            crate::prompt::templates::expand(message, &self.base.prompt_templates)
                .unwrap_or_else(|| message.to_string()),
        )
    }

    /// Queue and run any follow-up messages that arrived during the last turn.
    async fn run_follow_ups<S: CommandSource>(&mut self, input: &mut S) -> Result<bool, AppError> {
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
    async fn run_turn<S: CommandSource>(
        &mut self,
        message: String,
        input: &mut S,
    ) -> Result<bool, AppError> {
        self.state.streaming = true;
        self.state.snapshot = Some(self.state_value());
        let cancel = CancellationToken::new();
        self.state.retry_cancel = Some(cancel.clone());
        if let Some(interrupts) = self.interrupts {
            interrupts.watch(&cancel);
        }

        // Disjoint borrows: the turn owns the session, the streaming branch owns
        // the queue state.
        let (closed, aborted) = {
            let Control {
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
            let events = Events(*out);
            let mut future = Box::pin(turn::run_turn(
                request,
                session,
                system_prompt,
                *provider,
                tools,
                context,
                &events,
                &message,
                cancel.clone(),
            ));

            let mut closed = false;
            let outcome = loop {
                tokio::select! {
                    result = &mut future => break result,
                    item = input.next(), if !closed => {
                        match item {
                            Input::Command(command) => {
                                streaming_command(command, state, *out, &cancel)?;
                            }
                            Input::Invalid(message) => {
                                failure(*out, None, "parse", message)?;
                            }
                            Input::Failed(message) => {
                                failure(*out, None, "parse", message)?;
                                closed = true;
                                cancel.cancel();
                            }
                            Input::End => {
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
            (closed, aborted)
        };

        if let Some(interrupts) = self.interrupts {
            interrupts.release();
        }
        if self.state.pending_follow_ups.is_empty() {
            let events = Events(self.out);
            let settled = EventSink::new(&events, &self.base.request, Vec::new());
            settled.agent_settled(aborted);
        }
        Ok(closed)
    }

    /// `bash`: run a shell command, stream one update, and record the result.
    ///
    /// The command runs outside the agent turn, like `!command` in the UI: it
    /// has no `PI_*` injection and keeps the untruncated output. Its output
    /// reaches the model on the next `prompt`, exactly like pi's
    /// `BashExecutionMessage`.
    async fn bash<S: CommandSource>(
        &mut self,
        command: Command,
        input: &mut S,
    ) -> Result<bool, AppError> {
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
        if let Some(interrupts) = self.interrupts {
            interrupts.watch(&cancel);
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
                        Input::Command(command) => {
                            if handle_during_bash(command, &self.state, self.out)? {
                                cancel.cancel();
                            }
                        }
                        Input::Invalid(message) => {
                            failure(self.out, None, "parse", message)?;
                        }
                        Input::Failed(message) => {
                            failure(self.out, None, "parse", message)?;
                            closed = true;
                            cancel.cancel();
                        }
                        Input::End => {
                            closed = true;
                            cancel.cancel();
                        }
                    }
                }
            }
        };
        self.state.bash_cancel = None;
        if let Some(interrupts) = self.interrupts {
            interrupts.release();
        }

        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(err) => {
                self.respond_failure(command.id, "bash", err.to_string())?;
                return Ok(closed);
            }
        };

        // `command` is carried alongside the output so a client can show the
        // whole result, not just its text: pi-web's `bash_output` shape needs
        // both, and this record is where it comes from.
        self.out.event(&json!({
            "type": "bash_execution_update",
            "id": command.id,
            "delta": outcome.output,
            "command": text,
            "exitCode": outcome.exit_code,
            "cancelled": outcome.cancelled,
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
            self.out,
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
            "get_state" => success(self.out, command.id(), "get_state", self.state_value()),
            "get_messages" => success(self.out, command.id(), "get_messages", self.messages()),
            "get_last_assistant_text" => success(
                self.out,
                command.id(),
                "get_last_assistant_text",
                json!({ "text": self.last_assistant_text() }),
            ),
            "get_commands" => success(
                self.out,
                command.id(),
                "get_commands",
                json!({ "commands": self.state.commands }),
            ),
            "set_session_name" => match command.string("name") {
                Ok(name) => self.set_session_name(name, command.id()),
                Err(message) => {
                    self.respond_failure(command.id.clone(), "set_session_name", message)
                }
            },
            "get_available_models" => success(
                self.out,
                command.id(),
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
            "set_model" => match self.set_model(command.id(), &command.body) {
                Ok(()) => Ok(()),
                Err(message) => self.respond_failure(command.id.clone(), "set_model", message),
            },
            "get_tools" => success(
                self.out,
                command.id(),
                "get_tools",
                json!({ "tools": self.base.tools.names() }),
            ),
            "set_tools" => {
                let names = match tool_names(&command.body) {
                    Ok(names) => names,
                    Err(message) => {
                        return self.respond_failure(command.id.clone(), "set_tools", message);
                    }
                };
                match select_tools(&names) {
                    Ok(tools) => {
                        // The request carries the declarations the next turn
                        // sends, so the switch takes effect immediately.
                        self.base.request.tools = tools.declarations();
                        self.base.tools = tools;
                        success(
                            self.out,
                            command.id(),
                            "set_tools",
                            json!({ "tools": self.base.tools.names() }),
                        )
                    }
                    Err(message) => self.respond_failure(command.id.clone(), "set_tools", message),
                }
            }
            "cycle_model" => {
                let data = self.cycle_model();
                success(self.out, command.id(), "cycle_model", data)
            }
            "get_available_thinking_levels" => success(
                self.out,
                command.id(),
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
                        self.out,
                        command.id(),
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
                        self.out,
                        command.id(),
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
                                self.out,
                                command.id(),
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
                self.out,
                command.id(),
                "get_session_stats",
                session_ops::stats(&self.base),
            ),
            "set_auto_compaction" => match bool_field(&command.body, "enabled") {
                Ok(enabled) => {
                    self.state.auto_compaction = enabled;
                    self.base.settings.compaction.enabled = enabled;
                    success(self.out, command.id(), "set_auto_compaction", Value::Null)
                }
                Err(message) => {
                    self.respond_failure(command.id.clone(), "set_auto_compaction", message)
                }
            },
            "set_follow_up_mode" => match command.string("mode") {
                Ok(mode @ ("one-at-a-time" | "all")) => {
                    self.state.follow_up_mode = mode.to_string();
                    success(self.out, command.id(), "set_follow_up_mode", Value::Null)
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
                success(self.out, command.id(), "abort_retry", Value::Null)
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
                    success(self.out, command.id(), "set_auto_retry", Value::Null)
                }
                Err(message) => self.respond_failure(command.id.clone(), "set_auto_retry", message),
            },
            "cycle_thinking_level" => match model_ops::cycle_thinking(&mut self.base) {
                Ok(thinking) => success(
                    self.out,
                    command.id(),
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
        let events = Events(self.out);
        let sink = EventSink::new(&events, &self.base.request, Vec::new());
        sink.emit_session(self.base.session.header());
    }

    /// Emit the restored conversation for `switch_session`.
    ///
    /// Clients rebuild their transcript from these records instead of calling
    /// `get_messages`, matching how a resumed session is announced.
    fn emit_history(&self) {
        let events = Events(self.out);
        let sink = EventSink::new(&events, &self.base.request, Vec::new());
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
        let switched = model_ops::switch_model(&mut self.base, &pattern)?;
        success(
            self.out,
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

        let events = Events(self.out);
        let sink = EventSink::new(&events, &self.base.request, Vec::new());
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
            self.out,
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
        failure(self.out, id.as_ref(), command, message)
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
        if let Some(usage) = self.context_usage() {
            state.insert("contextUsage".to_string(), usage);
        }
        Value::Object(state)
    }

    /// How full the model's context window is, in pi's `contextUsage` shape.
    ///
    /// The token count is the same estimate the status line and the compaction
    /// threshold use, so the gauge a page draws and the point at which picro
    /// compacts cannot disagree. A model without a window has no percentage to
    /// show and answers `None`, which leaves the field out rather than sending
    /// a `null` the page would have to distinguish from "unknown".
    fn context_usage(&self) -> Option<Value> {
        let window = self.base.request.model.context_window;
        if window == 0 {
            return None;
        }
        let tokens = session::compaction::estimate_context_tokens(&self.base.request.messages);
        let percent = (tokens as f64 / window as f64) * 100.0;
        Some(json!({
            "tokens": tokens,
            "contextWindow": window,
            "percent": percent,
        }))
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

    fn set_session_name(&mut self, name: &str, id: Option<&Value>) -> Result<(), AppError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return failure(
                self.out,
                id,
                "set_session_name",
                "session name cannot be empty",
            );
        }
        match self.base.session.append_session_info(trimmed) {
            Ok(_) => success(self.out, id, "set_session_name", Value::Null),
            Err(err) => failure(self.out, id, "set_session_name", err.to_string()),
        }
    }

    fn emit_queue(&self) {
        let _ = emit_queue(&self.state, self.out);
    }
}

/// Answer a command that arrives while `bash` runs.
///
/// `abort_bash` stops the process group, and `get_commands` is answered because
/// the list does not depend on the shell at all. Every other command is refused
/// so the client knows the layer is busy.
fn handle_during_bash(command: Command, state: &State, out: &dyn Output) -> Result<bool, AppError> {
    match command.name() {
        "abort_bash" => {
            success(out, command.id(), "abort_bash", Value::Null)?;
            Ok(true)
        }
        "get_commands" => {
            success(
                out,
                command.id(),
                "get_commands",
                json!({ "commands": state.commands }),
            )?;
            Ok(false)
        }
        other if UNSUPPORTED.iter().any(|(name, _)| *name == other) => {
            let (_, reason) = UNSUPPORTED
                .iter()
                .find(|(name, _)| *name == other)
                .expect("checked above");
            failure(out, command.id(), other, *reason)?;
            Ok(false)
        }
        other => {
            failure(
                out,
                command.id(),
                other,
                format!("`{other}` cannot run while a bash command is running"),
            )?;
            Ok(false)
        }
    }
}

/// Emit `queue_update` for the pending follow-up queue.
fn emit_queue(state: &State, out: &dyn Output) -> Result<(), AppError> {
    out.event(&json!({
        "type": "queue_update",
        "steering": [],
        "followUp": state.pending_follow_ups,
    }))
}

/// Answer the commands that are allowed while a turn runs.
fn streaming_command(
    command: Command,
    state: &mut State,
    out: &dyn Output,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    match command.name() {
        "abort" => {
            cancel.cancel();
            success(out, command.id(), "abort", Value::Null)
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
                        success(out, command.id(), "prompt", Value::Null)
                    }
                    Err(message) => failure(out, command.id(), "prompt", message),
                },
                Some("steer") => failure(
                    out,
                    command.id(),
                    "prompt",
                    "picro does not support in-turn steering; use streamingBehavior \"followUp\"",
                ),
                _ => failure(
                    out,
                    command.id(),
                    "prompt",
                    "the agent is running; pass streamingBehavior to queue the message",
                ),
            }
        }
        "follow_up" => match command.string("message") {
            Ok(message) => {
                state.pending_follow_ups.push(message.to_string());
                emit_queue(state, out)?;
                success(out, command.id(), "follow_up", Value::Null)
            }
            Err(message) => failure(out, command.id(), "follow_up", message),
        },
        "get_state" => match &state.snapshot {
            Some(snapshot) => success(out, command.id(), "get_state", snapshot.clone()),
            None => failure(
                out,
                command.id(),
                "get_state",
                "the agent is running; retry get_state after agent_settled",
            ),
        },
        // The composer's `/` menu asks for these on mount and whenever the shape
        // of the page changes, including while a turn runs. Refusing the request
        // made the browser log a failed HTTP call for an answer the page already
        // knew how to live without; the list is static for the session, so it is
        // answered from the capture instead.
        "get_commands" => success(
            out,
            command.id(),
            "get_commands",
            json!({ "commands": state.commands }),
        ),
        "abort_bash" => match &state.bash_cancel {
            Some(token) => {
                token.cancel();
                success(out, command.id(), "abort_bash", Value::Null)
            }
            None => failure(
                out,
                command.id(),
                "abort_bash",
                "no bash command is running",
            ),
        },
        other if UNSUPPORTED.iter().any(|(name, _)| *name == other) => {
            let (_, reason) = UNSUPPORTED
                .iter()
                .find(|(name, _)| *name == other)
                .expect("checked above");
            failure(out, command.id(), other, *reason)
        }
        other => failure(
            out,
            command.id(),
            other,
            format!("`{other}` cannot run while the agent is running"),
        ),
    }
}

/// The `toolNames` a `set_tools` command asked for.
fn tool_names(body: &Map<String, Value>) -> Result<Vec<String>, String> {
    let value = body
        .get("toolNames")
        .or_else(|| body.get("tools"))
        .ok_or_else(|| "`toolNames` is required".to_string())?;
    let Value::Array(items) = value else {
        return Err("`toolNames` must be an array of strings".to_string());
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| "`toolNames` must be an array of strings".to_string())
        })
        .collect()
}

/// Resolve a tool selection, reporting the reason on failure.
///
/// Shared with the HTTP layer: both transports must refuse the same names and
/// accept the same sets, or a tool switch would differ by client.
pub fn select_tools(names: &[String]) -> Result<crate::tools::ToolSet, String> {
    if names.is_empty() {
        return Err("at least one tool must stay enabled".to_string());
    }
    for name in names {
        if !crate::tools::BUILTIN_NAMES.contains(&name.as_str()) {
            return Err(format!(
                "unknown tool '{name}'; available: {}",
                crate::tools::BUILTIN_NAMES.join(", ")
            ));
        }
    }
    crate::tools::ToolSet::from_selection(&crate::tools::Selection {
        default_tools: Some(names.to_vec()),
        cli_tools: None,
        exclude_tools: None,
        no_tools: false,
        no_builtin_tools: false,
    })
    .map_err(|err| err.to_string())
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
fn success(
    out: &dyn Output,
    id: Option<&Value>,
    command: &str,
    data: Value,
) -> Result<(), AppError> {
    out.respond(&Response::success(id.cloned(), command, data))
}

/// Write a failed response.
fn failure(
    out: &dyn Output,
    id: Option<&Value>,
    command: &str,
    message: impl Into<String>,
) -> Result<(), AppError> {
    out.respond(&Response::failure(id.cloned(), command, message))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tool_selection_narrows_the_set() {
        let set = select_tools(&["read".to_string(), "bash".to_string()]).unwrap();
        let mut names = set.names();
        names.sort();
        assert_eq!(names, vec!["bash", "read"]);
    }

    #[test]
    fn an_unknown_tool_is_refused_and_the_choices_are_named() {
        let error = select_tools(&["read".to_string(), "teleport".to_string()])
            .err()
            .expect("an unknown tool is refused");
        assert!(error.contains("teleport"), "{error}");
        assert!(error.contains("read"), "{error}");
    }

    #[test]
    fn an_empty_tool_selection_is_refused() {
        let error = select_tools(&[])
            .err()
            .expect("an empty selection is refused");
        assert!(error.contains("at least one"), "{error}");
    }

    use super::*;
    use std::sync::Mutex;

    /// Collects records in memory, so tests can read events and responses.
    struct Buffer {
        records: Mutex<Vec<Value>>,
    }

    impl Buffer {
        fn new() -> Self {
            Self {
                records: Mutex::new(Vec::new()),
            }
        }

        fn take(&self) -> Vec<Value> {
            std::mem::take(&mut *self.records.lock().unwrap())
        }
    }

    impl Output for Buffer {
        fn event(&self, value: &Value) -> Result<(), AppError> {
            self.records.lock().unwrap().push(value.clone());
            Ok(())
        }

        fn respond(&self, response: &Response) -> Result<(), AppError> {
            self.records.lock().unwrap().push(response.to_record());
            Ok(())
        }
    }

    #[test]
    fn commands_require_a_type_and_a_string_id() {
        let command = Command::parse(r#"{"id":"req-1","type":"get_state"}"#).unwrap();
        assert_eq!(command.name(), "get_state");
        assert_eq!(command.id(), Some(&Value::String("req-1".to_string())));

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
        let out = Buffer::new();
        success(&out, Some(&json!("req-1")), "set_session_name", Value::Null).unwrap();
        assert_eq!(
            out.take(),
            vec![json!({
                "id": "req-1",
                "type": "response",
                "command": "set_session_name",
                "success": true,
            })]
        );
    }

    #[test]
    fn failures_carry_the_command_and_message() {
        let out = Buffer::new();
        failure(&out, None, "parse", "boom").unwrap();
        assert_eq!(
            out.take(),
            vec![json!({
                "type": "response",
                "command": "parse",
                "success": false,
                "error": "boom",
            })]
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
