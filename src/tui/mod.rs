//! Inline ratatui chat UI (spec sections 11.1–11.7).
//!
//! The viewport is appended below normal terminal scrollback; completed
//! transcript lines are committed with `Terminal::insert_before` and only the
//! last [`transcript::TAIL_LINES`] physical rows stay inside the viewport. No
//! alternate screen is used. [`Transcript`], [`Editor`], and [`keys`] are pure
//! so a future fullscreen viewport can reuse them with a different renderer.
//!
//! This module owns only the real-terminal event loop. Rendering lives in
//! [`render`] and is snapshot-tested with `TestBackend`.

pub mod editor;
pub mod keys;
pub mod render;
pub mod startup;
pub mod status;
pub mod terminal;
pub mod transcript;

use std::cell::{Cell, RefCell};
use std::io::{self, Stdout};
use std::rc::Rc;
use std::time::Duration;

use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::{Terminal, TerminalOptions, Viewport};
use tokio::time::{Interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::agent::{self, AssistantResult, Observer, ToolReport};
use crate::error::AppError;
use crate::exit;
use crate::modes::setup::PreparedBase;
use crate::provider::{ChatRequest, Message, Provider, StopReason, StreamEvent, ToolCall};
use crate::session::Session;
use crate::tools::{ToolContext, ToolSet};

use editor::Editor;
use keys::KeyAction;
use startup::StartupInfo;
use status::Status;
use terminal::TerminalGuard;
use transcript::{LineKind, Transcript};

/// Mutable UI state shared by the renderer and the agent observer.
pub struct UiState {
    /// The observer appends from inside agent callbacks, so the transcript is
    /// shared through `Rc<RefCell<_>>`; rendering borrows it only between
    /// callbacks.
    pub transcript: Rc<RefCell<Transcript>>,
    pub editor: Editor,
    pub status: Status,
    pub hide_thinking: bool,
    pub no_color: bool,
}

impl UiState {
    pub fn new(status: Status, hide_thinking: bool, no_color: bool) -> Self {
        Self {
            transcript: Rc::new(RefCell::new(Transcript::new())),
            editor: Editor::new(),
            status,
            hide_thinking,
            no_color,
        }
    }

    pub fn push(&self, kind: LineKind, text: impl Into<String>) {
        self.transcript.borrow_mut().push(kind, text);
    }
}

/// `NO_COLOR` disables colors unless it is present but empty.
pub fn no_color_from_env() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// Run the inline UI until the user exits or SIGINT arrives.
pub async fn run(
    provider: &dyn Provider,
    mut base: PreparedBase,
    initial_input: String,
) -> Result<i32, AppError> {
    let no_color = no_color_from_env();
    let mut ui = UiState::new(
        Status::new(&base.request.model),
        base.hide_thinking_block,
        no_color,
    );

    let info = StartupInfo::new(
        &base.request.model.qualified_id(),
        base.request.thinking.as_str(),
        &base.context.cwd,
        base.session.id(),
        base.session.file(),
        &base.context_files,
    );
    for line in startup::lines(&info, base.quiet_startup) {
        ui.push(LineKind::Startup, line);
    }
    if !initial_input.is_empty() {
        // Initial positional messages are preloaded into the editor instead of
        // being sent automatically, so the user can review them first.
        ui.editor.set_text(&initial_input);
    }
    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());

    terminal::install_panic_hook();
    let _guard = TerminalGuard::new()?;

    let size = crossterm::terminal::size()
        .map_err(|err| AppError::runtime(format!("cannot read the terminal size: {err}")))?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Inline(render::viewport_height(size.1)),
        },
    )
    .map_err(|err| AppError::runtime(format!("cannot start the TUI: {err}")))?;

    let mut events = EventStream::new();
    let mut ticker = ticker();
    let mut sigint = Sigint::new()?;

    loop {
        redraw(&mut terminal, &ui)?;

        let action = tokio::select! {
            maybe = events.next() => idle_event(maybe, &mut ui)?,
            _ = ticker.tick() => KeyAction::Ignore,
            _ = sigint.recv() => return Err(AppError::interrupted("SIGINT")),
        };

        match action {
            KeyAction::Exit => break,
            KeyAction::Send => {
                let text = ui.editor.take_text();
                if text.trim().is_empty() {
                    continue;
                }
                ui.editor.push_history(&text);
                ui.transcript.borrow_mut().push_user(&text);

                // The session and the provider request each receive the user
                // message exactly once.
                base.session.append_user(&text)?;
                base.request.messages.push(Message::User {
                    content: text.clone(),
                });

                let outcome = run_turn(
                    provider,
                    &mut base.request,
                    &base.tools,
                    &base.context,
                    &mut base.session,
                    &mut ui,
                    &mut terminal,
                    &mut events,
                    &mut ticker,
                    &mut sigint,
                )
                .await?;

                match outcome {
                    TurnOutcome::Completed(Ok(result)) => {
                        if let Some(message) = result.error_message.as_deref() {
                            ui.push(LineKind::Error, format!("error: {message}"));
                        } else if result.stop_reason == Some(StopReason::Length) {
                            ui.push(
                                LineKind::Error,
                                "error: response was truncated (stopReason: length)",
                            );
                        } else if result.stop_reason == Some(StopReason::Aborted) {
                            ui.push(LineKind::Info, "aborted");
                        }
                    }
                    TurnOutcome::Completed(Err(err)) => {
                        ui.push(LineKind::Error, format!("error: {err}"));
                    }
                    TurnOutcome::Aborted => ui.push(LineKind::Info, "aborted"),
                    TurnOutcome::Sigint => return Err(AppError::interrupted("SIGINT")),
                }

                ui.status.set_context(&base.request.messages);
                ui.status.set_usage(&base.session.usage());
                let line = ui.status.line();
                ui.push(LineKind::Info, line);
            }
            KeyAction::Redraw | KeyAction::Abort | KeyAction::Ignore => {}
        }
    }

    leave_viewport(&mut terminal);
    Ok(exit::OK)
}

/// Put the shell prompt below the inline viewport instead of over the status
/// line. Restoration of raw mode and the cursor still happens in the guard.
fn leave_viewport(terminal: &mut Terminal<CrosstermBackend<Stdout>>) {
    let Ok(size) = terminal.size() else {
        return;
    };
    let bottom = size.height.saturating_sub(1);
    let _ = crossterm::execute!(
        io::stdout(),
        crossterm::cursor::MoveTo(0, bottom),
        crossterm::style::Print("\n")
    );
    let _ = terminal.show_cursor();
}

/// Outcome of one agent turn.
enum TurnOutcome {
    Completed(Result<AssistantResult, AppError>),
    Aborted,
    Sigint,
}

/// Run one turn while streaming into the UI.
///
/// The future is boxed so Esc/Ctrl+C can drop it immediately after cancelling
/// the tool token; dropping it also stops provider streaming.
#[allow(clippy::too_many_arguments)]
async fn run_turn(
    provider: &dyn Provider,
    request: &mut ChatRequest,
    tools: &ToolSet,
    context: &ToolContext,
    session: &mut Session,
    ui: &mut UiState,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    events: &mut EventStream,
    ticker: &mut Interval,
    sigint: &mut Sigint,
) -> Result<TurnOutcome, AppError> {
    let cancel = CancellationToken::new();
    let mut context = context.clone();
    context.cancel = Some(cancel.clone());

    let conversation: Rc<RefCell<Vec<Message>>> = Rc::new(RefCell::new(Vec::new()));
    let observer = UiObserver::new(
        ui.transcript.clone(),
        conversation.clone(),
        ui.hide_thinking,
    );

    ui.status.running = true;
    redraw(terminal, ui)?;

    let outcome = {
        let mut future = Box::pin(agent::run_with_observer(
            provider,
            request,
            tools,
            &context,
            Some(session),
            Some(&observer),
        ));

        loop {
            tokio::select! {
                result = future.as_mut() => break TurnOutcome::Completed(result),
                maybe = events.next() => {
                    match maybe {
                        Some(Ok(Event::Key(key))) => {
                            if keys::handle(&mut ui.editor, key, true) == KeyAction::Abort {
                                cancel.cancel();
                                break TurnOutcome::Aborted;
                            }
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            break TurnOutcome::Completed(Err(AppError::runtime(format!(
                                "cannot read terminal input: {err}"
                            ))));
                        }
                        None => {
                            break TurnOutcome::Completed(Err(AppError::runtime(
                                "terminal input stream ended",
                            )));
                        }
                    }
                }
                _ = ticker.tick() => {}
                _ = sigint.recv() => {
                    cancel.cancel();
                    break TurnOutcome::Sigint;
                }
            }
            redraw(terminal, ui)?;
        }
    };

    ui.status.running = false;
    // If the future was dropped mid-stream, the observer never saw
    // `message_end`; close the partial line so the next response starts fresh.
    ui.transcript.borrow_mut().finish_stream();
    // The agent future (and its borrow of `session`) is gone here, so the
    // conversation can be appended for the next request. An aborted, truncated,
    // or errored round can leave an assistant tool call with no stored result;
    // like session restore, synthesize the missing error result so the next
    // provider request is valid.
    let mut new_messages = conversation.borrow_mut().drain(..).collect::<Vec<_>>();
    repair_missing_tool_results(&mut new_messages);
    request.messages.extend(new_messages);
    Ok(outcome)
}

/// Placeholder result matching `session`'s interrupted-history repair.
const MISSING_TOOL_RESULT: &str = "No result was recorded for this tool call.";

/// Append an error result for every retained assistant tool call that has no
/// following result before the next non-tool-result message.
fn repair_missing_tool_results(messages: &mut Vec<Message>) {
    let mut repaired = Vec::with_capacity(messages.len());
    let mut pending: Vec<(String, String)> = Vec::new();

    for message in messages.drain(..) {
        match &message {
            Message::Assistant { tool_calls, .. } => {
                flush_missing_results(&mut repaired, &mut pending);
                pending = tool_calls
                    .iter()
                    .map(|call| (call.id.clone(), call.name.clone()))
                    .collect();
                repaired.push(message);
            }
            Message::ToolResult {
                tool_call_id,
                name,
                content,
                is_error,
            } => {
                pending.retain(|(id, _)| id != tool_call_id);
                repaired.push(Message::ToolResult {
                    tool_call_id: tool_call_id.clone(),
                    name: name.clone(),
                    content: content.clone(),
                    is_error: *is_error,
                });
            }
            Message::System { .. } | Message::User { .. } => {
                flush_missing_results(&mut repaired, &mut pending);
                repaired.push(message);
            }
        }
    }

    flush_missing_results(&mut repaired, &mut pending);
    *messages = repaired;
}

fn flush_missing_results(messages: &mut Vec<Message>, pending: &mut Vec<(String, String)>) {
    for (tool_call_id, name) in pending.drain(..) {
        messages.push(Message::ToolResult {
            tool_call_id,
            name,
            content: MISSING_TOOL_RESULT.to_string(),
            is_error: true,
        });
    }
}

/// Agent observer that streams text and records the conversation.
struct UiObserver {
    transcript: Rc<RefCell<Transcript>>,
    conversation: Rc<RefCell<Vec<Message>>>,
    hide_thinking: bool,
    saw_text: Cell<bool>,
    saw_thinking: Cell<bool>,
}

impl UiObserver {
    fn new(
        transcript: Rc<RefCell<Transcript>>,
        conversation: Rc<RefCell<Vec<Message>>>,
        hide_thinking: bool,
    ) -> Self {
        Self {
            transcript,
            conversation,
            hide_thinking,
            saw_text: Cell::new(false),
            saw_thinking: Cell::new(false),
        }
    }
}

impl Observer for UiObserver {
    fn message_start(&self, _timestamp: i64) {
        self.saw_text.set(false);
        self.saw_thinking.set(false);
    }

    fn stream_event(&self, event: &StreamEvent) {
        match event {
            StreamEvent::TextDelta { delta, .. } => {
                self.saw_text.set(true);
                self.transcript
                    .borrow_mut()
                    .stream(LineKind::Assistant, delta);
            }
            StreamEvent::ThinkingDelta { delta, .. } if !self.hide_thinking => {
                self.saw_thinking.set(true);
                self.transcript
                    .borrow_mut()
                    .stream(LineKind::Thinking, delta);
            }
            _ => {}
        }
    }

    fn message_end(&self, result: &AssistantResult) {
        self.transcript.borrow_mut().finish_stream();

        // Some providers only emit a terminal block event; fall back to the
        // authoritative message text when no deltas arrived. Thinking is
        // rendered before the answer.
        if !self.hide_thinking && !self.saw_thinking.get() && !result.thinking.is_empty() {
            self.transcript.borrow_mut().push_thinking(&result.thinking);
        }
        if !self.saw_text.get() && !result.text.is_empty() {
            self.transcript
                .borrow_mut()
                .push_multiline(LineKind::Assistant, &result.text);
        }

        // Match the session's projection: empty assistant messages are not
        // usable as conversation history.
        if !result.text.is_empty() || !result.tool_calls.is_empty() {
            self.conversation.borrow_mut().push(Message::Assistant {
                content: (!result.text.is_empty()).then(|| result.text.clone()),
                tool_calls: result.tool_calls.clone(),
            });
        }
    }

    fn tool_start(&self, call: &ToolCall) {
        self.transcript.borrow_mut().push(
            LineKind::Tool,
            format!("{}({})", call.name, compact_arguments(&call.arguments)),
        );
    }

    fn tool_end(&self, _call: &ToolCall, output: &crate::tools::ToolOutput, _duration: Duration) {
        // Ticket 13 only needs a non-crashing one-line summary; full tool
        // rendering and Ctrl+O belong to ticket 14.
        let first = output.content.lines().next().unwrap_or_default();
        let kind = if output.is_error {
            LineKind::ToolError
        } else {
            LineKind::ToolResult
        };
        self.transcript
            .borrow_mut()
            .push(kind, format!("  {first}"));
    }

    fn turn_end(&self, reports: &[ToolReport]) {
        let mut conversation = self.conversation.borrow_mut();
        for report in reports {
            conversation.push(Message::ToolResult {
                tool_call_id: report.call.id.clone(),
                name: report.call.name.clone(),
                content: report.output.content.clone(),
                is_error: report.output.is_error,
            });
        }
    }
}

/// Compact tool arguments for the one-line call summary.
fn compact_arguments(arguments: &serde_json::Value) -> String {
    let text = arguments.to_string();
    if text.chars().count() <= 60 {
        text
    } else {
        let mut truncated = text.chars().take(60).collect::<String>();
        truncated.push('…');
        truncated
    }
}

/// Handle one idle terminal event.
fn idle_event(event: Option<io::Result<Event>>, ui: &mut UiState) -> Result<KeyAction, AppError> {
    match event {
        Some(Ok(Event::Key(key))) => Ok(keys::handle(&mut ui.editor, key, false)),
        Some(Ok(Event::Paste(text))) => Ok(keys::handle_paste(&mut ui.editor, &text)),
        Some(Ok(_)) => Ok(KeyAction::Ignore),
        Some(Err(err)) => Err(AppError::runtime(format!(
            "cannot read terminal input: {err}"
        ))),
        None => Err(AppError::runtime("terminal input stream ended")),
    }
}

/// Commit lines that left the tail, then redraw the viewport.
fn redraw(terminal: &mut Terminal<CrosstermBackend<Stdout>>, ui: &UiState) -> Result<(), AppError> {
    let area = terminal.get_frame().area();
    let width = area.width as usize;
    let layout = render::layout(area.height, ui.editor.line_count());

    let committed = ui
        .transcript
        .borrow_mut()
        .commit(width, layout.tail as usize);
    if !committed.is_empty() {
        terminal
            .insert_before(committed.len() as u16, |buffer| {
                render::draw_committed(buffer, &committed, ui.no_color)
            })
            .map_err(|err| AppError::runtime(format!("cannot scroll the terminal: {err}")))?;
    }

    terminal
        .draw(|frame| render::draw(frame, ui))
        .map_err(|err| AppError::runtime(format!("cannot draw the TUI: {err}")))?;
    Ok(())
}

fn ticker() -> Interval {
    let mut interval = tokio::time::interval(Duration::from_millis(66));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    interval
}

/// External SIGINT source. In raw mode Ctrl+C arrives as a key event; this
/// handles a signal sent by another process.
struct Sigint {
    #[cfg(unix)]
    inner: tokio::signal::unix::Signal,
}

impl Sigint {
    fn new() -> Result<Self, AppError> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let inner = signal(SignalKind::interrupt())
                .map_err(|err| AppError::runtime(format!("cannot listen for SIGINT: {err}")))?;
            Ok(Self { inner })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }

    async fn recv(&mut self) {
        #[cfg(unix)]
        {
            self.inner.recv().await;
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(test)]
mod tests;
