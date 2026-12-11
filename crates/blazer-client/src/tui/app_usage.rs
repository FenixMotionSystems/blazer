//! `/usage` — what this turn is spending, in whichever currency applies.
//!
//! A turn spends **one of two things, never both**: a share of a subscription
//! window, or money. The report shows whichever the active provider can
//! actually account for, and says plainly when it can account for neither —
//! which is the ordinary case for a local model and for most providers.

use super::*;
use blazer_common::usage::{pressure_of, UsagePressure, UsageWindow};

impl App {
    /// The subscription windows that belong to the pair on screen.
    ///
    /// A window is a share of an account, and an account is one provider's.
    /// Painted beside another provider's price it reads as that provider's own
    /// allowance (03-12: `5h 100%` carried over from a ChatGPT session). Windows
    /// that came with no provider named are shown as before — nothing claims
    /// them, and hiding them would lose the only figure a subscription has.
    pub(super) fn usage_windows_of_this_pair(&self) -> &[UsageWindow] {
        match self.usage_windows_provider.as_deref() {
            None => &self.usage_windows,
            Some(announced) => {
                let (_, provider) = self.active_turn_model_pair();
                if provider.as_deref() == Some(announced) {
                    &self.usage_windows
                } else {
                    &[]
                }
            }
        }
    }

    /// The body of `/usage`.
    pub(super) fn usage_report(&self) -> String {
        // Snapshot-backed: `/usage` must name THIS process's provider/model,
        // not whatever a sibling TUI last wrote to `client.toml`.
        let provider = self
            .current_client_direct_provider_id_snapshot()
            .unwrap_or_else(|| self.resolved_connection_mode_snapshot());
        let model = self
            .connection_snapshot
            .model_name
            .clone()
            .or_else(|| self.connection_snapshot.model.clone())
            .map(|model| model.trim().to_string())
            .filter(|model| !model.is_empty())
            .unwrap_or_else(|| "—".to_string());

        let mut out = i18n::t(
            &self.lang,
            "usage-title",
            &[("provider", &provider), ("model", &model)],
        )
        .to_string();
        out.push('\n');

        let announced = self.usage_windows_of_this_pair();
        if announced.is_empty() {
            out.push('\n');
            out.push_str(&tr!(self, "usage-no-windows"));
            out.push('\n');
        } else {
            let now = chrono::Utc::now().timestamp();
            let mut windows: Vec<&UsageWindow> = announced.iter().collect();
            windows.sort_by_key(|window| window.window_minutes);
            for window in windows {
                out.push('\n');
                out.push_str(&format_window(window, now, &self.lang));
            }
            out.push('\n');
        }

        match self.ledger_spend_section() {
            Some(section) => out.push_str(&section),
            None => out.push_str(&self.spend_section(&provider, &model)),
        }
        out.push_str(&format!(
            "\n{:<13}{}\n",
            tr!(self, "usage-context"),
            self.context_usage_text()
        ));
        out
    }

    /// What this conversation has cost, and what everything has cost today,
    /// this week and this month: the ledger's numbers, the same ones `/cost`
    /// and the header show. `None` when the ledger is off (server mode without
    /// one), and the token-based estimate below takes over.
    fn ledger_spend_section(&self) -> Option<String> {
        let active = blazer_common::ledger::active()?;
        let today = chrono::Utc::now().date_naive();
        let week_start = blazer_common::ledger::Period::Week.start_day(today);
        let month_start = blazer_common::ledger::Period::Month.start_day(today);
        let from = week_start.clone().min(month_start.clone());
        let entries = active.read_since(&from);
        let ids = self.conversation_ledger_ids();
        let mine: Vec<&blazer_common::ledger::LedgerEntry> = entries
            .iter()
            .filter(|e| ids.contains(&e.session_id))
            .collect();
        let conversation =
            super::app_session_spend::SessionSpend::from_entries(mine.iter().copied(), &ids);

        let money = super::app_spend::money;
        let mut out = String::from("\n");
        out.push_str(&tr!(self, "usage-conversation"));
        out.push('\n');
        if conversation.calls == 0 {
            out.push_str(&format!("  {}\n", tr!(self, "usage-conversation-empty")));
        } else {
            let parts = conversation_spend_parts(&self.lang, &conversation);
            out.push_str(&format!("  {}\n", parts.join(" · ")));
            let owned: Vec<blazer_common::ledger::LedgerEntry> =
                mine.iter().map(|e| (*e).clone()).collect();
            let mut by_model =
                blazer_common::ledger::summarize(&owned, blazer_common::ledger::GroupBy::Model);
            by_model.sort_by(|a, b| {
                b.cost_usd
                    .partial_cmp(&a.cost_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            for row in by_model.iter().take(4) {
                out.push_str(&format!(
                    "    {:<34} {:>9}  {}\n",
                    row.key.chars().take(34).collect::<String>(),
                    money(row.cost_usd),
                    calls_phrase(&self.lang, row.calls)
                ));
            }
            if conversation.unpriced > 0 {
                out.push_str(&format!(
                    "  {}\n",
                    i18n::t(
                        &self.lang,
                        "cost-unpriced",
                        &[("n", &conversation.unpriced)]
                    )
                ));
            }
        }

        let sum = |start: &str| -> f64 {
            entries
                .iter()
                .filter(|e| e.ts.get(..10).is_some_and(|day| day >= start))
                .filter_map(|e| e.cost_usd)
                .sum()
        };
        out.push('\n');
        out.push_str(&i18n::t(
            &self.lang,
            "usage-all",
            &[
                ("today", &money(sum(&today.format("%Y-%m-%d").to_string()))),
                ("week", &money(sum(&week_start))),
                ("month", &money(sum(&month_start))),
            ],
        ));
        out.push('\n');
        out.push_str(&format!("{}\n", tr!(self, "usage-more")));
        let spent = self.spent_tokens;
        if spent.input > 0 || spent.output > 0 {
            out.push_str(&i18n::t(
                &self.lang,
                "usage-tokens",
                &[
                    ("input", &thousands(spent.input)),
                    ("output", &thousands(spent.output)),
                ],
            ));
            out.push('\n');
        }
        Some(out)
    }

    /// What this sitting has cost, when the catalogue can price it.
    ///
    /// Silent when it cannot. `cost.rs` returns `None` for a local model or an
    /// uncatalogued one, and that absence is deliberate: a `0,00 $` beside a
    /// llama.cpp endpoint is a claim, not a blank.
    fn spend_section(&self, provider: &str, model: &str) -> String {
        let spent = self.spent_tokens;
        if spent.input == 0 && spent.output == 0 {
            return String::new();
        }

        let header = tr!(self, "usage-spend-header").to_string();
        let tokens = i18n::t(
            &self.lang,
            "usage-spend-tokens",
            &[
                ("input", &thousands(spent.input)),
                ("output", &thousands(spent.output)),
            ],
        )
        .to_string();
        let cwd = std::env::current_dir().ok();
        let Some(estimate) =
            blazer_common::cost::estimate_turn_cost(cwd.as_deref(), provider, model, &spent)
        else {
            return format!(
                "\n{header:<11}{}\n\x20          {tokens}\n",
                tr!(self, "usage-spend-no-price")
            );
        };

        let label = estimate
            .label()
            .unwrap_or_else(|| i18n::t_simple(&self.lang, "usage-spend-no-rate").to_string());
        let mut out = format!("\n{header:<11}{label}\n\x20          {tokens}\n");
        // The caveat travels with the number or not at all: an estimate
        // presented as a figure is a figure.
        let caveat = match estimate.precision {
            blazer_common::cost::CostPrecision::Exact => None,
            blazer_common::cost::CostPrecision::UpperBound => {
                Some(tr!(self, "usage-caveat-upper-bound"))
            }
            blazer_common::cost::CostPrecision::Approximate => {
                Some(tr!(self, "usage-caveat-approximate"))
            }
        };
        if let Some(caveat) = caveat {
            out.push_str(&format!("\x20          {caveat}\n"));
        }
        out
    }
}

/// The pieces of the conversation's line: the money — when at least one call
/// has a price —, then how many calls, then the image and video shares.
///
/// The figure is `None` for a conversation nobody could price, and that is the
/// help's promise: a local model or one without a tariff comes out with no
/// money at all, not with a `$0.00` invented for it.
fn conversation_spend_parts(
    lang: &unic_langid::LanguageIdentifier,
    spend: &super::app_session_spend::SessionSpend,
) -> Vec<String> {
    let money = super::app_spend::money;
    let mut parts: Vec<String> = spend.money_text().into_iter().collect();
    parts.push(calls_phrase(lang, spend.calls));
    if spend.image_usd > 0.0 {
        parts.push(
            i18n::t(lang, "usage-images", &[("cost", &money(spend.image_usd))]).to_string(),
        );
    }
    if spend.video_usd > 0.0 {
        parts.push(
            i18n::t(lang, "usage-video", &[("cost", &money(spend.video_usd))]).to_string(),
        );
    }
    parts
}

/// "1 call" / "12 calls": Fluent here only sees strings, so the plural is chosen
/// by the caller.
pub(super) fn calls_phrase(lang: &unic_langid::LanguageIdentifier, n: u64) -> String {
    if n == 1 {
        i18n::t_simple(lang, "usage-call-one").to_string()
    } else {
        i18n::t(lang, "usage-calls", &[("n", &n)]).to_string()
    }
}

/// `16648` → `16.648`.
fn thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

/// One line per window: cuánto queda, y cuándo vuelve.
/// `pub(super)` so `/status` shows the exact same wording as `/usage`.
pub(super) fn format_window(
    window: &UsageWindow,
    now_unix: i64,
    lang: &unic_langid::LanguageIdentifier,
) -> String {
    let mark = match pressure_of(window.used_percent) {
        UsagePressure::Critical => "!!",
        UsagePressure::Warn => "! ",
        UsagePressure::Calm => "  ",
    };
    let reset = match window.resets_in_secs(now_unix) {
        Some(secs) => format!(
            "  {}",
            i18n::t(lang, "usage-window-resets", &[("time", &humanize_secs(secs))])
        ),
        // Either the provider did not say, or the moment has passed and the
        // next answer will carry a fresh one. Both are better left blank than
        // guessed at.
        None => String::new(),
    };
    i18n::t(
        lang,
        "usage-window-line",
        &[
            ("mark", &mark),
            ("label", &format!("{:<6}", window.label)),
            ("percent", &format!("{:>5.0}", window.remaining_percent())),
            ("window", &humanize_minutes(window.window_minutes, lang)),
            ("reset", &reset),
        ],
    )
    .to_string()
}

/// `9315` → `2 h 35 min`. Rounded down: a countdown that rounds up promises
/// time the user does not have.
fn humanize_secs(secs: i64) -> String {
    let minutes = secs / 60;
    let (days, rest) = (minutes / 1440, minutes % 1440);
    let (hours, mins) = (rest / 60, rest % 60);
    if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 {
        format!("{hours} h {mins} min")
    } else {
        format!("{mins} min")
    }
}

/// `10080` → `7 días`.
fn humanize_minutes(minutes: u32, lang: &unic_langid::LanguageIdentifier) -> String {
    match minutes {
        0 => i18n::t_simple(lang, "usage-window-unknown").to_string(),
        m if m % 1440 == 0 => {
            i18n::t(lang, "usage-window-days", &[("days", &(m / 1440))]).to_string()
        }
        m if m % 60 == 0 => i18n::t(lang, "usage-window-hours", &[("hours", &(m / 60))]).to_string(),
        m => i18n::t(lang, "usage-window-minutes", &[("minutes", &m)]).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::lang_es;

    fn window(label: &str, used: f32, minutes: u32, resets: Option<i64>) -> UsageWindow {
        UsageWindow {
            label: label.into(),
            used_percent: used,
            window_minutes: minutes,
            resets_at_unix: resets,
        }
    }

    #[test]
    fn a_window_line_reports_what_is_left() {
        // Used 72 means 28 left. Codex shows the second number and so do we;
        // storing the first is a wire detail nobody should have to know.
        let line = format_window(&window("sem", 72.0, 10080, None), 0, &lang_es());

        assert!(line.contains("queda    28%"), "{line}");
        assert!(line.contains("7 días"), "{line}");
    }

    #[test]
    fn a_pressured_window_is_marked() {
        assert!(format_window(&window("5h", 95.0, 300, None), 0, &lang_es()).starts_with("!!"));
        assert!(format_window(&window("5h", 80.0, 300, None), 0, &lang_es()).starts_with("! "));
        assert!(format_window(&window("5h", 10.0, 300, None), 0, &lang_es()).starts_with("  "));
    }

    #[test]
    fn a_reset_time_becomes_a_countdown() {
        let line = format_window(&window("5h", 10.0, 300, Some(9_000)), 0, &lang_es());
        assert!(line.contains("vuelve en 2 h 30 min"), "{line}");
    }

    #[test]
    fn a_reset_already_past_is_left_out_rather_than_shown_negative() {
        let line = format_window(&window("5h", 10.0, 300, Some(100)), 9_999, &lang_es());
        assert!(!line.contains("vuelve"), "{line}");
    }

    #[test]
    fn countdowns_round_down() {
        // Rounding up promises time that is not there.
        assert_eq!(humanize_secs(119), "1 min");
        assert_eq!(humanize_secs(3_599), "59 min");
        assert_eq!(humanize_secs(3_600), "1 h 0 min");
        assert_eq!(humanize_secs(90_000), "1 d 1 h");
    }

    #[test]
    fn token_counts_are_grouped_so_they_can_be_read() {
        // Six digits in a row is a number nobody parses at a glance.
        assert_eq!(thousands(16_648), "16.648");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000_000), "1.000.000");
        assert_eq!(thousands(0), "0");
    }

    #[test]
    fn window_lengths_read_as_people_say_them() {
        assert_eq!(humanize_minutes(300, &lang_es()), "5 h");
        assert_eq!(humanize_minutes(10080, &lang_es()), "7 días");
        assert_eq!(humanize_minutes(45, &lang_es()), "45 min");
        assert_eq!(
            humanize_minutes(0, &lang_es()),
            "desconocida",
            "better than claiming a length the provider never gave"
        );
    }

    /// Lote 204: the help of `/usage` promised «un modelo local o sin tarifa
    /// sale sin cifra de dinero, no con un 0,00 $ inventado», and the line
    /// printed `$0.00+` for a conversation where nothing had a price.
    #[test]
    fn a_conversation_nobody_could_price_is_a_count_and_no_money() {
        let spend = crate::tui::app_session_spend::SessionSpend {
            calls: 3,
            unpriced: 3,
            ..Default::default()
        };
        let parts = conversation_spend_parts(&lang_es(), &spend);
        assert!(
            parts.iter().all(|part| !part.contains('$')),
            "a conversation nobody could price invented a figure: {parts:?}"
        );
        assert!(parts[0].contains('3'), "{parts:?}");
    }

    /// The other half: a conversation with a price keeps it, floor and all.
    #[test]
    fn a_priced_conversation_keeps_its_figure_and_the_floor() {
        let spend = crate::tui::app_session_spend::SessionSpend {
            calls: 2,
            unpriced: 1,
            usd: 0.02,
            ..Default::default()
        };
        let parts = conversation_spend_parts(&lang_es(), &spend);
        assert_eq!(parts[0], "$0.0200+", "{parts:?}");
    }
}
