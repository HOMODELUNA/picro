//! Provider seam: turns a model request into a stream of normalized
//! [`StreamEvent`]s (spec sections 6.4–6.6).
//!
//! The provider layer is deliberately independent of the agent loop, sessions,
//! and the TUI. Callers pass in
//!
//! - the selected [`Model`] with its resolved [`Credentials`],
//! - the conversation as provider-neutral [`Message`]s,
//! - the tool declarations to advertise,
//! - the thinking level for this turn,
//!
//! and receive an [`EventStream`]. Failures that happen before the request is
//! sent (for example an invalid `baseUrl`) are [`AppError`]s; network, HTTP, and
//! stream failures are reported as [`StreamEvent::Error`] so the caller has a
//! single way to consume a turn.
//!
//! v1 implements only `openai-completions`; [`HttpProvider`] is the concrete
//! entry point. Additional wire APIs plug in behind the same request/event
//! types.

pub mod http;
mod openai;
pub mod retry;
pub mod sse;

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures::Stream;
use serde_json::Value;

use crate::config::auth::Credentials;
use crate::config::settings::RetrySettings;
use crate::error::AppError;
use crate::model::{Model, ThinkingLevel};

pub use http::HttpProvider;
pub use sse::SseDecoder;

/// A boxed stream of normalized provider events.
pub type EventStream = Pin<Box<dyn Stream<Item = StreamEvent> + Send + 'static>>;

/// The replaceable provider seam.
///
/// The agent loop depends on this trait only, so tests can inject scripted
/// [`StreamEvent`]s without touching the network. Configuration problems are
/// [`AppError`]s; everything that happens after the request is sent arrives as
/// [`StreamEvent::Error`].
pub trait Provider: Send + Sync {
    fn stream<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> Pin<Box<dyn Future<Output = Result<EventStream, AppError>> + Send + 'a>>;
}

/// Why the provider stopped generating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Stop,
    Length,
    ToolUse,
    Error,
    Aborted,
}

impl StopReason {
    /// The value used in session files and the JSON protocol.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::ToolUse => "toolUse",
            Self::Error => "error",
            Self::Aborted => "aborted",
        }
    }
}

/// Token accounting for one assistant response.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total_tokens: u64,
}

/// Normalized streaming event (spec section 6.6).
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Start,
    TextDelta {
        index: usize,
        delta: String,
    },
    TextEnd {
        index: usize,
        text: String,
    },
    ThinkingDelta {
        index: usize,
        delta: String,
    },
    ThinkingEnd {
        index: usize,
        thinking: String,
        signature: Option<String>,
    },
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallDelta {
        index: usize,
        delta: String,
    },
    ToolCallEnd {
        index: usize,
        id: String,
        name: String,
        arguments: Value,
    },
    Done {
        stop_reason: StopReason,
        usage: Usage,
        response_model: Option<String>,
    },
    Error {
        message: String,
        retryable: bool,
        /// Provider-requested backoff from a `Retry-After` header, if any.
        retry_after: Option<Duration>,
    },
}

impl StreamEvent {
    /// Whether the event terminates the stream.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Error { .. })
    }
}

/// A provider-neutral conversation message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    System {
        content: String,
    },
    User {
        content: String,
    },
    Assistant {
        content: Option<String>,
        tool_calls: Vec<ToolCall>,
    },
    ToolResult {
        tool_call_id: String,
        name: String,
        content: String,
        /// Whether the tool reported a failure (spec sections 7.1 and 10.4).
        /// The OpenAI wire format does not carry this field.
        is_error: bool,
    },
}

/// A tool call, as produced by the model or replayed from a session.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Always a JSON object once produced by the stream mapper.
    pub arguments: Value,
}

/// A tool advertised to the provider.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDeclaration {
    pub name: String,
    /// Short summary for the system prompt's `<tools>` section; not sent to
    /// providers.
    pub summary: String,
    /// Long description sent in the provider's tool declaration.
    pub description: String,
    pub parameters: Value,
}

/// One provider request.
#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: Model,
    pub credentials: Credentials,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDeclaration>,
    pub thinking: ThinkingLevel,
    /// Transient retry policy for this request (spec section 6.7).
    pub retry: RetrySettings,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_provider_satisfies_the_seam() {
        fn assert_provider<T: Provider>() {}
        assert_provider::<HttpProvider>();
    }

    #[test]
    fn stop_reasons_match_the_session_names() {
        assert_eq!(StopReason::Stop.as_str(), "stop");
        assert_eq!(StopReason::Length.as_str(), "length");
        assert_eq!(StopReason::ToolUse.as_str(), "toolUse");
        assert_eq!(StopReason::Error.as_str(), "error");
        assert_eq!(StopReason::Aborted.as_str(), "aborted");
    }

    #[test]
    fn terminal_events_are_done_and_error() {
        assert!(
            StreamEvent::Done {
                stop_reason: StopReason::Stop,
                usage: Usage::default(),
                response_model: None,
            }
            .is_terminal()
        );
        assert!(
            StreamEvent::Error {
                message: "boom".into(),
                retryable: false,
                retry_after: None,
            }
            .is_terminal()
        );
        assert!(
            !StreamEvent::TextDelta {
                index: 0,
                delta: "x".into(),
            }
            .is_terminal()
        );
    }
}
