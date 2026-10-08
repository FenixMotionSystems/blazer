//! The web chat's `run.*` contract (design §7,
//! `docs/superpowers/specs/2026-08-03-snippet-runner-design.md`).
//!
//! Snippets execute in the DEDICATED snippet runner (another blazer-runner
//! instance) — never on this host, never through the agent's workspace exec.
//! This module owns: the WS message family, the per-connection run registry,
//! forwarding to the runner over HTTP, and the output gate that keeps a
//! flooding snippet from starving the chat that shares this connection's
//! single unbounded send queue.
//!
//! These types live here and not in blazer-common's protocol.rs because the
//! web mirrors the protocol by hand and the dotted type names
//! (`run.start`, …) do not fit that file's snake_case enum convention.

use axum::extract::ws::Message as WsMessage;
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

const MAX_RUNS_PER_CONNECTION: usize = 4;
const MAX_STDIN_BYTES: usize = 8 * 1024;
const MAX_CODE_BYTES: usize = 256 * 1024;
const RUNNER_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Bytes a single run may push into the shared WS queue per flush window.
/// The queue is unbounded and shared with chat tokens: this is what keeps a
/// `while True: print()` from starving the conversation — by RATE, because a
/// total cap alone still lets a flood pile into the queue at full speed.
pub const FLUSH_WINDOW: Duration = Duration::from_millis(50);
pub const FLUSH_BUDGET_BYTES: usize = 64 * 1024;
/// Total output kept per run (design §5). Beyond this, output is dropped and
/// the run's exit message reports `truncated: true`.
pub const TOTAL_CAP_BYTES: usize = 1024 * 1024;

pub const DROP_MARKER: &str = "\n[output dropped: rate limit]\n";
pub const TRUNC_MARKER: &str = "\n[output truncated at 1048576 bytes]\n";

// ---------------------------------------------------------------------------
// Contract messages (client → server)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub enum RunRequest {
    #[serde(rename = "run.start")]
    Start {
        id: String,
        session_id: Option<String>,
        lang: String,
        code: String,
        timeout_s: Option<u64>,
    },
    #[serde(rename = "run.stdin")]
    Stdin { id: String, data: String },
    #[serde(rename = "run.stop")]
    Stop { id: String },
    #[serde(rename = "run.reset")]
    Reset {
        id: String,
        session_id: Option<String>,
        lang: Option<String>,
    },
}

/// Cheap routing peek for the read loop: is this text a run.* message?
pub fn is_run_message(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("type")?.as_str().map(|s| s.starts_with("run.")))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

pub struct SnippetRunConfig {
    /// Base URL of the DEDICATED snippet runner. None → every run.start is
    /// answered `run.rejected` with reason `unavailable`, and the web keeps
    /// using its in-browser engines. This is a real, exercised state — the
    /// single-binary deployment has no runner.
    pub runner_url: Option<String>,
}

impl SnippetRunConfig {
    pub fn from_env() -> Self {
        let runner_url = std::env::var("BLAZER_SNIPPET_RUNNER_URL")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_string())
            .filter(|v| !v.is_empty());
        Self { runner_url }
    }
}

// ---------------------------------------------------------------------------
// Per-connection run registry
// ---------------------------------------------------------------------------

struct RunHandle {
    cancel: CancellationToken,
}

#[derive(Default)]
pub struct RunRegistry {
    runs: HashMap<String, RunHandle>,
}

impl RunRegistry {
    pub fn live_count(&self) -> usize {
        self.runs.len()
    }

    fn register(&mut self, id: &str) -> Option<CancellationToken> {
        if self.runs.len() >= MAX_RUNS_PER_CONNECTION || self.runs.contains_key(id) {
            return None;
        }
        let cancel = CancellationToken::new();
        self.runs.insert(
            id.to_string(),
            RunHandle {
                cancel: cancel.clone(),
            },
        );
        Some(cancel)
    }

    fn finish(&mut self, id: &str) {
        self.runs.remove(id);
    }

    /// Cancel every live run (client disconnected). Runner-side processes die
    /// on their own: the runner notices the broken stream.
    pub fn cancel_all(&mut self) {
        for (_, h) in self.runs.drain() {
            h.cancel.cancel();
        }
    }
}

// ---------------------------------------------------------------------------
// Output gate — the anti-starvation piece (design §6)
// ---------------------------------------------------------------------------

/// Buffers run output and releases it on a fixed cadence with a per-window
/// budget: a flooding run reaches the shared WS queue at most
/// FLUSH_BUDGET_BYTES per FLUSH_WINDOW, leaving the queue responsive for chat
/// messages. Excess within a window is DROPPED with a marker (not deferred —
/// deferring would let latency grow without bound); excess past the total cap
/// is dropped with the truncation marker.
#[derive(Default)]
pub struct OutputGate {
    pending_out: String,
    pending_err: String,
    total_sent: usize,
    truncated: bool,
    dropped: bool,
}

impl OutputGate {
    pub fn offer(&mut self, is_err: bool, data: &str) {
        if self.truncated {
            return;
        }
        let pending = self.pending_out.len() + self.pending_err.len();
        // Bound the buffer itself: at most a few windows' budget of backlog.
        // Anything beyond is dropped immediately (marker added at flush).
        let room = (TOTAL_CAP_BYTES - self.total_sent.min(TOTAL_CAP_BYTES))
            .min(FLUSH_BUDGET_BYTES * 4)
            .saturating_sub(pending);
        let take = room.min(data.len());
        if take < data.len() {
            self.dropped = true;
        }
        let target = if is_err {
            &mut self.pending_err
        } else {
            &mut self.pending_out
        };
        target.push_str(&data[..take]);
    }

    /// Called once per FLUSH_WINDOW. Returns the (is_err, text) chunks to
    /// send, bounded by the window budget plus markers.
    pub fn flush(&mut self) -> Vec<(bool, String)> {
        let mut out = Vec::new();
        let mut budget = FLUSH_BUDGET_BYTES;
        let remaining_cap = TOTAL_CAP_BYTES.saturating_sub(self.total_sent);
        budget = budget.min(remaining_cap);

        for is_err in [false, true] {
            // stdout first, then stderr — each labelled with ITS stream.
            let pending = if is_err {
                &mut self.pending_err
            } else {
                &mut self.pending_out
            };
            let take = budget.min(pending.len());
            if take > 0 {
                let chunk: String = pending.drain(..take).collect();
                self.total_sent += chunk.len();
                budget -= chunk.len();
                out.push((is_err, chunk));
            }
            // Whatever did not fit is DROPPED, not kept for the next window.
            if !pending.is_empty() {
                pending.clear();
                self.dropped = true;
                out.push((is_err, DROP_MARKER.to_string()));
            }
        }

        if self.total_sent >= TOTAL_CAP_BYTES && !self.truncated {
            self.truncated = true;
            self.pending_out.clear();
            self.pending_err.clear();
            out.push((false, TRUNC_MARKER.to_string()));
        }
        out
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// True when ANY output was lost — rate-dropped or cap-truncated. This is
    /// what `run.exit.truncated` reports: a flood that never reaches the 1
    /// MiB total cap still lost output to the rate limiter, and the client
    /// deserves to know.
    pub fn output_was_lost(&self) -> bool {
        self.truncated || self.dropped
    }
}

// ---------------------------------------------------------------------------
// Outgoing helpers
// ---------------------------------------------------------------------------

fn send(tx: &UnboundedSender<WsMessage>, value: serde_json::Value) {
    if let Ok(text) = serde_json::to_string(&value) {
        let _ = tx.send(WsMessage::Text(text.into()));
    }
}

fn reject(tx: &UnboundedSender<WsMessage>, id: &str, reason: &str) {
    send(
        tx,
        serde_json::json!({ "type": "run.rejected", "id": id, "reason": reason }),
    );
}

// ---------------------------------------------------------------------------
// Entry points used by the /ws/chat socket loop
// ---------------------------------------------------------------------------

/// Send `run.langs` right after connect. Empty list when the snippet runner
/// is not configured or not answering — the web reads that as "browser
/// engines only".
pub async fn send_langs(cfg: &SnippetRunConfig, tx: &UnboundedSender<WsMessage>) {
    let langs = fetch_langs(cfg).await.unwrap_or_default();
    send(
        tx,
        serde_json::json!({ "type": "run.langs", "langs": langs }),
    );
}

async fn fetch_langs(cfg: &SnippetRunConfig) -> Option<Vec<String>> {
    let base = cfg.runner_url.as_ref()?;
    let client = reqwest::Client::builder()
        .timeout(RUNNER_REQUEST_TIMEOUT)
        .build()
        .ok()?;
    let mut req = client.get(format!("{base}/snippet/langs"));
    if let Some(token) = blazer_common::runner_auth::token_from_env() {
        req = req.bearer_auth(token);
    }
    let body: serde_json::Value = req.send().await.ok()?.json().await.ok()?;
    let langs = body
        .get("langs")?
        .as_array()?
        .iter()
        .filter_map(|l| l.as_str().map(String::from))
        .collect();
    Some(langs)
}

/// Handle one run.* message. Network I/O only happens in spawned tasks (or
/// not at all when the runner is unavailable), so the read loop never stalls.
pub async fn handle(
    text: &str,
    cfg: &SnippetRunConfig,
    registry: &mut RunRegistry,
    tx: &UnboundedSender<WsMessage>,
) {
    let msg = match serde_json::from_str::<RunRequest>(text) {
        Ok(m) => m,
        Err(_) => return, // not ours after all (or malformed); the normal path ignores it
    };
    match msg {
        RunRequest::Start {
            id,
            session_id: _,
            lang,
            code,
            timeout_s,
        } => start_run(cfg, registry, tx, id, lang, code, timeout_s).await,
        RunRequest::Stdin { id, data } => {
            if data.len() > MAX_STDIN_BYTES {
                return; // bounded, like the output; oversized input is dropped
            }
            if registry.runs.contains_key(&id) {
                if let Some(base) = &cfg.runner_url {
                    let url = format!("{base}/snippet/stdin");
                    let body = serde_json::json!({ "run_id": id, "data": data });
                    tokio::spawn(async move {
                        let _ = post_json(&url, &body).await;
                    });
                }
            }
        }
        RunRequest::Stop { id } => {
            if let Some(handle) = registry.runs.remove(&id) {
                // Cancelling settles the client exactly once: the forwarder
                // task sees the token and emits the final run.exit itself.
                handle.cancel.cancel();
                if let Some(base) = &cfg.runner_url {
                    let url = format!("{base}/snippet/stop");
                    let body = serde_json::json!({ "run_id": id });
                    tokio::spawn(async move {
                        let _ = post_json(&url, &body).await;
                    });
                }
            }
        }
        RunRequest::Reset { id, .. } => {
            // v1: every run is already a fresh one-shot environment, so reset
            // is trivially satisfied. Acknowledge it so the client UI settles.
            send(tx, serde_json::json!({ "type": "run.accepted", "id": id }));
        }
    }
}

/// Cancel all live runs of this connection (socket closed).
pub async fn shutdown(registry: RunRegistry) {
    let mut registry = registry;
    registry.cancel_all();
}

async fn post_json(
    url: &str,
    body: &serde_json::Value,
) -> Result<reqwest::Response, reqwest::Error> {
    let client = reqwest::Client::builder()
        .timeout(RUNNER_REQUEST_TIMEOUT)
        .build()?;
    let mut req = client.post(url).json(body);
    if let Some(token) = blazer_common::runner_auth::token_from_env() {
        req = req.bearer_auth(token);
    }
    req.send().await
}

async fn start_run(
    cfg: &SnippetRunConfig,
    registry: &mut RunRegistry,
    tx: &UnboundedSender<WsMessage>,
    id: String,
    lang: String,
    code: String,
    timeout_s: Option<u64>,
) {
    if !["python", "bash", "node", "lua"].contains(&lang.as_str()) {
        reject(tx, &id, "lang");
        return;
    }
    if code.is_empty() || code.len() > MAX_CODE_BYTES {
        send(
            tx,
            serde_json::json!({
                "type": "run.rejected", "id": id, "reason": "lang",
                "detail": format!("code empty or exceeds {MAX_CODE_BYTES} bytes"),
            }),
        );
        return;
    }
    let Some(cancel) = registry.register(&id) else {
        reject(tx, &id, "rate");
        return;
    };
    let Some(base) = cfg.runner_url.clone() else {
        registry.finish(&id);
        reject(tx, &id, "unavailable");
        return;
    };

    let tx = tx.clone();
    tokio::spawn(async move {
        let body = serde_json::json!({
            "run_id": id, "lang": lang, "code": code, "timeout_s": timeout_s,
        });
        let url = format!("{base}/snippet/exec");
        let client = match reqwest::Client::builder().build() {
            Ok(c) => c,
            Err(_) => {
                reject(&tx, &id, "unavailable");
                return;
            }
        };
        let mut req = client.post(&url).json(&body);
        if let Some(token) = blazer_common::runner_auth::token_from_env() {
            req = req.bearer_auth(token);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(_) => {
                reject(&tx, &id, "unavailable");
                return;
            }
        };
        if resp.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE {
            reject(&tx, &id, "busy");
            return;
        }
        if !resp.status().is_success() {
            reject(&tx, &id, "unavailable");
            return;
        }
        send(&tx, serde_json::json!({ "type": "run.accepted", "id": id }));
        forward_runner_stream(resp, &id, &tx, cancel).await;
    });
}

/// A parsed line of the runner's NDJSON stream.
#[derive(Debug, PartialEq)]
enum ParsedEvent {
    Out(String),
    Err(String),
    Exit {
        code: Option<i64>,
        elapsed_ms: u64,
        stopped: bool,
    },
}

/// Read the runner's NDJSON stream and forward it through the output gate on
/// the flush cadence. Ends with `run.exit` (always exactly one).
async fn forward_runner_stream(
    resp: reqwest::Response,
    id: &str,
    tx: &UnboundedSender<WsMessage>,
    cancel: CancellationToken,
) {
    use futures::StreamExt;
    let (ev_tx, ev_rx) = tokio::sync::mpsc::channel::<ParsedEvent>(64);
    tokio::spawn(async move {
        let mut buffer = String::new();
        let mut stream = resp.bytes_stream();
        while let Some(item) = stream.next().await {
            let Ok(bytes) = item else { break };
            buffer.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(pos) = buffer.find('\n') {
                let line: String = buffer.drain(..=pos).collect();
                let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                    continue;
                };
                let ev = if v.get("exit").is_some() {
                    ParsedEvent::Exit {
                        code: v.get("code").and_then(|c| c.as_i64()),
                        elapsed_ms: v.get("elapsed_ms").and_then(|e| e.as_u64()).unwrap_or(0),
                        stopped: v.get("stopped").and_then(|s| s.as_bool()).unwrap_or(false),
                    }
                } else if let (Some(s), Some(d)) = (v.get("s"), v.get("d")) {
                    if s.as_str() == Some("err") {
                        ParsedEvent::Err(d.as_str().unwrap_or("").to_string())
                    } else {
                        ParsedEvent::Out(d.as_str().unwrap_or("").to_string())
                    }
                } else {
                    continue;
                };
                if ev_tx.send(ev).await.is_err() {
                    return;
                }
            }
        }
    });
    pump_events(ev_rx, id, tx.clone(), cancel).await;
}

/// The gated forwarding loop. Separated from the HTTP plumbing so tests can
/// drive it with a plain channel — the anti-starvation property is proven
/// here, not argued.
async fn pump_events(
    mut events: tokio::sync::mpsc::Receiver<ParsedEvent>,
    id: &str,
    tx: UnboundedSender<WsMessage>,
    cancel: CancellationToken,
) {
    let mut gate = OutputGate::default();
    let mut exit: Option<ParsedEvent> = None;
    let mut ticker = tokio::time::interval(FLUSH_WINDOW);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                for (is_err, chunk) in gate.flush() {
                    emit_chunk(&tx, id, is_err, &chunk);
                }
            }
            item = events.recv() => {
                match item {
                    Some(ParsedEvent::Exit { .. }) => {
                        exit = item;
                        break;
                    }
                    Some(ParsedEvent::Out(d)) => gate.offer(false, &d),
                    Some(ParsedEvent::Err(d)) => gate.offer(true, &d),
                    None => break, // runner stream ended without an exit line
                }
            }
        }
    }

    for (is_err, chunk) in gate.flush() {
        emit_chunk(&tx, id, is_err, &chunk);
    }
    let (code, elapsed_ms, stopped) = match exit {
        Some(ParsedEvent::Exit {
            code,
            elapsed_ms,
            stopped,
        }) => (code, elapsed_ms, stopped),
        _ => (None, 0, cancel.is_cancelled()),
    };
    send(
        &tx,
        serde_json::json!({
            "type": "run.exit", "id": id,
            "code": code, "elapsed_ms": elapsed_ms,
            "truncated": gate.output_was_lost(), "stopped": stopped,
        }),
    );
}

fn emit_chunk(tx: &UnboundedSender<WsMessage>, id: &str, is_err: bool, text: &str) {
    let kind = if is_err { "run.stderr" } else { "run.stdout" };
    send(
        tx,
        serde_json::json!({ "type": kind, "id": id, "data": text }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(rx: &mut tokio::sync::mpsc::UnboundedReceiver<WsMessage>) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        while let Ok(WsMessage::Text(t)) = rx.try_recv() {
            out.push(serde_json::from_str::<serde_json::Value>(&t).unwrap());
        }
        out
    }

    // --- contract serde ---

    #[test]
    fn parses_dotted_run_messages() {
        let start: RunRequest = serde_json::from_str(
            r#"{"type":"run.start","id":"a1","session_id":"s","lang":"python","code":"print(1)","timeout_s":10}"#,
        )
        .unwrap();
        assert!(matches!(
            start,
            RunRequest::Start { ref id, ref lang, timeout_s: Some(10), .. }
                if id == "a1" && lang == "python"
        ));
        let stop: RunRequest = serde_json::from_str(r#"{"type":"run.stop","id":"a1"}"#).unwrap();
        assert!(matches!(stop, RunRequest::Stop { ref id } if id == "a1"));
        let stdin: RunRequest =
            serde_json::from_str(r#"{"type":"run.stdin","id":"a1","data":"5\n"}"#).unwrap();
        assert!(matches!(stdin, RunRequest::Stdin { ref data, .. } if data == "5\n"));
        let reset: RunRequest = serde_json::from_str(
            r#"{"type":"run.reset","id":"a1","session_id":"s","lang":"python"}"#,
        )
        .unwrap();
        assert!(matches!(reset, RunRequest::Reset { .. }));
    }

    #[test]
    fn is_run_message_peek() {
        assert!(is_run_message(r#"{"type":"run.start","id":"x"}"#));
        assert!(!is_run_message(r#"{"type":"message","content":"hi"}"#));
        assert!(!is_run_message("not json"));
    }

    // --- output gate (sync logic) ---

    #[test]
    fn gate_releases_at_most_one_budget_per_window() {
        let mut gate = OutputGate::default();
        let big = "x".repeat(FLUSH_BUDGET_BYTES * 4);
        gate.offer(false, &big);
        let first: Vec<(bool, String)> = gate.flush();
        let sent: usize = first.iter().map(|(_, c)| c.len()).sum();
        assert!(sent <= FLUSH_BUDGET_BYTES + DROP_MARKER.len());
        assert!(first.iter().any(|(_, c)| c.contains("dropped")));
        // Dropped, not deferred: the next window has nothing to send.
        assert!(gate.flush().is_empty());
    }

    #[test]
    fn gate_total_cap_truncates_and_stops() {
        let mut gate = OutputGate::default();
        // Feed well past the total cap through many windows.
        for _ in 0..40 {
            gate.offer(false, &"y".repeat(FLUSH_BUDGET_BYTES));
            gate.flush();
        }
        assert!(gate.truncated());
        // Past the cap nothing more is accepted.
        gate.offer(false, "more");
        assert!(gate.flush().is_empty());
    }

    #[test]
    fn gate_passes_small_output_untouched() {
        let mut gate = OutputGate::default();
        gate.offer(false, "hello");
        gate.offer(true, "warn");
        let out = gate.flush();
        assert_eq!(out.len(), 2);
        assert!(out.iter().any(|(e, c)| !e && c == "hello"));
        assert!(out.iter().any(|(e, c)| *e && c == "warn"));
        assert!(!gate.truncated());
    }

    // --- anti-starvation, proven on the async pump ---

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flooding_run_cannot_starve_the_shared_queue() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();
        let (ev_tx, ev_rx) = tokio::sync::mpsc::channel::<ParsedEvent>(8);
        let cancel = CancellationToken::new();
        let pump = tokio::spawn(pump_events(ev_rx, "flood", tx.clone(), cancel));

        // Producer floods 4 MiB as fast as the channel allows, then exits.
        let producer = tokio::spawn(async move {
            for _ in 0..1024 {
                if ev_tx
                    .send(ParsedEvent::Out("z".repeat(4096)))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let _ = ev_tx
                .send(ParsedEvent::Exit {
                    code: Some(0),
                    elapsed_ms: 1,
                    stopped: false,
                })
                .await;
        });

        // Measure what reaches the queue during the FIRST two windows.
        tokio::time::sleep(FLUSH_WINDOW * 2 + Duration::from_millis(100)).await;
        let early = collect(&mut rx);
        let early_bytes: usize = early
            .iter()
            .filter(|v| v["type"] == "run.stdout" || v["type"] == "run.stderr")
            .map(|v| v["data"].as_str().unwrap_or("").len())
            .sum();
        assert!(
            early_bytes <= (FLUSH_BUDGET_BYTES + DROP_MARKER.len()) * 3,
            "the flood enqueued {early_bytes} bytes in two windows — the queue would balloon"
        );

        pump.await.unwrap();
        producer.await.unwrap();
        let rest = collect(&mut rx);
        let all = [early, rest].concat();
        // Exactly one exit, flagged truncated, and the total stayed bounded.
        let exits: Vec<_> = all.iter().filter(|v| v["type"] == "run.exit").collect();
        assert_eq!(exits.len(), 1);
        assert_eq!(exits[0]["truncated"], true);
        let total: usize = all
            .iter()
            .filter(|v| v["type"] == "run.stdout")
            .map(|v| v["data"].as_str().unwrap_or("").len())
            .sum();
        assert!(total <= TOTAL_CAP_BYTES + DROP_MARKER.len() + TRUNC_MARKER.len());
    }

    // --- registry / rejections ---

    #[tokio::test]
    async fn start_without_runner_is_rejected_unavailable() {
        let cfg = SnippetRunConfig { runner_url: None };
        let mut registry = RunRegistry::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();
        handle(
            r#"{"type":"run.start","id":"r1","lang":"python","code":"print(1)"}"#,
            &cfg,
            &mut registry,
            &tx,
        )
        .await;
        let msgs = collect(&mut rx);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0]["type"], "run.rejected");
        assert_eq!(msgs[0]["reason"], "unavailable");
    }

    #[tokio::test]
    async fn fifth_concurrent_run_is_rate_rejected() {
        let cfg = SnippetRunConfig { runner_url: None };
        let mut registry = RunRegistry::default();
        for i in 0..MAX_RUNS_PER_CONNECTION {
            assert!(registry.register(&format!("r{i}")).is_some());
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();
        handle(
            r#"{"type":"run.start","id":"r9","lang":"python","code":"print(1)"}"#,
            &cfg,
            &mut registry,
            &tx,
        )
        .await;
        let msgs = collect(&mut rx);
        assert_eq!(msgs[0]["reason"], "rate");
    }

    #[tokio::test]
    async fn stop_cancels_the_live_run_token() {
        let mut registry = RunRegistry::default();
        let token = registry.register("r1").unwrap();
        let cfg = SnippetRunConfig { runner_url: None };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();
        handle(r#"{"type":"run.stop","id":"r1"}"#, &cfg, &mut registry, &tx).await;
        assert!(token.is_cancelled());
        assert_eq!(registry.live_count(), 0);
    }

    #[tokio::test]
    async fn reset_is_accepted_as_a_noop_in_v1() {
        let cfg = SnippetRunConfig { runner_url: None };
        let mut registry = RunRegistry::default();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<WsMessage>();
        handle(
            r#"{"type":"run.reset","id":"r1","lang":"python"}"#,
            &cfg,
            &mut registry,
            &tx,
        )
        .await;
        let msgs = collect(&mut rx);
        assert_eq!(msgs[0]["type"], "run.accepted");
    }
}
