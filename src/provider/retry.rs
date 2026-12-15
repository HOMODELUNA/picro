//! Transient provider retry policy (spec sections 6.7 and 5.3).
//!
//! This module owns the pure delay/classification rules and the abortable
//! backoff wait. The agent loop decides when to call them; keeping the helpers
//! pure makes the exponential curve and `Retry-After` handling testable without
//! sleeping.

use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio_util::sync::CancellationToken;

use crate::config::settings::RetrySettings;
use crate::provider::StreamEvent;

/// Default upper bound when a caller has no explicit cap.
pub const DEFAULT_MAX_AGENT_RETRY_DELAY_MS: u64 = 60_000;

/// Whether an HTTP status is transient (spec section 6.7).
///
/// 408, 409, 429, and every 5xx are retryable. Authentication, not-found, and
/// validation statuses are deterministic failures and must not be retried.
pub fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 409 | 429) || (500..=599).contains(&status)
}

/// Whether a terminal provider error may be retried.
///
/// Network, transport, and stream failures set `retryable`; provider errors that
/// are invalid requests or aborts leave it false.
pub fn should_retry(event: &StreamEvent) -> bool {
    matches!(
        event,
        StreamEvent::Error {
            retryable: true,
            ..
        }
    )
}

/// Backoff before retry number `attempt` (1-based), capped by
/// `maxAgentDelayMs`.
///
/// The first retry waits `baseDelayMs`; every later retry doubles the previous
/// delay. Saturating arithmetic keeps extreme settings from overflowing.
pub fn retry_delay_ms(settings: &RetrySettings, attempt: usize) -> u64 {
    let mut delay = settings.base_delay_ms;
    for _ in 1..attempt.max(1) {
        delay = delay.saturating_mul(2);
    }
    delay.min(settings.max_agent_delay_ms)
}

/// Parse an HTTP `Retry-After` value at a known instant.
///
/// The header is either a non-negative integer number of seconds or an
/// HTTP-date. Dates in the past (and invalid values) mean "retry now"; callers
/// can then fall back to exponential backoff.
pub fn retry_after_delay_ms(value: &str, now: DateTime<Utc>) -> Option<u64> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }

    if let Ok(seconds) = value.parse::<f64>() {
        if seconds.is_finite() && seconds >= 0.0 {
            return Some((seconds * 1000.0).ceil() as u64);
        }
        return None;
    }

    let date = DateTime::parse_from_rfc2822(value)
        .or_else(|_| DateTime::parse_from_rfc3339(value))
        .ok()?;
    let delta = date.with_timezone(&Utc) - now;
    Some(delta.num_milliseconds().max(0) as u64)
}

/// Parse an HTTP `Retry-After` value relative to the current time.
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    retry_after_delay_ms(value, Utc::now()).map(Duration::from_millis)
}

/// Delay before retry `attempt`, preferring a provider `Retry-After` and always
/// capping at `maxAgentDelayMs`.
pub fn delay_for_attempt(
    settings: &RetrySettings,
    attempt: usize,
    retry_after: Option<Duration>,
) -> Duration {
    let requested = retry_after
        .map(|delay| delay.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or_else(|| retry_delay_ms(settings, attempt));
    Duration::from_millis(requested.min(settings.max_agent_delay_ms))
}

/// Wait for `delay`, returning `false` if the token is cancelled first.
///
/// A missing token means the wait is never cancelled (print and JSON modes).
pub async fn wait(delay: Duration, cancel: Option<&CancellationToken>) -> bool {
    let Some(token) = cancel else {
        tokio::time::sleep(delay).await;
        return true;
    };

    if token.is_cancelled() {
        return false;
    }
    if delay.is_zero() {
        return true;
    }

    tokio::select! {
        _ = token.cancelled() => false,
        _ = tokio::time::sleep(delay) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> RetrySettings {
        RetrySettings::default()
    }

    #[test]
    fn retryable_http_statuses_match_the_spec() {
        for status in [408, 409, 429, 500, 501, 502, 503, 504, 599] {
            assert!(is_retryable_status(status), "{status}");
        }
        for status in [400, 401, 403, 404, 405, 422] {
            assert!(!is_retryable_status(status), "{status}");
        }
    }

    #[test]
    fn only_events_marked_retryable_are_retried() {
        assert!(should_retry(&StreamEvent::Error {
            message: "network error".to_string(),
            retryable: true,
            retry_after: None,
        }));
        assert!(!should_retry(&StreamEvent::Error {
            message: "invalid request".to_string(),
            retryable: false,
            retry_after: None,
        }));
        assert!(!should_retry(&StreamEvent::Done {
            stop_reason: crate::provider::StopReason::Aborted,
            usage: crate::provider::Usage::default(),
            response_model: None,
        }));
    }

    #[test]
    fn backoff_starts_at_base_and_doubles_then_caps() {
        let mut settings = settings();
        settings.base_delay_ms = 2_000;
        settings.max_agent_delay_ms = 10_000;

        assert_eq!(retry_delay_ms(&settings, 1), 2_000);
        assert_eq!(retry_delay_ms(&settings, 2), 4_000);
        assert_eq!(retry_delay_ms(&settings, 3), 8_000);
        assert_eq!(retry_delay_ms(&settings, 4), 10_000);
        assert_eq!(retry_delay_ms(&settings, 100), 10_000);
    }

    #[test]
    fn backoff_saturates_instead_of_overflowing() {
        let mut settings = settings();
        settings.base_delay_ms = u64::MAX;
        settings.max_agent_delay_ms = u64::MAX;
        assert_eq!(retry_delay_ms(&settings, 1), u64::MAX);
        assert_eq!(retry_delay_ms(&settings, 10), u64::MAX);
    }

    #[test]
    fn retry_after_accepts_seconds() {
        let now = DateTime::parse_from_rfc3339("2025-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        assert_eq!(retry_after_delay_ms("7", now), Some(7_000));
        assert_eq!(retry_after_delay_ms("0", now), Some(0));
        assert_eq!(retry_after_delay_ms("1.5", now), Some(1_500));
        assert_eq!(retry_after_delay_ms("-1", now), None);
        assert_eq!(retry_after_delay_ms("soon", now), None);
    }

    #[test]
    fn retry_after_accepts_http_dates() {
        let now = DateTime::parse_from_rfc3339("2025-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);

        assert_eq!(
            retry_after_delay_ms("Wed, 01 Jan 2025 00:00:10 GMT", now),
            Some(10_000)
        );
        assert_eq!(
            retry_after_delay_ms("2025-01-01T00:00:05Z", now),
            Some(5_000)
        );
        assert_eq!(
            retry_after_delay_ms("Wed, 01 Jan 2025 00:00:00 GMT", now),
            Some(0)
        );
        // Past dates mean retry immediately rather than waiting forever.
        assert_eq!(
            retry_after_delay_ms("Tue, 31 Dec 2024 23:59:00 GMT", now),
            Some(0)
        );
    }

    #[test]
    fn retry_after_is_capped_by_max_agent_delay() {
        let mut settings = settings();
        settings.base_delay_ms = 1_000;
        settings.max_agent_delay_ms = 5_000;

        assert_eq!(
            delay_for_attempt(&settings, 1, Some(Duration::from_secs(30))),
            Duration::from_millis(5_000)
        );
        assert_eq!(
            delay_for_attempt(&settings, 1, None),
            Duration::from_millis(1_000)
        );
        assert_eq!(
            delay_for_attempt(&settings, 3, None),
            Duration::from_millis(4_000)
        );
        assert_eq!(
            delay_for_attempt(&settings, 4, None),
            Duration::from_millis(5_000)
        );
    }

    #[tokio::test]
    async fn waiting_stops_immediately_when_the_token_is_cancelled() {
        let token = CancellationToken::new();
        token.cancel();

        let started = std::time::Instant::now();
        let completed = wait(Duration::from_secs(30), Some(&token)).await;
        assert!(!completed);
        assert!(started.elapsed() < Duration::from_millis(200));
    }

    #[tokio::test]
    async fn cancellation_interrupts_an_in_flight_wait() {
        let token = CancellationToken::new();
        let canceller = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            canceller.cancel();
        });

        let started = std::time::Instant::now();
        let completed = tokio::time::timeout(
            Duration::from_secs(2),
            wait(Duration::from_secs(30), Some(&token)),
        )
        .await
        .expect("cancellation must abort the wait");
        assert!(!completed);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_missing_token_waits_for_the_full_delay() {
        let completed = wait(Duration::from_millis(5), None).await;
        assert!(completed);
    }
}
