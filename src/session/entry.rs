//! pi v3 session entry shapes (spec section 10.3/10.4).
//!
//! Every entry is one JSON object per line. The [`Entry`] wrapper keeps the
//! common `type`/`id`/`parentId`/`timestamp` fields typed and stores the
//! type-specific members in a JSON map, so unknown entry types and unknown
//! message roles survive a read/write round trip instead of failing the whole
//! file.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::model::Cost;
use crate::provider::{ToolCall, ToolDeclaration, Usage};

/// Version written to new session headers.
pub const SESSION_VERSION: u32 = 3;

/// First line of a session file (spec section 10.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionHeader {
    #[serde(rename = "type")]
    pub entry_type: String,
    #[serde(default)]
    pub version: u32,
    pub id: String,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub cwd: String,
    /// Written by pi when a session was forked; accepted but never produced by
    /// picro.
    #[serde(
        rename = "parentSession",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_session: Option<String>,
}

impl SessionHeader {
    pub fn new(
        id: impl Into<String>,
        cwd: impl Into<String>,
        timestamp: impl Into<String>,
    ) -> Self {
        Self {
            entry_type: "session".to_string(),
            version: SESSION_VERSION,
            id: id.into(),
            timestamp: timestamp.into(),
            cwd: cwd.into(),
            parent_session: None,
        }
    }

    /// Whether this value is a usable session header.
    pub fn is_valid(&self) -> bool {
        self.entry_type == "session" && !self.id.is_empty()
    }
}

/// One JSONL line after the header.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    #[serde(rename = "type")]
    pub entry_type: String,
    #[serde(default)]
    pub id: String,
    #[serde(rename = "parentId", default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub timestamp: String,
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

impl Entry {
    pub fn new(
        entry_type: impl Into<String>,
        id: impl Into<String>,
        parent_id: Option<String>,
        timestamp: impl Into<String>,
        data: Map<String, Value>,
    ) -> Self {
        Self {
            entry_type: entry_type.into(),
            id: id.into(),
            parent_id,
            timestamp: timestamp.into(),
            data,
        }
    }

    /// The `message` member of a `message` entry, if it parses.
    pub fn message(&self) -> Option<SessionMessage> {
        if self.entry_type != "message" {
            return None;
        }
        let value = self.data.get("message")?;
        serde_json::from_value(value.clone()).ok()
    }
}

/// A content block inside an assistant or tool-result message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ContentBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    #[serde(rename = "toolCall")]
    ToolCall {
        id: String,
        name: String,
        #[serde(default)]
        arguments: Value,
    },
    /// Blocks picro does not model (images, provider-specific payloads).
    #[serde(other)]
    Unknown,
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn thinking(thinking: impl Into<String>) -> Self {
        Self::Thinking {
            thinking: thinking.into(),
            signature: None,
        }
    }

    pub fn tool_call(call: &ToolCall) -> Self {
        Self::ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        }
    }
}

/// User content is a plain string when picro writes it and an array of blocks
/// when pi (or a future picro) wrote text/image parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UserContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

impl Default for UserContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl UserContent {
    /// The content as blocks: a plain string becomes one text block.
    pub(crate) fn into_blocks(self) -> Vec<ContentBlock> {
        match self {
            Self::Text(text) => vec![ContentBlock::Text { text }],
            Self::Blocks(blocks) => blocks,
        }
    }

    /// Concatenated text of all text blocks.
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Blocks(blocks) => blocks
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect(),
        }
    }
}

/// Token accounting stored in `usage` entries and assistant messages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total_tokens: u64,
    pub cost: SessionCost,
}

/// Cost in USD for one usage record (spec section 10.9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionCost {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
}

impl SessionCost {
    /// Price one usage record with a model's per-million-token cost.
    ///
    /// `models.json` omits cost for many models; missing prices count as zero.
    pub fn priced(cost: &Cost, usage: &Usage) -> Self {
        const PER_MILLION: f64 = 1_000_000.0;
        let price = |tokens: u64, per_million: f64| tokens as f64 * per_million / PER_MILLION;

        let input = price(usage.input, cost.input);
        let output = price(usage.output, cost.output);
        let cache_read = price(usage.cache_read, cost.cache_read);
        let cache_write = price(usage.cache_write, cost.cache_write);
        Self {
            input,
            output,
            cache_read,
            cache_write,
            total: input + output + cache_read + cache_write,
        }
    }

    pub fn add(&mut self, other: &Self) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.total += other.total;
    }
}

impl SessionUsage {
    pub fn from_turn(usage: &Usage, cost: &Cost) -> Self {
        Self {
            input: usage.input,
            output: usage.output,
            cache_read: usage.cache_read,
            cache_write: usage.cache_write,
            total_tokens: usage.total_tokens,
            cost: SessionCost::priced(cost, usage),
        }
    }

    pub fn add(&mut self, other: &Self) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.total_tokens += other.total_tokens;
        self.cost.add(&other.cost);
    }
}

/// One entry of `toolsRemoved`, matching pi's `ToolReference`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionToolRef {
    pub name: String,
}

impl SessionToolRef {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

/// A tool declaration as stored in a `system` message.
///
/// The system prompt's short `summary` is not persisted; only the provider-facing
/// declaration participates in the diff (spec section 10.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub parameters: Value,
}

impl SessionTool {
    pub fn from_declaration(declaration: &ToolDeclaration) -> Self {
        Self {
            name: declaration.name.clone(),
            description: declaration.description.clone(),
            parameters: declaration.parameters.clone(),
        }
    }
}

/// One provider-neutral message as stored in the session (spec section 10.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role")]
pub enum SessionMessage {
    #[serde(rename = "user")]
    User {
        #[serde(default)]
        content: UserContent,
        #[serde(default)]
        timestamp: i64,
    },
    #[serde(rename = "assistant")]
    Assistant {
        #[serde(default)]
        content: Vec<ContentBlock>,
        #[serde(default)]
        api: String,
        #[serde(default)]
        provider: String,
        #[serde(default)]
        model: String,
        #[serde(default)]
        usage: SessionUsage,
        #[serde(rename = "stopReason", default)]
        stop_reason: String,
        #[serde(
            rename = "responseModel",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        response_model: Option<String>,
        #[serde(
            rename = "errorMessage",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        error_message: Option<String>,
        #[serde(
            rename = "thinkingLevel",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        thinking_level: Option<String>,
        #[serde(default)]
        timestamp: i64,
    },
    #[serde(rename = "toolResult")]
    ToolResult {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        #[serde(rename = "toolName")]
        tool_name: String,
        #[serde(default)]
        content: Vec<ContentBlock>,
        #[serde(rename = "isError", default)]
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        details: Option<Value>,
        #[serde(default)]
        timestamp: i64,
    },
    /// A `!command` run recorded in the session (pi's `bashExecution`).
    ///
    /// pi stores the command and its output outside the message list the model
    /// reads, unless the run was meant to enter the context. picro does not
    /// project it back into the provider context, but it is part of the
    /// transcript a user sees, so it is read rather than dropped: a session
    /// written by pi would otherwise lose the row.
    #[serde(rename = "bashExecution")]
    BashExecution {
        #[serde(default)]
        command: String,
        #[serde(default)]
        output: String,
        #[serde(rename = "exitCode", default)]
        exit_code: Option<i64>,
        #[serde(default)]
        cancelled: bool,
        #[serde(default)]
        truncated: bool,
        #[serde(rename = "excludeFromContext", default)]
        exclude_from_context: bool,
        #[serde(default)]
        timestamp: i64,
    },
    #[serde(rename = "system")]
    System {
        #[serde(default)]
        content: String,
        #[serde(default)]
        sections: Map<String, Value>,
        #[serde(rename = "toolsAdded", default)]
        tools_added: Vec<SessionTool>,
        #[serde(rename = "toolsRemoved", default)]
        tools_removed: Vec<SessionToolRef>,
        #[serde(default)]
        timestamp: i64,
    },
    /// Roles picro neither writes nor projects into the provider context yet
    /// (`custom`, `hookMessage`, ...). They are tolerated on read.
    #[serde(other)]
    Unknown,
}

impl SessionMessage {
    pub fn user(content: impl Into<String>, timestamp: i64) -> Self {
        Self::User {
            content: UserContent::Text(content.into()),
            timestamp,
        }
    }

    pub fn tool_result(
        tool_call_id: impl Into<String>,
        tool_name: impl Into<String>,
        content: impl Into<String>,
        is_error: bool,
        details: Option<Value>,
        timestamp: i64,
    ) -> Self {
        Self::ToolResult {
            tool_call_id: tool_call_id.into(),
            tool_name: tool_name.into(),
            content: vec![ContentBlock::text(content)],
            is_error,
            details,
            timestamp,
        }
    }

    /// Whether this role is a message a transcript renders.
    ///
    /// A role picro cannot render is not a message a listing counts: the count
    /// a listing shows and the history that opens have to agree.
    pub fn counted(&self) -> bool {
        !matches!(self, Self::System { .. } | Self::Unknown)
    }

    /// Concatenated text of a user message or a text-block message.
    pub fn text(&self) -> Option<String> {
        match self {
            Self::User { content, .. } => Some(content.text()),
            Self::Assistant { content, .. } | Self::ToolResult { content, .. } => Some(
                content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect(),
            ),
            Self::System { .. } | Self::BashExecution { .. } | Self::Unknown => None,
        }
    }
}

/// Section changes in the order [`crate::prompt::sections`] returns them.
#[derive(Debug, Clone, Default)]
pub struct SystemDiff {
    /// Changed sections in prompt order, followed by removed sections; `None`
    /// deletes a section that the provider no longer renders.
    pub sections: Vec<(String, Option<String>)>,
    pub tools_added: Vec<SessionTool>,
    pub tools_removed: Vec<SessionToolRef>,
}

impl SystemDiff {
    pub fn is_empty(&self) -> bool {
        self.sections.is_empty() && self.tools_added.is_empty() && self.tools_removed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn header_matches_the_spec_shape() {
        let header = SessionHeader::new("id-1", "/work", "2026-01-01T00:00:00.000Z");
        assert_eq!(
            serde_json::to_value(&header).unwrap(),
            json!({
                "type": "session",
                "version": 3,
                "id": "id-1",
                "timestamp": "2026-01-01T00:00:00.000Z",
                "cwd": "/work"
            })
        );
        assert!(header.is_valid());
    }

    #[test]
    fn parent_session_is_accepted_but_not_written() {
        let header: SessionHeader = serde_json::from_value(json!({
            "type": "session",
            "version": 3,
            "id": "id-1",
            "timestamp": "2026-01-01T00:00:00.000Z",
            "cwd": "/work",
            "parentSession": "/other.jsonl"
        }))
        .unwrap();
        assert_eq!(header.parent_session.as_deref(), Some("/other.jsonl"));
    }

    #[test]
    fn user_messages_accept_strings_and_blocks() {
        let text: SessionMessage =
            serde_json::from_value(json!({ "role": "user", "content": "hi", "timestamp": 1 }))
                .unwrap();
        assert_eq!(text.text().as_deref(), Some("hi"));

        let blocks: SessionMessage = serde_json::from_value(json!({
            "role": "user",
            "content": [{ "type": "text", "text": "a" }, { "type": "image", "data": "…" }],
            "timestamp": 1
        }))
        .unwrap();
        assert_eq!(blocks.text().as_deref(), Some("a"));

        assert_eq!(
            serde_json::to_value(SessionMessage::user("hi", 5)).unwrap(),
            json!({ "role": "user", "content": "hi", "timestamp": 5 })
        );
    }

    #[test]
    fn a_bash_execution_message_round_trips() {
        // A `!command` run as pi records it: a role of its own, outside the
        // message list the model reads. Reading it back keeps the row, which is
        // what a session written by pi and reopened in the Web UI depends on.
        let raw = json!({
            "role": "bashExecution",
            "command": "systemctl --failed",
            "output": "1 loaded units listed.\n",
            "exitCode": 0,
            "cancelled": false,
            "truncated": false,
            "timestamp": 1795490051837i64,
            "excludeFromContext": false
        });
        let message: SessionMessage = serde_json::from_value(raw.clone()).unwrap();
        let SessionMessage::BashExecution {
            command,
            output,
            exit_code,
            cancelled,
            exclude_from_context,
            ..
        } = &message
        else {
            panic!("expected a bashExecution message, got {message:?}");
        };
        assert_eq!(command, "systemctl --failed");
        assert!(output.contains("1 loaded units listed."));
        assert_eq!(*exit_code, Some(0));
        assert!(!cancelled);
        assert!(!exclude_from_context);
        // It is transcript, not context: the projection leaves it out.
        assert_eq!(message.text(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), raw);
    }

    #[test]
    fn unknown_message_roles_are_tolerated() {
        let message: SessionMessage =
            serde_json::from_value(json!({ "role": "custom", "content": "x" })).unwrap();
        assert_eq!(message, SessionMessage::Unknown);
    }

    #[test]
    fn cost_is_priced_per_million_tokens() {
        let cost = Cost {
            input: 3.0,
            output: 15.0,
            cache_read: 0.3,
            cache_write: 1.5,
        };
        let usage = Usage {
            input: 1_000_000,
            output: 2_000_000,
            cache_read: 500_000,
            cache_write: 1_000,
            total_tokens: 3_001_000,
        };
        let priced = SessionCost::priced(&cost, &usage);
        assert!((priced.input - 3.0).abs() < 1e-9);
        assert!((priced.output - 30.0).abs() < 1e-9);
        assert!((priced.cache_read - 0.15).abs() < 1e-9);
        assert!((priced.cache_write - 0.0015).abs() < 1e-9);
        assert!((priced.total - 33.1515).abs() < 1e-9);

        let free = SessionCost::priced(&Cost::default(), &usage);
        assert_eq!(free, SessionCost::default());
    }

    #[test]
    fn usage_adds_every_field() {
        let mut total = SessionUsage::from_turn(
            &Usage {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
                total_tokens: 10,
            },
            &Cost::default(),
        );
        total.add(&SessionUsage::from_turn(
            &Usage {
                input: 5,
                output: 6,
                cache_read: 7,
                cache_write: 8,
                total_tokens: 26,
            },
            &Cost::default(),
        ));
        assert_eq!(total.input, 6);
        assert_eq!(total.output, 8);
        assert_eq!(total.cache_read, 10);
        assert_eq!(total.cache_write, 12);
        assert_eq!(total.total_tokens, 36);
    }
}
