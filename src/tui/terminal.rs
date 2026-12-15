//! Terminal lifecycle: raw mode, bracketed paste, cursor visibility, and
//! restoration on drop, panic, and SIGINT (spec section 11.1).
//!
//! `TerminalGuard` owns the process terminal state while the inline UI runs.
//! The same restoration code is used by the panic hook and by the external
//! SIGINT path, so no exit route leaves the terminal in raw mode.

use std::io::stdout;
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::cursor::Show;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};

use crate::error::AppError;

/// Whether this process currently owns raw mode. The atomic makes the panic
/// hook's restoration idempotent and safe to call from any exit path.
static RAW_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// RAII guard for the terminal state.
#[derive(Debug)]
pub struct TerminalGuard {
    restored: bool,
}

impl TerminalGuard {
    /// Enter raw mode and enable bracketed paste. The cursor is shown so the
    /// renderer can place it in the editor.
    pub fn new() -> Result<Self, AppError> {
        enable_raw_mode()
            .map_err(|err| AppError::runtime(format!("cannot enable raw mode: {err}")))?;
        mark_active();

        if let Err(err) = execute!(stdout(), EnableBracketedPaste, Show) {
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

/// Restore raw mode, bracketed paste, and cursor visibility.
///
/// Errors are ignored: this is also the panic path, where there is nothing
/// useful left to do with an I/O error.
pub fn restore_terminal() {
    if !take_active() {
        return;
    }
    let _ = disable_raw_mode();
    let _ = execute!(stdout(), DisableBracketedPaste, Show);
}

fn mark_active() {
    RAW_MODE_ACTIVE.store(true, Ordering::SeqCst);
}

fn take_active() -> bool {
    RAW_MODE_ACTIVE.swap(false, Ordering::SeqCst)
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
}
