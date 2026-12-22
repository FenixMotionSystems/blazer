//! `/cost`: what the spending ledger says, in the chat (spec:
//! `design-notes/diseno/2026-10-03-libro-de-gastos-v1.md`).
//!
//! Plain text on purpose — a table in a code block — so it works over any
//! terminal and costs nothing to keep right. The modal version, the budgets and
//! the web screens come after the ledger has some history to show.

use super::text_utils::compact_token_count;
use super::*;
use blazer_common::cache_diag::{self, Divergence, MessageChange, Verdict};
use blazer_common::ledger::{self, CostSource, GroupBy, Ledger, LedgerEntry, Row};

/// `$1.23`, `$0.123`, `$0.0123`: enough digits that a cheap call is not "$0.00".
pub(super) fn money(usd: f64) -> String {
    if usd <= 0.0 {
        "$0.00".to_string()
    } else if usd >= 1.0 {
        format!("${usd:.2}")
    } else if usd >= 0.1 {
        format!("${usd:.3}")
    } else if usd >= 0.0001 {
        format!("${usd:.4}")
    } else {
        // A one-word call costs a millionth of a dollar; "$0.0000" would say
        // it was free.
        let digits = format!("{usd:.8}");
        format!("${}", digits.trim_end_matches('0'))
    }
}

fn percent(rate: Option<f64>) -> String {
    rate.map(|r| format!("{:.0}%", r * 100.0))
        .unwrap_or_else(|| "—".to_string())
}

fn shorten(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.to_string()
    } else {
        let head: String = text.chars().take(width.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// `$0.0005`, with `~` after a figure that is a maximum and `?` where there is no
/// price at all. Since encargo 269 a local or `:free` call is a known zero and
/// shows `$0.00`, and a plan-covered one says so in words — only a real hole
/// keeps the `?`.
fn cost_cell(entry: &LedgerEntry, lang: &unic_langid::LanguageIdentifier) -> String {
    match (entry.cost_usd, entry.cost_source) {
        (Some(usd), CostSource::Estimated) => format!("{}~", money(usd)),
        (Some(usd), _) => money(usd),
        (None, _) => match ledger::unpriced_kind(&entry.provider, &entry.model) {
            ledger::UnpricedKind::Local | ledger::UnpricedKind::FreeVariant => money(0.0),
            ledger::UnpricedKind::Subscription => {
                i18n::t_simple(lang, "cost-subscription-word").to_string()
            }
            ledger::UnpricedKind::Unknown => "?".to_string(),
        },
    }
}

impl App {
    /// The ledger ids this session answers to. The agent writes the inner
    /// session id; the TUI's own map is keyed by another one.
    pub(super) fn ledger_session_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(outer) = self.active_session_id.clone() {
            ids.push(outer);
        }
        if let Some(inner) = self
            .active_session()
            .and_then(|s| s.session.as_ref())
            .map(|entry| entry.id.clone())
        {
            if !ids.contains(&inner) {
                ids.push(inner);
            }
        }
        ids
    }

    fn cache_reason(&self, divergence: &Divergence) -> String {
        match divergence {
            Divergence::Tools => tr!(self, "cache-note-tools").to_string(),
            Divergence::System { .. } => tr!(self, "cache-note-system").to_string(),
            Divergence::Message {
                index,
                role,
                change,
            } => {
                let key = match change {
                    MessageChange::Changed => "cache-note-message-changed",
                    MessageChange::Removed => "cache-note-message-removed",
                };
                i18n::t(
                    &self.lang,
                    key,
                    &[("index", &index.to_string()), ("role", role)],
                )
                .to_string()
            }
        }
    }

    /// One line per call, oldest first, with a second line under any call whose
    /// cache dropped, saying whose doing it was.
    pub(super) fn call_lines(&self, calls: &[&LedgerEntry]) -> Vec<String> {
        let mut lines = Vec::new();
        let mut previous_hit: Option<f64> = None;
        let mut previous_ts: Option<chrono::DateTime<chrono::FixedOffset>> = None;
        for entry in calls {
            let ts = chrono::DateTime::parse_from_rfc3339(&entry.ts).ok();
            let gap_ms = match (ts, previous_ts) {
                (Some(now), Some(before)) => {
                    u64::try_from(now.signed_duration_since(before).num_milliseconds()).ok()
                }
                _ => None,
            };
            previous_ts = ts.or(previous_ts);
            let time = entry.ts.get(11..19).unwrap_or("--:--:--");
            let latency = entry
                .latency_ms
                .map(|ms| format!("{:.1}s", ms as f64 / 1000.0))
                .unwrap_or_else(|| "—".into());
            lines.push(
                i18n::t(
                    &self.lang,
                    "cost-call-line",
                    &[
                        ("time", &time),
                        ("model", &format!("{:<18}", shorten(&entry.model, 18))),
                        (
                            "input",
                            &format!("{:>6}", compact_token_count(entry.input_tokens)),
                        ),
                        ("hit", &format!("{:>4}", percent(entry.hit_rate()))),
                        (
                            "output",
                            &format!("{:>6}", compact_token_count(entry.output_tokens)),
                        ),
                        ("latency", &format!("{:>6}", latency)),
                        ("cost", &cost_cell(entry, &self.lang)),
                    ],
                )
                .to_string(),
            );
            match cache_diag::verdict(entry.hit_rate(), previous_hit, entry.cache.as_ref(), gap_ms)
            {
                Verdict::Fine => {}
                Verdict::LostAfterOurChange(why) => lines.push(format!(
                    "          {}",
                    i18n::t(
                        &self.lang,
                        "cache-lost-ours",
                        &[("why", &self.cache_reason(&why))]
                    )
                )),
                Verdict::LostAfterReopen { gap_ms } => {
                    let gap = gap_ms
                        .map(|ms| format!(", {} min", ms / 60_000))
                        .unwrap_or_default();
                    lines.push(format!(
                        "          {}",
                        i18n::t(&self.lang, "cache-lost-reopened", &[("gap", &gap)])
                    ));
                }
                Verdict::LostWithSamePrefix { gap_ms } => {
                    let gap = gap_ms
                        .map(|ms| format!(", {} s", ms / 1000))
                        .unwrap_or_default();
                    lines.push(format!(
                        "          {}",
                        i18n::t(&self.lang, "cache-lost-theirs", &[("gap", &gap)])
                    ));
                }
            }
            if entry.hit_rate().is_some() {
                previous_hit = entry.hit_rate();
            }
        }
        lines
    }

    fn row_line(row: &Row, key_width: usize, lang: &unic_langid::LanguageIdentifier) -> String {
        // The column widths stay here: a table in a monospace box is layout, and
        // the translation only chooses the words between the columns.
        let unknown = if row.unpriced_calls > 0 { " +?" } else { "" };
        format!(
            "  {}",
            i18n::t(
                lang,
                "cost-row-line",
                &[
                    (
                        "key",
                        &format!("{:<w$}", shorten(&row.key, key_width), w = key_width),
                    ),
                    ("calls", &format!("{:>5}", row.calls)),
                    (
                        "input",
                        &format!("{:>6}", compact_token_count(row.input_tokens)),
                    ),
                    ("hit", &format!("{:>4}", percent(row.hit_rate()))),
                    (
                        "output",
                        &format!("{:>6}", compact_token_count(row.output_tokens)),
                    ),
                    ("cost", &money(row.cost_usd)),
                    ("unknown", &unknown),
                ],
            )
        )
    }

    /// The month at a glance: total, per model, per day.
    pub(super) fn month_report(&self, entries: &[LedgerEntry], month: &str) -> String {
        let month_entries: Vec<LedgerEntry> = ledger::in_period(entries, month)
            .into_iter()
            .cloned()
            .collect();
        if month_entries.is_empty() {
            return i18n::t(&self.lang, "cost-empty", &[("month", &month)]).to_string();
        }
        let total = ledger::total(&month_entries);
        let mut out = String::new();
        out.push_str(&i18n::t(
            &self.lang,
            "cost-title-month",
            &[("month", &month)],
        ));
        out.push('\n');
        out.push_str(&i18n::t(
            &self.lang,
            "cost-total",
            &[
                ("cost", &money(total.cost_usd)),
                ("calls", &total.calls.to_string()),
                ("input", &compact_token_count(total.input_tokens)),
                ("hit", &percent(total.hit_rate())),
                ("output", &compact_token_count(total.output_tokens)),
            ],
        ));
        out.push_str("\n\n");
        out.push_str(&tr!(self, "cost-by-model"));
        out.push('\n');
        let mut models = ledger::summarize(&month_entries, GroupBy::Model);
        models.sort_by(|a, b| {
            b.cost_usd
                .partial_cmp(&a.cost_usd)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for row in &models {
            out.push_str(&Self::row_line(row, 30, &self.lang));
            out.push('\n');
        }
        out.push('\n');
        out.push_str(&tr!(self, "cost-by-day"));
        out.push('\n');
        for row in ledger::summarize(&month_entries, GroupBy::Day) {
            out.push_str(&Self::row_line(&row, 10, &self.lang));
            out.push('\n');
        }
        if total.unpriced_calls > 0 {
            out.push('\n');
            out.push_str(&i18n::t(
                &self.lang,
                "cost-unpriced",
                &[("n", &total.unpriced_calls.to_string())],
            ));
        }
        if total.estimated_calls > 0 {
            out.push('\n');
            out.push_str(&i18n::t(
                &self.lang,
                "cost-estimated",
                &[("n", &total.estimated_calls.to_string())],
            ));
        }
        if total.approximate_calls > 0 {
            out.push('\n');
            out.push_str(&i18n::t(
                &self.lang,
                "cost-approximate",
                &[("n", &total.approximate_calls.to_string())],
            ));
        }
        format!("```\n{}\n```", out.trim_end())
    }

    /// This session, call by call.
    pub(super) fn session_report(&self, entries: &[LedgerEntry], limit: usize) -> String {
        let ids = self.ledger_session_ids();
        let mine: Vec<&LedgerEntry> = entries
            .iter()
            .filter(|e| ids.contains(&e.session_id))
            .collect();
        if mine.is_empty() {
            return tr!(self, "cost-session-empty").to_string();
        }
        let owned: Vec<LedgerEntry> = mine.iter().map(|e| (*e).clone()).collect();
        let total = ledger::total(&owned);
        let skip = mine.len().saturating_sub(limit);
        let shown: Vec<&LedgerEntry> = mine.into_iter().skip(skip).collect();
        let mut out = i18n::t(
            &self.lang,
            "cost-session-title",
            &[
                ("calls", &total.calls.to_string()),
                ("cost", &money(total.cost_usd)),
                ("hit", &percent(total.hit_rate())),
            ],
        )
        .to_string();
        out.push('\n');
        for line in self.call_lines(&shown) {
            out.push_str(&line);
            out.push('\n');
        }
        if total.unpriced_calls > 0 {
            out.push_str(&i18n::t(
                &self.lang,
                "cost-unpriced",
                &[("n", &total.unpriced_calls.to_string())],
            ));
            out.push('\n');
        }
        format!("```\n{}\n```", out.trim_end())
    }

    /// `/cost [session | csv [all] [path]]`, answered from `entries`.
    pub(super) fn spend_command_with(
        &self,
        args: &[&str],
        entries: &[LedgerEntry],
        month: &str,
    ) -> String {
        match args.first().copied() {
            None | Some("mes") | Some("month") => self.month_report(entries, month),
            Some("session") => self.session_report(entries, 12),
            Some("csv") => {
                let rest = &args[1..];
                let all = rest.first().is_some_and(|a| *a == "all");
                let path_arg = rest.iter().skip(usize::from(all)).next().copied();
                let rows: Vec<LedgerEntry> = if all {
                    entries.to_vec()
                } else {
                    // Encargo 269, point 3: the export's month is the local
                    // one. The day is read per timestamp in the local zone, so
                    // a DST change moves no boundary.
                    entries
                        .iter()
                        .filter(|e| {
                            ledger::local_day(&e.ts, &chrono::Local)
                                .is_some_and(|day| day.starts_with(month))
                        })
                        .cloned()
                        .collect()
                };
                let default_name = if all {
                    "blazer-cost-all.csv".to_string()
                } else {
                    format!("blazer-cost-{month}.csv")
                };
                let path = path_arg.map(str::to_string).unwrap_or(default_name);
                match std::fs::write(&path, ledger::to_csv(&rows)) {
                    Ok(()) => i18n::t(
                        &self.lang,
                        "cost-csv-done",
                        &[("path", &path), ("rows", &rows.len().to_string())],
                    )
                    .to_string(),
                    Err(error) => i18n::t(
                        &self.lang,
                        "cost-csv-failed",
                        &[("path", &path), ("error", &error.to_string())],
                    )
                    .to_string(),
                }
            }
            Some(other) => {
                i18n::t(&self.lang, "cmd-cost-unknown-arg", &[("arg", &other)]).to_string()
            }
        }
    }

    /// `/cost`, reading the real ledger.
    pub(super) fn spend_command(&self, args: &[&str]) -> String {
        let Some(active) = ledger::active() else {
            return tr!(self, "cost-off").to_string();
        };
        // Encargo 269, point 3: the month a person means is the local one. The
        // ledger stamps every line in UTC, so near midnight on the 1st the two
        // months disagree; the zone is applied per timestamp further down,
        // which is what keeps a DST change from moving the boundary.
        let now = chrono::Local::now();
        let month = now.format("%Y-%m").to_string();
        let entries = Self::ledger_entries_for(&active, args, &month, now);
        self.spend_command_with(args, &entries, &month)
    }

    /// Reads only what the question needs: a month, or everything for `csv all`.
    fn ledger_entries_for(
        active: &Ledger,
        args: &[&str],
        month: &str,
        now: chrono::DateTime<chrono::Local>,
    ) -> Vec<LedgerEntry> {
        let wants_all = matches!(args, ["csv", "all", ..]);
        if wants_all {
            return active.read_all();
        }
        if matches!(args.first().copied(), Some("csv")) {
            // The export's month is the local one: read wide enough that a line
            // stamped in UTC on the other side of the boundary is not lost;
            // the csv branch keeps the local month itself.
            return active.read_since(&ledger::Period::Month.read_start_day(now.date_naive()));
        }
        if matches!(args.first().copied(), Some("session")) {
            // A session can straddle midnight on the 1st: read a wide window
            // and let the report pick its own calls.
            let start = (now - chrono::Duration::days(31))
                .format("%Y-%m-%d")
                .to_string();
            return active.read_since(&start);
        }
        active.read_month(month)
    }

    /// For `/status`: this session's last calls, ready to print.
    pub(super) fn recent_call_lines(&self, limit: usize) -> Vec<String> {
        let Some(active) = ledger::active() else {
            return Vec::new();
        };
        let now = chrono::Local::now();
        let month = now.format("%Y-%m").to_string();
        let entries = Self::ledger_entries_for(&active, &["session"], &month, now);
        let ids = self.ledger_session_ids();
        let mine: Vec<&LedgerEntry> = entries
            .iter()
            .filter(|e| ids.contains(&e.session_id))
            .collect();
        let skip = mine.len().saturating_sub(limit);
        let shown: Vec<&LedgerEntry> = mine.into_iter().skip(skip).collect();
        self.call_lines(&shown)
    }
}

/// The active ledger is process-wide state: tests that switch it on or off take
/// this lock so they do not read each other's directories.
#[cfg(test)]
pub(super) static LEDGER_SWITCH: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::cache_diag::CacheNote;

    #[allow(clippy::too_many_arguments)]
    fn e(
        id: &str,
        ts: &str,
        model: &str,
        input: u64,
        cached: Option<u64>,
        output: u64,
        cost: Option<f64>,
        source: CostSource,
    ) -> LedgerEntry {
        LedgerEntry {
            user: None,
            id: id.into(),
            ts: ts.into(),
            surface: "tui".into(),
            session_id: "sess".into(),
            subagent: false,
            parent_session: None,
            provider: "prima".into(),
            model: model.into(),
            modality: blazer_common::ledger::Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: input,
            cached_input_tokens: cached,
            cache_write_tokens: None,
            output_tokens: output,
            latency_ms: Some(1200),
            cost_usd: cost,
            cost_source: source,
            cache: None,
            cache_diagnostics: None,
        }
    }

    fn app_in_session(id: &str) -> App {
        let mut app = App::default();
        app.active_session_id = Some(id.into());
        app
    }

    #[test]
    fn money_never_rounds_a_cheap_call_to_zero() {
        assert_eq!(money(12.3456), "$12.35");
        assert_eq!(money(0.1234), "$0.123");
        assert_eq!(money(0.000_52), "$0.0005");
        assert_eq!(money(0.000_006_4), "$0.0000064", "a tiny call is not free");
        assert_eq!(money(0.0), "$0.00");
    }

    #[test]
    fn the_month_report_totals_by_model_and_by_day() {
        let entries = vec![
            e(
                "1",
                "2026-10-02T10:00:00Z",
                "mimo",
                1000,
                Some(900),
                100,
                Some(0.002),
                CostSource::Computed,
            ),
            e(
                "2",
                "2026-10-03T10:00:00Z",
                "mimo",
                1000,
                Some(0),
                100,
                Some(0.010),
                CostSource::Computed,
            ),
            e(
                "3",
                "2026-10-03T11:00:00Z",
                "ornith",
                500,
                None,
                50,
                None,
                CostSource::Unknown,
            ),
            e(
                "4",
                "2026-09-30T11:00:00Z",
                "old",
                500,
                None,
                50,
                Some(9.0),
                CostSource::Computed,
            ),
        ];
        let report = app_in_session("sess").month_report(&entries, "2026-10");
        assert!(report.contains("2026-10"), "{report}");
        assert!(
            report.contains("$0.0120"),
            "total of the two priced calls: {report}"
        );
        assert!(report.contains("3"), "three calls this month: {report}");
        assert!(
            report.contains("prima/mimo") && report.contains("prima/ornith"),
            "{report}"
        );
        assert!(
            !report.contains("prima/old"),
            "September is not October: {report}"
        );
        assert!(
            report.contains("2026-10-02") && report.contains("2026-10-03"),
            "{report}"
        );
        assert!(
            report.contains("+?"),
            "an unpriced call is flagged, not zeroed: {report}"
        );
        assert!(
            report.starts_with("```") && report.ends_with("```"),
            "a code block keeps the columns: {report}"
        );
    }

    #[test]
    fn an_empty_month_says_so_instead_of_printing_zeros() {
        let report = app_in_session("sess").month_report(&[], "2026-10");
        assert!(report.contains("2026-10"));
        assert!(!report.contains("$0"), "{report}");
    }

    /// The notice under the total says which kind of estimated figure it is
    /// (decision of 11-12, 17.3): «máximo» only when the number is a ceiling,
    /// «aproximado» when a cache-write-heavy turn could bill above it.
    #[test]
    fn the_estimate_notice_names_the_kind_of_estimate_it_is() {
        let mut app = app_in_session("sess");
        app.lang = crate::tui::i18n::lang_es();

        let approximate = e(
            "1",
            "2026-10-03T10:00:00Z",
            "m",
            1000,
            None,
            10,
            Some(0.01),
            CostSource::Approximate,
        );
        let report = app.month_report(&[approximate], "2026-10");
        assert!(report.contains("aproximado"), "{report}");
        assert!(
            !report.contains("el proveedor no dijo cuánto"),
            "it does not claim a ceiling it is not: {report}"
        );

        let ceiling = e(
            "2",
            "2026-10-03T11:00:00Z",
            "m",
            1000,
            None,
            10,
            Some(0.01),
            CostSource::Estimated,
        );
        let report = app.month_report(&[ceiling], "2026-10");
        assert!(report.contains("es un máximo"), "{report}");
    }

    #[test]
    fn the_session_report_lists_its_own_calls_only() {
        let mut mine = e(
            "1",
            "2026-10-03T10:00:00Z",
            "mimo",
            27_391,
            Some(26_816),
            200,
            Some(0.00052),
            CostSource::Computed,
        );
        mine.session_id = "sess".into();
        let mut other = e(
            "2",
            "2026-10-03T10:05:00Z",
            "ornith",
            100,
            None,
            10,
            None,
            CostSource::Unknown,
        );
        other.session_id = "someone-else".into();
        let report = app_in_session("sess").session_report(&[mine, other], 12);
        assert!(report.contains("mimo"), "{report}");
        assert!(report.contains("98%"), "26816/27391: {report}");
        assert!(report.contains("$0.0005"), "{report}");
        assert!(!report.contains("ornith"), "{report}");
    }

    /// Encargo 269, point 4: the per-call cell tells known zeros and plan-covered
    /// calls apart from a real hole.
    #[test]
    fn the_cost_cell_classifies_a_priceless_call() {
        let es = crate::tui::i18n::lang_es();
        let en = crate::tui::i18n::lang_en();
        let mut local = e(
            "1",
            "2026-10-03T10:00:00Z",
            "m",
            1000,
            None,
            10,
            None,
            CostSource::Unknown,
        );
        local.provider = "local".into();
        assert_eq!(cost_cell(&local, &es), "$0.00", "local is a known zero");
        let mut free = e(
            "2",
            "2026-10-03T10:00:00Z",
            "m:free",
            1000,
            None,
            10,
            None,
            CostSource::Unknown,
        );
        free.provider = "openrouter".into();
        assert_eq!(cost_cell(&free, &es), "$0.00", ":free is a known zero");
        let mut plan = e(
            "3",
            "2026-10-03T10:00:00Z",
            "m",
            1000,
            None,
            10,
            None,
            CostSource::Unknown,
        );
        plan.provider = "chatgpt".into();
        assert_eq!(cost_cell(&plan, &es), "incluido");
        assert_eq!(cost_cell(&plan, &en), "included");
        let hole = e(
            "4",
            "2026-10-03T10:00:00Z",
            "m",
            1000,
            None,
            10,
            None,
            CostSource::Unknown,
        );
        assert_eq!(cost_cell(&hole, &es), "?", "a real hole keeps the mark");
    }

    /// Encargo 269, point 3: the csv export's month is the local one. The
    /// fixtures sit at hours that fall inside the same local month under every
    /// real UTC offset, so the test holds on any machine.
    #[test]
    fn the_csv_export_keeps_the_local_month() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.csv");
        let entries = vec![
            e(
                "1",
                "2026-10-01T12:00:00Z",
                "mimo",
                1000,
                None,
                10,
                Some(0.01),
                CostSource::Computed,
            ),
            e(
                "2",
                "2026-09-30T06:00:00Z",
                "old",
                1000,
                None,
                10,
                Some(0.01),
                CostSource::Computed,
            ),
        ];
        let app = app_in_session("sess");
        app.spend_command_with(&["csv", path.to_str().unwrap()], &entries, "2026-10");
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("mimo"), "{written}");
        assert!(!written.contains("old"), "{written}");
    }

    #[test]
    fn an_estimated_cost_is_marked_and_an_unknown_one_is_a_question_mark() {
        let est = e(
            "1",
            "2026-10-03T10:00:00Z",
            "m",
            1000,
            None,
            10,
            Some(0.01),
            CostSource::Estimated,
        );
        let unk = e(
            "2",
            "2026-10-03T10:01:00Z",
            "m",
            1000,
            None,
            10,
            None,
            CostSource::Unknown,
        );
        let lines = app_in_session("sess").call_lines(&[&est, &unk]);
        assert!(lines[0].trim_end().ends_with("$0.0100~"), "{}", lines[0]);
        assert!(lines[1].trim_end().ends_with('?'), "{}", lines[1]);
    }

    #[test]
    fn a_dropped_cache_after_our_change_is_explained_under_its_call() {
        let a = e(
            "1",
            "2026-10-03T10:00:00Z",
            "m",
            10_000,
            Some(9_800),
            10,
            Some(0.001),
            CostSource::Computed,
        );
        let mut b = e(
            "2",
            "2026-10-03T10:01:00Z",
            "m",
            10_500,
            Some(300),
            10,
            Some(0.004),
            CostSource::Computed,
        );
        b.cache = Some(CacheNote {
            shared_messages: 40,
            total_messages: 90,
            divergence: Some(Divergence::Message {
                index: 40,
                role: "tool".into(),
                change: MessageChange::Changed,
            }),
            gap_ms: Some(1000),
        });
        let lines = app_in_session("sess").call_lines(&[&a, &b]);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[2].contains('⚠'), "{}", lines[2]);
        assert!(lines[2].contains("40"), "names the message: {}", lines[2]);
    }

    #[test]
    fn a_dropped_cache_with_an_identical_prefix_blames_the_provider() {
        let a = e(
            "1",
            "2026-10-03T10:00:00Z",
            "m",
            10_000,
            Some(9_900),
            10,
            Some(0.001),
            CostSource::Computed,
        );
        let mut b = e(
            "2",
            "2026-10-03T10:20:00Z",
            "m",
            10_100,
            Some(0),
            10,
            Some(0.004),
            CostSource::Computed,
        );
        b.cache = Some(CacheNote {
            shared_messages: 8,
            total_messages: 9,
            divergence: None,
            gap_ms: Some(1_200_000),
        });
        let lines = app_in_session("sess").call_lines(&[&a, &b]);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(
            lines[2].contains("1200"),
            "says how long it sat idle: {}",
            lines[2]
        );
    }

    #[test]
    fn a_cache_lost_after_reopening_says_so_with_the_time_away() {
        // The screenshot case: 99% cache, the session closed, reopened 50
        // minutes later, 5% on the first call. No earlier call in this run to
        // compare, so no fingerprint note — it used to say nothing at all.
        let a = e(
            "1",
            "2026-10-03T10:00:00Z",
            "m",
            10_000,
            Some(9_900),
            10,
            Some(0.001),
            CostSource::Computed,
        );
        let b = e(
            "2",
            "2026-10-03T10:50:00Z",
            "m",
            10_100,
            Some(500),
            10,
            Some(0.04),
            CostSource::Computed,
        );
        let lines = app_in_session("sess").call_lines(&[&a, &b]);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[2].contains('⚠'), "{}", lines[2]);
        assert!(
            lines[2].contains("50 min"),
            "says how long it was away: {}",
            lines[2]
        );
    }

    #[test]
    fn the_command_dispatches_its_subcommands_and_rejects_nonsense() {
        let entries = vec![e(
            "1",
            "2026-10-03T10:00:00Z",
            "mimo",
            1000,
            None,
            10,
            Some(0.01),
            CostSource::Computed,
        )];
        let app = app_in_session("sess");
        assert!(app
            .spend_command_with(&[], &entries, "2026-10")
            .contains("mimo"));
        assert!(app
            .spend_command_with(&["session"], &entries, "2026-10")
            .contains("mimo"));
        assert!(app
            .spend_command_with(&["bogus"], &entries, "2026-10")
            .contains("/cost"));
    }

    /// An argument the order does not have is answered with the argument that
    /// was typed and what the order does take. `cost-usage` was a second usage
    /// line that echoed nothing, and nothing could reach it: the dispatcher
    /// answers an unknown argument itself (124, point 3).
    #[test]
    fn an_unknown_argument_names_itself() {
        let app = app_in_session("sess");
        let text = app.spend_command_with(&["bogus"], &[], "2026-10");
        assert!(text.contains("bogus"), "{text}");
        assert!(text.contains("/cost"), "{text}");
    }

    #[test]
    fn csv_export_writes_the_month_and_says_where() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.csv");
        let entries = vec![
            e(
                "1",
                "2026-10-03T10:00:00Z",
                "mimo",
                1000,
                None,
                10,
                Some(0.01),
                CostSource::Computed,
            ),
            e(
                "2",
                "2026-09-03T10:00:00Z",
                "old",
                1000,
                None,
                10,
                Some(0.01),
                CostSource::Computed,
            ),
        ];
        let app = app_in_session("sess");
        let message = app.spend_command_with(&["csv", path.to_str().unwrap()], &entries, "2026-10");
        assert!(
            message.contains("out.csv") && message.contains('1'),
            "{message}"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("mimo") && !written.contains("old"),
            "{written}"
        );
        let all_path = dir.path().join("all.csv");
        app.spend_command_with(
            &["csv", "all", all_path.to_str().unwrap()],
            &entries,
            "2026-10",
        );
        assert!(std::fs::read_to_string(&all_path).unwrap().contains("old"));
    }

    #[test]
    fn with_no_ledger_running_it_says_so() {
        let _switch = LEDGER_SWITCH.lock().unwrap_or_else(|e| e.into_inner());
        // The host's ledger test takes the shared lock, not this one: hold both,
        // or this `deactivate` can switch the book off under that test's agent
        // (seen 02-12: its line never landed).
        let _book = blazer_common::ledger::activation_lock().blocking_lock();
        ledger::deactivate();
        let message = app_in_session("sess").spend_command(&[]);
        assert!(!message.is_empty());
        assert!(!message.contains("```"), "{message}");
    }

    /// `BLAZER_LEDGER=off` is the one switch the book has, and the TUI never
    /// read it: it activated a ledger in every process, so the variable only
    /// worked for the server. `ledger_enabled()` says what the two surfaces
    /// both obey (124, point 1).
    #[test]
    fn the_tui_keeps_no_book_when_the_process_says_off() {
        let _switch = LEDGER_SWITCH.lock().unwrap_or_else(|e| e.into_inner());
        let _book = blazer_common::ledger::activation_lock().blocking_lock();
        let previous_dir = std::env::var("BLAZER_LEDGER_DIR").ok();
        let previous_flag = std::env::var("BLAZER_LEDGER").ok();
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("BLAZER_LEDGER_DIR", dir.path());
        ledger::deactivate();

        std::env::set_var("BLAZER_LEDGER", "off");
        crate::activate_spending_ledger();
        assert!(
            ledger::active().is_none(),
            "BLAZER_LEDGER=off must leave the TUI without a book"
        );

        std::env::remove_var("BLAZER_LEDGER");
        crate::activate_spending_ledger();
        assert_eq!(
            ledger::active().map(|ledger| ledger.dir().to_path_buf()),
            Some(dir.path().to_path_buf()),
            "with nothing said, the book is on and where the variable points"
        );

        ledger::deactivate();
        match previous_flag {
            Some(value) => std::env::set_var("BLAZER_LEDGER", value),
            None => std::env::remove_var("BLAZER_LEDGER"),
        }
        match previous_dir {
            Some(value) => std::env::set_var("BLAZER_LEDGER_DIR", value),
            None => std::env::remove_var("BLAZER_LEDGER_DIR"),
        }
    }
}
