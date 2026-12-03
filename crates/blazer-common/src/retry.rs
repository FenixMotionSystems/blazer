//! Provider retry with Retry-After header support + exponential backoff.
//!
//! Used to wrap LLM provider calls so that transient errors (HTTP 429, 5xx,
//! connection drops, timeouts) are retried with proper backoff rather than
//! immediately propagated to the user.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;

/// Maximum delay we will ever wait between retries, regardless of what the
/// server's Retry-After header says or how high the exponential backoff has
/// climbed. Prevents 60-minute "please come back later" waits.
const ABSOLUTE_MAX_DELAY: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct RetryConfig {
    /// Total attempts including the first try. `max_attempts = 5` means
    /// 1 original + 4 retries.
    pub max_attempts: u32,
    pub initial_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 5,
            initial_delay: Duration::from_secs(1),
            max_delay: ABSOLUTE_MAX_DELAY,
        }
    }
}

/// Parse `Retry-After-Ms` (preferred, integer milliseconds) or `Retry-After`
/// (integer seconds OR HTTP date) headers into a `Duration`.
///
/// Returns `None` if no parseable header is present. Result is always capped
/// to 30s to avoid silly long sleeps from misconfigured servers.
pub fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    // Prefer the millisecond variant (used by Anthropic and others).
    if let Some(value) = headers.get("retry-after-ms") {
        if let Ok(s) = value.to_str() {
            if let Ok(ms) = s.trim().parse::<u64>() {
                return Some(cap_to_max(Duration::from_millis(ms)));
            }
        }
    }

    if let Some(value) = headers.get("retry-after") {
        if let Ok(s) = value.to_str() {
            let trimmed = s.trim();

            // First try integer seconds.
            if let Ok(secs) = trimmed.parse::<u64>() {
                return Some(cap_to_max(Duration::from_secs(secs)));
            }

            // Otherwise try HTTP date (RFC 7231).
            if let Ok(when) = httpdate_parse(trimmed) {
                if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
                    if when > now {
                        return Some(cap_to_max(when - now));
                    } else {
                        // Date is in the past — retry immediately.
                        return Some(Duration::from_millis(0));
                    }
                }
            }
        }
    }

    None
}

/// Parse a retry hint out of an error MESSAGE BODY.
///
/// Some providers put the wait in the prose and nowhere else, so the header
/// parser sees nothing. PrimaLabs (LiteLLM) sends `retry-after` *as well* —
/// measured: `retry-after: 47`, `55`, `34` on successive rate-limited
/// responses — so this is the second source, not the only one. A provider that
/// fills in neither leaves the caller on the exponential schedule.
///
/// Kept because it costs nothing to try both, and because the body hint is the
/// only one left when a proxy strips headers on the way through.
pub fn parse_retry_after_in_body(message: &str) -> Option<Duration> {
    let lower = message.to_ascii_lowercase();
    // Two ways of saying the same thing: "Retry in 12s" (what `retry_hint_prefix`
    // writes, and what most providers say) and "Try again in 20 seconds" (how
    // OpenAI words a `slow_down`, which Codex reads with its own regex,
    // `codex-api/src/sse/responses_error.rs:97-112`). Without the second, the
    // delay the provider named was replaced by Blazer's backoff.
    let mut search_from = 0usize;
    while let Some((rel, needle)) = ["retry in", "try again in"]
        .iter()
        .filter_map(|needle| {
            lower[search_from..]
                .find(needle)
                .map(|rel| (search_from + rel, *needle))
        })
        .min()
    {
        let start = rel + needle.len();
        search_from = start;
        let rest = lower[start..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            continue;
        }
        let Ok(secs) = digits.parse::<u64>() else {
            continue;
        };
        // Confirm the unit is a time unit so "retry in 2 turns" is ignored.
        let after_num = rest[digits.len()..].trim_start();
        let unit: String = after_num
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        let multiplier = match unit.as_str() {
            "s" | "sec" | "secs" | "second" | "seconds" => 1_000u64,
            "ms" | "msec" | "msecs" | "millisecond" | "milliseconds" => 1,
            "min" | "mins" | "minute" | "minutes" => 60_000,
            _ => continue,
        };
        return Some(cap_to_max(Duration::from_millis(
            secs.saturating_mul(multiplier),
        )));
    }
    None
}

fn cap_to_max(d: Duration) -> Duration {
    if d > ABSOLUTE_MAX_DELAY {
        ABSOLUTE_MAX_DELAY
    } else {
        d
    }
}

/// Lightweight RFC 7231 IMF-fixdate parser, returning seconds-since-epoch.
/// Only supports the canonical form `Sun, 06 Nov 1994 08:49:37 GMT`.
/// Returns `Err(())` for anything we cannot parse.
fn httpdate_parse(s: &str) -> Result<Duration, ()> {
    // Expected format: "Day, DD Mon YYYY HH:MM:SS GMT"
    // e.g. "Sun, 06 Nov 1994 08:49:37 GMT"
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() != 6 {
        return Err(());
    }
    let day: u32 = parts[1].parse().map_err(|_| ())?;
    let month = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return Err(()),
    };
    let year: i32 = parts[3].parse().map_err(|_| ())?;
    let time_parts: Vec<&str> = parts[4].split(':').collect();
    if time_parts.len() != 3 {
        return Err(());
    }
    let hour: u32 = time_parts[0].parse().map_err(|_| ())?;
    let min: u32 = time_parts[1].parse().map_err(|_| ())?;
    let sec: u32 = time_parts[2].parse().map_err(|_| ())?;

    // Convert to seconds since epoch using a basic civil-time formula.
    let secs = civil_to_epoch(year, month, day, hour, min, sec);
    Ok(Duration::from_secs(secs))
}

/// Howard Hinnant's civil-from-days algorithm; returns Unix epoch seconds.
fn civil_to_epoch(y: i32, m: u32, d: u32, hh: u32, mm: u32, ss: u32) -> u64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as i64 * 146097 + doe as i64 - 719468;
    (days * 86400 + hh as i64 * 3600 + mm as i64 * 60 + ss as i64).max(0) as u64
}

/// Exponential backoff for a given attempt (0-indexed) with ±10% jitter.
///
/// Computed deterministically-but-noisily from system clock nanoseconds, so we
/// don't need a `rand` crate dependency.
pub fn backoff_delay(attempt: u32, config: &RetryConfig) -> Duration {
    let base_ms = config.initial_delay.as_millis() as u64;
    // 2^attempt, saturating; avoid overflow on absurd attempt counts.
    let multiplier: u64 = 1u64.checked_shl(attempt).unwrap_or(u64::MAX);
    let raw_ms = base_ms.saturating_mul(multiplier);
    let cap_ms = config.max_delay.as_millis() as u64;
    let capped_ms = raw_ms.min(cap_ms);

    // ±10% jitter from system-clock nanos. Range: [0.90, 1.10).
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    // Map nanos (0..1_000_000_000) into [-100..+100) basis points of jitter.
    let jitter_bp: i64 = ((nanos % 200) as i64) - 100; // -100..+99
    let jittered_ms = ((capped_ms as i64) * (1000 + jitter_bp) / 1000).max(0) as u64;

    // Re-cap after jitter so we never exceed max_delay.
    let final_ms = jittered_ms.min(cap_ms);
    Duration::from_millis(final_ms)
}

/// Whether a `reqwest::Error` represents a transient connection-layer failure
/// (no HTTP response yet) that should be retried.
pub fn is_transient_connection_error(err: &reqwest::Error) -> bool {
    err.is_connect() || err.is_timeout() || err.is_request()
}

/// Until when each provider asked this process to stop sending requests.
///
/// A rate limit is per account or per IP, not per agent. When one swarm member
/// is told "retry in 23 s", its siblings on the same provider are under the
/// same limit: firing anyway spends their own retries on certain 429s and
/// keeps the window full (2026-10-06: two members on PrimaLabs, both killed).
/// So the wait the provider names is shared by every caller in the process.
static HOLD_OFF: std::sync::Mutex<Option<std::collections::HashMap<String, std::time::Instant>>> =
    std::sync::Mutex::new(None);

/// Record that `provider` asked for no requests during `wait`. A shorter wait
/// never shortens one already recorded.
pub fn hold_off(provider: &str, wait: Duration) {
    if provider.is_empty() || wait.is_zero() {
        return;
    }
    let until = std::time::Instant::now() + wait;
    let mut map = HOLD_OFF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let map = map.get_or_insert_with(Default::default);
    let slot = map.entry(provider.to_string()).or_insert(until);
    if until > *slot {
        *slot = until;
    }
}

/// How much longer `provider` asked to be left alone, if it still does.
pub fn held_off_for(provider: &str) -> Option<Duration> {
    let map = HOLD_OFF
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let until = *map.as_ref()?.get(provider)?;
    until
        .checked_duration_since(std::time::Instant::now())
        .filter(|left| !left.is_zero())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hold_off_is_shared_and_only_for_that_provider() {
        let provider = format!("test-provider-{}", std::process::id());
        assert!(held_off_for(&provider).is_none());
        hold_off(&provider, Duration::from_secs(30));
        let left = held_off_for(&provider).expect("everyone now sees the wait");
        assert!(left > Duration::from_secs(25) && left <= Duration::from_secs(30));
        hold_off(&provider, Duration::from_secs(1));
        assert!(
            held_off_for(&provider).unwrap() > Duration::from_secs(25),
            "a shorter wait never cuts a longer one short"
        );
        assert!(held_off_for("some-other-provider").is_none());
    }
    use reqwest::header::{HeaderMap, HeaderValue};

    fn hm(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                reqwest::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    #[test]
    fn parse_retry_after_ms_header() {
        let h = hm(&[("retry-after-ms", "500")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_millis(500)));
    }

    #[test]
    fn parse_retry_after_seconds() {
        let h = hm(&[("retry-after", "2")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(2)));
    }

    #[test]
    fn parse_retry_after_caps_at_30s() {
        let h = hm(&[("retry-after", "1000")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(30)));
    }

    #[test]
    fn parse_retry_after_ms_caps_at_30s() {
        let h = hm(&[("retry-after-ms", "120000")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(30)));
    }

    #[test]
    fn parse_retry_after_ms_preferred_over_seconds() {
        let h = hm(&[("retry-after-ms", "250"), ("retry-after", "60")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_millis(250)));
    }

    #[test]
    fn parse_retry_after_returns_none_when_missing() {
        let h = HeaderMap::new();
        assert_eq!(parse_retry_after(&h), None);
    }

    #[test]
    fn parse_retry_after_returns_none_when_unparseable() {
        let h = hm(&[("retry-after", "soon-ish")]);
        assert_eq!(parse_retry_after(&h), None);
    }

    #[test]
    fn parse_retry_after_http_date_past_returns_zero() {
        let h = hm(&[("retry-after", "Sun, 06 Nov 1994 08:49:37 GMT")]);
        assert_eq!(parse_retry_after(&h), Some(Duration::from_millis(0)));
    }

    #[test]
    fn backoff_delay_grows_exponentially() {
        let cfg = RetryConfig {
            max_attempts: 5,
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(300), // high cap so growth is visible
        };
        // Average out jitter by sampling each attempt several times.
        let mut prev_avg: u128 = 0;
        for attempt in 0..4 {
            let mut total: u128 = 0;
            for _ in 0..20 {
                total += backoff_delay(attempt, &cfg).as_millis();
            }
            let avg = total / 20;
            assert!(
                avg >= prev_avg,
                "attempt {attempt}: avg {avg}ms should be >= prev {prev_avg}ms"
            );
            prev_avg = avg;
        }
    }

    #[test]
    fn backoff_delay_caps_at_max() {
        let cfg = RetryConfig {
            max_attempts: 10,
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(30),
        };
        // attempt=20 would be 2^20 seconds raw; must clamp to max_delay
        // (post-jitter may shave a tiny bit, but it cannot exceed it).
        for _ in 0..50 {
            let d = backoff_delay(20, &cfg);
            assert!(
                d <= cfg.max_delay,
                "delay {:?} exceeded cap {:?}",
                d,
                cfg.max_delay
            );
        }
    }

    #[test]
    fn backoff_delay_has_jitter() {
        let cfg = RetryConfig::default();
        // Sample 30 times; at least two values should differ (jitter present).
        let mut samples = Vec::new();
        for _ in 0..30 {
            samples.push(backoff_delay(2, &cfg).as_millis());
            // Sleep a tiny bit so system-clock nanos differ between samples.
            std::thread::sleep(Duration::from_millis(1));
        }
        let unique: std::collections::HashSet<_> = samples.iter().collect();
        assert!(
            unique.len() > 1,
            "expected jitter to produce varying delays"
        );
    }
}

#[test]
fn body_retry_hint_seconds() {
    assert_eq!(
        parse_retry_after_in_body("Rate limited. Retry in 23s"),
        Some(Duration::from_secs(23))
    );
}

#[test]
fn body_retry_hint_minutes_and_ms() {
    // 2 minutes exceeds the 30s absolute cap, so it is clamped.
    assert_eq!(
        parse_retry_after_in_body("Too many requests, retry in 2 minutes"),
        Some(ABSOLUTE_MAX_DELAY)
    );
    assert_eq!(
        parse_retry_after_in_body("retry in 500 ms"),
        Some(Duration::from_millis(500))
    );
}

/// OpenAI's `slow_down` is worded as "Try again in 20 seconds", not as "retry
/// in". Codex reads that second phrasing too
/// (`codex-api/src/sse/responses_error.rs:97-112`); without it the delay the
/// provider named is thrown away and replaced by Blazer's own backoff.
#[test]
fn body_retry_hint_reads_the_slow_down_wording() {
    assert_eq!(
        parse_retry_after_in_body("Slow down. Try again in 20 seconds (slow_down)"),
        Some(Duration::from_secs(20))
    );
    assert_eq!(
        parse_retry_after_in_body("try again in 1.5 s"),
        None,
        "a fraction has no integer to read; the backoff covers it"
    );
    assert_eq!(
        parse_retry_after_in_body("Try again in 500 ms"),
        Some(Duration::from_millis(500))
    );
}

#[test]
fn body_retry_hint_ignores_non_time_units() {
    assert_eq!(parse_retry_after_in_body("retry in 2 turns"), None);
    assert_eq!(parse_retry_after_in_body("no hint here"), None);
}

#[test]
fn body_retry_hint_caps_at_max() {
    assert_eq!(
        parse_retry_after_in_body("retry in 1000s"),
        Some(ABSOLUTE_MAX_DELAY)
    );
}

/// The header hint leads the message, so this is the one the loop reads —
/// even when the body also carries a hint, and even when the body's own
/// wording comes first in the provider's own text.
#[cfg(test)]
mod retry_after_header_tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(
                reqwest::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        h
    }

    /// The header hint leads the message, so it is the one the loop reads —
    /// even when the body also carries one. It still goes through the same
    /// 30s cap as every other wait, so a provider asking for a minute yields
    /// "Retry in 30s." rather than an hour-long stall. The loop's own backoff
    /// (3s, 5s, 9s, 17s, 30s) carries it past the real window within the five
    /// attempts it allows.
    #[test]
    fn header_hint_leads_the_message_and_is_capped() {
        let message = format!(
            "{}{}",
            crate::llm::retry_hint_prefix(&headers(&[("retry-after", "47")])),
            "HTTP 429 (rate limit / quota): per-user rate limit exceeded (requests). Retry in 16s."
        );
        assert!(
            message.starts_with("Retry in 30s. "),
            "the header hint must lead: {message}"
        );
        assert_eq!(
            parse_retry_after_in_body(&message),
            Some(ABSOLUTE_MAX_DELAY),
            "and it is the hint the loop reads"
        );
    }

    /// A header inside the cap passes through untouched, and the number the
    /// provider chose is the one we wait.
    #[test]
    fn a_header_under_the_cap_survives_verbatim() {
        let message = format!(
            "{}HTTP 429 (rate limit / quota): per-user rate limit exceeded (requests).",
            crate::llm::retry_hint_prefix(&headers(&[("retry-after", "12")]))
        );
        assert_eq!(
            parse_retry_after_in_body(&message),
            Some(Duration::from_secs(12))
        );
    }

    /// No header at all: the body hint is still there and still read. This is
    /// the fallback that keeps working when a proxy strips headers.
    #[test]
    fn the_body_hint_still_works_without_a_header() {
        let message =
            "HTTP 429 (rate limit / quota): per-user rate limit exceeded (requests). Retry in 16s.";
        assert_eq!(
            parse_retry_after_in_body(message),
            Some(Duration::from_secs(16))
        );
    }

    #[test]
    fn no_header_leaves_the_message_alone() {
        assert_eq!(
            crate::llm::retry_hint_prefix(&headers(&[("content-type", "application/json")])),
            ""
        );
    }

    #[test]
    fn zero_wait_reads_as_no_hint() {
        assert_eq!(
            crate::llm::retry_hint_prefix(&headers(&[("retry-after", "0")])),
            ""
        );
    }

    /// A millisecond hint under a second must still read as a wait, not as
    /// silence: `0s` would be indistinguishable from "no hint given".
    #[test]
    fn sub_second_hint_is_rounded_up_to_one_second() {
        assert_eq!(
            crate::llm::retry_hint_prefix(&headers(&[("retry-after-ms", "250")])),
            "Retry in 1s. "
        );
    }

    #[test]
    fn a_capped_header_still_reads_as_one_wait() {
        assert_eq!(
            crate::llm::retry_hint_prefix(&headers(&[("retry-after", "7200")])),
            format!("Retry in {}s. ", ABSOLUTE_MAX_DELAY.as_secs())
        );
    }
}
