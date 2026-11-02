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
use blazer_common::ledger::{self, Ledger};
use serde_json::json;
use std::collections::HashMap;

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

/// The answer for `since`, from `ledger` (or "off" when there is none).
pub(crate) fn ledger_response(ledger: Option<Ledger>, since: Option<&str>) -> serde_json::Value {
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
    json!({ "enabled": true, "entries": entries, "truncated": truncated })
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

/// What one session has cost so far: the web shows it next to the model.
/// `unpricedCalls` > 0 means the real figure is higher than `costUsd`.
pub(crate) fn session_cost_response(ledger: Option<Ledger>, session_id: &str) -> serde_json::Value {
    let Some(ledger) = ledger else {
        return json!({ "enabled": false });
    };
    let entries: Vec<_> = ledger
        .read_all()
        .into_iter()
        .filter(|e| e.session_id == session_id)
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
}
