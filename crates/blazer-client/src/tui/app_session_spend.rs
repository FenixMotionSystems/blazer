//! What this conversation has cost so far, for the header.
//!
//! One number across everything bought in it: language-model calls, images and
//! videos, the sub-agents' calls included. The header used to show the share of
//! a ChatGPT window left — useful only to the people who have one; the money
//! spent is meaningful to everyone. It reads the spending ledger (the same
//! source as `/cost`), at most once a second, and only parses a month file
//! again when the file changed.

use super::*;
use blazer_common::ledger::{self, Modality};
use chrono::Datelike;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionSpend {
    pub usd: f64,
    pub calls: u64,
    /// Calls with no known price: the real total is higher than `usd`.
    pub unpriced: u64,
    /// Calls included in a subscription plan: no per-token price, and not a
    /// hole — the plan already paid for them (encargo 269).
    pub subscription: u64,
    pub image_usd: f64,
    pub video_usd: f64,
}

impl SessionSpend {
    pub fn from_entries<'a>(
        entries: impl IntoIterator<Item = &'a ledger::LedgerEntry>,
        ids: &[String],
    ) -> Self {
        let mut spend = Self::default();
        for entry in entries.into_iter().filter(|e| ids.contains(&e.session_id)) {
            spend.calls += 1;
            match entry.cost_usd {
                Some(usd) => {
                    spend.usd += usd;
                    match entry.modality {
                        Modality::Image => spend.image_usd += usd,
                        Modality::Video => spend.video_usd += usd,
                        // Minutes of audio are a cost like any other; the
                        // header's figure is the one that matters, and voice
                        // has no pane of its own here.
                        Modality::Audio => {}
                        Modality::Llm => {}
                    }
                }
                None => match ledger::unpriced_kind(&entry.provider, &entry.model) {
                    ledger::UnpricedKind::Unknown => spend.unpriced += 1,
                    ledger::UnpricedKind::Subscription => spend.subscription += 1,
                    // Local and `:free` are known zeros (encargo 269): they
                    // add nothing to the sum and are not holes.
                    _ => {}
                },
            }
        }
        spend
    }

    /// The money this conversation has cost, with a trailing `+` when some call
    /// could not be priced (the figure is then a floor). `None` before the first
    /// call and when no call carries a price or a known zero: `money()` would
    /// say `$0.00`, and a zero nobody computed is a claim. A local or `:free`
    /// call IS a known zero (encargo 269), so a fully local conversation
    /// honestly shows `$0.00`; a fully plan-covered one shows nothing.
    pub fn money_text(&self) -> Option<String> {
        if self.calls == 0 {
            return None;
        }
        if self.calls == self.unpriced + self.subscription {
            return None;
        }
        let floor = if self.unpriced > 0 { "+" } else { "" };
        Some(format!("{}{floor}", super::app_spend::money(self.usd)))
    }

    /// `$0.0526`, with a trailing `+` when some call could not be priced
    /// (the figure is then a floor). Nothing before the first call.
    pub fn header_text(&self) -> Option<String> {
        self.money_text()
    }
}

/// Sub-agent sessions in the ledger that descend from `ids` though the TUI
/// has not loaded them (a reopened conversation: its sub-agents live only on
/// disk). `parent_of` reads a sub-agent's parent; `parents` remembers the
/// answers, so each `agent.json` is read once.
pub(super) fn sub_agents_on_disk(
    entries: &[ledger::LedgerEntry],
    ids: &[String],
    parents: &mut std::collections::HashMap<String, Option<String>>,
    parent_of: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for entry in entries.iter().filter(|e| e.subagent) {
        let id = &entry.session_id;
        if ids.contains(id) || found.contains(id) {
            continue;
        }
        let mut current = id.clone();
        for _ in 0..8 {
            let parent = parents
                .entry(current.clone())
                .or_insert_with(|| parent_of(&current))
                .clone();
            match parent {
                Some(p) if ids.contains(&p) || found.contains(&p) => {
                    found.push(id.clone());
                    break;
                }
                Some(p) => current = p,
                None => break,
            }
        }
    }
    found
}

/// Every ledger id one conversation answers to: its own, and those of the
/// sub-agents that descend from it, however deep and whether this TUI loaded
/// them or not.
///
/// The header and `/cost` have to agree on this set. The header learned it on
/// 02-11; the cost screen went on counting only the panels it had open, so a
/// reviewer's calls (4,26 $ against the provider) read as 2,16 $. Duplicates
/// are dropped, so a child the TUI DID load is still counted once.
pub(super) fn ledger_scope(
    mut ids: Vec<String>,
    entries: &[ledger::LedgerEntry],
    parents: &mut std::collections::HashMap<String, Option<String>>,
    parent_of: impl Fn(&str) -> Option<String>,
) -> Vec<String> {
    for id in sub_agents_on_disk(entries, &ids, parents, parent_of) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// The reference moment of the header's window: on the 1st it reaches back
/// over the previous local month, so a conversation that straddles midnight
/// does not lose yesterday's calls (encargo 277).
fn header_window_ref<Tz: chrono::TimeZone>(now: chrono::DateTime<Tz>) -> chrono::DateTime<Tz> {
    if now.day() == 1 {
        now - chrono::Duration::days(1)
    } else {
        now
    }
}

/// The UTC day the header's wide read starts at: a day of margin before the
/// local window, because the ledger files are named by UTC day.
fn header_read_start<Tz: chrono::TimeZone>(now: chrono::DateTime<Tz>) -> String {
    ledger::Period::Month.read_start_day(header_window_ref(now).date_naive())
}

/// The entries of the header's window out of a wide read: the local month,
/// plus the previous local month on the 1st. Each entry counts on the day it
/// has in `zone` — the same filter `/cost` uses (encargo 277).
fn header_window_entries<Tz: chrono::TimeZone>(
    wide: &[ledger::LedgerEntry],
    now: chrono::DateTime<Tz>,
    zone: &Tz,
) -> Vec<ledger::LedgerEntry>
where
    Tz::Offset: std::fmt::Display,
{
    let straddle = now.day() == 1;
    let mut out = ledger::entries_in_period_in_zone(
        wide,
        ledger::Period::Month,
        header_window_ref(now.clone()),
        zone,
    );
    if straddle {
        out.extend(ledger::entries_in_period_in_zone(
            wide,
            ledger::Period::Month,
            now,
            zone,
        ));
    }
    out
}

#[derive(Default)]
pub(super) struct SpendCache {
    refreshed: Option<Instant>,
    ids: Vec<String>,
    value: SessionSpend,
    /// The server's side of the ledger, when the TUI is talking to one.
    /// /cost merged it since it exists; the header kept reading only this
    /// computer's files, so a server-side session showed $0.00+ while the
    /// real spend sat one keypress away (2026-10-21).
    server: std::sync::Arc<std::sync::Mutex<super::app_cost_modal::ServerLedger>>,
    /// Last server fetch, so a once-a-second refresh does not hammer it.
    server_fetched: Option<Instant>,
    /// Sub-agent → parent, read from disk once (see `sub_agents_on_disk`).
    parents: std::collections::HashMap<String, Option<String>>,
}

impl App {
    /// Every ledger id the active conversation answers to: its own, and those
    /// of the sub-agents that descend from it.
    ///
    /// Only the conversation's own id — what the agent was built with and
    /// what the ledger writes — never the panel key. A session opened from
    /// the picker has both equal, and `/new` mints a new conversation inside
    /// that same panel: the key stayed pointing at the one before, and the
    /// header went on charging its calls to a conversation that had just
    /// started (03-11, $0.860 in a fresh one).
    pub(super) fn conversation_ledger_ids(&self) -> Vec<String> {
        let Some(root) = self.sub_agent_parent_session_id() else {
            return Vec::new();
        };
        let current = self
            .sessions
            .get(&root)
            .and_then(|s| s.session.as_ref())
            .map(|s| s.id.clone());
        let mut ids = Vec::new();
        for key in self.sessions.keys() {
            if self.top_level_session_key(key) != Some(root.clone()) {
                continue;
            }
            // The panel of a sub-agent of the conversation before /new.
            let launched_in = self.sessions[key].launched_in_conversation.as_ref();
            if launched_in.is_some() && launched_in != current.as_ref() {
                continue;
            }
            let Some(id) = self.sessions[key].session.as_ref().map(|s| s.id.clone()) else {
                continue;
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        ids
    }

    /// Called once per frame; does real work at most once a second.
    pub(super) fn refresh_session_spend(&mut self) {
        let now = Instant::now();
        let ids = self.conversation_ledger_ids();
        let fresh = self
            .spend_cache
            .refreshed
            .is_some_and(|at| now.duration_since(at) < REFRESH);
        if fresh && self.spend_cache.ids == ids {
            return;
        }
        let Some(active) = ledger::active() else {
            self.spend_cache.refreshed = Some(now);
            self.spend_cache.ids = ids;
            self.spend_cache.value = SessionSpend::default();
            return;
        };
        // The header's window is the local month, plus the previous local
        // month on the 1st. The ledger files are named by UTC day, so the
        // read starts a day before the window and each entry counts on the
        // day it has locally — the same filter `/cost` uses (encargo 277).
        let clock = chrono::Local::now();
        let read_from = header_read_start(clock);
        // Ask the server for its side now and then; merge whatever it has.
        if self.resolved_connection_mode_snapshot() == "server" {
            let url = self.resolved_server_url_snapshot();
            if !url.trim().is_empty() {
                let due = self
                    .spend_cache
                    .server_fetched
                    .is_none_or(|at| now.duration_since(at) > Duration::from_secs(60));
                if due {
                    self.spend_cache.server_fetched = Some(now);
                    super::app_cost_modal::fetch_server_spend(
                        url,
                        self.spend_cache.server.clone(),
                        read_from.clone(),
                    );
                }
            }
        }
        let wide = active.read_since(&read_from);
        let server = self
            .spend_cache
            .server
            .lock()
            .map(|g| g.entries.clone())
            .unwrap_or_default();
        let local = header_window_entries(&wide, clock, &chrono::Local);
        let server = header_window_entries(&server, clock, &chrono::Local);
        let merged = super::app_cost_modal::merge_entries(&local, &server);
        let counted = ledger_scope(
            ids.clone(),
            &merged,
            &mut self.spend_cache.parents,
            blazer_core::subagent_parent_on_disk,
        );
        let value = SessionSpend::from_entries(merged.iter(), &counted);
        self.spend_cache.refreshed = Some(now);
        self.spend_cache.ids = ids;
        self.spend_cache.value = value;
    }

    /// The ledger ids the active conversation answers to, sub-agents included.
    /// `/cost` reads this instead of inventing its own narrower set.
    pub(super) fn conversation_ledger_scope(
        &mut self,
        entries: &[ledger::LedgerEntry],
    ) -> Vec<String> {
        let ids = self.conversation_ledger_ids();
        ledger_scope(
            ids,
            entries,
            &mut self.spend_cache.parents,
            blazer_core::subagent_parent_on_disk,
        )
    }

    #[cfg(test)]
    pub(super) fn set_session_spend_for_tests(&mut self, value: SessionSpend) {
        self.spend_cache.refreshed = Some(Instant::now());
        self.spend_cache.ids = self.conversation_ledger_ids();
        self.spend_cache.value = value;
    }

    pub(super) fn session_spend(&self) -> &SessionSpend {
        &self.spend_cache.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::ledger::{CostSource, LedgerEntry};

    fn entry(session: &str, modality: Modality, cost: Option<f64>) -> LedgerEntry {
        LedgerEntry {
            user: None,
            id: format!("{session}-{modality:?}-{cost:?}"),
            ts: "2026-10-03T10:00:00Z".into(),
            surface: "tui".into(),
            session_id: session.into(),
            subagent: false,
            parent_session: None,
            provider: "p".into(),
            model: "m".into(),
            modality,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: 0,
            cached_input_tokens: None,
            cache_write_tokens: None,
            output_tokens: 0,
            latency_ms: None,
            cost_usd: cost,
            cost_source: CostSource::Computed,
            cache: None,
            cache_diagnostics: None,
        }
    }

    #[test]
    fn the_total_adds_language_images_and_video_of_this_conversation_only() {
        let entries = vec![
            entry("mine", Modality::Llm, Some(0.02)),
            entry("mine", Modality::Image, Some(0.04)),
            entry("sub", Modality::Video, Some(0.50)),
            entry("someone-else", Modality::Llm, Some(9.0)),
        ];
        let spend = SessionSpend::from_entries(&entries, &["mine".into(), "sub".into()]);
        assert!((spend.usd - 0.56).abs() < 1e-9);
        assert_eq!(spend.calls, 3);
        assert!((spend.image_usd - 0.04).abs() < 1e-9 && (spend.video_usd - 0.50).abs() < 1e-9);
    }

    #[test]
    fn an_unpriced_call_makes_the_figure_a_floor() {
        let entries = vec![
            entry("mine", Modality::Llm, Some(0.02)),
            entry("mine", Modality::Llm, None),
        ];
        let spend = SessionSpend::from_entries(&entries, &["mine".into()]);
        assert_eq!(spend.header_text().as_deref(), Some("$0.0200+"));
    }

    /// Encargo 269, point 4: local and `:free` calls are known zeros and
    /// plan-covered calls are their own count — the header stops treating
    /// them as holes.
    #[test]
    fn local_free_and_subscription_calls_are_not_holes_in_the_header() {
        let mut local = entry("mine", Modality::Llm, None);
        local.provider = "local".into();
        let mut free = entry("mine", Modality::Llm, None);
        free.model = "m:free".into();
        let mut plan = entry("mine", Modality::Llm, None);
        plan.provider = "chatgpt".into();
        let entries = vec![
            entry("mine", Modality::Llm, Some(0.02)),
            local.clone(),
            free,
            plan.clone(),
        ];
        let spend = SessionSpend::from_entries(&entries, &["mine".into()]);
        assert_eq!(spend.calls, 4);
        assert_eq!(spend.unpriced, 0, "no real hole here");
        assert_eq!(spend.subscription, 1);
        assert_eq!(
            spend.header_text().as_deref(),
            Some("$0.0200"),
            "no floor mark without a hole"
        );

        // A conversation that is nothing but local calls honestly shows $0.00.
        let only_local = SessionSpend::from_entries(&[local], &["mine".into()]);
        assert_eq!(only_local.header_text().as_deref(), Some("$0.00"));
        // ...and one that is nothing but plan-covered shows no figure at all.
        let only_plan = SessionSpend::from_entries(&[plan], &["mine".into()]);
        assert_eq!(only_plan.header_text(), None);
    }

    #[test]
    fn before_the_first_call_the_header_shows_nothing() {
        assert_eq!(SessionSpend::default().header_text(), None);
    }

    #[test]
    fn a_sub_agent_the_tui_did_not_load_still_counts() {
        // 02-11: a reopened conversation showed $0.49; its six sub-agents
        // ($0.61) were in the ledger but not loaded in the TUI, so not counted.
        let mut child = entry("child", Modality::Llm, Some(0.61));
        child.subagent = true;
        let mut grandchild = entry("grandchild", Modality::Llm, Some(0.10));
        grandchild.subagent = true;
        let mut stranger = entry("stranger", Modality::Llm, Some(5.0));
        stranger.subagent = true;
        let entries = vec![
            entry("mine", Modality::Llm, Some(0.49)),
            child,
            grandchild,
            stranger,
        ];
        let parent_of = |id: &str| match id {
            "child" => Some("mine".to_string()),
            "grandchild" => Some("child".to_string()),
            "stranger" => Some("someone-else".to_string()),
            _ => None,
        };
        let mut parents = std::collections::HashMap::new();
        let mut ids = vec!["mine".to_string()];
        ids.extend(sub_agents_on_disk(&entries, &ids, &mut parents, parent_of));
        let spend = SessionSpend::from_entries(&entries, &ids);
        assert!((spend.usd - 1.20).abs() < 1e-9, "{}", spend.usd);
    }

    /// `/cost` and the header must answer with the same ids: the conversation,
    /// plus every sub-agent below it however deep, loaded in this TUI or not.
    /// A reviewer's calls (4,26 $ against the provider) read as 2,16 $ in the
    /// cost screen because it counted only the panels it had open.
    #[test]
    fn the_cost_screen_and_the_header_count_the_same_calls() {
        let mut child = entry("child", Modality::Llm, Some(2.10));
        child.subagent = true;
        let mut deep = entry("deep", Modality::Llm, Some(0.05));
        deep.subagent = true;
        let mut stranger = entry("stranger", Modality::Llm, Some(9.0));
        stranger.subagent = true;
        let entries = vec![
            entry("mine", Modality::Llm, Some(0.49)),
            child,
            deep,
            stranger,
        ];
        let parent_of = |id: &str| match id {
            "child" => Some("mine".to_string()),
            "deep" => Some("child".to_string()),
            "stranger" => Some("someone-else".to_string()),
            _ => None,
        };

        let mut parents = std::collections::HashMap::new();
        let scope = ledger_scope(vec!["mine".to_string()], &entries, &mut parents, parent_of);
        assert_eq!(
            scope,
            vec!["mine".to_string(), "child".to_string(), "deep".to_string()],
            "the conversation and its subtree, and nobody else"
        );
        let total = SessionSpend::from_entries(&entries, &scope);
        assert!((total.usd - 2.64).abs() < 1e-9, "{}", total.usd);
        assert_eq!(total.calls, 3);
    }

    /// A child the TUI DID load is already in the scope: adding it again must
    /// not count its calls twice.
    #[test]
    fn a_loaded_child_is_counted_once() {
        let mut child = entry("child", Modality::Llm, Some(1.00));
        child.subagent = true;
        let entries = vec![entry("mine", Modality::Llm, Some(0.10)), child];
        let parent_of = |id: &str| (id == "child").then(|| "mine".to_string());

        let mut parents = std::collections::HashMap::new();
        let scope = ledger_scope(
            vec!["mine".to_string(), "child".to_string()],
            &entries,
            &mut parents,
            parent_of,
        );
        assert_eq!(scope, vec!["mine".to_string(), "child".to_string()]);
        let total = SessionSpend::from_entries(&entries, &scope);
        assert!((total.usd - 1.10).abs() < 1e-9, "{}", total.usd);
    }

    fn app_showing(conversation: &str) -> App {
        let mut app = App::default();
        let mut state = crate::tui::session_state::TuiSessionState::new(conversation.to_string());
        state.session = Some(blazer_core::SessionIndexEntry {
            id: conversation.to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-11-03T00:00:00Z".into(),
            last_updated: "2026-11-03T00:00:00Z".into(),
        });
        app.sessions.insert(conversation.to_string(), state);
        app.active_session_id = Some(conversation.to_string());
        app
    }

    #[test]
    fn a_new_conversation_does_not_keep_the_previous_ones_bill() {
        // 03-11: after /new the header still read $0.86 of the conversation
        // before. A conversation opened from the picker has its panel key and
        // its ledger id equal, and /new mints the new conversation inside that
        // same panel without touching the key — so the old id, which is what
        // the ledger wrote, went on matching every call.
        let mut app = app_showing("previous-conversation");
        assert_eq!(
            app.conversation_ledger_ids(),
            vec!["previous-conversation".to_string()]
        );

        app.active_session_mut()
            .and_then(|s| s.session.as_mut())
            .expect("the conversation")
            .id = "new-conversation".to_string();

        let ids = app.conversation_ledger_ids();
        let spent = vec![entry("previous-conversation", Modality::Llm, Some(0.86))];
        assert_eq!(
            SessionSpend::from_entries(&spent, &ids).header_text(),
            None,
            "a fresh conversation starts at zero, ids={ids:?}"
        );
    }

    // The panels of the old sub-agents stay open after /new, under the same
    // panel key: they must not go on billing the conversation that replaced
    // the one that launched them (review, 04-11).
    #[test]
    fn a_new_conversation_does_not_keep_the_old_sub_agents_bill() {
        let mut app = app_showing("previous");
        let panel = app.active_session_id.clone().unwrap();
        let added = |session_id: &str| AgentMessage::SwarmMemberAdded {
            session_id: session_id.to_string(),
            agent_type: "coder".to_string(),
            objective: "algo".to_string(),
            name: None,
            label: None,
        };
        app.handle_session_agent_message(&panel, added("old-child"));
        assert!(app
            .conversation_ledger_ids()
            .contains(&"old-child".to_string()));

        app.active_session_mut()
            .and_then(|s| s.session.as_mut())
            .expect("the conversation")
            .id = "new".to_string();
        app.handle_session_agent_message(&panel, added("new-child"));

        let ids = app.conversation_ledger_ids();
        assert!(!ids.contains(&"old-child".to_string()), "{ids:?}");
        assert!(ids.contains(&"new-child".to_string()), "{ids:?}");
    }

    #[test]
    fn a_free_conversation_shows_zero_and_not_nothing() {
        let entries = vec![entry("mine", Modality::Llm, Some(0.0))];
        let spend = SessionSpend::from_entries(&entries, &["mine".into()]);
        assert_eq!(spend.header_text().as_deref(), Some("$0.00"));
    }

    /// Lote 204: the help of `/usage` promises that a model without a tariff
    /// comes out with no money figure, not with an invented `0,00 $`. A
    /// conversation where **no** call has a price is exactly that case: the
    /// floor of an empty sum is not a figure.
    #[test]
    fn a_conversation_where_no_call_has_a_price_shows_no_figure() {
        let entries = vec![
            entry("mine", Modality::Llm, None),
            entry("mine", Modality::Llm, None),
        ];
        let spend = SessionSpend::from_entries(&entries, &["mine".into()]);
        assert_eq!((spend.calls, spend.unpriced), (2, 2));
        assert_eq!(
            spend.money_text(),
            None,
            "nothing was priced, so `$0.00+` is a number nobody computed"
        );
        assert_eq!(spend.header_text(), None);
    }

    /// One ledger line with a chosen timestamp, for the window tests.
    fn entry_at(id: &str, ts: &str) -> LedgerEntry {
        LedgerEntry {
            id: id.into(),
            ts: ts.into(),
            ..entry("mine", Modality::Llm, Some(0.01))
        }
    }

    /// Encargo 277: the header's month is the LOCAL one. In +01:00 a call
    /// stamped 23:30Z on November 30th already belongs to December 1st, and
    /// one stamped 22:30Z still to November 30th — reading the UTC month file
    /// would lose the first and count the second.
    #[test]
    fn the_header_window_counts_each_call_on_its_local_month() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        // Mid-month: no straddle, the window is December only.
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-15T12:00:00+01:00")
            .unwrap()
            .with_timezone(&zone);
        let wide = vec![
            entry_at("dec-late", "2026-11-30T23:30:00Z"),
            entry_at("nov-early", "2026-11-30T22:30:00Z"),
            entry_at("dec", "2026-12-14T12:00:00Z"),
            entry_at("future", "2026-12-15T23:30:00Z"),
        ];
        let window = header_window_entries(&wide, now, &zone);
        let ids: Vec<&str> = window.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["dec-late", "dec"], "window: {ids:?}");
        assert_eq!(header_read_start(now), "2026-11-30");
    }

    /// On the 1st the window reaches back over the previous local month: a
    /// conversation that straddles midnight must not lose yesterday's calls.
    #[test]
    fn the_header_window_reaches_back_on_the_first() {
        let zone = chrono::FixedOffset::east_opt(3600).unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-01T00:30:00+01:00")
            .unwrap()
            .with_timezone(&zone);
        let wide = vec![
            entry_at("oct", "2026-10-15T10:00:00Z"),
            entry_at("nov", "2026-11-15T10:00:00Z"),
            entry_at("nov-early", "2026-11-30T22:30:00Z"),
            entry_at("dec-late", "2026-11-30T23:30:00Z"),
            entry_at("future", "2026-12-01T23:30:00Z"),
        ];
        let window = header_window_entries(&wide, now, &zone);
        let ids: Vec<&str> = window.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["nov", "nov-early", "dec-late"],
            "window: {ids:?}"
        );
        assert_eq!(header_read_start(now), "2026-10-31");
    }
}
