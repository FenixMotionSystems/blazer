// events.rs — event mailbox for the Nexus envelope (contracts/EVENTS.md).
//
// Endpoints:
//   POST   /api/events           — store one event (the server assigns the id)
//   GET    /api/events           — read events (?since=<id>&limit=<n>)
//   GET    /api/events/stream    — SSE feed, with Last-Event-ID recovery
//
// Storage: one JSONL file in the server's data directory (the one that holds
// the sessions), holding the last 5.000 events or 30 days, whichever comes
// first. Pruned on write. Events are ordered by `ts`; ids are UUIDv7, so they
// are unique and sortable (`evt_` + 32 hex chars).

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tracing::warn;

/// One event is never bigger than this (the API rejects larger bodies with 413).
pub(crate) const MAX_EVENT_BYTES: usize = 64 * 1024;

/// Retention: the newest of these survive, whichever limit comes first.
const MAX_EVENTS: usize = 5_000;
const MAX_AGE_DAYS: i64 = 30;
/// Pruned rows tolerated on file before one rewrite brings it back to the
/// retained set: keeps a mailbox at capacity at one line per POST.
const COMPACT_AFTER: usize = 256;

/// How many events a read returns when the caller does not say.
const DEFAULT_LIMIT: usize = 100;
/// The most a single read may ask for.
const MAX_LIMIT: usize = 500;

/// A `: heartbeat` comment goes out this often, so Android and the proxies in
/// between never see the connection as idle.
pub(crate) const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(25);

/// The severities of the Nexus envelope (`contracts/EVENTS.md`, «Severity»).
pub(crate) const SEVERITIES: [&str; 7] = [
    "debug",
    "info",
    "success",
    "attention",
    "warning",
    "error",
    "critical",
];

/// What `entity` points at: `{ "kind": "pull_request", "id": "owner/repo#N" }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEntity {
    pub kind: String,
    pub id: String,
}

/// The stored event: the Nexus envelope plus the server-assigned id and `ts`.
///
/// The client envelope (`PublishEventRequest` in client-app) carries
/// neither `id` nor `ts`: both come from the server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    /// Server-assigned, sortable (UUIDv7). Clients never set it.
    #[serde(default)]
    pub id: String,
    /// Server clock, RFC3339 (`2026-06-04T14:32:00Z`). Clients never set it.
    #[serde(default)]
    pub ts: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub module: String,
    #[serde(rename = "type", default)]
    pub event_type: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity: Option<EventEntity>,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// Parse and validate a posted envelope. Required: `source`, `module`, `type`
/// and `title`; `severity` defaults to `info` and must be one of the list when
/// given. `id` and `ts` are the server's to assign — whatever a client sends
/// for them is dropped, so a spoofed id can never reorder the mailbox.
pub(crate) fn parse_event(raw: &[u8]) -> Result<Event, String> {
    let value: serde_json::Value =
        serde_json::from_slice(raw).map_err(|e| format!("invalid JSON: {e}"))?;
    let body = value
        .as_object()
        .ok_or_else(|| "the event must be a JSON object".to_string())?;
    for field in ["source", "module", "type", "title"] {
        match body.get(field).and_then(|v| v.as_str()) {
            Some(text) if !text.trim().is_empty() => {}
            Some(_) => return Err(format!("field `{field}` must not be empty")),
            None => return Err(format!("missing required field: {field}")),
        }
    }
    match body.get("severity") {
        None => {}
        Some(serde_json::Value::String(severity)) if SEVERITIES.contains(&severity.as_str()) => {}
        Some(serde_json::Value::String(severity)) => {
            return Err(format!(
                "invalid severity `{severity}`: expected one of {}",
                SEVERITIES.join(", ")
            ))
        }
        Some(_) => return Err("severity must be a string".to_string()),
    }
    let mut event: Event =
        serde_json::from_value(value).map_err(|e| format!("invalid event: {e}"))?;
    event.id.clear();
    event.ts.clear();
    if event.severity.is_empty() {
        event.severity = "info".to_string();
    }
    if event.payload.is_null() {
        event.payload = serde_json::json!({});
    }
    Ok(event)
}

/// Where the mailbox lives: the server data directory, the same one that holds
/// the sessions (see `sessions_dir` in main).
pub(crate) fn events_file(config: &crate::config::Config) -> PathBuf {
    crate::sessions_dir(config).join("events.jsonl")
}

/// The mailbox: the retained events plus the JSONL file they live in. Every
/// write goes through the one mutex — the server is async and multi-threaded,
/// and a lost or interleaved write would corrupt the log for everyone. Each
/// stored event also goes out on `tx`, to the open SSE streams.
pub struct EventStore {
    path: PathBuf,
    inner: Mutex<Inner>,
    tx: tokio::sync::broadcast::Sender<Arc<Event>>,
}

struct Inner {
    /// Ordered by (`ts`, `id`).
    events: Vec<Arc<Event>>,
    /// Last id handed out, as its UUIDv7 integer. Keeps ids strictly
    /// increasing even within the same millisecond, so "posterior a id" holds.
    last_id: u128,
    /// Pruned rows still on file since the last rewrite: the slack that keeps
    /// appends cheap (see `COMPACT_AFTER`).
    retired: usize,
}

impl EventStore {
    /// Open (or create) the mailbox at `path`, loading what is already there.
    pub(crate) fn open(path: PathBuf) -> Self {
        let mut events = load(&path);
        if prune(&mut events) {
            rewrite_file(&path, &events);
        }
        let last_id = events
            .iter()
            .filter_map(|e| id_number(&e.id))
            .max()
            .unwrap_or(0);
        let (tx, _) = tokio::sync::broadcast::channel(256);
        Self {
            path,
            inner: Mutex::new(Inner {
                events,
                last_id,
                retired: 0,
            }),
            tx,
        }
    }

    /// Store one event: the server stamps `ts` and assigns the id, keeps the
    /// mailbox ordered, prunes it, appends to the JSONL and broadcasts it to
    /// the live streams.
    pub(crate) fn append(&self, mut event: Event) -> Arc<Event> {
        let mut inner = self.inner.lock().unwrap();
        let next = uuid::Uuid::now_v7().as_u128().max(inner.last_id + 1);
        inner.last_id = next;
        event.id = format!("evt_{}", uuid::Uuid::from_u128(next).simple());
        event.ts = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let event = Arc::new(event);

        let idx = inner.events.partition_point(|stored| {
            (stored.ts.as_str(), stored.id.as_str()) <= (event.ts.as_str(), event.id.as_str())
        });
        inner.events.insert(idx, Arc::clone(&event));
        let before = inner.events.len();
        prune(&mut inner.events);
        append_line(&self.path, &event);
        // The file keeps pruned rows as slack instead of being rewritten on
        // every POST: at capacity that would rewrite the whole 5.000-line log
        // per event. When the slack piles up, one rewrite brings it back.
        inner.retired += before - inner.events.len();
        if inner.retired >= COMPACT_AFTER {
            rewrite_file(&self.path, &inner.events);
            inner.retired = 0;
        }
        // To the live streams while still holding the lock: broadcast delivery
        // order must match id order, or a slower writer's event is dropped by
        // the stream's `id <= last` filter forever. send() does not block.
        // Nobody listening is not an error.
        let _ = self.tx.send(Arc::clone(&event));
        drop(inner);
        event
    }

    /// A live feed of the events as they are stored.
    pub(crate) fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Arc<Event>> {
        self.tx.subscribe()
    }

    /// The events after `since` (exclusive), in order. Without `since`, the
    /// most recent `limit`. An id that is no longer around (pruned away, or a
    /// resync) gets everything still retained: better a duplicate the client
    /// drops by id than a gap it never learns about.
    pub(crate) fn events_after(&self, since: Option<&str>, limit: usize) -> Vec<Arc<Event>> {
        let inner = self.inner.lock().unwrap();
        match since.filter(|id| !id.is_empty()) {
            Some(id) => {
                let start = match inner.events.iter().position(|e| e.id == id) {
                    Some(pos) => pos + 1,
                    None => 0,
                };
                inner.events[start..].iter().take(limit).cloned().collect()
            }
            None => {
                let start = inner.events.len().saturating_sub(limit);
                inner.events[start..].to_vec()
            }
        }
    }
}

/// `evt_<32 hex>` → its UUIDv7 number, for monotonic id assignment.
fn id_number(id: &str) -> Option<u128> {
    u128::from_str_radix(id.strip_prefix("evt_")?, 16).ok()
}

/// Retention: only the last [`MAX_EVENTS`] events and the last
/// [`MAX_AGE_DAYS`] days are kept, whichever comes first. `true` when
/// something was dropped.
fn prune(events: &mut Vec<Arc<Event>>) -> bool {
    let before = events.len();
    events.retain(|e| within_age(&e.ts));
    let overflow = events.len().saturating_sub(MAX_EVENTS);
    if overflow > 0 {
        events.drain(..overflow);
    }
    before != events.len()
}

/// Is `ts` inside the retention window? An unparseable `ts` has no age to
/// judge it by, so it stays (the count cap still applies).
fn within_age(ts: &str) -> bool {
    match chrono::DateTime::parse_from_rfc3339(ts) {
        Ok(parsed) => parsed >= chrono::Utc::now() - chrono::Duration::days(MAX_AGE_DAYS),
        Err(_) => true,
    }
}

/// `?limit=` — defaulted and capped, never trusted as sent.
fn parse_limit(query: &std::collections::HashMap<String, String>) -> Result<usize, String> {
    match query.get("limit") {
        None => Ok(DEFAULT_LIMIT),
        Some(raw) => raw
            .parse::<usize>()
            .map(|n| n.min(MAX_LIMIT))
            .map_err(|_| format!("invalid limit `{raw}`")),
    }
}

/// The events routes, wired to `store`. `main` merges this into the protected
/// router (next to /api/ledger), so it inherits the same bearer-token auth.
pub(crate) fn router<S>(store: Arc<EventStore>) -> axum::Router<S> {
    use axum::extract::DefaultBodyLimit;
    use axum::routing::{get, post};
    axum::Router::new()
        .route(
            "/api/events",
            post(create_event_handler)
                .get(list_events_handler)
                // One event, 64 KB at most: a bigger body is refused before the
                // handler even reads it.
                .layer(DefaultBodyLimit::max(MAX_EVENT_BYTES)),
        )
        .route("/api/events/stream", get(stream_events_handler))
        .with_state(store)
}

fn error(status: axum::http::StatusCode, message: &str) -> axum::response::Response {
    use axum::response::IntoResponse;
    (status, axum::Json(serde_json::json!({ "error": message }))).into_response()
}

/// `POST /api/events` — validate the Nexus envelope, store it (the server
/// assigns the id), answer 201 with the saved event.
pub(crate) async fn create_event_handler(
    State(store): State<Arc<EventStore>>,
    body: axum::body::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if body.len() > MAX_EVENT_BYTES {
        return error(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "event is bigger than 64 KB",
        );
    }
    let event = match parse_event(&body) {
        Ok(event) => event,
        Err(message) => return error(axum::http::StatusCode::BAD_REQUEST, &message),
    };
    let saved = store.append(event);
    (axum::http::StatusCode::CREATED, axum::Json(saved.as_ref())).into_response()
}

/// `GET /api/events?since=<id>&limit=<n>` — the events after `since`, in
/// order; without `since`, the newest `limit` ones (100 by default).
pub(crate) async fn list_events_handler(
    State(store): State<Arc<EventStore>>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let limit = match parse_limit(&query) {
        Ok(limit) => limit,
        Err(message) => return error(axum::http::StatusCode::BAD_REQUEST, &message),
    };
    let since = query
        .get("since")
        .map(String::as_str)
        .filter(|s| !s.is_empty());
    let stored = store.events_after(since, limit);
    let events: Vec<&Event> = stored.iter().map(|e| e.as_ref()).collect();
    axum::Json(serde_json::json!({ "events": events })).into_response()
}

/// `GET /api/events/stream` — SSE. Each event goes out as `id: <id>` plus
/// `data: <json>`; `Last-Event-ID` (or `?last_event_id=`) replays what the
/// client missed before catching up live, and a `: heartbeat` comment keeps
/// the connection from being cut as idle.
pub(crate) async fn stream_events_handler(
    State(store): State<Arc<EventStore>>,
    headers: axum::http::HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> axum::response::sse::Sse<
    impl futures::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>> + Send,
> {
    let last_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or_else(|| query.get("last_event_id").cloned())
        .filter(|id| !id.is_empty());
    axum::response::sse::Sse::new(event_stream(store, last_id, HEARTBEAT))
}

/// The frames of one stream: what `last_id` missed first, then live events,
/// with a heartbeat comment whenever `heartbeat` passes without one.
pub(crate) fn event_stream(
    store: Arc<EventStore>,
    last_id: Option<String>,
    heartbeat: std::time::Duration,
) -> impl futures::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>
       + Send
       + 'static {
    // Subscribe before taking the pending snapshot: an event that lands in
    // between shows up in both and the `id <= last` filter drops the overlap.
    // The other order would leave a hole that nothing ever fills.
    let rx = store.subscribe();
    let pending: std::collections::VecDeque<Arc<Event>> =
        store.events_after(last_id.as_deref(), usize::MAX).into();
    // The first tick of an interval fires at once; start one beat out instead.
    let beats = tokio::time::interval_at(tokio::time::Instant::now() + heartbeat, heartbeat);
    futures::stream::unfold(
        // The dedupe cursor tracks what THIS connection has sent, never the
        // client's Last-Event-ID: a bogus id must not mute the stream forever.
        (store, pending, rx, beats, None::<String>),
        |(store, mut pending, mut rx, mut beats, mut sent)| async move {
            loop {
                if let Some(event) = pending.pop_front() {
                    sent = Some(event.id.clone());
                    return Some((Ok(sse_frame(&event)), (store, pending, rx, beats, sent)));
                }
                tokio::select! {
                    item = rx.recv() => match item {
                        Ok(event) => {
                            // A frame replayed just now must not go out twice.
                            if sent.as_deref().is_some_and(|last| event.id.as_str() <= last) {
                                continue;
                            }
                            sent = Some(event.id.clone());
                            return Some((Ok(sse_frame(&event)), (store, pending, rx, beats, sent)));
                        }
                        // Fell behind the channel: refill from the mailbox, so
                        // the client sees a gap only if it is not listening.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            pending = store.events_after(sent.as_deref(), usize::MAX).into();
                            continue;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                    },
                    _ = beats.tick() => {
                        let beat = axum::response::sse::Event::default().comment("heartbeat");
                        return Some((Ok(beat), (store, pending, rx, beats, sent)));
                    }
                }
            }
        },
    )
}

/// One event as one SSE frame: `id: <id>` plus `data: <json>`.
fn sse_frame(event: &Event) -> axum::response::sse::Event {
    let json = serde_json::to_string(event).unwrap_or_default();
    axum::response::sse::Event::default()
        .id(event.id.clone())
        .data(json)
}

fn append_line(path: &std::path::Path, event: &Event) {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        Ok(mut file) => {
            let line = serde_json::to_string(event).unwrap_or_default();
            if let Err(e) = writeln!(file, "{line}") {
                warn!(
                    "cannot append event {} to {}: {}",
                    event.id,
                    path.display(),
                    e
                );
            }
        }
        Err(e) => warn!("cannot open {}: {}", path.display(), e),
    }
}

/// Rewrite the whole log pruned (and only then): keeping the file and the
/// retained set in step is what makes the next reload see what readers see.
fn rewrite_file(path: &std::path::Path, events: &[Arc<Event>]) {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let mut text = String::new();
    for event in events {
        text.push_str(&serde_json::to_string(event).unwrap_or_default());
        text.push('\n');
    }
    match std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)) {
        Ok(()) => {}
        Err(e) => warn!("cannot rewrite {}: {}", path.display(), e),
    }
}

/// Load the JSONL back, ordered. A corrupt line is skipped, not fatal: the
/// mailbox must come up even if one write was torn by a crash.
fn load(path: &std::path::Path) -> Vec<Arc<Event>> {
    // Read as bytes and skip broken lines one by one: a crash that tore a
    // multibyte character mid-write must cost that line, not the whole mailbox.
    let mut events: Vec<Arc<Event>> = match std::fs::read(path) {
        Ok(bytes) => bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|line| {
                let Ok(text) = std::str::from_utf8(line) else {
                    warn!("skipping non-UTF-8 event line in {}", path.display());
                    return None;
                };
                if text.trim().is_empty() {
                    return None;
                }
                match serde_json::from_str::<Event>(text) {
                    Ok(event) => Some(Arc::new(event)),
                    Err(e) => {
                        warn!("skipping malformed event in {}: {}", path.display(), e);
                        None
                    }
                }
            })
            .collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            warn!("cannot read {}: {}", path.display(), e);
            Vec::new()
        }
    };
    events.sort_by(|a, b| (a.ts.as_str(), a.id.as_str()).cmp(&(b.ts.as_str(), b.id.as_str())));
    events
}

/// The notice a command killed by the executor's memory watchdog leaves in the
/// inbox (decision 2026-12-11, 18.4). The turn already carries the error in the
/// chat; this is what reaches a phone that is not looking at that chat, in both
/// languages every screen of Blazer speaks. `title` stays the English sentence,
/// which is what a client that knows no better shows.
pub(crate) fn command_killed_by_memory_event(tool: &str) -> Event {
    let title_es = format!("El vigilante de memoria paró una orden ({tool})");
    let title_en = format!("The memory watchdog stopped a command ({tool})");
    Event {
        id: String::new(),
        ts: String::new(),
        source: "blazer-server".to_string(),
        module: "runner".to_string(),
        event_type: "runner.command_killed".to_string(),
        severity: "warning".to_string(),
        title: title_en.clone(),
        summary: Some(
            "The machine was short of memory, so the biggest command in the jail was killed to \
             keep it alive. Nothing else was touched; the same command can be run again once \
             there is room."
                .to_string(),
        ),
        entity: Some(EventEntity {
            kind: "tool".to_string(),
            id: tool.to_string(),
        }),
        payload: serde_json::json!({
            "tool": tool,
            "reason": "out_of_memory",
            "title": { "es": title_es, "en": title_en },
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> serde_json::Value {
        serde_json::json!({
            // The client envelope (`PublishEventRequest` in client-app):
            // no `id`, no `ts` — the server stamps both.
            "source": "example-bot",
            "module": "bot",
            "type": "github.pr.opened",
            "severity": "info",
            "title": "PR nueva",
            "summary": "FenixMotionSystems/blazer#12",
            "entity": { "kind": "pull_request", "id": "FenixMotionSystems/blazer#12" },
            "payload": { "url": "https://github.com/FenixMotionSystems/blazer/pull/12" }
        })
    }

    /// A blank stored event, for building the log by hand in tests.
    fn empty_event() -> Event {
        Event {
            id: String::new(),
            ts: String::new(),
            source: String::new(),
            module: String::new(),
            event_type: String::new(),
            severity: String::new(),
            title: String::new(),
            summary: None,
            entity: None,
            payload: serde_json::json!({}),
        }
    }

    #[test]
    fn a_complete_envelope_parses() {
        let event = parse_event(envelope().to_string().as_bytes()).unwrap();
        assert_eq!(event.source, "example-bot");
        assert_eq!(event.module, "bot");
        assert_eq!(event.event_type, "github.pr.opened");
        assert_eq!(event.severity, "info");
        assert_eq!(event.title, "PR nueva");
        assert_eq!(event.entity.unwrap().id, "FenixMotionSystems/blazer#12");
        assert_eq!(
            event.payload["url"],
            "https://github.com/FenixMotionSystems/blazer/pull/12"
        );
    }

    #[test]
    fn every_required_field_is_enforced() {
        for field in ["source", "module", "type", "title"] {
            let mut body = envelope();
            body.as_object_mut().unwrap().remove(field);
            let err = parse_event(body.to_string().as_bytes()).unwrap_err();
            assert!(err.contains(field), "missing {field}: {err}");
        }
    }

    #[test]
    fn ts_and_id_are_not_the_clients_to_send() {
        let mut body = envelope();
        body["ts"] = serde_json::json!("1999-01-01T00:00:00Z");
        body["id"] = serde_json::json!("evt_spoofed");
        let event = parse_event(body.to_string().as_bytes()).unwrap();
        assert!(event.ts.is_empty(), "the server stamps ts");
        assert!(event.id.is_empty(), "the server assigns the id");
    }

    #[test]
    fn a_missing_severity_is_info() {
        let mut body = envelope();
        body.as_object_mut().unwrap().remove("severity");
        let event = parse_event(body.to_string().as_bytes()).unwrap();
        assert_eq!(event.severity, "info");
    }

    #[test]
    fn debug_is_a_valid_severity() {
        let mut body = envelope();
        body["severity"] = serde_json::json!("debug");
        let event = parse_event(body.to_string().as_bytes()).unwrap();
        assert_eq!(event.severity, "debug");
    }

    #[test]
    fn an_empty_required_field_is_rejected() {
        let mut body = envelope();
        body["title"] = serde_json::json!("   ");
        let err = parse_event(body.to_string().as_bytes()).unwrap_err();
        assert!(err.contains("title"), "{err}");
    }

    #[test]
    fn an_unknown_severity_is_rejected() {
        let mut body = envelope();
        body["severity"] = serde_json::json!("nuclear");
        let err = parse_event(body.to_string().as_bytes()).unwrap_err();
        assert!(err.contains("severity"), "{err}");
    }

    fn store_in(dir: &std::path::Path) -> EventStore {
        EventStore::open(dir.join("events.jsonl"))
    }

    #[test]
    fn ids_are_unique_and_sortable() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let ids: Vec<String> = (0..5)
            .map(|_| {
                store
                    .append(parse_event(envelope().to_string().as_bytes()).unwrap())
                    .id
                    .clone()
            })
            .collect();
        assert!(ids.iter().all(|id| id.starts_with("evt_")), "{ids:?}");
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    }

    #[test]
    fn the_client_cannot_choose_the_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let mut body = envelope();
        body["id"] = serde_json::json!("evt_spoofed");
        let saved = store.append(parse_event(body.to_string().as_bytes()).unwrap());
        assert_ne!(saved.id, "evt_spoofed");
        assert!(saved.id.starts_with("evt_"));
    }

    #[test]
    fn an_appended_event_survives_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let store = EventStore::open(path.clone());
        let saved = store.append(parse_event(envelope().to_string().as_bytes()).unwrap());
        drop(store);

        let reloaded = EventStore::open(path);
        let events = reloaded.events_after(None, 100);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, saved.id);
        assert_eq!(events[0].title, "PR nueva");
    }

    #[test]
    fn a_torn_utf8_line_costs_that_line_not_the_whole_mailbox() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let store = EventStore::open(path.clone());
        let saved = store.append(parse_event(envelope().to_string().as_bytes()).unwrap());
        drop(store);

        // A crash mid-write tears the next line inside a multibyte character.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut file, b"{\"title\": \"cortado \xc3").unwrap();
        drop(file);

        let reloaded = EventStore::open(path);
        let events = reloaded.events_after(None, 100);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, saved.id);
    }

    #[tokio::test]
    async fn concurrent_posts_all_reach_the_stream_in_id_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(EventStore::open(dir.path().join("events.jsonl")));
        let stream = event_stream(Arc::clone(&store), None, std::time::Duration::from_secs(60));
        let response = axum::response::sse::Sse::new(stream).into_response();

        // Two bots publishing at the same time: every event must reach the
        // stream exactly once and in id order, or the `id <= last` filter
        // drops one of them for good.
        let writers: Vec<_> = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                tokio::task::spawn_blocking(move || {
                    store.append(parse_event(envelope().to_string().as_bytes()).unwrap())
                })
            })
            .collect();
        for writer in writers {
            writer.await.unwrap();
        }

        let frames = stream_frames(response, 8).await;
        let delivered: Vec<String> = frames
            .iter()
            .map(|frame| {
                frame
                    .lines()
                    .find_map(|line| line.strip_prefix("id: ").map(str::to_string))
                    .expect("every frame carries an id")
            })
            .collect();
        let stored: Vec<String> = store
            .events_after(None, 100)
            .iter()
            .map(|e| e.id.clone())
            .collect();
        assert_eq!(
            delivered, stored,
            "the stream must deliver every event, in id order"
        );
    }

    #[tokio::test]
    async fn a_bogus_last_event_id_does_not_mute_the_stream() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(EventStore::open(dir.path().join("events.jsonl")));
        // A hostile or foreign Last-Event-ID sorts above every real id: the
        // stream must still deliver, or the connection is silently dead.
        let stream = event_stream(
            Arc::clone(&store),
            Some("zzz".to_string()),
            std::time::Duration::from_secs(60),
        );
        let response = axum::response::sse::Sse::new(stream).into_response();
        store.append(parse_event(envelope().to_string().as_bytes()).unwrap());
        let frames = stream_frames(response, 1).await;
        assert!(
            frames[0].contains("\"title\""),
            "a bogus Last-Event-ID must not drop live events: {:?}",
            frames[0]
        );
    }

    #[test]
    fn the_file_keeps_slack_and_compacts_when_it_piles_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let store = store_in(dir.path());
        let lines = |path: &std::path::Path| std::fs::read_to_string(path).unwrap().lines().count();
        for _ in 0..MAX_EVENTS + COMPACT_AFTER - 1 {
            store.append(parse_event(envelope().to_string().as_bytes()).unwrap());
        }
        // Slack is tolerated instead of rewriting the file on every POST...
        assert_eq!(lines(&path), MAX_EVENTS + COMPACT_AFTER - 1);
        assert_eq!(store.events_after(None, usize::MAX).len(), MAX_EVENTS);
        // ...and one more retired row trips the compaction.
        store.append(parse_event(envelope().to_string().as_bytes()).unwrap());
        assert_eq!(lines(&path), MAX_EVENTS);
        assert_eq!(store.events_after(None, usize::MAX).len(), MAX_EVENTS);
    }

    #[test]
    fn the_mailbox_keeps_only_the_last_5000_events() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let ids: Vec<String> = (0..5_003)
            .map(|_| {
                store
                    .append(parse_event(envelope().to_string().as_bytes()).unwrap())
                    .id
                    .clone()
            })
            .collect();
        let events = store.events_after(None, 10_000);
        assert_eq!(events.len(), 5_000);
        // The oldest are the ones dropped; the newest stay, in order.
        assert_eq!(events[0].id, ids[3]);
        assert_eq!(events[4_999].id, ids[5_002]);
    }

    #[test]
    fn events_older_than_30_days_are_dropped() {
        let old = Arc::new(Event {
            ts: (chrono::Utc::now() - chrono::Duration::days(31))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            title: "vieja".into(),
            ..empty_event()
        });
        let fresh = Arc::new(Event {
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            title: "nueva".into(),
            ..empty_event()
        });
        let mut events = vec![old, fresh.clone()];
        assert!(prune(&mut events));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, fresh.id);
    }

    #[test]
    fn events_older_than_30_days_are_dropped_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        let old = Event {
            id: "evt_1".into(),
            ts: (chrono::Utc::now() - chrono::Duration::days(31))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            title: "vieja".into(),
            ..empty_event()
        };
        let fresh = Event {
            id: "evt_2".into(),
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            title: "nueva".into(),
            ..empty_event()
        };
        let mut log = String::new();
        for event in [&old, &fresh] {
            log.push_str(&serde_json::to_string(event).unwrap());
            log.push('\n');
        }
        std::fs::write(&path, log).unwrap();

        let store = EventStore::open(path);
        let events = store.events_after(None, 100);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title, "nueva");
    }

    #[test]
    fn since_returns_only_what_came_after_that_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let ids: Vec<String> = (0..3)
            .map(|_| {
                store
                    .append(parse_event(envelope().to_string().as_bytes()).unwrap())
                    .id
                    .clone()
            })
            .collect();
        let after = store.events_after(Some(&ids[0]), 100);
        let after_ids: Vec<&str> = after.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(after_ids, vec![ids[1].as_str(), ids[2].as_str()]);
    }

    #[test]
    fn without_since_the_newest_events_are_returned() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        let ids: Vec<String> = (0..5)
            .map(|_| {
                store
                    .append(parse_event(envelope().to_string().as_bytes()).unwrap())
                    .id
                    .clone()
            })
            .collect();
        let after = store.events_after(None, 2);
        let after_ids: Vec<&str> = after.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(after_ids, vec![ids[3].as_str(), ids[4].as_str()]);
    }

    #[test]
    fn an_unknown_since_id_gets_everything_still_retained() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_in(dir.path());
        store.append(parse_event(envelope().to_string().as_bytes()).unwrap());
        let after = store.events_after(Some("evt_gone_from_a_previous_month"), 100);
        assert_eq!(after.len(), 1);
    }

    fn query(pairs: &[(&str, &str)]) -> std::collections::HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_limit_defaults_to_100_and_never_goes_over_500() {
        assert_eq!(parse_limit(&query(&[])).unwrap(), 100);
        assert_eq!(parse_limit(&query(&[("limit", "7")])).unwrap(), 7);
        assert_eq!(parse_limit(&query(&[("limit", "9999")])).unwrap(), 500);
    }

    #[test]
    fn a_nonsense_limit_is_rejected() {
        assert!(parse_limit(&query(&[("limit", "lots")])).is_err());
    }

    // --- the routes, as example-bot and the Android app see them -----------

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse;
    use tower::ServiceExt;

    fn test_app() -> (tempfile::TempDir, axum::Router) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(EventStore::open(dir.path().join("events.jsonl")));
        (dir, router(store))
    }

    fn post_request(body: String) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/api/events")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    }

    async fn call(app: &axum::Router, request: Request<Body>) -> (StatusCode, Vec<u8>) {
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        (status, body.to_vec())
    }

    #[tokio::test]
    async fn posting_an_event_stores_it_and_answers_201_with_its_id() {
        let (_dir, app) = test_app();
        let (status, body) = call(&app, post_request(envelope().to_string())).await;
        assert_eq!(status, StatusCode::CREATED);
        let saved: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(saved["id"].as_str().unwrap().starts_with("evt_"), "{saved}");
        assert_eq!(saved["title"], "PR nueva");
        assert_eq!(saved["type"], "github.pr.opened");
    }

    #[tokio::test]
    async fn a_bad_severity_or_a_missing_field_is_rejected() {
        let (_dir, app) = test_app();
        let mut bad_severity = envelope();
        bad_severity["severity"] = serde_json::json!("banana");
        let (status, _) = call(&app, post_request(bad_severity.to_string())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        let mut missing = envelope();
        missing.as_object_mut().unwrap().remove("source");
        let (status, _) = call(&app, post_request(missing.to_string())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn an_event_over_64kb_is_rejected_with_413() {
        let (_dir, app) = test_app();
        let mut huge = envelope();
        huge["summary"] = serde_json::json!("x".repeat(70 * 1024));
        let (status, _) = call(&app, post_request(huge.to_string())).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn posting_without_ts_stamps_the_server_clock_and_a_sortable_id() {
        let (_dir, app) = test_app();
        // No `ts` in the client envelope (PublishEventRequest): the server
        // stamps both, and a client-supplied id/ts must not get through.
        let mut first_body = envelope();
        first_body["id"] = serde_json::json!("evt_spoofed");
        first_body["ts"] = serde_json::json!("1999-01-01T00:00:00Z");
        let (status, body) = call(&app, post_request(first_body.to_string())).await;
        assert_eq!(status, StatusCode::CREATED);
        let first: serde_json::Value = serde_json::from_slice(&body).unwrap();

        let (status, body) = call(&app, post_request(envelope().to_string())).await;
        assert_eq!(status, StatusCode::CREATED);
        let second: serde_json::Value = serde_json::from_slice(&body).unwrap();

        // The id is the server's, and sortable: the later post sorts later.
        assert!(first["id"].as_str().unwrap().starts_with("evt_"), "{first}");
        assert!(
            first["id"].as_str().unwrap() < second["id"].as_str().unwrap(),
            "{first} vs {second}"
        );

        // The ts is the server clock, RFC3339, and not the spoofed 1999 one.
        let stamped = chrono::DateTime::parse_from_rfc3339(first["ts"].as_str().unwrap())
            .unwrap()
            .with_timezone(&chrono::Utc);
        let age = chrono::Utc::now() - stamped;
        assert!(age.num_seconds().abs() < 60, "server ts: {stamped}");
    }

    fn get_request(uri: &str) -> Request<Body> {
        Request::builder().uri(uri).body(Body::empty()).unwrap()
    }

    async fn post_three(app: &axum::Router) -> Vec<String> {
        let mut ids = Vec::new();
        for _ in 0..3 {
            let (status, body) = call(app, post_request(envelope().to_string())).await;
            assert_eq!(status, StatusCode::CREATED);
            let saved: serde_json::Value = serde_json::from_slice(&body).unwrap();
            ids.push(saved["id"].as_str().unwrap().to_string());
        }
        ids
    }

    fn listed_ids(body: &[u8]) -> Vec<String> {
        let listed: serde_json::Value = serde_json::from_slice(body).unwrap();
        listed["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[tokio::test]
    async fn since_returns_only_the_new_events() {
        let (_dir, app) = test_app();
        let ids = post_three(&app).await;
        let (status, body) = call(
            &app,
            get_request(&format!("/api/events?since={}&limit=500", ids[0])),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed_ids(&body), ids[1..].to_vec());
    }

    #[tokio::test]
    async fn without_since_the_newest_come_back_and_the_limit_is_capped() {
        let (_dir, app) = test_app();
        let ids = post_three(&app).await;

        let (status, body) = call(&app, get_request("/api/events?limit=2")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed_ids(&body), ids[1..].to_vec());

        // 9.999 is not a licence to download the mailbox: capped at 500.
        let (status, _) = call(&app, get_request("/api/events?limit=9999")).await;
        assert_eq!(status, StatusCode::OK);

        let (status, _) = call(&app, get_request("/api/events?limit=many")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // --- the live stream --------------------------------------------------

    /// Read `want` SSE frames off a response body (one chunk per frame).
    async fn stream_frames(response: axum::response::Response, want: usize) -> Vec<String> {
        let mut body = response.into_body().into_data_stream();
        let mut frames = Vec::new();
        while frames.len() < want {
            let chunk = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                futures::StreamExt::next(&mut body),
            )
            .await
            .expect("timed out waiting for an SSE frame")
            .expect("the stream ended before the expected frames")
            .expect("body error");
            frames.push(String::from_utf8_lossy(&chunk).into_owned());
        }
        frames
    }

    #[tokio::test]
    async fn the_stream_replays_what_last_event_id_missed() {
        let (_dir, app) = test_app();
        let ids = post_three(&app).await;

        // The client was away after the first event and reconnects with its id.
        let request = Request::builder()
            .uri("/api/events/stream")
            .header("last-event-id", &ids[0])
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let frames = stream_frames(response, 2).await;
        assert!(
            frames[0].starts_with(&format!("id: {}\n", ids[1])),
            "{}",
            frames[0]
        );
        assert!(
            frames[1].starts_with(&format!("id: {}\n", ids[2])),
            "{}",
            frames[1]
        );
        assert!(!frames.concat().contains(&ids[0]), "already seen");
    }

    #[tokio::test]
    async fn the_stream_also_takes_last_event_id_from_the_query() {
        let (_dir, app) = test_app();
        let ids = post_three(&app).await;
        let response = app
            .clone()
            .oneshot(get_request(&format!(
                "/api/events/stream?last_event_id={}",
                ids[1]
            )))
            .await
            .unwrap();
        let frames = stream_frames(response, 1).await;
        assert!(
            frames[0].starts_with(&format!("id: {}\n", ids[2])),
            "{}",
            frames[0]
        );
    }

    #[tokio::test]
    async fn a_new_event_reaches_an_open_stream() {
        let (_dir, app) = test_app();
        let response = app
            .clone()
            .oneshot(get_request("/api/events/stream"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream"));

        let (status, body) = call(&app, post_request(envelope().to_string())).await;
        assert_eq!(status, StatusCode::CREATED);
        let saved: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let id = saved["id"].as_str().unwrap();

        let frames = stream_frames(response, 1).await;
        assert!(
            frames[0].starts_with(&format!("id: {id}\n")),
            "{}",
            frames[0]
        );
        assert!(
            frames[0].contains(r#""title":"PR nueva""#),
            "the frame carries the event: {}",
            frames[0]
        );
    }

    #[tokio::test]
    async fn the_stream_heartbeats_while_idle() {
        // The contract is a `: heartbeat` comment every 25 s…
        assert_eq!(HEARTBEAT, std::time::Duration::from_secs(25));
        // …and a short beat is enough to see the comment shape without waiting.
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(EventStore::open(dir.path().join("events.jsonl")));
        let stream = event_stream(store, None, std::time::Duration::from_millis(20));
        let response = axum::response::sse::Sse::new(stream).into_response();
        let frames = stream_frames(response, 1).await;
        assert_eq!(frames[0], ": heartbeat\n\n");
    }

    /// A command the watchdog killed says so in the inbox: what happened, which
    /// tool, and the sentence in both languages, out of the chat it already
    /// appeared in.
    #[test]
    fn a_command_the_watchdog_killed_says_so_in_the_person_s_language() {
        let event = command_killed_by_memory_event("workspace_exec");
        assert_eq!(event.event_type, "runner.command_killed");
        assert_eq!(event.severity, "warning");
        assert_eq!(event.module, "runner");
        assert_eq!(event.entity.as_ref().map(|e| e.id.as_str()), Some("workspace_exec"));
        assert_eq!(event.payload["tool"], serde_json::json!("workspace_exec"));
        assert_eq!(event.payload["reason"], serde_json::json!("out_of_memory"));
        assert_eq!(
            event.payload["title"]["es"],
            serde_json::json!("El vigilante de memoria paró una orden (workspace_exec)")
        );
        assert_eq!(
            event.title,
            "The memory watchdog stopped a command (workspace_exec)"
        );
        // It is a real envelope: the store stamps the id and the time, so an
        // event built here goes straight in.
        let dir = tempfile::tempdir().unwrap();
        let store = EventStore::open(dir.path().join("events.jsonl"));
        let saved = store.append(event);
        assert!(saved.id.starts_with("evt_"), "{}", saved.id);
        assert!(!saved.ts.is_empty());
    }
}
