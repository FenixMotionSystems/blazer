//! `GET /api/ledger?since=YYYY-MM-DD` — what this server has spent.
//!
//! The model calls of the web chat, the coder and every TUI in server mode are
//! made here, so their cost lives in this server's ledger, not on the
//! computer in front of the person. The TUI's cost screen asks for it and adds
//! it to its own. Entries only: ids, times, models, token counts, costs. No
//! prompt or answer text is ever in the ledger.
//!
//! **One book, read per account.** Every line carries the account that paid
//! (`LedgerEntry::user`); a reader gets their own lines and the administrator
//! gets all of them, including the lines written before the field existed,
//! which are the administrator's by definition.
//!
//! On by default, like every book in Blazer: `BLAZER_LEDGER_DIR` says where it
//! lives (`~/.blazer/ledger` otherwise) and only `BLAZER_LEDGER=off` turns it
//! off (see `main`).

use axum::{
    extract::{Path, Query, State},
    response::IntoResponse,
    Json,
};
use blazer_common::cache_diag;
use blazer_common::cost::TokenUsage;
use blazer_common::ledger::{self, CostSource, Ledger, LedgerEntry, Modality};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// More than this and the oldest are left out (and `truncated` says so): a
/// response that grows with the years is a response that one day times out.
const MAX_ENTRIES: usize = 100_000;

/// How many entries one upload may carry. A sync sends what is pending, and a
/// machine that has been in direct mode for months has a lot pending; this is
/// the ceiling that keeps a single body from holding a lock on the book for
/// long, and the sender simply sends another batch.
const MAX_UPLOAD: usize = 20_000;

/// What a reader of the book may see. Explicit on purpose: there is no "no
/// filter" default that a caller can fall into by forgetting a parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    /// The administrator: every line, whoever paid for it.
    Everything,
    /// One account: its own lines only. Lines written before the book kept a
    /// user count as the administrator's, so they are not shown here.
    Only(String),
}

impl Scope {
    /// The scope of the account behind a request. `None` when the request has
    /// no resolvable account (a handler called directly in a test), which is
    /// nobody's view and shows nothing.
    pub(crate) async fn of(accounts: &crate::api_auth::Accounts, headers: &axum::http::HeaderMap) -> Option<Self> {
        let account = crate::api_auth::account_of(accounts, headers).await?;
        Some(if account.role == "admin" {
            Self::Everything
        } else {
            Self::Only(account.username)
        })
    }

    fn allows(&self, entry: &LedgerEntry) -> bool {
        match self {
            Self::Everything => true,
            Self::Only(name) => entry.user.as_deref() == Some(name.as_str()),
        }
    }
}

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
///
/// An entry that carries its own `parent_session` is believed first. That is
/// how a call uploaded from another machine is attributed: this server has none
/// of that machine's `sessions/subagent/*/agent.json`, so the sidecar is not an
/// answer here — the line itself is.
fn subagent_parents(
    entries: &[LedgerEntry],
    parent_of: impl Fn(&str) -> Option<String>,
) -> HashMap<String, String> {
    let mut parents: HashMap<String, String> = HashMap::new();
    let stated = |id: &str| {
        entries
            .iter()
            .find(|e| e.session_id == id && e.parent_session.is_some())
            .and_then(|e| e.parent_session.clone())
    };
    for entry in entries.iter().filter(|e| e.subagent) {
        let mut current = entry.session_id.clone();
        for _ in 0..MAX_PARENT_HOPS {
            if parents.contains_key(&current) {
                break;
            }
            match stated(&current).or_else(|| parent_of(&current)) {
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
pub(crate) fn ledger_response(
    ledger: Option<Ledger>,
    since: Option<&str>,
    scope: &Scope,
) -> serde_json::Value {
    ledger_response_with(ledger, since, scope, parent_on_disk_cached)
}

fn ledger_response_with(
    ledger: Option<Ledger>,
    since: Option<&str>,
    scope: &Scope,
    parent_of: impl Fn(&str) -> Option<String>,
) -> serde_json::Value {
    let Some(ledger) = ledger else {
        return json!({ "enabled": false, "entries": [], "truncated": false });
    };
    let mut entries = match since {
        Some(day) if valid_day(day) => ledger.read_since(day),
        _ => ledger.read_all(),
    };
    // Before the cap, so `truncated` counts what this reader may see.
    entries.retain(|entry| scope.allows(entry));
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
    State(state): State<Arc<crate::AppState>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let since = query.get("since").cloned();
    let scope = Scope::of(&state.accounts, &headers).await;
    let body = tokio::task::spawn_blocking(move || match scope {
        Some(scope) => ledger_response(ledger::active(), since.as_deref(), &scope),
        // No account, no view: the middleware already refused this request,
        // and a handler that somehow got here shows nothing rather than all.
        None => json!({ "enabled": true, "entries": [], "truncated": false }),
    })
    .await
    .unwrap_or_else(|_| json!({ "enabled": false, "entries": [], "truncated": false }));
    Json(body)
}

/// What one relayed call finished with: the numbers a ledger line needs. The
/// relay builds it as the stream ends and hands it to [`book_relayed_call`].
pub(crate) struct RelayedCall {
    pub session_id: String,
    /// The account whose token made the request: the person whose money this
    /// call cost. `None` only when the relay could not tell.
    pub user: Option<String>,
    pub parent_session: Option<String>,
    pub provider: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub latency_ms: Option<u64>,
    /// Where this request's prefix stood next to the conversation's previous
    /// one, computed on this side of the wire (see `relay::relay_cache_note`).
    pub cache: Option<blazer_common::cache_diag::CacheNote>,
    /// What the provider itself said about the cache of this call, when it was
    /// asked for its own diagnosis (lote 89). The other half of the story: the
    /// note above is our side, this one is theirs.
    pub cache_diagnostics: Option<blazer_common::cache_diag::ProviderCacheDiagnostics>,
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
            user: self.user.clone(),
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
            cache: self.cache.clone(),
            cache_diagnostics: self.cache_diagnostics.clone(),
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

/// `POST /api/ledger/entries`: a machine that books its own calls (a TUI in
/// direct mode, a headless host) hands over the ones this server does not have
/// yet.
///
/// The union is by id, so a sender that never saw its answer may retry the
/// same batch for as long as it likes: a call already in the book is skipped
/// and reported in `duplicates`, never added twice. The answer says what was
/// taken, so the sender can move its cursor forward by exactly that much.
pub(crate) async fn upload_entries_handler(
    State(state): State<Arc<crate::AppState>>,
    headers: axum::http::HeaderMap,
    Json(batch): Json<Vec<LedgerEntry>>,
) -> impl IntoResponse {
    let uploader = crate::api_auth::account_of(&state.accounts, &headers).await;
    let answer =
        tokio::task::spawn_blocking(move || upload_entries(ledger::active(), &batch, uploader.as_ref()))
            .await
            .unwrap_or_else(|_| json!({ "enabled": false }));
    Json(answer)
}

/// The body of that answer, given a ledger and a batch. Split out so the union
/// can be checked without a running server.
///
/// Whoever uploads pays for what it uploads: a line that arrives without a user
/// is stamped with the uploader's name, because that is the account whose
/// machine made the call. An administrator may hand over lines that already
/// name someone (a book moved from another machine keeps its owners); anybody
/// else cannot, or they could file their spend on another account.
pub(crate) fn upload_entries(
    ledger: Option<Ledger>,
    batch: &[LedgerEntry],
    uploader: Option<&blazer_common::accounts::Authenticated>,
) -> serde_json::Value {
    let Some(ledger) = ledger else {
        return json!({ "enabled": false, "accepted": 0, "duplicates": 0 });
    };
    let batch: Vec<LedgerEntry> = batch
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            match uploader {
                Some(account) if account.role == "admin" && entry.user.is_some() => {}
                Some(account) => entry.user = Some(account.username.clone()),
                None => {}
            }
            entry
        })
        .collect();
    let batch = batch.as_slice();
    // A batch this large is a client bug, not history: month files are read
    // whole above, and a refusal here is clearer than a long silent wait.
    if batch.len() > MAX_UPLOAD {
        return json!({
            "enabled": true,
            "accepted": 0,
            "duplicates": 0,
            "error": format!("batch of {} is over the {MAX_UPLOAD} limit", batch.len()),
        });
    }
    match ledger.append_new(batch) {
        Ok(accepted) => json!({
            "enabled": true,
            "accepted": accepted,
            "duplicates": batch.len().saturating_sub(accepted),
        }),
        Err(error) => {
            tracing::warn!(target: "blazer::ledger", %error, "could not take an uploaded batch");
            json!({
                "enabled": true,
                "accepted": 0,
                "duplicates": 0,
                "error": error.to_string(),
            })
        }
    }
}

/// What one session has cost so far: the web shows it next to the model.
/// `unpricedCalls` > 0 means the real figure is higher than `costUsd`.
///
/// The sub-agents launched from the session count as part of it, however deep.
pub(crate) fn session_cost_response(
    ledger: Option<Ledger>,
    session_id: &str,
    scope: &Scope,
) -> serde_json::Value {
    session_cost_response_with(ledger, session_id, scope, parent_on_disk_cached)
}

fn session_cost_response_with(
    ledger: Option<Ledger>,
    session_id: &str,
    scope: &Scope,
    parent_of: impl Fn(&str) -> Option<String>,
) -> serde_json::Value {
    let Some(ledger) = ledger else {
        return json!({ "enabled": false });
    };
    let all: Vec<_> = ledger
        .read_all()
        .into_iter()
        .filter(|entry| scope.allows(entry))
        .collect();
    let parents = subagent_parents(&all, parent_of);
    let entries: Vec<_> = all
        .into_iter()
        .filter(|e| {
            e.session_id == session_id
                || (e.subagent && descends_from(&parents, &e.session_id, session_id))
        })
        .collect();
    let total = ledger::total(&entries);
    let last_cache_loss = cache_diag::last_cache_loss(&entries);
    // The holes are named so the card can say which models need a price set
    // by hand; capped so a book full of them still answers small (encargo 269).
    let unpriced_pairs: Vec<String> = ledger::unpriced_pairs(entries.iter())
        .into_iter()
        .take(8)
        .collect();
    json!({
        "enabled": true,
        "calls": total.calls,
        "costUsd": total.cost_usd,
        "unpricedCalls": total.unpriced_calls,
        "subscriptionCalls": total.subscription_calls,
        "unpricedPairs": unpriced_pairs,
        "estimatedCalls": total.estimated_calls,
        "inputTokens": total.input_tokens,
        "outputTokens": total.output_tokens,
        "cachedTokens": total.cached_tokens,
        "lastCacheLoss": last_cache_loss,
    })
}

/// `GET /api/ledger/session/{id}`.
pub(crate) async fn session_cost_handler(
    State(state): State<Arc<crate::AppState>>,
    headers: axum::http::HeaderMap,
    Path(session_id): Path<String>,
) -> impl IntoResponse {
    let scope = Scope::of(&state.accounts, &headers).await;
    let body = tokio::task::spawn_blocking(move || match scope {
        Some(scope) => session_cost_response(ledger::active(), &session_id, &scope),
        None => json!({ "enabled": true }),
    })
    .await
    .unwrap_or_else(|_| json!({ "enabled": false }));
    Json(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::ledger::{CostSource, LedgerEntry, Modality};

    /// The administrator's view: the whole book.
    fn admin() -> Scope {
        Scope::Everything
    }

    /// One account's view.
    fn only(name: &str) -> Scope {
        Scope::Only(name.to_string())
    }

    fn account(name: &str, role: &str) -> blazer_common::accounts::Authenticated {
        blazer_common::accounts::Authenticated {
            username: name.to_string(),
            role: role.to_string(),
        }
    }

    fn entry(id: &str, day: &str) -> LedgerEntry {
        LedgerEntry {
            user: None,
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
            cache_diagnostics: None,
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

        let answer = session_cost_response(Some(ledger), "s", &admin());
        assert_eq!(answer["enabled"], true);
        assert_eq!(answer["calls"], 3);
        assert!((answer["costUsd"].as_f64().unwrap() - 0.02).abs() < 1e-9);
        assert_eq!(answer["unpricedCalls"], 1);
    }

    /// Encargo 269, points 4 and 5: the session's row tells the known zeros
    /// and the subscription calls apart from the real holes, and names the
    /// holes so the card can say which models need a price by hand.
    #[test]
    fn a_session_total_classifies_the_priceless_calls_and_names_the_holes() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut local = entry("a", "2026-10-01");
        local.provider = "local".into();
        local.cost_usd = None;
        ledger.append(&local).unwrap();
        let mut plan = entry("b", "2026-10-01");
        plan.provider = "chatgpt".into();
        plan.cost_usd = None;
        ledger.append(&plan).unwrap();
        let mut free = entry("c", "2026-10-01");
        free.model = "m:free".into();
        free.cost_usd = None;
        ledger.append(&free).unwrap();
        let mut hole = entry("d", "2026-10-01");
        hole.provider = "mistral-1".into();
        hole.model = "mistral-5-flash".into();
        hole.cost_usd = None;
        ledger.append(&hole).unwrap();

        let answer = session_cost_response(Some(ledger), "s", &admin());
        assert_eq!(answer["calls"], 4);
        assert_eq!(answer["unpricedCalls"], 1, "only the real hole: {answer}");
        assert_eq!(answer["subscriptionCalls"], 1, "{answer}");
        assert_eq!(
            answer["unpricedPairs"],
            serde_json::json!(["mistral-1/mistral-5-flash"]),
            "{answer}"
        );
    }

    #[test]
    fn a_session_total_includes_the_last_cache_loss() {
        use blazer_common::cache_diag::{CacheNote, Divergence, ProviderCacheDiagnostics};

        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut before = entry("before", "2026-12-20");
        before.ts = "2026-12-20T14:00:00Z".into();
        before.input_tokens = 10_000;
        before.cached_input_tokens = Some(9_900);
        ledger.append(&before).unwrap();
        let mut loss = entry("loss", "2026-12-20");
        loss.ts = "2026-12-20T14:35:42Z".into();
        loss.input_tokens = 12_000;
        loss.cached_input_tokens = Some(600);
        loss.cache = Some(CacheNote {
            shared_messages: 0,
            total_messages: 8,
            divergence: Some(Divergence::System {
                sections: vec!["memory: project".into()],
            }),
            gap_ms: Some(60_000),
        });
        loss.cache_diagnostics = Some(ProviderCacheDiagnostics {
            kind: "cache_miss".into(),
            reason: Some("input_changed".into()),
            cache_missed_tokens: Some(11_400),
            comparison_reusable_tokens: Some(600),
            cache_write_tokens: None,
        });
        ledger.append(&loss).unwrap();

        let answer = session_cost_response(Some(ledger), "s", &admin());
        assert_eq!(answer["lastCacheLoss"]["ts"], "2026-12-20T14:35:42Z");
        assert_eq!(answer["lastCacheLoss"]["sections"][0], "memory: project");
        assert_eq!(answer["lastCacheLoss"]["rereadTokens"], 11_400);
        assert_eq!(answer["lastCacheLoss"]["rereadTokensEstimated"], false);
    }

    #[test]
    fn a_session_total_without_a_ledger_says_it_is_off() {
        assert_eq!(session_cost_response(None, "s", &admin())["enabled"], false);
    }

    #[test]
    fn a_server_without_a_ledger_says_it_is_off() {
        let answer = ledger_response(None, Some("2026-10-01"), &admin());
        assert_eq!(answer["enabled"], false);
        assert_eq!(answer["entries"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn since_keeps_only_that_day_onward() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&entry("old", "2026-09-30")).unwrap();
        ledger.append(&entry("new", "2026-10-02")).unwrap();
        let answer = ledger_response(Some(ledger), Some("2026-10-01"), &admin());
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
        let answer = ledger_response(Some(ledger), Some("../../etc"), &admin());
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
        let answer = session_cost_response_with(Some(ledger), "s", &admin(), parent_of);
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
        let answer = session_cost_response_with(Some(ledger), "sub-1", &admin(), parent_of);
        assert_eq!(answer["calls"], 2);
    }

    #[test]
    fn a_looping_parent_chain_does_not_hang_or_count() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        ledger.append(&sub_entry("a", "sub-1")).unwrap();
        let parent_of = parents_table(&[("sub-1", "sub-2"), ("sub-2", "sub-1")]);
        let answer = session_cost_response_with(Some(ledger), "s", &admin(), parent_of);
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
        let answer = ledger_response_with(Some(ledger), None, &admin(), parent_of);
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
            user: Some("ana".into()),
            parent_session: parent.map(str::to_string),
            provider: "prima".into(),
            model: "mimo".into(),
            input_tokens: 1_000,
            output_tokens: 100,
            cached_input_tokens: Some(900),
            cache_write_tokens: None,
            latency_ms: Some(1_200),
            cache: None,
            cache_diagnostics: None,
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

    // ---- taking an uploaded batch ---------------------------------------

    /// The same batch twice leaves each call once: a sender that never saw its
    /// answer retries, and the union is by id.
    #[test]
    fn uploading_the_same_batch_twice_adds_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let batch = vec![entry("a", "2026-10-01"), entry("b", "2026-10-02")];

        let first = upload_entries(Some(ledger.clone()), &batch, Some(&account("ana", "admin")));
        assert_eq!(first["accepted"], 2);
        assert_eq!(first["duplicates"], 0);

        let again = upload_entries(Some(ledger.clone()), &batch, Some(&account("ana", "admin")));
        assert_eq!(again["accepted"], 0, "the second upload takes nothing");
        assert_eq!(again["duplicates"], 2);
        assert_eq!(ledger.read_all().len(), 2, "one line per call, once");

        // A retry that overlaps what is already known takes only the new part.
        let mixed = vec![entry("b", "2026-10-02"), entry("c", "2026-10-03")];
        let answer = upload_entries(Some(ledger.clone()), &mixed, Some(&account("ana", "admin")));
        assert_eq!(answer["accepted"], 1);
        assert_eq!(answer["duplicates"], 1);
        assert_eq!(ledger.read_all().len(), 3);
    }

    /// An uploaded sub-agent call keeps the parent it brought: that parent is
    /// what makes «what did this task cost» add up on a server that never saw
    /// the launching machine's session files.
    #[test]
    fn an_uploaded_subagent_call_keeps_its_parent() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut child = entry("child", "2026-10-01");
        child.subagent = true;
        child.session_id = "sub-1".into();
        child.parent_session = Some("parent-1".into());
        upload_entries(Some(ledger.clone()), &[child], Some(&account("ana", "admin")));

        let answer = session_cost_response(Some(ledger), "parent-1", &admin());
        assert_eq!(
            answer["calls"], 1,
            "the parent's total includes the child that arrived by upload"
        );
    }

    /// A server with no ledger says so instead of pretending to have taken it.
    #[test]
    fn uploading_to_a_server_without_a_ledger_says_it_is_off() {
        let answer = upload_entries(None, &[entry("a", "2026-10-01")], None);
        assert_eq!(answer["enabled"], false);
        assert_eq!(answer["accepted"], 0);
    }
    /// Each person's spend is theirs to see: a reader gets the lines that name
    /// them and nothing else, and a line written before the book kept a user
    /// stays with the administrator instead of leaking to whoever asks.
    #[test]
    fn a_non_administrator_sees_only_its_own_lines() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut ana = entry("ana-1", "2026-10-01");
        ana.user = Some("ana".into());
        let mut bob = entry("bob-1", "2026-10-01");
        bob.user = Some("bob".into());
        let legacy = entry("legacy", "2026-09-01");
        for line in [&ana, &bob, &legacy] {
            ledger.append(line).unwrap();
        }

        let answer = ledger_response(Some(ledger), None, &only("ana"));
        let ids: Vec<&str> = answer["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["ana-1"], "only what ana paid for: {answer}");
    }

    /// The administrator keeps the whole book, old anonymous lines included.
    #[test]
    fn the_administrator_sees_the_whole_book() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut ana = entry("ana-1", "2026-10-01");
        ana.user = Some("ana".into());
        let mut bob = entry("bob-1", "2026-10-01");
        bob.user = Some("bob".into());
        let legacy = entry("legacy", "2026-09-01");
        for line in [&ana, &bob, &legacy] {
            ledger.append(line).unwrap();
        }

        let answer = ledger_response(Some(ledger), None, &admin());
        assert_eq!(answer["entries"].as_array().unwrap().len(), 3);
    }

    /// A session total is also a spend figure: another account's calls inside
    /// the same conversation must not be added up for a reader who did not pay.
    #[test]
    fn a_session_total_hides_another_accounts_calls() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut mine = entry("mine", "2026-10-01");
        mine.user = Some("ana".into());
        let mut theirs = entry("theirs", "2026-10-01");
        theirs.user = Some("bob".into());
        for line in [&mine, &theirs] {
            ledger.append(line).unwrap();
        }

        let answer = session_cost_response(Some(ledger.clone()), "s", &only("ana"));
        assert_eq!(answer["calls"], 1);
        let all = session_cost_response(Some(ledger), "s", &admin());
        assert_eq!(all["calls"], 2);
    }

    /// What a machine uploads, its account pays for: a line that arrives
    /// without a user is stamped with the uploader's name.
    #[test]
    fn the_uploader_pays_for_what_it_uploads() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        upload_entries(
            Some(ledger.clone()),
            &[entry("a", "2026-10-01")],
            Some(&account("bob", "user")),
        );

        let answer = ledger_response(Some(ledger), None, &only("bob"));
        assert_eq!(answer["entries"].as_array().unwrap().len(), 1);
        assert_eq!(answer["entries"][0]["user"], "bob");
    }

    /// Anybody could file their spending on someone else's page by naming them
    /// in the batch. Only the administrator may name; everyone else is stamped.
    #[test]
    fn a_non_administrator_cannot_file_spend_under_another_name() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut claimed = entry("a", "2026-10-01");
        claimed.user = Some("ana".into());
        upload_entries(
            Some(ledger.clone()),
            &[claimed],
            Some(&account("bob", "user")),
        );

        let ana = ledger_response(Some(ledger.clone()), None, &only("ana"));
        assert_eq!(
            ana["entries"].as_array().unwrap().len(),
            0,
            "bob's call must not appear on ana's page: {ana}"
        );
        let bob = ledger_response(Some(ledger), None, &only("bob"));
        assert_eq!(bob["entries"].as_array().unwrap().len(), 1);
    }

    /// A book moved from another machine keeps its owners when the
    /// administrator is the one carrying it over.
    #[test]
    fn an_administrator_can_upload_lines_that_name_their_owners() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::new(dir.path());
        let mut bob = entry("b", "2026-10-01");
        bob.user = Some("bob".into());
        upload_entries(
            Some(ledger.clone()),
            &[bob],
            Some(&account("ana", "admin")),
        );

        let bob_view = ledger_response(Some(ledger), None, &only("bob"));
        assert_eq!(bob_view["entries"][0]["user"], "bob");
    }
}
