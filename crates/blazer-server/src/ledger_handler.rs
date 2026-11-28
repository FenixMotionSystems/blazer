//! `GET /api/ledger?since=YYYY-MM-DD` — what this server has spent.
//!
//! The model calls of the web chat, the coder and every TUI in server mode are
//! made here, so their cost lives in this server's ledger, not on the
//! computer in front of the person. The TUI's cost screen asks for it and adds
//! it to its own. Entries only: ids, times, models, token counts, costs. No
//! prompt or answer text is ever in the ledger.
//!
//! Off unless `BLAZER_LEDGER_DIR` names a directory (see `main`).

use axum::{
    extract::{Path, Query},
    response::IntoResponse,
    Json,
};
use blazer_common::cost::TokenUsage;
use blazer_common::ledger::{self, CostSource, Ledger, LedgerEntry, Modality};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// More than this and the oldest are left out (and `truncated` says so): a
/// response that grows with the years is a response that one day times out.
const MAX_ENTRIES: usize = 100_000;

fn valid_day(day: &str) -> bool {
    let bytes = day.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 4 | 7) || b.is_ascii_digit())
}

/// How many hops above a sub-agent are followed. A sub-agent can launch
/// sub-agents of its own; the cap only stops a damaged sidecar from looping.
const MAX_PARENT_HOPS: usize = 16;

/// A sub-agent's parent as the disk says. Only hits are remembered: a parent
/// never changes once written, but a missing sidecar may simply not be there yet.
fn parent_on_disk_cached(id: &str) -> Option<String> {
    static KNOWN: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Default::default);
    if let Some(parent) = known.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
        return Some(parent.clone());
    }
    let parent = blazer_core::subagent_parent_on_disk(id)?;
    known
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_string(), parent.clone());
    Some(parent)
}

/// child -> parent for every sub-agent session in `entries`, including the
/// hops above it (a sub-agent's parent may itself be a sub-agent). A sub-agent
/// whose parent cannot be read is simply absent: it stays on its own.
fn subagent_parents(
    entries: &[LedgerEntry],
    parent_of: impl Fn(&str) -> Option<String>,
) -> HashMap<String, String> {
    let mut parents: HashMap<String, String> = HashMap::new();
    for entry in entries.iter().filter(|e| e.subagent) {
        let mut current = entry.session_id.clone();
        for _ in 0..MAX_PARENT_HOPS {
            if parents.contains_key(&current) {
                break;
            }
            match parent_of(&current) {
                Some(parent) if parent != current => {
                    parents.insert(current, parent.clone());
                    current = parent;
                }
                _ => break,
            }
        }
    }
    parents
}

/// Whether `id` is `ancestor` or hangs below it in `parents`.
fn descends_from(parents: &HashMap<String, String>, id: &str, ancestor: &str) -> bool {
    let mut current = id;
    for _ in 0..=MAX_PARENT_HOPS {
        if current == ancestor {
            return true;
        }
        match parents.get(current) {
            Some(parent) => current = parent,
            None => return false,
        }
    }
    false
}

/// The answer for `since`, from `ledger` (or "off" when there is none).
pub(crate) fn ledger_response(ledger: Option<Ledger>, since: Option<&str>) -> serde_json::Value {
    ledger_response_with(ledger, since, parent_on_disk_cached)
}

fn ledger_response_with(
    ledger: Option<Ledger>,
    since: Option<&str>,
    parent_of: impl Fn(&str) -> Option<String>,
) -> serde_json::Value {
    let Some(ledger) = ledger else {
        return json!({ "enabled": false, "entries": [], "truncated": false });
    };
    let mut entries = match since {
        Some(day) if valid_day(day) => ledger.read_since(day),
        _ => ledger.read_all(),
    };
    let truncated = entries.len() > MAX_ENTRIES;
    if truncated {
        let skip = entries.len() - MAX_ENTRIES;
        entries.drain(..skip);
    }
    // Each sub-agent call is stamped with the sub-agent's own session id, so
    // without this a client cannot tell whose money it was.
    let subagent_parents = subagent_parents(&entries, parent_of);
    json!({
        "enabled": true,
        "entries": entries,
        "truncated": truncated,
        "subagentParents": subagent_parents,
    })
}

pub(crate) async fn ledger_handler(
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let since = query.get("since").cloned();
    let body =
        tokio::task::spawn_blocking(move || ledger_response(ledger::active(), since.as_deref()))
            .await
            .unwrap_or_else(|_| json!({ "enabled": false, "entries": [], "truncated": false }));
    Json(body)
}

/// What one relayed call finished with: the numbers a ledger line needs. The
/// relay builds it as the stream ends and hands it to [`book_relayed_call`].
pub(crate) struct RelayedCall {
    pub session_id: String,
    pub parent_session: Option<String>,
    pub provider: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub latency_ms: Option<u64>,
}

impl RelayedCall {
    /// The ledger line for this call, priced at this moment. Pure but for the
    /// price lookup, so the shape can be checked without a server.
    pub(crate) fn entry(
        &self,
        price: impl Fn(&str, &str, &TokenUsage) -> (Option<f64>, CostSource),
    ) -> LedgerEntry {
        let usage = TokenUsage {
            input: self.input_tokens,
            output: self.output_tokens,
            cached_input: self.cached_input_tokens,
            cache_write_input: self.cache_write_tokens,
        };
        let (cost_usd, cost_source) = price(&self.provider, &self.model, &usage);
        LedgerEntry {
            id: uuid::Uuid::new_v4().to_string(),
            ts: chrono::Utc::now().to_rfc3339(),
            // The call came from a local surface through this server's relay.
            // Every surface that models its own calls server-side (the web, the
            // coder) books from its own loop, so `tui` here is exact: it is the
            // one that arrives through this door.
            surface: "tui".into(),
            session_id: self.session_id.clone(),
            subagent: self.parent_session.is_some(),
            parent_session: self.parent_session.clone(),
            provider: self.provider.clone(),
            model: self.model.clone(),
            modality: Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: self.input_tokens,
            cached_input_tokens: self.cached_input_tokens,
            cache_write_tokens: self.cache_write_tokens,
            output_tokens: self.output_tokens,
            latency_ms: self.latency_ms,
            cost_usd,
            cost_source,
            cache: None,
        }
    }
}

/// Book one call the relay just made. Does nothing when this server has no
/// ledger: the same rule as everywhere else, so a test or a bare server writes
/// nothing.
pub(crate) fn book_relayed_call(call: RelayedCall) {
    let Some(ledger) = ledger::active() else {
        return;
    };
    let entry =
        call.entry(|provider, model, usage| ledger::price_call_in(None, provider, model, usage));
    if let Err(error) = ledger.append(&entry) {
        tracing::warn!(target: "blazer::ledger", %error, "could not book a relayed call");
    }
}

/// What one session has cost so far: the web shows it next to the model.
/// `unpricedCalls` > 0 means the real figure is higher than `costUsd`.
///
/// The sub-agents launched from the session count as part of it, however deep.
pub(crate) fn session_cost_response(ledger: Option<Ledger>, session_id: &str) -> serde_json::Value {
    session_cost_response_with(ledger, session_id, parent_on_disk_cached)
}

fn session_cost_response_with(
    ledger: Option<Ledger>,
    session_id: &str,
    parent_of: impl Fn(&str) -> Option<String>,
) -> serde_json::Value {
    let Some(ledger) = ledger else {
        return json!({ "enabled": false });
    };
    let all = ledger.read_all();
    let parents = subagent_parents(&all, parent_of);
    let entries: Vec<_> = all
        .into_iter()
        .filter(|e| {
            e.session_id == session_id
                || (e.subagent && descends_from(&parents, &e.session_id, session_id))
        })
        .collect();
    let total = ledger::total(&entries);
    json!({
        "enabled": true,
        "calls": total.calls,
        "costUsd": total.cost_usd,
        "unpricedCalls": total.unpriced_calls,
        "estimatedCalls": total.estimated_calls,
        "inputTokens": total.input_tokens,
        "outputTokens": total.output_tokens,
        "cachedTokens": total.cached_tokens,
    })
}

/// `GET /api/ledger/session/{id}`.
pub(crate) async fn session_cost_handler(Path(session_id): Path<String>) -> impl IntoResponse {
    let body =
        tokio::task::spawn_blocking(move || session_cost_response(ledger::active(), &session_id))
            .await
            .unwrap_or_else(|_| json!({ "enabled": false }));
    Json(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::ledger::{CostSource, LedgerEntry, Modality};

    fn entry(id: &str, day: &str) -> LedgerEntry {
        LedgerEntry {
            id: id.into(),
            ts: format!("{day}T10:00:00Z"),
            surface: "web".into(),
            session_id: "s".into(),
            subagent: false,
            parent_session: None,
            provider: "p".into(),
            model: "m".into(),
            modality: Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: 1,
            cached_input_tokens: None,
            cache_write_tokens: None,
            output_tokens: 1,
            latency_ms: None,
            cost_usd: Some(0.01),
            cost_source: CostSource::Computed,
            cache: None,
        }
    }

    #[test]
    fn a_session_total_counts_only_that_sessions_calls() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&entry("a", "2026-10-01")).unwrap();
        ledger.append(&entry("b", "2026-10-02")).unwrap();
        let mut other = entry("c", "2026-10-02");
        other.session_id = "otra".into();
        ledger.append(&other).unwrap();
        let mut unpriced = entry("d", "2026-10-03");
        unpriced.cost_usd = None;
        ledger.append(&unpriced).unwrap();

        let answer = session_cost_response(Some(ledger), "s");
        assert_eq!(answer["enabled"], true);
        assert_eq!(answer["calls"], 3);
        assert!((answer["costUsd"].as_f64().unwrap() - 0.02).abs() < 1e-9);
        assert_eq!(answer["unpricedCalls"], 1);
    }

    #[test]
    fn a_session_total_without_a_ledger_says_it_is_off() {
        assert_eq!(session_cost_response(None, "s")["enabled"], false);
    }

    #[test]
    fn a_server_without_a_ledger_says_it_is_off() {
        let answer = ledger_response(None, Some("2026-10-01"));
        assert_eq!(answer["enabled"], false);
        assert_eq!(answer["entries"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn since_keeps_only_that_day_onward() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&entry("old", "2026-09-30")).unwrap();
        ledger.append(&entry("new", "2026-10-02")).unwrap();
        let answer = ledger_response(Some(ledger), Some("2026-10-01"));
        let ids: Vec<&str> = answer["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["new"]);
        assert_eq!(answer["enabled"], true);
    }

    #[test]
    fn a_malformed_day_is_not_trusted_and_returns_everything() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&entry("a", "2026-09-30")).unwrap();
        let answer = ledger_response(Some(ledger), Some("../../etc"));
        assert_eq!(answer["entries"].as_array().unwrap().len(), 1);
    }

    fn sub_entry(id: &str, session: &str) -> LedgerEntry {
        let mut e = entry(id, "2026-10-02");
        e.session_id = session.into();
        e.subagent = true;
        e
    }

    fn parents_table(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let table: HashMap<String, String> = pairs
            .iter()
            .map(|(c, p)| (c.to_string(), p.to_string()))
            .collect();
        move |id| table.get(id).cloned()
    }

    #[test]
    fn a_session_total_includes_its_subagents_at_any_depth() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&entry("own", "2026-10-02")).unwrap();
        ledger.append(&sub_entry("child", "sub-1")).unwrap();
        // A sub-agent launched by a sub-agent still belongs to the conversation.
        ledger.append(&sub_entry("grandchild", "sub-2")).unwrap();
        // Another conversation's sub-agent, and one whose parent is unknown.
        ledger.append(&sub_entry("elsewhere", "sub-3")).unwrap();
        ledger.append(&sub_entry("orphan", "sub-4")).unwrap();

        let parent_of = parents_table(&[("sub-1", "s"), ("sub-2", "sub-1"), ("sub-3", "otra")]);
        let answer = session_cost_response_with(Some(ledger), "s", parent_of);
        assert_eq!(answer["calls"], 3);
        assert!((answer["costUsd"].as_f64().unwrap() - 0.03).abs() < 1e-9);
    }

    #[test]
    fn a_sub_agent_session_total_counts_its_own_subtree_only() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&entry("own", "2026-10-02")).unwrap();
        ledger.append(&sub_entry("child", "sub-1")).unwrap();
        ledger.append(&sub_entry("grandchild", "sub-2")).unwrap();
        let parent_of = parents_table(&[("sub-1", "s"), ("sub-2", "sub-1")]);
        let answer = session_cost_response_with(Some(ledger), "sub-1", parent_of);
        assert_eq!(answer["calls"], 2);
    }

    #[test]
    fn a_looping_parent_chain_does_not_hang_or_count() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&sub_entry("a", "sub-1")).unwrap();
        let parent_of = parents_table(&[("sub-1", "sub-2"), ("sub-2", "sub-1")]);
        let answer = session_cost_response_with(Some(ledger), "s", parent_of);
        assert_eq!(answer["calls"], 0);
    }

    #[test]
    fn the_ledger_names_each_subagents_parent_including_the_hops_above() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&entry("own", "2026-10-02")).unwrap();
        ledger.append(&sub_entry("deep", "sub-2")).unwrap();
        ledger.append(&sub_entry("orphan", "sub-9")).unwrap();
        // The intermediate sub-agent made no call of its own.
        let parent_of = parents_table(&[("sub-2", "sub-1"), ("sub-1", "s")]);
        let answer = ledger_response_with(Some(ledger), None, parent_of);
        let parents = answer["subagentParents"].as_object().unwrap();
        assert_eq!(parents["sub-2"], "sub-1");
        assert_eq!(parents["sub-1"], "s");
        assert!(
            !parents.contains_key("sub-9"),
            "an unknown parent is not invented"
        );
        assert!(!parents.contains_key("s"));
        // What the TUI reads is still there.
        assert_eq!(answer["enabled"], true);
        assert_eq!(answer["entries"].as_array().unwrap().len(), 3);
        assert_eq!(answer["truncated"], false);
    }

    // ---- what the relay books -------------------------------------------

    fn relayed(parent: Option<&str>) -> RelayedCall {
        RelayedCall {
            session_id: "sess-7".into(),
            parent_session: parent.map(str::to_string),
            provider: "prima".into(),
            model: "mimo".into(),
            input_tokens: 1_000,
            output_tokens: 100,
            cached_input_tokens: Some(900),
            cache_write_tokens: None,
            latency_ms: Some(1_200),
        }
    }

    /// The exact rate card the test prices with: a known split, so the figure
    /// is the bill and not a maximum.
    fn flat_rates(_provider: &str, _model: &str, _usage: &TokenUsage) -> (Option<f64>, CostSource) {
        (Some(0.25), CostSource::Computed)
    }

    /// A call that goes through the relay is a line in this server's book, with
    /// the surface the ledger expects and the session the caller named.
    #[test]
    fn a_relayed_call_becomes_a_line_in_the_servers_book() {
        let entry = relayed(None).entry(flat_rates);
        assert_eq!(entry.surface, "tui");
        assert_eq!(entry.session_id, "sess-7");
        assert_eq!(entry.modality, Modality::Llm);
        assert_eq!(entry.cost_usd, Some(0.25));
        assert_eq!(entry.cost_source, CostSource::Computed);
        assert_eq!(
            (entry.input_tokens, entry.output_tokens),
            (1_000, 100),
            "the provider's own numbers, not a count of the chunks"
        );
        assert_eq!(entry.cached_input_tokens, Some(900));
        assert!(!entry.subagent);
        assert_eq!(entry.parent_session, None);
    }

    /// A sub-agent's relayed call keeps the parent the caller sent: the server
    /// has none of that machine's session files.
    #[test]
    fn a_relayed_subagent_call_keeps_the_parent_the_caller_named() {
        let entry = relayed(Some("parent-1")).entry(flat_rates);
        assert!(entry.subagent);
        assert_eq!(entry.parent_session.as_deref(), Some("parent-1"));
        assert_eq!(
            entry.session_id, "sess-7",
            "its own session, not the parent's"
        );
    }

    /// Two different calls through the relay are two lines. (The same call
    /// cannot arrive twice: each request is booked once, where it ends.)
    #[test]
    fn two_relayed_calls_are_two_different_lines() {
        let first = relayed(None).entry(flat_rates);
        let second = relayed(None).entry(flat_rates);
        assert_ne!(first.id, second.id, "each call gets its own id");
    }

    /// Booking with no ledger on writes nothing at all — the rule every other
    /// surface follows, so a test or a bare server touches no disk.
    #[test]
    fn booking_with_no_ledger_active_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // The switch is process-wide: hold the shared lock, or another module's
        // test turns the ledger on under us.
        let _switch = futures::executor::block_on(ledger::activation_lock().lock());
        ledger::deactivate();
        book_relayed_call(relayed(None));
        assert!(Ledger::new(dir.path()).read_all().is_empty());
        assert!(ledger::active().is_none());
    }
}
