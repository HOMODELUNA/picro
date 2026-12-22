//! TestBackend snapshots and behavior tests for the inline UI.
//!
//! No test starts a real terminal, reads a TTY, touches the network, or needs an
//! API key.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;

use super::startup::SHORTCUT_HINT;
use super::transcript::TAIL_LINES;
use super::*;

fn status() -> Status {
    Status {
        provider: "openai".to_string(),
        model: "gpt-5.1".to_string(),
        context_window: 10_000,
        context_tokens: 1_200,
        input: 1_200,
        output: 300,
        cache_read: 5_000,
        cache_write: 0,
        cost: 0.004,
        running: false,
    }
}

fn ui(hide_thinking: bool, no_color: bool) -> UiState {
    UiState::new(status(), hide_thinking, no_color)
}

/// Deterministic footer values for Fullscreen snapshots.
fn golden_footer() -> footer::FooterState {
    footer::FooterState {
        cwd: std::path::PathBuf::from("/home/user/src/picro"),
        home: Some(std::path::PathBuf::from("/home/user")),
        branch: Some("feat/tui".to_string()),
        session: Some("parity run".to_string()),
        thinking: "medium".to_string(),
    }
}

/// Render a state into a `TestBackend` and return trimmed rows plus the cursor.
fn snapshot(ui: &UiState, width: u16, height: u16) -> (String, ratatui::layout::Position) {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render::draw(frame, ui)).unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    (golden::frame_text(terminal.backend().buffer()), cursor)
}

fn rows(text: &str) -> Vec<&str> {
    text.split('\n').collect()
}

fn startup_info() -> StartupInfo {
    StartupInfo::new(
        "openai/gpt-5.1",
        "medium",
        std::path::Path::new("/work"),
        "s1",
        None,
        &[std::path::PathBuf::from("/work/AGENTS.md")],
        super::startup::ResourceCounts::new(2, 3),
    )
}

/// Initialize the Fullscreen header block from the same [`StartupInfo`] data the
/// Inline startup summary uses.
fn startup_header(ui: &mut UiState, expanded: bool) {
    ui.header = startup::HeaderState::from_startup(
        &startup_info(),
        crate::config::settings::QuietStartup::False,
    );
    if expanded {
        ui.header.toggle_resources();
    }
}

fn startup_lines(ui: &UiState) {
    for line in startup::lines(
        &StartupInfo::new(
            "openai/gpt-5.1",
            "medium",
            std::path::Path::new("/work"),
            "s1",
            None,
            &[std::path::PathBuf::from("/work/AGENTS.md")],
            super::startup::ResourceCounts::default(),
        ),
        crate::config::settings::QuietStartup::False,
    ) {
        ui.push(LineKind::Startup, line);
    }
}

#[test]
fn initial_view_has_startup_summary_empty_editor_and_status() {
    let ui = ui(false, false);
    startup_lines(&ui);
    let (text, cursor) = snapshot(&ui, 80, 10);
    let rows = rows(&text);

    assert!(text.contains("picro v0.2.2  openai/gpt-5.1  thinking=medium"));
    assert!(text.contains("cwd: /work"));
    assert!(text.contains("session: s1  in-memory"));
    assert!(text.contains("resources: AGENTS.md, 0 skills, 0 prompts"));
    assert!(text.contains("Ctrl+O"));
    assert!(text.contains("Ctrl+T"));
    assert!(text.contains("Shift+Tab"));
    assert_eq!(
        rows[9],
        "[openai/gpt-5.1 · ctx 12% · 1.2k in / 300 out · $0.004]"
    );
    // The editor row directly above the status line is empty.
    assert_eq!(rows[8], "");
    // The cursor is in the empty editor.
    assert_eq!(cursor, ratatui::layout::Position { x: 0, y: 8 });
}

#[test]
fn quiet_startup_true_keeps_only_the_header() {
    let ui = ui(false, false);
    for line in startup::lines(
        &StartupInfo::new(
            "openai/gpt-5.1",
            "medium",
            std::path::Path::new("/work"),
            "s1",
            None,
            &[],
            super::startup::ResourceCounts::default(),
        ),
        crate::config::settings::QuietStartup::True,
    ) {
        ui.push(LineKind::Startup, line);
    }
    let (text, _) = snapshot(&ui, 80, 10);
    assert!(text.contains("picro v0.2.2  openai/gpt-5.1  thinking=medium"));
    assert!(!text.contains("cwd: /work"));
    assert!(!text.contains(SHORTCUT_HINT));
}

#[test]
fn quiet_startup_header_keeps_the_header_and_the_hint() {
    let ui = ui(false, false);
    for line in startup::lines(
        &StartupInfo::new(
            "openai/gpt-5.1",
            "medium",
            std::path::Path::new("/work"),
            "s1",
            None,
            &[],
            super::startup::ResourceCounts::default(),
        ),
        crate::config::settings::QuietStartup::Header,
    ) {
        ui.push(LineKind::Startup, line);
    }
    let (text, _) = snapshot(&ui, 80, 10);
    assert!(text.contains("picro v0.2.2  openai/gpt-5.1  thinking=medium"));
    assert!(!text.contains("cwd: /work"));
    assert!(text.contains("Ctrl+O"));
    assert!(text.contains("Ctrl+T"));
}

#[test]
fn user_and_streamed_assistant_lines_render_in_the_tail() {
    let ui = ui(false, false);
    ui.transcript.borrow_mut().push_user("hello");
    ui.transcript
        .borrow_mut()
        .stream(LineKind::Assistant, "first line\nsecond");
    ui.transcript.borrow_mut().finish_stream();

    let (text, _) = snapshot(&ui, 40, 10);
    assert!(text.contains("> hello"));
    assert!(text.contains("first line"));
    assert!(text.contains("second"));
}

#[test]
fn thinking_is_visible_or_hidden_by_setting() {
    let assistant = AssistantResult {
        thinking: "deep thought".to_string(),
        text: "answer".to_string(),
        ..AssistantResult::default()
    };

    let visible = ui(false, false);
    let observer = UiObserver::new(
        visible.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        visible.tools.clone(),
        visible.hide_thinking.clone(),
    );
    observer.stream_event(&StreamEvent::ThinkingDelta {
        index: 0,
        delta: "deep thought".to_string(),
    });
    observer.message_end(&assistant);
    let (text, _) = snapshot(&visible, 40, 10);
    assert!(text.contains("[thinking] deep thought"));
    assert!(text.contains("answer"));

    let hidden = ui(true, false);
    let observer = UiObserver::new(
        hidden.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        hidden.tools.clone(),
        hidden.hide_thinking.clone(),
    );
    observer.stream_event(&StreamEvent::ThinkingDelta {
        index: 0,
        delta: "deep thought".to_string(),
    });
    observer.message_end(&assistant);
    let (text, _) = snapshot(&hidden, 40, 10);
    assert!(!text.contains("[thinking]"));
    assert!(text.contains("answer"));
}

#[test]
fn terminal_only_blocks_still_render_thinking_before_text() {
    let ui = ui(false, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    observer.message_end(&AssistantResult {
        thinking: "why".to_string(),
        text: "answer".to_string(),
        ..AssistantResult::default()
    });
    let (text, _) = snapshot(&ui, 40, 10);
    let thinking_line = text.find("[thinking] why").unwrap();
    let answer_line = text.find("answer").unwrap();
    assert!(thinking_line < answer_line);
}

#[test]
fn provider_errors_render_as_an_error_line() {
    let ui = ui(false, false);
    ui.push(LineKind::Error, "error: provider failed");
    let (text, _) = snapshot(&ui, 40, 10);
    assert!(text.contains("error: provider failed"));

    let backend = TestBackend::new(40, 10);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render::draw(frame, &ui)).unwrap();
    let buffer = terminal.backend().buffer();
    let found_red = (0..10u16).any(|y| buffer[(0, y)].fg == Color::Red);
    assert!(found_red, "the error line should use the red foreground");
}

#[test]
fn no_color_renders_plain_text() {
    let ui = ui(false, true);
    ui.push(LineKind::Error, "error: boom");
    let (text, _) = snapshot(&ui, 40, 10);
    assert!(text.contains("error: boom"));

    let backend = TestBackend::new(40, 10);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render::draw(frame, &ui)).unwrap();
    let buffer = terminal.backend().buffer();
    let error_row = (0..10u16)
        .find(|y| {
            let mut row = String::new();
            for x in 0..40 {
                row.push_str(buffer[(x, *y)].symbol());
            }
            row.contains("error: boom")
        })
        .expect("error row");
    assert_eq!(buffer[(0, error_row)].fg, Color::Reset);
}

#[test]
fn a_multiline_editor_places_the_cursor_and_grows_the_editor() {
    let mut ui = ui(false, false);
    ui.editor.set_text("one\ntwo");
    let (text, cursor) = snapshot(&ui, 40, 10);
    assert!(text.contains("one"));
    assert!(text.contains("two"));
    // The editor got two rows and the cursor is after "two".
    assert_eq!(cursor, ratatui::layout::Position { x: 3, y: 8 });
}

#[test]
fn the_editor_scrolls_when_it_exceeds_six_lines() {
    let mut ui = ui(false, false);
    ui.editor.set_text("0\n1\n2\n3\n4\n5\n6\n7");
    let (text, cursor) = snapshot(&ui, 40, 10);
    // Only the last six rows fit, so "0" and "1" are scrolled out.
    assert!(!text.contains("\n0"));
    assert!(text.contains("7"));
    assert_eq!(cursor.y, 8);
}

#[test]
fn narrow_terminals_wrap_and_show_only_the_eight_line_tail() {
    let ui = ui(false, false);
    {
        let mut transcript = ui.transcript.borrow_mut();
        for index in 0..12 {
            transcript.push(LineKind::Assistant, format!("line {index}"));
        }
        transcript.push(LineKind::Assistant, "012345678901234567890123456789");
    }

    let (text, _) = snapshot(&ui, 20, 10);
    let rows = rows(&text);
    // 8 physical tail rows plus the editor and status rows.
    assert_eq!(rows.len(), 10);
    assert!(!text.contains("line 0"));
    assert!(!text.contains("line 5"));
    assert!(text.contains("line 6"));
    // The final long line wraps into two 10-column rows.
    assert!(rows.iter().any(|row| row.trim() == "01234567890123456789"));
    assert!(rows.iter().any(|row| row.trim() == "0123456789"));
}

#[test]
fn running_status_includes_the_abort_hint() {
    let mut ui = ui(false, false);
    ui.status.running = true;
    let (text, _) = snapshot(&ui, 80, 10);
    assert!(text.contains("running… (Esc to abort)"));
    assert!(text.contains("[openai/gpt-5.1 · ctx 12%"));
}

#[test]
fn tool_calls_and_results_have_a_minimal_representation() {
    let ui = ui(false, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({ "path": "a.txt" }),
    };
    observer.tool_start(&call);
    observer.tool_end(
        &call,
        &crate::tools::ToolOutput::success("file contents\nsecond line"),
        std::time::Duration::from_millis(1),
    );

    let (text, _) = snapshot(&ui, 40, 10);
    assert!(text.contains(r#"read({"path":"a.txt"})"#));
    assert!(text.contains("file contents"));
}

#[test]
fn the_observer_records_a_reusable_multi_turn_conversation() {
    let transcript = Rc::new(RefCell::new(Transcript::new()));
    let conversation = Rc::new(RefCell::new(Vec::new()));
    let observer = UiObserver::new(
        transcript,
        conversation.clone(),
        Rc::new(RefCell::new(None)),
        Rc::new(Cell::new(false)),
    );

    let call = ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({ "path": "a.txt" }),
    };
    observer.message_end(&AssistantResult {
        text: "thinking out loud".to_string(),
        tool_calls: vec![call.clone()],
        ..AssistantResult::default()
    });
    observer.turn_end(&[ToolReport {
        call,
        output: crate::tools::ToolOutput::success("contents"),
        duration: std::time::Duration::from_millis(1),
        timestamp: 0,
    }]);

    let mut request = vec![
        Message::System {
            content: "system".to_string(),
        },
        Message::User {
            content: "first".to_string(),
        },
    ];
    request.extend(conversation.borrow_mut().drain(..));
    request.push(Message::User {
        content: "second".to_string(),
    });

    match &request[2] {
        Message::Assistant {
            content,
            tool_calls,
        } => {
            assert_eq!(content.as_deref(), Some("thinking out loud"));
            assert_eq!(tool_calls.len(), 1);
        }
        other => panic!("expected the assistant message, got {other:?}"),
    }
    match &request[3] {
        Message::ToolResult {
            tool_call_id,
            content,
            ..
        } => {
            assert_eq!(tool_call_id, "call-1");
            assert_eq!(content, "contents");
        }
        other => panic!("expected the tool result, got {other:?}"),
    }
    assert!(matches!(&request[4], Message::User { content } if content == "second"));
    assert_eq!(request.len(), 5);
}

#[test]
fn unresolved_tool_calls_get_error_results_for_the_next_turn() {
    let mut messages = vec![
        Message::User {
            content: "first".to_string(),
        },
        Message::Assistant {
            content: None,
            tool_calls: vec![ToolCall {
                id: "call-1".to_string(),
                name: "read".to_string(),
                arguments: serde_json::json!({ "path": "a.txt" }),
            }],
        },
    ];

    repair_missing_tool_results(&mut messages);

    assert_eq!(messages.len(), 3);
    match &messages[2] {
        Message::ToolResult {
            tool_call_id,
            name,
            content,
            is_error,
        } => {
            assert_eq!(tool_call_id, "call-1");
            assert_eq!(name, "read");
            assert_eq!(content, MISSING_TOOL_RESULT);
            assert!(*is_error);
        }
        other => panic!("expected a synthetic tool result, got {other:?}"),
    }
}

#[test]
fn empty_assistant_messages_are_not_added_to_the_conversation() {
    let conversation = Rc::new(RefCell::new(Vec::new()));
    let observer = UiObserver::new(
        Rc::new(RefCell::new(Transcript::new())),
        conversation.clone(),
        Rc::new(RefCell::new(None)),
        Rc::new(Cell::new(false)),
    );
    observer.message_end(&AssistantResult {
        stop_reason: Some(StopReason::Aborted),
        ..AssistantResult::default()
    });
    assert!(conversation.borrow().is_empty());
}

#[test]
fn pushing_a_block_while_streaming_preserves_transcript_order() {
    let ui = ui(false, false);
    ui.transcript
        .borrow_mut()
        .stream(LineKind::Assistant, "partial answer");
    ui.push(LineKind::Info, "toggle");

    let transcript = ui.transcript.borrow();
    let texts = transcript
        .lines()
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(texts, ["partial answer", "toggle"]);
    assert!(!transcript.is_streaming());
}

#[test]
fn transcript_tail_never_commits_the_streaming_line() {
    let mut transcript = Transcript::new();
    for index in 0..TAIL_LINES {
        transcript.push(LineKind::Assistant, format!("line {index}"));
    }
    transcript.stream(LineKind::Assistant, "unfinished");
    let committed = transcript.commit(40, TAIL_LINES);
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].text, "line 0");
    assert!(transcript.is_streaming());
}

#[test]
fn tool_results_preview_ten_lines_and_hint_at_ctrl_o() {
    let ui = ui(false, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({ "path": "big.txt" }),
    };
    let content = (0..25)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    observer.tool_start(&call);
    observer.tool_end(
        &call,
        &crate::tools::ToolOutput::success(content),
        std::time::Duration::from_millis(1),
    );

    let texts = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>();
    assert!(texts.contains(&"  line 0".to_string()));
    assert!(texts.contains(&"  line 9".to_string()));
    assert!(!texts.contains(&"  line 10".to_string()));
    assert!(
        texts
            .iter()
            .any(|line| line.contains("15 more lines hidden") && line.contains("Ctrl+O"))
    );

    observer.tool_end(
        &call,
        &crate::tools::ToolOutput::success("short"),
        std::time::Duration::from_millis(1),
    );
    ui.expand_last_tool();
    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    // The latest result is expanded, not the older truncated one.
    assert!(text.contains("[tool result: read]"));
    assert!(text.contains("  short"));
    assert!(!text.contains("  line 10"));
}

#[test]
fn ctrl_o_appends_the_full_most_recent_tool_result() {
    let ui = ui(false, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "bash".to_string(),
        arguments: serde_json::json!({ "command": "seq 1 25" }),
    };
    let content = (0..25)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    observer.tool_end(
        &call,
        &crate::tools::ToolOutput::success(content),
        std::time::Duration::from_millis(1),
    );

    let before = ui.transcript.borrow().lines().len();
    ui.expand_last_tool();
    let lines = ui.transcript.borrow();
    let text = lines
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(lines.lines().len() > before);
    assert!(text.contains("[tool result: bash]"));
    for index in 0..25 {
        assert!(text.contains(&format!("  line {index}")), "missing {index}");
    }

    // Expanding again appends another block; results are never rewritten.
    let before = lines.lines().len();
    drop(lines);
    ui.expand_last_tool();
    assert!(ui.transcript.borrow().lines().len() > before);
}

#[test]
fn tool_errors_render_with_the_red_foreground() {
    let ui = ui(false, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({ "path": "missing.txt" }),
    };
    observer.tool_end(
        &call,
        &crate::tools::ToolOutput::error("file not found"),
        std::time::Duration::from_millis(1),
    );

    let (text, _) = snapshot(&ui, 40, 10);
    assert!(text.contains("file not found"));

    let backend = TestBackend::new(40, 10);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render::draw(frame, &ui)).unwrap();
    let buffer = terminal.backend().buffer();
    let found_red = (0..10u16).any(|y| buffer[(0, y)].fg == Color::Red);
    assert!(found_red, "the tool error should use the red foreground");
}

#[test]
fn ctrl_t_affects_only_subsequent_thinking_deltas() {
    let ui = ui(false, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    observer.message_start(0);
    observer.stream_event(&StreamEvent::ThinkingDelta {
        index: 0,
        delta: "before toggle".to_string(),
    });

    ui.toggle_thinking();
    observer.stream_event(&StreamEvent::ThinkingDelta {
        index: 0,
        delta: "after toggle".to_string(),
    });
    observer.message_end(&AssistantResult {
        thinking: "after toggle".to_string(),
        text: "answer".to_string(),
        ..AssistantResult::default()
    });

    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("[thinking] before toggle"));
    assert!(!text.contains("[thinking] after toggle"));
    assert!(text.contains("thinking display: hidden"));
    assert!(text.contains("answer"));

    // Toggling back only affects the next message.
    ui.toggle_thinking();
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    observer.message_end(&AssistantResult {
        thinking: "later".to_string(),
        text: "next answer".to_string(),
        ..AssistantResult::default()
    });
    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("[thinking] later"));
}

#[test]
fn the_completion_overlay_sits_above_the_editor() {
    let mut ui = ui(false, false);
    ui.editor.set_text("/m");
    ui.refresh_completion(std::path::Path::new("/nowhere"));
    assert_eq!(ui.completion.len(), 4);
    let (text, cursor) = snapshot(&ui, 80, 10);
    let rows = rows(&text);

    // `/m` is a prefix of `/model` and a subsequence of `compact`, `name`, and
    // `resume`, so the overlay is four rows directly above the editor, with the
    // prefix hit selected on top.
    let first = rows
        .iter()
        .position(|row| row.contains("> /model"))
        .expect("selected first candidate");
    assert!(rows[first].contains("list models"), "{}", rows[first]);
    assert!(rows[first + 1].contains("/compact"), "{}", rows[first + 1]);
    assert!(rows[first + 2].contains("/name"), "{}", rows[first + 2]);
    assert!(rows[first + 3].contains("/resume"), "{}", rows[first + 3]);
    assert!(rows[first + 4].starts_with("/m"));
    assert_eq!(cursor, ratatui::layout::Position { x: 2, y: 8 });
    assert_eq!(
        rows[9],
        "[openai/gpt-5.1 · ctx 12% · 1.2k in / 300 out · $0.004]"
    );
}

#[test]
fn the_completion_overlay_completes_skill_commands_from_a_fuzzy_query() {
    let mut ui = ui(false, false);
    ui.completion
        .set_extras(vec![crate::prompt::DynamicCommand {
            name: "skill:simplified-technical-chinese".to_string(),
            description: "Write simplified technical Chinese.".to_string(),
        }]);
    ui.editor.set_text("/sim");
    ui.refresh_completion(std::path::Path::new("/nowhere"));
    assert!(!ui.completion.is_empty());

    let (text, _) = snapshot(&ui, 80, 10);
    let rows = rows(&text);
    let overlay = rows
        .iter()
        .find(|row| row.contains("skill:simplified"))
        .expect("fuzzy skill completion row");
    assert!(overlay.contains("> /skill:simplified"), "{overlay}");
    // The overlay still sits directly above the editor.
    assert!(rows[8].starts_with("/sim"));
}

#[test]
fn the_completion_overlay_clears_the_tail_row_under_it() {
    let mut ui = ui(false, false);
    ui.push(LineKind::Assistant, "TAIL-TEXT-THAT-SHOULD-NOT-LEAK");
    ui.editor.set_text("/m");
    ui.refresh_completion(std::path::Path::new("/nowhere"));
    let (text, _) = snapshot(&ui, 80, 10);
    let overlay = rows(&text)
        .into_iter()
        .find(|row| row.contains("> /model"))
        .expect("completion row");
    assert!(!overlay.contains("SHOULD-NOT-LEAK"), "{overlay}");
}

#[test]
fn a_short_overlay_scrolls_to_keep_the_selection_visible() {
    let mut ui = ui(false, false);
    ui.editor.set_text("x\nx\nx\nx\nx\n/");
    ui.refresh_completion(std::path::Path::new("/nowhere"));
    for _ in 0..4 {
        ui.completion.next();
    }
    let (text, _) = snapshot(&ui, 80, 10);
    let rows = rows(&text);
    assert!(rows[2].starts_with("> /resume"), "{}", rows[2]);
}

#[test]
fn bracketed_paste_does_not_open_the_completion_overlay() {
    let mut ui = ui(false, false);
    let cwd = tempfile::tempdir().unwrap();
    let action = idle_event(
        Some(Ok(Event::Paste("@alpha".to_string()))),
        &mut ui,
        cwd.path(),
    )
    .unwrap();
    assert_eq!(action, KeyAction::Redraw);
    assert_eq!(ui.editor.text(), "@alpha");
    assert!(ui.completion.is_empty());
}

#[test]
fn showing_thinking_mid_stream_does_not_reveal_hidden_deltas() {
    let ui = ui(true, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );
    observer.message_start(0);
    observer.stream_event(&StreamEvent::ThinkingDelta {
        index: 0,
        delta: "already hidden".to_string(),
    });

    ui.toggle_thinking();
    observer.message_end(&AssistantResult {
        thinking: "already hidden".to_string(),
        text: "answer".to_string(),
        ..AssistantResult::default()
    });

    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("[thinking] already hidden"));
    assert!(text.contains("answer"));
}

#[test]
fn a_scheduled_retry_is_visible_in_the_transcript() {
    let ui = ui(false, false);
    let observer = UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    );

    observer.retry_start(1, 3, 2_000, "overloaded");
    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("retrying (1/3) in 2000ms after: overloaded"));

    observer.retry_end(true, 1, None);
    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("recovered after 1 retry"));
}

/// Terminal sizes with golden frames (spec section 11.11).
const GOLDEN_SIZES: [(&str, u16, u16); 3] =
    [("120x40", 120, 40), ("80x24", 80, 24), ("40x15", 40, 15)];

/// One Inline parity scenario. Each scenario is a fixed fixture: it never
/// depends on the clock, the filesystem, a provider, or the user's real agent
/// directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GoldenScenario {
    Startup,
    User,
    AssistantStream,
    Thinking,
    ToolCallResult,
    Error,
    Completion,
    Running,
}

impl GoldenScenario {
    const ALL: [Self; 8] = [
        Self::Startup,
        Self::User,
        Self::AssistantStream,
        Self::Thinking,
        Self::ToolCallResult,
        Self::Error,
        Self::Completion,
        Self::Running,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::User => "user",
            Self::AssistantStream => "assistant-stream",
            Self::Thinking => "thinking",
            Self::ToolCallResult => "tool-call-result",
            Self::Error => "error",
            Self::Completion => "completion",
            Self::Running => "running",
        }
    }

    /// Build the state rendered for this scenario.
    fn state(self) -> UiState {
        let mut ui = ui(false, false);
        startup_lines(&ui);
        match self {
            Self::Startup => {}
            Self::User => {
                ui.transcript
                    .borrow_mut()
                    .push_user("explain the inline viewport\nin two lines");
            }
            Self::AssistantStream => {
                ui.transcript.borrow_mut().push_user("explain the tail");
                // The last line is still streaming and must stay in the tail.
                ui.transcript
                    .borrow_mut()
                    .stream(LineKind::Assistant, "the tail keeps eight rows\nand wraps");
            }
            Self::Thinking => {
                let observer = observer_for(&ui);
                observer.stream_event(&StreamEvent::ThinkingDelta {
                    index: 0,
                    delta: "the spec fixes the tail at eight lines".to_string(),
                });
                observer.message_end(&AssistantResult {
                    thinking: "the spec fixes the tail at eight lines".to_string(),
                    text: "only the tail stays in the viewport".to_string(),
                    ..AssistantResult::default()
                });
            }
            Self::ToolCallResult => {
                let observer = observer_for(&ui);
                let call = ToolCall {
                    id: "call-1".to_string(),
                    name: "read".to_string(),
                    arguments: serde_json::json!({ "path": "notes.txt" }),
                };
                observer.tool_start(&call);
                observer.tool_end(
                    &call,
                    &crate::tools::ToolOutput::success("first line\nsecond line"),
                    std::time::Duration::from_millis(1),
                );
            }
            Self::Error => {
                ui.push(LineKind::Error, "error: provider request failed");
            }
            Self::Completion => {
                ui.transcript
                    .borrow_mut()
                    .push(LineKind::Assistant, "TAIL-TEXT-UNDER-THE-OVERLAY");
                ui.editor.set_text("/m");
                ui.refresh_completion(std::path::Path::new("/nowhere"));
            }
            Self::Running => {
                ui.status.running = true;
                ui.transcript.borrow_mut().push_user("list the files");
                ui.transcript
                    .borrow_mut()
                    .stream(LineKind::Assistant, "reading the working tree");
            }
        }
        ui
    }
}

fn observer_for(ui: &UiState) -> UiObserver {
    UiObserver::new(
        ui.transcript.clone(),
        Rc::new(RefCell::new(Vec::new())),
        ui.tools.clone(),
        ui.hide_thinking.clone(),
    )
    .with_activity(ui.activity.clone())
}

/// Open one checked-in pi 1.10.0 session fixture through a temporary copy.
///
/// Replay reads the same projection an existing `--continue` or `/resume`
/// session uses, so the fixture is opened with `Session::open_file` instead of
/// being re-encoded by the test.
fn open_fixture_session(name: &str) -> (tempfile::TempDir, crate::session::Session) {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pi-1.10.0")
        .join("sessions")
        .join(name);
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(name);
    std::fs::copy(&source, &path).expect("copy fixture");
    let session = crate::session::Session::open_file(
        &path,
        std::path::Path::new("/work/project"),
        None,
        &mut crate::config::Diagnostics::new(),
    )
    .expect("session opens");
    (dir, session)
}

/// Compare one scenario against its checked-in frame. Only the visible frame is
/// compared; lines an Inline run committed to the terminal scrollback are not
/// part of the snapshot.
fn assert_inline_golden(scenario: GoldenScenario, size: &str, width: u16, height: u16) {
    let ui = scenario.state();
    let text = golden::snapshot_frame(width, height, |frame| render::draw(frame, &ui));
    golden::assert_matches(
        &text,
        &golden::fixture_path(size, &format!("inline-{}.txt", scenario.name())),
    );
}

#[test]
fn inline_golden_frames_match_every_parity_size() {
    for (size, width, height) in GOLDEN_SIZES {
        for scenario in GoldenScenario::ALL {
            assert_inline_golden(scenario, size, width, height);
        }
    }
}

#[test]
fn inline_golden_scenarios_cover_the_parity_elements() {
    // A new scenario must be added to ALL and to the golden run above.
    let names = GoldenScenario::ALL.map(GoldenScenario::name);
    assert_eq!(
        names,
        [
            "startup",
            "user",
            "assistant-stream",
            "thinking",
            "tool-call-result",
            "error",
            "completion",
            "running",
        ]
    );
    assert_eq!(
        GOLDEN_SIZES.map(|(size, _, _)| size),
        ["120x40", "80x24", "40x15"]
    );
}

/// One Fullscreen layout scenario. Only the visible frame is captured, so the
/// fixtures prove the transcript fills the area above the dock and the dock
/// renders its editor, completion list, and two footer rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FullscreenScenario {
    Startup,
    Transcript,
    Scrolled,
    Activity,
    Markdown,
    Resources,
    Thinking,
    ThinkingCollapsed,
    Status,
    ToolReadPending,
    ToolRead,
    ToolReadExpanded,
    ToolReadError,
    ToolBash,
    ToolBashTruncated,
    ToolBashError,
    ToolEdit,
    ToolEditExpanded,
    ToolEditError,
    ToolWrite,
    ToolWriteExpanded,
    ToolWriteError,
    ToolSequence,
    Pending,
    PendingCollapsed,
    Replay,
    Resume,
    NoColor,
}

impl FullscreenScenario {
    const ALL: [Self; 28] = [
        Self::Startup,
        Self::Transcript,
        Self::Scrolled,
        Self::Activity,
        Self::Markdown,
        Self::Resources,
        Self::Thinking,
        Self::ThinkingCollapsed,
        Self::Status,
        Self::ToolReadPending,
        Self::ToolRead,
        Self::ToolReadExpanded,
        Self::ToolReadError,
        Self::ToolBash,
        Self::ToolBashTruncated,
        Self::ToolBashError,
        Self::ToolEdit,
        Self::ToolEditExpanded,
        Self::ToolEditError,
        Self::ToolWrite,
        Self::ToolWriteExpanded,
        Self::ToolWriteError,
        Self::ToolSequence,
        Self::Pending,
        Self::PendingCollapsed,
        Self::Replay,
        Self::Resume,
        Self::NoColor,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Transcript => "transcript",
            Self::Scrolled => "scrolled",
            Self::Activity => "activity",
            Self::Markdown => "markdown",
            Self::Resources => "resources",
            Self::Thinking => "thinking",
            Self::ThinkingCollapsed => "thinking-collapsed",
            Self::Status => "status",
            Self::ToolReadPending => "tool-read-pending",
            Self::ToolRead => "tool-read",
            Self::ToolReadExpanded => "tool-read-expanded",
            Self::ToolReadError => "tool-read-error",
            Self::ToolBash => "tool-bash",
            Self::ToolBashTruncated => "tool-bash-truncated",
            Self::ToolBashError => "tool-bash-error",
            Self::ToolEdit => "tool-edit",
            Self::ToolEditExpanded => "tool-edit-expanded",
            Self::ToolEditError => "tool-edit-error",
            Self::ToolWrite => "tool-write",
            Self::ToolWriteExpanded => "tool-write-expanded",
            Self::ToolWriteError => "tool-write-error",
            Self::ToolSequence => "tool-sequence",
            Self::Pending => "pending",
            Self::PendingCollapsed => "pending-collapsed",
            Self::Replay => "replay",
            Self::Resume => "resume",
            Self::NoColor => "no-color",
        }
    }

    /// Thinking text used by the thinking scenarios.
    const THINKING: &'static str = "The **spec** keeps the tail at eight rows.\n\n- streamed deltas stay in one block\n- `Ctrl+T` collapses the current block";

    fn state(self) -> UiState {
        let mut ui = ui(false, false);
        ui.mode = ViewportMode::Fullscreen;
        ui.footer = golden_footer();
        startup_header(&mut ui, self == Self::Resources);
        match self {
            Self::Startup => {}
            Self::Transcript | Self::Scrolled => {
                ui.transcript
                    .borrow_mut()
                    .push_user("show the fullscreen transcript");
                let mut markdown = String::new();
                for index in 0..60 {
                    markdown.push_str(&format!("- assistant line {index}\n"));
                }
                ui.transcript
                    .borrow_mut()
                    .push_multiline(LineKind::Assistant, &markdown);
            }
            Self::Activity => {
                ui.transcript.borrow_mut().push_user("retry the request");
                ui.set_activity(activity::Activity::Retrying {
                    attempt: 1,
                    max_attempts: 3,
                    remaining_ms: 4_000,
                });
            }
            Self::Markdown => {
                ui.transcript
                    .borrow_mut()
                    .push_user("explain markdown rendering");
                ui.transcript.borrow_mut().push_multiline(
                    LineKind::Assistant,
                    "# Markdown preview\n\nIntro with **bold**, *italic*, `inline code`, and [docs](https://example.com/a/very/long/path).\n\n- first item\n- second item\n\n1. one\n2. two\n\n```\nfn main() { println!(\"hi\"); }\n```",
                );
            }
            Self::Resources => {
                ui.transcript
                    .borrow_mut()
                    .push_user("show loaded resources");
                ui.transcript.borrow_mut().push(
                    LineKind::Assistant,
                    "The project resources are loaded above.",
                );
            }
            Self::Thinking | Self::ThinkingCollapsed => {
                ui.transcript
                    .borrow_mut()
                    .push_user("show the thinking block");
                let observer = observer_for(&ui);
                observer.message_start(0);
                observer.stream_event(&StreamEvent::ThinkingDelta {
                    index: 0,
                    delta: Self::THINKING.to_string(),
                });
                observer.message_end(&AssistantResult {
                    thinking: Self::THINKING.to_string(),
                    text: "Only the tail stays in the inline viewport.".to_string(),
                    ..AssistantResult::default()
                });
                if self == Self::ThinkingCollapsed {
                    // Fullscreen `Ctrl+T` collapses the block the user is
                    // currently looking at.
                    ui.toggle_thinking();
                }
            }
            Self::Status => {
                ui.transcript
                    .borrow_mut()
                    .push_user("run the turn and report every status");
                ui.transcript
                    .borrow_mut()
                    .push(LineKind::Assistant, "The turn stopped early.");
                ui.push(LineKind::Warning, "warning: kept the previous model");
                ui.push(LineKind::Error, "error: provider request failed");
                ui.push(LineKind::Aborted, "aborted");
                ui.push(
                    LineKind::Truncated,
                    "error: response was truncated (stopReason: length)",
                );
                ui.push(LineKind::Info, "context 12%");
            }
            Self::ToolReadPending => {
                ui.transcript
                    .borrow_mut()
                    .push_user("read the transcript source");
                let call = read_call("src/tui/transcript.rs", Some(1), Some(40));
                observer_for(&ui).tool_start(&call);
            }
            Self::ToolRead | Self::ToolReadExpanded | Self::ToolSequence => {
                ui.transcript
                    .borrow_mut()
                    .push_user("read the transcript source");
                let call = read_call("src/tui/transcript.rs", Some(1), Some(40));
                finish_tool(&ui, &call, &read_content(), false, 12);
                if self == Self::ToolReadExpanded {
                    ui.expand_last_tool();
                }
                if self == Self::ToolSequence {
                    ui.transcript.borrow_mut().push_user("now run the tests");
                    let call = bash_call("cargo test tui");
                    finish_tool(&ui, &call, &bash_content(), false, 1_500);
                }
            }
            Self::ToolReadError => {
                ui.transcript.borrow_mut().push_user("read a missing file");
                let call = read_call("src/tui/missing.rs", None, None);
                finish_tool(
                    &ui,
                    &call,
                    "File not found: /work/src/tui/missing.rs",
                    true,
                    3,
                );
            }
            Self::ToolBash => {
                ui.transcript.borrow_mut().push_user("run the tui tests");
                let call = bash_call("cargo test tui");
                finish_tool(
                    &ui,
                    &call,
                    "running 164 tests\ntest result: ok",
                    false,
                    1_500,
                );
            }
            Self::ToolBashTruncated => {
                ui.transcript
                    .borrow_mut()
                    .push_user("run the full test suite");
                let call = bash_call("cargo test --all-targets");
                finish_tool(&ui, &call, &bash_content(), false, 2_400);
            }
            Self::ToolBashError => {
                ui.transcript.borrow_mut().push_user("run the failing test");
                let call = bash_call("cargo test broken");
                finish_tool(
                    &ui,
                    &call,
                    "test broken ... FAILED\nCommand exited with code 101",
                    true,
                    9,
                );
            }
            Self::ToolEdit | Self::ToolEditExpanded => {
                ui.transcript
                    .borrow_mut()
                    .push_user("edit the transcript constants");
                let call = edit_call("src/tui/transcript.rs");
                finish_tool_with_details(
                    &ui,
                    &call,
                    "Successfully replaced 1 block(s) in src/tui/transcript.rs.",
                    edit_details(),
                    false,
                    18,
                );
                if self == Self::ToolEditExpanded {
                    ui.expand_last_tool();
                }
            }
            Self::ToolEditError => {
                ui.transcript
                    .borrow_mut()
                    .push_user("edit a block that moved");
                let call = edit_call("src/tui/transcript.rs");
                // A failed edit never shows the diff details of an earlier
                // successful edit; the card drops this stale diff.
                finish_tool_with_details(
                    &ui,
                    &call,
                    "Could not find the text to replace in src/tui/transcript.rs.",
                    edit_details(),
                    true,
                    4,
                );
            }
            Self::ToolWrite | Self::ToolWriteExpanded | Self::ToolWriteError => {
                ui.transcript
                    .borrow_mut()
                    .push_user("write the parity notes");
                let call = write_call("notes/parity.md", &write_content());
                let is_error = self == Self::ToolWriteError;
                finish_tool(
                    &ui,
                    &call,
                    if is_error {
                        "Could not write notes/parity.md: permission denied"
                    } else {
                        "Successfully wrote to notes/parity.md"
                    },
                    is_error,
                    if is_error { 2 } else { 6 },
                );
                if self == Self::ToolWriteExpanded {
                    ui.expand_last_tool();
                }
            }
            Self::Pending | Self::PendingCollapsed => {
                ui.transcript.borrow_mut().push_user("summarise the diff");
                ui.transcript
                    .borrow_mut()
                    .push(LineKind::Assistant, "Working on the diff.");
                ui.pending
                    .set_messages(["also check the tui tests", "and update the spec"]);
                if self == Self::PendingCollapsed {
                    ui.pending.set_collapsed(true);
                }
            }
            Self::Replay | Self::Resume => {
                let (fixture_dir, session) = if self == Self::Replay {
                    open_fixture_session("linear.jsonl")
                } else {
                    open_fixture_session("compaction.jsonl")
                };
                ui.replay_session(&session);
                ui.footer.session = footer::session_name(session.entries()).map(str::to_string);
                if self == Self::Resume {
                    ui.push(
                        LineKind::Info,
                        "resumed session: 0194a000-0000-7000-8000-000000000002  fixture  6 messages"
                            .to_string(),
                    );
                }
                drop(session);
                drop(fixture_dir);
            }
            Self::NoColor => {
                ui.no_color = true;
                ui.transcript
                    .borrow_mut()
                    .push_user("show the theme without color");
                ui.transcript.borrow_mut().push_multiline(
                    LineKind::Assistant,
                    "## Theme tokens\n\nInk `inline code` and **bold** stay readable.\n\n```\nfn main() { println!(\"hi\"); }\n```",
                );
                let call = bash_call("cargo test tui");
                finish_tool(
                    &ui,
                    &call,
                    "running 164 tests\ntest result: ok",
                    false,
                    1_500,
                );
                ui.push(LineKind::Warning, "warning: no color is set");
            }
        }
        ui
    }
}

/// Deterministic `read` call used by the tool card scenarios.
fn read_call(path: &str, offset: Option<u64>, limit: Option<u64>) -> ToolCall {
    let mut arguments = serde_json::Map::new();
    arguments.insert(
        "path".to_string(),
        serde_json::Value::String(path.to_string()),
    );
    if let Some(offset) = offset {
        arguments.insert("offset".to_string(), offset.into());
    }
    if let Some(limit) = limit {
        arguments.insert("limit".to_string(), limit.into());
    }
    ToolCall {
        id: format!("call-{path}"),
        name: "read".to_string(),
        arguments: serde_json::Value::Object(arguments),
    }
}

fn bash_call(command: &str) -> ToolCall {
    ToolCall {
        id: format!("call-{command}"),
        name: "bash".to_string(),
        arguments: serde_json::json!({ "command": command }),
    }
}

fn edit_call(path: &str) -> ToolCall {
    ToolCall {
        id: format!("call-edit-{path}"),
        name: "edit".to_string(),
        arguments: serde_json::json!({
            "path": path,
            "edits": [{ "oldText": "TAIL_LINES: usize = 8", "newText": "TAIL_LINES: usize = 10" }]
        }),
    }
}

fn write_call(path: &str, content: &str) -> ToolCall {
    ToolCall {
        id: format!("call-write-{path}"),
        name: "write".to_string(),
        arguments: serde_json::json!({ "path": path, "content": content }),
    }
}

/// Diff details in the shape the `edit` tool produces (`diff`, `patch`, and
/// `firstChangedLine`). Six rows follow the ten-row preview so the collapsed
/// and expanded cards render differently.
fn edit_details() -> serde_json::Value {
    let diff = [
        " 1 //! transcript lines",
        " 2 use std::time::Duration;",
        " 3",
        "-4 pub const TAIL_LINES: usize = 8;",
        "+4 pub const TAIL_LINES: usize = 10;",
        "+5 pub const MIN_TAIL: usize = 4;",
        " 6",
        " 7 pub enum LineKind {",
        " 8     Startup,",
        " 9     Info,",
        "10     Warning,",
        "11     User,",
        "12     Assistant,",
        "13     Tool,",
        "+14     Edit,",
        "+15     Write,",
        "16 }",
    ]
    .join("\n");
    serde_json::json!({
        "diff": diff,
        "patch": "--- src/tui/transcript.rs\n+++ src/tui/transcript.rs\n@@ -1,5 +1,6 @@\n-pub const TAIL_LINES: usize = 8;\n+pub const TAIL_LINES: usize = 10;\n",
        "firstChangedLine": 4,
    })
}

/// Sixteen new-file lines so a collapsed write card hides six rows.
fn write_content() -> String {
    (1..=16)
        .map(|line| format!("parity note {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Twenty-eight content lines so a collapsed card hides more than ten.
fn read_content() -> String {
    (1..=28)
        .map(|line| format!("    {line:>2} | pub fn step_{line}() {{}}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Twenty-five output lines plus the tool's full-output notice.
fn bash_content() -> String {
    let mut content = (1..=25)
        .map(|line| format!("test case_{line} ... ok"))
        .collect::<Vec<_>>()
        .join("\n");
    content.push_str("\n[Showing lines 6-25 of 100. Full output: /tmp/picro-bash-1.log]");
    content
}

/// Drive one tool call through the observer so the transcript, the Inline
/// lines, and the Fullscreen card all come from the production path.
fn finish_tool(ui: &UiState, call: &ToolCall, content: &str, is_error: bool, millis: u64) {
    let observer = observer_for(ui);
    observer.tool_start(call);
    let output = if is_error {
        crate::tools::ToolOutput::error(content)
    } else {
        crate::tools::ToolOutput::success(content)
    };
    observer.tool_end(call, &output, std::time::Duration::from_millis(millis));
}

/// [`finish_tool`] with UI-only details, matching the `edit` tool's result.
fn finish_tool_with_details(
    ui: &UiState,
    call: &ToolCall,
    content: &str,
    details: serde_json::Value,
    is_error: bool,
    millis: u64,
) {
    let observer = observer_for(ui);
    observer.tool_start(call);
    let output = if is_error {
        crate::tools::ToolOutput::error(content)
    } else {
        crate::tools::ToolOutput::success(content)
    }
    .with_details(details);
    observer.tool_end(call, &output, std::time::Duration::from_millis(millis));
}

/// Transcript rows left above the dock for a scenario.
fn fullscreen_transcript_rows(ui: &UiState, width: u16, height: u16) -> u16 {
    let content_rows = ui
        .editor
        .wrapped_line_count(dock::editor_content_width(width) as usize);
    let pending_rows = ui.pending.lines(width as usize).len();
    height
        - dock::dock_layout(
            height,
            dock::DockRequest::new(content_rows, ui.completion.len()).with_pending(pending_rows),
        )
        .height()
}

/// Initialize the scroll range for a scenario before the golden draw.
///
/// This mirrors the measurement `draw_fullscreen` performs, so the scrolled
/// fixture is fixed rather than depending on the first frame's defaults.
fn fullscreen_golden_state(scenario: FullscreenScenario, width: u16, height: u16) -> UiState {
    let mut ui = scenario.state();
    if scenario == FullscreenScenario::Scrolled {
        let transcript_rows = fullscreen_transcript_rows(&ui, width, height);
        let mut content_width = width as usize;
        let overflowing =
            render::fullscreen_lines(&ui, content_width).len() > transcript_rows as usize;
        if overflowing && content_width > 1 {
            content_width -= 1;
        }
        let content = render::fullscreen_lines(&ui, content_width).len();
        ui.scroll.set_layout(content, transcript_rows as usize);
        ui.scroll.scroll_up(5);
    }
    ui
}

#[test]
fn fullscreen_golden_frames_match_every_parity_size() {
    for (size, width, height) in GOLDEN_SIZES {
        for scenario in FullscreenScenario::ALL {
            let mut ui = fullscreen_golden_state(scenario, width, height);
            let text = golden::snapshot_frame(width, height, |frame| {
                render::draw_fullscreen(frame, &mut ui)
            });
            golden::assert_matches(
                &text,
                &golden::fixture_path(size, &format!("fullscreen-{}.txt", scenario.name())),
            );
        }
    }
}

#[test]
fn fullscreen_is_the_default_and_cli_overrides_the_setting() {
    assert_eq!(
        resolve_viewport_mode(None, ViewportMode::Fullscreen),
        ViewportMode::Fullscreen
    );
    assert_eq!(
        resolve_viewport_mode(None, ViewportMode::Inline),
        ViewportMode::Inline
    );
    assert_eq!(
        resolve_viewport_mode(Some("inline"), ViewportMode::Fullscreen),
        ViewportMode::Inline
    );
    assert_eq!(
        resolve_viewport_mode(Some("regular"), ViewportMode::Fullscreen),
        ViewportMode::Inline
    );
    assert_eq!(
        resolve_viewport_mode(Some("fullscreen"), ViewportMode::Inline),
        ViewportMode::Fullscreen
    );
}

#[test]
fn fullscreen_transcript_fills_the_rows_above_the_dock() {
    let mut ui = FullscreenScenario::Transcript.state();
    let (text, cursor) = {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render::draw_fullscreen(frame, &mut ui))
            .unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        (golden::frame_text(terminal.backend().buffer()), cursor)
    };
    let rows = rows(&text);
    assert_eq!(rows.len(), 24);

    // 80x24: two footer rows and the minimal three-row editor leave 19 rows.
    let transcript_rows = fullscreen_transcript_rows(&ui, 80, 24);
    assert_eq!(transcript_rows, 19);

    let content = {
        let full = render::fullscreen_lines(&ui, 80).len();
        let width = if full > transcript_rows as usize {
            79
        } else {
            80
        };
        render::fullscreen_lines(&ui, width)
    };
    assert!(content.len() > transcript_rows as usize);
    let top = content.len() - transcript_rows as usize;
    let strip_bar = |row: &str| row.trim_end_matches(['│', '█']).trim_end().to_string();
    assert_eq!(strip_bar(rows[0]), content[top].text());
    assert_eq!(
        strip_bar(rows[transcript_rows as usize - 1]),
        content[content.len() - 1].text()
    );

    // Editor chrome: top border, empty input row with padding, bottom border.
    let editor_top = transcript_rows as usize;
    assert!(rows[editor_top].starts_with('─'));
    assert_eq!(rows[editor_top + 1], "");
    assert!(rows[editor_top + 2].starts_with('─'));
    assert!(!rows[editor_top].contains('│'));

    // Footer: location line, then usage/model line.
    assert!(rows[22].starts_with("~/src/picro (feat/tui) • parity run"));
    assert!(rows[23].starts_with("↑1.2k ↓300 R5k W0 12.0%/$0.004"));
    assert!(rows[23].ends_with("openai/gpt-5.1 • medium"));
    assert!(!text.contains("[openai/gpt-5.1 · ctx 12%"));

    // The cursor sits in the editor content row, offset by one padding column.
    assert_eq!(
        cursor,
        ratatui::layout::Position {
            x: 1,
            y: editor_top as u16 + 1
        }
    );
}

/// Render a fullscreen frame and return its rows plus the cursor.
fn fullscreen_snapshot(
    ui: &mut UiState,
    width: u16,
    height: u16,
) -> (String, ratatui::layout::Position) {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| render::draw_fullscreen(frame, ui))
        .unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    (golden::frame_text(terminal.backend().buffer()), cursor)
}

#[test]
fn fullscreen_dock_keeps_transcript_rows_at_every_parity_size() {
    for (size, width, height) in GOLDEN_SIZES {
        let mut ui = FullscreenScenario::Transcript.state();
        let rows = fullscreen_transcript_rows(&ui, width, height);
        assert!(rows >= dock::MIN_TRANSCRIPT_ROWS, "{size}: {rows}");
        let (text, _) = fullscreen_snapshot(&mut ui, width, height);
        assert_eq!(text.split('\n').count(), height as usize, "{size}");
        // The two footer rows are always the last two rows.
        assert!(
            text.split('\n')
                .nth(height as usize - 2)
                .unwrap()
                .starts_with("~/src/picro"),
            "{size}"
        );
    }
    let ui = FullscreenScenario::Transcript.state();
    assert_eq!(fullscreen_transcript_rows(&ui, 80, 24), 19);
    assert_eq!(fullscreen_transcript_rows(&ui, 40, 15), 10);
    assert_eq!(fullscreen_transcript_rows(&ui, 120, 40), 35);
}

#[test]
fn fullscreen_editor_has_borders_padding_and_scroll_indicators() {
    let mut ui = FullscreenScenario::Transcript.state();
    for index in 0..20 {
        ui.editor.insert_newline();
        ui.editor.insert_text(&format!("line {index}"));
    }
    let (text, cursor) = fullscreen_snapshot(&mut ui, 80, 24);
    let frame_rows = rows(&text);
    let editor_top = fullscreen_transcript_rows(&ui, 80, 24) as usize;
    let editor_height = dock::dock_layout(
        24,
        dock::DockRequest::new(ui.editor.wrapped_line_count(78), 0),
    )
    .editor as usize;

    // The cap is max(5, 24 * 30%) = 7 rows: two borders and five content rows.
    assert_eq!(editor_height, 7);
    assert!(frame_rows[editor_top].starts_with('─'));
    assert!(frame_rows[editor_top].contains('↑'));
    assert!(frame_rows[editor_top + editor_height - 1].starts_with('─'));
    assert!(!frame_rows[editor_top + editor_height - 1].contains('↓'));

    // Content is padded by one column on each side and the cursor stays in the
    // last visible row.
    assert!(frame_rows[editor_top + 1].starts_with(" line 15"));
    assert!(frame_rows[editor_top + 1].trim_end().ends_with("line 15"));
    assert_eq!(
        cursor,
        ratatui::layout::Position {
            x: 1 + "line 19".len() as u16,
            y: (editor_top + editor_height - 2) as u16,
        }
    );

    // No vertical side borders anywhere in the editor block.
    for row in &frame_rows[editor_top..editor_top + editor_height] {
        assert!(!row.contains('│'), "{row:?}");
    }

    // Moving the cursor to the start scrolls the other way and shows a down
    // indicator on the bottom border.
    ui.editor.set_text("");
    for index in 0..20 {
        ui.editor.insert_text(&format!("row {index}"));
        if index < 19 {
            ui.editor.insert_newline();
        }
    }
    for _ in 0..20 {
        ui.editor.home();
        ui.editor.move_left();
    }
    let (scrolled_text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let scrolled_frame_rows = rows(&scrolled_text);
    let bottom_border = editor_top + editor_height - 1;
    assert!(
        scrolled_frame_rows[bottom_border].contains('↓'),
        "{:?}",
        scrolled_frame_rows[bottom_border]
    );
    assert!(!scrolled_frame_rows[editor_top].contains('↑'));
}

#[test]
fn fullscreen_completion_renders_below_the_editor() {
    let mut ui = FullscreenScenario::Startup.state();
    ui.editor.set_text("/m");
    ui.refresh_completion(std::path::Path::new("/nowhere"));
    assert!(!ui.completion.is_empty());

    let (text, cursor) = fullscreen_snapshot(&mut ui, 80, 24);
    let rows = rows(&text);
    let layout = dock::dock_layout(
        24,
        dock::DockRequest::new(
            ui.editor
                .wrapped_line_count(dock::editor_content_width(80) as usize),
            ui.completion.len(),
        ),
    );
    let editor_top = (24 - layout.height()) as usize;
    let completion_top = editor_top + layout.editor as usize;

    assert!(layout.completion > 0);
    assert!(rows[editor_top].starts_with('─'));
    assert!(rows[editor_top + layout.editor as usize - 1].starts_with('─'));
    assert!(
        rows[completion_top].contains("model"),
        "{:?}",
        rows[completion_top]
    );
    // The completion list owns the dock rows directly under the editor and
    // never overlaps the transcript above it.
    assert!(completion_top >= editor_top + layout.editor as usize);
    assert!(cursor.y < editor_top as u16 + layout.editor);
}

#[test]
fn fullscreen_fuzzy_completion_renders_the_skill_row_below_the_editor() {
    let mut ui = FullscreenScenario::Startup.state();
    ui.completion
        .set_extras(vec![crate::prompt::DynamicCommand {
            name: "skill:simplified-technical-chinese".to_string(),
            description: "Write simplified technical Chinese.".to_string(),
        }]);
    ui.editor.set_text("/sim");
    ui.refresh_completion(std::path::Path::new("/nowhere"));
    assert!(!ui.completion.is_empty());

    let (text, cursor) = fullscreen_snapshot(&mut ui, 80, 24);
    let rows = rows(&text);
    let layout = dock::dock_layout(
        24,
        dock::DockRequest::new(
            ui.editor
                .wrapped_line_count(dock::editor_content_width(80) as usize),
            ui.completion.len(),
        ),
    );
    let editor_top = (24 - layout.height()) as usize;
    let completion_top = editor_top + layout.editor as usize;

    assert!(layout.completion > 0);
    assert!(
        rows[completion_top].contains("> /skill:simplified"),
        "{:?}",
        rows[completion_top]
    );
    assert!(completion_top >= editor_top + layout.editor as usize);
    assert!(cursor.y < editor_top as u16 + layout.editor);
}

#[test]
fn fullscreen_activity_is_embedded_in_the_editor_top_border() {
    let mut ui = FullscreenScenario::Startup.state();
    let editor_top = fullscreen_transcript_rows(&ui, 80, 24) as usize;

    ui.set_activity(activity::Activity::Working);
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let row = rows(&text)[editor_top];
    assert!(row.contains("Working… (Esc to cancel)"), "{row:?}");
    assert!(row.starts_with('─'));
    assert!(!text.contains("[openai/gpt-5.1 · ctx 12%"));

    ui.set_activity(activity::Activity::Retrying {
        attempt: 1,
        max_attempts: 3,
        remaining_ms: 4_000,
    });
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let row = rows(&text)[editor_top];
    assert!(
        row.contains("Retrying (1/3) in 4s… (Esc to cancel)"),
        "{row:?}"
    );

    ui.set_activity(activity::Activity::Compacting);
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let row = rows(&text)[editor_top];
    assert!(
        row.contains("Compacting context… (Esc to cancel)"),
        "{row:?}"
    );

    // Idle draws a plain border again.
    ui.set_activity(activity::Activity::Idle);
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let row = rows(&text)[editor_top];
    assert_eq!(row, "─".repeat(80));
}

#[test]
fn the_observer_drives_the_editor_border_activity() {
    let mut ui = FullscreenScenario::Startup.state();
    let observer = observer_for(&ui);
    observer.retry_start(1, 3, 2_000, "overloaded");
    assert_eq!(
        ui.activity.get(),
        activity::Activity::Retrying {
            attempt: 1,
            max_attempts: 3,
            remaining_ms: 2_000,
        }
    );

    ui.tick();
    assert_eq!(
        ui.activity.get(),
        activity::Activity::Retrying {
            attempt: 1,
            max_attempts: 3,
            remaining_ms: 2_000 - TICK_MS,
        }
    );
    assert_eq!(ui.spinner_frame, 1);

    observer.retry_end(true, 1, None);
    assert_eq!(ui.activity.get(), activity::Activity::Working);
    observer.retry_end(false, 3, Some("boom"));
    assert_eq!(ui.activity.get(), activity::Activity::Idle);
    // `set_activity` keeps the inline status flag in sync for both viewports.
    assert!(!ui.status.running);
    ui.set_activity(activity::Activity::Working);
    assert!(ui.status.running);
}

#[test]
fn fullscreen_no_color_keeps_the_dock_structure() {
    let mut colored = FullscreenScenario::Startup.state();
    let (colored_text, _) = fullscreen_snapshot(&mut colored, 80, 24);
    colored.no_color = true;
    let (plain_text, _) = fullscreen_snapshot(&mut colored, 80, 24);
    assert_eq!(colored_text, plain_text);
    assert!(plain_text.contains('─'));
    assert!(plain_text.contains("~/src/picro (feat/tui) • parity run"));
    assert!(plain_text.contains("openai/gpt-5.1 • medium"));
}

#[test]
fn fullscreen_user_block_background_covers_the_text_cells() {
    let mut ui = ui(false, false);
    ui.mode = ViewportMode::Fullscreen;
    ui.footer = golden_footer();
    startup_header(&mut ui, false);
    ui.transcript.borrow_mut().push_user("GRAY-BACKGROUND-ROW");

    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| render::draw_fullscreen(frame, &mut ui))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let area = buffer.area;
    let row = (area.top()..area.bottom())
        .find(|&y| {
            let text = (area.left()..area.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>();
            text.contains("GRAY-BACKGROUND-ROW")
        })
        .expect("the user block is on screen");

    // Every cell of the row carries the fill, not just the padding after the
    // glyphs, so the text does not sit on the terminal default background.
    for x in area.left()..area.right() {
        assert_eq!(
            buffer[(x, row)].bg,
            Color::DarkGray,
            "cell ({x}, {row}) is not filled"
        );
    }
}

/// Every cell of a buffer, so `NO_COLOR` can be checked without a terminal.
fn colored_cells(buffer: &ratatui::buffer::Buffer) -> usize {
    let area = buffer.area;
    let mut colored = 0;
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &buffer[(x, y)];
            if cell.fg != Color::Reset || cell.bg != Color::Reset {
                colored += 1;
            }
        }
    }
    colored
}

#[test]
fn fullscreen_no_color_drops_every_color_but_keeps_structure_and_modifiers() {
    let mut ui = FullscreenScenario::NoColor.state();

    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| render::draw_fullscreen(frame, &mut ui))
        .unwrap();
    let plain = golden::frame_text(terminal.backend().buffer());
    assert_eq!(colored_cells(terminal.backend().buffer()), 0);

    // Structure survives: editor borders, footer, markers, and code content.
    assert!(plain.contains('─'));
    assert!(plain.contains("▸ resources"));
    assert!(plain.contains("✓ bash $ cargo test tui"));
    assert!(plain.contains("! warning: no color is set"));
    assert!(plain.contains("fn main() { println!(\"hi\"); }"));
    assert!(plain.contains("~/src/picro (feat/tui) • parity run"));
    assert!(plain.contains("openai/gpt-5.1 • medium"));

    ui.no_color = false;
    let (colored, _) = fullscreen_snapshot(&mut ui, 120, 40);
    // Colors are the only difference: the visible text is identical.
    assert_eq!(colored, plain);
}

#[test]
fn fullscreen_narrow_layout_keeps_the_header_footer_and_editor_apart() {
    let mut ui = FullscreenScenario::Startup.state();
    ui.transcript.borrow_mut().push_user("narrow terminal");
    ui.transcript
        .borrow_mut()
        .push(LineKind::Assistant, "short answer");
    let (text, cursor) = fullscreen_snapshot(&mut ui, 40, 15);
    let frame = rows(&text);
    assert_eq!(frame.len(), 15, "every frame row is drawn");

    let header = frame
        .iter()
        .position(|row| row.starts_with("picro v0.2.2"))
        .expect("header is rendered");
    let editor_top = frame
        .iter()
        .position(|row| row.starts_with('─'))
        .expect("editor top border is rendered");
    let footer = &frame[13..];

    // Header rows, then transcript rows, then the editor, then the footer.
    assert!(
        header < editor_top,
        "header at {header}, editor at {editor_top}"
    );
    assert!(editor_top + 2 < 13, "editor ends above the footer");
    assert!(frame[editor_top + 2].starts_with('─'));
    assert!(frame[14].contains("openai/gpt-5.1"));
    assert!(footer[0].starts_with("~/src/picro"));
    assert!(cursor.y > editor_top as u16 && cursor.y < 13);
    assert_eq!(
        dock::dock_layout(15, dock::DockRequest::new(1, 0)).footer,
        2
    );
}

#[test]
fn tiny_terminals_keep_the_editor_and_the_key_status() {
    for height in [8u16, 7, 6, 5, 4] {
        let mut ui = FullscreenScenario::Transcript.state();
        let (text, _) = fullscreen_snapshot(&mut ui, 40, height);
        let frame = rows(&text);
        assert_eq!(frame.len(), height as usize, "{height}");
        let layout = dock::dock_layout(
            height,
            dock::DockRequest::new(ui.editor.wrapped_line_count(38), ui.completion.len()),
        );
        assert!(layout.editor > 0, "{height}: editor kept");
        assert!(
            height - layout.height() >= dock::MIN_TRANSCRIPT_ROWS,
            "{height}: transcript kept"
        );
        // The footer keeps both rows only from eight rows up; below that the
        // one remaining row is the usage/model status.
        let expected_footer = if height >= dock::FOOTER_TWO_LINE_ROWS {
            2
        } else {
            1
        };
        assert_eq!(layout.footer, expected_footer, "{height}");
        assert!(
            frame[height as usize - 1].contains("openai/gpt-5.1"),
            "{height}: key status row is {}",
            frame[height as usize - 1]
        );
        // The editor sits directly above the footer, and its top border is
        // drawn whenever the editor block is tall enough.
        if layout.editor_has_borders() {
            let editor_top = frame
                .iter()
                .position(|row| row.starts_with('─'))
                .unwrap_or_else(|| panic!("{height}: no editor border"));
            assert!(
                editor_top < height as usize - expected_footer as usize,
                "{height}: editor above footer"
            );
        }
    }

    // A three-row terminal still keeps one editor row and the status row.
    let mut ui = FullscreenScenario::Transcript.state();
    let (text, _) = fullscreen_snapshot(&mut ui, 40, 3);
    let frame = rows(&text);
    assert_eq!(frame.len(), 3);
    assert_eq!(dock::dock_layout(3, dock::DockRequest::new(1, 0)).editor, 1);
}

/// A transcript large enough to expose per-frame relayout.
fn thousand_block_ui() -> UiState {
    let mut ui = ui(false, false);
    ui.mode = ViewportMode::Fullscreen;
    ui.footer = golden_footer();
    {
        let mut transcript = ui.transcript.borrow_mut();
        for index in 0..1_000 {
            transcript.push_user(&format!("question {index}"));
            transcript.push_multiline(
                LineKind::Assistant,
                &format!("answer {index}\n\n- point {index}\n- detail {index}"),
            );
        }
    }
    ui
}

#[test]
fn a_thousand_blocks_scroll_without_relaying_history() {
    let mut ui = thousand_block_ui();
    let first = render::fullscreen_lines(&ui, 80);
    assert!(first.len() > 4_000, "{} lines", first.len());

    // The first draw measures twice: once at the full width, and again one
    // column narrower because the transcript overflows and needs a scrollbar.
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| render::draw_fullscreen(frame, &mut ui))
        .unwrap();
    let after_first = ui.document_cache.borrow().block_renders();
    assert_eq!(after_first, 4_000, "two widths, one layout per block each");
    assert_eq!(ui.document_cache.borrow().document_count(), 2);

    // Scrolling only reuses the cached document.
    let started = std::time::Instant::now();
    for _ in 0..100 {
        ui.scroll.scroll_up(3);
        terminal
            .draw(|frame| render::draw_fullscreen(frame, &mut ui))
            .unwrap();
    }
    let elapsed = started.elapsed();
    assert_eq!(
        ui.document_cache.borrow().block_renders(),
        after_first,
        "a scrolled frame re-laid out history"
    );
    assert_eq!(
        ui.document_cache.borrow().document_count(),
        2,
        "scrolling reuses the cached documents"
    );
    // A loose ceiling: the deterministic assertion above is the real check.
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "100 scrolled frames took {elapsed:?}"
    );

    // A streaming delta re-renders only the streaming block, once per cached
    // measured width.
    ui.transcript
        .borrow_mut()
        .stream(LineKind::Assistant, "live token");
    terminal
        .draw(|frame| render::draw_fullscreen(frame, &mut ui))
        .unwrap();
    assert_eq!(
        ui.document_cache.borrow().block_renders(),
        after_first + 2,
        "streaming re-laid out unrelated blocks"
    );
}

#[test]
fn fullscreen_header_and_resources_are_rendered_from_the_startup_info() {
    let mut ui = FullscreenScenario::Startup.state();
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let rows = rows(&text);
    assert_eq!(rows[0], "picro v0.2.2  openai/gpt-5.1  thinking=medium");
    assert_eq!(rows[1], startup::HEADER_HINT);
    assert_eq!(rows[2], "▸ resources: AGENTS.md, 2 skills, 3 prompts");
    // The header is part of the document and is separated from the dock.
    assert!(rows[3].is_empty());
    assert!(!text.contains("cwd: /work"));
    assert!(!text.contains("Logo"));
}

#[test]
fn fullscreen_resource_collapse_state_survives_resize() {
    let mut ui = FullscreenScenario::Resources.state();
    assert!(ui.header.resources_expanded);

    let (wide, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(wide.contains("▾ resources"));
    assert!(wide.contains("context files: AGENTS.md"));
    assert!(wide.contains("skills: 2"));
    assert!(wide.contains("prompts: 3"));

    let (narrow, _) = fullscreen_snapshot(&mut ui, 40, 15);
    assert!(narrow.contains("context files:"));
    assert!(ui.header.resources_expanded);

    assert!(!ui.header.toggle_resources());
    let (collapsed, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(collapsed.contains("▸ resources: AGENTS.md, 2 skills, 3 prompts"));
    assert!(!collapsed.contains("context files:"));
    let (narrow_collapsed, _) = fullscreen_snapshot(&mut ui, 40, 15);
    assert!(!narrow_collapsed.contains("context files:"));
    assert!(!ui.header.resources_expanded);
}

#[test]
fn fullscreen_messages_use_background_blocks_and_markdown() {
    let mut ui = FullscreenScenario::Markdown.state();
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);

    // The user block is padded and has no `> ` prompt marker.
    assert!(text.contains(" explain markdown rendering"));
    assert!(!text.contains("> explain"));

    // Assistant Markdown structure is visible in the frame.
    assert!(text.contains("Markdown preview"));
    assert!(!text.contains("# Markdown preview"));
    assert!(text.contains("• first item"));
    assert!(text.contains("1. one"));
    assert!(text.contains("fn main() { println!(\"hi\"); }"));
    assert!(text.contains("docs"));
    assert!(!text.contains("example.com"));

    // Every visible row respects the frame width, including the 40-column
    // variant where the long link is split.
    let (narrow, _) = fullscreen_snapshot(&mut ui, 40, 15);
    for row in narrow.split('\n') {
        assert!(row.chars().count() <= 40, "{row:?}");
    }
    assert!(narrow.contains("docs"));
    assert!(!narrow.contains("example.com"));
}

#[test]
fn fullscreen_streaming_rerenders_the_block_without_moving_a_scrolled_view() {
    let mut ui = FullscreenScenario::Transcript.state();
    let transcript_rows = fullscreen_transcript_rows(&ui, 80, 24) as usize;
    let content = {
        let full = render::fullscreen_lines(&ui, 80).len();
        render::fullscreen_lines(&ui, if full > transcript_rows { 79 } else { 80 }).len()
    };
    ui.scroll.set_layout(content, transcript_rows);
    ui.scroll.scroll_up(5);
    let top = ui.scroll.top();
    assert!(!ui.scroll.follow_end());

    // A streamed delta re-renders the current block instead of appending a
    // second copy of the partial text.
    ui.transcript
        .borrow_mut()
        .stream(LineKind::Assistant, "streaming **partial**");
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), top);
    assert!(!ui.scroll.follow_end());
    let first = fullscreen_text(&ui, 80);
    assert!(first.contains("streaming partial"));

    ui.transcript
        .borrow_mut()
        .stream(LineKind::Assistant, " block");
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), top);
    let second = fullscreen_text(&ui, 80);
    assert!(second.contains("streaming partial block"));
    assert!(!second.contains("streaming partialstreaming"));

    // Returning to the end follows the streaming block again.
    ui.scroll.end();
    ui.transcript
        .borrow_mut()
        .stream(LineKind::Assistant, "\nnew line");
    let (third, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(ui.scroll.follow_end());
    assert!(third.contains("new line"));
}

/// Join the Fullscreen document into text for content assertions.
fn fullscreen_text(ui: &UiState, width: usize) -> String {
    render::fullscreen_lines(ui, width)
        .iter()
        .map(|line| line.text())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn startup_replay_shows_the_restored_history_of_an_existing_session() {
    let (dir, session) = open_fixture_session("linear.jsonl");
    let mut ui = FullscreenScenario::Startup.state();
    replay_startup_history(&mut ui, &session);

    let text = fullscreen_text(&ui, 80);
    assert!(text.contains("picro v0.2.2"), "the header is kept\n{text}");
    assert!(text.contains("List the files."), "{text}");
    assert!(text.contains("Running ls."), "{text}");
    assert!(
        text.contains("Two files: a.txt and b.txt."),
        "the full history is replayed\n{text}"
    );

    // A fresh session has no projected history (only its system entry), so
    // startup replay must not append anything.
    let mut fresh_ui = FullscreenScenario::Startup.state();
    let fresh =
        crate::session::Session::in_memory(std::path::Path::new("/work/project"), Some("fresh"))
            .unwrap();
    replay_startup_history(&mut fresh_ui, &fresh);
    assert!(fresh_ui.transcript.borrow().lines().is_empty());
    drop(dir);
}

#[test]
fn inline_replay_keeps_the_startup_lines_and_shows_the_tail_of_history() {
    let (dir, session) = open_fixture_session("linear.jsonl");
    let mut ui = ui(false, false);
    ui.mode = ViewportMode::Inline;
    ui.set_startup(
        &startup_info(),
        crate::config::settings::QuietStartup::False,
    );

    // `/resume` and `/new` reset before replaying; Inline re-emits the startup
    // summary because those lines live in the transcript.
    ui.reset_transcript();
    ui.replay_session(&session);

    let lines = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.contains("picro v0.2.2"))
            .count(),
        1,
        "the startup header is emitted once"
    );
    assert!(lines.iter().any(|line| line == "> List the files."));
    assert!(lines.iter().any(|line| line == "  a.txt"));
    assert!(
        lines
            .iter()
            .any(|line| line == "Two files: a.txt and b.txt.")
    );

    // The newest history rows reach the Inline tail instead of only a status
    // line.
    let (text, _) = snapshot(&ui, 80, 15);
    assert!(text.contains("Two files: a.txt and b.txt."), "{text}");
    drop(dir);
}

#[test]
fn inline_user_messages_keep_the_prompt_prefix() {
    let ui = ui(false, false);
    ui.transcript.borrow_mut().push_user("keep inline");
    let (text, _) = snapshot(&ui, 80, 10);
    assert!(text.contains("> keep inline"));

    let fullscreen = FullscreenScenario::Startup.state();
    fullscreen.transcript.borrow_mut().push_user("keep inline");
    let lines = render::fullscreen_lines(&fullscreen, 80);
    assert!(lines.iter().any(|line| line.text() == " keep inline "));
    assert!(
        !lines
            .iter()
            .any(|line| line.text().contains("> keep inline"))
    );
}

#[test]
fn fullscreen_scrolling_is_wired_to_keys_and_the_mouse() {
    let mut ui = FullscreenScenario::Transcript.state();
    let content = ui.transcript.borrow().physical(80).len();
    ui.scroll.set_layout(content, 10);
    assert!(ui.scroll.follow_end());

    ui.apply_scroll(keys::ScrollAction::LineUp);
    assert!(!ui.scroll.follow_end());
    assert_eq!(ui.scroll.offset_from_bottom(), 1);

    ui.apply_scroll(keys::ScrollAction::PageUp);
    assert_eq!(ui.scroll.offset_from_bottom(), 11);

    ui.apply_scroll(keys::ScrollAction::End);
    assert!(ui.scroll.follow_end());
    assert_eq!(ui.scroll.offset_from_bottom(), 0);

    let wheel = |kind| MouseEvent {
        kind,
        column: 0,
        row: 0,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert!(ui.apply_mouse(wheel(MouseEventKind::ScrollUp)));
    assert_eq!(ui.scroll.offset_from_bottom(), 3);
    assert!(ui.apply_mouse(wheel(MouseEventKind::ScrollDown)));
    assert!(ui.scroll.follow_end());
    assert!(!ui.apply_mouse(wheel(MouseEventKind::Moved)));

    // Inline mode ignores wheel events because it has no scroll viewport.
    ui.mode = ViewportMode::Inline;
    assert!(!ui.apply_mouse(wheel(MouseEventKind::ScrollUp)));
    assert_eq!(ui.scroll.offset_from_bottom(), 0);
}

#[test]
fn fullscreen_scroll_keys_leave_editor_text_alone() {
    let mut ui = FullscreenScenario::Transcript.state();
    ui.scroll.set_layout(100, 10);
    ui.editor.set_text("draft");

    // With text in the editor, Home/End/g/G keep their v1 editing behavior.
    let action = handle_ui_key(
        &mut ui,
        crossterm::event::KeyEvent::new(KeyCode::Char('g'), crossterm::event::KeyModifiers::NONE),
        false,
    );
    assert_eq!(action, KeyAction::Redraw);
    assert_eq!(ui.editor.text(), "draftg");
    assert_eq!(ui.scroll.offset_from_bottom(), 0);

    // PgUp is unused by the editor, so it always scrolls the transcript.
    let action = handle_ui_key(
        &mut ui,
        crossterm::event::KeyEvent::new(KeyCode::PageUp, crossterm::event::KeyModifiers::NONE),
        false,
    );
    assert_eq!(action, KeyAction::Redraw);
    assert_eq!(ui.editor.text(), "draftg");
    assert_eq!(ui.scroll.offset_from_bottom(), 10);
}

/// Styles of the rows that contain `needle`, in source order.
fn span_styles(lines: &[markdown::StyledLine], needle: &str) -> Vec<ratatui::style::Style> {
    lines
        .iter()
        .filter(|line| line.text().contains(needle))
        .flat_map(|line| line.spans.iter().map(|span| span.style))
        .filter(|style| style.fg.is_some())
        .collect()
}

#[test]
fn fullscreen_thinking_renders_markdown_in_gray_italics() {
    let ui = FullscreenScenario::Thinking.state();
    let lines = render::fullscreen_lines(&ui, 80);
    let text = lines
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>();

    // Markdown structure is applied, not the raw source.
    assert!(
        text.iter()
            .any(|row| row == "The spec keeps the tail at eight rows.")
    );
    assert!(!text.iter().any(|row| row.contains("**")));
    assert!(
        text.iter()
            .any(|row| row == "• streamed deltas stay in one block")
    );
    assert!(!text.iter().any(|row| row.contains("[thinking]")));

    // Every thinking run is gray and italic; inline code keeps its own color
    // but still inherits italics.
    let styles = span_styles(&lines, "The spec keeps");
    assert!(!styles.is_empty());
    for style in styles {
        assert!(
            style
                .add_modifier
                .contains(ratatui::style::Modifier::ITALIC),
            "{style:?}"
        );
        assert_eq!(style.fg, Some(Color::DarkGray), "{style:?}");
    }
    let code = lines
        .iter()
        .flat_map(|line| &line.spans)
        .find(|span| span.text == "Ctrl+T")
        .expect("inline code span");
    assert_eq!(code.style.fg, Some(Color::Cyan));
    assert!(
        code.style
            .add_modifier
            .contains(ratatui::style::Modifier::ITALIC)
    );
}

#[test]
fn fullscreen_ctrl_t_collapses_and_expands_the_current_thinking_block() {
    let ui = FullscreenScenario::Thinking.state();
    assert!(fullscreen_text(&ui, 80).contains("The spec keeps the tail"));
    assert!(!fullscreen_text(&ui, 80).contains("▸ thinking"));

    // Fullscreen collapses the block the user is looking at.
    ui.toggle_thinking();
    assert!(ui.hide_thinking.get());
    let collapsed = fullscreen_text(&ui, 80);
    assert!(collapsed.contains("▸ thinking (3 lines)"), "{collapsed}");
    assert!(!collapsed.contains("The spec keeps the tail"));
    // Fullscreen gets its feedback from the block itself, not a status line.
    assert!(
        !ui.transcript
            .borrow()
            .lines()
            .iter()
            .any(|line| line.text.contains("thinking display")),
        "fullscreen must not append an inline toggle line"
    );

    // The same key restores the block.
    ui.toggle_thinking();
    assert!(!ui.hide_thinking.get());
    assert!(fullscreen_text(&ui, 80).contains("The spec keeps the tail"));
}

#[test]
fn fullscreen_thinking_collapse_state_survives_streaming_deltas() {
    let ui = FullscreenScenario::Startup.state();
    ui.transcript
        .borrow_mut()
        .stream(LineKind::Thinking, "first thought");

    ui.toggle_thinking();
    let id = ui
        .transcript
        .borrow()
        .last_thinking_block()
        .expect("a thinking block");
    assert!(ui.thinking.borrow().is_collapsed(id));
    assert!(fullscreen_text(&ui, 80).contains("▸ thinking (1 line)"));

    // The block keeps its identity while it streams, so it stays collapsed and
    // the summary line grows instead of leaking the body.
    ui.transcript
        .borrow_mut()
        .stream(LineKind::Thinking, "\nsecond thought");
    assert!(ui.thinking.borrow().is_collapsed(id));
    let collapsed = fullscreen_text(&ui, 80);
    assert!(collapsed.contains("▸ thinking (2 lines)"), "{collapsed}");
    assert!(!collapsed.contains("first thought"));
    assert!(!collapsed.contains("second thought"));

    // Only the view is collapsed: the block still holds the full text.
    let block = ui
        .transcript
        .borrow()
        .blocks()
        .pop()
        .expect("thinking block");
    assert_eq!(block.text, "first thought\nsecond thought");
    assert_eq!(block.id, id);
    assert!(block.streaming);
}

#[test]
fn fullscreen_thinking_respects_hide_thinking_block() {
    let ui = FullscreenScenario::Startup.state();
    ui.hide_thinking.set(true);
    let observer = observer_for(&ui);
    observer.message_start(0);
    observer.stream_event(&StreamEvent::ThinkingDelta {
        index: 0,
        delta: "secret reasoning".to_string(),
    });
    observer.message_end(&AssistantResult {
        thinking: "secret reasoning".to_string(),
        text: "answer".to_string(),
        ..AssistantResult::default()
    });
    let hidden = fullscreen_text(&ui, 80);
    assert!(!hidden.contains("secret reasoning"));
    assert!(hidden.contains("answer"));

    // Ctrl+T shows subsequent thinking blocks.
    ui.toggle_thinking();
    let observer = observer_for(&ui);
    observer.message_start(0);
    observer.stream_event(&StreamEvent::ThinkingDelta {
        index: 0,
        delta: "now visible".to_string(),
    });
    observer.message_end(&AssistantResult {
        thinking: "now visible".to_string(),
        text: "next answer".to_string(),
        ..AssistantResult::default()
    });
    let shown = fullscreen_text(&ui, 80);
    assert!(shown.contains("now visible"));
    assert!(!shown.contains("secret reasoning"));
}

#[test]
fn fullscreen_status_blocks_use_dedicated_colors() {
    let ui = FullscreenScenario::Status.state();
    let lines = render::fullscreen_lines(&ui, 80);
    let text = lines
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>();

    assert!(
        text.iter()
            .any(|row| row == "! warning: kept the previous model")
    );
    assert!(
        text.iter()
            .any(|row| row == "✗ error: provider request failed")
    );
    assert!(text.iter().any(|row| row == "■ aborted"));
    assert!(
        text.iter()
            .any(|row| row == "… error: response was truncated (stopReason: length)")
    );
    assert!(text.iter().any(|row| row == "context 12%"));

    let first_fg = |needle: &str| {
        span_styles(&lines, needle)
            .first()
            .copied()
            .unwrap_or_default()
            .fg
    };
    assert_eq!(first_fg("warning: kept"), Some(Color::Yellow));
    assert_eq!(first_fg("provider request failed"), Some(Color::Red));
    assert_eq!(first_fg("aborted"), Some(Color::Yellow));
    assert_eq!(first_fg("response was truncated"), Some(Color::Red));
    assert_eq!(first_fg("context 12%"), Some(Color::Green));
}

#[test]
fn fullscreen_block_spacing_keeps_single_blank_rows() {
    for (size, width, height) in GOLDEN_SIZES {
        let mut ui = FullscreenScenario::Status.state();
        let lines = render::fullscreen_lines(&ui, width as usize);
        // Trailing padding is already trimmed, so no two content rows may be
        // blank: that is exactly the "one blank line between messages" rule.
        for pair in lines.windows(2) {
            assert!(
                !(pair[0].is_blank() && pair[1].is_blank()),
                "{size}: double blank row"
            );
        }

        let texts = lines
            .iter()
            .map(markdown::StyledLine::text)
            .collect::<Vec<_>>();
        let answer = texts
            .iter()
            .position(|row| row == "The turn stopped early.")
            .expect("assistant row");
        assert_eq!(texts[answer + 1], "", "{size}");
        assert!(texts[answer + 2].starts_with("! warning:"), "{size}");

        // Error blocks keep a readable gap on both sides.
        let error = texts
            .iter()
            .position(|row| row.starts_with("✗ error:"))
            .expect("error row");
        assert_eq!(texts[error - 1], "", "{size}");
        assert_eq!(texts[error + 1], "", "{size}");

        // The frame keeps the same shape at every parity size.
        let (frame, _) = fullscreen_snapshot(&mut ui, width, height);
        assert_eq!(frame.split('\n').count(), height as usize, "{size}");
    }
}

#[test]
fn fullscreen_tool_lines_have_no_duplicate_blank_rows() {
    let ui = FullscreenScenario::Startup.state();
    {
        let mut transcript = ui.transcript.borrow_mut();
        transcript.push(LineKind::Assistant, "checking the file");
        transcript.push(LineKind::Tool, r#"read({"path":"a.txt"})"#);
        transcript.push(LineKind::ToolResult, "  first line");
        transcript.push(LineKind::ToolResult, "  second line");
    }
    let texts = render::fullscreen_lines(&ui, 80)
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>();

    let call = texts
        .iter()
        .position(|row| row.contains(r#"read({"path":"a.txt"})"#))
        .expect("tool call row");
    // One blank row before the call, and the result rows directly follow it.
    assert_eq!(texts[call - 1], "");
    assert_eq!(texts[call + 1], "  first line");
    assert_eq!(texts[call + 2], "  second line");
}

#[test]
fn fullscreen_tool_cards_render_each_call_once_in_order() {
    let ui = FullscreenScenario::ToolSequence.state();
    let texts = render::fullscreen_lines(&ui, 80)
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>();

    let read = texts
        .iter()
        .position(|row| row.starts_with("✓ read src/tui/transcript.rs"))
        .expect("read card header");
    let bash = texts
        .iter()
        .position(|row| row.starts_with("✓ bash $ cargo test tui"))
        .expect("bash card header");
    assert!(read < bash, "cards keep the call order");

    // The Inline call lines are replaced by the cards, so neither the raw
    // `name(json)` line nor a duplicate result body is rendered.
    assert!(!texts.iter().any(|row| row.contains(r#"read({"path""#)));
    assert!(!texts.iter().any(|row| row.contains(r#"bash({"command""#)));
    assert_eq!(
        texts
            .iter()
            .filter(|row| row.contains("pub fn step_1()"))
            .count(),
        1
    );
    assert_eq!(
        texts
            .iter()
            .filter(|row| row.contains("test case_1 ... ok"))
            .count(),
        1
    );
    // Each card reports its own hidden-line count.
    assert_eq!(
        texts
            .iter()
            .filter(|row| row.contains("(18 more lines, Ctrl+O to expand)"))
            .count(),
        1
    );
    assert_eq!(
        texts
            .iter()
            .filter(|row| row.contains("(15 more lines, Ctrl+O to expand)"))
            .count(),
        1
    );
}

#[test]
fn fullscreen_pending_and_error_cards_are_distinct() {
    let pending = FullscreenScenario::ToolReadPending.state();
    let pending_lines = render::fullscreen_lines(&pending, 80);
    let header = pending_lines
        .iter()
        .find(|line| line.text().starts_with("… read src/tui/transcript.rs"))
        .expect("pending card header");
    assert!(header.text().ends_with("pending"), "{:?}", header.text());
    assert_eq!(header.background, Some(Color::Yellow));
    // A pending card has no result body yet: only its header names the call.
    assert_eq!(
        pending_lines
            .iter()
            .filter(|line| line.text().contains("pending"))
            .count(),
        1
    );
    assert_eq!(pending.transcript.borrow().tools()[0].result, "");

    let error = FullscreenScenario::ToolReadError.state();
    let error_lines = render::fullscreen_lines(&error, 80);
    let header = error_lines
        .iter()
        .find(|line| line.text().starts_with("✗ read src/tui/missing.rs"))
        .expect("error card header");
    assert_eq!(header.background, Some(Color::Red));
    let body = error_lines
        .iter()
        .find(|line| line.text().contains("File not found"))
        .expect("error body");
    assert!(
        body.spans
            .iter()
            .all(|span| span.style.fg == Some(Color::Red)),
        "a failed tool result stays red"
    );
}

#[test]
fn fullscreen_ctrl_o_toggles_the_latest_tool_card() {
    let mut ui = FullscreenScenario::ToolRead.state();
    let collapsed = fullscreen_text(&ui, 80);
    assert!(collapsed.contains("... (18 more lines, Ctrl+O to expand)"));
    assert!(!collapsed.contains("step_28"));

    // Scroll away from the end before expanding: the card grows below the
    // viewport, so the absolute top must not move.
    let rows = fullscreen_transcript_rows(&ui, 80, 24) as usize;
    let content = render::fullscreen_lines(&ui, 80).len();
    ui.scroll.set_layout(content, rows);
    ui.scroll.scroll_up(5);
    let top = ui.scroll.top();
    assert!(!ui.scroll.follow_end());

    ui.expand_last_tool();
    assert!(ui.tools_expanded.borrow().is_expanded(0));
    let (_, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), top);
    assert!(!ui.scroll.follow_end());
    let expanded = fullscreen_text(&ui, 80);
    assert!(expanded.contains("step_28"));
    assert!(!expanded.contains("more lines, Ctrl+O to expand"));

    // A second press collapses the same card again without jumping the view.
    let content = render::fullscreen_lines(&ui, 80).len();
    ui.scroll.set_layout(content, rows);
    let top = ui.scroll.top();
    ui.expand_last_tool();
    assert!(!ui.tools_expanded.borrow().is_expanded(0));
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), top);
    let collapsed = fullscreen_text(&ui, 80);
    assert!(collapsed.contains("... (18 more lines, Ctrl+O to expand)"));
    assert!(!collapsed.contains("step_28"));
}

#[test]
fn tool_card_expansion_keeps_following_the_end() {
    let mut ui = FullscreenScenario::ToolRead.state();
    let rows = fullscreen_transcript_rows(&ui, 80, 24) as usize;
    let content = render::fullscreen_lines(&ui, 80).len();
    ui.scroll.set_layout(content, rows);
    assert!(ui.scroll.follow_end());

    ui.expand_last_tool();
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(ui.scroll.follow_end());
    assert_eq!(ui.scroll.offset_from_bottom(), 0);
    // The newest rows of the expanded card are visible at the end.
    assert!(text.contains("step_28"), "{text}");
}

#[test]
fn fullscreen_tool_cards_fit_every_parity_size() {
    for scenario in [
        FullscreenScenario::ToolReadPending,
        FullscreenScenario::ToolRead,
        FullscreenScenario::ToolReadExpanded,
        FullscreenScenario::ToolReadError,
        FullscreenScenario::ToolBash,
        FullscreenScenario::ToolBashTruncated,
        FullscreenScenario::ToolBashError,
        FullscreenScenario::ToolEdit,
        FullscreenScenario::ToolEditExpanded,
        FullscreenScenario::ToolEditError,
        FullscreenScenario::ToolWrite,
        FullscreenScenario::ToolWriteExpanded,
        FullscreenScenario::ToolWriteError,
        FullscreenScenario::ToolSequence,
    ] {
        for (size, width, height) in GOLDEN_SIZES {
            let mut ui = scenario.state();
            for line in render::fullscreen_lines(&ui, width as usize) {
                assert!(
                    line.width() <= width as usize,
                    "{size} {}: {:?}",
                    scenario.name(),
                    line.text()
                );
            }
            let (text, _) = fullscreen_snapshot(&mut ui, width, height);
            for row in rows(&text) {
                assert!(
                    unicode_width::UnicodeWidthStr::width(row) <= width as usize,
                    "{size} {}: {row:?}",
                    scenario.name()
                );
            }
        }
    }
}

#[test]
fn fullscreen_tool_card_headers_show_the_elapsed_time() {
    let ui = FullscreenScenario::ToolRead.state();
    let header = render::fullscreen_lines(&ui, 80)
        .into_iter()
        .find(|line| line.text().starts_with("✓ read"))
        .expect("read header");
    assert!(header.text().ends_with("12ms"), "{:?}", header.text());

    let bash = FullscreenScenario::ToolBash.state();
    let header = render::fullscreen_lines(&bash, 80)
        .into_iter()
        .find(|line| line.text().starts_with("✓ bash"))
        .expect("bash header");
    assert!(header.text().ends_with("1.5s"), "{:?}", header.text());
}

#[test]
fn fullscreen_edit_card_renders_the_details_diff() {
    let ui = FullscreenScenario::ToolEdit.state();
    let lines = render::fullscreen_lines(&ui, 80);
    let text = lines
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>();

    let header = text
        .iter()
        .find(|row| row.starts_with("✓ edit src/tui/transcript.rs"))
        .expect("edit header");
    assert!(header.contains(" @4 "), "{header}");
    assert!(header.ends_with("18ms"), "{header}");

    // Added, removed, and context rows are all present and colored.
    let added = text
        .iter()
        .position(|row| row.contains("+4 pub const TAIL_LINES: usize = 10;"))
        .expect("added row");
    let removed = text
        .iter()
        .position(|row| row.contains("-4 pub const TAIL_LINES: usize = 8;"))
        .expect("removed row");
    assert_eq!(span_styles(&lines, "+4 pub")[0].fg, Some(Color::Green));
    assert_eq!(span_styles(&lines, "-4 pub")[0].fg, Some(Color::Red));
    assert_eq!(
        span_styles(&lines, " 1 //! transcript")[0].fg,
        Some(Color::DarkGray)
    );
    assert!(removed < added, "the diff keeps file order");

    // Seven of the seventeen diff rows stay hidden until Ctrl+O.
    assert!(text.contains(&"  ... (7 more lines, Ctrl+O to expand)".to_string()));
    assert!(!text.iter().any(|row| row.contains("+15     Write,")));

    let expanded = FullscreenScenario::ToolEditExpanded.state();
    let expanded_text = fullscreen_text(&expanded, 80);
    assert!(expanded_text.contains("+15     Write,"));
    assert!(!expanded_text.contains("more lines, Ctrl+O to expand"));

    // The raw `name(json)` call line never renders next to the card.
    assert!(!text.iter().any(|row| row.contains(r#"edit({"path"#)));
}

#[test]
fn fullscreen_edit_error_shows_only_the_error_and_no_stale_diff() {
    let ui = FullscreenScenario::ToolEditError.state();
    let lines = render::fullscreen_lines(&ui, 80);
    let text = lines
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>();

    let header = text
        .iter()
        .find(|row| row.starts_with("✗ edit src/tui/transcript.rs"))
        .expect("error header");
    assert!(!header.contains('@'), "{header}");
    assert!(
        text.iter()
            .any(|row| row.contains("Could not find the text to replace")),
        "{text:?}"
    );
    for needle in ["TAIL_LINES", "+15     Write,", "more lines"] {
        assert!(
            !text.iter().any(|row| row.contains(needle)),
            "stale diff row {needle:?} leaked into the error card: {text:?}"
        );
    }
    assert_eq!(
        span_styles(&lines, "Could not find")[0].fg,
        Some(Color::Red)
    );
}

#[test]
fn fullscreen_write_card_previews_the_call_content_as_additions() {
    let ui = FullscreenScenario::ToolWrite.state();
    let lines = render::fullscreen_lines(&ui, 80);
    let text = lines
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>();

    let header = text
        .iter()
        .find(|row| row.starts_with("✓ write notes/parity.md"))
        .expect("write header");
    assert!(header.ends_with("6ms"), "{header}");
    for line in 1..=10 {
        assert!(
            text.contains(&format!("  +parity note {line}")),
            "missing added line {line}: {text:?}"
        );
    }
    assert!(!text.iter().any(|row| row.contains("+parity note 11")));
    assert!(text.contains(&"  ... (6 more lines, Ctrl+O to expand)".to_string()));
    assert_eq!(
        span_styles(&lines, "+parity note 1")[0].fg,
        Some(Color::Green)
    );

    let expanded = FullscreenScenario::ToolWriteExpanded.state();
    let expanded_text = fullscreen_text(&expanded, 80);
    assert!(expanded_text.contains("  +parity note 16"));
    assert!(!expanded_text.contains("more lines, Ctrl+O to expand"));

    // A failed write never pretends the content was added.
    let error = FullscreenScenario::ToolWriteError.state();
    let error_text = fullscreen_text(&error, 80);
    assert!(
        error_text.contains("✗ write notes/parity.md"),
        "{error_text}"
    );
    assert!(error_text.contains("Could not write notes/parity.md: permission denied"));
    assert!(!error_text.contains("+parity note"), "{error_text}");
}

#[test]
fn fullscreen_ctrl_o_toggles_the_newest_edit_and_write_cards() {
    for scenario in [FullscreenScenario::ToolEdit, FullscreenScenario::ToolWrite] {
        let ui = scenario.state();
        let collapsed = fullscreen_text(&ui, 80);
        assert!(
            collapsed.contains("Ctrl+O to expand"),
            "{}",
            scenario.name()
        );

        ui.expand_last_tool();
        assert!(
            ui.tools_expanded
                .borrow()
                .is_expanded(ui.transcript.borrow().last_tool().unwrap().id),
            "{}",
            scenario.name()
        );
        let expanded = fullscreen_text(&ui, 80);
        assert!(
            !expanded.contains("Ctrl+O to expand"),
            "{}",
            scenario.name()
        );

        ui.expand_last_tool();
        let collapsed_again = fullscreen_text(&ui, 80);
        assert!(
            collapsed_again.contains("Ctrl+O to expand"),
            "{}",
            scenario.name()
        );
    }
}

#[test]
fn inline_thinking_keeps_the_prefix_and_the_toggle_line() {
    let ui = ui(false, false);
    assert!(!ui.mode.is_fullscreen());
    ui.transcript.borrow_mut().push_thinking("why");

    let (text, _) = snapshot(&ui, 40, 10);
    assert!(text.contains("[thinking] why"));

    // Inline keeps the v1 dark, non-italic thinking line.
    let backend = TestBackend::new(40, 10);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render::draw(frame, &ui)).unwrap();
    let buffer = terminal.backend().buffer();
    let row = (0..10u16)
        .find(|y| {
            let mut text = String::new();
            for x in 0..40 {
                text.push_str(buffer[(x, *y)].symbol());
            }
            text.contains("[thinking] why")
        })
        .expect("inline thinking row");
    assert_eq!(buffer[(0, row)].fg, Color::DarkGray);
    assert!(
        !buffer[(0, row)]
            .modifier
            .contains(ratatui::style::Modifier::ITALIC)
    );

    ui.toggle_thinking();
    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("[thinking] why"));
    assert!(text.contains("thinking display: hidden"));
    // Inline never records per-block thinking state.
    assert!(ui.thinking.borrow().is_empty());
}

#[test]
fn inline_status_lines_keep_their_text_and_get_status_colors() {
    let ui = ui(false, false);
    ui.push(LineKind::Warning, "warning: kept the previous model");
    ui.push(LineKind::Aborted, "aborted");
    ui.push(
        LineKind::Truncated,
        "error: response was truncated (stopReason: length)",
    );
    let text = ui
        .transcript
        .borrow()
        .lines()
        .iter()
        .map(|line| line.text.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("warning: kept the previous model"));
    assert!(text.contains("aborted"));
    assert!(text.contains("response was truncated (stopReason: length)"));

    let backend = TestBackend::new(40, 10);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render::draw(frame, &ui)).unwrap();
    let buffer = terminal.backend().buffer();
    let row_color = |needle: &str| {
        (0..10u16)
            .find(|y| {
                let mut row = String::new();
                for x in 0..40 {
                    row.push_str(buffer[(x, *y)].symbol());
                }
                row.contains(needle)
            })
            .map(|y| buffer[(0, y)].fg)
    };
    assert_eq!(
        row_color("warning: kept"),
        Some(Color::Yellow),
        "warning lines are yellow"
    );
    assert_eq!(row_color("aborted"), Some(Color::Yellow));
    assert_eq!(
        row_color("response was truncated"),
        Some(Color::Red),
        "a length/truncated status stays red like the v1 error line"
    );
}

/// Left-button click at a fullscreen frame cell.
fn mouse_click(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    }
}

/// First frame row that contains `needle`.
fn row_of(text: &str, needle: &str) -> usize {
    rows(text)
        .iter()
        .position(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("row with {needle:?} not found in\n{text}"))
}

#[test]
fn fullscreen_pending_messages_render_in_order_above_the_editor() {
    let mut ui = FullscreenScenario::Pending.state();
    assert_eq!(ui.pending.len(), 2);
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let frame_rows = rows(&text);
    let header = row_of(&text, "▾ pending (2 messages)");
    assert_eq!(frame_rows[header + 1], "  1. also check the tui tests");
    assert_eq!(frame_rows[header + 2], "  2. and update the spec");

    // Three pending rows sit between the transcript and the editor.
    let editor_top = header + 3;
    assert!(frame_rows[editor_top].starts_with('─'), "{editor_top}");
    assert_eq!(fullscreen_transcript_rows(&ui, 80, 24), 19 - 3);
    assert_eq!(text.split('\n').count(), 24);

    // The block is part of the dock, never the transcript document.
    let document = render::fullscreen_lines(&ui, 80)
        .iter()
        .map(markdown::StyledLine::text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!document.contains("pending (2 messages)"), "{document}");
}

#[test]
fn empty_and_collapsed_pending_blocks_change_the_dock_height() {
    let mut ui = FullscreenScenario::Startup.state();
    assert!(ui.pending.is_empty());
    let (empty, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(!empty.contains("pending ("));
    assert_eq!(fullscreen_transcript_rows(&ui, 80, 24), 19);

    // A queued message takes a header row plus a message row.
    ui.set_pending(["queued follow-up"]);
    let (shown, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(shown.contains("▾ pending (1 message)"));
    assert!(shown.contains("  1. queued follow-up"));
    assert_eq!(fullscreen_transcript_rows(&ui, 80, 24), 19 - 2);

    // Folding keeps one summary row and gives the rest back to the transcript.
    assert!(ui.pending.toggle());
    let (collapsed, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(collapsed.contains("▸ pending (1 message)"));
    assert!(!collapsed.contains("queued follow-up"));
    assert_eq!(fullscreen_transcript_rows(&ui, 80, 24), 19 - 1);

    // Clearing collapses the section completely.
    ui.clear_pending();
    let (cleared, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(!cleared.contains("pending ("));
    assert_eq!(fullscreen_transcript_rows(&ui, 80, 24), 19);

    // Inline keeps the v1 viewport: pending state is a dock-only feature.
    let mut inline = self::ui(false, false);
    inline.mode = ViewportMode::Inline;
    inline.set_pending(["queued follow-up"]);
    assert_eq!(inline.pending.len(), 1);
    let (inline_text, _) = snapshot(&inline, 80, 10);
    assert!(!inline_text.contains("pending ("), "{inline_text}");
}

#[test]
fn pending_rows_fit_every_parity_size() {
    for (size, width, height) in GOLDEN_SIZES {
        for scenario in [
            FullscreenScenario::Pending,
            FullscreenScenario::PendingCollapsed,
        ] {
            let mut ui = scenario.state();
            let (text, _) = fullscreen_snapshot(&mut ui, width, height);
            assert_eq!(text.split('\n').count(), height as usize, "{size}");
            for row in rows(&text) {
                assert!(
                    unicode_width::UnicodeWidthStr::width(row) <= width as usize,
                    "{size} {}: {row:?}",
                    scenario.name()
                );
            }
            // The footer keeps its two rows and the editor keeps its border.
            assert!(
                rows(&text)[height as usize - 2].starts_with("~/src/picro"),
                "{size}"
            );
            assert!(
                rows(&text)[height as usize - 5].starts_with('─')
                    || rows(&text)[height as usize - 4].starts_with('─'),
                "{size}"
            );
        }
    }
}

#[test]
fn pending_appearing_keeps_a_scrolled_viewport_anchored() {
    let mut ui = FullscreenScenario::Transcript.state();
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    ui.scroll.scroll_up(5);
    let top = ui.scroll.top();
    assert!(!ui.scroll.follow_end());

    // The dock grows, the transcript shrinks, but the absolute top row stays.
    ui.set_pending(["one queued follow-up", "another one"]);
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), top);
    assert!(!ui.scroll.follow_end());

    // Folding the block back does not snap either.
    ui.pending.set_collapsed(true);
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), top);
    assert!(!ui.scroll.follow_end());

    // Returning to the end resumes following new pending-driven layout.
    ui.scroll.end();
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(ui.scroll.follow_end());
    assert_eq!(ui.scroll.offset_from_bottom(), 0);
}

#[test]
fn fullscreen_click_expands_and_collapses_a_tool_card() {
    let mut ui = FullscreenScenario::ToolRead.state();
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let header = row_of(&text, "✓ read src/tui/transcript.rs") as u16;
    assert!(!ui.tools_expanded.borrow().is_expanded(0));

    assert!(ui.apply_mouse(mouse_click(2, header)));
    assert!(ui.tools_expanded.borrow().is_expanded(0));
    let (expanded, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(expanded.contains("step_28"), "{expanded}");

    // A click anywhere on the card body collapses it again.
    let body = row_of(&expanded, "step_28") as u16;
    assert!(ui.apply_mouse(mouse_click(3, body)));
    assert!(!ui.tools_expanded.borrow().is_expanded(0));
    let (collapsed, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(collapsed.contains("Ctrl+O to expand"));

    // Other buttons and releases are not clicks.
    let right_click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: 2,
        row: header,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert!(!ui.apply_mouse(right_click));
    let release = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 2,
        row: header,
        modifiers: crossterm::event::KeyModifiers::NONE,
    };
    assert!(!ui.apply_mouse(release));
    assert!(!ui.tools_expanded.borrow().is_expanded(0));
}

#[test]
fn fullscreen_click_folds_thinking_blocks_and_resources() {
    let mut ui = FullscreenScenario::Thinking.state();
    let (text, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let row = row_of(&text, "The spec keeps the tail") as u16;
    assert!(ui.apply_mouse(mouse_click(2, row)));
    let (collapsed, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(collapsed.contains("▸ thinking (3 lines)"));
    assert!(!collapsed.contains("The spec keeps the tail"));

    // The summary row is still part of the block, so one more click reopens it.
    let summary = row_of(&collapsed, "▸ thinking (3 lines)") as u16;
    assert!(ui.apply_mouse(mouse_click(2, summary)));
    let (expanded, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(expanded.contains("The spec keeps the tail"));

    // The header line toggles the loaded-resources block.
    let mut resources = FullscreenScenario::Resources.state();
    assert!(resources.header.resources_expanded);
    let _ = fullscreen_snapshot(&mut resources, 80, 24);
    assert!(resources.apply_mouse(mouse_click(0, 0)));
    assert!(!resources.header.resources_expanded);
    let (folded, _) = fullscreen_snapshot(&mut resources, 80, 24);
    assert!(folded.contains("▸ resources: AGENTS.md, 2 skills, 3 prompts"));
    assert!(!folded.contains("context files:"));

    assert!(resources.apply_mouse(mouse_click(0, 0)));
    assert!(resources.header.resources_expanded);
    let (opened, _) = fullscreen_snapshot(&mut resources, 80, 24);
    assert!(opened.contains("context files: AGENTS.md"));
}

#[test]
fn fullscreen_clicks_never_change_the_editor_or_dock() {
    let mut state = FullscreenScenario::Startup.state();
    state.editor.set_text("draft stays");
    let (text, _) = fullscreen_snapshot(&mut state, 80, 24);

    // A transcript row without a clickable block is ignored.
    let empty_row = row_of(&text, "Enter send") + 3;
    assert!(!state.apply_mouse(mouse_click(1, empty_row as u16)));
    assert_eq!(state.editor.text(), "draft stays");

    // So is a click in the editor or footer.
    let dock_row = fullscreen_transcript_rows(&state, 80, 24);
    for row in [dock_row, dock_row + 1, 23] {
        assert!(!state.apply_mouse(mouse_click(1, row)), "row {row}");
    }
    assert_eq!(state.editor.text(), "draft stays");

    // Inline mode ignores mouse clicks entirely.
    let mut inline = ui(false, false);
    inline.mode = ViewportMode::Inline;
    assert!(!inline.apply_mouse(mouse_click(0, 0)));
}

#[test]
fn fullscreen_click_expansion_keeps_the_scrolled_row() {
    let mut ui = FullscreenScenario::ToolSequence.state();
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(ui.scroll.max_top() > 0, "the scenario must overflow");

    // A scrolled view keeps its absolute top after a card grows below it.
    ui.scroll.home();
    let (top_frame, _) = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), 0);
    let header = row_of(&top_frame, "✓ read src/tui/transcript.rs") as u16;
    assert!(ui.apply_mouse(mouse_click(2, header)));
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert_eq!(ui.scroll.top(), 0);
    assert!(!ui.scroll.follow_end());

    // At the end the view keeps following the newest rows.
    ui.scroll.end();
    let (end_frame, _) = fullscreen_snapshot(&mut ui, 80, 24);
    let body = row_of(&end_frame, "test case_") as u16;
    assert!(ui.apply_mouse(mouse_click(3, body)));
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    assert!(ui.scroll.follow_end());
    assert_eq!(ui.scroll.offset_from_bottom(), 0);
}

#[test]
fn fullscreen_g_home_end_and_page_keys_scroll_with_an_empty_editor() {
    let mut ui = FullscreenScenario::Transcript.state();
    let _ = fullscreen_snapshot(&mut ui, 80, 24);
    let max_top = ui.scroll.max_top();
    assert!(max_top > 0);
    assert!(ui.scroll.follow_end());

    let press = |ui: &mut UiState, code| {
        let action = handle_ui_key(
            ui,
            crossterm::event::KeyEvent::new(code, crossterm::event::KeyModifiers::NONE),
            false,
        );
        assert_eq!(action, KeyAction::Redraw);
    };

    press(&mut ui, KeyCode::Char('g'));
    assert_eq!(ui.scroll.top(), 0);
    assert!(!ui.scroll.follow_end());
    press(&mut ui, KeyCode::Char('G'));
    assert_eq!(ui.scroll.top(), max_top);
    assert!(ui.scroll.follow_end());

    press(&mut ui, KeyCode::Home);
    assert_eq!(ui.scroll.top(), 0);
    press(&mut ui, KeyCode::End);
    assert_eq!(ui.scroll.top(), max_top);
    assert!(ui.scroll.follow_end());

    press(&mut ui, KeyCode::PageUp);
    assert!(ui.scroll.top() < max_top);
    assert!(!ui.scroll.follow_end());
    press(&mut ui, KeyCode::PageDown);
    assert_eq!(ui.scroll.top(), max_top);
    assert!(ui.scroll.follow_end());
    assert!(ui.editor.is_empty());
}

// --- The `/model` and `/resume` pickers (menu instead of a number) ---

/// A picker with four rows, one of them current.
fn sample_selector() -> selector::Selector {
    let entries = vec![
        selector::Entry {
            label: "alpha/one".to_string(),
            description: "First model".to_string(),
            value: "alpha/one".to_string(),
            current: false,
        },
        selector::Entry {
            label: "alpha/two".to_string(),
            description: "Second model".to_string(),
            value: "alpha/two".to_string(),
            current: true,
        },
        selector::Entry {
            label: "beta/three".to_string(),
            description: "Third model".to_string(),
            value: "beta/three".to_string(),
            current: false,
        },
    ];
    selector::Selector::new(selector::Kind::Model, entries)
}

#[test]
fn the_picker_draws_its_title_rows_and_hint_above_the_editor() {
    let mut state = ui(false, true);
    state.mode = ViewportMode::Fullscreen;
    state.footer = golden_footer();
    state.selector = Some(sample_selector());
    let (text, _) = fullscreen_snapshot(&mut state, 80, 24);
    let rows = rows(&text);

    let title = rows
        .iter()
        .position(|row| row.contains("Select a model"))
        .expect("the picker's title is drawn");
    assert!(rows[title + 1].contains("alpha/one"), "{text}");
    // The selected row is marked, and the current session model is noted.
    assert!(rows[title + 1].starts_with("> "), "{text}");
    assert!(rows[title + 2].contains("alpha/two"), "{text}");
    assert!(rows[title + 2].contains("(current)"), "{text}");
    assert!(rows[title + 3].contains("beta/three"), "{text}");
    // The hint names the keys. The dock's order is editor above the overlay,
    // so the panel sits between the editor and the footer.
    let hint = rows
        .iter()
        .position(|row| row.contains("Enter select"))
        .expect("the hint is drawn");
    assert!(hint > title);
    let editor = rows
        .iter()
        .position(|row| row.starts_with('─'))
        .expect("the editor border is drawn");
    assert!(editor < title, "the editor stays above the panel:\n{text}");
    let footer = rows
        .iter()
        .position(|row| row.contains("~/src/picro"))
        .expect("the footer is drawn");
    assert!(footer > hint, "the footer stays below the panel:\n{text}");
}

#[test]
fn a_picker_with_a_filter_shows_only_the_matching_rows() {
    let mut state = ui(false, true);
    state.mode = ViewportMode::Fullscreen;
    state.footer = golden_footer();
    let mut picker = sample_selector();
    picker.push_filter("beta");
    state.selector = Some(picker);
    let (text, _) = fullscreen_snapshot(&mut state, 80, 24);

    assert!(text.contains("Select a model: beta"), "{text}");
    assert!(text.contains("beta/three"), "{text}");
    assert!(!text.contains("alpha/one"), "{text}");
}

#[test]
fn a_picker_with_no_match_says_so_instead_of_drawing_nothing() {
    let mut state = ui(false, true);
    state.mode = ViewportMode::Fullscreen;
    state.footer = golden_footer();
    let mut picker = sample_selector();
    picker.push_filter("zzz");
    state.selector = Some(picker);
    let (text, _) = fullscreen_snapshot(&mut state, 80, 24);

    assert!(text.contains("no match"), "{text}");
}

#[test]
fn an_arrow_key_moves_the_picker_and_enter_returns_the_row() {
    let mut state = ui(false, true);
    state.mode = ViewportMode::Fullscreen;
    state.selector = Some(sample_selector());

    let key = |code| {
        Some(Ok(Event::Key(crossterm::event::KeyEvent::new(
            code,
            crossterm::event::KeyModifiers::NONE,
        ))))
    };
    assert!(
        selector_event(key(KeyCode::Down), &mut state)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        state
            .selector
            .as_ref()
            .unwrap()
            .selected_entry()
            .unwrap()
            .value,
        "alpha/two"
    );
    let picked = selector_event(key(KeyCode::Enter), &mut state).unwrap();
    assert_eq!(
        picked,
        Some((selector::Kind::Model, "alpha/two".to_string()))
    );
    // Choosing a row closes the menu.
    assert!(state.selector.is_none());
}

#[test]
fn typing_filters_the_picker_and_escape_dismisses_it() {
    let mut state = ui(false, true);
    state.mode = ViewportMode::Fullscreen;
    state.selector = Some(sample_selector());

    let key = |code| {
        Some(Ok(Event::Key(crossterm::event::KeyEvent::new(
            code,
            crossterm::event::KeyModifiers::NONE,
        ))))
    };
    for character in "beta".chars() {
        selector_event(key(KeyCode::Char(character)), &mut state).unwrap();
    }
    assert_eq!(state.selector.as_ref().unwrap().filter(), "beta");
    assert_eq!(state.selector.as_ref().unwrap().len(), 1);

    let picked = selector_event(key(KeyCode::Esc), &mut state).unwrap();
    assert!(picked.is_none());
    assert!(state.selector.is_none());
}

#[test]
fn escape_on_a_picker_cancels_instead_of_clearing_the_editor() {
    // The picker owns the keys: Esc dismisses the menu and leaves a draft
    // alone, because the user was choosing, not editing.
    let mut state = ui(false, true);
    state.mode = ViewportMode::Fullscreen;
    state.editor.set_text("draft text");
    state.selector = Some(sample_selector());

    selector_event(
        Some(Ok(Event::Key(crossterm::event::KeyEvent::new(
            KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        )))),
        &mut state,
    )
    .unwrap();
    assert!(state.selector.is_none());
    assert_eq!(state.editor.text(), "draft text");
}
