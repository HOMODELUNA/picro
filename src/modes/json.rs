//! JSON mode: one pi-compatible event per line on stdout (spec section 12).
//!
//! stdout carries only JSONL records, one per line and LF-terminated;
//! diagnostics go to stderr. The event sequence, field names, and exit codes
//! follow spec sections 12.1–12.3. Run setup is shared with print mode through
//! [`super::setup`]; this module only renders the observer callbacks and applies
//! the final exit rules.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::Write;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::agent::{self, AssistantResult, Observer, ToolReport};
use crate::cli::Cli;
use crate::config::Diagnostics;
use crate::error::{AppError, ErrorCategory};
use crate::exit;
use crate::model::Cost;
use crate::provider::{
    ChatRequest, HttpProvider, Provider, StopReason, StreamEvent, ToolCall, Usage,
};
use crate::session::{self, ContentBlock, SessionHeader, SessionUsage};
use crate::tools::ToolOutput;

use super::setup;

/// Build and run one JSON-mode turn with the real HTTP provider.
pub fn run_blocking(
    cli: &Cli,
    diagnostics: &mut Diagnostics,
    out: &mut dyn Write,
) -> Result<i32, AppError> {
    let stdin = setup::read_stdin()?;
    let provider = HttpProvider::new()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| AppError::runtime(format!("cannot start the async runtime: {err}")))?;
    runtime.block_on(run(cli, stdin, &provider, diagnostics, out))
}

/// Run one JSON-mode turn against an injected provider.
///
/// Events are written as they happen, including on provider errors, aborts, and
/// truncation; the returned error carries the spec's exit code after the final
/// `agent_settled` record.
pub async fn run(
    cli: &Cli,
    stdin: Option<String>,
    provider: &dyn Provider,
    diagnostics: &mut Diagnostics,
    out: &mut dyn Write,
) -> Result<i32, AppError> {
    let mut prepared = setup::prepare(
        cli,
        stdin,
        crate::config::trust::TrustContext::NON_INTERACTIVE,
        diagnostics,
    )?;

    let mode = JsonMode::new(out, &prepared.request, prepared.user_messages.clone());
    mode.emit_session(prepared.session.header());
    mode.emit(json!({ "type": "agent_start" }));

    let result = agent::run_with_observer(
        provider,
        &prepared.request,
        &prepared.tools,
        &prepared.context,
        Some(&mut prepared.session),
        Some(&mode),
    )
    .await;

    let result = match result {
        Ok(result) => result,
        Err(err) => {
            // The run failed outside the provider stream (for example a truncated
            // stream); still emit a complete failure turn, then the closing
            // records, before reporting (pi's `handleRunFailure`).
            mode.fail(&err);
            mode.check()?;
            return Err(err);
        }
    };

    mode.finish(result.stop_reason == Some(StopReason::Aborted));
    mode.check()?;
    outcome(&result)
}

/// Apply the spec's exit-code rules after the events are written (12.3).
fn outcome(result: &AssistantResult) -> Result<i32, AppError> {
    if result.stop_reason == Some(StopReason::Aborted) {
        return Err(AppError::interrupted("aborted"));
    }

    if let Some(message) = result.error_message.as_deref() {
        return Err(AppError::runtime(format!("provider error: {message}")));
    }

    match result.stop_reason {
        Some(StopReason::Stop) => Ok(exit::OK),
        Some(StopReason::Length) => Err(AppError::runtime(
            "response was truncated (stopReason: length)",
        )),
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

/// The JSON renderer. Interior mutability keeps the observer callbacks `&self`
/// so parallel tool futures can report through the same writer.
struct JsonMode<'a> {
    out: RefCell<&'a mut dyn Write>,
    error: RefCell<Option<AppError>>,
    api: String,
    provider: String,
    model: String,
    thinking: String,
    cost: Cost,
    user_messages: Vec<setup::UserMessage>,
    /// Every user, assistant, and tool-result message of this run, in order;
    /// `agent_end.messages` repeats them.
    run_messages: RefCell<Vec<Value>>,
    users_emitted: Cell<bool>,
    /// The authoritative assistant message of the current round.
    last_assistant: RefCell<Option<Value>>,
    /// Content indexes that already emitted a `text_start`/`thinking_start`/
    /// `toolcall_start` update.
    started_blocks: RefCell<HashSet<usize>>,
}

impl<'a> JsonMode<'a> {
    fn new(
        out: &'a mut dyn Write,
        request: &ChatRequest,
        user_messages: Vec<setup::UserMessage>,
    ) -> Self {
        Self {
            out: RefCell::new(out),
            error: RefCell::new(None),
            api: request.model.api.as_str().to_string(),
            provider: request.model.provider.clone(),
            model: request.model.id.clone(),
            thinking: request.thinking.as_str().to_string(),
            cost: request.model.cost,
            user_messages,
            run_messages: RefCell::new(Vec::new()),
            users_emitted: Cell::new(false),
            last_assistant: RefCell::new(None),
            started_blocks: RefCell::new(HashSet::new()),
        }
    }

    /// Write the session header as the first record.
    fn emit_session(&self, header: &SessionHeader) {
        self.emit(serde_json::to_value(header).unwrap_or(Value::Null));
    }

    /// Write the closing records: `agent_end`, then `agent_settled`.
    fn finish(&self, aborted: bool) {
        let messages = self.run_messages.borrow().clone();
        self.emit(json!({
            "type": "agent_end",
            "messages": messages,
            "willRetry": false,
        }));
        self.emit(json!({ "type": "agent_settled", "aborted": aborted }));
    }

    /// Close a run that failed outside the provider stream.
    ///
    /// pi synthesizes a terminal assistant message, a `turn_end`, and
    /// `agent_end` for such failures so consumers always see a complete turn.
    fn fail(&self, err: &AppError) {
        let aborted = err.category() == ErrorCategory::Interrupted;
        let message = self.assistant_message(
            Vec::new(),
            if aborted { "aborted" } else { "error" },
            None,
            Some(&err.to_string()),
            &Usage::default(),
            session::now_ms(),
        );

        self.emit_message("message_start", &message);
        self.emit_message("message_end", &message);
        self.run_messages.borrow_mut().push(message.clone());
        *self.last_assistant.borrow_mut() = Some(message);
        self.turn_end(&[]);
        self.finish(aborted);
    }

    /// Return the first stdout failure, if any.
    fn check(&self) -> Result<(), AppError> {
        match self.error.borrow_mut().take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Write one record with `write_all` + `flush` (spec section 14.3).
    ///
    /// The first failure is remembered; later records are dropped so a broken
    /// stdout does not panic or block the exit code.
    fn emit(&self, value: Value) {
        if self.error.borrow().is_some() {
            return;
        }

        let line = match serde_json::to_vec(&value) {
            Ok(line) => line,
            Err(err) => {
                *self.error.borrow_mut() = Some(AppError::runtime(format!(
                    "cannot encode a JSON event: {err}"
                )));
                return;
            }
        };

        let mut out = self.out.borrow_mut();
        let written = out
            .write_all(&line)
            .and_then(|()| out.write_all(b"\n"))
            .and_then(|()| out.flush());
        drop(out);

        if let Err(err) = written {
            *self.error.borrow_mut() = Some(AppError::runtime(format!(
                "cannot write JSON output: {err}"
            )));
        }
    }

    fn emit_message(&self, event_type: &str, message: &Value) {
        self.emit(json!({ "type": event_type, "message": message }));
    }

    /// Usage in pi's `Usage` shape, priced with the selected model's cost.
    fn usage(&self, usage: &Usage) -> Value {
        serde_json::to_value(SessionUsage::from_turn(usage, &self.cost)).unwrap_or(Value::Null)
    }

    /// A pi assistant message with the fields spec section 12.2 requires.
    fn assistant_message(
        &self,
        content: Vec<Value>,
        stop_reason: &str,
        response_model: Option<&str>,
        error_message: Option<&str>,
        usage: &Usage,
        timestamp: i64,
    ) -> Value {
        let mut message = Map::new();
        message.insert("role".to_string(), json!("assistant"));
        message.insert("content".to_string(), Value::Array(content));
        message.insert("api".to_string(), json!(self.api));
        message.insert("provider".to_string(), json!(self.provider));
        message.insert("model".to_string(), json!(self.model));
        message.insert("usage".to_string(), self.usage(usage));
        message.insert("stopReason".to_string(), json!(stop_reason));
        message.insert("thinkingLevel".to_string(), json!(self.thinking));
        message.insert("timestamp".to_string(), json!(timestamp));
        if let Some(model) = response_model {
            message.insert("responseModel".to_string(), json!(model));
        }
        if let Some(error) = error_message {
            message.insert("errorMessage".to_string(), json!(error));
        }
        Value::Object(message)
    }

    /// Mark a content index started; returns true the first time.
    fn mark_started(&self, index: usize) -> bool {
        self.started_blocks.borrow_mut().insert(index)
    }

    /// Translate one provider stream event into `assistantMessageEvent` values.
    ///
    /// `start` marks the provider stream beginning; content-block deltas follow.
    /// Terminal `done`/`error` updates are emitted from [`Observer::message_end`]
    /// because they carry the authoritative message. The provider's block ends
    /// are authoritative, so a `text_start`, `thinking_start`, or
    /// `toolcall_start` is synthesized when the provider jumps straight to a
    /// delta or an end.
    fn updates(&self, event: &StreamEvent) -> Vec<Value> {
        match event {
            StreamEvent::Start => vec![json!({ "type": "start" })],
            StreamEvent::TextDelta { index, delta } => {
                let mut updates = Vec::new();
                if self.mark_started(*index) {
                    updates.push(json!({ "type": "text_start", "contentIndex": index }));
                }
                updates
                    .push(json!({ "type": "text_delta", "contentIndex": index, "delta": delta }));
                updates
            }
            StreamEvent::TextEnd { index, text } => {
                let mut updates = Vec::new();
                if self.mark_started(*index) {
                    updates.push(json!({ "type": "text_start", "contentIndex": index }));
                }
                updates.push(json!({ "type": "text_end", "contentIndex": index, "content": text }));
                updates
            }
            StreamEvent::ThinkingDelta { index, delta } => {
                let mut updates = Vec::new();
                if self.mark_started(*index) {
                    updates.push(json!({ "type": "thinking_start", "contentIndex": index }));
                }
                updates.push(
                    json!({ "type": "thinking_delta", "contentIndex": index, "delta": delta }),
                );
                updates
            }
            StreamEvent::ThinkingEnd {
                index, thinking, ..
            } => {
                let mut updates = Vec::new();
                if self.mark_started(*index) {
                    updates.push(json!({ "type": "thinking_start", "contentIndex": index }));
                }
                updates.push(
                    json!({ "type": "thinking_end", "contentIndex": index, "content": thinking }),
                );
                updates
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                self.mark_started(*index);
                vec![json!({
                    "type": "toolcall_start",
                    "contentIndex": index,
                    "id": id,
                    "toolName": name,
                })]
            }
            StreamEvent::ToolCallDelta { index, delta } => vec![json!({
                "type": "toolcall_delta",
                "contentIndex": index,
                "delta": delta,
            })],
            StreamEvent::ToolCallEnd {
                index,
                id,
                name,
                arguments,
            } => {
                let mut updates = Vec::new();
                if self.mark_started(*index) {
                    updates.push(json!({
                        "type": "toolcall_start",
                        "contentIndex": index,
                        "id": id,
                        "toolName": name,
                    }));
                }
                updates.push(json!({
                    "type": "toolcall_end",
                    "contentIndex": index,
                    "toolCall": {
                        "type": "toolCall",
                        "id": id,
                        "name": name,
                        "arguments": arguments,
                    },
                }));
                updates
            }
            StreamEvent::Done { .. } | StreamEvent::Error { .. } => Vec::new(),
        }
    }
}

impl Observer for JsonMode<'_> {
    fn turn_start(&self, round: usize) {
        self.emit(json!({ "type": "turn_start" }));

        // Every user message of this run is announced once, before the first
        // assistant message (spec section 12.1).
        if round == 0 && !self.users_emitted.replace(true) {
            for user in &self.user_messages {
                let message = json!({
                    "role": "user",
                    "content": user.content,
                    "timestamp": user.timestamp,
                });
                self.emit_message("message_start", &message);
                self.emit_message("message_end", &message);
                self.run_messages.borrow_mut().push(message);
            }
        }
    }

    fn message_start(&self, timestamp: i64) {
        // Content indexes restart for every assistant message.
        self.started_blocks.borrow_mut().clear();
        *self.last_assistant.borrow_mut() = None;

        let message = self.assistant_message(
            Vec::new(),
            "pending",
            None,
            None,
            &Usage::default(),
            timestamp,
        );
        self.emit_message("message_start", &message);
    }

    fn stream_event(&self, event: &StreamEvent) {
        let usage = self.usage(&Usage::default());
        for update in self.updates(event) {
            self.emit(json!({
                "type": "message_update",
                "usage": usage,
                "assistantMessageEvent": update,
            }));
        }
    }

    fn message_end(&self, result: &AssistantResult) {
        let stop_reason = result
            .stop_reason
            .map(StopReason::as_str)
            .unwrap_or("error");
        let message = self.assistant_message(
            assistant_content(result),
            stop_reason,
            result.response_model.as_deref(),
            result.error_message.as_deref(),
            &result.usage,
            result.timestamp,
        );

        let terminal = match result.stop_reason {
            Some(StopReason::Aborted) => json!({
                "type": "error",
                "reason": "aborted",
                "error": message,
            }),
            _ if result.error_message.is_some()
                || result.stop_reason == Some(StopReason::Error) =>
            {
                json!({ "type": "error", "reason": "error", "error": message })
            }
            Some(reason) => json!({
                "type": "done",
                "reason": reason.as_str(),
                "message": message,
            }),
            None => json!({ "type": "error", "reason": "error", "error": message }),
        };
        self.emit(json!({
            "type": "message_update",
            "usage": self.usage(&result.usage),
            "assistantMessageEvent": terminal,
        }));

        self.emit_message("message_end", &message);
        self.run_messages.borrow_mut().push(message.clone());
        *self.last_assistant.borrow_mut() = Some(message);
    }

    fn tool_start(&self, call: &ToolCall) {
        self.emit(json!({
            "type": "tool_execution_start",
            "toolCallId": call.id,
            "toolName": call.name,
            "args": call.arguments,
        }));
    }

    fn tool_end(&self, call: &ToolCall, output: &ToolOutput, duration: Duration) {
        self.emit(json!({
            "type": "tool_execution_end",
            "toolCallId": call.id,
            "toolName": call.name,
            "result": tool_result_object(output),
            "isError": output.is_error,
            "durationMs": duration.as_millis() as u64,
        }));
    }

    fn retry_start(&self, attempt: usize, max_attempts: usize, delay_ms: u64, error_message: &str) {
        self.emit(json!({
            "type": "auto_retry_start",
            "attempt": attempt,
            "maxAttempts": max_attempts,
            "delayMs": delay_ms,
            "errorMessage": error_message,
        }));
    }

    fn retry_end(&self, success: bool, attempt: usize, final_error: Option<&str>) {
        if success {
            self.emit(json!({
                "type": "auto_retry_end",
                "success": true,
                "attempt": attempt,
            }));
        } else {
            self.emit(json!({
                "type": "auto_retry_end",
                "success": false,
                "attempt": attempt,
                "finalError": final_error.unwrap_or("Unknown error"),
            }));
        }
    }

    fn turn_end(&self, tool_results: &[ToolReport]) {
        // Tool results are messages too: pi announces each one after every tool
        // execution finished, in call order and before `turn_end`.
        let mut results = Vec::with_capacity(tool_results.len());
        for report in tool_results {
            let message = tool_result_message(report);
            self.emit_message("message_start", &message);
            self.emit_message("message_end", &message);
            self.run_messages.borrow_mut().push(message.clone());
            results.push(message);
        }

        let message = self.last_assistant.borrow().clone().unwrap_or(Value::Null);
        self.emit(json!({
            "type": "turn_end",
            "message": message,
            "toolResults": results,
        }));
    }
}

/// Assistant content blocks in the order [`crate::agent::run`] produces them.
fn assistant_content(result: &AssistantResult) -> Vec<Value> {
    let mut content = Vec::new();
    if !result.thinking.is_empty() {
        content.push(block(ContentBlock::thinking(result.thinking.clone())));
    }
    if !result.text.is_empty() {
        content.push(block(ContentBlock::text(result.text.clone())));
    }
    for call in &result.tool_calls {
        content.push(block(ContentBlock::tool_call(call)));
    }
    content
}

fn block(content: ContentBlock) -> Value {
    serde_json::to_value(content).unwrap_or(Value::Null)
}

/// A tool result message in pi's `toolResult` shape.
fn tool_result_message(report: &ToolReport) -> Value {
    let mut message = Map::new();
    message.insert("role".to_string(), json!("toolResult"));
    message.insert("toolCallId".to_string(), json!(report.call.id));
    message.insert("toolName".to_string(), json!(report.call.name));
    message.insert("content".to_string(), tool_content(&report.output));
    message.insert("isError".to_string(), json!(report.output.is_error));
    if let Some(details) = &report.output.details {
        message.insert("details".to_string(), details.clone());
    }
    message.insert("timestamp".to_string(), json!(report.timestamp));
    Value::Object(message)
}

/// The tool's own result object: content blocks plus optional details.
fn tool_result_object(output: &ToolOutput) -> Value {
    let mut result = Map::new();
    result.insert("content".to_string(), tool_content(output));
    if let Some(details) = &output.details {
        result.insert("details".to_string(), details.clone());
    }
    Value::Object(result)
}

fn tool_content(output: &ToolOutput) -> Value {
    Value::Array(vec![json!({ "type": "text", "text": output.content })])
}
