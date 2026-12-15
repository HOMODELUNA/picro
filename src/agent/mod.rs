//! The agent turn loop over the provider seam (spec section 7.1).
//!
//! [`run_turn`] consumes one provider stream into an extensible
//! [`AssistantResult`]. [`run`] drives the `toolUse` loop: every round appends
//! the assistant message and one tool result per call (in call order), then
//! requests the next round until the provider stops asking for tools. When a
//! session is supplied, every assistant message and tool result is persisted as
//! session entries (spec sections 7.1 and 10.6); usage totals come from the
//! assistant messages themselves, matching pi.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::future::join_all;
use tokio_util::sync::CancellationToken;

use crate::error::AppError;
use crate::provider::retry;
use crate::provider::{ChatRequest, Message, Provider, StopReason, StreamEvent, ToolCall, Usage};
use crate::session::{self, AssistantRecord, Session};
use crate::tools::{ToolContext, ToolOutput, ToolSet};

/// The assistant message produced by one turn.
///
/// Fields are kept separate (rather than collapsed into one string) so that
/// usage accounting, session persistence, and tool handling can build on the
/// same type without reshaping the stream consumer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssistantResult {
    /// Concatenated text blocks, in stream index order.
    pub text: String,
    /// Concatenated thinking blocks, in stream index order.
    pub thinking: String,
    /// Completed tool calls, in the order the provider emitted them.
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub stop_reason: Option<StopReason>,
    /// Model reported in the provider's `Done` event, when it differs from the
    /// requested one (spec section 10.4).
    pub response_model: Option<String>,
    /// Provider-reported failure, kept on the message per spec section 13.1.
    pub error_message: Option<String>,
    /// Wall-clock time the assistant message started, used by JSON mode so
    /// `message_start` and `message_end` carry the same value.
    pub timestamp: i64,
}

/// Progress callbacks for a mode that renders a turn while it runs.
///
/// The agent loop reports provider-neutral progress only; event names and JSON
/// shapes stay in the mode (`modes::json` translates them). Print mode passes no
/// observer, so its behavior is unchanged.
pub trait Observer {
    /// A provider round begins; `round` is zero-based.
    fn turn_start(&self, _round: usize) {}
    /// The round's assistant message begins at `timestamp`.
    fn message_start(&self, _timestamp: i64) {}
    /// One non-terminal provider stream event, as it is consumed.
    fn stream_event(&self, _event: &StreamEvent) {}
    /// The round's assistant message is final; `result.usage` is this round's
    /// usage, not the turn total.
    fn message_end(&self, _result: &AssistantResult) {}
    /// A tool call starts executing.
    fn tool_start(&self, _call: &ToolCall) {}
    /// A tool call finished, in completion order.
    fn tool_end(&self, _call: &ToolCall, _output: &ToolOutput, _duration: Duration) {}
    /// The round ends with its tool results in original call order.
    fn turn_end(&self, _tool_results: &[ToolReport]) {}
    /// A transient failure is about to be retried after `delay_ms`.
    fn retry_start(
        &self,
        _attempt: usize,
        _max_attempts: usize,
        _delay_ms: u64,
        _error_message: &str,
    ) {
    }
    /// A retry sequence recovered or ended.
    fn retry_end(&self, _success: bool, _attempt: usize, _final_error: Option<&str>) {}
}

/// One executed tool call, reported at the end of its round.
#[derive(Debug, Clone)]
pub struct ToolReport {
    pub call: ToolCall,
    pub output: ToolOutput,
    /// Time spent in `execute_one`.
    pub duration: Duration,
    /// When the call finished, used for the JSON tool-result timestamp.
    pub timestamp: i64,
}

impl AssistantResult {
    /// Whether the turn failed at the provider.
    pub fn is_error(&self) -> bool {
        self.error_message.is_some() || self.stop_reason == Some(StopReason::Error)
    }
}

/// Estimate tokens for context accounting, not billing (spec section 7.3).
///
/// `tokens(message) = ceil(chars / 4)`. The implementation lives with context
/// compaction so the status line and summaries share one heuristic.
pub fn estimate_tokens(text: &str) -> u64 {
    crate::session::compaction::estimate_tokens(text)
}

/// Consume one provider stream into an [`AssistantResult`].
///
/// A provider-level failure is reported through `error_message` so the caller
/// can apply the spec's output rules. A stream that ends without `Done`/`Error`
/// is an [`AppError`]. Tool calls are collected but not executed here; that is
/// [`run`]'s job.
pub async fn run_turn(
    provider: &dyn Provider,
    request: &ChatRequest,
) -> Result<AssistantResult, AppError> {
    run_turn_with_observer(provider, request, None).await
}

/// Consume one provider stream while reporting progress to `observer`.
///
/// The observer sees `message_start` once the provider stream is open, every
/// content-block stream event as it is consumed, and the authoritative
/// `message_end` once. Terminal `Done`/`Error` events are not relayed as raw
/// stream events: pi turns them into `message_end`, not `message_update`.
async fn run_turn_with_observer(
    provider: &dyn Provider,
    request: &ChatRequest,
    observer: Option<&dyn Observer>,
) -> Result<AssistantResult, AppError> {
    run_turn_with_observer_cancel(provider, request, observer, None).await
}

/// Consume one provider stream with an optional cancellation token.
///
/// The token aborts a retry backoff immediately. The TUI passes its turn token
/// so Esc/Ctrl+C cancels both the wait and (by dropping the future) the request.
pub async fn run_turn_with_cancel(
    provider: &dyn Provider,
    request: &ChatRequest,
    cancel: Option<CancellationToken>,
) -> Result<AssistantResult, AppError> {
    run_turn_with_observer_cancel(provider, request, None, cancel).await
}

/// Like [`run_turn_with_observer`], with an abortable retry backoff.
async fn run_turn_with_observer_cancel(
    provider: &dyn Provider,
    request: &ChatRequest,
    observer: Option<&dyn Observer>,
    cancel: Option<CancellationToken>,
) -> Result<AssistantResult, AppError> {
    let retry = request.retry;
    let max_retries = if retry.enabled { retry.max_retries } else { 0 };
    let mut attempt = 0;

    loop {
        let attempted = run_turn_attempt(provider, request, observer).await?;

        if attempted.result.is_error() && attempted.retryable && attempt < max_retries {
            attempt += 1;
            let delay = retry::delay_for_attempt(&retry, attempt, attempted.retry_after);
            let error_message = attempted
                .result
                .error_message
                .as_deref()
                .unwrap_or("Unknown error");
            if let Some(observer) = observer {
                observer.retry_start(
                    attempt,
                    max_retries,
                    delay.as_millis() as u64,
                    error_message,
                );
            }

            if !retry::wait(delay, cancel.as_ref()).await {
                let aborted = aborted_result();
                if let Some(observer) = observer {
                    observer.message_end(&aborted);
                    observer.retry_end(false, attempt, Some("Retry cancelled"));
                }
                return Ok(aborted);
            }
            continue;
        }

        // The final successful or failed attempt is the only one announced as a
        // completed assistant message; failed attempts before a retry are
        // discarded.
        if let Some(observer) = observer {
            observer.message_end(&attempted.result);
            if attempt > 0 {
                if attempted.result.is_error()
                    || attempted.result.stop_reason == Some(StopReason::Aborted)
                {
                    observer.retry_end(false, attempt, attempted.result.error_message.as_deref());
                } else {
                    observer.retry_end(true, attempt, None);
                }
            }
        }
        return Ok(attempted.result);
    }
}

/// One provider call, including any partial blocks it produced.
struct TurnAttempt {
    result: AssistantResult,
    retryable: bool,
    retry_after: Option<Duration>,
}

/// Consume exactly one provider stream, without deciding whether to retry.
async fn run_turn_attempt(
    provider: &dyn Provider,
    request: &ChatRequest,
    observer: Option<&dyn Observer>,
) -> Result<TurnAttempt, AppError> {
    let mut stream = provider.stream(request).await?;

    let timestamp = session::now_ms();
    if let Some(observer) = observer {
        observer.message_start(timestamp);
    }

    let mut text_blocks: BTreeMap<usize, String> = BTreeMap::new();
    let mut thinking_blocks: BTreeMap<usize, String> = BTreeMap::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut usage = Usage::default();
    let mut stop_reason = None;
    let mut response_model = None;
    let mut error_message = None;
    let mut retryable = false;
    let mut retry_after = None;
    let mut finished = false;

    while let Some(event) = stream.next().await {
        if !event.is_terminal() {
            if let Some(observer) = observer {
                observer.stream_event(&event);
            }
        }
        match event {
            StreamEvent::Start => {}
            StreamEvent::TextDelta { index, delta } => {
                text_blocks.entry(index).or_default().push_str(&delta);
            }
            StreamEvent::TextEnd { index, text } => {
                // The end event carries the authoritative block text.
                text_blocks.insert(index, text);
            }
            StreamEvent::ThinkingDelta { index, delta } => {
                thinking_blocks.entry(index).or_default().push_str(&delta);
            }
            StreamEvent::ThinkingEnd {
                index, thinking, ..
            } => {
                thinking_blocks.insert(index, thinking);
            }
            StreamEvent::ToolCallStart { .. } | StreamEvent::ToolCallDelta { .. } => {}
            StreamEvent::ToolCallEnd {
                id,
                name,
                arguments,
                ..
            } => {
                tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                });
            }
            StreamEvent::Done {
                stop_reason: reason,
                usage: turn_usage,
                response_model: model,
            } => {
                stop_reason = Some(reason);
                usage = turn_usage;
                response_model = model;
                finished = true;
                break;
            }
            StreamEvent::Error {
                message,
                retryable: event_retryable,
                retry_after: event_retry_after,
            } => {
                error_message = Some(message);
                retryable = event_retryable;
                retry_after = event_retry_after;
                finished = true;
                break;
            }
        }
    }

    if !finished {
        return Err(AppError::runtime(
            "provider stream ended without a Done or Error event",
        ));
    }

    let text = text_blocks.into_values().collect();
    let thinking = thinking_blocks.into_values().collect();

    if error_message.is_none() && stop_reason == Some(StopReason::Error) {
        error_message = Some("provider reported an error".to_string());
    }

    Ok(TurnAttempt {
        result: AssistantResult {
            text,
            thinking,
            tool_calls,
            usage,
            stop_reason,
            response_model,
            error_message,
            timestamp,
        },
        retryable,
        retry_after,
    })
}

/// The terminal result of a retry backoff that was cancelled.
fn aborted_result() -> AssistantResult {
    AssistantResult {
        stop_reason: Some(StopReason::Aborted),
        timestamp: session::now_ms(),
        ..AssistantResult::default()
    }
}

/// Run one agent turn, executing tool calls until the provider stops asking.
///
/// Each round sends the system prompt, the conversation so far, and the tool
/// declarations. When the provider stops with `toolUse`, the assistant message
/// is appended, every call is executed in parallel, and the results are
/// appended in the original call order before the next request. Tool failures
/// are results, not errors: the model decides what to do next.
///
/// There is no round cap, matching pi: a long task (for example reorganising a
/// repository's docs) legitimately needs dozens of rounds, and the turn ends
/// only when the provider stops asking for tools, errors, or the user aborts.
///
/// When `session` is present, the complete assistant message is persisted before
/// the tool results (even for provider errors and aborts), so an interrupted
/// turn is still recoverable.
///
/// The returned [`AssistantResult`] is the last round's message with `usage`
/// accumulated over every main request in the turn.
pub async fn run(
    provider: &dyn Provider,
    request: &ChatRequest,
    tools: &ToolSet,
    context: &ToolContext,
    session: Option<&mut Session>,
) -> Result<AssistantResult, AppError> {
    run_with_observer(provider, request, tools, context, session, None).await
}

/// Run one agent turn while reporting progress to an optional observer.
///
/// `run` is this function without an observer; modes that render events pass
/// one to see provider deltas and tool execution as they happen.
pub async fn run_with_observer(
    provider: &dyn Provider,
    request: &ChatRequest,
    tools: &ToolSet,
    context: &ToolContext,
    session: Option<&mut Session>,
    observer: Option<&dyn Observer>,
) -> Result<AssistantResult, AppError> {
    run_with_observer_cancel(provider, request, tools, context, session, observer, None).await
}

/// Like [`run_with_observer`], with a token that aborts a retry backoff.
pub async fn run_with_observer_cancel(
    provider: &dyn Provider,
    request: &ChatRequest,
    tools: &ToolSet,
    context: &ToolContext,
    mut session: Option<&mut Session>,
    observer: Option<&dyn Observer>,
    cancel: Option<CancellationToken>,
) -> Result<AssistantResult, AppError> {
    let mut messages = request.messages.clone();
    let mut usage = Usage::default();
    let mut round = 0;

    loop {
        if let Some(observer) = observer {
            observer.turn_start(round);
        }

        let round_request = ChatRequest {
            messages: messages.clone(),
            ..request.clone()
        };
        let mut result =
            run_turn_with_observer_cancel(provider, &round_request, observer, cancel.clone())
                .await?;
        let turn_usage = result.usage;
        usage = add_usage(usage, turn_usage);
        result.usage = usage;

        if let Some(session) = session.as_deref_mut() {
            persist_assistant(session, request, &result, &turn_usage)?;
        }

        if result.is_error() || result.stop_reason != Some(StopReason::ToolUse) {
            if let Some(observer) = observer {
                observer.turn_end(&[]);
            }
            return Ok(result);
        }

        if result.tool_calls.is_empty() {
            return Err(AppError::runtime(
                "provider reported stopReason toolUse without any tool calls",
            ));
        }

        messages.push(Message::Assistant {
            content: (!result.text.is_empty()).then(|| result.text.clone()),
            tool_calls: result.tool_calls.clone(),
        });

        let reports = execute_tools(tools, context, &result.tool_calls, observer).await;
        for report in &reports {
            if let Some(session) = session.as_deref_mut() {
                session.append_tool_result(
                    &report.call,
                    &report.output.content,
                    report.output.is_error,
                    report.output.details.clone(),
                )?;
            }
            messages.push(Message::ToolResult {
                tool_call_id: report.call.id.clone(),
                name: report.call.name.clone(),
                content: report.output.content.clone(),
                is_error: report.output.is_error,
            });
        }

        if let Some(observer) = observer {
            observer.turn_end(&reports);
        }
        round += 1;
    }
}

/// Execute calls in parallel, reporting each start and end as it happens.
///
/// Every future reports its own lifecycle, so parallel calls may interleave
/// starts and ends; `join_all` keeps the returned reports in call order.
async fn execute_tools(
    tools: &ToolSet,
    context: &ToolContext,
    calls: &[ToolCall],
    observer: Option<&dyn Observer>,
) -> Vec<ToolReport> {
    join_all(calls.iter().map(|call| async move {
        if let Some(observer) = observer {
            observer.tool_start(call);
        }
        let started = Instant::now();
        let output = tools.execute_one(context, call).await;
        let duration = started.elapsed();
        if let Some(observer) = observer {
            observer.tool_end(call, &output, duration);
        }
        ToolReport {
            call: call.clone(),
            output,
            duration,
            timestamp: session::now_ms(),
        }
    }))
    .await
}

/// Write the complete assistant message.
fn persist_assistant(
    session: &mut Session,
    request: &ChatRequest,
    result: &AssistantResult,
    turn_usage: &Usage,
) -> Result<(), AppError> {
    let stop_reason = result
        .stop_reason
        .map(StopReason::as_str)
        .unwrap_or("error");

    session.append_assistant(&AssistantRecord {
        api: request.model.api.as_str(),
        provider: &request.model.provider,
        model: &request.model.id,
        thinking_level: Some(request.thinking.as_str()),
        text: &result.text,
        thinking: &result.thinking,
        tool_calls: &result.tool_calls,
        usage: turn_usage,
        cost: &request.model.cost,
        stop_reason,
        response_model: result.response_model.as_deref(),
        error_message: result.error_message.as_deref(),
    })?;
    Ok(())
}

/// Sum two usage records.
fn add_usage(total: Usage, turn: Usage) -> Usage {
    Usage {
        input: total.input + turn.input,
        output: total.output + turn.output,
        cache_read: total.cache_read + turn.cache_read,
        cache_write: total.cache_write + turn.cache_write,
        total_tokens: total.total_tokens + turn.total_tokens,
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::config::auth::Credentials;
    use crate::config::settings::RetrySettings;
    use crate::model::{Api, Compat, Cost, Model, ThinkingLevel};
    use crate::provider::{EventStream, ToolDeclaration};
    use crate::session::{ContentBlock, SessionMessage};
    use crate::tools::{Tool, ToolFuture, ToolOutput};

    #[derive(Default)]
    struct FauxProvider {
        events: Mutex<Vec<StreamEvent>>,
    }

    impl FauxProvider {
        fn new(events: Vec<StreamEvent>) -> Self {
            Self {
                events: Mutex::new(events),
            }
        }
    }

    impl Provider for FauxProvider {
        fn stream<'a>(
            &'a self,
            _request: &'a ChatRequest,
        ) -> Pin<Box<dyn Future<Output = Result<EventStream, AppError>> + Send + 'a>> {
            let events = self.events.lock().unwrap().clone();
            Box::pin(async move { Ok(Box::pin(futures::stream::iter(events)) as EventStream) })
        }
    }

    /// Provider returning a different script per request, repeating the last.
    #[derive(Default)]
    struct ScriptedProvider {
        scripts: Mutex<Vec<Vec<StreamEvent>>>,
        requests: Mutex<Vec<ChatRequest>>,
    }

    impl ScriptedProvider {
        fn new(scripts: Vec<Vec<StreamEvent>>) -> Self {
            Self {
                scripts: Mutex::new(scripts),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn requests(&self) -> Vec<ChatRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Provider for ScriptedProvider {
        fn stream<'a>(
            &'a self,
            request: &'a ChatRequest,
        ) -> Pin<Box<dyn Future<Output = Result<EventStream, AppError>> + Send + 'a>> {
            let index = {
                let mut requests = self.requests.lock().unwrap();
                let index = requests.len();
                requests.push(request.clone());
                index
            };
            let scripts = self.scripts.lock().unwrap();
            let events = scripts
                .get(index)
                .or_else(|| scripts.last())
                .cloned()
                .unwrap_or_default();
            Box::pin(async move { Ok(Box::pin(futures::stream::iter(events)) as EventStream) })
        }
    }

    /// Tool that echoes `value` after sleeping `delay` milliseconds.
    struct FakeTool;

    impl Tool for FakeTool {
        fn name(&self) -> &str {
            "fake"
        }

        fn summary(&self) -> &str {
            "A fake tool"
        }

        fn description(&self) -> &str {
            "A fake tool declaration"
        }

        fn parameters(&self) -> Value {
            json!({ "type": "object" })
        }

        fn execute<'a>(&'a self, _context: ToolContext, arguments: Value) -> ToolFuture<'a> {
            Box::pin(async move {
                let delay = arguments["delay"].as_u64().unwrap_or(0);
                tokio::time::sleep(Duration::from_millis(delay)).await;
                if arguments["fail"].as_bool().unwrap_or(false) {
                    return ToolOutput::error(arguments["value"].as_str().unwrap_or_default());
                }
                ToolOutput::success(arguments["value"].as_str().unwrap_or_default())
            })
        }
    }

    fn request() -> ChatRequest {
        ChatRequest {
            model: Model {
                provider: "faux".to_string(),
                id: "faux".to_string(),
                name: "faux".to_string(),
                api: Api::OpenAiCompletions,
                base_url: "http://127.0.0.1:1/v1".to_string(),
                api_key: None,
                headers: Default::default(),
                auth_header: None,
                reasoning: false,
                thinking_level_map: Default::default(),
                input: vec!["text".to_string()],
                cost: Cost::default(),
                context_window: 1_000,
                max_tokens: 100,
                compat: Compat::default(),
                sampling_params: None,
                sampling_params_by_thinking_level: None,
            },
            credentials: Credentials::default(),
            messages: vec![Message::User {
                content: "hi".to_string(),
            }],
            tools: Vec::new(),
            thinking: ThinkingLevel::Off,
            retry: RetrySettings::default(),
        }
    }

    fn done(stop_reason: StopReason, input: u64) -> StreamEvent {
        StreamEvent::Done {
            stop_reason,
            usage: Usage {
                input,
                ..Usage::default()
            },
            response_model: None,
        }
    }

    fn tool_call(id: &str, name: &str, arguments: Value) -> StreamEvent {
        StreamEvent::ToolCallEnd {
            index: 0,
            id: id.to_string(),
            name: name.to_string(),
            arguments,
        }
    }

    fn text(text: &str) -> StreamEvent {
        StreamEvent::TextEnd {
            index: 0,
            text: text.to_string(),
        }
    }

    async fn turn(events: Vec<StreamEvent>) -> Result<AssistantResult, AppError> {
        run_turn(&FauxProvider::new(events), &request()).await
    }

    fn declarations(tools: &ToolSet) -> Vec<ToolDeclaration> {
        tools.declarations()
    }

    #[tokio::test]
    async fn collects_text_usage_and_stop_reason() {
        let result = turn(vec![
            StreamEvent::Start,
            StreamEvent::TextDelta {
                index: 0,
                delta: "hel".to_string(),
            },
            StreamEvent::TextDelta {
                index: 0,
                delta: "lo".to_string(),
            },
            StreamEvent::TextEnd {
                index: 0,
                text: "hello".to_string(),
            },
            StreamEvent::Done {
                stop_reason: StopReason::Stop,
                usage: Usage {
                    input: 3,
                    output: 2,
                    total_tokens: 5,
                    ..Usage::default()
                },
                response_model: None,
            },
        ])
        .await
        .unwrap();

        assert_eq!(result.text, "hello");
        assert_eq!(result.stop_reason, Some(StopReason::Stop));
        assert_eq!(result.usage.input, 3);
        assert_eq!(result.usage.output, 2);
        assert!(!result.is_error());
    }

    #[test]
    fn token_estimates_round_up_by_character_count() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abc"), 1);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens("你好吗"), 1);
    }

    #[test]
    fn text_and_thinking_blocks_are_kept_apart() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime
            .block_on(turn(vec![
                StreamEvent::ThinkingDelta {
                    index: 0,
                    delta: "why".to_string(),
                },
                StreamEvent::ThinkingEnd {
                    index: 0,
                    thinking: "why".to_string(),
                    signature: None,
                },
                StreamEvent::TextEnd {
                    index: 1,
                    text: "answer".to_string(),
                },
                StreamEvent::Done {
                    stop_reason: StopReason::Stop,
                    usage: Usage::default(),
                    response_model: None,
                },
            ]))
            .unwrap();

        assert_eq!(result.thinking, "why");
        assert_eq!(result.text, "answer");
    }

    #[tokio::test]
    async fn provider_errors_are_reported_on_the_result() {
        let result = turn(vec![StreamEvent::Error {
            message: "boom".to_string(),
            retryable: false,
            retry_after: None,
        }])
        .await
        .unwrap();

        assert_eq!(result.error_message.as_deref(), Some("boom"));
        assert!(result.is_error());
    }

    #[tokio::test]
    async fn tool_calls_are_collected_by_run_turn() {
        let result = turn(vec![
            tool_call("call-1", "read", json!({ "path": "a.txt" })),
            done(StopReason::ToolUse, 0),
        ])
        .await
        .unwrap();

        assert_eq!(result.stop_reason, Some(StopReason::ToolUse));
        assert_eq!(result.tool_calls.len(), 1);
        assert_eq!(result.tool_calls[0].name, "read");
    }

    #[tokio::test]
    async fn run_executes_tools_in_parallel_but_reports_in_call_order() {
        let tools = ToolSet::new(vec![std::sync::Arc::new(FakeTool)]);
        let context = ToolContext::new("/tmp");

        let provider = ScriptedProvider::new(vec![
            vec![
                // The first call sleeps longer, so completion order is reversed.
                tool_call("call-a", "fake", json!({ "value": "first", "delay": 40 })),
                tool_call("call-b", "fake", json!({ "value": "second" })),
                done(StopReason::ToolUse, 5),
            ],
            vec![text("done"), done(StopReason::Stop, 7)],
        ]);

        let mut request = request();
        request.tools = declarations(&tools);
        let result = run(&provider, &request, &tools, &context, None)
            .await
            .unwrap();

        assert_eq!(result.text, "done");
        assert_eq!(result.stop_reason, Some(StopReason::Stop));
        // Usage accumulates over the main requests only.
        assert_eq!(result.usage.input, 12);

        let requests = provider.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].tools.len(), 1);
        assert_eq!(requests[1].messages.len(), 4);

        match &requests[1].messages[1] {
            Message::Assistant {
                content,
                tool_calls,
            } => {
                assert!(content.is_none());
                assert_eq!(
                    tool_calls
                        .iter()
                        .map(|call| call.id.as_str())
                        .collect::<Vec<_>>(),
                    ["call-a", "call-b"]
                );
            }
            other => panic!("expected an assistant message, got {other:?}"),
        }

        match &requests[1].messages[2] {
            Message::ToolResult {
                tool_call_id,
                name,
                content,
                is_error,
            } => {
                assert_eq!(tool_call_id, "call-a");
                assert_eq!(name, "fake");
                assert_eq!(content, "first");
                assert!(!is_error);
            }
            other => panic!("expected a tool result, got {other:?}"),
        }

        match &requests[1].messages[3] {
            Message::ToolResult { content, .. } => assert_eq!(content, "second"),
            other => panic!("expected a tool result, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn failing_tool_outputs_are_marked_as_errors() {
        let tools = ToolSet::new(vec![std::sync::Arc::new(FakeTool)]);
        let provider = ScriptedProvider::new(vec![
            vec![
                tool_call("call-a", "fake", json!({ "value": "boom", "fail": true })),
                done(StopReason::ToolUse, 0),
            ],
            vec![text("done"), done(StopReason::Stop, 0)],
        ]);

        run(
            &provider,
            &request(),
            &tools,
            &ToolContext::new("/tmp"),
            None,
        )
        .await
        .unwrap();

        let requests = provider.requests();
        match &requests[1].messages[2] {
            Message::ToolResult {
                content, is_error, ..
            } => {
                assert_eq!(content, "boom");
                assert!(*is_error);
            }
            other => panic!("expected a tool result, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn tool_use_without_calls_is_an_error() {
        let tools = ToolSet::default();
        let provider = ScriptedProvider::new(vec![vec![done(StopReason::ToolUse, 0)]]);
        let err = run(
            &provider,
            &request(),
            &tools,
            &ToolContext::new("/tmp"),
            None,
        )
        .await
        .unwrap_err();

        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("without any tool calls"));
    }

    #[tokio::test]
    async fn a_long_tool_sequence_runs_to_the_end() {
        let tools = ToolSet::new(vec![std::sync::Arc::new(FakeTool)]);
        // One round more than the old 32-round cap: a hard limit here would
        // abort a legitimate long task in the middle.
        let rounds = 33;
        let mut scripts = (0..rounds)
            .map(|index| {
                vec![
                    tool_call(
                        &format!("call-{index}"),
                        "fake",
                        json!({ "value": "again" }),
                    ),
                    done(StopReason::ToolUse, 0),
                ]
            })
            .collect::<Vec<_>>();
        scripts.push(vec![text("done"), done(StopReason::Stop, 0)]);
        let provider = ScriptedProvider::new(scripts);

        let result = run(
            &provider,
            &request(),
            &tools,
            &ToolContext::new("/tmp"),
            None,
        )
        .await
        .expect("the loop finishes when the provider stops asking for tools");

        assert_eq!(result.text, "done");
        assert_eq!(provider.requests().len(), rounds + 1);
    }

    #[tokio::test]
    async fn provider_errors_end_the_loop_without_a_second_request() {
        let tools = ToolSet::default();
        let provider = ScriptedProvider::new(vec![vec![StreamEvent::Error {
            message: "boom".to_string(),
            retryable: false,
            retry_after: None,
        }]]);

        let result = run(
            &provider,
            &request(),
            &tools,
            &ToolContext::new("/tmp"),
            None,
        )
        .await
        .unwrap();

        assert!(result.is_error());
        assert_eq!(provider.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_session_receives_assistant_usage_and_tool_entries_in_order() {
        use std::path::Path;

        let tools = ToolSet::new(vec![std::sync::Arc::new(FakeTool)]);
        let provider = ScriptedProvider::new(vec![
            vec![
                tool_call("call-a", "fake", json!({ "value": "first" })),
                done(StopReason::ToolUse, 5),
            ],
            vec![text("done"), done(StopReason::Stop, 7)],
        ]);

        let mut request = request();
        request.tools = declarations(&tools);
        let mut session = Session::in_memory(Path::new("/tmp"), Some("sess-1")).unwrap();

        let result = run(
            &provider,
            &request,
            &tools,
            &ToolContext::new("/tmp"),
            Some(&mut session),
        )
        .await
        .unwrap();
        assert_eq!(result.usage.input, 12);

        // assistant, toolResult, assistant
        let entries = session.entries();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.entry_type.as_str())
                .collect::<Vec<_>>(),
            ["message", "message", "message"]
        );
        for pair in entries.windows(2) {
            assert_eq!(pair[1].parent_id.as_deref(), Some(pair[0].id.as_str()));
        }

        match entries[0].message().unwrap() {
            SessionMessage::Assistant {
                content,
                stop_reason,
                usage,
                provider,
                model,
                ..
            } => {
                assert_eq!(stop_reason, "toolUse");
                assert_eq!(provider, "faux");
                assert_eq!(model, "faux");
                assert_eq!(usage.input, 5);
                assert!(matches!(
                    content.as_slice(),
                    [ContentBlock::ToolCall { name, .. }] if name == "fake"
                ));
            }
            other => panic!("expected an assistant message, got {other:?}"),
        }

        match entries[1].message().unwrap() {
            SessionMessage::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } => {
                assert_eq!(tool_call_id, "call-a");
                assert!(!is_error);
                assert_eq!(content, vec![ContentBlock::text("first")]);
            }
            other => panic!("expected a tool result, got {other:?}"),
        }

        match entries[2].message().unwrap() {
            SessionMessage::Assistant { usage, .. } => assert_eq!(usage.input, 7),
            other => panic!("expected an assistant message, got {other:?}"),
        }

        // Totals come from the assistant messages, not from a separate entry.
        assert_eq!(session.usage().input, 12);
    }

    #[tokio::test]
    async fn a_provider_error_is_persisted_before_the_loop_returns() {
        use std::path::Path;

        let provider = ScriptedProvider::new(vec![vec![
            text("partial"),
            StreamEvent::Error {
                message: "boom".to_string(),
                retryable: false,
                retry_after: None,
            },
        ]]);

        let mut session = Session::in_memory(Path::new("/tmp"), Some("sess-2")).unwrap();
        let result = run(
            &provider,
            &request(),
            &ToolSet::default(),
            &ToolContext::new("/tmp"),
            Some(&mut session),
        )
        .await
        .unwrap();

        assert!(result.is_error());
        assert_eq!(session.entries().len(), 1);
        match session.entries()[0].message().unwrap() {
            SessionMessage::Assistant {
                stop_reason,
                error_message,
                content,
                ..
            } => {
                assert_eq!(stop_reason, "error");
                assert_eq!(error_message.as_deref(), Some("boom"));
                assert_eq!(content, vec![ContentBlock::text("partial")]);
            }
            other => panic!("expected an assistant message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_stream_without_a_terminal_event_is_an_error() {
        let err = turn(vec![StreamEvent::TextDelta {
            index: 0,
            delta: "partial".to_string(),
        }])
        .await
        .unwrap_err();

        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("without a Done or Error event"));
    }
    fn retryable_error(message: &str) -> StreamEvent {
        StreamEvent::Error {
            message: message.to_string(),
            retryable: true,
            retry_after: None,
        }
    }

    fn fast_retry(max_retries: usize) -> RetrySettings {
        RetrySettings {
            enabled: true,
            max_retries,
            base_delay_ms: 0,
            max_agent_delay_ms: 60_000,
        }
    }

    #[tokio::test]
    async fn retryable_failures_are_retried_and_only_the_recovery_is_persisted() {
        use std::path::Path;

        let provider = ScriptedProvider::new(vec![
            vec![text("partial"), retryable_error("overloaded")],
            vec![text("recovered"), done(StopReason::Stop, 7)],
        ]);
        let mut request = request();
        request.retry = fast_retry(3);
        let mut session = Session::in_memory(Path::new("/tmp"), Some("retry-1")).unwrap();

        let result = run(
            &provider,
            &request,
            &ToolSet::default(),
            &ToolContext::new("/tmp"),
            Some(&mut session),
        )
        .await
        .unwrap();

        assert_eq!(result.text, "recovered");
        assert_eq!(result.usage.input, 7);
        assert!(!result.is_error());
        assert_eq!(provider.requests().len(), 2);

        let entries = session.entries();
        assert_eq!(entries.len(), 1, "the failed attempt is not persisted");
        match entries[0].message().unwrap() {
            SessionMessage::Assistant {
                content,
                stop_reason,
                error_message,
                ..
            } => {
                assert_eq!(stop_reason, "stop");
                assert!(error_message.is_none());
                assert_eq!(content.as_slice(), [ContentBlock::text("recovered")]);
            }
            other => panic!("expected one assistant message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn exhausting_max_retries_returns_the_final_provider_error() {
        let provider = ScriptedProvider::new(vec![vec![retryable_error("still down")]]);
        let mut request = request();
        request.retry = fast_retry(2);

        let result = run_turn(&provider, &request).await.unwrap();

        assert!(result.is_error());
        assert_eq!(result.error_message.as_deref(), Some("still down"));
        assert_eq!(provider.requests().len(), 3, "initial plus two retries");
    }

    #[tokio::test]
    async fn disabled_retry_fails_without_a_second_provider_call() {
        let provider = ScriptedProvider::new(vec![
            vec![retryable_error("overloaded")],
            vec![text("should not run"), done(StopReason::Stop, 0)],
        ]);
        let mut request = request();
        request.retry = RetrySettings {
            enabled: false,
            ..fast_retry(3)
        };

        let result = run_turn(&provider, &request).await.unwrap();

        assert!(result.is_error());
        assert_eq!(provider.requests().len(), 1);
    }

    #[tokio::test]
    async fn cancellation_aborts_a_retry_backoff_promptly() {
        let provider = ScriptedProvider::new(vec![
            vec![retryable_error("overloaded")],
            vec![text("should not run"), done(StopReason::Stop, 0)],
        ]);
        let mut request = request();
        request.retry = RetrySettings {
            enabled: true,
            max_retries: 3,
            base_delay_ms: 30_000,
            max_agent_delay_ms: 60_000,
        };

        let token = CancellationToken::new();
        let canceller = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(25)).await;
            canceller.cancel();
        });

        let started = Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            run_turn_with_cancel(&provider, &request, Some(token)),
        )
        .await
        .expect("cancellation must interrupt the backoff")
        .unwrap();

        assert_eq!(result.stop_reason, Some(StopReason::Aborted));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(provider.requests().len(), 1);
    }
    #[tokio::test]
    async fn retry_after_overrides_the_exponential_backoff() {
        let provider = ScriptedProvider::new(vec![
            vec![StreamEvent::Error {
                message: "slow down".to_string(),
                retryable: true,
                retry_after: Some(Duration::from_millis(0)),
            }],
            vec![text("recovered"), done(StopReason::Stop, 0)],
        ]);
        let mut request = request();
        request.retry = RetrySettings {
            enabled: true,
            max_retries: 1,
            base_delay_ms: 60_000,
            max_agent_delay_ms: 60_000,
        };

        let result = tokio::time::timeout(Duration::from_secs(1), run_turn(&provider, &request))
            .await
            .expect("Retry-After must override the base delay")
            .unwrap();

        assert_eq!(result.text, "recovered");
        assert_eq!(provider.requests().len(), 2);
    }
}
