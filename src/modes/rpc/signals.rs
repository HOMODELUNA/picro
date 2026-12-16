//! Process signals for RPC mode (spec section 18.6).
//!
//! A client owns the process lifetime, so the rules differ from the UI:
//! `SIGINT` cancels whatever is running and keeps the host alive, while
//! `SIGTERM`/`SIGHUP` cancel and then end the process with the conventional
//! codes.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::modes::control::Interrupts;

/// Shared signal state.
pub struct Signals {
    /// The cancellation token of the operation that is running, if any.
    current: Arc<Mutex<Option<CancellationToken>>>,
    /// Set before the host is woken to shut down; carries the exit code.
    exit_code: Arc<AtomicI32>,
    /// Whether a terminating signal arrived.
    shutting_down: Arc<AtomicBool>,
    /// Wakes the idle loop so it can notice a terminating signal.
    notify: Arc<Notify>,
}

impl Signals {
    /// Install the handlers on the current runtime.
    ///
    /// Returns `None` when the platform cannot provide these signals, in which
    /// case the default process behaviour stays in place.
    pub fn install() -> Option<Arc<Self>> {
        let current = Arc::new(Mutex::new(None::<CancellationToken>));
        let exit_code = Arc::new(AtomicI32::new(0));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(Notify::new());

        let interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt());
        let terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
        let hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup());
        let (mut interrupt, mut terminate, mut hangup) = match (interrupt, terminate, hangup) {
            (Ok(interrupt), Ok(terminate), Ok(hangup)) => (interrupt, terminate, hangup),
            _ => return None,
        };

        let state = Self {
            current: current.clone(),
            exit_code: exit_code.clone(),
            shutting_down: shutting_down.clone(),
            notify: notify.clone(),
        };

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = interrupt.recv() => cancel_current(&current),
                    _ = terminate.recv() => {
                        cancel_current(&current);
                        exit_code.store(143, Ordering::SeqCst);
                        shutting_down.store(true, Ordering::SeqCst);
                        notify.notify_waiters();
                        return;
                    }
                    _ = hangup.recv() => {
                        cancel_current(&current);
                        exit_code.store(129, Ordering::SeqCst);
                        shutting_down.store(true, Ordering::SeqCst);
                        notify.notify_waiters();
                        return;
                    }
                }
            }
        });

        Some(Arc::new(state))
    }

    /// Register the token that a signal should cancel.
    pub fn watch(&self, token: &CancellationToken) {
        *self
            .current
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(token.clone());
    }

    /// Stop watching the current token.
    pub fn release(&self) {
        *self
            .current
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    /// Whether a terminating signal arrived.
    pub fn shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// The exit code a terminating signal asked for.
    pub fn exit_code(&self) -> i32 {
        self.exit_code.load(Ordering::SeqCst)
    }

    /// Resolve once a terminating signal arrives.
    pub async fn stopped(&self) {
        loop {
            if self.shutting_down() {
                return;
            }
            self.notify.notified().await;
            if self.shutting_down() {
                return;
            }
        }
    }
}

/// Let the transport-neutral control layer react to process signals.
impl Interrupts for Signals {
    fn shutdown_code(&self) -> Option<i32> {
        if self.shutting_down() {
            Some(self.exit_code())
        } else {
            None
        }
    }

    fn stopped(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move { Signals::stopped(self).await })
    }

    fn watch(&self, token: &CancellationToken) {
        Signals::watch(self, token);
    }

    fn release(&self) {
        Signals::release(self);
    }
}

fn cancel_current(current: &Arc<Mutex<Option<CancellationToken>>>) {
    if let Some(token) = current
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
    {
        token.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_a_token_makes_later_cancels_no_ops() {
        let current = Arc::new(Mutex::new(None));
        cancel_current(&current);
        let token = CancellationToken::new();
        *current.lock().unwrap() = Some(token.clone());
        cancel_current(&current);
        assert!(token.is_cancelled());
        *current.lock().unwrap() = None;
        cancel_current(&current);
    }
}
