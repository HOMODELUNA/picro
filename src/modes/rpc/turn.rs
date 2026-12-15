//! One RPC turn: append the prompt, stream events, and settle.
//!
//! This mirrors the interactive loop without a terminal: the same
//! [`PreparedBase`] state, the same agent entry point, and the same cancellation
//! token that also stops provider streaming and tool processes.

use serde_json::json;

use crate::agent::{self, Observer};
use crate::error::AppError;
use crate::modes::records::{EventSink, RecordWriter};
use crate::modes::setup::{self, UserMessage};
use crate::provider::ChatRequest;
use crate::provider::{Message, Provider, StopReason};
use crate::session::{self, Session};
use crate::tools::{ToolContext, ToolSet};

use tokio_util::sync::CancellationToken;

/// How a turn ended.
pub enum TurnOutcome {
    /// The agent finished; the result carries the stop reason and any error.
    Completed,
    /// `abort` cancelled the turn; `agent_end` was still emitted.
    Aborted,
}

/// Run one turn for `message`, emitting the pi event sequence.
///
/// Agent failures are reported through the event stream (a terminal `message_end`
/// with an error stop reason), not as an `Err`: only a broken output stream
/// returns `Err` here, matching RPC's "the response is not the result" rule.
#[allow(clippy::too_many_arguments)]
pub async fn run_turn(
    request: &mut ChatRequest,
    session: &mut Session,
    system_prompt: &str,
    provider: &dyn Provider,
    tools: &ToolSet,
    context: &ToolContext,
    out: &dyn RecordWriter,
    message: &str,
    cancel: CancellationToken,
) -> Result<TurnOutcome, AppError> {
    let timestamp = session::now_ms();
    session.append_user_at(message, timestamp)?;
    request.messages.push(Message::User {
        content: message.to_string(),
    });

    let mut context = context.clone();
    context.cancel = Some(cancel.clone());

    let sink = EventSink::new(
        out,
        &*request,
        vec![UserMessage {
            content: message.to_string(),
            timestamp,
        }],
    );
    sink.emit(json!({ "type": "agent_start" }));

    // Touch the sink as an observer so the lifetime of the borrow is explicit.
    let observer: &dyn Observer = &sink;
    // `abort` cancels the token; dropping the agent future is what actually
    // stops provider streaming and tool processes, exactly as in the UI.
    let outcome = {
        let mut work = Box::pin(agent::run_with_observer_cancel(
            provider,
            &*request,
            tools,
            &context,
            Some(&mut *session),
            Some(observer),
            Some(cancel.clone()),
        ));
        tokio::select! {
            result = &mut work => Some(result),
            () = cancel.cancelled() => None,
        }
    };

    let Some(result) = outcome else {
        sink.fail_turn(&AppError::interrupted("aborted"));
        session.refresh_projection();
        request.messages = setup::conversation_messages(system_prompt, session.history().to_vec());
        sink.check()?;
        return Ok(TurnOutcome::Aborted);
    };

    match &result {
        Ok(assistant) => {
            sink.agent_end();
            let aborted = assistant.stop_reason == Some(StopReason::Aborted);
            // The request is rebuilt from the session, which already repairs an
            // interrupted tool call, so the next turn always sends a valid
            // conversation.
            session.refresh_projection();
            request.messages =
                setup::conversation_messages(system_prompt, session.history().to_vec());
            sink.check()?;
            if aborted {
                Ok(TurnOutcome::Aborted)
            } else {
                Ok(TurnOutcome::Completed)
            }
        }
        Err(err) => {
            sink.fail_turn(err);
            sink.agent_end();
            request.messages =
                setup::conversation_messages(system_prompt, session.history().to_vec());
            sink.check()?;
            Ok(TurnOutcome::Completed)
        }
    }
}
