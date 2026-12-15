//! Pure key handling for the inline UI (spec sections 11.3–11.5).
//!
//! The terminal event loop turns crossterm events into [`KeyAction`]s through
//! [`handle`]. Keeping the mapping here makes every shortcut testable without a
//! terminal and leaves completion/overlay state for ticket 14.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::editor::Editor;

/// What the event loop should do after a key or paste event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// The editor state changed; redraw.
    Redraw,
    /// Enter on a non-empty buffer: send the message.
    Send,
    /// Esc/Ctrl+C during a run: abort it.
    Abort,
    /// Ctrl+O: append the full most-recent tool result.
    ToggleToolExpand,
    /// Ctrl+T: toggle display of future thinking blocks.
    ToggleThinking,
    /// Ctrl+L: list models for selection.
    ListModels,
    /// Shift+Tab: cycle the thinking level.
    CycleThinking,
    /// Ctrl+C/Ctrl+D on an empty idle buffer: leave the TUI.
    Exit,
    /// The key does not change anything.
    Ignore,
}

/// Apply a key event to the editor.
///
/// `running` is true while a provider stream or tool call is active; only the
/// abort keys are accepted then (spec section 11.4).
pub fn handle(editor: &mut Editor, key: KeyEvent, running: bool) -> KeyAction {
    if key.kind == KeyEventKind::Release {
        return KeyAction::Ignore;
    }

    let code = key.code;
    let modifiers = key.modifiers;
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
    let alt = modifiers.contains(KeyModifiers::ALT);
    let shift = modifiers.contains(KeyModifiers::SHIFT);

    if running {
        return match code {
            KeyCode::Esc => KeyAction::Abort,
            KeyCode::Char('c') | KeyCode::Char('C') if ctrl => KeyAction::Abort,
            KeyCode::Char('o') | KeyCode::Char('O') if ctrl => KeyAction::ToggleToolExpand,
            KeyCode::Char('t') | KeyCode::Char('T') if ctrl => KeyAction::ToggleThinking,
            _ => KeyAction::Ignore,
        };
    }

    match code {
        KeyCode::Esc => {
            editor.clear();
            KeyAction::Redraw
        }
        KeyCode::Char('c') | KeyCode::Char('C') if ctrl => {
            if editor.is_empty() {
                KeyAction::Exit
            } else {
                editor.clear();
                KeyAction::Redraw
            }
        }
        KeyCode::Char('d') | KeyCode::Char('D') if ctrl => {
            if editor.is_empty() {
                KeyAction::Exit
            } else {
                KeyAction::Ignore
            }
        }
        KeyCode::Char('o') | KeyCode::Char('O') if ctrl => KeyAction::ToggleToolExpand,
        KeyCode::Char('t') | KeyCode::Char('T') if ctrl => KeyAction::ToggleThinking,
        KeyCode::Char('l') | KeyCode::Char('L') if ctrl => KeyAction::ListModels,
        KeyCode::BackTab => KeyAction::CycleThinking,
        KeyCode::Char('j') | KeyCode::Char('J') if ctrl => {
            editor.insert_newline();
            KeyAction::Redraw
        }
        KeyCode::Char('a') | KeyCode::Char('A') if ctrl => {
            editor.line_start();
            KeyAction::Redraw
        }
        KeyCode::Char('e') | KeyCode::Char('E') if ctrl => {
            editor.line_end();
            KeyAction::Redraw
        }
        KeyCode::Char('u') | KeyCode::Char('U') if ctrl => {
            editor.kill_to_line_start();
            KeyAction::Redraw
        }
        KeyCode::Char('k') | KeyCode::Char('K') if ctrl => {
            editor.kill_to_line_end();
            KeyAction::Redraw
        }
        KeyCode::Char('w') | KeyCode::Char('W') if ctrl => {
            editor.delete_word_before();
            KeyAction::Redraw
        }
        // Ctrl+J is often decoded as Enter with CONTROL in legacy terminals.
        KeyCode::Enter if ctrl || alt || shift => {
            editor.insert_newline();
            KeyAction::Redraw
        }
        KeyCode::Enter => {
            if editor.is_empty() {
                KeyAction::Ignore
            } else {
                KeyAction::Send
            }
        }
        KeyCode::Backspace => {
            editor.backspace();
            KeyAction::Redraw
        }
        KeyCode::Delete => {
            editor.delete();
            KeyAction::Redraw
        }
        KeyCode::Left => {
            editor.move_left();
            KeyAction::Redraw
        }
        KeyCode::Right => {
            editor.move_right();
            KeyAction::Redraw
        }
        KeyCode::Home => {
            editor.home();
            KeyAction::Redraw
        }
        KeyCode::End => {
            editor.end();
            KeyAction::Redraw
        }
        KeyCode::Up => {
            editor.history_previous();
            KeyAction::Redraw
        }
        KeyCode::Down => {
            editor.history_next();
            KeyAction::Redraw
        }
        KeyCode::Char(character) if !ctrl && !alt => {
            editor.insert_text(&character.to_string());
            KeyAction::Redraw
        }
        _ => KeyAction::Ignore,
    }
}

/// Apply a bracketed paste. Pasted text never sends or completes (spec 11.3).
pub fn handle_paste(editor: &mut Editor, text: &str) -> KeyAction {
    editor.insert_text(text);
    KeyAction::Redraw
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn press(editor: &mut Editor, code: KeyCode, modifiers: KeyModifiers) -> KeyAction {
        handle(editor, key(code, modifiers), false)
    }

    #[test]
    fn enter_sends_a_non_empty_buffer() {
        let mut editor = Editor::new();
        editor.insert_text("hello");
        assert_eq!(
            press(&mut editor, KeyCode::Enter, KeyModifiers::NONE),
            KeyAction::Send
        );

        editor.clear();
        assert_eq!(
            press(&mut editor, KeyCode::Enter, KeyModifiers::NONE),
            KeyAction::Ignore
        );
    }

    #[test]
    fn ctrl_j_alt_enter_and_shift_enter_insert_newlines() {
        for (code, modifiers) in [
            (KeyCode::Char('j'), KeyModifiers::CONTROL),
            (KeyCode::Enter, KeyModifiers::ALT),
            (KeyCode::Enter, KeyModifiers::SHIFT),
            (KeyCode::Enter, KeyModifiers::CONTROL),
        ] {
            let mut editor = Editor::new();
            editor.insert_text("a");
            assert_eq!(press(&mut editor, code, modifiers), KeyAction::Redraw);
            editor.insert_text("b");
            assert_eq!(editor.text(), "a\nb", "{code:?} {modifiers:?}");
        }
    }

    #[test]
    fn bracketed_paste_is_inserted_without_sending() {
        let mut editor = Editor::new();
        assert_eq!(handle_paste(&mut editor, "one\ntwo"), KeyAction::Redraw);
        assert_eq!(editor.text(), "one\ntwo");
    }

    #[test]
    fn ctrl_shortcuts_edit_the_line() {
        let mut editor = Editor::new();
        editor.insert_text("one two");
        press(&mut editor, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(editor.text(), "one ");

        press(&mut editor, KeyCode::Char('a'), KeyModifiers::CONTROL);
        editor.insert_text("X");
        assert_eq!(editor.text(), "Xone ");

        press(&mut editor, KeyCode::Char('e'), KeyModifiers::CONTROL);
        editor.insert_text("Y");
        assert_eq!(editor.text(), "Xone Y");

        press(&mut editor, KeyCode::Home, KeyModifiers::NONE);
        press(&mut editor, KeyCode::Right, KeyModifiers::NONE);
        press(&mut editor, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(editor.text(), "one Y");

        press(&mut editor, KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn home_end_and_history_are_handled() {
        let mut editor = Editor::new();
        editor.push_history("first");
        editor.push_history("second");
        editor.insert_text("third");

        press(&mut editor, KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(editor.text(), "second");
        press(&mut editor, KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(editor.text(), "first");
        press(&mut editor, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(editor.text(), "second");
        press(&mut editor, KeyCode::Down, KeyModifiers::NONE);
        assert_eq!(editor.text(), "third");

        press(&mut editor, KeyCode::Home, KeyModifiers::NONE);
        editor.insert_text(">");
        assert_eq!(editor.text(), ">third");
        press(&mut editor, KeyCode::End, KeyModifiers::NONE);
        editor.insert_text("<");
        assert_eq!(editor.text(), ">third<");
    }

    #[test]
    fn escape_clears_and_ctrl_c_exits_only_when_empty() {
        let mut editor = Editor::new();
        editor.insert_text("text");
        assert_eq!(
            press(&mut editor, KeyCode::Esc, KeyModifiers::NONE),
            KeyAction::Redraw
        );
        assert!(editor.is_empty());
        assert_eq!(
            press(&mut editor, KeyCode::Char('c'), KeyModifiers::CONTROL),
            KeyAction::Exit
        );

        editor.insert_text("text");
        assert_eq!(
            press(&mut editor, KeyCode::Char('c'), KeyModifiers::CONTROL),
            KeyAction::Redraw
        );
        assert!(editor.is_empty());
        assert_eq!(
            press(&mut editor, KeyCode::Char('d'), KeyModifiers::CONTROL),
            KeyAction::Exit
        );
    }

    #[test]
    fn running_accepts_only_abort_and_display_toggles() {
        let mut editor = Editor::new();
        editor.insert_text("draft");
        let running =
            |editor: &mut Editor, code, modifiers| handle(editor, key(code, modifiers), true);

        assert_eq!(
            running(&mut editor, KeyCode::Esc, KeyModifiers::NONE),
            KeyAction::Abort
        );
        assert_eq!(
            running(&mut editor, KeyCode::Char('c'), KeyModifiers::CONTROL),
            KeyAction::Abort
        );
        assert_eq!(
            running(&mut editor, KeyCode::Char('o'), KeyModifiers::CONTROL),
            KeyAction::ToggleToolExpand
        );
        assert_eq!(
            running(&mut editor, KeyCode::Char('t'), KeyModifiers::CONTROL),
            KeyAction::ToggleThinking
        );
        for (code, modifiers) in [
            (KeyCode::Char('x'), KeyModifiers::NONE),
            (KeyCode::Char('l'), KeyModifiers::CONTROL),
            (KeyCode::BackTab, KeyModifiers::SHIFT),
            (KeyCode::Enter, KeyModifiers::NONE),
            (KeyCode::Tab, KeyModifiers::NONE),
            (KeyCode::Backspace, KeyModifiers::NONE),
        ] {
            assert_eq!(
                running(&mut editor, code, modifiers),
                KeyAction::Ignore,
                "{code:?} {modifiers:?}"
            );
        }
        assert_eq!(editor.text(), "draft");
    }

    #[test]
    fn display_shortcuts_are_available_while_idle() {
        let mut editor = Editor::new();
        assert_eq!(
            press(&mut editor, KeyCode::Char('o'), KeyModifiers::CONTROL),
            KeyAction::ToggleToolExpand
        );
        assert_eq!(
            press(&mut editor, KeyCode::Char('t'), KeyModifiers::CONTROL),
            KeyAction::ToggleThinking
        );
        assert_eq!(
            press(&mut editor, KeyCode::Char('l'), KeyModifiers::CONTROL),
            KeyAction::ListModels
        );
        assert_eq!(
            press(&mut editor, KeyCode::BackTab, KeyModifiers::SHIFT),
            KeyAction::CycleThinking
        );
        assert!(editor.is_empty());
    }
}
