//! Subscription windows: the half of "what did this cost" that money cannot
//! express.
//!
//! A turn spends **one of two things, never both**. On a metered API it spends
//! money, and [`crate::cost`] already answers that completely — prices,
//! free/paid marking, per-turn and per-session estimates, and the honesty about
//! cache splits that makes those numbers safe to show. Nothing here duplicates
//! it.
//!
//! On a subscription it spends a **share of a window**, and there is no amount
//! of token arithmetic that produces that figure. Multiplying tokens by a rate
//! on a flat plan invents a number; a percentage does not exist on an API
//! billed by the token. Two instruments, two currencies.
//!
//! What makes windows worth a module: some providers simply hand them to us.
//! The ChatGPT subscription reports itself in headers on every response — no
//! polling, no extra request, the numbers arrive on the turn the user just
//! spent.
//!
//! Lives in `blazer-common` because three surfaces want it: the TUI, the web
//! and, later, FenixPad. Same reasoning as `cost.rs`'s own header comment.

use serde::{Deserialize, Serialize};

/// One rate-limited window a subscription measures itself in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageWindow {
    /// Short label for the status bar: `"5h"`, `"sem"`.
    pub label: String,
    /// Percentage **consumed**, 0..=100.
    ///
    /// Consumed, not remaining — and this is the trap worth writing down.
    /// Codex's own UI shows "5h 99%" meaning ninety-nine percent *left*, while
    /// the header it reads that from, `x-codex-primary-used-percent`, said `1`.
    /// Pick one convention and convert at the edge; mixing them silently
    /// inverts the single number the user acts on.
    pub used_percent: f32,
    /// Length of the window. 300 = five hours, 10080 = a week.
    pub window_minutes: u32,
    /// Unix seconds at which it refills, when the provider says.
    pub resets_at_unix: Option<i64>,
}

impl UsageWindow {
    /// What is LEFT, which is what gets shown.
    ///
    /// Stored as consumed because that is what the wire says, shown as
    /// remaining because that is what Codex shows and what a person actually
    /// wants to know. The conversion happens here, once, so no renderer has to
    /// remember which way round its number is.
    pub fn remaining_percent(&self) -> f32 {
        (100.0 - self.used_percent).clamp(0.0, 100.0)
    }

    /// Seconds until the refill, or `None` when unknown or already past.
    ///
    /// `None` rather than a negative: a countdown that has gone by is not
    /// information, and rendering "-3 min" is worse than rendering nothing.
    pub fn resets_in_secs(&self, now_unix: i64) -> Option<i64> {
        self.resets_at_unix
            .map(|at| at - now_unix)
            .filter(|left| *left > 0)
    }
}

/// Every window the active provider reports.
///
/// Deliberately NOT an enum alongside a money variant. The two can coexist —
/// a subscription with overage credits spends both — and more importantly
/// `cost.rs` already owns money and has thought harder about it than a second
/// variant here would. A caller shows whichever it has; `Vec::is_empty` is the
/// "this provider says nothing" case, which is the honest state for a local
/// llama.cpp and for OpenCode Zen's free tier alike.
pub type UsageWindows = Vec<UsageWindow>;

/// The window closest to its limit.
///
/// What the bar colours and what a warning names: the binding constraint is
/// whichever is fullest, regardless of which is shorter. A weekly at 72 % bites
/// before a five-hour at 1 %, and saying "5h 1 %" alone would be true and
/// useless.
pub fn most_pressured(windows: &[UsageWindow]) -> Option<&UsageWindow> {
    windows.iter().max_by(|a, b| {
        a.used_percent
            .partial_cmp(&b.used_percent)
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

/// When a longer window earns a place in the status bar beside the short one.
///
/// Claude Code shows only the most pressured window, and only past 80 %. That
/// saves space at the cost of the surprise on the day it matters. The rule here
/// splits the difference: **the short window is always
/// visible** — no surprises — and the longer ones join it once they are
/// genuinely close.
///
/// 80 % because a weekly allowance is worth roughly three to five of the
/// five-hour ones, so crossing it means the week, not the afternoon, is what
/// will stop you.
pub const LONG_WINDOW_VISIBLE_PERCENT: f32 = 80.0;

/// Which windows the status bar should draw, in order.
///
/// The shortest window always, plus any longer one that has crossed
/// [`LONG_WINDOW_VISIBLE_PERCENT`]. Shortest-first so the bar reads the same
/// way every time and the eye is not re-learning the order per provider.
pub fn windows_for_status_bar(windows: &[UsageWindow]) -> Vec<&UsageWindow> {
    let mut ordered: Vec<&UsageWindow> = windows.iter().collect();
    ordered.sort_by_key(|window| window.window_minutes);

    let mut shown = Vec::new();
    for (index, window) in ordered.iter().enumerate() {
        if index == 0 || window.used_percent >= LONG_WINDOW_VISIBLE_PERCENT {
            shown.push(*window);
        }
    }
    shown
}

/// Providers that bill a plan rather than a meter, by the id the catalogue
/// gives them.
///
/// On one of these a price is fiction — the turn costs nothing extra — so the
/// status bar shows the plan's own windows instead of money, and the word when
/// the provider announces none (decided 03-12). `chatgpt` is the subscription
/// this code talks to (the Responses API of a ChatGPT account); an API key
/// under the same name is a different thing and is priced as one.
pub fn is_subscription_provider(provider_id: &str) -> bool {
    matches!(provider_id.trim().to_ascii_lowercase().as_str(), "chatgpt")
}

/// Above this a window is worth flagging.
pub const WARN_PERCENT: f32 = 75.0;
/// Above this it is nearly spent.
pub const CRITICAL_PERCENT: f32 = 90.0;

/// How alarming a window is, for the renderer to colour by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsagePressure {
    Calm,
    Warn,
    Critical,
}

pub fn pressure_of(used_percent: f32) -> UsagePressure {
    if used_percent >= CRITICAL_PERCENT {
        UsagePressure::Critical
    } else if used_percent >= WARN_PERCENT {
        UsagePressure::Warn
    } else {
        UsagePressure::Calm
    }
}

// ── Reading it off a response ────────────────────────────────────────────────

/// Windows from the ChatGPT subscription's response headers.
///
/// Empty when the provider sent none, which is most of them: measured
/// 2026-09-11, OpenCode Zen's free tier sends no usage headers at all. Empty is
/// "says nothing", never "has a full allowance".
///
/// Header family measured the same day against a `plus` account.
pub fn windows_from_codex_headers(headers: &reqwest::header::HeaderMap) -> UsageWindows {
    let read = |name: &str| -> Option<&str> { headers.get(name)?.to_str().ok().map(str::trim) };
    let read_f32 = |name: &str| read(name).and_then(|value| value.parse::<f32>().ok());
    let read_u32 = |name: &str| read(name).and_then(|value| value.parse::<u32>().ok());
    let read_i64 = |name: &str| read(name).and_then(|value| value.parse::<i64>().ok());

    let mut windows = Vec::new();
    for (used_key, minutes_key, reset_key) in [
        (
            "x-codex-primary-used-percent",
            "x-codex-primary-window-minutes",
            "x-codex-primary-reset-at",
        ),
        (
            "x-codex-secondary-used-percent",
            "x-codex-secondary-window-minutes",
            "x-codex-secondary-reset-at",
        ),
    ] {
        let Some(used) = read_f32(used_key) else {
            continue;
        };
        let minutes = read_u32(minutes_key);
        windows.push(UsageWindow {
            label: label_for_window(minutes),
            // Clamped: a bar drawn from >100 overflows its track, and a
            // negative one panics on an unsigned width.
            used_percent: used.clamp(0.0, 100.0),
            window_minutes: minutes.unwrap_or(0),
            resets_at_unix: read_i64(reset_key),
        });
    }
    windows
}

/// A short name for a window from its length.
///
/// Derived rather than hardcoded to "5h" and "sem": the provider decides how
/// long its windows are, and a label contradicting `window_minutes` is worse
/// than a generic one.
fn label_for_window(minutes: Option<u32>) -> String {
    match minutes {
        Some(0) | None => "uso".to_string(),
        Some(10080) => "sem".to_string(),
        Some(m) if m % 1440 == 0 => format!("{}d", m / 1440),
        Some(m) if m % 60 == 0 => format!("{}h", m / 60),
        Some(m) => format!("{m}min"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    /// Verbatim from a live `plus` account, 2026-09-11.
    fn live_headers() -> HeaderMap {
        headers(&[
            ("x-codex-primary-used-percent", "1"),
            ("x-codex-primary-window-minutes", "300"),
            ("x-codex-primary-reset-at", "1789179926"),
            ("x-codex-secondary-used-percent", "72"),
            ("x-codex-secondary-window-minutes", "10080"),
            ("x-codex-secondary-reset-at", "1789483583"),
        ])
    }

    // Decision of 03-12: with a subscription the bar shows the plan's use, not
    // a price. The list is small and explicit on purpose.
    #[test]
    fn the_subscription_providers_are_named_one_by_one() {
        assert!(is_subscription_provider("chatgpt"));
        assert!(is_subscription_provider(" ChatGPT "));
        assert!(!is_subscription_provider("openai"));
        assert!(!is_subscription_provider("mistral"));
        assert!(!is_subscription_provider(""));
    }

    #[test]
    fn the_real_header_family_parses_into_two_windows() {
        let windows = windows_from_codex_headers(&live_headers());

        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].label, "5h");
        assert_eq!(windows[0].used_percent, 1.0);
        assert_eq!(windows[0].window_minutes, 300);
        assert_eq!(windows[1].label, "sem");
        assert_eq!(windows[1].used_percent, 72.0);
    }

    #[test]
    fn used_is_stored_not_remaining() {
        // The trap: Codex's own UI showed "5h 99%" for the very account whose
        // header said `1`. Ninety-nine percent LEFT. Storing the wrong
        // convention inverts the one number a user acts on.
        let windows = windows_from_codex_headers(&live_headers());

        assert_eq!(
            windows[0].used_percent, 1.0,
            "one percent spent, not one percent left"
        );
    }

    #[test]
    fn a_provider_that_says_nothing_yields_nothing() {
        // OpenCode Zen's free tier sends no usage headers at all (measured).
        // Empty is "says nothing" — zero would claim a full allowance.
        assert!(
            windows_from_codex_headers(&headers(&[("content-type", "application/json")]))
                .is_empty()
        );
    }

    #[test]
    fn only_the_primary_window_still_reports() {
        let windows =
            windows_from_codex_headers(&headers(&[("x-codex-primary-used-percent", "40")]));

        assert_eq!(windows.len(), 1);
        assert_eq!(
            windows[0].label, "uso",
            "no minutes declared, so no label claiming a length"
        );
    }

    #[test]
    fn an_unparseable_percentage_is_skipped_not_guessed() {
        let windows = windows_from_codex_headers(&headers(&[
            ("x-codex-primary-used-percent", "casi-todo"),
            ("x-codex-secondary-used-percent", "72"),
            ("x-codex-secondary-window-minutes", "10080"),
        ]));

        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].label, "sem");
    }

    #[test]
    fn an_out_of_range_percentage_is_clamped() {
        let windows = windows_from_codex_headers(&headers(&[
            ("x-codex-primary-used-percent", "140"),
            ("x-codex-primary-window-minutes", "300"),
        ]));

        assert_eq!(windows[0].used_percent, 100.0);
    }

    #[test]
    fn window_labels_come_from_their_length() {
        assert_eq!(label_for_window(Some(300)), "5h");
        assert_eq!(label_for_window(Some(10080)), "sem");
        assert_eq!(label_for_window(Some(1440)), "1d");
        assert_eq!(label_for_window(Some(45)), "45min");
        assert_eq!(
            label_for_window(None),
            "uso",
            "a label contradicting the minutes is worse than a generic one"
        );
    }

    #[test]
    fn the_binding_window_is_the_fullest_not_the_shortest() {
        // A weekly at 72% bites before a five-hour at 1%. Naming the shorter
        // one would be true and useless.
        let windows = windows_from_codex_headers(&live_headers());

        assert_eq!(most_pressured(&windows).unwrap().label, "sem");
    }

    #[test]
    fn nothing_reported_has_no_pressured_window() {
        assert!(most_pressured(&[]).is_none());
    }

    #[test]
    fn remaining_is_what_gets_shown() {
        // Codex renders "5h 99%" from a header that said `1`. Stored as spent,
        // shown as left, converted in exactly one place.
        let windows = windows_from_codex_headers(&live_headers());

        assert_eq!(windows[0].remaining_percent(), 99.0);
        assert_eq!(windows[1].remaining_percent(), 28.0);
    }

    #[test]
    fn the_short_window_shows_even_when_the_long_one_is_quiet() {
        // The no-surprises half of the rule: you always see the afternoon.
        let windows = windows_from_codex_headers(&live_headers());

        let shown = windows_for_status_bar(&windows);

        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].label, "5h", "72% weekly is not close enough yet");
    }

    #[test]
    fn a_long_window_joins_once_it_is_nearly_spent() {
        let windows = windows_from_codex_headers(&headers(&[
            ("x-codex-primary-used-percent", "5"),
            ("x-codex-primary-window-minutes", "300"),
            ("x-codex-secondary-used-percent", "83"),
            ("x-codex-secondary-window-minutes", "10080"),
        ]));

        let shown = windows_for_status_bar(&windows);

        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].label, "5h", "shortest first, always");
        assert_eq!(shown[1].label, "sem");
    }

    #[test]
    fn the_bar_orders_by_window_length_not_by_arrival() {
        // Same order every time, whatever order the provider listed them in.
        let windows = vec![
            UsageWindow {
                label: "sem".into(),
                used_percent: 95.0,
                window_minutes: 10080,
                resets_at_unix: None,
            },
            UsageWindow {
                label: "5h".into(),
                used_percent: 2.0,
                window_minutes: 300,
                resets_at_unix: None,
            },
        ];

        let shown = windows_for_status_bar(&windows);

        assert_eq!(shown[0].label, "5h");
        assert_eq!(shown[1].label, "sem");
    }

    #[test]
    fn a_provider_with_one_window_shows_it_whatever_its_level() {
        let windows = windows_from_codex_headers(&headers(&[
            ("x-codex-primary-used-percent", "3"),
            ("x-codex-primary-window-minutes", "300"),
        ]));

        assert_eq!(windows_for_status_bar(&windows).len(), 1);
    }

    #[test]
    fn nothing_reported_draws_nothing() {
        assert!(windows_for_status_bar(&[]).is_empty());
    }

    #[test]
    fn pressure_thresholds() {
        assert_eq!(pressure_of(0.0), UsagePressure::Calm);
        assert_eq!(pressure_of(74.9), UsagePressure::Calm);
        assert_eq!(pressure_of(75.0), UsagePressure::Warn);
        assert_eq!(pressure_of(89.9), UsagePressure::Warn);
        assert_eq!(pressure_of(90.0), UsagePressure::Critical);
        assert_eq!(pressure_of(100.0), UsagePressure::Critical);
    }

    #[test]
    fn a_reset_already_past_reads_as_unknown_rather_than_negative() {
        let window = UsageWindow {
            label: "5h".into(),
            used_percent: 10.0,
            window_minutes: 300,
            resets_at_unix: Some(1_000),
        };

        assert_eq!(window.resets_in_secs(500), Some(500));
        assert_eq!(
            window.resets_in_secs(2_000),
            None,
            "a countdown gone by is not information"
        );
    }

    #[test]
    fn a_window_without_a_reset_time_says_so() {
        let window = UsageWindow {
            label: "5h".into(),
            used_percent: 10.0,
            window_minutes: 300,
            resets_at_unix: None,
        };

        assert!(window.resets_in_secs(500).is_none());
    }
}
