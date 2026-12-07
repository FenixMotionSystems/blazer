//! The pieces of this server: the catalog in the code, the probe, and the state
//! each one is in (design of 07-12, `2026-12-07-servidor-por-piezas.md`, §5
//! step 1).
//!
//! A **piece** is a capacity that turns itself on and off: a service with an
//! HTTP face, found by its address and never by the name of anybody's
//! container. This module is the vocabulary of that — the catalog, the
//! `GET <address><health_path>` probe with a two-second cap, and the four states
//! `GET /api/capabilities` publishes. It starts nothing and stops nothing:
//! turning a piece on is the operator's `.env` (a compose profile), and the one
//! thing that speaks Docker is the recipes watcher.
//!
//! Three decisions of 06-12 live here:
//!
//! - **f) A piece that falls is first restarted.** The restart is asked of a
//!   supervisor at `BLAZER_<ID>_RESTART_URL`, because this server does not talk
//!   to Docker; with no such address the state says the restart is unavailable
//!   and that is the honest answer. Then, and only then, one notice per outage
//!   goes to the event mailbox — never one every fifteen seconds.
//! - **i) Nothing here names a machine, a container or a person.** A piece is
//!   `BLAZER_<ID>_URL`, derived from its id, and that is the only place this
//!   code looks for it. There is no table of addresses to keep in step with a
//!   compose file.
//! - **A piece joins the catalog when it exists, not when it is designed.** A
//!   row for something nobody can install is a promise the web could only
//!   break, and a row for a service that answers somewhere else (a hub reached
//!   through a config file) would read as "not installed" while it works.
//!   `correo`, `ocr` and the recipes watcher arrive with their steps, each with
//!   the address variable and the health face this catalog asks for.
//!
//! The catalog is data; the registry is what the server knows right now. The
//! probe runs in the background, from the first second and then every fifteen,
//! and never on a request: `/api/capabilities` reads the last snapshot, so a
//! piece that is slow costs a state, not a hung request (§3.5, risk 7).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;
use std::time::Duration;

use crate::events::{Event, EventEntity};

/// The cap on one piece's health question, connect and answer together (§3.3).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// How often every piece is asked (§3.3, «cada 15 s»).
pub const PROBE_EVERY: Duration = Duration::from_secs(15);

/// How long a restarted piece is given before it is asked again. A container
/// that comes back needs a moment to listen; asking instantly would call every
/// restart a failure.
pub const RESTART_SETTLE: Duration = Duration::from_millis(800);

/// What kind of thing a piece is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PieceKind {
    /// A service with an HTTP face: found by its address and asked.
    Service,
    /// Carried by this binary, with no address of its own: it is on exactly
    /// when it was compiled in.
    Builtin,
}

/// A piece's name in the two languages every screen of Blazer speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct PieceName {
    pub es: &'static str,
    pub en: &'static str,
}

/// One row of the catalog: what a piece is called, where it is, and what
/// starts working when it is on.
#[derive(Debug, Clone, Copy)]
pub struct Piece {
    /// The capability's name in the code (`correo`), never a container's.
    pub id: &'static str,
    pub name: PieceName,
    pub kind: PieceKind,
    /// The variable that carries the token the piece wants, when it wants one.
    pub token_env: Option<&'static str>,
    /// What is asked on the piece. Empty for a builtin.
    pub health_path: &'static str,
    /// The capabilities this piece turns on.
    pub capabilities: &'static [&'static str],
}

/// Every piece this server knows how to look for.
///
/// A row arrives when the piece exists, not when it is designed: what is not
/// here cannot be offered, and a row for a service nobody can install would be
/// a row the web could only break. `correo` and `ocr` join with their own steps
/// (4 and 5), each with the address variable and the health face this catalog
/// asks for.
pub static PIECES: &[Piece] = &[
    Piece {
        id: "runner",
        name: PieceName {
            es: "Ejecutor en jaula",
            en: "Sandboxed runner",
        },
        kind: PieceKind::Service,
        token_env: Some("BLAZER_RUNNER_TOKEN"),
        health_path: "/health",
        capabilities: &["coder", "exec"],
    },
    Piece {
        id: "snippet-runner",
        name: PieceName {
            es: "Ejecutor de fragmentos",
            en: "Snippet runner",
        },
        kind: PieceKind::Service,
        token_env: Some("BLAZER_RUNNER_TOKEN"),
        health_path: "/health",
        capabilities: &["run"],
    },
    Piece {
        id: "conectores",
        name: PieceName {
            es: "Conectores nativos",
            en: "Native connectors",
        },
        kind: PieceKind::Builtin,
        token_env: None,
        health_path: "",
        capabilities: &["youtube", "storage", "contacts", "github", "figma"],
    },
];

/// The states a piece can be in, in the design's words: `on`, `off`,
/// `broken` («roto», «caído») and `no_key` («sin clave»).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PieceState {
    On,
    /// Not installed, or not addressed from here.
    Off,
    /// Addressed, and it does not answer. This is «caída».
    Broken,
    /// It answers and refuses the token we have. Alive, but unusable.
    NoKey,
}

/// What was done about a piece that is not on (decision f).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartOutcome {
    /// Nothing to restart: it is on, or it needs a key rather than a restart.
    NotNeeded,
    /// It fell, a supervisor was asked, and it is answering again.
    Restarted,
    /// It fell, a supervisor was asked, and it did not come back.
    Failed,
    /// It fell and no supervisor can be asked: this server starts no pieces.
    Unavailable,
}

/// One piece, as the server last saw it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PieceReport {
    pub id: &'static str,
    pub kind: PieceKind,
    pub name: PieceName,
    pub capabilities: &'static [&'static str],
    /// The variable that would carry its address, always the canonical one.
    pub url_env: String,
    /// The variable that would say where a restart is asked for, always the
    /// canonical one. The web names it in the notice that replaces the button.
    pub restart_env: String,
    /// Where it answers, when it was found.
    pub address: Option<String>,
    pub state: PieceState,
    /// Why it is in that state, in the code's words. `None` when it is on.
    pub reason: Option<String>,
    pub restart: RestartOutcome,
    /// Whether anyone is addressed to restart it (decision f). False is not a
    /// failure: it is this server not having a supervisor for this piece, and
    /// `restart_env` says which line would give it one.
    pub can_restart: bool,
    /// What the piece itself says about its version, when it says.
    pub version: Option<String>,
    pub api: Option<u64>,
    /// When it was last asked. `None` before the first probe.
    pub checked_at: Option<String>,
}

impl PieceReport {
    /// A row for a catalog entry nobody has asked yet, or one that has no
    /// address to ask.
    fn unasked(piece: &Piece) -> Self {
        let mut report = Self {
            id: piece.id,
            kind: piece.kind,
            name: piece.name,
            capabilities: piece.capabilities,
            url_env: piece.url_env(),
            restart_env: piece.restart_env(),
            address: None,
            state: PieceState::Off,
            reason: None,
            restart: RestartOutcome::NotNeeded,
            can_restart: piece.restart_address().is_some(),
            version: None,
            api: None,
            checked_at: None,
        };
        match piece.kind {
            PieceKind::Builtin => {
                report.state = if blazer_core::EXTRAS_COMPILED {
                    PieceState::On
                } else {
                    PieceState::Off
                };
                if report.state == PieceState::Off {
                    report.reason = Some("not compiled into this binary".to_string());
                }
            }
            PieceKind::Service => {
                report.reason = Some(format!("no address: {} is not set", report.url_env));
            }
        }
        report
    }
}

/// `BLAZER_<ID>_URL` — the only way this code finds a piece. An id with a dash
/// keeps the dash's variable spelling (`snippet-runner` →
/// `BLAZER_SNIPPET_RUNNER_URL`).
fn env_slug(id: &str) -> String {
    id.to_ascii_uppercase().replace('-', "_")
}

impl Piece {
    /// The variable that carries this piece's address.
    pub fn url_env(&self) -> String {
        format!("BLAZER_{}_URL", env_slug(self.id))
    }

    /// The variable that says where a supervisor would be asked to restart it.
    pub fn restart_env(&self) -> String {
        format!("BLAZER_{}_RESTART_URL", env_slug(self.id))
    }

    /// The address it is at today, when it has one. A builtin has none: it is
    /// in this binary.
    fn address(&self) -> Option<String> {
        if self.kind == PieceKind::Builtin {
            return None;
        }
        env_value(&self.url_env()).map(|value| value.trim_end_matches('/').to_string())
    }

    /// Where a restart would be asked for, when there is anywhere to ask.
    fn restart_address(&self) -> Option<String> {
        env_value(&self.restart_env()).map(|value| value.trim_end_matches('/').to_string())
    }

    /// The token this piece wants, when it wants one and we have it.
    fn token(&self) -> Option<String> {
        self.token_env.and_then(env_value)
    }
}

/// A trimmed, non-empty environment variable. A stray space in a compose file
/// is not an address.
fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Ask one piece how it is. Never longer than [`PROBE_TIMEOUT`].
pub async fn probe(client: &reqwest::Client, piece: &Piece) -> PieceReport {
    let mut report = PieceReport::unasked(piece);
    if piece.kind == PieceKind::Builtin {
        return report;
    }
    let Some(base) = piece.address() else {
        return report;
    };
    let url = format!("{base}{}", piece.health_path);
    let token = piece.token();
    let mut request = client.get(&url).timeout(PROBE_TIMEOUT);
    if let Some(token) = token.as_deref() {
        request = request.bearer_auth(token);
    }
    report.address = Some(base);
    report.reason = None;
    report.checked_at = Some(now());
    match request.send().await {
        Ok(response) => {
            let status = response.status();
            if status.is_success() {
                report.state = PieceState::On;
                if let Ok(body) = response.json::<serde_json::Value>().await {
                    report.version = body
                        .get("version")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    report.api = body.get("api").and_then(serde_json::Value::as_u64);
                }
            } else if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                report.state = PieceState::NoKey;
                report.reason = Some(match (token.is_some(), piece.token_env) {
                    (true, Some(var)) => format!(
                        "HTTP {status} at {}, with the token from {var}",
                        piece.health_path
                    ),
                    (false, Some(var)) => format!(
                        "HTTP {status} at {}: it wants a token and {var} is not set",
                        piece.health_path
                    ),
                    _ => format!("HTTP {status} at {}", piece.health_path),
                });
            } else {
                report.state = PieceState::Broken;
                report.reason = Some(if status == reqwest::StatusCode::NOT_FOUND {
                    format!(
                        "HTTP 404 at {}: it answers, but it does not present itself",
                        piece.health_path
                    )
                } else {
                    format!("HTTP {status} at {}", piece.health_path)
                });
            }
        }
        Err(error) => {
            report.state = PieceState::Broken;
            report.reason = Some(if error.is_timeout() {
                format!(
                    "no answer within {} s at {}",
                    PROBE_TIMEOUT.as_secs(),
                    piece.health_path
                )
            } else {
                format!("no answer at {url}: {error}")
            });
        }
    }
    report
}

/// What the server knows about its pieces right now.
///
/// The snapshot is what `/api/capabilities` publishes; it is filled by the
/// background probe and never by a request. `announced` is what makes the notice
/// "once per outage": a piece that is still down twenty sweeps later is the
/// same outage.
#[derive(Default)]
pub struct PieceRegistry {
    reports: RwLock<BTreeMap<&'static str, PieceReport>>,
    announced: RwLock<BTreeSet<&'static str>>,
}

impl PieceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every catalog piece with what is known about it. A piece nobody has
    /// asked yet is `off` with no `checkedAt`, which is not the same thing as
    /// `off` because there is no address: the reason says which.
    pub fn snapshot(&self) -> Vec<PieceReport> {
        let reports = self.reports.read().unwrap_or_else(|poison| poison.into_inner());
        PIECES
            .iter()
            .map(|piece| {
                reports
                    .get(piece.id)
                    .cloned()
                    .unwrap_or_else(|| PieceReport::unasked(piece))
            })
            .collect()
    }

    /// Ask every piece, restart the ones that just fell, and return the outages
    /// that deserve their one notice. The caller writes them down; nothing here
    /// knows about the mailbox.
    pub async fn refresh(&self, client: &reqwest::Client) -> Vec<PieceReport> {
        let probed: Vec<PieceReport> =
            futures::future::join_all(PIECES.iter().map(|piece| probe(client, piece))).await;
        let previous = self
            .reports
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();

        let mut reports = Vec::with_capacity(probed.len());
        for (piece, mut report) in PIECES.iter().zip(probed) {
            let fell = report.state == PieceState::Broken
                && previous.get(piece.id).map(|last| last.state) != Some(PieceState::Broken);
            if fell {
                report = restart_and_ask(client, piece, report).await;
            }
            reports.push(report);
        }

        let down: BTreeSet<&'static str> = reports
            .iter()
            .filter(|report| report.state == PieceState::Broken)
            .map(|report| report.id)
            .collect();
        let fresh: Vec<PieceReport> = {
            // A poisoned lock means another thread panicked while holding it;
            // the set itself is still usable, and the probe is the only writer.
            let mut announced = self
                .announced
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            let fresh = reports
                .iter()
                .filter(|report| {
                    report.state == PieceState::Broken && !announced.contains(report.id)
                })
                .cloned()
                .collect();
            *announced = down;
            fresh
        };
        {
            let mut stored = self
                .reports
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            for report in &reports {
                stored.insert(report.id, report.clone());
            }
        }
        fresh
    }

    /// Ask for one piece to be restarted right now, and answer with the row it
    /// left behind. This is what the web's button calls; the background probe
    /// is what asks by itself when a piece falls.
    ///
    /// Two things are refused instead of attempted: a piece nobody has in the
    /// catalog, and one with no supervisor addressed. Both are the honest
    /// answer — this server starts no pieces (decision d).
    pub async fn restart(
        &self,
        client: &reqwest::Client,
        id: &str,
    ) -> Result<PieceReport, RestartRefusal> {
        let Some(piece) = PIECES.iter().find(|piece| piece.id == id) else {
            return Err(RestartRefusal::UnknownPiece(id.to_string()));
        };
        if piece.restart_address().is_none() {
            return Err(RestartRefusal::NoSupervisor {
                restart_env: piece.restart_env(),
            });
        }
        let report = restart_and_ask(client, piece, probe(client, piece).await).await;
        {
            let mut stored = self
                .reports
                .write()
                .unwrap_or_else(|poison| poison.into_inner());
            stored.insert(report.id, report.clone());
        }
        Ok(report)
    }
}

/// Why a piece was not restarted when somebody asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartRefusal {
    /// No row of the catalog has that id.
    UnknownPiece(String),
    /// Nobody is addressed to restart it; the variable is the one to write.
    NoSupervisor { restart_env: String },
}

impl RestartRefusal {
    /// The one sentence the answer carries, for the person reading it.
    pub fn message(&self) -> String {
        match self {
            Self::UnknownPiece(id) => format!("no piece called {id}"),
            Self::NoSupervisor { restart_env } => format!(
                "this server cannot restart that piece: {restart_env} is not set"
            ),
        }
    }
}

/// `POST /api/pieces/{id}/restart` — the web's button (decision f).
///
/// 200 with the whole snapshot when the supervisor was asked, whatever it
/// answered: the row itself says `restarted` or `failed` and why. A piece
/// nobody can restart is 409, and an id the catalog does not carry is 404.
pub(crate) async fn restart_piece_handler(
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::extract::State(state): axum::extract::State<std::sync::Arc<crate::AppState>>,
) -> impl axum::response::IntoResponse {
    use axum::http::StatusCode;

    let client = reqwest::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .connect_timeout(PROBE_TIMEOUT)
        .build()
        .unwrap_or_default();
    let id = id.trim().to_string();
    match state.pieces.restart(&client, &id).await {
        Ok(report) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({
                "pieces": state.pieces.snapshot(),
                "piece": report,
            })),
        ),
        Err(refusal @ RestartRefusal::UnknownPiece(_)) => (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": refusal.message() })),
        ),
        Err(refusal) => (
            StatusCode::CONFLICT,
            axum::Json(serde_json::json!({ "error": refusal.message() })),
        ),
    }
}

/// Try to bring a piece back before saying it is down (decision f).
async fn restart_and_ask(
    client: &reqwest::Client,
    piece: &Piece,
    mut report: PieceReport,
) -> PieceReport {
    let reason = report.reason.clone().unwrap_or_default();
    let Some(address) = piece.restart_address() else {
        report.restart = RestartOutcome::Unavailable;
        report.reason = Some(format!(
            "{reason}; restart unavailable: {} is not set",
            piece.restart_env()
        ));
        return report;
    };
    let asked = client
        .post(&address)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await;
    let failure = match asked {
        Ok(response) if response.status().is_success() => None,
        Ok(response) => Some(format!("HTTP {}", response.status())),
        Err(error) => Some(error.to_string()),
    };
    if let Some(failure) = failure {
        report.restart = RestartOutcome::Failed;
        report.reason = Some(format!(
            "{reason}; the restart asked at {} failed: {failure}",
            piece.restart_env()
        ));
        return report;
    }
    tokio::time::sleep(RESTART_SETTLE).await;
    let mut again = probe(client, piece).await;
    again.restart = if again.state == PieceState::Broken {
        RestartOutcome::Failed
    } else {
        RestartOutcome::Restarted
    };
    if again.restart == RestartOutcome::Failed {
        again.reason = Some(format!(
            "{}; restarted through {} and still down",
            again.reason.unwrap_or_default(),
            piece.restart_env()
        ));
    }
    again
}

/// The one notice an outage gets (decision f), for the event mailbox the server
/// already keeps: `POST /api/events` is the same envelope any producer sends.
pub fn outage_event(report: &PieceReport) -> Event {
    let restart = match report.restart {
        RestartOutcome::Restarted => "restarted",
        RestartOutcome::Failed => "restart failed",
        RestartOutcome::Unavailable => "restart unavailable",
        RestartOutcome::NotNeeded => "no restart attempted",
    };
    Event {
        id: String::new(),
        ts: String::new(),
        source: "blazer-server".to_string(),
        module: "pieces".to_string(),
        event_type: "piece.down".to_string(),
        severity: "warning".to_string(),
        title: format!("{} is down ({restart})", report.name.en),
        summary: report.reason.clone(),
        entity: Some(EventEntity {
            kind: "piece".to_string(),
            id: report.id.to_string(),
        }),
        payload: serde_json::json!({
            "piece": report.id,
            "state": report.state,
            "restart": report.restart,
            "reason": report.reason,
            "address": report.address,
            "name": report.name,
            "capabilities": report.capabilities,
        }),
    }
}

/// Keep asking, for as long as the server runs.
///
/// Spawned after the state exists and never awaited: a piece that is slow must
/// not delay the first connection, let alone the deploy's 60-second healthcheck
/// (§3.5, risk 7). A server with no piece addresses sweeps empty rows for
/// nothing, which costs less than the branch that would skip it.
pub fn spawn_prober(state: std::sync::Arc<crate::AppState>) {
    tokio::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(PROBE_TIMEOUT)
            .connect_timeout(PROBE_TIMEOUT)
            .build()
            .unwrap_or_default();
        loop {
            for report in state.pieces.refresh(&client).await {
                tracing::warn!(
                    piece = report.id,
                    reason = report.reason.as_deref().unwrap_or(""),
                    restart = ?report.restart,
                    "a piece is down"
                );
                state.events.append(outage_event(&report));
            }
            tokio::time::sleep(PROBE_EVERY).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, MutexGuard};

    /// Every variable this module reads, so a test never inherits one from the
    /// machine it happens to run on.
    const PIECE_VARS: &[&str] = &[
        "BLAZER_RUNNER_URL",
        "BLAZER_RUNNER_TOKEN",
        "BLAZER_RUNNER_RESTART_URL",
        "BLAZER_SNIPPET_RUNNER_URL",
        "BLAZER_SNIPPET_RUNNER_RESTART_URL",
        "BLAZER_CONECTORES_URL",
    ];

    /// The crate-wide environment lock plus a clean slate for the variables
    /// above, put back on drop. Two tests reading `BLAZER_RUNNER_URL` at once
    /// would otherwise see each other's fake piece.
    struct CleanEnv {
        previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
        _lock: MutexGuard<'static, ()>,
    }

    impl CleanEnv {
        fn new() -> Self {
            let lock = crate::test_env::env_lock()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let previous = PIECE_VARS
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect();
            for name in PIECE_VARS {
                // SAFETY: every blazer-server test mutates the environment
                // under this one lock.
                unsafe { std::env::remove_var(name) };
            }
            Self {
                previous,
                _lock: lock,
            }
        }

        fn set(&self, name: &'static str, value: &str) {
            // SAFETY: see `CleanEnv::new`.
            unsafe { std::env::set_var(name, value) };
        }
    }

    impl Drop for CleanEnv {
        fn drop(&mut self) {
            for (name, previous) in self.previous.drain(..) {
                // SAFETY: see `CleanEnv::new`.
                unsafe {
                    match previous {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }
    }

    /// What a fake piece answers.
    #[derive(Clone)]
    enum Reply {
        Status(u16, String),
        /// Accepts the connection and never answers: the wedged piece.
        Hang,
    }

    /// A piece, or a supervisor, on a port of its own. Its answer and the
    /// number of times it was asked are switched from the test, and what it was
    /// asked is kept so a probe's path can be checked.
    struct Fake {
        base: String,
        reply: Arc<Mutex<Reply>>,
        asked: Arc<AtomicUsize>,
        path: Arc<Mutex<String>>,
    }

    impl Fake {
        async fn spawn(reply: Reply) -> Self {
            Self::spawn_restoring(reply, None).await
        }

        /// `restoring` is what makes this a supervisor: when it is asked, it
        /// puts that answer in another fake — a restarted piece coming back.
        async fn spawn_restoring(
            reply: Reply,
            restoring: Option<(Arc<Mutex<Reply>>, Reply)>,
        ) -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let state = Arc::new(Mutex::new(reply));
            let asked = Arc::new(AtomicUsize::new(0));
            let path = Arc::new(Mutex::new(String::new()));
            let loop_state = Arc::clone(&state);
            let loop_asked = Arc::clone(&asked);
            let loop_path = Arc::clone(&path);
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let state = Arc::clone(&loop_state);
                    let asked = Arc::clone(&loop_asked);
                    let path = Arc::clone(&loop_path);
                    let restoring = restoring.clone();
                    tokio::spawn(async move {
                        let mut buffer = [0u8; 8192];
                        let read = socket.read(&mut buffer).await.unwrap_or(0);
                        let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                        if let Some(line) = request.lines().next() {
                            if let Some(target) = line.split_whitespace().nth(1) {
                                *path.lock().unwrap() = target.to_string();
                            }
                        }
                        asked.fetch_add(1, Ordering::SeqCst);
                        if let Some((target, value)) = restoring {
                            *target.lock().unwrap() = value;
                        }
                        let answer = state.lock().unwrap().clone();
                        match answer {
                            Reply::Status(code, body) => {
                                let response = format!(
                                    "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                );
                                let _ = socket.write_all(response.as_bytes()).await;
                            }
                            Reply::Hang => std::future::pending::<()>().await,
                        }
                    });
                }
            });
            Self {
                base: format!("http://{addr}"),
                reply: state,
                asked,
                path,
            }
        }

        fn set(&self, reply: Reply) {
            *self.reply.lock().unwrap() = reply;
        }

        fn asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }

        fn path(&self) -> String {
            self.path.lock().unwrap().clone()
        }
    }

    fn ok(body: &str) -> Reply {
        Reply::Status(200, body.to_string())
    }

    fn piece(id: &str) -> &'static Piece {
        PIECES
            .iter()
            .find(|piece| piece.id == id)
            .unwrap_or_else(|| panic!("no piece called {id} in the catalog"))
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(PROBE_TIMEOUT)
            .connect_timeout(PROBE_TIMEOUT)
            .build()
            .unwrap()
    }

    /// A URL on a port we just closed: the next connect is refused, which fails
    /// fast and deterministically.
    async fn dead_url() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        format!("http://{addr}")
    }

    fn snapshot_of(registry: &PieceRegistry, id: &str) -> PieceReport {
        registry
            .snapshot()
            .into_iter()
            .find(|report| report.id == id)
            .unwrap_or_else(|| panic!("no report for {id}"))
    }

    #[test]
    fn every_piece_is_found_by_its_own_address_variable() {
        for piece in PIECES {
            let slug = piece.id.to_ascii_uppercase().replace('-', "_");
            assert_eq!(
                piece.url_env(),
                format!("BLAZER_{slug}_URL"),
                "piece {} must be found by its own address, never by a name",
                piece.id
            );
            assert_eq!(
                piece.restart_env(),
                format!("BLAZER_{slug}_RESTART_URL"),
                "piece {} needs its own restart address",
                piece.id
            );
        }
    }

    #[test]
    fn the_catalog_names_every_piece_in_both_languages_and_says_what_it_turns_on() {
        let mut seen: Vec<&str> = Vec::new();
        for piece in PIECES {
            assert!(
                !seen.contains(&piece.id),
                "piece id {} appears twice",
                piece.id
            );
            seen.push(piece.id);
            assert!(
                !piece.name.es.trim().is_empty(),
                "{} has no Spanish name",
                piece.id
            );
            assert!(
                !piece.name.en.trim().is_empty(),
                "{} has no English name",
                piece.id
            );
            assert!(
                !piece.capabilities.is_empty(),
                "piece {} turns nothing on",
                piece.id
            );
            match piece.kind {
                PieceKind::Service => assert!(
                    piece.health_path.starts_with('/') && piece.health_path.len() > 1,
                    "piece {} has no path to ask",
                    piece.id
                ),
                PieceKind::Builtin => assert!(
                    piece.health_path.is_empty(),
                    "a builtin piece has no address to ask, and {} has a path",
                    piece.id
                ),
            }
        }
    }

    #[tokio::test]
    async fn a_piece_with_no_address_is_off_and_names_the_variable_to_set() {
        let _env = CleanEnv::new();
        let report = probe(&client(), piece("runner")).await;
        assert_eq!(report.state, PieceState::Off, "{report:?}");
        assert!(report.checked_at.is_none(), "nothing was asked: {report:?}");
        assert!(report.address.is_none(), "{report:?}");
        let reason = report.reason.unwrap();
        assert!(
            reason.contains("BLAZER_RUNNER_URL"),
            "the state must say which line to write: {reason}"
        );
    }

    #[tokio::test]
    async fn a_piece_that_answers_is_on_and_repeats_what_it_says_about_itself() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(ok(r#"{"ok":true,"piece":"runner","version":"0.4.0","api":1}"#)).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let report = probe(&client(), piece("runner")).await;
        assert_eq!(report.state, PieceState::On, "{report:?}");
        assert_eq!(report.address.as_deref(), Some(fake.base.as_str()));
        assert_eq!(report.version.as_deref(), Some("0.4.0"));
        assert_eq!(report.api, Some(1));
        assert!(report.reason.is_none(), "{report:?}");
        assert!(report.checked_at.is_some());
        assert_eq!(
            fake.path(),
            "/health",
            "the probe asks the path the catalog declares"
        );
    }

    #[tokio::test]
    async fn a_piece_that_refuses_the_token_is_no_key_not_off() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(401, "{}".into())).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let report = probe(&client(), piece("runner")).await;
        assert_eq!(report.state, PieceState::NoKey, "{report:?}");
        let reason = report.reason.unwrap();
        assert!(
            reason.contains("BLAZER_RUNNER_TOKEN") && reason.contains("not set"),
            "with no token, the state must name the one to set: {reason}"
        );

        _env.set("BLAZER_RUNNER_TOKEN", "s3cret");
        let report = probe(&client(), piece("runner")).await;
        assert_eq!(report.state, PieceState::NoKey, "{report:?}");
        assert!(
            report.reason.unwrap().contains("with the token from"),
            "a token we have and it refuses is a different story"
        );
    }

    #[tokio::test]
    async fn a_piece_that_forbids_is_no_key_too() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(403, "{}".into())).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let report = probe(&client(), piece("runner")).await;
        assert_eq!(report.state, PieceState::NoKey, "{report:?}");
    }

    #[tokio::test]
    async fn a_piece_that_does_not_answer_within_two_seconds_is_broken() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Hang).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let started = std::time::Instant::now();
        let report = probe(&client(), piece("runner")).await;
        let took = started.elapsed();
        assert!(
            took >= PROBE_TIMEOUT && took < PROBE_TIMEOUT * 2,
            "the probe must give up at two seconds, took {took:?}"
        );
        assert_eq!(report.state, PieceState::Broken, "{report:?}");
        assert!(
            report.reason.unwrap().contains("no answer within 2 s"),
            "the reason must say it timed out"
        );
    }

    #[tokio::test]
    async fn a_piece_that_refuses_the_connection_is_broken_and_says_where_it_looked() {
        let _env = CleanEnv::new();
        let address = dead_url().await;
        _env.set("BLAZER_RUNNER_URL", &address);
        let report = probe(&client(), piece("runner")).await;
        assert_eq!(report.state, PieceState::Broken, "{report:?}");
        let reason = report.reason.unwrap();
        assert!(
            reason.contains(&address),
            "a caída without its address is a wasted afternoon: {reason}"
        );
        assert!(report.checked_at.is_some());
    }

    #[tokio::test]
    async fn a_piece_that_answers_404_does_not_present_itself() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(404, "{}".into())).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let report = probe(&client(), piece("runner")).await;
        assert_eq!(report.state, PieceState::Broken, "{report:?}");
        assert!(
            report.reason.unwrap().contains("does not present itself"),
            "404 is a piece that answers and has no health face"
        );
    }

    #[tokio::test]
    async fn a_builtin_piece_is_on_when_it_was_compiled_in() {
        let _env = CleanEnv::new();
        let report = probe(&client(), piece("conectores")).await;
        assert_eq!(
            report.state,
            if blazer_core::EXTRAS_COMPILED {
                PieceState::On
            } else {
                PieceState::Off
            },
            "{report:?}"
        );
        assert!(report.address.is_none(), "a builtin has no address");
        assert!(report.checked_at.is_none(), "there is nothing to ask");
    }

    #[test]
    fn the_snapshot_lists_every_piece_before_the_first_probe() {
        let _env = CleanEnv::new();
        let registry = PieceRegistry::new();
        let snapshot = registry.snapshot();
        assert_eq!(snapshot.len(), PIECES.len());
        for report in &snapshot {
            assert!(report.checked_at.is_none(), "{report:?}");
            if report.kind == PieceKind::Service {
                assert_eq!(report.state, PieceState::Off, "{report:?}");
                assert!(report.reason.is_some(), "{report:?}");
            }
        }
    }

    #[tokio::test]
    async fn an_outage_is_announced_once_and_not_every_fifteen_seconds() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let registry = PieceRegistry::new();
        let client = client();

        let first = registry.refresh(&client).await;
        assert_eq!(first.len(), 1, "one piece is down: {first:?}");
        assert_eq!(first[0].id, "runner");
        assert_eq!(first[0].state, PieceState::Broken);

        let second = registry.refresh(&client).await;
        assert!(
            second.is_empty(),
            "the same outage is not announced again: {second:?}"
        );

        fake.set(ok("{}"));
        assert!(registry.refresh(&client).await.is_empty());
        let recovered = snapshot_of(&registry, "runner");
        assert_eq!(recovered.state, PieceState::On, "{recovered:?}");

        fake.set(Reply::Status(500, "{}".into()));
        let again = registry.refresh(&client).await;
        assert_eq!(
            again.len(),
            1,
            "it fell again, so it is a new outage: {again:?}"
        );
    }

    #[tokio::test]
    async fn a_fall_is_restarted_through_its_own_supervisor() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        let supervisor =
            Fake::spawn_restoring(ok("{}"), Some((Arc::clone(&fake.reply), ok("{}")))).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        _env.set("BLAZER_RUNNER_RESTART_URL", &supervisor.base);

        let registry = PieceRegistry::new();
        let announced = registry.refresh(&client()).await;
        assert!(
            announced.is_empty(),
            "a restart that brings the piece back is not an outage: {announced:?}"
        );
        let report = snapshot_of(&registry, "runner");
        assert_eq!(report.state, PieceState::On, "{report:?}");
        assert_eq!(report.restart, RestartOutcome::Restarted, "{report:?}");
        assert_eq!(supervisor.asked(), 1);
    }

    #[tokio::test]
    async fn a_restart_that_does_not_bring_it_back_is_failed_and_announced_once() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        let supervisor = Fake::spawn(ok("{}")).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        _env.set("BLAZER_RUNNER_RESTART_URL", &supervisor.base);

        let registry = PieceRegistry::new();
        let announced = registry.refresh(&client()).await;
        assert_eq!(announced.len(), 1, "{announced:?}");
        assert_eq!(
            announced[0].restart,
            RestartOutcome::Failed,
            "{announced:?}"
        );

        let second = registry.refresh(&client()).await;
        assert!(second.is_empty(), "still the same outage: {second:?}");
        assert_eq!(
            supervisor.asked(),
            1,
            "a piece that stays down is not restarted every fifteen seconds"
        );
    }

    #[tokio::test]
    async fn with_no_supervisor_address_the_state_says_the_restart_is_unavailable() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);

        let registry = PieceRegistry::new();
        let announced = registry.refresh(&client()).await;
        assert_eq!(announced.len(), 1, "{announced:?}");
        let report = &announced[0];
        assert_eq!(report.restart, RestartOutcome::Unavailable, "{report:?}");
        let reason = report.reason.as_deref().unwrap_or_default();
        assert!(
            reason.contains("restart unavailable") && reason.contains("BLAZER_RUNNER_RESTART_URL"),
            "«caída, reinicio no disponible» has to say which line would make it available: {reason}"
        );
    }

    /// Step 2 needs the row to say whether the button means anything: a piece
    /// that fell with a supervisor addressed can be asked for a restart, and
    /// one with no supervisor can only be told which line would give it one.
    #[test]
    fn a_piece_says_whether_anyone_can_restart_it_and_where_to_write_that() {
        let env = CleanEnv::new();
        let registry = PieceRegistry::new();
        let runner = snapshot_of(&registry, "runner");
        assert!(!runner.can_restart, "{runner:?}");
        assert_eq!(runner.restart_env, "BLAZER_RUNNER_RESTART_URL");

        env.set("BLAZER_RUNNER_RESTART_URL", "http://supervisor:9000");
        let runner = snapshot_of(&registry, "runner");
        assert!(runner.can_restart, "{runner:?}");
    }

    #[tokio::test]
    async fn asking_for_a_restart_asks_the_supervisor_and_answers_with_the_new_state() {
        let env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        let supervisor =
            Fake::spawn_restoring(ok("{}"), Some((Arc::clone(&fake.reply), ok("{}")))).await;
        env.set("BLAZER_RUNNER_URL", &fake.base);

        let registry = PieceRegistry::new();
        let client = client();
        // Down, and nobody to ask: the state says so.
        registry.refresh(&client).await;
        assert_eq!(snapshot_of(&registry, "runner").state, PieceState::Broken);

        env.set("BLAZER_RUNNER_RESTART_URL", &supervisor.base);
        let report = registry
            .restart(&client, "runner")
            .await
            .unwrap_or_else(|refusal| panic!("{refusal:?}"));
        assert_eq!(report.state, PieceState::On, "{report:?}");
        assert_eq!(report.restart, RestartOutcome::Restarted, "{report:?}");
        assert_eq!(supervisor.asked(), 1);
        // The registry keeps the row the button produced, not the old one.
        assert_eq!(snapshot_of(&registry, "runner").state, PieceState::On);
    }

    #[tokio::test]
    async fn a_restart_nobody_can_ask_for_is_refused_with_the_line_to_write() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let registry = PieceRegistry::new();

        let refusal = registry
            .restart(&client(), "runner")
            .await
            .expect_err("no supervisor is no restart");
        match refusal {
            RestartRefusal::NoSupervisor { restart_env } => {
                assert_eq!(restart_env, "BLAZER_RUNNER_RESTART_URL")
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_piece_nobody_has_heard_of_is_refused_by_name() {
        let _env = CleanEnv::new();
        let registry = PieceRegistry::new();
        match registry.restart(&client(), "teleport").await {
            Err(RestartRefusal::UnknownPiece(id)) => assert_eq!(id, "teleport"),
            other => panic!("{other:?}"),
        }
    }

    /// The button's call: `POST /api/pieces/{id}/restart` answers with the
    /// snapshot, or with the one sentence that says why it cannot.
    #[tokio::test]
    async fn the_restart_route_answers_with_the_snapshot_or_with_its_refusal() {
        use axum::response::IntoResponse;

        let env = CleanEnv::new();
        let worktrees = tempfile::tempdir().unwrap();
        let state = crate::project_root_tests::test_state_with_worktrees_dir(worktrees.path());
        let state = std::sync::Arc::new(state);

        let unknown = restart_piece_handler(
            axum::extract::Path("teleport".to_string()),
            axum::extract::State(std::sync::Arc::clone(&state)),
        )
        .await
        .into_response();
        assert_eq!(unknown.status(), axum::http::StatusCode::NOT_FOUND);

        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        env.set("BLAZER_RUNNER_URL", &fake.base);
        let supervisor =
            Fake::spawn_restoring(ok("{}"), Some((Arc::clone(&fake.reply), ok("{}")))).await;
        let down = restart_piece_handler(
            axum::extract::Path("runner".to_string()),
            axum::extract::State(std::sync::Arc::clone(&state)),
        )
        .await
        .into_response();
        assert_eq!(
            down.status(),
            axum::http::StatusCode::CONFLICT,
            "a piece with no supervisor cannot be restarted"
        );
        let body = axum::body::to_bytes(down.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(
            body["error"]
                .as_str()
                .unwrap_or_default()
                .contains("BLAZER_RUNNER_RESTART_URL"),
            "the refusal names the line: {body}"
        );

        env.set("BLAZER_RUNNER_RESTART_URL", &supervisor.base);
        let asked = restart_piece_handler(
            axum::extract::Path("runner".to_string()),
            axum::extract::State(std::sync::Arc::clone(&state)),
        )
        .await
        .into_response();
        assert_eq!(asked.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(asked.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let rows = body["pieces"].as_array().unwrap_or_else(|| panic!("{body}"));
        assert_eq!(rows.len(), PIECES.len(), "{body}");
        let runner = rows.iter().find(|row| row["id"] == "runner").unwrap();
        assert_eq!(runner["state"], serde_json::json!("on"), "{body}");
        assert_eq!(runner["restart"], serde_json::json!("restarted"), "{body}");
        assert_eq!(runner["canRestart"], serde_json::json!(true), "{body}");
    }

    #[tokio::test]
    async fn an_outage_event_carries_the_piece_the_reason_and_both_names() {
        let _env = CleanEnv::new();
        let fake = Fake::spawn(Reply::Status(500, "{}".into())).await;
        _env.set("BLAZER_RUNNER_URL", &fake.base);
        let registry = PieceRegistry::new();
        let announced = registry.refresh(&client()).await;
        let event = outage_event(&announced[0]);

        assert_eq!(event.source, "blazer-server");
        assert_eq!(event.module, "pieces");
        assert_eq!(event.event_type, "piece.down");
        assert_eq!(event.severity, "warning");
        assert!(event.title.contains("Sandboxed runner"), "{event:?}");
        let entity = event.entity.unwrap();
        assert_eq!(entity.kind, "piece");
        assert_eq!(entity.id, "runner");
        assert_eq!(event.payload["piece"], "runner");
        assert_eq!(event.payload["state"], "broken");
        assert_eq!(event.payload["restart"], "unavailable");
        assert_eq!(event.payload["name"]["es"], "Ejecutor en jaula");
        assert!(
            event.payload["reason"].is_string(),
            "{:?}",
            event.payload
        );
    }
}
