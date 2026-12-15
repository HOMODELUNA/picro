//! Agent activity shown in the fullscreen editor's top border (spec 11.11.3).
//!
//! The activity is plain data so the renderer stays deterministic: the border
//! label is built from the current state plus a spinner frame that the event
//! loop advances on its redraw tick. Retry countdowns are stored as remaining
//! milliseconds and decremented by the same tick, so snapshots never depend on
//! the wall clock.
//!
//! Sources (no new event channel):
//!
//! - `Working`/`Compacting` mirror `Status::running`, which the turn,
//!   compaction, and `!` command paths already set.
//! - `Retrying` comes from the existing `Observer::retry_start`/`retry_end`
//!   callbacks.

/// Braille spinner frames, one per redraw tick.
pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Hint appended to every activity label (spec section 11.4).
pub const CANCEL_HINT: &str = "(Esc to cancel)";

/// What the agent is doing right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Idle,
    /// A model turn or `!` command is running.
    Working,
    /// A retry is waiting for its delay to expire.
    Retrying {
        attempt: usize,
        max_attempts: usize,
        remaining_ms: u64,
    },
    /// Context compaction is running.
    Compacting,
}

impl Activity {
    /// Advance a retry countdown by one redraw tick.
    pub fn tick(self, elapsed_ms: u64) -> Self {
        match self {
            Self::Retrying {
                attempt,
                max_attempts,
                remaining_ms,
            } => Self::Retrying {
                attempt,
                max_attempts,
                remaining_ms: remaining_ms.saturating_sub(elapsed_ms),
            },
            other => other,
        }
    }

    /// Whether anything is running, used to keep the status flag in sync.
    pub fn is_busy(self) -> bool {
        self != Self::Idle
    }

    /// Text embedded in the editor's top border, or `None` when idle.
    pub fn border_label(self, frame: usize) -> Option<String> {
        let spinner = SPINNER[frame % SPINNER.len()];
        match self {
            Self::Idle => None,
            Self::Working => Some(format!("{spinner} Working… {CANCEL_HINT}")),
            Self::Retrying {
                attempt,
                max_attempts,
                remaining_ms,
            } => Some(format!(
                "{spinner} Retrying ({attempt}/{max_attempts}) in {}s… {CANCEL_HINT}",
                remaining_ms.div_ceil(1000)
            )),
            Self::Compacting => Some(format!("{spinner} Compacting context… {CANCEL_HINT}")),
        }
    }

    /// `Retrying (1/3)` style summary, kept for tests and future status rows.
    pub fn retry_summary(self) -> Option<String> {
        match self {
            Self::Retrying {
                attempt,
                max_attempts,
                ..
            } => Some(format!("Retrying ({attempt}/{max_attempts})")),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_has_no_border_label() {
        assert_eq!(Activity::Idle.border_label(0), None);
        assert!(!Activity::Idle.is_busy());
    }

    #[test]
    fn working_and_compacting_embed_the_spinner_and_cancel_hint() {
        let working = Activity::Working.border_label(0).unwrap();
        assert!(working.starts_with(SPINNER[0]));
        assert!(working.contains("Working…"));
        assert!(working.contains(CANCEL_HINT));

        let compacting = Activity::Compacting.border_label(1).unwrap();
        assert!(compacting.starts_with(SPINNER[1]));
        assert!(compacting.contains("Compacting context…"));
        assert!(compacting.contains(CANCEL_HINT));
    }

    #[test]
    fn the_spinner_frame_wraps() {
        assert_eq!(
            Activity::Working.border_label(SPINNER.len()),
            Activity::Working.border_label(0)
        );
        assert!(
            Activity::Working
                .border_label(3)
                .unwrap()
                .starts_with(SPINNER[3])
        );
    }

    #[test]
    fn retry_countdown_rounds_up_to_whole_seconds() {
        let retrying = Activity::Retrying {
            attempt: 1,
            max_attempts: 3,
            remaining_ms: 4_000,
        };
        let label = retrying.border_label(0).unwrap();
        assert!(label.contains("Retrying (1/3) in 4s…"));
        assert!(label.contains(CANCEL_HINT));
        assert_eq!(retrying.retry_summary().as_deref(), Some("Retrying (1/3)"));

        let almost = Activity::Retrying {
            attempt: 2,
            max_attempts: 3,
            remaining_ms: 1,
        };
        assert!(almost.border_label(0).unwrap().contains("in 1s…"));

        let expired = Activity::Retrying {
            attempt: 2,
            max_attempts: 3,
            remaining_ms: 0,
        };
        assert!(expired.border_label(0).unwrap().contains("in 0s…"));
        assert_eq!(Activity::Working.retry_summary(), None);
    }

    #[test]
    fn ticks_only_decrement_a_retry_countdown() {
        let retrying = Activity::Retrying {
            attempt: 1,
            max_attempts: 2,
            remaining_ms: 100,
        };
        assert_eq!(
            retrying.tick(66),
            Activity::Retrying {
                attempt: 1,
                max_attempts: 2,
                remaining_ms: 34,
            }
        );
        assert_eq!(
            retrying.tick(1_000),
            Activity::Retrying {
                attempt: 1,
                max_attempts: 2,
                remaining_ms: 0,
            }
        );
        assert_eq!(Activity::Working.tick(66), Activity::Working);
        assert_eq!(Activity::Idle.tick(66), Activity::Idle);
        assert_eq!(Activity::Compacting.tick(66), Activity::Compacting);
        assert!(retrying.is_busy());
    }
}
