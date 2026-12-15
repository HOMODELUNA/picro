//! OpenAI Chat Completions request building and stream mapping
//! (spec sections 6.4 and 6.5).

use serde_json::{Map, Value, json};

use crate::model::{Compat, Model, ThinkingLevel};
use crate::provider::{
    ChatRequest, Message, StopReason, StreamEvent, ToolCall, ToolDeclaration, Usage,
};

/// Content block index of the first `TextDelta`/`ThinkingDelta`.
const FIRST_BLOCK_INDEX: usize = 0;

/// Build the JSON body of a `/chat/completions` request.
pub fn request_body(request: &ChatRequest) -> Value {
    let model = &request.model;
    let mut body = Map::new();

    // Sampling parameters come first so structural fields always win.
    merge_sampling_params(&mut body, model, request.thinking);

    body.insert("model".to_string(), json!(model.id));
    body.insert(
        "messages".to_string(),
        Value::Array(
            request
                .messages
                .iter()
                .map(|message| message_json(message, &model.compat))
                .collect(),
        ),
    );

    if !request.tools.is_empty() {
        body.insert(
            "tools".to_string(),
            Value::Array(request.tools.iter().map(tool_json).collect()),
        );
    }

    body.insert("stream".to_string(), json!(true));
    if model.compat.supports_usage_in_streaming != Some(false) {
        body.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }

    body.insert(
        max_tokens_field(&model.compat).to_string(),
        json!(model.max_tokens),
    );

    apply_thinking(&mut body, model, request.thinking);

    Value::Object(body)
}

fn max_tokens_field(compat: &Compat) -> &'static str {
    match compat.max_tokens_field.as_deref() {
        Some("max_completion_tokens") => "max_completion_tokens",
        _ => "max_tokens",
    }
}

fn merge_sampling_params(body: &mut Map<String, Value>, model: &Model, level: ThinkingLevel) {
    if let Some(Value::Object(params)) = &model.sampling_params {
        for (key, value) in params {
            body.insert(key.clone(), value.clone());
        }
    }
    if let Some(Value::Object(by_level)) = &model.sampling_params_by_thinking_level {
        if let Some(Value::Object(params)) = by_level.get(level.as_str()) {
            for (key, value) in params {
                body.insert(key.clone(), value.clone());
            }
        }
    }
}

/// The provider-specific value for a thinking level.
///
/// `off` and non-reasoning models send nothing; a `thinkingLevelMap` entry
/// replaces the level name, and `null` disables that level.
fn thinking_value(model: &Model, level: ThinkingLevel) -> Option<String> {
    if level == ThinkingLevel::Off || !model.reasoning {
        return None;
    }
    match model.thinking_level_map.get(level.as_str()) {
        Some(mapped) => mapped.clone(),
        None => Some(level.as_str().to_string()),
    }
}

fn apply_thinking(body: &mut Map<String, Value>, model: &Model, level: ThinkingLevel) {
    let Some(value) = thinking_value(model, level) else {
        return;
    };

    match model.compat.thinking_format.as_deref() {
        Some("openai") => {
            body.insert("reasoning_effort".to_string(), json!(value));
        }
        Some("openrouter") => {
            body.insert("reasoning".to_string(), json!({ "effort": value }));
        }
        Some("deepseek") => {
            body.insert("thinking".to_string(), json!({ "type": "enabled" }));
            body.insert("reasoning_effort".to_string(), json!(value));
        }
        Some("qwen") => {
            body.insert("enable_thinking".to_string(), json!(true));
        }
        Some("zai") => {
            body.insert("thinking".to_string(), json!({ "type": "enabled" }));
        }
        _ => {}
    }
}

fn message_json(message: &Message, compat: &Compat) -> Value {
    match message {
        Message::System { content } => {
            let role = if compat.supports_developer_role == Some(true) {
                "developer"
            } else {
                "system"
            };
            json!({ "role": role, "content": content })
        }
        Message::User { content } => json!({ "role": "user", "content": content }),
        Message::Assistant {
            content,
            tool_calls,
        } => {
            let mut object = Map::new();
            object.insert("role".to_string(), json!("assistant"));
            match content {
                Some(text) => {
                    object.insert("content".to_string(), json!(text));
                }
                None if compat.requires_non_null_assistant_content == Some(true) => {
                    object.insert("content".to_string(), json!(""));
                }
                None => {}
            }
            if !tool_calls.is_empty() {
                object.insert(
                    "tool_calls".to_string(),
                    Value::Array(tool_calls.iter().map(tool_call_json).collect()),
                );
            }
            Value::Object(object)
        }
        // `is_error` is internal state; the wire format has no such field.
        Message::ToolResult {
            tool_call_id,
            name,
            content,
            ..
        } => {
            let mut object = Map::new();
            object.insert("role".to_string(), json!("tool"));
            object.insert("tool_call_id".to_string(), json!(tool_call_id));
            object.insert("content".to_string(), json!(content));
            if compat.requires_tool_result_name == Some(true) {
                object.insert("name".to_string(), json!(name));
            }
            Value::Object(object)
        }
    }
}

fn tool_call_json(call: &ToolCall) -> Value {
    json!({
        "id": call.id,
        "type": "function",
        "function": {
            "name": call.name,
            "arguments": arguments_text(&call.arguments),
        },
    })
}

fn arguments_text(arguments: &Value) -> String {
    match arguments {
        Value::Object(_) => arguments.to_string(),
        _ => "{}".to_string(),
    }
}

fn tool_json(tool: &ToolDeclaration) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
        },
    })
}

/// Accumulating state for one assistant content block.
#[derive(Debug)]
struct TextBlock {
    index: usize,
    text: String,
}

#[derive(Debug)]
struct ThinkingBlock {
    index: usize,
    text: String,
}

/// One tool call being assembled across chunks.
#[derive(Debug)]
struct PendingToolCall {
    /// The provider's `tool_calls[].index`.
    provider_index: usize,
    /// The content block index exposed in [`StreamEvent`]s.
    block_index: usize,
    id: String,
    name: String,
    arguments: String,
    started: bool,
}

/// Translates decoded SSE payloads into [`StreamEvent`]s.
#[derive(Debug)]
pub struct StreamMapper {
    started: bool,
    next_index: usize,
    text: Option<TextBlock>,
    thinking: Option<ThinkingBlock>,
    tools: Vec<PendingToolCall>,
    stop_reason: Option<StopReason>,
    usage: Option<Usage>,
    response_model: Option<String>,
    finished: bool,
}

impl Default for StreamMapper {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamMapper {
    pub fn new() -> Self {
        Self {
            started: false,
            next_index: FIRST_BLOCK_INDEX,
            text: None,
            thinking: None,
            tools: Vec::new(),
            stop_reason: None,
            usage: None,
            response_model: None,
            finished: false,
        }
    }

    /// Whether a terminal event (`Done` or `Error`) has been produced.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Translate one SSE `data` payload.
    pub fn process(&mut self, data: &str) -> Vec<StreamEvent> {
        if self.finished {
            return Vec::new();
        }

        let mut events = Vec::new();
        if !self.started {
            self.started = true;
            events.push(StreamEvent::Start);
        }

        let data = data.trim();
        if data == "[DONE]" {
            self.finished = true;
            self.finish(&mut events);
            return events;
        }

        let chunk: Value = match serde_json::from_str(data) {
            Ok(chunk) => chunk,
            Err(err) => {
                self.finished = true;
                events.push(StreamEvent::Error {
                    message: format!("invalid JSON in stream chunk: {err}"),
                    retryable: false,
                    retry_after: None,
                });
                return events;
            }
        };

        if let Some(error) = chunk.get("error").filter(|error| !error.is_null()) {
            self.finished = true;
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("provider reported an error");
            events.push(StreamEvent::Error {
                message: message.to_string(),
                retryable: error_is_retryable(error),
                retry_after: None,
            });
            return events;
        }

        if let Some(model) = chunk.get("model").and_then(Value::as_str) {
            if !model.is_empty() {
                self.response_model = Some(model.to_string());
            }
        }

        if let Some(usage) = chunk.get("usage").filter(|usage| !usage.is_null()) {
            self.usage = Some(parse_usage(usage));
        }

        if let Some(choice) = chunk.pointer("/choices/0") {
            if let Some(delta) = choice.get("delta") {
                self.apply_delta(delta, &mut events);
            }
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                self.stop_reason = Some(stop_reason(reason));
            }
        }

        events
    }

    /// Finish because the stream ended without `[DONE]`.
    pub fn eof(&mut self) -> Vec<StreamEvent> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;

        let mut events = Vec::new();
        if self.stop_reason.is_some() {
            // Some providers omit `[DONE]` but still send a finish reason.
            self.finish(&mut events);
            return events;
        }

        let message = if self.text.is_none()
            && self.thinking.is_none()
            && self.tools.is_empty()
            && !self.started
        {
            "stream ended before any data arrived"
        } else {
            "stream ended before completion"
        };
        events.push(StreamEvent::Error {
            message: message.to_string(),
            retryable: true,
            retry_after: None,
        });
        events
    }

    fn apply_delta(&mut self, delta: &Value, events: &mut Vec<StreamEvent>) {
        let reasoning = delta
            .get("reasoning_content")
            .or_else(|| delta.get("reasoning"))
            .and_then(Value::as_str);
        if let Some(reasoning) = reasoning.filter(|text| !text.is_empty()) {
            let index = self.thinking_index();
            if let Some(block) = self.thinking.as_mut() {
                block.text.push_str(reasoning);
            }
            events.push(StreamEvent::ThinkingDelta {
                index,
                delta: reasoning.to_string(),
            });
        }

        if let Some(content) = delta.get("content").and_then(Value::as_str) {
            if !content.is_empty() {
                let index = self.text_index();
                if let Some(block) = self.text.as_mut() {
                    block.text.push_str(content);
                }
                events.push(StreamEvent::TextDelta {
                    index,
                    delta: content.to_string(),
                });
            }
        }

        if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for tool_call in tool_calls {
                self.apply_tool_call(tool_call, events);
            }
        }
    }

    fn thinking_index(&mut self) -> usize {
        if let Some(block) = &self.thinking {
            return block.index;
        }
        let index = self.allocate_index();
        self.thinking = Some(ThinkingBlock {
            index,
            text: String::new(),
        });
        index
    }

    fn text_index(&mut self) -> usize {
        if let Some(block) = &self.text {
            return block.index;
        }
        let index = self.allocate_index();
        self.text = Some(TextBlock {
            index,
            text: String::new(),
        });
        index
    }

    fn allocate_index(&mut self) -> usize {
        let index = self.next_index;
        self.next_index += 1;
        index
    }

    fn apply_tool_call(&mut self, raw: &Value, events: &mut Vec<StreamEvent>) {
        let Some(provider_index) = raw.get("index").and_then(Value::as_u64) else {
            return;
        };
        let provider_index = provider_index as usize;
        let function = raw.get("function");
        let id = raw.get("id").and_then(Value::as_str).unwrap_or_default();
        let name = function
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let arguments = function
            .and_then(|function| function.get("arguments"))
            .and_then(Value::as_str)
            .unwrap_or_default();

        let position = match self
            .tools
            .iter()
            .position(|tool| tool.provider_index == provider_index)
        {
            Some(position) => position,
            None => {
                let block_index = self.allocate_index();
                self.tools.push(PendingToolCall {
                    provider_index,
                    block_index,
                    id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                    started: false,
                });
                self.tools.len() - 1
            }
        };

        let tool = &mut self.tools[position];
        if tool.id.is_empty() && !id.is_empty() {
            tool.id = id.to_string();
        }
        // Providers stream a name as fragments, but some repeat the full name on
        // every chunk; only genuine fragments extend it.
        if !name.is_empty() && (tool.name.is_empty() || tool.name != name) {
            tool.name.push_str(name);
        }

        // Start the tool call once we have a name or arguments; arguments seen
        // before the name arrives are buffered and replayed as one delta.
        if !tool.started && (!tool.name.is_empty() || !arguments.is_empty()) {
            tool.started = true;
            let block_index = tool.block_index;
            if tool.id.is_empty() {
                tool.id = format!("call_{provider_index}");
            }
            events.push(StreamEvent::ToolCallStart {
                index: block_index,
                id: tool.id.clone(),
                name: tool.name.clone(),
            });
            if !tool.arguments.is_empty() {
                events.push(StreamEvent::ToolCallDelta {
                    index: block_index,
                    delta: std::mem::take(&mut tool.arguments),
                });
            }
        }

        if !arguments.is_empty() {
            tool.arguments.push_str(arguments);
            if tool.started {
                events.push(StreamEvent::ToolCallDelta {
                    index: tool.block_index,
                    delta: arguments.to_string(),
                });
            }
        }
    }

    /// Emit pending block ends and a `Done` (or an `Error` for malformed tool
    /// arguments).
    fn finish(&mut self, events: &mut Vec<StreamEvent>) {
        let mut malformed = false;

        if let Some(block) = self.thinking.take() {
            events.push(StreamEvent::ThinkingEnd {
                index: block.index,
                thinking: block.text,
                signature: None,
            });
        }

        if let Some(block) = self.text.take() {
            events.push(StreamEvent::TextEnd {
                index: block.index,
                text: block.text,
            });
        }

        let had_tool_calls = !self.tools.is_empty();
        for tool in self.tools.drain(..) {
            if !tool.started {
                events.push(StreamEvent::ToolCallStart {
                    index: tool.block_index,
                    id: tool.id.clone(),
                    name: tool.name.clone(),
                });
            }
            let arguments = tool.arguments.trim();
            let arguments = if arguments.is_empty() {
                json!({})
            } else {
                match serde_json::from_str::<Value>(arguments) {
                    Ok(Value::Object(object)) => Value::Object(object),
                    Ok(_) => {
                        events.push(StreamEvent::Error {
                            message: format!(
                                "tool call '{}' arguments are not a JSON object",
                                tool.name
                            ),
                            retryable: false,
                            retry_after: None,
                        });
                        malformed = true;
                        continue;
                    }
                    Err(err) => {
                        events.push(StreamEvent::Error {
                            message: format!(
                                "tool call '{}' arguments are not valid JSON: {err}",
                                tool.name
                            ),
                            retryable: false,
                            retry_after: None,
                        });
                        malformed = true;
                        continue;
                    }
                }
            };
            events.push(StreamEvent::ToolCallEnd {
                index: tool.block_index,
                id: tool.id,
                name: tool.name,
                arguments,
            });
        }

        if malformed {
            return;
        }

        let stop_reason = self.stop_reason.take().unwrap_or({
            if had_tool_calls {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }
        });
        events.push(StreamEvent::Done {
            stop_reason,
            usage: self.usage.take().unwrap_or_default(),
            response_model: self.response_model.take(),
        });
    }
}

fn stop_reason(reason: &str) -> StopReason {
    match reason {
        "length" => StopReason::Length,
        "tool_calls" | "function_call" => StopReason::ToolUse,
        _ => StopReason::Stop,
    }
}

/// Map an OpenAI `usage` object; missing counters are zero.
pub fn parse_usage(usage: &Value) -> Usage {
    let input = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .or_else(|| usage.get("prompt_cache_hit_tokens").and_then(Value::as_u64))
        .unwrap_or(0);
    let total_tokens = usage
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(input + output);

    Usage {
        input,
        output,
        cache_read,
        cache_write: 0,
        total_tokens,
    }
}

fn error_is_retryable(error: &Value) -> bool {
    let haystack = ["type", "code"]
        .iter()
        .filter_map(|key| error.get(*key))
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    let haystack = haystack.to_lowercase();
    [
        "rate_limit",
        "rate limit",
        "overloaded",
        "server_error",
        "timeout",
        "unavailable",
    ]
    .iter()
    .any(|needle| haystack.contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::auth::Credentials;
    use crate::model::{Api, Cost};
    use std::collections::BTreeMap;

    fn sample_model() -> Model {
        Model {
            provider: "openai".to_string(),
            id: "gpt-5.1".to_string(),
            name: "GPT-5.1".to_string(),
            api: Api::OpenAiCompletions,
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: None,
            headers: BTreeMap::new(),
            auth_header: None,
            reasoning: true,
            thinking_level_map: BTreeMap::new(),
            input: vec!["text".to_string()],
            cost: Cost::default(),
            context_window: 400_000,
            max_tokens: 128_000,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn sample_request(model: Model) -> ChatRequest {
        ChatRequest {
            model,
            credentials: Credentials::default(),
            messages: vec![
                Message::System {
                    content: "system".to_string(),
                },
                Message::User {
                    content: "hi".to_string(),
                },
            ],
            tools: Vec::new(),
            thinking: ThinkingLevel::Medium,
            retry: crate::config::settings::RetrySettings::default(),
        }
    }

    fn run(payloads: &[&str]) -> Vec<StreamEvent> {
        let mut mapper = StreamMapper::new();
        let mut events = Vec::new();
        for payload in payloads {
            events.extend(mapper.process(payload));
        }
        events
    }

    #[test]
    fn builds_a_minimal_request() {
        let body = request_body(&sample_request(sample_model()));
        assert_eq!(body["model"], json!("gpt-5.1"));
        assert_eq!(body["stream"], json!(true));
        assert_eq!(body["stream_options"], json!({ "include_usage": true }));
        assert_eq!(body["max_tokens"], json!(128_000));
        assert_eq!(
            body["messages"],
            json!([
                { "role": "system", "content": "system" },
                { "role": "user", "content": "hi" }
            ])
        );
        assert!(body.get("tools").is_none());
        assert!(body.get("max_completion_tokens").is_none());
    }

    #[test]
    fn compat_switches_change_the_request_shape() {
        let mut model = sample_model();
        model.compat = Compat {
            supports_developer_role: Some(true),
            max_tokens_field: Some("max_completion_tokens".to_string()),
            supports_usage_in_streaming: Some(false),
            ..Compat::default()
        };
        let body = request_body(&sample_request(model));
        assert_eq!(body["messages"][0]["role"], json!("developer"));
        assert_eq!(body["max_completion_tokens"], json!(128_000));
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("stream_options").is_none());
    }

    #[test]
    fn tools_and_sampling_params_are_merged() {
        let mut model = sample_model();
        model.sampling_params = Some(json!({ "temperature": 0.2, "stream": false }));
        model.sampling_params_by_thinking_level = Some(json!({
            "medium": { "top_p": 0.9 },
            "high": { "top_p": 0.5 }
        }));
        let mut request = sample_request(model);
        request.tools = vec![ToolDeclaration {
            name: "read".to_string(),
            summary: "Read file contents".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({ "type": "object" }),
        }];
        let body = request_body(&request);
        assert_eq!(body["temperature"], json!(0.2));
        assert_eq!(body["top_p"], json!(0.9), "level-specific params apply");
        assert_eq!(body["stream"], json!(true), "structural fields win");
        assert_eq!(
            body["tools"],
            json!([{
                "type": "function",
                "function": {
                    "name": "read",
                    "description": "Read a file",
                    "parameters": { "type": "object" }
                }
            }])
        );
    }

    #[test]
    fn assistant_tool_calls_and_results_round_trip() {
        let mut request = sample_request(sample_model());
        request.messages = vec![
            Message::Assistant {
                content: None,
                tool_calls: vec![ToolCall {
                    id: "call_1".to_string(),
                    name: "read".to_string(),
                    arguments: json!({ "path": "a.txt" }),
                }],
            },
            Message::ToolResult {
                tool_call_id: "call_1".to_string(),
                name: "read".to_string(),
                content: "contents".to_string(),
                is_error: true,
            },
        ];
        let body = request_body(&request);
        assert_eq!(
            body["messages"][0],
            json!({
                "role": "assistant",
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "read", "arguments": "{\"path\":\"a.txt\"}" }
                }]
            }),
            "empty assistant content is omitted by default"
        );
        assert_eq!(
            body["messages"][1],
            json!({ "role": "tool", "tool_call_id": "call_1", "content": "contents" }),
            "is_error is internal and never sent on the wire"
        );

        let mut model = sample_model();
        model.compat = Compat {
            requires_non_null_assistant_content: Some(true),
            requires_tool_result_name: Some(true),
            ..Compat::default()
        };
        let mut request = sample_request(model);
        request.messages = vec![
            Message::Assistant {
                content: None,
                tool_calls: Vec::new(),
            },
            Message::ToolResult {
                tool_call_id: "call_1".to_string(),
                name: "read".to_string(),
                content: "contents".to_string(),
                is_error: false,
            },
        ];
        let body = request_body(&request);
        assert_eq!(body["messages"][0]["content"], json!(""));
        assert_eq!(body["messages"][1]["name"], json!("read"));
        assert!(body["messages"][1].get("is_error").is_none());
    }

    #[test]
    fn thinking_formats_emit_their_provider_fields() {
        let cases: [(&str, Value); 5] = [
            ("openai", json!({ "reasoning_effort": "high" })),
            ("openrouter", json!({ "reasoning": { "effort": "high" } })),
            (
                "deepseek",
                json!({ "thinking": { "type": "enabled" }, "reasoning_effort": "high" }),
            ),
            ("qwen", json!({ "enable_thinking": true })),
            ("zai", json!({ "thinking": { "type": "enabled" } })),
        ];

        for (format, expected) in cases {
            let mut model = sample_model();
            model.compat.thinking_format = Some(format.to_string());
            let mut request = sample_request(model);
            request.thinking = ThinkingLevel::High;
            let body = request_body(&request);
            for (key, value) in expected.as_object().unwrap() {
                assert_eq!(&body[key], value, "format {format} field {key}");
            }
        }
    }

    #[test]
    fn thinking_is_skipped_when_off_unsupported_or_unknown() {
        for (reasoning, level, format) in [
            (true, ThinkingLevel::Off, "openai"),
            (false, ThinkingLevel::High, "openai"),
            (true, ThinkingLevel::High, "unknown"),
        ] {
            let mut model = sample_model();
            model.reasoning = reasoning;
            model.compat.thinking_format = Some(format.to_string());
            let mut request = sample_request(model);
            request.thinking = level;
            let body = request_body(&request);
            for key in [
                "reasoning_effort",
                "reasoning",
                "thinking",
                "enable_thinking",
            ] {
                assert!(body.get(key).is_none(), "{key} should be absent");
            }
        }

        let mut model = sample_model();
        model.compat.thinking_format = None;
        let body = request_body(&sample_request(model));
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn thinking_level_map_overrides_and_null_disables() {
        let mut model = sample_model();
        model.thinking_level_map =
            BTreeMap::from([("high".to_string(), Some("budget:16384".to_string()))]);
        model.compat.thinking_format = Some("openai".to_string());
        let mut request = sample_request(model);
        request.thinking = ThinkingLevel::High;
        assert_eq!(
            request_body(&request)["reasoning_effort"],
            json!("budget:16384")
        );

        let mut model = sample_model();
        model.thinking_level_map = BTreeMap::from([("high".to_string(), None)]);
        model.compat.thinking_format = Some("openai".to_string());
        let mut request = sample_request(model);
        request.thinking = ThinkingLevel::High;
        assert!(request_body(&request).get("reasoning_effort").is_none());
    }

    #[test]
    fn text_deltas_end_with_the_full_text() {
        let events = run(&[
            r#"{"model":"gpt-5.1-2025","choices":[{"delta":{"role":"assistant"}}]}"#,
            r#"{"choices":[{"delta":{"content":"Hel"}}]}"#,
            r#"{"choices":[{"delta":{"content":"lo"},"finish_reason":null}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}}"#,
            "[DONE]",
        ]);

        assert_eq!(events[0], StreamEvent::Start);
        assert_eq!(
            events[1],
            StreamEvent::TextDelta {
                index: 0,
                delta: "Hel".to_string()
            }
        );
        assert_eq!(
            events[2],
            StreamEvent::TextDelta {
                index: 0,
                delta: "lo".to_string()
            }
        );
        assert_eq!(
            events[3],
            StreamEvent::TextEnd {
                index: 0,
                text: "Hello".to_string()
            }
        );
        assert_eq!(
            events[4],
            StreamEvent::Done {
                stop_reason: StopReason::Stop,
                usage: Usage {
                    input: 10,
                    output: 2,
                    cache_read: 0,
                    cache_write: 0,
                    total_tokens: 12,
                },
                response_model: Some("gpt-5.1-2025".to_string()),
            }
        );
        assert_eq!(events.len(), 5);
    }

    #[test]
    fn thinking_and_text_get_separate_block_indices() {
        let events = run(&[
            r#"{"choices":[{"delta":{"reasoning_content":"think "}}]}"#,
            r#"{"choices":[{"delta":{"reasoning":"more"}}]}"#,
            r#"{"choices":[{"delta":{"content":"answer"},"finish_reason":"stop"}]}"#,
            "[DONE]",
        ]);
        assert_eq!(
            events[1],
            StreamEvent::ThinkingDelta {
                index: 0,
                delta: "think ".to_string()
            }
        );
        assert_eq!(
            events[2],
            StreamEvent::ThinkingDelta {
                index: 0,
                delta: "more".to_string()
            }
        );
        assert_eq!(
            events[3],
            StreamEvent::TextDelta {
                index: 1,
                delta: "answer".to_string()
            }
        );
        assert_eq!(
            events[4],
            StreamEvent::ThinkingEnd {
                index: 0,
                thinking: "think more".to_string(),
                signature: None
            }
        );
        assert_eq!(
            events[5],
            StreamEvent::TextEnd {
                index: 1,
                text: "answer".to_string()
            }
        );
    }

    #[test]
    fn missing_usage_is_zeroed() {
        let events = run(&[
            r#"{"choices":[{"delta":{"content":"x"},"finish_reason":"stop"}]}"#,
            "[DONE]",
        ]);
        match events.last().unwrap() {
            StreamEvent::Done { usage, .. } => assert_eq!(*usage, Usage::default()),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn tool_calls_are_aggregated_by_index() {
        let events = run(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"id":"call_b","type":"function","function":{"name":"bash","arguments":"{\"comm"}},{"index":0,"function":{"arguments":"th\":\"a.txt\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"arguments":"and\":\"ls\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ]);

        assert_eq!(
            events[1],
            StreamEvent::ToolCallStart {
                index: 0,
                id: "call_a".to_string(),
                name: "read".to_string()
            }
        );
        assert_eq!(
            events[2],
            StreamEvent::ToolCallDelta {
                index: 0,
                delta: "{\"pa".to_string()
            }
        );

        let ends = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolCallEnd {
                    id,
                    name,
                    arguments,
                    ..
                } => Some((id.as_str(), name.as_str(), arguments.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            ends,
            [
                ("call_a", "read", json!({ "path": "a.txt" })),
                ("call_b", "bash", json!({ "command": "ls" }))
            ]
        );

        match events.last().unwrap() {
            StreamEvent::Done { stop_reason, .. } => {
                assert_eq!(*stop_reason, StopReason::ToolUse);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn tool_call_without_start_is_flushed_at_the_end() {
        let events = run(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ]);
        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolCallStart { id, .. } if id == "call_a"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolCallEnd { arguments, .. } if arguments == &json!({})
        )));
    }

    #[test]
    fn invalid_tool_arguments_are_a_non_retryable_error() {
        let events = run(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"read","arguments":"{oops"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ]);
        let error = events.iter().find_map(|event| match event {
            StreamEvent::Error {
                message, retryable, ..
            } => Some((message, retryable)),
            _ => None,
        });
        let (message, retryable) = error.expect("expected an error event");
        assert!(message.contains("valid JSON"), "{message}");
        assert!(!retryable);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, StreamEvent::Done { .. })),
            "a malformed tool call must not report Done"
        );
    }

    #[test]
    fn length_and_unknown_finish_reasons_map_to_stop_reasons() {
        let events = run(&[
            r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
            "[DONE]",
        ]);
        match events.last().unwrap() {
            StreamEvent::Done { stop_reason, .. } => {
                assert_eq!(*stop_reason, StopReason::Length);
            }
            other => panic!("unexpected event: {other:?}"),
        }

        let events = run(&[
            r#"{"choices":[{"delta":{},"finish_reason":"weird"}]}"#,
            "[DONE]",
        ]);
        match events.last().unwrap() {
            StreamEvent::Done { stop_reason, .. } => assert_eq!(*stop_reason, StopReason::Stop),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn interrupted_streams_report_retryable_errors() {
        let mut mapper = StreamMapper::new();
        let events = mapper.process(r#"{"choices":[{"delta":{"content":"par"}}]}"#);
        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::TextDelta { delta, .. } if delta == "par"
        )));

        let tail = mapper.eof();
        match tail.as_slice() {
            [
                StreamEvent::Error {
                    message, retryable, ..
                },
            ] => {
                assert!(message.contains("before completion"), "{message}");
                assert!(retryable);
            }
            other => panic!("unexpected events: {other:?}"),
        }

        let mut mapper = StreamMapper::new();
        let tail = mapper.eof();
        assert!(matches!(
            tail.as_slice(),
            [StreamEvent::Error {
                retryable: true,
                ..
            }]
        ));
    }

    #[test]
    fn a_finish_reason_without_done_still_completes() {
        let mut mapper = StreamMapper::new();
        let mut events =
            mapper.process(r#"{"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]}"#);
        events.extend(mapper.eof());
        assert_eq!(
            events.last().unwrap(),
            &StreamEvent::Done {
                stop_reason: StopReason::Stop,
                usage: Usage::default(),
                response_model: None,
            }
        );
    }

    #[test]
    fn error_chunks_map_to_error_events_and_classify_retryable() {
        let events = run(&[r#"{"error":{"message":"slow down","type":"rate_limit_exceeded"}}"#]);
        assert_eq!(
            events.last().unwrap(),
            &StreamEvent::Error {
                message: "slow down".to_string(),
                retryable: true,
                retry_after: None,
            }
        );

        let events =
            run(&[r#"{"error":{"message":"bad request","type":"invalid_request_error"}}"#]);
        assert_eq!(
            events.last().unwrap(),
            &StreamEvent::Error {
                message: "bad request".to_string(),
                retryable: false,
                retry_after: None,
            }
        );
    }

    #[test]
    fn invalid_json_chunks_are_not_retryable() {
        let events = run(&["not json"]);
        assert_eq!(
            events.last().unwrap(),
            &StreamEvent::Error {
                message: "invalid JSON in stream chunk: expected ident at line 1 column 2"
                    .to_string(),
                retryable: false,
                retry_after: None,
            }
        );
    }

    #[test]
    fn repeated_full_tool_names_are_kept_once() {
        let events = run(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"read","arguments":"{\"pa"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"read","arguments":"th\":\"a.txt\"}"}}]}}]}"#,
            r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ]);

        let ends = events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::ToolCallEnd {
                    name, arguments, ..
                } => Some((name.as_str(), arguments.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(ends, [("read", json!({ "path": "a.txt" }))]);
        assert!(
            !events.iter().any(|event| matches!(
                event,
                StreamEvent::ToolCallStart { name, .. } if name == "readread"
            )),
            "a repeated full name must not be appended again"
        );
    }

    #[test]
    fn fragmented_tool_names_are_concatenated() {
        let events = run(&[
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"rea"}}]}}]}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"d","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
            "[DONE]",
        ]);

        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolCallStart { name, .. } if name == "rea"
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            StreamEvent::ToolCallEnd { name, .. } if name == "read"
        )));
    }

    #[test]
    fn usage_reads_cached_tokens_and_defaults_total() {
        let usage = parse_usage(&json!({
            "prompt_tokens": 10,
            "completion_tokens": 5,
            "prompt_tokens_details": { "cached_tokens": 4 }
        }));
        assert_eq!(
            usage,
            Usage {
                input: 10,
                output: 5,
                cache_read: 4,
                cache_write: 0,
                total_tokens: 15,
            }
        );

        let usage = parse_usage(&json!({ "prompt_cache_hit_tokens": 3 }));
        assert_eq!(usage.cache_read, 3);
        assert_eq!(usage.total_tokens, 0);
    }
}
