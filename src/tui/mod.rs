//! Ratatui chat UI (spec sections 11.1–11.7 and 11.11).
//!
//! Two viewports share the transcript, editor, completion, and status state:
//! Fullscreen (the v0.2 default) renders a transcript that fills the area above
//! a bottom dock inside the alternate screen, while Inline keeps the v1
//! behavior below normal terminal scrollback with `Terminal::insert_before`.
//! [`Transcript`], [`Editor`], [`keys`], [`viewport`], and [`render`] are pure so
//! both viewports render into `TestBackend` snapshots without a real terminal.
//!
//! This module owns only the real-terminal event loop. Rendering lives in
//! [`render`] and is snapshot-tested with `TestBackend`.

pub mod actions;
pub mod activity;
pub mod blocks;
pub mod commands;
pub mod completion;
pub mod dock;
pub mod editor;
pub mod footer;
pub mod fuzzy;
pub mod git;
pub mod golden;
pub mod keys;
pub mod markdown;
pub mod mouse;
pub mod pending;
pub mod render;
pub mod replay;
pub mod selector;
pub mod startup;
pub mod status;
pub mod terminal;
pub mod theme;
pub mod tool_render;
pub mod tools;
pub mod transcript;
pub mod viewport;

use std::cell::{Cell, RefCell};
use std::io::{self, Stdout};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use crossterm::event::{
    Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use futures::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::{Terminal, TerminalOptions, Viewport};
use tokio::time::{Interval, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::agent::{self, AssistantResult, Observer, ToolReport};
use crate::config::settings::QuietStartup;
use crate::error::AppError;
use crate::exit;
use crate::modes::setup::PreparedBase;
use crate::provider::{ChatRequest, Message, Provider, StopReason, StreamEvent, ToolCall};
use crate::session::{self, Session};
use crate::shell;
use crate::tools::{ToolContext, ToolSet};

use commands::{Command, Input};
use completion::CompletionState;
use editor::Editor;
use footer::FooterState;
use keys::KeyAction;
use keys::ScrollAction;
use mouse::{HitTarget, hit_test};
use pending::PendingState;
use startup::HeaderState;
use startup::StartupInfo;
use status::Status;
use terminal::TerminalGuard;
use tools::ToolDisplay;
use transcript::{LineKind, Transcript};
use viewport::{ScrollView, ViewportMode};

/// Redraw tick: advances the spinner and retry countdowns (spec 11.11.3).
pub const TICK_MS: u64 = 66;

/// Mutable UI state shared by the renderer and the agent observer.
pub struct UiState {
    /// The observer appends from inside agent callbacks, so the transcript is
    /// shared through `Rc<RefCell<_>>`; rendering borrows it only between
    /// callbacks.
    pub transcript: Rc<RefCell<Transcript>>,
    pub editor: Editor,
    pub status: Status,
    /// Shared with the observer so `Ctrl+T` changes subsequent deltas without
    /// rewriting committed lines.
    pub hide_thinking: Rc<Cell<bool>>,
    /// Most-recent tool result, kept for `Ctrl+O`.
    pub tools: Rc<RefCell<Option<ToolDisplay>>>,
    pub completion: CompletionState,
    pub no_color: bool,
    /// Fullscreen transcript scroll state. Inline mode leaves it unused.
    pub scroll: ScrollView,
    /// The resolved viewport mode for this run.
    pub mode: ViewportMode,
    /// Fullscreen footer values (cwd, git branch, session name, thinking).
    pub footer: FooterState,
    /// Fullscreen startup header and loaded-resources block.
    pub header: HeaderState,
    /// Queued user messages rendered at the top of the dock. Empty by default,
    /// which collapses the section to zero rows.
    pub pending: PendingState,
    /// Clickable document rows recorded by the last fullscreen draw. Mouse
    /// clicks are resolved against these regions, never against the editor.
    pub hit_regions: Vec<mouse::HitRegion>,
    /// Fullscreen per-block thinking collapse state. `Ctrl+T` writes here; the
    /// renderer only reads it, so the state survives streaming updates and
    /// resizes because it is keyed by transcript block id.
    pub thinking: RefCell<blocks::ThinkingState>,
    /// Fullscreen per-card tool expansion state, keyed by tool card id.
    /// `Ctrl+O` toggles it so tool height changes never move a scrolled view.
    pub tools_expanded: RefCell<tool_render::ToolExpandState>,
    /// Cached Fullscreen document and per-block physical lines. Scrolling
    /// reuses them instead of re-laying the whole history every frame.
    pub document_cache: RefCell<render::DocumentCache>,
    /// Shared with the observer: retry callbacks update the editor border.
    pub activity: Rc<Cell<activity::Activity>>,
    /// Spinner frame, advanced by [`UiState::tick`].
    pub spinner_frame: usize,
    /// `quietStartup` for the current run, so a replayed Inline transcript can
    /// restore the same startup lines `/resume` and `/new` clear.
    pub startup_quiet: QuietStartup,
    /// The picker `/model` and `/resume` open, if one is up.
    ///
    /// It takes the keys while it is open: the editor is not being typed into,
    /// the picker is being navigated. `None` is the normal state.
    pub selector: Option<selector::Selector>,
}

impl UiState {
    pub fn new(status: Status, hide_thinking: bool, no_color: bool) -> Self {
        Self {
            transcript: Rc::new(RefCell::new(Transcript::new())),
            editor: Editor::new(),
            status,
            hide_thinking: Rc::new(Cell::new(hide_thinking)),
            tools: Rc::new(RefCell::new(None)),
            completion: CompletionState::new(),
            no_color,
            scroll: ScrollView::new(),
            mode: ViewportMode::Inline,
            footer: FooterState::default(),
            header: HeaderState::default(),
            pending: PendingState::new(),
            hit_regions: Vec::new(),
            thinking: RefCell::new(blocks::ThinkingState::new()),
            tools_expanded: RefCell::new(tool_render::ToolExpandState::new()),
            document_cache: RefCell::new(render::DocumentCache::default()),
            activity: Rc::new(Cell::new(activity::Activity::Idle)),
            spinner_frame: 0,
            startup_quiet: QuietStartup::default(),
            selector: None,
        }
    }

    /// Advance time-based chrome by one redraw tick.
    ///
    /// Keeping this out of the renderer makes every snapshot deterministic:
    /// tests render a fixed frame while the event loop animates the spinner and
    /// counts down retries.
    pub fn tick(&mut self) {
        self.spinner_frame = self.spinner_frame.wrapping_add(1);
        let activity = self.activity.get();
        self.activity.set(activity.tick(TICK_MS));
    }

    /// Set the agent activity and keep the inline `running` flag in sync.
    pub fn set_activity(&mut self, activity: activity::Activity) {
        self.activity.set(activity);
        self.status.running = activity.is_busy();
    }

    /// Apply a fullscreen scroll key.
    pub fn apply_scroll(&mut self, action: ScrollAction) {
        match action {
            ScrollAction::LineUp => self.scroll.scroll_up(1),
            ScrollAction::LineDown => self.scroll.scroll_down(1),
            ScrollAction::PageUp => self.scroll.page_up(),
            ScrollAction::PageDown => self.scroll.page_down(),
            ScrollAction::Home => self.scroll.home(),
            ScrollAction::End => self.scroll.end(),
        }
    }

    /// Apply a mouse event and return whether the frame needs a redraw.
    ///
    /// The wheel scrolls the transcript. A left click resolves the document row
    /// under the pointer against the regions recorded by the last draw and
    /// toggles a tool card, a thinking block, or the header/resources block.
    /// Clicks on the dock, on empty transcript rows, or with any other button
    /// are ignored, so the editor buffer never changes because of a mouse
    /// event. picro never implements its own copy selection: drags and button
    /// releases are ignored, and the terminal's selection modifier (usually
    /// Shift) keeps native text selection available while capture is on.
    pub fn apply_mouse(&mut self, mouse: MouseEvent) -> bool {
        if !self.mode.is_fullscreen() {
            return false;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.scroll.wheel_up();
                true
            }
            MouseEventKind::ScrollDown => {
                self.scroll.wheel_down();
                true
            }
            MouseEventKind::Down(MouseButton::Left) => self.click(mouse.row as usize),
            _ => false,
        }
    }

    /// Hover state and column-wise hit targets do not exist yet, so a click is
    /// resolved by row alone and never reaches the editor.
    fn click(&mut self, row: usize) -> bool {
        // The transcript occupies the rows above the dock. `viewport_height`
        // is measured by the last draw, so a click below it belongs to the
        // dock and never to a transcript block.
        if row >= self.scroll.viewport_height() {
            return false;
        }
        let line = self.scroll.top() + row;
        match hit_test(&self.hit_regions, line) {
            Some(HitTarget::Tool(id)) => {
                self.tools_expanded.borrow_mut().toggle(id);
                true
            }
            Some(HitTarget::Thinking(block)) => {
                self.thinking.borrow_mut().toggle(block);
                true
            }
            Some(HitTarget::Resources) => {
                self.header.toggle_resources();
                true
            }
            None => false,
        }
    }

    /// Replace the queued pending messages.
    ///
    /// Follow-up/steering submission is still disabled while a turn runs (spec
    /// 11.4); this is the presentation state used by the dock and tests.
    pub fn set_pending<I, S>(&mut self, messages: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.pending.set_messages(messages);
    }

    /// Clear the pending block, collapsing it to zero rows.
    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    /// Record the startup summary for the active viewport.
    ///
    /// Fullscreen renders it as a header block at the top of the transcript;
    /// Inline keeps the v1 behavior of appending plain startup lines.
    pub fn set_startup(
        &mut self,
        info: &StartupInfo,
        quiet: crate::config::settings::QuietStartup,
    ) {
        self.startup_quiet = quiet;
        self.header = HeaderState::from_startup(info, quiet);
        if self.mode.is_fullscreen() {
            return;
        }
        for line in startup::lines(info, quiet) {
            self.push(LineKind::Startup, line);
        }
    }

    /// Replace the transcript with the startup summary and nothing else.
    ///
    /// `/resume` and `/new` call this before rendering their new content. The
    /// Fullscreen header lives outside the transcript and is untouched; Inline
    /// startup lines are re-emitted because they are ordinary transcript lines.
    /// Rows Inline already committed to the terminal scrollback cannot be
    /// erased, so this only clears the tail (spec 11.2).
    pub fn reset_transcript(&mut self) {
        self.transcript.borrow_mut().clear();
        self.scroll = ScrollView::new();
        *self.thinking.borrow_mut() = blocks::ThinkingState::new();
        *self.tools_expanded.borrow_mut() = tool_render::ToolExpandState::new();
        *self.tools.borrow_mut() = None;
        self.pending.clear();
        self.hit_regions.clear();

        if !self.mode.is_fullscreen() {
            if let Some(info) = self.header.info.clone() {
                for line in startup::lines(&info, self.startup_quiet) {
                    self.push(LineKind::Startup, line);
                }
            }
        }
    }

    /// Append one session's restored history to the transcript.
    ///
    /// `--continue` calls this after the startup summary; `/resume` calls
    /// [`Self::reset_transcript`] first so the previous conversation is gone.
    pub fn replay_session(&mut self, session: &Session) {
        let hide_thinking = self.hide_thinking.get();
        replay::replay_session(&mut self.transcript.borrow_mut(), session, hide_thinking);
    }

    pub fn push(&self, kind: LineKind, text: impl Into<String>) {
        let mut transcript = self.transcript.borrow_mut();
        // A toggle or expansion can happen while a response is streaming. Close
        // the partial line first so the new block is not rendered before text
        // that was produced earlier.
        transcript.finish_stream();
        transcript.push(kind, text);
    }

    /// Recompute completion candidates after an editor change.
    pub fn refresh_completion(&mut self, cwd: &Path) {
        self.completion.refresh(&self.editor, cwd);
    }

    /// `Ctrl+T`: toggle thinking display.
    ///
    /// Inline keeps the v1 behavior: the flag only affects subsequent thinking
    /// deltas and an info line reports the new state. Fullscreen additionally
    /// collapses or expands the newest thinking block, so `Ctrl+T` acts on the
    /// block the user is currently looking at; the per-block state is keyed by
    /// block id and therefore survives streaming deltas.
    pub fn toggle_thinking(&self) {
        let hidden = !self.hide_thinking.get();
        self.hide_thinking.set(hidden);
        if self.mode.is_fullscreen() {
            if let Some(block) = self.transcript.borrow().last_thinking_block() {
                self.thinking.borrow_mut().toggle(block);
            }
            return;
        }
        self.push(
            LineKind::Info,
            format!(
                "thinking display: {}",
                if hidden { "hidden" } else { "shown" }
            ),
        );
    }

    /// `Ctrl+O`: expand the most-recent tool output.
    ///
    /// Inline keeps the v1 behavior of appending the complete result as a new
    /// block. Fullscreen toggles the newest tool card instead, so a second press
    /// collapses it again and the scroll position stays where the user left it.
    pub fn expand_last_tool(&self) {
        if self.mode.is_fullscreen() {
            let id = self.transcript.borrow().last_tool().map(|tool| tool.id);
            if let Some(id) = id {
                self.tools_expanded.borrow_mut().toggle(id);
            }
            return;
        }

        let tools = self.tools.borrow();
        let Some(display) = tools.as_ref() else {
            self.push(LineKind::Info, "no tool output to expand");
            return;
        };

        let kind = if display.is_error {
            LineKind::ToolError
        } else {
            LineKind::ToolResult
        };
        self.push(LineKind::Info, format!("[tool result: {}]", display.name));
        if display.result.is_empty() {
            self.push(kind, "  (no output)");
            return;
        }
        for line in display.result.lines() {
            self.push(kind, format!("  {line}"));
        }
    }
}

/// `NO_COLOR` disables colors unless it is present but empty.
pub fn no_color_from_env() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// Run the UI until the user exits or SIGINT arrives.
pub async fn run(
    provider: &dyn Provider,
    mut base: PreparedBase,
    initial_input: String,
) -> Result<i32, AppError> {
    let no_color = no_color_from_env();
    let mode = resolved_viewport_mode(&base);
    let mut ui = UiState::new(
        Status::new(&base.request.model),
        base.hide_thinking_block,
        no_color,
    );
    ui.mode = mode;

    let info = StartupInfo::new(
        &base.request.model.qualified_id(),
        base.request.thinking.as_str(),
        &base.context.cwd,
        base.session.id(),
        base.session.file(),
        &base.context_files,
        startup::ResourceCounts::new(base.skills.len(), base.prompt_templates.len()),
    );
    ui.set_startup(&info, base.quiet_startup);
    // Opening an existing session (`--continue` or `--session`) starts with the
    // restored conversation instead of an empty transcript (TUI-08). A fresh
    // session has no projected history, so nothing is replayed.
    replay_startup_history(&mut ui, &base.session);
    ui.completion.set_extras(commands::resource_candidates(
        &base.skills,
        &base.prompt_templates,
        base.enable_skill_commands,
    ));
    if !initial_input.is_empty() {
        // Initial positional messages are preloaded into the editor instead of
        // being sent automatically, so the user can review them first.
        ui.editor.set_text(&initial_input);
    }
    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
    ui.footer = FooterState::detect(&base.context.cwd, base.request.thinking.as_str());
    ui.footer.session = footer::session_name(base.session.entries()).map(str::to_string);

    terminal::install_panic_hook();
    let _guard = TerminalGuard::new(mode)?;

    let size = crossterm::terminal::size()
        .map_err(|err| AppError::runtime(format!("cannot read the terminal size: {err}")))?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = match mode {
        ViewportMode::Inline => Terminal::with_options(
            backend,
            TerminalOptions {
                viewport: Viewport::Inline(render::viewport_height(size.1)),
            },
        ),
        ViewportMode::Fullscreen => Terminal::new(backend),
    }
    .map_err(|err| AppError::runtime(format!("cannot start the TUI: {err}")))?;

    let mut events = EventStream::new();
    let mut ticker = ticker();
    let mut sigint = Sigint::new()?;

    loop {
        redraw(&mut terminal, &mut ui)?;

        // A picker takes every key while it is open: the editor is not being
        // typed into, the menu is being navigated.
        let mut chosen: Option<(selector::Kind, String)> = None;
        let action = tokio::select! {
            maybe = events.next() => {
                if ui.selector.is_some() {
                    chosen = selector_event(maybe, &mut ui)?;
                    KeyAction::Ignore
                } else {
                    idle_event(maybe, &mut ui, &base.context.cwd)?
                }
            },
            _ = ticker.tick() => {
                ui.tick();
                KeyAction::Ignore
            },
            _ = sigint.recv() => return Err(AppError::interrupted("SIGINT")),
        };

        if let Some((kind, value)) = chosen {
            apply_choice(&mut base, &mut ui, kind, &value);
            continue;
        }

        match action {
            KeyAction::Exit => break,
            KeyAction::Send => {
                let text = ui.editor.take_text();
                if text.trim().is_empty() {
                    ui.completion.clear();
                    continue;
                }
                ui.editor.push_history(&text);
                ui.completion.clear();

                let input = commands::classify(&text);
                match input {
                    Input::Prompt(prompt) => {
                        // A multi-line prompt may still start with a template
                        // command; expansion keeps the rest of the text as args.
                        let prompt = actions::expand_template(&base, &prompt).unwrap_or(prompt);
                        submit_prompt(
                            provider,
                            &mut base,
                            &mut ui,
                            &mut terminal,
                            &mut events,
                            &mut ticker,
                            &mut sigint,
                            prompt,
                        )
                        .await?;
                    }
                    Input::Command(Command::Skill { name, args }) => {
                        if let Some(prompt) =
                            actions::expand_skill(&base, &ui, &name, args.as_deref())
                        {
                            submit_prompt(
                                provider,
                                &mut base,
                                &mut ui,
                                &mut terminal,
                                &mut events,
                                &mut ticker,
                                &mut sigint,
                                prompt,
                            )
                            .await?;
                        }
                    }
                    Input::Command(command) => {
                        // An unknown slash command may be a prompt template; a
                        // built-in or unsupported command always wins.
                        if let Some(prompt) = actions::expand_template(&base, &text) {
                            submit_prompt(
                                provider,
                                &mut base,
                                &mut ui,
                                &mut terminal,
                                &mut events,
                                &mut ticker,
                                &mut sigint,
                                prompt,
                            )
                            .await?;
                        } else if dispatch_command(
                            command,
                            provider,
                            &mut base,
                            &mut ui,
                            &mut terminal,
                            &mut events,
                            &mut ticker,
                            &mut sigint,
                        )
                        .await?
                        {
                            break;
                        }
                    }
                    Input::Shell {
                        command,
                        into_context,
                    } => {
                        if command.trim().is_empty() {
                            let marker = if into_context { "!" } else { "!!" };
                            ui.push(
                                LineKind::Error,
                                format!("error: {marker} requires a command"),
                            );
                        } else {
                            run_shell_command(
                                &mut base,
                                &mut ui,
                                &mut terminal,
                                &mut events,
                                &mut ticker,
                                &mut sigint,
                                command,
                                into_context,
                            )
                            .await?;
                        }
                    }
                }

                ui.refresh_completion(&base.context.cwd);
            }
            KeyAction::ToggleToolExpand => ui.expand_last_tool(),
            KeyAction::ToggleThinking => ui.toggle_thinking(),
            KeyAction::ListModels => {
                if let Some(open) = model_selector(&base, &mut ui) {
                    ui.selector = Some(open);
                }
            }
            KeyAction::CycleThinking => {
                if let Err(err) = actions::cycle_thinking(&mut base, &mut ui) {
                    ui.push(LineKind::Error, format!("error: {err}"));
                }
            }
            KeyAction::Redraw | KeyAction::Abort | KeyAction::Ignore => {}
        }
    }

    if mode.is_fullscreen() {
        let _ = terminal.show_cursor();
    } else {
        leave_viewport(&mut terminal);
    }
    Ok(exit::OK)
}

/// Replay the restored history of an already-open session at startup.
///
/// The session projection is the source of truth: only a session whose
/// provider context is non-empty (`--continue`/`--session`) renders history, so
/// a brand-new session with just its system entry stays empty.
pub(crate) fn replay_startup_history(ui: &mut UiState, session: &Session) {
    if session.history().is_empty() {
        return;
    }
    ui.replay_session(session);
}

/// The picker `/model` and `Ctrl+L` open, or `None` when there is no model.
///
/// The rows are the configured models with their display names, and the row of
/// the model in use is marked so the menu shows where the session already is.
fn model_selector(base: &PreparedBase, ui: &mut UiState) -> Option<selector::Selector> {
    let models = actions::available_models(base);
    if models.is_empty() {
        ui.push(LineKind::Error, "error: no models available");
        return None;
    }
    let current = base.request.model.qualified_id();
    let entries = models
        .iter()
        .map(|model| {
            let id = model.qualified_id();
            selector::Entry {
                current: id == current,
                label: id.clone(),
                description: model.display_name().unwrap_or_default().to_string(),
                value: id,
            }
        })
        .collect::<Vec<_>>();
    Some(selector::Selector::new(selector::Kind::Model, entries))
}

/// The picker `/resume` opens, or `None` when the directory has no sessions.
///
/// Each row shows the session's name (or first message), its id, and how big
/// and how recent it is: the same three facts the numbered list used to print,
/// now as columns the menu can be read across.
fn session_selector(base: &PreparedBase, ui: &mut UiState) -> Option<selector::Selector> {
    let sessions = actions::available_sessions(base);
    if sessions.is_empty() {
        ui.push(
            LineKind::Error,
            format!("error: no sessions in {}", base.session_dir.display()),
        );
        return None;
    }
    let current = base.session.file().map(|path| path.display().to_string());
    let entries = sessions
        .iter()
        .map(|session| {
            let path = session.path.display().to_string();
            selector::Entry {
                current: current.as_deref() == Some(path.as_str()),
                label: session.label().to_string(),
                description: format!(
                    "{}  {}  {} msgs",
                    session.id,
                    session.modified_label(),
                    session.message_count
                ),
                value: path,
            }
        })
        .collect::<Vec<_>>();
    Some(selector::Selector::new(selector::Kind::Session, entries))
}

/// Resolve `--tui-mode` over `tuiMode`, defaulting to Fullscreen.
fn resolved_viewport_mode(base: &PreparedBase) -> ViewportMode {
    resolve_viewport_mode(base.cli.tui_mode.as_deref(), base.settings.tui_mode)
}

fn resolve_viewport_mode(cli: Option<&str>, setting: ViewportMode) -> ViewportMode {
    cli.and_then(ViewportMode::parse).unwrap_or(setting)
}

/// Append one user message to the transcript, session, and provider request,
/// then run a turn. Skill and prompt template expansion reuse this path so the
/// expanded text is a normal user message everywhere (spec sections 9.7/9.8).
#[allow(clippy::too_many_arguments)]
async fn submit_prompt(
    provider: &dyn Provider,
    base: &mut PreparedBase,
    ui: &mut UiState,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    events: &mut EventStream,
    ticker: &mut Interval,
    sigint: &mut Sigint,
    prompt: String,
) -> Result<(), AppError> {
    // The transcript, session, and provider request each receive the user
    // message once.
    actions::record_prompt(base, ui, &prompt)?;

    let outcome = run_turn(
        provider,
        &mut base.request,
        &base.tools,
        &base.context,
        &mut base.session,
        ui,
        terminal,
        events,
        ticker,
        sigint,
    )
    .await?;

    let mut turn_completed = false;
    match outcome {
        TurnOutcome::Completed(Ok(result)) => {
            if let Some(message) = result.error_message.as_deref() {
                ui.push(LineKind::Error, format!("error: {message}"));
            } else if result.stop_reason == Some(StopReason::Length) {
                ui.push(
                    LineKind::Truncated,
                    "error: response was truncated (stopReason: length)",
                );
            } else if result.stop_reason == Some(StopReason::Aborted) {
                ui.push(LineKind::Aborted, "aborted");
            } else {
                turn_completed = true;
            }
        }
        TurnOutcome::Completed(Err(err)) => {
            ui.push(LineKind::Error, format!("error: {err}"));
        }
        TurnOutcome::Aborted => ui.push(LineKind::Aborted, "aborted"),
        TurnOutcome::Sigint => {
            return Err(AppError::interrupted("SIGINT"));
        }
    }

    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
    // Automatic compaction runs at most once, after a completed turn, before
    // the next user request.
    if turn_completed && actions::auto_compaction_due(base) {
        run_compaction(
            provider, base, ui, terminal, events, ticker, sigint, None, false,
        )
        .await?;
    }
    let line = ui.status.line();
    ui.push(LineKind::Info, line);
    Ok(())
}

/// Execute one slash command. Returns `true` when the UI should exit.
#[allow(clippy::too_many_arguments)]
async fn dispatch_command(
    command: Command,
    provider: &dyn Provider,
    base: &mut PreparedBase,
    ui: &mut UiState,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    events: &mut EventStream,
    ticker: &mut Interval,
    sigint: &mut Sigint,
) -> Result<bool, AppError> {
    let mut exit = false;
    match command {
        Command::Help => {
            for line in commands::help_lines() {
                ui.push(LineKind::Info, line);
            }
        }
        Command::Model(None) => {
            if let Some(open) = model_selector(base, ui) {
                ui.selector = Some(open);
            }
        }
        Command::Model(Some(pattern)) => {
            if let Err(err) = actions::switch_model(base, ui, &pattern) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        Command::Thinking(None) => ui.push(
            LineKind::Error,
            format!(
                "error: usage: /thinking <level>; levels: {}",
                commands::thinking_levels()
            ),
        ),
        Command::Thinking(Some(level)) => {
            if let Err(err) = actions::set_thinking_named(base, ui, &level) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        Command::New => {
            if let Err(err) = actions::new_session(base, ui) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        Command::Resume => {
            if let Some(open) = session_selector(base, ui) {
                ui.selector = Some(open);
            }
        }
        Command::Name(None) => ui.push(LineKind::Error, "error: usage: /name <name>"),
        Command::Name(Some(name)) => {
            if let Err(err) = actions::set_session_name(base, ui, &name) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        Command::Session => actions::session_info(base, ui),
        Command::Compact(instructions) => {
            run_compaction(
                provider,
                base,
                ui,
                terminal,
                events,
                ticker,
                sigint,
                instructions.as_deref(),
                true,
            )
            .await?;
        }
        Command::Reload => {
            if let Err(err) = actions::reload_resources(base, ui) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        Command::Trust => {
            if let Err(err) = actions::save_project_trust(base, ui) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        // `/skill` messages are expanded and submitted by the event loop before
        // static dispatch (they need to run an agent turn).
        Command::Skill { .. } => {}
        Command::Quit => exit = true,
        Command::Unsupported(name) => {
            ui.push(LineKind::Error, format!("error: /{name} is not supported"))
        }
        Command::Unknown(name) => ui.push(
            LineKind::Error,
            format!("error: unknown command /{name}; type /help"),
        ),
    }
    Ok(exit)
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
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    )
    .with_activity(ui.activity.clone());

    ui.set_activity(activity::Activity::Working);
    redraw(terminal, ui)?;

    let outcome = {
        let mut future = Box::pin(agent::run_with_observer_cancel(
            provider,
            request,
            tools,
            &context,
            Some(session),
            Some(&observer),
            Some(cancel.clone()),
        ));

        loop {
            tokio::select! {
                result = future.as_mut() => break TurnOutcome::Completed(result),
                maybe = events.next() => {
                    match maybe {
                        Some(Ok(Event::Key(key))) => {
                            match handle_ui_key(ui, key, true) {
                                KeyAction::Abort => {
                                    cancel.cancel();
                                    break TurnOutcome::Aborted;
                                }
                                KeyAction::ToggleToolExpand => ui.expand_last_tool(),
                                KeyAction::ToggleThinking => ui.toggle_thinking(),
                                _ => {}
                            }
                        }
                        Some(Ok(Event::Mouse(mouse))) => {
                            ui.apply_mouse(mouse);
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
                _ = ticker.tick() => ui.tick(),
                _ = sigint.recv() => {
                    cancel.cancel();
                    break TurnOutcome::Sigint;
                }
            }
            redraw(terminal, ui)?;
        }
    };

    ui.set_activity(activity::Activity::Idle);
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

/// Outcome of one compaction summary request.
enum CompactionOutcome {
    Done(Result<session::compaction::CompactionSummary, AppError>),
    Aborted,
    Sigint,
}

/// Run a manual or automatic compaction while keeping the UI responsive.
///
/// The plan is prepared before the request starts, so a failure or abort never
/// writes an entry and never changes the session. Esc/Ctrl+C drop the request
/// future, which stops provider streaming.
#[allow(clippy::too_many_arguments)]
async fn run_compaction(
    provider: &dyn Provider,
    base: &mut PreparedBase,
    ui: &mut UiState,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    events: &mut EventStream,
    ticker: &mut Interval,
    sigint: &mut Sigint,
    instructions: Option<&str>,
    announce_empty: bool,
) -> Result<(), AppError> {
    let tokens_before = session::compaction::estimate_context_tokens(&base.request.messages);
    let Some(plan) = session::compaction::prepare_with_tokens(
        &base.session,
        &base.settings.compaction,
        tokens_before,
    ) else {
        if announce_empty {
            ui.push(LineKind::Info, "nothing to compact");
        }
        return Ok(());
    };

    ui.set_activity(activity::Activity::Compacting);
    redraw(terminal, ui)?;

    let outcome = {
        let mut future = Box::pin(session::compaction::summarize(
            provider,
            &base.request,
            &plan,
            instructions,
        ));

        loop {
            tokio::select! {
                result = future.as_mut() => break CompactionOutcome::Done(result),
                maybe = events.next() => {
                    match maybe {
                        Some(Ok(Event::Key(key))) => {
                            match handle_ui_key(ui, key, true) {
                                KeyAction::Abort => break CompactionOutcome::Aborted,
                                KeyAction::ToggleToolExpand => ui.expand_last_tool(),
                                KeyAction::ToggleThinking => ui.toggle_thinking(),
                                _ => {}
                            }
                        }
                        Some(Ok(Event::Mouse(mouse))) => {
                            ui.apply_mouse(mouse);
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            break CompactionOutcome::Done(Err(AppError::runtime(format!(
                                "cannot read terminal input: {err}"
                            ))));
                        }
                        None => {
                            break CompactionOutcome::Done(Err(AppError::runtime(
                                "terminal input stream ended",
                            )));
                        }
                    }
                }
                _ = ticker.tick() => ui.tick(),
                _ = sigint.recv() => break CompactionOutcome::Sigint,
            }
            redraw(terminal, ui)?;
        }
    };

    ui.set_activity(activity::Activity::Idle);
    match outcome {
        CompactionOutcome::Done(Ok(summary)) => {
            if let Err(err) = actions::apply_compaction(base, ui, plan, summary) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        CompactionOutcome::Done(Err(err)) => {
            ui.push(LineKind::Error, format!("error: {err}"));
        }
        CompactionOutcome::Aborted => ui.push(LineKind::Aborted, "aborted"),
        CompactionOutcome::Sigint => return Err(AppError::interrupted("SIGINT")),
    }
    Ok(())
}

/// Run one `!`/`!!` command with the same running-input rules as an agent turn.
#[allow(clippy::too_many_arguments)]
async fn run_shell_command(
    base: &mut PreparedBase,
    ui: &mut UiState,
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    events: &mut EventStream,
    ticker: &mut Interval,
    sigint: &mut Sigint,
    command: String,
    into_context: bool,
) -> Result<(), AppError> {
    let prefix = if into_context { "!" } else { "!!" };
    ui.transcript
        .borrow_mut()
        .push_user(&format!("{prefix}{command}"));

    let cancel = CancellationToken::new();
    let cwd = base.context.cwd.clone();
    let shell = base.context.shell.clone();
    ui.set_activity(activity::Activity::Working);
    redraw(terminal, ui)?;

    let result = {
        let mut future = Box::pin(shell::execute(&cwd, &shell, &command, cancel.clone()));
        loop {
            tokio::select! {
                result = future.as_mut() => break result,
                maybe = events.next() => {
                    match maybe {
                        Some(Ok(Event::Key(key))) => match handle_ui_key(ui, key, true) {
                            KeyAction::Abort => cancel.cancel(),
                            KeyAction::ToggleToolExpand => ui.expand_last_tool(),
                            KeyAction::ToggleThinking => ui.toggle_thinking(),
                            _ => {}
                        },
                        Some(Ok(Event::Mouse(mouse))) => {
                            ui.apply_mouse(mouse);
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            cancel.cancel();
                            let _ = future.as_mut().await;
                            break Err(AppError::runtime(format!(
                                "cannot read terminal input: {err}"
                            )));
                        }
                        None => {
                            cancel.cancel();
                            let _ = future.as_mut().await;
                            break Err(AppError::runtime("terminal input stream ended"));
                        }
                    }
                }
                _ = ticker.tick() => ui.tick(),
                _ = sigint.recv() => {
                    cancel.cancel();
                    let _ = future.as_mut().await;
                    return Err(AppError::interrupted("SIGINT"));
                }
            }
            redraw(terminal, ui)?;
        }
    };

    ui.set_activity(activity::Activity::Idle);
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(err) => {
            ui.push(LineKind::Error, format!("error: {err}"));
            return Ok(());
        }
    };

    if outcome.cancelled {
        ui.push(LineKind::Aborted, "aborted");
        return Ok(());
    }

    let kind = if outcome.exit_code == Some(0) {
        LineKind::ToolResult
    } else {
        LineKind::ToolError
    };
    let (lines, hidden) = shell::display_lines(&outcome.output);
    if lines.is_empty() {
        ui.push(kind, "  (no output)");
    } else {
        for line in lines {
            ui.push(kind, format!("  {line}"));
        }
    }
    if hidden > 0 {
        ui.push(
            LineKind::Info,
            format!("  {}", shell::truncation_hint(hidden)),
        );
    }
    if let Some(code) = outcome.exit_code {
        if code != 0 {
            ui.push(
                LineKind::Error,
                format!("error: command exited with code {code}"),
            );
        }
    }

    if into_context {
        if let Err(err) = actions::append_shell_context(base, &command, &outcome) {
            ui.push(LineKind::Error, format!("error: {err}"));
        }
    }
    ui.status.set_context(&base.request.messages);
    ui.status.set_usage(&base.session.usage());
    Ok(())
}

/// Placeholder result matching `session`'s interrupted-history repair.
pub(crate) const MISSING_TOOL_RESULT: &str = "No result was recorded for this tool call.";

/// Append an error result for every retained assistant tool call that has no
/// following result before the next non-tool-result message.
pub(crate) fn repair_missing_tool_results(messages: &mut Vec<Message>) {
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
    tools: Rc<RefCell<Option<ToolDisplay>>>,
    hide_thinking: Rc<Cell<bool>>,
    /// Shared with the UI: retries show up in the editor border (spec 11.11.3).
    activity: Rc<Cell<activity::Activity>>,
    saw_text: Cell<bool>,
    /// Whether any thinking delta arrived, visible or not. The fallback render
    /// only applies when the provider sent no deltas at all, so toggling
    /// mid-stream never reveals already-hidden text.
    saw_thinking_delta: Cell<bool>,
}

impl UiObserver {
    fn new(
        transcript: Rc<RefCell<Transcript>>,
        conversation: Rc<RefCell<Vec<Message>>>,
        tools: Rc<RefCell<Option<ToolDisplay>>>,
        hide_thinking: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            transcript,
            conversation,
            tools,
            hide_thinking,
            activity: Rc::new(Cell::new(activity::Activity::Idle)),
            saw_text: Cell::new(false),
            saw_thinking_delta: Cell::new(false),
        }
    }

    /// Share the UI's activity cell so retry callbacks update the editor border.
    fn with_activity(mut self, activity: Rc<Cell<activity::Activity>>) -> Self {
        self.activity = activity;
        self
    }
}

impl Observer for UiObserver {
    fn message_start(&self, _timestamp: i64) {
        self.saw_text.set(false);
        self.saw_thinking_delta.set(false);
    }

    fn stream_event(&self, event: &StreamEvent) {
        match event {
            StreamEvent::TextDelta { delta, .. } => {
                self.saw_text.set(true);
                self.transcript
                    .borrow_mut()
                    .stream(LineKind::Assistant, delta);
            }
            StreamEvent::ThinkingDelta { delta, .. } => {
                self.saw_thinking_delta.set(true);
                if !self.hide_thinking.get() {
                    self.transcript
                        .borrow_mut()
                        .stream(LineKind::Thinking, delta);
                }
            }
            _ => {}
        }
    }

    fn message_end(&self, result: &AssistantResult) {
        self.transcript.borrow_mut().finish_stream();

        // Some providers only emit a terminal block event; fall back to the
        // authoritative message text when no deltas arrived. Thinking is
        // rendered before the answer.
        if !self.hide_thinking.get()
            && !self.saw_thinking_delta.get()
            && !result.thinking.is_empty()
        {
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
        let mut transcript = self.transcript.borrow_mut();
        let block = transcript.push(LineKind::Tool, tools::call_line(call));
        transcript.start_tool(&call.id, &call.name, call.arguments.clone(), block);
    }

    fn tool_end(&self, call: &ToolCall, output: &crate::tools::ToolOutput, duration: Duration) {
        let display = ToolDisplay::new(call, output);
        let kind = if display.is_error {
            LineKind::ToolError
        } else {
            LineKind::ToolResult
        };
        let (preview, hidden) = display.preview();

        let mut transcript = self.transcript.borrow_mut();
        let mut blocks = Vec::new();
        if preview.is_empty() {
            blocks.push(transcript.push(kind, "  (no output)"));
        } else {
            for line in preview {
                blocks.push(transcript.push(kind, format!("  {line}")));
            }
        }
        if hidden > 0 {
            blocks.push(transcript.push(kind, format!("  {}", tools::truncation_hint(hidden))));
        }
        transcript.finish_tool(
            &call.id,
            &call.name,
            &call.arguments,
            output,
            duration,
            blocks,
        );
        drop(transcript);

        *self.tools.borrow_mut() = Some(display);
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

    fn retry_start(&self, attempt: usize, max_attempts: usize, delay_ms: u64, error_message: &str) {
        self.activity.set(activity::Activity::Retrying {
            attempt,
            max_attempts,
            remaining_ms: delay_ms,
        });
        let mut transcript = self.transcript.borrow_mut();
        transcript.finish_stream();
        transcript.push(
            LineKind::Info,
            format!("retrying ({attempt}/{max_attempts}) in {delay_ms}ms after: {error_message}"),
        );
    }

    fn retry_end(&self, success: bool, attempt: usize, final_error: Option<&str>) {
        // A successful retry means the turn keeps streaming; a failed one ends
        // the turn, which resets the activity to idle.
        self.activity.set(if success {
            activity::Activity::Working
        } else {
            activity::Activity::Idle
        });
        let mut transcript = self.transcript.borrow_mut();
        transcript.finish_stream();
        if success {
            let noun = if attempt == 1 { "retry" } else { "retries" };
            transcript.push(LineKind::Info, format!("recovered after {attempt} {noun}"));
        } else {
            transcript.push(
                LineKind::Error,
                format!(
                    "retry failed after {attempt} attempts: {}",
                    final_error.unwrap_or("Unknown error")
                ),
            );
        }
    }
}

/// One keyboard event while a picker is open.
///
/// Returns the chosen value when Enter picked a row. The picker is dismissed by
/// then: a choice closes the menu, as Esc does.
fn selector_event(
    event: Option<io::Result<Event>>,
    ui: &mut UiState,
) -> Result<Option<(selector::Kind, String)>, AppError> {
    match event {
        Some(Ok(Event::Key(key))) => {
            if key.kind == KeyEventKind::Release {
                return Ok(None);
            }
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            let alt = key.modifiers.contains(KeyModifiers::ALT);
            let Some(open) = ui.selector.as_mut() else {
                return Ok(None);
            };
            match key.code {
                KeyCode::Esc => {
                    ui.selector = None;
                }
                KeyCode::Enter => {
                    let picked = open
                        .selected_entry()
                        .map(|entry| (open.kind(), entry.value.clone()));
                    ui.selector = None;
                    return Ok(picked);
                }
                KeyCode::Up => open.previous(),
                KeyCode::Down => open.next(),
                KeyCode::Char('p') | KeyCode::Char('P') if ctrl => open.previous(),
                KeyCode::Char('n') | KeyCode::Char('N') if ctrl => open.next(),
                KeyCode::Backspace => open.pop_filter(),
                KeyCode::Char('u') | KeyCode::Char('U') if ctrl => open.clear_filter(),
                KeyCode::Char(character) if !ctrl && !alt => {
                    open.push_filter(&character.to_string());
                }
                _ => {}
            }
            Ok(None)
        }
        // A click lands on the transcript, never on a menu row: the dock is not
        // a click target in this build, so a picker is keyboard-driven.
        Some(Ok(Event::Mouse(_))) => Ok(None),
        Some(Ok(_)) => Ok(None),
        Some(Err(err)) => Err(AppError::runtime(format!(
            "cannot read terminal input: {err}"
        ))),
        None => Err(AppError::runtime("terminal input stream ended")),
    }
}

/// Apply the row a picker chose.
fn apply_choice(base: &mut PreparedBase, ui: &mut UiState, kind: selector::Kind, value: &str) {
    match kind {
        selector::Kind::Model => {
            if let Err(err) = actions::switch_model(base, ui, value) {
                ui.push(LineKind::Error, format!("error: {err}"));
            }
        }
        selector::Kind::Session => {
            let session = actions::available_sessions(base)
                .into_iter()
                .find(|session| session.path.display().to_string() == value);
            match session {
                Some(session) => {
                    if let Err(err) = actions::resume_session(base, ui, &session) {
                        ui.push(LineKind::Error, format!("error: {err}"));
                    }
                }
                None => ui.push(LineKind::Error, "error: that session is gone"),
            }
        }
    }
}

/// Handle one idle terminal event.
fn idle_event(
    event: Option<io::Result<Event>>,
    ui: &mut UiState,
    cwd: &Path,
) -> Result<KeyAction, AppError> {
    match event {
        Some(Ok(Event::Key(key))) => {
            if key.kind != KeyEventKind::Release && ui.completion.is_active() {
                match key.code {
                    KeyCode::Tab => {
                        if ui.completion.accept(&mut ui.editor) {
                            ui.refresh_completion(cwd);
                        }
                        return Ok(KeyAction::Redraw);
                    }
                    KeyCode::Up => {
                        ui.completion.previous();
                        return Ok(KeyAction::Redraw);
                    }
                    KeyCode::Down => {
                        ui.completion.next();
                        return Ok(KeyAction::Redraw);
                    }
                    _ => {}
                }
            }
            let action = handle_ui_key(ui, key, false);
            if !matches!(
                action,
                KeyAction::Send | KeyAction::Exit | KeyAction::Ignore
            ) {
                ui.refresh_completion(cwd);
            }
            Ok(action)
        }
        Some(Ok(Event::Paste(text))) => {
            // Bracketed paste never triggers completion (spec section 11.3).
            ui.completion.clear();
            Ok(keys::handle_paste(&mut ui.editor, &text))
        }
        Some(Ok(Event::Mouse(mouse))) => {
            if ui.apply_mouse(mouse) {
                Ok(KeyAction::Redraw)
            } else {
                Ok(KeyAction::Ignore)
            }
        }
        Some(Ok(_)) => Ok(KeyAction::Ignore),
        Some(Err(err)) => Err(AppError::runtime(format!(
            "cannot read terminal input: {err}"
        ))),
        None => Err(AppError::runtime("terminal input stream ended")),
    }
}

/// Apply a key to the fullscreen scroll view or the editor.
///
/// Only Fullscreen mode consults [`keys::scroll_action`], so Inline keeps every
/// v1 editing shortcut exactly as before.
fn handle_ui_key(ui: &mut UiState, key: KeyEvent, running: bool) -> KeyAction {
    if ui.mode.is_fullscreen() {
        if let Some(action) = keys::scroll_action(key, ui.editor.is_empty()) {
            ui.apply_scroll(action);
            return KeyAction::Redraw;
        }
    }
    keys::handle(&mut ui.editor, key, running)
}

/// Commit lines that left the tail, then redraw the viewport.
fn redraw(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    ui: &mut UiState,
) -> Result<(), AppError> {
    if ui.mode.is_fullscreen() {
        terminal
            .draw(|frame| render::draw_fullscreen(frame, ui))
            .map_err(|err| AppError::runtime(format!("cannot draw the TUI: {err}")))?;
        return Ok(());
    }

    let area = terminal.get_frame().area();
    let width = area.width as usize;
    let layout =
        render::layout_with_completion(area.height, ui.editor.line_count(), ui.completion.len());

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
