//! Context compaction (spec sections 7.3 and 10.8).
//!
//! [`prepare`] turns the session's active context into a [`CompactionPlan`]: the
//! entries before the cut point become summary input, and the newest
//! [`crate::session::Entry`] at or after the cut becomes `firstKeptEntryId`.
//! [`summarize`] asks the current model for a pi-compatible structured summary
//! without entering the normal tool loop, and [`apply`] writes the `compaction`
//! entry and refreshes the session projection. Nothing is written until the
//! summary request has succeeded, so a failure leaves the conversation exactly
//! as it was.
//!
//! The prompts and serialization mirror pi 1.10.0's compaction helpers.

use std::collections::{BTreeMap, BTreeSet};

use futures::StreamExt;
use serde_json::{Map, Value, json};

use crate::config::Diagnostics;
use crate::config::settings::CompactionSettings;
use crate::error::AppError;
use crate::provider::{ChatRequest, Message, Provider, StopReason, Usage};
use crate::session::entry::{ContentBlock, Entry, SessionMessage, SessionUsage};
use crate::session::{Session, build_context_entries, now_ms, project};

/// Exact pi 1.10.0 summarization system prompt.
pub const SUMMARIZATION_SYSTEM_PROMPT: &str = r#"You are a context summarization assistant. Your task is to read a conversation between a user and an AI assistant, then produce a structured summary following the exact format specified.

Do NOT continue the conversation. Do NOT respond to any questions in the conversation. ONLY output the structured summary."#;

/// pi 1.10.0 prompt for a fresh structured summary.
pub const SUMMARIZATION_PROMPT: &str = r#"The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.

Use this EXACT format:

## Goal
[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]

## Constraints & Preferences
- [Any constraints, preferences, or requirements mentioned by user]
- [Or "(none)" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Current work]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [Ordered list of what should happen next]

## Critical Context
- [Any data, examples, or references needed to continue]
- [Or "(none)" if not applicable]

Keep each section concise. Preserve exact file paths, function names, and error messages."#;

/// pi 1.10.0 prompt for folding new messages into an existing summary.
pub const UPDATE_SUMMARIZATION_PROMPT: &str = r#"The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.

Update the existing structured summary with new information. RULES:
- PRESERVE all existing information from the previous summary
- ADD new progress, decisions, and context from the new messages
- UPDATE the Progress section: move items from "In Progress" to "Done" when completed
- UPDATE "Next Steps" based on what was accomplished
- PRESERVE exact file paths, function names, and error messages
- If something is no longer relevant, you may remove it

Use this EXACT format:

## Goal
[Preserve existing goals, add new ones if the task expanded]

## Constraints & Preferences
- [Preserve existing, add new ones discovered]

## Progress
### Done
- [x] [Include previously done items AND newly completed items]

### In Progress
- [ ] [Current work - update based on progress]

### Blocked
- [Current blockers - remove if resolved]

## Key Decisions
- **[Decision]**: [Brief rationale] (preserve all previous, add new)

## Next Steps
1. [Update based on current state]

## Critical Context
- [Preserve important context, add new if needed]

Keep each section concise. Preserve exact file paths, function names, and error messages."#;

/// Same limit pi uses when a tool result enters the summary prompt.
pub const TOOL_RESULT_MAX_CHARS: usize = 2000;

/// Estimate tokens from text length: `ceil(chars / 4)`.
pub fn estimate_tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// Estimate the context size of provider messages (spec section 7.3).
///
/// This mirrors the heuristic used by the status line and by pi: text, tool
/// names, and tool arguments count; thinking is not part of the provider
/// context and is excluded.
pub fn estimate_context_tokens(messages: &[Message]) -> u64 {
    messages
        .iter()
        .map(|message| match message {
            Message::System { content } | Message::User { content } => estimate_tokens(content),
            Message::Assistant {
                content,
                tool_calls,
            } => {
                let text = content.as_deref().map_or(0, estimate_tokens);
                let calls = tool_calls
                    .iter()
                    .map(|call| {
                        estimate_tokens(&call.name) + estimate_tokens(&call.arguments.to_string())
                    })
                    .sum::<u64>();
                text + calls
            }
            Message::ToolResult { content, name, .. } => {
                estimate_tokens(content) + estimate_tokens(name)
            }
        })
        .sum()
}

/// Whether the context has outgrown the model's usable window.
///
/// Compaction is disabled by `compaction.enabled` and needs a known context
/// window; a zero window means "unknown", so the automatic check is skipped.
pub fn should_compact(
    estimated_tokens: u64,
    context_window: u64,
    settings: &CompactionSettings,
) -> bool {
    settings.enabled
        && context_window > 0
        && estimated_tokens > context_window.saturating_sub(settings.reserve_tokens)
}

/// File operations collected while summarizing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompactionDetails {
    pub read_files: Vec<String>,
    pub modified_files: Vec<String>,
}

/// Everything needed to request and record one compaction.
#[derive(Debug, Clone)]
pub struct CompactionPlan {
    /// Provider messages that the summary replaces.
    pub messages_to_summarize: Vec<Message>,
    /// Entry that starts the retained range.
    pub first_kept_entry_id: String,
    /// Estimated context size before compaction.
    pub tokens_before: u64,
    /// Summary of the previous compaction, when updating a retained range.
    pub previous_summary: Option<String>,
    /// Read and modified files, including those from a previous compaction.
    pub details: CompactionDetails,
}

/// A generated summary and its billed usage.
#[derive(Debug, Clone)]
pub struct CompactionSummary {
    /// Structured summary; pi-compatible file tags are appended when known.
    pub text: String,
    pub usage: SessionUsage,
}

/// The recorded result of a successful compaction.
#[derive(Debug, Clone)]
pub struct CompactionResult {
    pub entry_id: String,
    pub summary: String,
    pub first_kept_entry_id: String,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub usage: SessionUsage,
    pub details: CompactionDetails,
}

/// The `compaction` entry members written by [`Session::append_compaction`].
pub struct CompactionRecord<'a> {
    pub summary: &'a str,
    pub first_kept_entry_id: &'a str,
    pub tokens_before: u64,
    pub usage: &'a SessionUsage,
    pub details: &'a CompactionDetails,
    /// The complete current system prompt copied into `systemMessage`.
    pub system_prompt: &'a str,
}

/// Build a plan from the session's active context, or `None` when there is
/// nothing safe to summarize (for example because the retained range already
/// fits `keepRecentTokens`).
pub fn prepare(session: &Session, settings: &CompactionSettings) -> Option<CompactionPlan> {
    let branch = session.branch();
    let mut diagnostics = Diagnostics::new();
    // `Session::history` is only refreshed on open and after compaction; appends
    // keep the request messages in the caller. Project the branch directly so
    // `tokensBefore` reflects the live conversation. Callers that have the full
    // provider request (including its system prompt) should use
    // [`prepare_with_tokens`] so the recorded size is complete.
    let tokens_before = estimate_context_tokens(&project(&branch, &mut diagnostics));
    prepare_plan(session, settings, tokens_before)
}

/// Build a plan using a caller-supplied pre-compaction context size.
///
/// The TUI passes the estimate for its complete request, which includes the
/// system prompt. `prepare` can only project the session branch and therefore
/// omits ordinary system entries; both produce the same cut point.
pub fn prepare_with_tokens(
    session: &Session,
    settings: &CompactionSettings,
    tokens_before: u64,
) -> Option<CompactionPlan> {
    prepare_plan(session, settings, tokens_before)
}

fn prepare_plan(
    session: &Session,
    settings: &CompactionSettings,
    tokens_before: u64,
) -> Option<CompactionPlan> {
    let branch = session.branch();
    let mut diagnostics = Diagnostics::new();
    let context = build_context_entries(&branch);
    // Ordinary system messages are prompt state, not conversation. They can
    // appear anywhere on the branch after /reload or a model/tool change; do
    // not let one become the only thing in the summarized range or a cut point.
    let active = context
        .into_iter()
        .filter(|entry| !is_system_entry(entry))
        .collect::<Vec<_>>();

    // A previous compaction is always projected first by the context builder.
    let (start, previous_summary, previous_details) = match active.first() {
        Some(entry) if entry.entry_type == "compaction" => (
            1,
            entry
                .data
                .get("summary")
                .and_then(Value::as_str)
                .filter(|summary| !summary.is_empty())
                .map(str::to_string),
            details_from_entry(entry),
        ),
        _ => (0, None, CompactionDetails::default()),
    };

    if active.len() <= start + 1 {
        return None;
    }

    let cut = find_cut_point(&active, start, settings.keep_recent_tokens)?;
    if cut <= start {
        return None;
    }

    let first_kept_entry_id = active[cut].id.clone();
    if first_kept_entry_id.is_empty() {
        return None;
    }

    // Older compaction entries can survive inside the retained range; they
    // contribute a stale summary to neither the new summary input nor the file
    // lists.
    let summarizable = active[start..cut]
        .iter()
        .copied()
        .filter(|entry| entry.entry_type != "compaction")
        .collect::<Vec<_>>();
    let messages_to_summarize = project(&summarizable, &mut diagnostics);
    if messages_to_summarize.is_empty() {
        return None;
    }

    let details = collect_details(&messages_to_summarize, previous_details);
    Some(CompactionPlan {
        messages_to_summarize,
        first_kept_entry_id,
        tokens_before,
        previous_summary,
        details,
    })
}

/// Find the entry index where the retained range should start.
///
/// Walks backward until the recent messages add up to `keep_recent_tokens`, then
/// moves forward to the nearest valid user/assistant boundary. Tool results are
/// never cut points, so a cut cannot orphan a result from its call.
fn find_cut_point(context: &[&Entry], start: usize, keep_recent_tokens: u64) -> Option<usize> {
    let cut_points = (start..context.len())
        .filter(|index| is_cut_point(context[*index]))
        .collect::<Vec<_>>();
    let first_cut = *cut_points.first()?;

    let mut accumulated = 0;
    let mut cut = first_cut;
    for index in (start..context.len()).rev() {
        accumulated += estimate_entry_tokens(context[index]);
        if accumulated >= keep_recent_tokens {
            cut = cut_points
                .iter()
                .copied()
                .find(|candidate| *candidate >= index)
                // A tail of tool results has no cut point after the budget
                // boundary; the latest earlier boundary still keeps the call
                // and its results together.
                .or_else(|| cut_points.last().copied())
                .unwrap_or(first_cut);
            break;
        }
    }
    Some(cut)
}

/// Whether this entry is a system prompt/state message rather than conversation.
fn is_system_entry(entry: &Entry) -> bool {
    matches!(entry.message(), Some(SessionMessage::System { .. }))
}

/// Whether an entry may start the retained range.
fn is_cut_point(entry: &Entry) -> bool {
    match entry.entry_type.as_str() {
        "custom_message" | "branch_summary" => true,
        "message" => match entry.message() {
            Some(SessionMessage::User { .. }) => true,
            Some(SessionMessage::Assistant { stop_reason, .. }) => stop_reason != "pending",
            _ => false,
        },
        _ => false,
    }
}

/// Estimate one session entry the way the provider context would count it.
fn estimate_entry_tokens(entry: &Entry) -> u64 {
    let Some(message) = entry.message() else {
        return 0;
    };
    match message {
        SessionMessage::User { content, .. } => estimate_tokens(&content.text()),
        SessionMessage::Assistant { content, .. } => content
            .iter()
            .map(|block| match block {
                ContentBlock::Text { text } => estimate_tokens(text),
                ContentBlock::ToolCall {
                    name, arguments, ..
                } => estimate_tokens(name) + estimate_tokens(&arguments.to_string()),
                ContentBlock::Thinking { .. } | ContentBlock::Unknown => 0,
            })
            .sum(),
        SessionMessage::ToolResult {
            content, tool_name, ..
        } => estimate_tokens(&text_of(&content)) + estimate_tokens(&tool_name),
        SessionMessage::System { .. }
        | SessionMessage::BashExecution { .. }
        | SessionMessage::Unknown => 0,
    }
}

fn text_of(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn details_from_entry(entry: &Entry) -> CompactionDetails {
    let details = entry.data.get("details");
    CompactionDetails {
        read_files: string_list(details.and_then(|details| details.get("readFiles"))),
        modified_files: string_list(details.and_then(|details| details.get("modifiedFiles"))),
    }
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Extract read/write/edit paths from assistant tool calls.
fn collect_details(messages: &[Message], previous: CompactionDetails) -> CompactionDetails {
    let mut read = previous.read_files.into_iter().collect::<BTreeSet<_>>();
    let mut written = BTreeSet::new();
    // pi folds previously modified files into the edited set so a later write
    // still counts as a modification.
    let mut edited = previous.modified_files.into_iter().collect::<BTreeSet<_>>();

    for message in messages {
        let Message::Assistant { tool_calls, .. } = message else {
            continue;
        };
        for call in tool_calls {
            let Some(path) = call.arguments.get("path").and_then(Value::as_str) else {
                continue;
            };
            match call.name.as_str() {
                "read" => {
                    read.insert(path.to_string());
                }
                "write" => {
                    written.insert(path.to_string());
                }
                "edit" => {
                    edited.insert(path.to_string());
                }
                _ => {}
            }
        }
    }

    let modified = written.union(&edited).cloned().collect::<BTreeSet<_>>();
    let read_only = read.difference(&modified).cloned().collect::<Vec<_>>();
    CompactionDetails {
        read_files: read_only,
        modified_files: modified.into_iter().collect(),
    }
}

/// The user message sent to the summarization model.
pub fn summary_prompt(plan: &CompactionPlan, custom_instructions: Option<&str>) -> String {
    let mut prompt = format!(
        "<conversation>\n{}\n</conversation>\n\n",
        serialize_conversation(&plan.messages_to_summarize)
    );
    if let Some(previous) = &plan.previous_summary {
        prompt.push_str(&format!(
            "<previous-summary>\n{previous}\n</previous-summary>\n\n"
        ));
    }

    let mut instructions = if plan.previous_summary.is_some() {
        UPDATE_SUMMARIZATION_PROMPT.to_string()
    } else {
        SUMMARIZATION_PROMPT.to_string()
    };
    let trimmed = custom_instructions.map(str::trim).unwrap_or_default();
    if !trimmed.is_empty() {
        instructions.push_str(&format!("\n\nAdditional focus: {trimmed}"));
    }
    prompt.push_str(&instructions);
    prompt
}

/// Build the standalone summarization request: system prompt plus one user
/// message, no tools, and the session's current thinking level.
pub fn summary_request(
    request: &ChatRequest,
    plan: &CompactionPlan,
    custom_instructions: Option<&str>,
) -> ChatRequest {
    ChatRequest {
        model: request.model.clone(),
        credentials: request.credentials.clone(),
        messages: vec![
            Message::System {
                content: SUMMARIZATION_SYSTEM_PROMPT.to_string(),
            },
            Message::User {
                content: summary_prompt(plan, custom_instructions),
            },
        ],
        tools: Vec::new(),
        thinking: request.thinking,
        retry: request.retry,
    }
}

/// Serialize provider messages into the plain-text conversation block.
pub fn serialize_conversation(messages: &[Message]) -> String {
    let mut parts = Vec::new();
    for message in messages {
        match message {
            Message::User { content } => {
                if !content.is_empty() {
                    parts.push(format!("[User]: {content}"));
                }
            }
            Message::Assistant {
                content,
                tool_calls,
            } => {
                if let Some(text) = content.as_deref().filter(|text| !text.is_empty()) {
                    parts.push(format!("[Assistant]: {text}"));
                }
                if !tool_calls.is_empty() {
                    let calls = tool_calls
                        .iter()
                        .map(|call| {
                            format!("{}({})", call.name, serialize_arguments(&call.arguments))
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    parts.push(format!("[Assistant tool calls]: {calls}"));
                }
            }
            Message::ToolResult { content, .. } => {
                if !content.is_empty() {
                    parts.push(format!(
                        "[Tool result]: {}",
                        truncate_for_summary(content, TOOL_RESULT_MAX_CHARS)
                    ));
                }
            }
            // The projected conversation has no system messages other than a
            // compaction checkpoint, which is summarized through its summary.
            Message::System { .. } => {}
        }
    }
    parts.join("\n\n")
}

fn serialize_arguments(arguments: &Value) -> String {
    match arguments {
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn truncate_for_summary(text: &str, max_chars: usize) -> String {
    let chars = text.chars().count();
    if chars <= max_chars {
        return text.to_string();
    }
    let head = text.chars().take(max_chars).collect::<String>();
    format!(
        "{head}\n\n[... {} more characters truncated]",
        chars - max_chars
    )
}

/// Request a structured summary without touching the session.
///
/// Provider errors, `stopReason: length`, and tool calls are failures; the
/// caller must not record a compaction in those cases.
pub async fn summarize(
    provider: &dyn Provider,
    request: &ChatRequest,
    plan: &CompactionPlan,
    custom_instructions: Option<&str>,
) -> Result<CompactionSummary, AppError> {
    let summary_request = summary_request(request, plan, custom_instructions);
    let (text, usage) = run_summary_request(provider, &summary_request).await?;
    let text = format!(
        "{text}{}",
        format_file_operations(&plan.details.read_files, &plan.details.modified_files)
    );
    Ok(CompactionSummary {
        text,
        usage: SessionUsage::from_turn(&usage, &request.model.cost),
    })
}

async fn run_summary_request(
    provider: &dyn Provider,
    request: &ChatRequest,
) -> Result<(String, Usage), AppError> {
    let mut stream = provider.stream(request).await?;
    let mut text_blocks: BTreeMap<usize, String> = BTreeMap::new();
    let mut tool_calls = 0;
    let mut usage = Usage::default();
    let mut stop_reason = None;
    let mut finished = false;

    while let Some(event) = stream.next().await {
        match event {
            crate::provider::StreamEvent::Start => {}
            crate::provider::StreamEvent::TextDelta { index, delta } => {
                text_blocks.entry(index).or_default().push_str(&delta);
            }
            crate::provider::StreamEvent::TextEnd { index, text } => {
                text_blocks.insert(index, text);
            }
            crate::provider::StreamEvent::ThinkingDelta { .. }
            | crate::provider::StreamEvent::ThinkingEnd { .. } => {}
            crate::provider::StreamEvent::ToolCallStart { .. } => {
                tool_calls += 1;
            }
            crate::provider::StreamEvent::ToolCallDelta { .. } => {}
            crate::provider::StreamEvent::ToolCallEnd { .. } => {
                tool_calls += 1;
            }
            crate::provider::StreamEvent::Done {
                stop_reason: reason,
                usage: turn_usage,
                ..
            } => {
                stop_reason = Some(reason);
                usage = turn_usage;
                finished = true;
                break;
            }
            crate::provider::StreamEvent::Error { message, .. } => {
                return Err(AppError::runtime(format!(
                    "summarization failed: {message}"
                )));
            }
        }
    }

    if !finished {
        return Err(AppError::runtime(
            "summarization failed: provider stream ended without a Done or Error event",
        ));
    }

    match stop_reason {
        Some(StopReason::Length) => {
            return Err(AppError::runtime(
                "summarization failed: the summary was truncated (stopReason: length)",
            ));
        }
        Some(StopReason::Error) => {
            return Err(AppError::runtime(
                "summarization failed: the provider reported an error",
            ));
        }
        Some(StopReason::Aborted) => {
            return Err(AppError::runtime("summarization failed: aborted"));
        }
        _ => {}
    }
    if tool_calls > 0 || stop_reason == Some(StopReason::ToolUse) {
        return Err(AppError::runtime(
            "summarization failed: the model returned tool calls",
        ));
    }

    let text = text_blocks.into_values().collect::<String>();
    if text.is_empty() {
        return Err(AppError::runtime(
            "summarization failed: the model returned no text",
        ));
    }
    Ok((text, usage))
}

/// Write the summary, refresh the session projection, and report the result.
pub fn apply(
    session: &mut Session,
    plan: CompactionPlan,
    summary: CompactionSummary,
    system_prompt: &str,
) -> Result<CompactionResult, AppError> {
    let entry_id = {
        let record = CompactionRecord {
            summary: &summary.text,
            first_kept_entry_id: &plan.first_kept_entry_id,
            tokens_before: plan.tokens_before,
            usage: &summary.usage,
            details: &plan.details,
            system_prompt,
        };
        session.append_compaction(&record)?
    };
    let tokens_after = estimate_context_tokens(session.history());

    Ok(CompactionResult {
        entry_id,
        summary: summary.text,
        first_kept_entry_id: plan.first_kept_entry_id,
        tokens_before: plan.tokens_before,
        tokens_after,
        usage: summary.usage,
        details: plan.details,
    })
}

/// Prepare, summarize, and apply in one step.
///
/// Returns `None` when the retained range already fits, so callers can report
/// "nothing to compact" without contacting the provider.
pub async fn compact(
    provider: &dyn Provider,
    request: &ChatRequest,
    session: &mut Session,
    settings: &CompactionSettings,
    system_prompt: &str,
    custom_instructions: Option<&str>,
) -> Result<Option<CompactionResult>, AppError> {
    let Some(plan) = prepare(session, settings) else {
        return Ok(None);
    };
    let summary = summarize(provider, request, &plan, custom_instructions).await?;
    Ok(Some(apply(session, plan, summary, system_prompt)?))
}

/// pi's `formatFileOperations`: metadata tags appended to the summary text.
fn format_file_operations(read_files: &[String], modified_files: &[String]) -> String {
    let mut sections = Vec::new();
    if !read_files.is_empty() {
        sections.push(format!(
            "<read-files>\n{}\n</read-files>",
            read_files.join("\n")
        ));
    }
    if !modified_files.is_empty() {
        sections.push(format!(
            "<modified-files>\n{}\n</modified-files>",
            modified_files.join("\n")
        ));
    }
    if sections.is_empty() {
        String::new()
    } else {
        format!("\n\n{}", sections.join("\n\n"))
    }
}

/// Build the `compaction` entry JSON members without writing them.
pub(crate) fn entry_data(record: &CompactionRecord<'_>) -> Result<Map<String, Value>, AppError> {
    let usage = serde_json::to_value(record.usage)
        .map_err(|err| AppError::runtime(format!("cannot encode compaction usage: {err}")))?;
    let mut data = Map::new();
    data.insert(
        "summary".to_string(),
        Value::String(record.summary.to_string()),
    );
    data.insert(
        "firstKeptEntryId".to_string(),
        Value::String(record.first_kept_entry_id.to_string()),
    );
    data.insert(
        "tokensBefore".to_string(),
        Value::Number(record.tokens_before.into()),
    );
    data.insert("usage".to_string(), usage);
    data.insert(
        "details".to_string(),
        json!({
            "readFiles": &record.details.read_files,
            "modifiedFiles": &record.details.modified_files,
        }),
    );
    data.insert(
        "systemMessage".to_string(),
        json!({
            "role": "system",
            "content": record.system_prompt,
            "sections": {},
            "toolsAdded": [],
            "timestamp": now_ms(),
        }),
    );
    Ok(data)
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::path::Path;
    use std::pin::Pin;
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::config::auth::Credentials;
    use crate::model::{Api, Compat, Cost, Model, ThinkingLevel};
    use crate::provider::{EventStream, StreamEvent, ToolCall};
    use crate::session::{AssistantRecord, Session};

    /// Provider that replays one script per request and records the requests.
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

    fn model() -> Model {
        Model {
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
            cost: Cost {
                input: 1.0,
                output: 2.0,
                ..Cost::default()
            },
            context_window: 1_000,
            max_tokens: 100,
            compat: Compat::default(),
            sampling_params: None,
            sampling_params_by_thinking_level: None,
        }
    }

    fn request() -> ChatRequest {
        ChatRequest {
            model: model(),
            credentials: Credentials::default(),
            messages: vec![Message::User {
                content: "live request".to_string(),
            }],
            tools: Vec::new(),
            thinking: ThinkingLevel::Off,
            retry: crate::config::settings::RetrySettings::default(),
        }
    }

    fn settings(keep_recent_tokens: u64) -> CompactionSettings {
        CompactionSettings {
            enabled: true,
            reserve_tokens: 100,
            keep_recent_tokens,
        }
    }

    fn session() -> Session {
        Session::in_memory(Path::new("/tmp"), Some("compaction-test")).unwrap()
    }

    fn append_assistant(session: &mut Session, text: &str) {
        session
            .append_assistant(&AssistantRecord {
                api: "faux",
                provider: "faux",
                model: "faux",
                thinking_level: None,
                text,
                thinking: "",
                tool_calls: &[],
                usage: &Usage::default(),
                cost: &Cost::default(),
                stop_reason: "stop",
                response_model: None,
                error_message: None,
            })
            .unwrap();
    }

    fn append_tool_call(session: &mut Session, id: &str, name: &str, arguments: Value) -> ToolCall {
        let call = ToolCall {
            id: id.to_string(),
            name: name.to_string(),
            arguments,
        };
        session
            .append_assistant(&AssistantRecord {
                api: "faux",
                provider: "faux",
                model: "faux",
                thinking_level: None,
                text: "",
                thinking: "",
                tool_calls: std::slice::from_ref(&call),
                usage: &Usage::default(),
                cost: &Cost::default(),
                stop_reason: "toolUse",
                response_model: None,
                error_message: None,
            })
            .unwrap();
        call
    }

    fn append_tool_result(session: &mut Session, call: &ToolCall, content: &str) {
        session
            .append_tool_result(call, content, false, None)
            .unwrap();
    }

    fn padded(prefix: &str, chars: usize) -> String {
        format!("{prefix}{}", "x".repeat(chars))
    }

    fn summary(text: &str) -> CompactionSummary {
        CompactionSummary {
            text: text.to_string(),
            usage: SessionUsage::default(),
        }
    }

    fn summary_events(text: &str, input: u64, output: u64) -> Vec<StreamEvent> {
        vec![
            StreamEvent::TextEnd {
                index: 0,
                text: text.to_string(),
            },
            StreamEvent::Done {
                stop_reason: StopReason::Stop,
                usage: Usage {
                    input,
                    output,
                    total_tokens: input + output,
                    ..Usage::default()
                },
                response_model: None,
            },
        ]
    }

    #[test]
    fn threshold_respects_reserve_tokens_and_the_enabled_flag() {
        let enabled = CompactionSettings {
            enabled: true,
            reserve_tokens: 100,
            keep_recent_tokens: 20,
        };
        assert!(should_compact(901, 1_000, &enabled));
        assert!(!should_compact(900, 1_000, &enabled));
        assert!(!should_compact(500, 0, &enabled));

        let disabled = CompactionSettings {
            enabled: false,
            ..enabled
        };
        assert!(!should_compact(999_999, 1_000, &disabled));

        // Reserve larger than the window means everything is over budget.
        let tiny = CompactionSettings {
            reserve_tokens: 5_000,
            ..enabled
        };
        assert!(should_compact(1, 1_000, &tiny));
    }

    #[test]
    fn the_cut_point_keeps_recent_tokens_at_a_user_or_assistant_boundary() {
        let mut session = session();
        session.append_user(&padded("u1-", 40)).unwrap();
        append_assistant(&mut session, &padded("a1-", 40));
        let kept = session.append_user(&padded("u2-", 40)).unwrap();
        append_assistant(&mut session, &padded("a2-", 40));

        let plan = prepare(&session, &settings(15)).expect("a plan");
        assert_eq!(plan.first_kept_entry_id, kept);
        assert!(matches!(
            plan.messages_to_summarize.last(),
            Some(Message::Assistant { .. })
        ));
        assert_eq!(plan.messages_to_summarize.len(), 2);
        assert!(plan.tokens_before > 0);
        assert!(plan.previous_summary.is_none());
    }

    #[test]
    fn system_prompt_entries_do_not_block_compaction() {
        let mut session = session();
        session
            .record_system_prompt(
                &[("preamble".to_string(), "the system prompt".to_string())],
                &[],
            )
            .unwrap();
        session.append_user(&padded("u1-", 40)).unwrap();
        append_assistant(&mut session, &padded("a1-", 40));
        session.append_user(&padded("u2-", 40)).unwrap();
        append_assistant(&mut session, &padded("a2-", 40));

        let plan = prepare(&session, &settings(15)).expect("a plan despite system state");
        assert!(plan.tokens_before > 0);
        assert_eq!(
            prepare_with_tokens(&session, &settings(15), 12_345)
                .expect("a plan with a supplied estimate")
                .tokens_before,
            12_345
        );
        assert!(matches!(
            plan.messages_to_summarize.first(),
            Some(Message::User { .. })
        ));
        assert!(
            session
                .entries()
                .iter()
                .any(|entry| entry.id == plan.first_kept_entry_id)
        );
    }

    #[test]
    fn a_tool_result_is_never_the_first_kept_entry() {
        let mut session = session();
        session.append_user(&padded("u1-", 40)).unwrap();
        append_assistant(&mut session, &padded("a1-", 40));
        session.append_user(&padded("u2-", 40)).unwrap();
        let call = append_tool_call(
            &mut session,
            "call-1",
            "bash",
            json!({ "command": "seq 1 20" }),
        );
        append_tool_result(&mut session, &call, &padded("output-", 80));
        let final_assistant = {
            // The final assistant is the only valid boundary after the result.
            append_assistant(&mut session, &padded("a3-", 40));
            session.entries().last().unwrap().id.clone()
        };

        let plan = prepare(&session, &settings(15)).expect("a plan");
        assert_eq!(plan.first_kept_entry_id, final_assistant);
        assert!(matches!(
            plan.messages_to_summarize.last(),
            Some(Message::ToolResult { .. })
        ));
        assert_eq!(plan.details.read_files, Vec::<String>::new());
    }

    #[test]
    fn a_trailing_tool_result_keeps_its_call_and_result_together() {
        let mut session = session();
        session.append_user(&padded("u1-", 40)).unwrap();
        append_assistant(&mut session, &padded("a1-", 40));
        session.append_user(&padded("u2-", 40)).unwrap();
        let call = append_tool_call(&mut session, "call-1", "read", json!({ "path": "a.txt" }));
        append_tool_result(&mut session, &call, &padded("output-", 80));
        let call_id = session.entries().last().map(|e| e.id.clone()).unwrap();

        let plan = prepare(&session, &settings(15)).expect("a plan");
        assert_ne!(plan.first_kept_entry_id, call_id);
        // The retained range starts at the assistant that issued the call.
        let branch = session.branch();
        let context = build_context_entries(&branch);
        let first_kept = context
            .iter()
            .find(|entry| entry.id == plan.first_kept_entry_id)
            .expect("a real entry");
        assert_eq!(first_kept.entry_type, "message");
        assert!(matches!(
            first_kept.message(),
            Some(SessionMessage::Assistant { .. })
        ));
    }

    #[test]
    fn repeated_compaction_updates_the_previous_summary_and_skips_it_as_input() {
        let mut session = session();
        session.append_user(&padded("u1-", 40)).unwrap();
        append_assistant(&mut session, &padded("a1-", 40));
        session.append_user(&padded("u2-", 40)).unwrap();
        append_assistant(&mut session, &padded("a2-", 40));

        let first = prepare(&session, &settings(15)).expect("first plan");
        apply(&mut session, first, summary("summary one"), "sys").unwrap();
        assert_eq!(session.entries().last().unwrap().entry_type, "compaction");

        session.append_user(&padded("u3-", 40)).unwrap();
        append_assistant(&mut session, &padded("a3-", 40));
        session.append_user(&padded("u4-", 40)).unwrap();
        append_assistant(&mut session, &padded("a4-", 40));

        let second = prepare(&session, &settings(15)).expect("second plan");
        assert_eq!(second.previous_summary.as_deref(), Some("summary one"));
        for message in &second.messages_to_summarize {
            assert!(
                !format!("{message:?}").contains("summary one"),
                "the previous summary must be an update base, not summary input"
            );
        }
        // The retained range starts at a real entry after the previous
        // compaction's range.
        assert!(
            session
                .entries()
                .iter()
                .any(|entry| entry.id == second.first_kept_entry_id)
        );

        apply(&mut session, second, summary("summary two"), "sys").unwrap();
        let history = session.history();
        assert!(matches!(
            history.first(),
            Some(Message::System { content }) if content == "sys"
        ));
        assert!(match &history[1] {
            Message::User { content } =>
                content.contains("summary two") && !content.contains("summary one"),
            other => panic!("expected the summary user message, got {other:?}"),
        });
    }

    #[test]
    fn a_summary_request_uses_the_pi_prompts_and_optional_focus() {
        let mut session = session();
        session.append_user(&padded("u1-", 40)).unwrap();
        append_assistant(&mut session, &padded("a1-", 40));
        session.append_user(&padded("u2-", 40)).unwrap();
        append_assistant(&mut session, &padded("a2-", 40));

        let plan = prepare(&session, &settings(15)).expect("a plan");
        let request = summary_request(&request(), &plan, Some("focus on the failing tests"));
        assert!(request.tools.is_empty());
        assert_eq!(request.messages.len(), 2);
        match &request.messages[0] {
            Message::System { content } => {
                assert_eq!(content, SUMMARIZATION_SYSTEM_PROMPT);
                assert!(content.contains("ONLY output the structured summary"));
            }
            other => panic!("expected the summarization system prompt, got {other:?}"),
        }
        match &request.messages[1] {
            Message::User { content } => {
                assert!(content.starts_with("<conversation>\n"));
                assert!(content.contains("[User]: "));
                assert!(content.contains("## Goal"));
                assert!(content.contains("## Constraints & Preferences"));
                assert!(content.contains("## Progress"));
                assert!(content.contains("## Key Decisions"));
                assert!(content.contains("## Next Steps"));
                assert!(content.contains("## Critical Context"));
                assert!(content.contains(SUMMARIZATION_PROMPT));
                assert!(content.contains("Additional focus: focus on the failing tests"));
            }
            other => panic!("expected the summarization user prompt, got {other:?}"),
        }

        let update = CompactionPlan {
            previous_summary: Some("old summary".to_string()),
            ..plan
        };
        let prompt = summary_prompt(&update, None);
        assert!(prompt.contains("<previous-summary>\nold summary\n</previous-summary>"));
        assert!(prompt.contains(UPDATE_SUMMARIZATION_PROMPT));
        assert!(!prompt.contains(SUMMARIZATION_PROMPT));
    }

    #[test]
    fn tool_results_are_truncated_in_the_summary_prompt() {
        let mut session = session();
        session.append_user(&padded("u1-", 40)).unwrap();
        let call = append_tool_call(&mut session, "call-1", "bash", json!({ "command": "big" }));
        let long = format!("{}{}", "z".repeat(3000), "END");
        append_tool_result(&mut session, &call, &long);
        append_assistant(&mut session, "final answer");

        let plan = prepare(&session, &settings(1)).expect("a plan");
        let prompt = summary_prompt(&plan, None);
        assert!(prompt.contains("[Tool result]: "));
        assert!(prompt.contains("[... 1003 more characters truncated]"));
        assert!(!prompt.contains("END"));
    }

    #[tokio::test]
    async fn summarization_failures_do_not_write_an_entry() {
        for events in [
            vec![StreamEvent::Done {
                stop_reason: StopReason::Length,
                usage: Usage::default(),
                response_model: None,
            }],
            vec![StreamEvent::Error {
                message: "boom".to_string(),
                retryable: false,
                retry_after: None,
            }],
            vec![
                StreamEvent::ToolCallEnd {
                    index: 0,
                    id: "call-1".to_string(),
                    name: "bash".to_string(),
                    arguments: json!({}),
                },
                StreamEvent::Done {
                    stop_reason: StopReason::Stop,
                    usage: Usage::default(),
                    response_model: None,
                },
            ],
        ] {
            let mut session = session();
            session.append_user(&padded("u1-", 40)).unwrap();
            append_assistant(&mut session, &padded("a1-", 40));
            session.append_user(&padded("u2-", 40)).unwrap();
            append_assistant(&mut session, &padded("a2-", 40));

            let entries_before = session.entries().to_vec();
            let history_before = session.history().to_vec();
            let usage_before = session.usage();
            let provider = ScriptedProvider::new(vec![events]);

            let err = compact(
                &provider,
                &request(),
                &mut session,
                &settings(15),
                "sys",
                None,
            )
            .await
            .expect_err("summarization fails");

            assert_eq!(err.exit_code(), 1);
            assert_eq!(session.entries(), entries_before.as_slice());
            assert_eq!(session.history(), history_before.as_slice());
            assert_eq!(session.usage(), usage_before);
        }
    }

    #[tokio::test]
    async fn successful_compaction_writes_the_entry_and_rebuilds_the_context() {
        let mut session = session();
        session.append_user(&padded("u1-", 40)).unwrap();
        let read_call = append_tool_call(
            &mut session,
            "call-read",
            "read",
            json!({ "path": "src/lib.rs" }),
        );
        append_tool_result(&mut session, &read_call, "fn main() {}");
        let edit_call = append_tool_call(
            &mut session,
            "call-edit",
            "edit",
            json!({ "path": "src/main.rs" }),
        );
        append_tool_result(&mut session, &edit_call, "ok");
        append_assistant(&mut session, &padded("done-", 40));
        let kept = session.append_user("recent question").unwrap();
        let parent_id = session
            .entries()
            .last()
            .map(|entry| entry.id.clone())
            .unwrap();

        let provider =
            ScriptedProvider::new(vec![summary_events("## Goal\nship compaction", 100, 20)]);
        let result = compact(
            &provider,
            &request(),
            &mut session,
            &settings(4),
            "the full system prompt",
            Some("mention the tests"),
        )
        .await
        .unwrap()
        .expect("compacted");

        let entry = session.entries().last().unwrap();
        assert_eq!(entry.entry_type, "compaction");
        assert!(!entry.id.is_empty());
        assert_eq!(entry.parent_id.as_deref(), Some(parent_id.as_str()));
        assert_eq!(entry.timestamp.len(), 24);
        assert_eq!(entry.data["firstKeptEntryId"], json!(kept));
        assert_eq!(entry.data["tokensBefore"], json!(result.tokens_before));
        assert!(entry.data["tokensBefore"].as_u64().unwrap() > 0);
        assert_eq!(entry.data["usage"]["input"], json!(100));
        assert_eq!(entry.data["usage"]["output"], json!(20));
        assert_eq!(entry.data["usage"]["totalTokens"], json!(120));
        assert!((entry.data["usage"]["cost"]["total"].as_f64().unwrap() - 0.00014).abs() < 1e-12);
        assert_eq!(
            entry.data["details"],
            json!({
                "readFiles": ["src/lib.rs"],
                "modifiedFiles": ["src/main.rs"],
            })
        );
        assert_eq!(
            entry.data["systemMessage"],
            json!({
                "role": "system",
                "content": "the full system prompt",
                "sections": {},
                "toolsAdded": [],
                "timestamp": entry.data["systemMessage"]["timestamp"],
            })
        );
        assert!(entry.data["summary"].as_str().unwrap().contains("## Goal"));
        assert!(
            entry.data["summary"]
                .as_str()
                .unwrap()
                .contains("<read-files>")
        );
        assert_eq!(result.first_kept_entry_id, kept);

        // Usage from the summarization counts toward the session totals.
        assert_eq!(session.usage().input, 100);
        assert_eq!(session.usage().output, 20);
        assert_eq!(session.usage().total_tokens, 120);

        let history = session.history();
        assert!(matches!(
            history.first(),
            Some(Message::System { content }) if content == "the full system prompt"
        ));
        match &history[1] {
            Message::User { content } => {
                assert!(content.contains("ship compaction"));
                assert!(content.contains("compacted into the following summary"));
            }
            other => panic!("expected the summary user message, got {other:?}"),
        }
        assert_eq!(
            history.last(),
            Some(&Message::User {
                content: "recent question".to_string()
            })
        );
        assert!(result.tokens_after > 0);

        // The request carries the prompts and the custom focus.
        let requests = provider.requests();
        assert_eq!(requests.len(), 1);
        match &requests[0].messages[1] {
            Message::User { content } => {
                assert!(content.contains("Additional focus: mention the tests"));
                assert!(content.contains("[Assistant tool calls]: read(path=\"src/lib.rs\")"));
            }
            other => panic!("expected the summarization prompt, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn compaction_round_trips_through_the_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut diagnostics = Diagnostics::new();
        let mut session =
            Session::open_file(&path, dir.path(), Some("round-trip"), &mut diagnostics).unwrap();

        session.append_user(&padded("u1-", 40)).unwrap();
        append_assistant(&mut session, &padded("a1-", 40));
        let kept = session.append_user("kept question").unwrap();
        append_assistant(&mut session, "kept answer");

        let provider = ScriptedProvider::new(vec![summary_events(
            "## Goal
round trip",
            7,
            3,
        )]);
        compact(
            &provider,
            &request(),
            &mut session,
            &settings(4),
            "sys",
            None,
        )
        .await
        .unwrap()
        .expect("compacted");
        let usage = session.usage();
        drop(session);

        let reopened =
            Session::open_file(&path, dir.path(), Some("round-trip"), &mut diagnostics).unwrap();
        let restored = reopened.usage();
        assert_eq!(restored.input, usage.input);
        assert_eq!(restored.output, usage.output);
        assert_eq!(restored.total_tokens, usage.total_tokens);
        assert!((restored.cost.total - usage.cost.total).abs() < 1e-12);
        assert_eq!(reopened.entries().last().unwrap().entry_type, "compaction");
        let history = reopened.history();
        assert!(matches!(
            history.first(),
            Some(Message::System { content }) if content == "sys"
        ));
        assert!(match &history[1] {
            Message::User { content } => content.contains("round trip"),
            other => panic!("expected the summary, got {other:?}"),
        });
        assert!(history.iter().any(|message| {
            matches!(message, Message::User { content } if content == "kept question")
        }));
        assert!(history.iter().any(|message| {
            matches!(message, Message::Assistant { content, .. } if content.as_deref() == Some("kept answer"))
        }));
        let first_kept = reopened.entries().iter().find(|entry| entry.id == kept);
        assert!(
            first_kept.is_some(),
            "firstKeptEntryId identifies a real entry"
        );
    }

    #[tokio::test]
    async fn a_context_that_already_fits_is_not_compacted() {
        let mut session = session();
        session.append_user("short").unwrap();
        append_assistant(&mut session, "answer");
        let entries = session.entries().len();
        let provider = ScriptedProvider::new(vec![summary_events("unused", 1, 1)]);

        let result = compact(
            &provider,
            &request(),
            &mut session,
            &settings(100_000),
            "sys",
            None,
        )
        .await
        .unwrap();

        assert!(result.is_none());
        assert_eq!(session.entries().len(), entries);
        assert!(provider.requests().is_empty());
    }
}
