//! Retry/backoff policy and cancellation-aware sleep shared by manifest fetch
//! and image download.

use std::time::{Duration, Instant};

use crate::cancel::CancelToken;

/// Bounded exponential backoff for transient network failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum consecutive failed attempts without new progress. Must be at
    /// least 1; values of 0 are treated as 1.
    pub max_attempts: u32,
    /// Delay before the first retry; doubled for each further failure.
    pub initial_backoff: Duration,
    /// Upper bound on the delay between retries.
    pub max_backoff: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            initial_backoff: Duration::from_millis(200),
            max_backoff: Duration::from_secs(5),
        }
    }
}

impl RetryPolicy {
    pub(crate) fn max_attempts(&self) -> u32 {
        self.max_attempts.max(1)
    }

    pub(crate) fn backoff_for(&self, failure: u32) -> Duration {
        let shift = failure.saturating_sub(1).min(20);
        let multiplier = 1u32.checked_shl(shift).unwrap_or(u32::MAX);
        self.initial_backoff
            .saturating_mul(multiplier)
            .min(self.max_backoff)
    }
}

/// HTTP statuses that are worth retrying.
pub(crate) fn is_transient_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429) || (500..=599).contains(&status)
}

/// Sleep for `delay`, waking periodically to honour cancellation. Returns
/// `false` when cancelled during the sleep.
pub(crate) fn sleep_cancellable(delay: Duration, cancel: &CancelToken) -> bool {
    if delay.is_zero() {
        return !cancel.is_cancelled();
    }
    let deadline = Instant::now() + delay;
    loop {
        if cancel.is_cancelled() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}
