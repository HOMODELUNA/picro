//! Server-sent events: framing and the pi-web wire event shape.
//!
//! pi-web's browser reads `data: {json}\n\n` frames and nothing else, so the
//! framing lives here and every event is a JSON object with a `type` field.
//! [`wire_event`] translates the records the control layer writes — which are
//! pi's own event vocabulary — into the subset pi-web consumes.

use std::time::Duration;

use serde_json::{Map, Value, json};

/// How often an idle event stream sends `{"type":"heartbeat"}`.
///
/// pi-web uses 30 seconds; a proxy in front of picro commonly closes an idle
/// connection at 60, so this leaves room for one missed beat.
pub const HEARTBEAT: Duration = Duration::from_secs(30);

/// The heartbeat interval for this process.
///
/// `PICRO_WEB_HEARTBEAT_MS` overrides it so an end-to-end test can observe a
/// beat without waiting the production interval; a value that is absent, not a
/// number, or below a millisecond keeps [`HEARTBEAT`].
pub fn heartbeat_interval() -> Duration {
    match std::env::var("PICRO_WEB_HEARTBEAT_MS") {
        Ok(value) => match value.parse::<u64>() {
            Ok(ms) if ms > 0 => Duration::from_millis(ms),
            _ => HEARTBEAT,
        },
        Err(_) => HEARTBEAT,
    }
}

/// Record types pi-web never reads.
///
/// They carry data the browser rebuilds from other events (`turn_*`) or a whole
/// appended entry (`entry_appended`).
const OMITTED: &[&str] = &["turn_start", "turn_end", "entry_appended"];

/// Translate one control-layer record into the event pi-web's page expects.
///
/// Returns `None` for a record the browser would ignore: dropping it here saves
/// the bandwidth and keeps the stream's vocabulary to what the client parses.
pub fn wire_event(record: Value) -> Option<Value> {
    let kind = record.get("type").and_then(Value::as_str)?;
    if OMITTED.contains(&kind) {
        return None;
    }

    match kind {
        // The session header is a record, not an event: pi-web learns the id
        // from `connected` and the sessions API.
        "session" => None,
        // `agent_end` carries every message of the run. The browser rebuilds
        // them from the `message_*` events it already received, and the array
        // repeats whole tool results — a single `read` of a large file would
        // cross the wire twice.
        "agent_end" => Some(json!({ "type": "agent_end" })),
        // A `!command` run reports pi's `bash_execution_update`, which pi-web's
        // page does not read; its `bash_output` shape is what the page renders a
        // shell result from. The record already carries the whole output, so the
        // translation is a rename and a field pick.
        "bash_execution_update" => Some(json!({
            "type": "bash_output",
            "command": record.get("command").cloned().unwrap_or(Value::Null),
            "output": record.get("delta").cloned().unwrap_or(Value::Null),
            "exitCode": record.get("exitCode").cloned().unwrap_or(Value::Null),
            "cancelled": record.get("cancelled").cloned().unwrap_or(json!(false)),
        })),
        // Everything else is an event pi-web's reducer already understands.
        _ => Some(record),
    }
}

/// One `data:` frame.
///
/// The payload is compact JSON on a single line: a literal newline inside a
/// frame would split it, and `serde_json` escapes any newline in a string.
pub fn frame(event: &Value) -> String {
    format!("data: {event}\n\n")
}

/// The comment line that opens a stream.
///
/// A proxy that buffers until it has a body would otherwise hold the response
/// head back until the first real event, which for an idle session is the
/// heartbeat 30 seconds later.
pub fn opening_comment() -> String {
    ": picro\n\n".to_string()
}

/// The first event of every stream, as pi-web's page expects it.
pub fn connected(session_id: &str, is_streaming: bool) -> Value {
    json!({
        "type": "connected",
        "sessionId": session_id,
        "isStreaming": is_streaming,
        // picro has no extension system, so no dialog can be pending.
        "pendingExtensionUiIds": [],
    })
}

/// Stamp an event with its position in the session's stream.
///
/// `seq` lets a reconnecting client tell what it already applied, and
/// `sessionId` labels events that reached a debug log.
pub fn stamp(mut event: Value, session_id: &str, seq: u64) -> Value {
    if let Value::Object(map) = &mut event {
        let mut stamped = Map::with_capacity(map.len() + 2);
        stamped.insert("seq".to_string(), json!(seq));
        stamped.insert("sessionId".to_string(), json!(session_id));
        stamped.append(map);
        return Value::Object(stamped);
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_single_line_data_events() {
        let text = frame(&json!({ "type": "heartbeat" }));
        assert_eq!(text, "data: {\"type\":\"heartbeat\"}\n\n");
        assert_eq!(text.matches('\n').count(), 2);
    }

    #[test]
    fn a_newline_inside_the_payload_stays_escaped() {
        let text = frame(&json!({ "type": "prompt_error", "errorMessage": "a\nb" }));
        assert_eq!(text.matches('\n').count(), 2, "{text}");
        assert!(text.contains("a\\nb"));
    }

    #[test]
    fn the_opening_comment_is_not_an_event() {
        assert_eq!(opening_comment(), ": picro\n\n");
    }

    #[test]
    fn connected_names_the_session_and_never_reports_a_pending_dialog() {
        let event = connected("session-1", true);
        assert_eq!(event["type"], json!("connected"));
        assert_eq!(event["sessionId"], json!("session-1"));
        assert_eq!(event["isStreaming"], json!(true));
        assert_eq!(event["pendingExtensionUiIds"], json!([]));
    }

    #[test]
    fn pi_web_never_sees_the_records_it_ignores() {
        for kind in ["turn_start", "turn_end", "entry_appended", "session"] {
            assert_eq!(wire_event(json!({ "type": kind })), None, "{kind}");
        }
    }

    #[test]
    fn a_shell_result_becomes_the_bash_output_event_the_page_reads() {
        let record = json!({
            "type": "bash_execution_update",
            "id": "b1",
            "delta": "hello\n",
            "command": "echo hello",
            "exitCode": 0,
            "cancelled": false,
        });
        let event = wire_event(record).expect("kept");
        assert_eq!(event["type"], json!("bash_output"));
        assert_eq!(event["command"], json!("echo hello"));
        assert_eq!(event["output"], json!("hello\n"));
        assert_eq!(event["exitCode"], json!(0));
    }

    #[test]
    fn agent_end_drops_the_repeated_message_array() {
        let record = json!({
            "type": "agent_end",
            "messages": [{ "role": "assistant", "content": "hi" }],
            "willRetry": false,
        });
        let event = wire_event(record).expect("kept");
        assert_eq!(event, json!({ "type": "agent_end" }));
    }

    #[test]
    fn other_events_pass_through_unchanged() {
        let record = json!({ "type": "agent_settled", "aborted": true });
        assert_eq!(wire_event(record.clone()), Some(record));

        let record = json!({ "type": "tool_execution_start", "toolCallId": "c1" });
        assert_eq!(wire_event(record.clone()), Some(record));
    }

    #[test]
    fn a_record_without_a_type_is_not_an_event() {
        assert_eq!(wire_event(json!({ "message": "x" })), None);
    }

    #[test]
    fn stamping_puts_the_sequence_first() {
        let event = stamp(json!({ "type": "agent_start" }), "s1", 7);
        assert_eq!(event["seq"], json!(7));
        assert_eq!(event["sessionId"], json!("s1"));
        assert_eq!(event["type"], json!("agent_start"));
    }
}
