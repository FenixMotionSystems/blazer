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
        let now = chrono::Local::now();
        let today = now.date_naive();
        let week_start = blazer_common::ledger::Period::Week.start_day(today);
        let month_start = blazer_common::ledger::Period::Month.start_day(today);
        // The ledger files are named by UTC day: read a day of margin before
        // the local window and let each entry count on the day it has in the
        // local zone — the same filter `/cost` uses. Cutting at the UTC day
        // shows yesterday's figure between midnight and 1 AM in Spain
        // (encargo 277).
        let from = blazer_common::ledger::Period::Week
            .read_start_day(today)
            .min(blazer_common::ledger::Period::Month.read_start_day(today));
        let entries = active.read_since(&from);
        let ids = self.conversation_ledger_ids();
        // The conversation's own window is the wider of week and month,
        // counted in local days like the totals below.
        let window_start = week_start.clone().min(month_start.clone());
        let mine: Vec<&blazer_common::ledger::LedgerEntry> = entries
            .iter()
            .filter(|e| ids.contains(&e.session_id))
            .filter(|e| {
                blazer_common::ledger::local_day(&e.ts, &chrono::Local)
                    .is_some_and(|day| day >= window_start)
            })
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

        let (today_total, week_total, month_total) = period_totals(&entries, now, &chrono::Local);
        out.push('\n');
        out.push_str(&i18n::t(
            &self.lang,
            "usage-all",
            &[
                ("today", &money(today_total)),
                ("week", &money(week_total)),
                ("month", &money(month_total)),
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

/// The today / week / month totals of `entries`, each call counted on the day
/// it has in `zone` — the same filter `/cost` uses, so `/usage`, `/cost` and
/// the agents list agree on «today» near midnight (encargo 277). The caller
/// reads a wide enough UTC range first (one day of margin before the local
/// window), because the ledger files are named by UTC day.
fn period_totals<Tz: chrono::TimeZone>(
    entries: &[blazer_common::ledger::LedgerEntry],
    now: chrono::DateTime<Tz>,
    zone: &Tz,
) -> (f64, f64, f64)
where
    Tz::Offset: std::fmt::Display,
{
    let sum = |period: blazer_common::ledger::Period| -> f64 {
        blazer_common::ledger::entries_in_period_in_zone(entries, period, now.clone(), zone)
            .iter()
            .filter_map(|e| e.cost_usd)
            .sum()
    };
    (
        sum(blazer_common::ledger::Period::Today),
        sum(blazer_common::ledger::Period::Week),
        sum(blazer_common::ledger::Period::Month),
    )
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

    /// One ledger line with a chosen timestamp, for the period tests.
    fn ledger_entry(
        id: &str,
        ts: &str,
        cost: Option<f64>,
    ) -> blazer_common::ledger::LedgerEntry {
        blazer_common::ledger::LedgerEntry {
            user: None,
            id: id.into(),
            ts: ts.into(),
            surface: "tui".into(),
            session_id: "s1".into(),
            subagent: false,
            parent_session: None,
            provider: "p".into(),
            model: "m".into(),
            modality: blazer_common::ledger::Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: 0,
            cached_input_tokens: None,
            cache_write_tokens: None,
            output_tokens: 0,
            latency_ms: None,
            cost_usd: cost,
            cost_source: blazer_common::ledger::CostSource::Computed,
            cache: None,
            cache_diagnostics: None,
        }
    }

    /// Encargo 277: «today» is the local day. In +01:00 a call stamped 23:30Z
    /// already belongs to the next day and one stamped 22:30Z still to the
    /// UTC day; the month turns over at the same instant. The clock and the
    /// zone are parameters, so the test does not depend on the machine's.
    #[test]
    fn the_period_totals_count_each_call_on_its_local_day() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        // 2026-12-01 00:45 in +01:00: locally December has started; in UTC it
        // is still November 30th.
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-01T00:45:00+01:00")
            .unwrap()
            .with_timezone(&zone);
        let entries = vec![
            ledger_entry("late", "2026-11-30T23:30:00Z", Some(0.25)),
            ledger_entry("early", "2026-11-30T22:30:00Z", Some(0.50)),
            ledger_entry("week", "2026-11-28T12:00:00Z", Some(1.00)),
            ledger_entry("old", "2026-11-20T12:00:00Z", Some(9.00)),
        ];
        let (today, week, month) = period_totals(&entries, now, &zone);
        assert!((today - 0.25).abs() < 1e-9, "today: {today}");
        assert!((week - 1.75).abs() < 1e-9, "week: {week}");
        assert!((month - 0.25).abs() < 1e-9, "month: {month}");
    }

    /// The same boundary west of UTC: in -08:00, 07:30Z is still the previous
    /// local day and 08:30Z already the local one.
    #[test]
    fn the_period_totals_also_hold_west_of_utc() {
        let zone = chrono::FixedOffset::west_opt(8 * 3600).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-04T00:45:00-08:00")
            .unwrap()
            .with_timezone(&zone);
        let entries = vec![
            ledger_entry("utc-today-local-yesterday", "2026-11-04T07:30:00Z", Some(0.50)),
            ledger_entry("local-today", "2026-11-04T08:30:00Z", Some(0.25)),
        ];
        let (today, _, _) = period_totals(&entries, now, &zone);
        assert!((today - 0.25).abs() < 1e-9, "today: {today}");
    }

    /// Encargo 277: `/usage`, `/cost` and the agents list give the same
    /// «today» with the same entries. The fixture is stamped on the last day
    /// of the current UTC month — every line lands in the current UTC month's
    /// file, which `read_since` always reads — and locally it already crosses
    /// into the next month, so the month boundary is exercised too.
    #[test]
    fn usage_cost_and_the_agents_list_agree_on_today() {
        use chrono::Datelike;
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let real_today = chrono::Utc::now().date_naive();
        let first_of_next = if real_today.month() == 12 {
            chrono::NaiveDate::from_ymd_opt(real_today.year() + 1, 1, 1)
        } else {
            chrono::NaiveDate::from_ymd_opt(real_today.year(), real_today.month() + 1, 1)
        }
        .unwrap();
        let day = first_of_next - chrono::Duration::days(1);
        let at = |hour: u32, minute: u32| {
            format!("{}T{hour:02}:{minute:02}:00Z", day.format("%Y-%m-%d"))
        };
        // 23:45Z on that day is 00:45 on the next one in +01:00: the local
        // day (and month) has already changed, the UTC one has not.
        let now = chrono::DateTime::parse_from_rfc3339(&at(23, 45))
            .unwrap()
            .with_timezone(&zone);

        let dir = tempfile::tempdir().unwrap();
        let ledger = blazer_common::ledger::Ledger::new(dir.path());
        for (id, ts, cost) in [
            ("late", at(23, 30), Some(0.25)),
            ("early", at(22, 30), Some(0.50)),
            ("unpriced", at(23, 45), None),
        ] {
            ledger.append(&ledger_entry(id, &ts, cost)).unwrap();
        }

        // The wide read `/usage` does: a day of margin before the local window.
        let today = now.date_naive();
        let from = blazer_common::ledger::Period::Week
            .read_start_day(today)
            .min(blazer_common::ledger::Period::Month.read_start_day(today));
        let wide = ledger.read_since(&from);

        let (usage_today, _, _) = period_totals(&wide, now, &zone);
        // `/cost` keeps the entries whose local day falls in the period.
        let cost_today: f64 = blazer_common::ledger::entries_in_period_in_zone(
            &wide,
            blazer_common::ledger::Period::Today,
            now,
            &zone,
        )
        .iter()
        .filter_map(|e| e.cost_usd)
        .sum();
        let (agents_today, agents_unpriced) =
            crate::host::spend_today_in_zone(Some(&ledger), now, &zone);

        assert!((usage_today - 0.25).abs() < 1e-9, "usage: {usage_today}");
        assert!((cost_today - 0.25).abs() < 1e-9, "cost: {cost_today}");
        assert_eq!(agents_today, Some(0.25), "agents: {agents_today:?}");
        assert_eq!(agents_unpriced, 1);
        assert_eq!(usage_today, cost_today, "usage and /cost disagree");
        assert_eq!(
            Some(usage_today),
            agents_today,
            "usage and the agents list disagree"
        );
    }
}
