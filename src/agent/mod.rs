//! One agent turn over the provider seam (spec section 7.1).
//!
//! This ticket implements the text-only case: the request advertises no tools,
//! the stream is consumed into an extensible [`AssistantResult`], and no
//! session entries are written. The tool loop arrives with later tickets.

use std::collections::BTreeMap;

use futures::StreamExt;

use crate::error::AppError;
use crate::provider::{ChatRequest, Provider, StopReason, StreamEvent, ToolCall, Usage};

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
    /// Completed tool calls. Always empty for a text-only turn.
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub stop_reason: Option<StopReason>,
    /// Provider-reported failure, kept on the message per spec section 13.1.
    pub error_message: Option<String>,
}

impl AssistantResult {
    /// Whether the turn failed at the provider.
    pub fn is_error(&self) -> bool {
        self.error_message.is_some() || self.stop_reason == Some(StopReason::Error)
    }
}

/// Estimate tokens for context accounting, not billing (spec section 7.3).
///
/// `tokens(message) = ceil(chars / 4)`.
pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// Consume one provider stream into an [`AssistantResult`].
///
/// A provider-level failure is reported through `error_message` so the caller
/// can apply the spec's output rules. Structural problems (a tool call without
/// tools, or a stream that ends without `Done`/`Error`) are [`AppError`]s.
pub async fn run_turn(
    provider: &dyn Provider,
    request: &ChatRequest,
) -> Result<AssistantResult, AppError> {
    let mut stream = provider.stream(request).await?;

    let mut text_blocks: BTreeMap<usize, String> = BTreeMap::new();
    let mut thinking_blocks: BTreeMap<usize, String> = BTreeMap::new();
    let mut tool_calls: Vec<ToolCall> = Vec::new();
    let mut usage = Usage::default();
    let mut stop_reason = None;
    let mut error_message = None;
    let mut finished = false;

    while let Some(event) = stream.next().await {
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
                ..
            } => {
                stop_reason = Some(reason);
                usage = turn_usage;
                finished = true;
                break;
            }
            StreamEvent::Error { message, .. } => {
                error_message = Some(message);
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

    if !tool_calls.is_empty() || stop_reason == Some(StopReason::ToolUse) {
        return Err(AppError::runtime(
            "provider requested a tool call but no tools are registered in this build",
        ));
    }

    let text = text_blocks.into_values().collect();
    let thinking = thinking_blocks.into_values().collect();

    if error_message.is_none() && stop_reason == Some(StopReason::Error) {
        error_message = Some("provider reported an error".to_string());
    }

    Ok(AssistantResult {
        text,
        thinking,
        tool_calls,
        usage,
        stop_reason,
        error_message,
    })
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::config::auth::Credentials;
    use crate::model::{Api, Compat, Cost, Model, ThinkingLevel};
    use crate::provider::{EventStream, Message};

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
        }
    }

    async fn turn(events: Vec<StreamEvent>) -> Result<AssistantResult, AppError> {
        run_turn(&FauxProvider::new(events), &request()).await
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
        }])
        .await
        .unwrap();

        assert_eq!(result.error_message.as_deref(), Some("boom"));
        assert!(result.is_error());
    }

    #[tokio::test]
    async fn tool_calls_are_rejected_without_a_tool_loop() {
        let err = turn(vec![
            StreamEvent::ToolCallEnd {
                index: 0,
                id: "call-1".to_string(),
                name: "read".to_string(),
                arguments: json!({ "path": "a.txt" }),
            },
            StreamEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: Usage::default(),
                response_model: None,
            },
        ])
        .await
        .unwrap_err();

        assert_eq!(err.exit_code(), 1);
        assert!(err.to_string().contains("no tools are registered"));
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
}
