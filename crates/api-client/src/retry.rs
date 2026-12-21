use std::time::Duration;

use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(10),
        }
    }
}

impl RetryPolicy {
    pub fn no_retry() -> Self {
        Self {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
        }
    }
}

/// Parse a numeric or HTTP-date `Retry-After` value.  Callers cap the result
/// at 600 seconds, matching the documented EasyEDA limit.
pub fn parse_retry_after(value: &str, now: DateTime<Utc>) -> Option<u64> {
    let trimmed = value.trim();
    if let Ok(seconds) = trimmed.parse::<u64>() {
        return Some(seconds.min(600));
    }
    DateTime::parse_from_rfc2822(trimmed).ok().map(|when| {
        let delta = when.with_timezone(&Utc) - now;
        delta.num_seconds().max(0).min(600) as u64
    })
}

/// Exponential backoff for an attempt index (zero-based), preferring the
/// server's Retry-After header when present.
pub fn delay_after(policy: &RetryPolicy, attempt: u32, retry_after_secs: Option<u64>) -> Duration {
    if let Some(seconds) = retry_after_secs {
        return Duration::from_secs(seconds.min(600));
    }
    let multiplier = 1_u32 << attempt.min(10);
    policy
        .base_delay
        .saturating_mul(multiplier)
        .min(policy.max_delay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numeric_and_date_retry_after() {
        let now = DateTime::parse_from_rfc3339("2026-12-18T14:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(parse_retry_after("120", now), Some(120));
        assert_eq!(parse_retry_after("9999", now), Some(600));
        assert_eq!(
            parse_retry_after("Sat, 19 Dec 2026 02:00:00 GMT", now),
            Some(600)
        );
        assert_eq!(
            parse_retry_after("Fri, 18 Dec 2026 13:59:00 GMT", now),
            Some(0)
        );
        assert_eq!(parse_retry_after("soon", now), None);
    }

    #[test]
    fn delay_prefers_header_and_is_bounded() {
        let policy = RetryPolicy::default();
        assert_eq!(delay_after(&policy, 0, None), Duration::from_millis(500));
        assert_eq!(delay_after(&policy, 2, None), Duration::from_millis(2000));
        assert_eq!(delay_after(&policy, 20, None), Duration::from_secs(10));
        assert_eq!(delay_after(&policy, 0, Some(600)), Duration::from_secs(600));
        assert_eq!(delay_after(&policy, 0, Some(900)), Duration::from_secs(600));
    }
}
