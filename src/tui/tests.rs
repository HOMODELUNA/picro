//! TestBackend snapshots and behavior tests for the inline UI.
//!
//! No test starts a real terminal, reads a TTY, touches the network, or needs an
//! API key.

use std::cell::RefCell;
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
        cost: 0.004,
        running: false,
    }
}

fn ui(hide_thinking: bool, no_color: bool) -> UiState {
    UiState::new(status(), hide_thinking, no_color)
}

/// Render a state into a `TestBackend` and return trimmed rows plus the cursor.
fn snapshot(ui: &UiState, width: u16, height: u16) -> (String, ratatui::layout::Position) {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| render::draw(frame, ui)).unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..height {
        let mut row = String::new();
        for x in 0..width {
            row.push_str(buffer[(x, y)].symbol());
        }
        text.push_str(row.trim_end());
        if y + 1 < height {
            text.push('\n');
        }
    }
    (text, cursor)
}

fn rows(text: &str) -> Vec<&str> {
    text.split('\n').collect()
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

    assert!(text.contains("picro v0.1.0  openai/gpt-5.1  thinking=medium"));
    assert!(text.contains("cwd: /work"));
    assert!(text.contains("session: s1  in-memory"));
    assert!(text.contains("resources: AGENTS.md, 0 skills, 0 prompts"));
    assert!(text.contains(SHORTCUT_HINT));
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
        ),
        crate::config::settings::QuietStartup::True,
    ) {
        ui.push(LineKind::Startup, line);
    }
    let (text, _) = snapshot(&ui, 80, 10);
    assert!(text.contains("picro v0.1.0  openai/gpt-5.1  thinking=medium"));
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
        ),
        crate::config::settings::QuietStartup::Header,
    ) {
        ui.push(LineKind::Startup, line);
    }
    let (text, _) = snapshot(&ui, 80, 10);
    assert!(text.contains("picro v0.1.0  openai/gpt-5.1  thinking=medium"));
    assert!(!text.contains("cwd: /work"));
    assert!(text.contains(SHORTCUT_HINT));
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
        false,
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
        true,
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
        false,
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
        false,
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
    let observer = UiObserver::new(transcript, conversation.clone(), false);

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
        false,
    );
    observer.message_end(&AssistantResult {
        stop_reason: Some(StopReason::Aborted),
        ..AssistantResult::default()
    });
    assert!(conversation.borrow().is_empty());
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
