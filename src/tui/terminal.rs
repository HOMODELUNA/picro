//! Terminal lifecycle: raw mode, bracketed paste, alternate screen, mouse
//! capture, cursor visibility, and restoration on drop, panic, and SIGINT
//! (spec sections 11.1 and 11.11.4).
//!
//! `TerminalGuard` owns the process terminal state while the UI runs. The same
//! restoration code is used by the panic hook and by the external SIGINT path,
//! so no exit route leaves the terminal in raw mode or on the alternate screen.
//! Every capability is tracked by an atomic flag so restoration is idempotent
//! and testable without touching a real terminal.

use std::io::stdout;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

use crate::error::AppError;
use crate::tui::viewport::ViewportMode;

/// Whether this process currently owns raw mode. The atomic makes the panic
/// hook's restoration idempotent and safe to call from any exit path.
static RAW_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the fullscreen UI switched to the alternate screen.
static ALTERNATE_SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether fullscreen mouse reporting (wheel events) is enabled.
static MOUSE_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// RAII guard for the terminal state.
#[derive(Debug)]
pub struct TerminalGuard {
    restored: bool,
}

impl TerminalGuard {
    /// Enter raw mode and enable bracketed paste. Fullscreen also enters the
    /// alternate screen and enables mouse capture, which supplies wheel events.
    /// The cursor is shown so the renderer can place it in the editor.
    pub fn new(mode: ViewportMode) -> Result<Self, AppError> {
        enable_raw_mode()
            .map_err(|err| AppError::runtime(format!("cannot enable raw mode: {err}")))?;
        mark_active();

        let configured = if mode.is_fullscreen() {
            mark_alternate_screen();
            mark_mouse_capture();
            execute!(
                stdout(),
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableBracketedPaste,
                Show
            )
        } else {
            execute!(stdout(), EnableBracketedPaste, Show)
        };

        if let Err(err) = configured {
            restore_terminal();
            return Err(AppError::runtime(format!(
                "cannot configure the terminal: {err}"
            )));
        }

        Ok(Self { restored: false })
    }

    /// Restore the terminal now; dropping the guard is then a no-op.
    pub fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        restore_terminal();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Install a panic hook that restores the terminal before the previous hook
/// prints the panic message.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous(info);
    }));
}

/// Restore mouse capture, the alternate screen, raw mode, bracketed paste, and
/// cursor visibility, in that order.
///
/// Errors are ignored: this is also the panic path, where there is nothing
/// useful left to do with an I/O error.
pub fn restore_terminal() {
    let raw = take_active();
    let mouse = take_mouse_capture();
    let alternate = take_alternate_screen();
    if !raw && !mouse && !alternate {
        return;
    }

    if mouse {
        let _ = execute!(stdout(), DisableMouseCapture);
    }
    if alternate {
        let _ = execute!(stdout(), LeaveAlternateScreen);
    }
    if raw {
        let _ = disable_raw_mode();
        let _ = execute!(stdout(), DisableBracketedPaste, Show);
    }
}

fn mark_active() {
    RAW_MODE_ACTIVE.store(true, Ordering::SeqCst);
}

fn take_active() -> bool {
    RAW_MODE_ACTIVE.swap(false, Ordering::SeqCst)
}

fn mark_alternate_screen() {
    ALTERNATE_SCREEN_ACTIVE.store(true, Ordering::SeqCst);
}

fn take_alternate_screen() -> bool {
    ALTERNATE_SCREEN_ACTIVE.swap(false, Ordering::SeqCst)
}

fn mark_mouse_capture() {
    MOUSE_CAPTURE_ACTIVE.store(true, Ordering::SeqCst);
}

fn take_mouse_capture() -> bool {
    MOUSE_CAPTURE_ACTIVE.swap(false, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_active_flag_is_idempotent() {
        // Do not touch a real terminal: only the state machine is exercised.
        mark_active();
        assert!(take_active());
        assert!(!take_active());
    }

    #[test]
    fn alternate_screen_and_mouse_capture_flags_are_idempotent() {
        // The restoration path clears each capability exactly once, including
        // when panic handling and the guard both run.
        mark_alternate_screen();
        assert!(take_alternate_screen());
        assert!(!take_alternate_screen());

        mark_mouse_capture();
        assert!(take_mouse_capture());
        assert!(!take_mouse_capture());
    }

    /// The panic path must restore the terminal instead of aborting with raw
    /// mode, mouse capture, and the alternate screen still active.
    ///
    /// The hook is global, so the test swaps in a quiet hook first and puts the
    /// previous one back before asserting, keeping the failure message.
    #[test]
    fn the_panic_hook_restores_every_terminal_capability() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        install_panic_hook();

        mark_active();
        mark_alternate_screen();
        mark_mouse_capture();
        let caught = std::panic::catch_unwind(|| panic!("simulated panic in the UI loop"));

        std::panic::set_hook(previous);

        assert!(caught.is_err(), "the panic must unwind to the caller");
        assert!(!take_active(), "the panic hook must restore raw mode");
        assert!(
            !take_alternate_screen(),
            "the panic hook must leave the alternate screen"
        );
        assert!(
            !take_mouse_capture(),
            "the panic hook must release mouse capture"
        );
    }
}
