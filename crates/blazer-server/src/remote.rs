//! Sessions whose owner is somewhere else: the remote-control relay.
//!
//! A TUI (today) or the headless host (later) owns the session and does all the
//! work on the user's own computer. This module is the server's side of that
//! link, and it only relays: it executes nothing and calls no model for these
//! sessions (`AGENTS.md`). Two WebSockets meet here:
//!
//! - `/ws/remote/owner`: the owner, one connection carrying every session it
//!   offers. It announces, reports state, sends each finished step already in
//!   the browser's vocabulary, and answers orders.
//! - `/ws/remote/watch/{session_id}`: one browser per connection. It receives
//!   the conversation from the last compaction (the server asks the owner for
//!   it when the watcher arrives) and then each new step; it sends ordinary
//!   `ClientMessage`s, which are relayed to the owner and treated there as if
//!   they had been typed on the computer.
//!
//! Order of arrival matters in two places, and both are handled by the registry
//! below rather than by the sockets: a watcher that joins mid-turn must see the
//! conversation *before* the steps that arrive while the snapshot is on its way
//! (they wait), and when two watchers answer the same permission the first one
//! wins and the second is told so.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::http::StatusCode;
use blazer_common::protocol::{ChatMessage, ClientMessage, ServerMessage, Session};
use blazer_common::remote_session::{
    RemoteOwnerCommand, RemoteOwnerMessage, RemoteSessionInfo, RemoteSessionState,
    ALREADY_RESOLVED_REASON, STALE_OWNER_REASON,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;
use tracing::{debug, warn};

/// The origin marker the session list and the web use for these sessions.
pub const REMOTE_ORIGIN: &str = "remote";

#[derive(Deserialize)]
pub struct WsAuthQuery {
    token: Option<String>,
}

/// One browser watching a session.
struct Watcher {
    tx: mpsc::UnboundedSender<ServerMessage>,
    /// While `Some`, frames wait here: the watcher has not been sent the
    /// conversation yet, and a step arriving before it would land on a screen
    /// that has nothing above it.
    pending: Option<Vec<ServerMessage>>,
}

/// One session on offer.
struct RemoteSession {
    info: RwLock<RemoteSessionInfo>,
    /// The owner connection's command channel. Replaced on reconnect.
    owner: RwLock<Option<mpsc::UnboundedSender<RemoteOwnerCommand>>>,
    watchers: Mutex<HashMap<u64, Watcher>>,
    /// Permission and question ids already answered from the web. The first
    /// answer wins; a later one is never delivered.
    answered: Mutex<HashSet<String>>,
    /// The number of the owner that may write the copy. It starts at 1 and goes
    /// up whenever ownership moves; an upload carrying another number is
    /// refused, so two computers never write the same session.
    owner_epoch: AtomicU64,
    /// Whether a copy of this session was ever stored for it (`/remote keep`).
    /// With one, the session survives its owner: it stays in the list, marked
    /// disconnected, and can be read.
    kept: AtomicBool,
    connected: AtomicBool,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: RwLock<chrono::DateTime<chrono::Utc>>,
}

/// What became of an order a watcher sent.
#[derive(Debug, PartialEq, Eq)]
pub enum OrderOutcome {
    /// Handed to the owner.
    Delivered,
    /// That permission or question had already been answered; the order was
    /// not delivered.
    AlreadyResolved(String),
    /// The owner is not connected, so nothing can be done with it.
    NoOwner,
}

/// Every remote session this server knows about, and who is watching it.
#[derive(Clone, Default)]
pub struct RemoteSessions {
    inner: Arc<RwLock<HashMap<String, Arc<RemoteSession>>>>,
    next_watcher: Arc<AtomicU64>,
    /// The browser notices to hand a state change to. `None` in tests and in a
    /// server built without a way to reach anybody.
    notifier: Option<crate::push::PushNotifier>,
}

impl RemoteSessions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_notifier(notifier: crate::push::PushNotifier) -> Self {
        Self {
            notifier: Some(notifier),
            ..Self::default()
        }
    }

    /// A session came on offer — first time, or again after a reconnect. Its
    /// watchers, if any, stay: the browser keeps watching the same session.
    pub fn announce(
        &self,
        info: RemoteSessionInfo,
        owner: mpsc::UnboundedSender<RemoteOwnerCommand>,
    ) {
        let now = chrono::Utc::now();
        let mut inner = self.inner.write().expect("remote registry poisoned");
        match inner.get(&info.session_id) {
            Some(existing) => {
                *existing.info.write().expect("remote info poisoned") = info;
                *existing.owner.write().expect("remote owner poisoned") = Some(owner);
                existing.connected.store(true, Ordering::SeqCst);
                *existing.updated_at.write().expect("remote clock poisoned") = now;
            }
            None => {
                inner.insert(
                    info.session_id.clone(),
                    Arc::new(RemoteSession {
                        info: RwLock::new(info),
                        owner: RwLock::new(Some(owner)),
                        watchers: Mutex::new(HashMap::new()),
                        answered: Mutex::new(HashSet::new()),
                        owner_epoch: AtomicU64::new(1),
                        kept: AtomicBool::new(false),
                        connected: AtomicBool::new(true),
                        created_at: now,
                        updated_at: RwLock::new(now),
                    }),
                );
            }
        }
    }

    /// The owner stopped offering this session. Watchers are dropped with it:
    /// in live mode nothing of it stays on the server.
    pub fn unregister(&self, session_id: &str) {
        let mut inner = self.inner.write().expect("remote registry poisoned");
        if let Some(session) = inner.remove(session_id) {
            session.connected.store(false, Ordering::SeqCst);
            session.watchers.lock().expect("watchers poisoned").clear();
        }
    }

    /// The offer as the owner last described it.
    pub fn info(&self, session_id: &str) -> Option<RemoteSessionInfo> {
        self.session(session_id)
            .map(|session| session.info.read().expect("remote info poisoned").clone())
    }

    /// The owner number this session is written under. The owner is told it
    /// when its offer is accepted, and again if ownership ever moves.
    pub fn owner_epoch(&self, session_id: &str) -> Option<u64> {
        self.session(session_id)
            .map(|session| session.owner_epoch.load(Ordering::SeqCst))
    }

    /// Bump the owner number: from now on only the new owner may write the
    /// copy. Returns the number the new owner has to write under.
    pub fn take_ownership(&self, session_id: &str) -> Option<u64> {
        let session = self.session(session_id)?;
        let epoch = session.owner_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        *session.updated_at.write().expect("remote clock poisoned") = chrono::Utc::now();
        Some(epoch)
    }

    /// Whether a copy of this session is stored on this server.
    pub fn has_copy(&self, session_id: &str) -> bool {
        self.session(session_id)
            .is_some_and(|session| session.kept.load(Ordering::SeqCst))
    }

    /// The number a copy may be written under, or `None` when it is stale. The
    /// check and the write are not atomic with each other, but only the owner
    /// holding the current number can pass it, and the number only moves when
    /// ownership is taken away from it.
    pub fn copy_epoch_is_current(&self, session_id: &str, epoch: u64) -> bool {
        self.owner_epoch(session_id) == Some(epoch)
    }

    /// A copy landed: from now on the session has one.
    pub fn copy_stored(&self, session_id: &str) {
        if let Some(session) = self.session(session_id) {
            session.kept.store(true, Ordering::SeqCst);
            *session.updated_at.write().expect("remote clock poisoned") = chrono::Utc::now();
        }
    }

    /// The owner's link ended. In live mode the offer dies with it; with a copy
    /// the session stays, disconnected, so the browser can still read it.
    pub fn owner_gone(&self, session_id: &str) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        if !session.kept.load(Ordering::SeqCst) {
            self.unregister(session_id);
            return;
        }
        *session.owner.write().expect("remote owner poisoned") = None;
        session.connected.store(false, Ordering::SeqCst);
        *session.updated_at.write().expect("remote clock poisoned") = chrono::Utc::now();
        let state = session.info.read().expect("remote info poisoned").state;
        self.deliver(
            session_id,
            ServerMessage::RemoteStateChanged {
                session_id: session_id.to_string(),
                state: state.as_str().to_string(),
            },
        );
    }

    /// Every session the registry knows, connected or not — the rows it
    /// publishes itself, so the disk listing does not repeat them.
    pub fn known_ids(&self) -> HashSet<String> {
        self.inner
            .read()
            .expect("remote registry poisoned")
            .values()
            .map(|session| {
                session
                    .info
                    .read()
                    .expect("remote info poisoned")
                    .session_id
                    .clone()
            })
            .collect()
    }

    /// The session is known and its owner is connected right now.
    pub fn knows(&self, session_id: &str) -> bool {
        self.inner
            .read()
            .expect("remote registry poisoned")
            .get(session_id)
            .is_some_and(|session| session.connected.load(Ordering::SeqCst))
    }

    /// What the owner says it is doing now. Watchers are told at once, so the
    /// web does not have to poll.
    pub fn set_state(&self, session_id: &str, state: RemoteSessionState) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let previous = session.info.read().expect("remote info poisoned").state;
        session.info.write().expect("remote info poisoned").state = state;
        *session.updated_at.write().expect("remote clock poisoned") = chrono::Utc::now();
        self.deliver(
            session_id,
            ServerMessage::RemoteStateChanged {
                session_id: session_id.to_string(),
                state: state.as_str().to_string(),
            },
        );

        // A session that starts waiting on its person, or that finishes a turn,
        // is the one thing worth waking a closed tab for. Repeating the same
        // state is not.
        if previous != state {
            if let (Some(notifier), Some(reason)) = (&self.notifier, push_reason(previous, state)) {
                let info = session.info.read().expect("remote info poisoned").clone();
                notifier.notify_in_background(crate::push::PushEvent::remote(
                    session_id,
                    &info.title,
                    &info.machine,
                    reason,
                ));
            }
        }
    }

    /// The permission mode the owner is in now. The first frame a watcher gets
    /// already carries it; this is for the changes that happen while somebody
    /// is watching, and the browser is told in the vocabulary it already
    /// understands (`permission_mode_changed`).
    pub fn set_mode(&self, session_id: &str, mode: &str) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let previous = {
            let mut info = session.info.write().expect("remote info poisoned");
            let previous = info.permission_mode.clone();
            info.permission_mode = mode.to_string();
            previous
        };
        *session.updated_at.write().expect("remote clock poisoned") = chrono::Utc::now();
        if previous == mode {
            return;
        }
        self.deliver(
            session_id,
            ServerMessage::PermissionModeChanged {
                mode: mode.to_string(),
                previous,
                session_id: session_id.to_string(),
            },
        );
    }

    /// Each finished step, to every watcher. A watcher still waiting for the
    /// conversation keeps them in order until it has it.
    pub fn deliver_step(&self, session_id: &str, messages: Vec<ServerMessage>) {
        for message in messages {
            self.deliver(session_id, message);
        }
    }

    fn deliver(&self, session_id: &str, message: ServerMessage) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let mut watchers = session.watchers.lock().expect("watchers poisoned");
        for watcher in watchers.values_mut() {
            match watcher.pending.as_mut() {
                Some(buffer) => buffer.push(message.clone()),
                None => {
                    let _ = watcher.tx.send(message.clone());
                }
            }
        }
    }

    /// A browser arrived. Its frames start flowing as soon as the owner has
    /// answered with the conversation so far.
    pub fn add_watcher(
        &self,
        session_id: &str,
    ) -> Option<(
        u64,
        mpsc::UnboundedReceiver<ServerMessage>,
        mpsc::UnboundedSender<ServerMessage>,
    )> {
        let session = self.session(session_id)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let id = self.next_watcher.fetch_add(1, Ordering::SeqCst);
        session.watchers.lock().expect("watchers poisoned").insert(
            id,
            Watcher {
                tx: tx.clone(),
                pending: Some(Vec::new()),
            },
        );
        // The conversation is asked for, never remembered: the server keeps no
        // copy in live mode.
        self.send_to_owner(
            &session,
            RemoteOwnerCommand::SendSnapshot {
                session_id: session_id.to_string(),
            },
        );
        Some((id, rx, tx))
    }

    pub fn remove_watcher(&self, session_id: &str, watcher_id: u64) {
        if let Some(session) = self.session(session_id) {
            session
                .watchers
                .lock()
                .expect("watchers poisoned")
                .remove(&watcher_id);
        }
    }

    /// The owner's answer to a snapshot request: the conversation, then
    /// whatever arrived while it was on its way.
    pub fn deliver_snapshot(&self, session_id: &str, title: String, messages: Vec<ChatMessage>) {
        let Some(session) = self.session(session_id) else {
            return;
        };
        let info = session.info.read().expect("remote info poisoned").clone();
        let frame = ServerMessage::SessionLoaded {
            session: remote_session_frame(&info, title, messages.len()),
            messages,
        };
        let mut watchers = session.watchers.lock().expect("watchers poisoned");
        for watcher in watchers.values_mut() {
            if watcher.pending.is_none() {
                // Already caught up: this is a duplicate request, not news.
                continue;
            }
            let buffered = watcher.pending.take().unwrap_or_default();
            if watcher.tx.send(frame.clone()).is_err() {
                continue;
            }
            for message in buffered {
                let _ = watcher.tx.send(message);
            }
        }
    }

    /// An order from a watcher, on its way to the owner. Approvals, rejections
    /// and answers are remembered by id: whoever answers first wins, and the
    /// rest are told the question is closed.
    pub fn order(&self, session_id: &str, order: ClientMessage) -> OrderOutcome {
        let Some(session) = self.session(session_id) else {
            return OrderOutcome::NoOwner;
        };
        // The id is only spent once the owner actually has the order: an
        // owner that is away may come back, and then that answer is still the
        // first one.
        let mut answered = session.answered.lock().expect("answers poisoned");
        let id = answered_id(&order);
        if let Some(id) = &id {
            if answered.contains(id) {
                return OrderOutcome::AlreadyResolved(id.clone());
            }
        }
        if !self.send_to_owner(
            &session,
            RemoteOwnerCommand::Order {
                session_id: session_id.to_string(),
                order,
            },
        ) {
            return OrderOutcome::NoOwner;
        }
        if let Some(id) = id {
            answered.insert(id.clone());
            // Ids are unique per call, so the set only grows while a session
            // lives; a cap keeps a very long one from growing without bound.
            if answered.len() > 4096 {
                answered.clear();
                answered.insert(id);
            }
        }
        OrderOutcome::Delivered
    }

    fn send_to_owner(&self, session: &Arc<RemoteSession>, command: RemoteOwnerCommand) -> bool {
        let owner = session.owner.read().expect("remote owner poisoned").clone();
        match owner {
            Some(tx) if tx.send(command).is_ok() => true,
            _ => false,
        }
    }

    /// The sessions on offer, as the web's list shows them.
    pub fn list(&self) -> Vec<serde_json::Value> {
        let inner = self.inner.read().expect("remote registry poisoned");
        let mut out: Vec<serde_json::Value> = inner
            .values()
            .map(|session| {
                let info = session.info.read().expect("remote info poisoned").clone();
                let created = session.created_at;
                let updated = *session.updated_at.read().expect("remote clock poisoned");
                serde_json::json!({
                    "id": info.session_id,
                    "title": info.title,
                    "preview": info.workspace.clone(),
                    "project_dir": info.workspace,
                    "agent_slug": serde_json::Value::Null,
                    "parent_session_id": serde_json::Value::Null,
                    "model": info.model,
                    "mode": info.permission_mode,
                    "provider_id": serde_json::Value::Null,
                    "origin": REMOTE_ORIGIN,
                    "machine": info.machine,
                    "connected": session.connected.load(Ordering::SeqCst),
                    "state": info.state.as_str(),
                    "created_at": created.to_rfc3339(),
                    "last_updated": updated.to_rfc3339(),
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b["last_updated"]
                .as_str()
                .unwrap_or_default()
                .cmp(a["last_updated"].as_str().unwrap_or_default())
        });
        out
    }

    fn session(&self, session_id: &str) -> Option<Arc<RemoteSession>> {
        self.inner
            .read()
            .expect("remote registry poisoned")
            .get(session_id)
            .cloned()
    }
}

/// Which state changes deserve a browser notice. `idle` after `working` is a
/// finished turn; `idle` after waiting means the answer already exists, here or
/// somewhere else, which is not news.
fn push_reason(
    previous: RemoteSessionState,
    next: RemoteSessionState,
) -> Option<crate::push::PushReason> {
    if previous == next {
        return None;
    }
    match (previous, next) {
        (_, RemoteSessionState::WaitingPermission) => {
            Some(crate::push::PushReason::Permission { tool: None })
        }
        (_, RemoteSessionState::WaitingAnswer) => Some(crate::push::PushReason::Answer),
        (RemoteSessionState::Working, RemoteSessionState::Idle) => {
            Some(crate::push::PushReason::Done)
        }
        _ => None,
    }
}

/// The id an order is an answer to, for the ones that answer something.
fn answered_id(order: &ClientMessage) -> Option<String> {
    match order {
        ClientMessage::ApproveToolExecution { id, .. }
        | ClientMessage::RejectToolExecution { id }
        | ClientMessage::AnswerUserQuestion { id, .. } => Some(id.clone()),
        _ => None,
    }
}

/// The `Session` a watcher's first frame carries: the ordinary one, saying
/// where it really runs.
pub fn remote_session_frame(info: &RemoteSessionInfo, title: String, message_count: usize) -> Session {
    let now = chrono::Utc::now();
    Session {
        id: info.session_id.clone(),
        name: if title.trim().is_empty() {
            info.title.clone()
        } else {
            title
        },
        preview: None,
        mode: info.permission_mode.clone(),
        workspace: info.workspace.clone(),
        agent_slug: None,
        created_at: now,
        updated_at: now,
        message_count,
        ephemeral: false,
        origin: Some(REMOTE_ORIGIN.to_string()),
        machine: Some(info.machine.clone()),
        connected: Some(true),
        state: Some(info.state.as_str().to_string()),
    }
}

// =============================================================================
// The two sockets
// =============================================================================

/// `/ws/remote/owner` — the session owner's link, one connection for all the
/// sessions it offers.
pub async fn ws_remote_owner_handler(
    ws: WebSocketUpgrade,
    Query(auth): Query<WsAuthQuery>,
    State(state): State<Arc<crate::AppState>>,
) -> impl IntoResponse {
    if !crate::api_auth::ws_token_is_valid(&state.accounts, auth.token.as_deref()).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    ws.on_upgrade(move |socket| handle_owner_socket(socket, state))
        .into_response()
}

async fn handle_owner_socket(socket: WebSocket, state: Arc<crate::AppState>) {
    let (mut sink, mut stream) = socket.split();
    let (frames_tx, mut frames_rx) = mpsc::unbounded_channel::<WsMessage>();
    let (commands_tx, mut commands_rx) = mpsc::unbounded_channel::<RemoteOwnerCommand>();

    let writer = tokio::spawn(async move {
        while let Some(frame) = frames_rx.recv().await {
            if sink.send(frame).await.is_err() {
                break;
            }
        }
    });

    let mut announced: HashSet<String> = HashSet::new();
    loop {
        tokio::select! {
            incoming = stream.next() => {
                let Some(Ok(message)) = incoming else { break };
                let WsMessage::Text(text) = message else { continue };
                let frame: RemoteOwnerMessage = match serde_json::from_str(&text) {
                    Ok(frame) => frame,
                    Err(error) => {
                        warn!("remote owner sent an unreadable frame: {error}");
                        continue;
                    }
                };
                match frame {
                    RemoteOwnerMessage::Announce { session } => {
                        debug!(session = %session.session_id, "remote session announced");
                        announced.insert(session.session_id.clone());
                        let session_id = session.session_id.clone();
                        state.remote.announce(session, commands_tx.clone());
                        // The number this owner writes copies under.
                        let epoch = state.remote.owner_epoch(&session_id).unwrap_or(1);
                        let told = serde_json::to_string(&RemoteOwnerCommand::Epoch {
                            session_id,
                            epoch,
                        })
                        .ok();
                        if let Some(told) = told {
                            let _ = frames_tx.send(WsMessage::Text(told.into()));
                        }
                    }
                    RemoteOwnerMessage::Copy {
                        session_id,
                        owner_epoch,
                        machine,
                        install_id,
                        bundle,
                        messages,
                    } => {
                        let refused = !state
                            .remote
                            .copy_epoch_is_current(&session_id, owner_epoch);
                        if refused {
                            // Somebody else owns the session now. The copy is
                            // not written: two histories must never mix.
                            let refused = serde_json::to_string(
                                &RemoteOwnerCommand::CopyRefused {
                                    session_id: session_id.clone(),
                                    reason: STALE_OWNER_REASON.to_string(),
                                },
                            );
                            if let Ok(refused) = refused {
                                let _ =
                                    frames_tx.send(WsMessage::Text(refused.into()));
                            }
                            continue;
                        }
                        let Ok(bytes) = blazer_common::remote_session::decode_bundle(&bundle)
                        else {
                            warn!(session = %session_id, "remote copy: unreadable bundle");
                            continue;
                        };
                        let info = state
                            .remote
                            .info(&session_id)
                            .unwrap_or_else(|| RemoteSessionInfo {
                                session_id: session_id.clone(),
                                title: session_id.clone(),
                                machine: machine.clone(),
                                workspace: String::new(),
                                model: None,
                                permission_mode: "chat".into(),
                                install_id: install_id.clone(),
                                state: RemoteSessionState::Idle,
                            });
                        let marker = crate::sessions::RemoteCopyMarker {
                            machine: if machine.trim().is_empty() {
                                info.machine.clone()
                            } else {
                                machine.clone()
                            },
                            install_id: if install_id.trim().is_empty() {
                                info.install_id.clone()
                            } else {
                                install_id.clone()
                            },
                            title: info.title.clone(),
                            workspace: info.workspace.clone(),
                            permission_mode: info.permission_mode.clone(),
                            messages,
                        };
                        match crate::sessions::store_remote_copy(
                            &state, marker, bytes, &session_id,
                        )
                        .await
                        {
                            Ok(()) => {
                                debug!(session = %session_id, "remote copy stored");
                                state.remote.copy_stored(&session_id);
                            }
                            Err(error) => {
                                warn!(session = %session_id, "remote copy refused: {error}");
                                let refused = serde_json::to_string(
                                    &RemoteOwnerCommand::CopyRefused {
                                        session_id: session_id.clone(),
                                        reason: error.to_string(),
                                    },
                                );
                                if let Ok(refused) = refused {
                                    let _ =
                                        frames_tx.send(WsMessage::Text(refused.into()));
                                }
                            }
                        }
                    }
                    RemoteOwnerMessage::State { session_id, state: value } => {
                        state.remote.set_state(&session_id, value);
                    }
                    RemoteOwnerMessage::Mode { session_id, mode } => {
                        state.remote.set_mode(&session_id, &mode);
                    }
                    RemoteOwnerMessage::Step { session_id, messages } => {
                        state.remote.deliver_step(&session_id, messages);
                    }
                    RemoteOwnerMessage::Snapshot { session_id, title, messages } => {
                        state.remote.deliver_snapshot(&session_id, title, messages);
                    }
                    RemoteOwnerMessage::Gone { session_id } => {
                        announced.remove(&session_id);
                        state.remote.unregister(&session_id);
                    }
                }
            }
            command = commands_rx.recv() => {
                let Some(command) = command else { break };
                let Ok(text) = serde_json::to_string(&command) else { continue };
                if frames_tx.send(WsMessage::Text(text.into())).is_err() {
                    break;
                }
            }
        }
    }

    // Live mode: the offer dies with the connection. With a copy it stays,
    // disconnected, so the browser can still read it.
    for session_id in announced {
        state.remote.owner_gone(&session_id);
    }
    writer.abort();
}

/// `/ws/remote/watch/{session_id}` — one browser following one session.
pub async fn ws_remote_watch_handler(
    ws: WebSocketUpgrade,
    Path(session_id): Path<String>,
    Query(auth): Query<WsAuthQuery>,
    State(state): State<Arc<crate::AppState>>,
) -> impl IntoResponse {
    if !crate::api_auth::ws_token_is_valid(&state.accounts, auth.token.as_deref()).await {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !state.remote.knows(&session_id) {
        // Its owner has gone. With a copy (`/remote keep`) the session is still
        // there, read-only: the browser reads it and every order is refused.
        let dir = crate::sessions_dir(&state.config);
        let Some((title, marker)) = crate::sessions::remote_copy(&dir, &session_id) else {
            // Unknown, and no copy either: there is nothing to watch.
            return StatusCode::NOT_FOUND.into_response();
        };
        return ws
            .on_upgrade(move |socket| handle_copy_watch(socket, session_id, title, marker))
            .into_response();
    }
    ws.on_upgrade(move |socket| handle_watch_socket(socket, session_id, state))
        .into_response()
}

/// A session whose owner is away, served from its copy: the conversation as it
/// was when the owner left, and nothing else. There is nobody to order around,
/// so every order comes back as "the owner is not connected".
async fn handle_copy_watch(
    socket: WebSocket,
    session_id: String,
    title: String,
    marker: crate::sessions::RemoteCopyMarker,
) {
    let (mut sink, mut stream) = socket.split();
    let now = chrono::Utc::now();
    let frame = ServerMessage::SessionLoaded {
        session: Session {
            id: session_id.clone(),
            name: title,
            preview: None,
            mode: marker.permission_mode.clone(),
            workspace: marker.workspace.clone(),
            agent_slug: None,
            created_at: now,
            updated_at: now,
            message_count: marker.messages.len(),
            ephemeral: false,
            origin: Some(REMOTE_ORIGIN.to_string()),
            machine: Some(marker.machine.clone()),
            connected: Some(false),
            state: Some(RemoteSessionState::Idle.as_str().to_string()),
        },
        messages: marker.messages,
    };
    if let Ok(text) = serde_json::to_string(&frame) {
        if sink.send(WsMessage::Text(text.into())).await.is_err() {
            return;
        }
    }
    while let Some(incoming) = stream.next().await {
        let Ok(WsMessage::Text(text)) = incoming else {
            continue;
        };
        let Ok(order) = serde_json::from_str::<ClientMessage>(&text) else {
            continue;
        };
        let answer = ServerMessage::Error {
            message: "the session's owner is not connected: its copy can only be read"
                .to_string(),
            session_id: session_id.clone(),
        };
        let _ = order;
        if let Ok(text) = serde_json::to_string(&answer) {
            if sink.send(WsMessage::Text(text.into())).await.is_err() {
                break;
            }
        }
    }
}

async fn handle_watch_socket(socket: WebSocket, session_id: String, state: Arc<crate::AppState>) {
    let Some((watcher_id, mut frames_rx, watcher_tx)) = state.remote.add_watcher(&session_id)
    else {
        return;
    };
    let (mut sink, mut stream) = socket.split();

    loop {
        tokio::select! {
            frame = frames_rx.recv() => {
                let Some(frame) = frame else { break };
                let Ok(text) = serde_json::to_string(&frame) else { continue };
                if sink.send(WsMessage::Text(text.into())).await.is_err() {
                    break;
                }
            }
            incoming = stream.next() => {
                let Some(Ok(message)) = incoming else { break };
                let WsMessage::Text(text) = message else { continue };
                let order: ClientMessage = match serde_json::from_str(&text) {
                    Ok(order) => order,
                    Err(error) => {
                        warn!("remote watcher sent an unreadable order: {error}");
                        continue;
                    }
                };
                match state.remote.order(&session_id, order) {
                    OrderOutcome::Delivered => {}
                    OrderOutcome::AlreadyResolved(id) => {
                        let _ = watcher_tx.send(ServerMessage::RemoteOrderRejected {
                            session_id: session_id.clone(),
                            id,
                            reason: ALREADY_RESOLVED_REASON.to_string(),
                        });
                    }
                    OrderOutcome::NoOwner => {
                        let _ = watcher_tx.send(ServerMessage::Error {
                            message: "the session's owner is not connected".to_string(),
                            session_id: session_id.clone(),
                        });
                    }
                }
            }
        }
    }

    state.remote.remove_watcher(&session_id, watcher_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(state: RemoteSessionState) -> RemoteSessionInfo {
        RemoteSessionInfo {
            session_id: "s1".into(),
            title: "Arreglar el build".into(),
            machine: "workstation".into(),
            workspace: "/home/user/proyectos/blazer".into(),
            model: Some("deepseek".into()),
            permission_mode: "chat".into(),
            install_id: "inst-workstation".into(),
            state,
        }
    }

    fn registry_with_owner() -> (RemoteSessions, mpsc::UnboundedReceiver<RemoteOwnerCommand>) {
        let registry = RemoteSessions::new();
        let (tx, rx) = mpsc::unbounded_channel();
        registry.announce(info(RemoteSessionState::Working), tx);
        (registry, rx)
    }

    fn chunk(text: &str) -> ServerMessage {
        ServerMessage::Chunk {
            content: text.to_string(),
            session_id: "s1".into(),
        }
    }

    #[test]
    fn only_waiting_or_a_finished_turn_deserves_a_browser_notice() {
        use crate::push::PushReason;
        use RemoteSessionState::*;

        assert_eq!(
            push_reason(Working, WaitingPermission),
            Some(PushReason::Permission { tool: None })
        );
        assert_eq!(push_reason(Working, WaitingAnswer), Some(PushReason::Answer));
        assert_eq!(push_reason(Working, Idle), Some(PushReason::Done));
        assert_eq!(push_reason(WaitingPermission, WaitingPermission), None);
        assert_eq!(push_reason(WaitingAnswer, Idle), None);
        assert_eq!(push_reason(Idle, Working), None);
    }

    /// The whole point of the buffer: a watcher that arrives mid-turn sees the
    /// conversation first and only then what happened while it was on its way.
    #[test]
    fn a_watcher_that_arrives_late_gets_the_conversation_and_then_only_what_is_new() {
        let (registry, mut owner) = registry_with_owner();
        registry.deliver_step("s1", vec![chunk("antes")]);

        let (first, mut first_rx, _) = registry.add_watcher("s1").expect("watching");
        let (second, mut second_rx, _) = registry.add_watcher("s1").expect("watching");
        // Both watchers made the server ask the owner for the conversation.
        for _ in 0..2 {
            match owner.try_recv() {
                Ok(RemoteOwnerCommand::SendSnapshot { session_id }) => assert_eq!(session_id, "s1"),
                other => panic!("{other:?}"),
            }
        }

        registry.deliver_step("s1", vec![chunk("mientras llega la foto")]);
        assert!(first_rx.try_recv().is_err(), "nothing before the photo");

        registry.deliver_snapshot(
            "s1",
            "Arreglar el build".into(),
            vec![
                ChatMessage::new_user("hola".into()),
                ChatMessage::new_user("antes".into()),
            ],
        );

        for rx in [&mut first_rx, &mut second_rx] {
            match rx.try_recv().expect("the photo arrives first") {
                ServerMessage::SessionLoaded { session, messages } => {
                    assert_eq!(session.id, "s1");
                    assert_eq!(session.origin.as_deref(), Some(REMOTE_ORIGIN));
                    assert_eq!(session.machine.as_deref(), Some("workstation"));
                    assert_eq!(messages.len(), 2);
                }
                other => panic!("{other:?}"),
            }
            match rx.try_recv().expect("then what happened in between") {
                ServerMessage::Chunk { content, .. } => assert_eq!(content, "mientras llega la foto"),
                other => panic!("{other:?}"),
            }
            assert!(rx.try_recv().is_err(), "and nothing more");
        }

        // From here on, only the new steps.
        registry.deliver_step("s1", vec![chunk("despues")]);
        for rx in [&mut first_rx, &mut second_rx] {
            match rx.try_recv().expect("the new step") {
                ServerMessage::Chunk { content, .. } => assert_eq!(content, "despues"),
                other => panic!("{other:?}"),
            }
            assert!(rx.try_recv().is_err());
        }

        registry.remove_watcher("s1", first);
        registry.remove_watcher("s1", second);
    }

    /// Two watchers answer the same permission: the first one is delivered and
    /// the second is told it is already resolved.
    #[test]
    fn two_answers_to_one_permission_only_the_first_counts() {
        let (registry, mut owner) = registry_with_owner();
        let approve = || ClientMessage::ApproveToolExecution {
            id: "t1".into(),
            payload: None,
        };

        assert_eq!(registry.order("s1", approve()), OrderOutcome::Delivered);
        match owner.try_recv() {
            Ok(RemoteOwnerCommand::Order { order, .. }) => {
                assert!(matches!(order, ClientMessage::ApproveToolExecution { .. }))
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            registry.order("s1", approve()),
            OrderOutcome::AlreadyResolved("t1".into())
        );
        assert!(
            owner.try_recv().is_err(),
            "the losing answer never reaches the owner"
        );

        // A question answered is closed the same way, and a different id is a
        // different question.
        let answer = |id: &str, text: &str| ClientMessage::AnswerUserQuestion {
            session_id: "s1".into(),
            id: id.into(),
            answer: text.into(),
        };
        assert_eq!(
            registry.order("s1", answer("q1", "si")),
            OrderOutcome::Delivered
        );
        assert_eq!(
            registry.order("s1", answer("q1", "no")),
            OrderOutcome::AlreadyResolved("q1".into())
        );
        assert_eq!(
            registry.order("s1", answer("q2", "si")),
            OrderOutcome::Delivered
        );
    }

    /// In live mode nothing of the session stays behind: closing the owner's
    /// link takes it out of the list.
    #[test]
    fn a_session_leaves_the_list_when_its_owner_disconnects() {
        let (registry, _owner) = registry_with_owner();
        assert_eq!(registry.list().len(), 1);
        assert!(registry.knows("s1"));

        registry.unregister("s1");

        assert!(registry.list().is_empty());
        assert!(!registry.knows("s1"));
        assert_eq!(
            registry.order("s1", ClientMessage::StopGeneration),
            OrderOutcome::NoOwner
        );
    }

    /// The list carries what the web needs to draw the row: where it runs, the
    /// computer's name, and what it is doing — kept current as the owner
    /// reports.
    #[test]
    fn the_list_names_the_computer_and_the_state_it_is_in() {
        let (registry, _owner) = registry_with_owner();
        let row = registry.list().remove(0);
        assert_eq!(row["origin"], REMOTE_ORIGIN);
        assert_eq!(row["machine"], "workstation");
        assert_eq!(row["connected"], true);
        assert_eq!(row["state"], "working");
        assert_eq!(row["title"], "Arreglar el build");

        registry.set_state("s1", RemoteSessionState::WaitingPermission);
        assert_eq!(registry.list()[0]["state"], "waiting_permission");
    }

    /// The permission mode travels with the offer, and a change of it reaches
    /// the browser in the vocabulary it already understands. Without it a
    /// watcher opened every session labelled «Chat», whatever the PC was in.
    #[test]
    fn the_mode_travels_with_the_offer_and_with_its_changes() {
        let (registry, _owner) = registry_with_owner();
        assert_eq!(registry.list()[0]["mode"], "chat");
        assert_eq!(
            remote_session_frame(&info(RemoteSessionState::Idle), "t".into(), 0).mode,
            "chat"
        );

        let (_, mut rx, _) = registry.add_watcher("s1").expect("watching");
        registry.deliver_snapshot("s1", "Arreglar el build".into(), vec![]);
        let _ = rx.try_recv().expect("the photo");

        registry.set_mode("s1", "plan");
        match rx.try_recv().expect("the change") {
            ServerMessage::PermissionModeChanged {
                mode, previous, ..
            } => {
                assert_eq!(mode, "plan");
                assert_eq!(previous, "chat");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(registry.list()[0]["mode"], "plan");

        // The same mode again is not news.
        registry.set_mode("s1", "plan");
        assert!(rx.try_recv().is_err());

        // A watcher that arrives now is told the current mode in its first
        // frame instead of defaulting to chat.
        let (_, mut rx2, _) = registry.add_watcher("s1").expect("watching");
        registry.deliver_snapshot("s1", "Arreglar el build".into(), vec![]);
        match rx2.try_recv().expect("the photo") {
            ServerMessage::SessionLoaded { session, .. } => assert_eq!(session.mode, "plan"),
            other => panic!("{other:?}"),
        }
    }

    /// A watcher hears the state change without asking for it.
    #[test]
    fn a_state_change_reaches_the_watcher_at_once() {
        let (registry, _owner) = registry_with_owner();
        let (_, mut rx, _) = registry.add_watcher("s1").expect("watching");
        registry.deliver_snapshot("s1", "Arreglar el build".into(), vec![]);
        let _ = rx.try_recv().expect("the photo");

        registry.set_state("s1", RemoteSessionState::WaitingAnswer);
        match rx.try_recv().expect("the state") {
            ServerMessage::RemoteStateChanged { state, .. } => assert_eq!(state, "waiting_answer"),
            other => panic!("{other:?}"),
        }
    }

    /// An owner that reconnects keeps its session's watchers: the browser was
    /// following a session, not a socket.
    #[test]
    fn a_reconnect_keeps_the_watchers() {
        let (registry, _old_owner) = registry_with_owner();
        let (_, mut rx, _) = registry.add_watcher("s1").expect("watching");
        registry.deliver_snapshot("s1", "Arreglar el build".into(), vec![]);
        let _ = rx.try_recv().expect("the photo");

        let (tx, mut new_owner) = mpsc::unbounded_channel();
        registry.announce(info(RemoteSessionState::Idle), tx);

        registry.deliver_step("s1", vec![chunk("tras reconectar")]);
        match rx.try_recv().expect("the step") {
            ServerMessage::Chunk { content, .. } => assert_eq!(content, "tras reconectar"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            registry.order("s1", ClientMessage::StopGeneration),
            OrderOutcome::Delivered
        );
        assert!(new_owner.try_recv().is_ok(), "orders go to the new link");
    }

    /// The first frame says where the session really runs, so the web can badge
    /// it without asking the list again.
    #[test]
    fn the_first_frame_says_where_the_session_runs() {
        let frame = remote_session_frame(&info(RemoteSessionState::Idle), "otro".into(), 3);
        assert_eq!(frame.origin.as_deref(), Some(REMOTE_ORIGIN));
        assert_eq!(frame.machine.as_deref(), Some("workstation"));
        assert_eq!(frame.connected, Some(true));
        assert_eq!(frame.state.as_deref(), Some("idle"));
        assert_eq!(frame.name, "otro");
        assert_eq!(frame.message_count, 3);
    }

    // ── With a copy (`/remote keep`) ─────────────────────────────────────────

    /// The number the copy is written under is the server's, and only the
    /// owner holding it may write. That is what keeps two computers from
    /// writing the same session.
    #[test]
    fn only_the_current_owner_number_may_write_the_copy() {
        let (registry, _owner) = registry_with_owner();
        assert_eq!(registry.owner_epoch("s1"), Some(1));
        assert!(registry.copy_epoch_is_current("s1", 1));

        assert_eq!(registry.take_ownership("s1"), Some(2));
        assert!(
            !registry.copy_epoch_is_current("s1", 1),
            "the owner that lost the session cannot write over it"
        );
        assert!(registry.copy_epoch_is_current("s1", 2));
        assert_eq!(registry.take_ownership("s1"), Some(3));
    }

    /// A copy makes the session outlive its owner: the row stays, marked
    /// disconnected, and the browser can still read it. Live mode keeps the
    /// behaviour it had — the row leaves with the owner.
    #[test]
    fn a_copy_keeps_the_session_listed_after_its_owner_leaves() {
        let (registry, _owner) = registry_with_owner();
        registry.copy_stored("s1");

        registry.owner_gone("s1");

        assert!(!registry.knows("s1"));
        let row = registry.list().remove(0);
        assert_eq!(row["connected"], false);
        assert_eq!(row["machine"], "workstation");

        // The live-mode session, without a copy, still disappears.
        let (live, _owner) = registry_with_owner();
        live.owner_gone("s1");
        assert!(live.list().is_empty());
    }

    /// A `.tar.zst` bundle shaped like the ones the TUI sends: `<id>/…`.
    fn copy_bundle(session_id: &str) -> Vec<u8> {
        use tar::{Builder, Header};
        use zstd::stream::write::Encoder;

        let mut encoder = Encoder::new(Vec::new(), 3).expect("encoder");
        {
            let mut tar = Builder::new(&mut encoder);
            for (name, body) in [
                (format!("{session_id}/conversation.jsonl"), "{\"type\":\"user\"}\n"),
                (format!("{session_id}/assets/foto.png"), "png"),
            ] {
                let mut header = Header::new_gnu();
                header.set_path(&name).expect("path");
                header.set_size(body.len() as u64);
                header.set_cksum();
                tar.append(&header, body.as_bytes()).expect("append");
            }
            tar.finish().expect("finish");
        }
        encoder.finish().expect("zstd")
    }

    /// End to end with a copy: the owner uploads it, goes away, and the copy is
    /// still in the list as an ordinary session of the server — with the
    /// computer's name, disconnected — and a watcher can read it. Writing to it
    /// is refused: there is nobody to write for.
    #[tokio::test]
    async fn the_copy_outlives_the_owner_and_is_readable_but_not_writable() {
        let (addr, state, token, dir) = live_server().await;
        let sessions_dir = crate::sessions_dir(&state.config);

        let mut owner = tokio_tungstenite::connect_async(format!(
            "ws://{addr}{REMOTE_OWNER_PATH}?token={token}"
        ))
        .await
        .expect("the owner connects")
        .0;
        send(
            &mut owner,
            &RemoteOwnerMessage::Announce {
                session: info(RemoteSessionState::Working),
            },
        )
        .await;
        until(|| state.remote.knows("s1")).await;
        // The number it must write under comes with the accepted offer.
        let told: RemoteOwnerCommand = next_frame(&mut owner).await;
        let epoch = match told {
            RemoteOwnerCommand::Epoch { epoch, .. } => epoch,
            other => panic!("{other:?}"),
        };
        assert_eq!(epoch, 1);

        send(
            &mut owner,
            &RemoteOwnerMessage::Copy {
                session_id: "s1".into(),
                owner_epoch: epoch,
                machine: "workstation".into(),
                install_id: "inst-workstation".into(),
                bundle: blazer_common::remote_session::encode_bundle(&copy_bundle("s1")),
                messages: vec![ChatMessage::new_user("hola".into())],
            },
        )
        .await;
        until(|| state.remote.has_copy("s1")).await;
        // The folder is where the server keeps every session: the list, the
        // archive and the delete work on it without a second storage.
        assert!(sessions_dir.join("s1/conversation.jsonl").is_file());
        assert!(sessions_dir.join("s1/assets/foto.png").is_file());
        assert!(crate::sessions::remote_copy_marker_path(&sessions_dir, "s1").is_file());
        let _ = dir;

        // The TUI goes away.
        owner.close(None).await.expect("close");
        drop(owner);
        until(|| !state.remote.knows("s1")).await;

        // Listed, by the ordinary listing, as a session of another computer
        // that is not connected — and only once, not twice.
        let response = crate::sessions::list_sessions_handler(axum::extract::State(
            Arc::clone(&state),
        ))
        .await;
        let body = axum::body::to_bytes(response.into_response().into_body(), usize::MAX)
            .await
            .expect("a body");
        let listing: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let rows: Vec<&serde_json::Value> = listing["sessions"]
            .as_array()
            .expect("an array")
            .iter()
            .filter(|row| row["id"] == "s1")
            .collect();
        assert_eq!(rows.len(), 1, "one row, not the disk copy and the live one");
        assert_eq!(rows[0]["origin"], REMOTE_ORIGIN);
        assert_eq!(rows[0]["machine"], "workstation");
        assert_eq!(rows[0]["connected"], false);

        // Readable: the watcher gets the conversation the owner left behind.
        let mut watcher = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/ws/remote/watch/s1?token={token}"
        ))
        .await
        .expect("the watcher connects to the copy")
        .0;
        match next_frame::<ServerMessage>(&mut watcher).await {
            ServerMessage::SessionLoaded { session, messages } => {
                assert_eq!(session.id, "s1");
                assert_eq!(session.connected, Some(false));
                assert_eq!(session.machine.as_deref(), Some("workstation"));
                assert_eq!(messages.len(), 1);
                assert_eq!(messages[0].content, "hola");
            }
            other => panic!("{other:?}"),
        }

        // And not writable: there is no owner to carry the order to.
        // A watcher typing into the copy.
        let order: ClientMessage = serde_json::from_value(serde_json::json!({
            "type": "message",
            "content": "sigue",
            "session_id": "s1"
        }))
        .expect("an ordinary order");
        send(&mut watcher, &order).await;
        match next_frame::<ServerMessage>(&mut watcher).await {
            ServerMessage::Error { message, .. } => {
                assert!(message.contains("not connected"), "{message}")
            }
            other => panic!("{other:?}"),
        }
    }

    // ── Over real sockets ────────────────────────────────────────────────────
    //
    // The registry is only half of it: these endpoints are WebSocket upgrades
    // behind the same query-token auth as /ws/chat, and the only honest way to
    // know they work is to connect and talk to them.

    use axum::routing::get;
    use axum::Router;
    use blazer_common::remote_session::REMOTE_OWNER_PATH;
    use futures::{SinkExt, StreamExt};
    use serde::de::DeserializeOwned;
    use tokio_tungstenite::tungstenite::Message;

    /// A server on a real port, with one admin account, and its token.
    async fn live_server() -> (
        std::net::SocketAddr,
        Arc<crate::AppState>,
        String,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = crate::project_root_tests::test_state_with_worktrees_dir(dir.path());
        let token = {
            let mut store = state.accounts.write().await;
            store
                .create_admin("admin", "longenoughpw")
                .expect("create the admin");
            store.login("admin", "longenoughpw").expect("log in").0
        };
        let state = Arc::new(state);
        let app = Router::new()
            .route(REMOTE_OWNER_PATH, get(ws_remote_owner_handler))
            .route(
                "/ws/remote/watch/{session_id}",
                get(ws_remote_watch_handler),
            )
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a test port");
        let addr = listener.local_addr().expect("local address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (addr, state, token, dir)
    }

    type Socket =
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    async fn next_frame<T: DeserializeOwned>(socket: &mut Socket) -> T {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .expect("a frame in time")
            .expect("the socket is open")
            .expect("a frame, not a socket error");
        let Message::Text(text) = frame else {
            panic!("expected text, got {frame:?}");
        };
        serde_json::from_str(&text).expect("a frame this side understands")
    }

    async fn send<T: serde::Serialize>(socket: &mut Socket, frame: &T) {
        let text = serde_json::to_string(frame).expect("serialize");
        socket
            .send(Message::Text(text.into()))
            .await
            .expect("sent");
    }

    /// Wait until the server's registry has caught up with what was just sent.
    async fn until(mut ready: impl FnMut() -> bool) {
        for _ in 0..200 {
            if ready() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the server never caught up");
    }

    /// The whole feature, end to end: an owner offers a session, a browser that
    /// arrives late gets the conversation and then only what is new, two
    /// answers to one permission leave exactly one winner, and closing the
    /// owner's link takes the session away.
    #[tokio::test]
    async fn a_watcher_follows_an_offered_session_over_real_sockets() {
        let (addr, state, token, _dir) = live_server().await;

        let mut owner = tokio_tungstenite::connect_async(format!(
            "ws://{addr}{REMOTE_OWNER_PATH}?token={token}"
        ))
        .await
        .expect("the owner connects")
        .0;

        send(
            &mut owner,
            &RemoteOwnerMessage::Announce {
                session: info(RemoteSessionState::Working),
            },
        )
        .await;
        until(|| state.remote.knows("s1")).await;
        // The number this owner writes copies under comes with the offer.
        let epoch: RemoteOwnerCommand = next_frame(&mut owner).await;
        assert!(matches!(epoch, RemoteOwnerCommand::Epoch { .. }), "{epoch:?}");

        // A browser arrives. The server asks the owner for the conversation.
        let mut first = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/ws/remote/watch/s1?token={token}"
        ))
        .await
        .expect("the watcher connects")
        .0;
        let asked: RemoteOwnerCommand = next_frame(&mut owner).await;
        assert!(
            matches!(asked, RemoteOwnerCommand::SendSnapshot { ref session_id } if session_id == "s1"),
            "{asked:?}"
        );

        // A step arrives while the photo is still on its way: it must wait for
        // it, never overtake it.
        send(
            &mut owner,
            &RemoteOwnerMessage::Step {
                session_id: "s1".into(),
                messages: vec![chunk("mientras llega la foto")],
            },
        )
        .await;
        send(
            &mut owner,
            &RemoteOwnerMessage::Snapshot {
                session_id: "s1".into(),
                title: "Arreglar el build".into(),
                messages: vec![
                    ChatMessage::new_user("hola".into()),
                    ChatMessage::new_user("antes".into()),
                ],
            },
        )
        .await;

        match next_frame::<ServerMessage>(&mut first).await {
            ServerMessage::SessionLoaded { session, messages } => {
                assert_eq!(session.id, "s1");
                assert_eq!(session.origin.as_deref(), Some(REMOTE_ORIGIN));
                assert_eq!(session.machine.as_deref(), Some("workstation"));
                assert_eq!(messages.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        match next_frame::<ServerMessage>(&mut first).await {
            ServerMessage::Chunk { content, .. } => assert_eq!(content, "mientras llega la foto"),
            other => panic!("{other:?}"),
        }

        // A second browser, watching the same session, gets its own photo and
        // then the same steps.
        let mut second = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/ws/remote/watch/s1?token={token}"
        ))
        .await
        .expect("the second watcher connects")
        .0;
        let asked: RemoteOwnerCommand = next_frame(&mut owner).await;
        assert!(matches!(asked, RemoteOwnerCommand::SendSnapshot { .. }));
        send(
            &mut owner,
            &RemoteOwnerMessage::Snapshot {
                session_id: "s1".into(),
                title: "Arreglar el build".into(),
                messages: vec![ChatMessage::new_user("hola".into())],
            },
        )
        .await;
        let _photo: ServerMessage = next_frame(&mut second).await;

        send(
            &mut owner,
            &RemoteOwnerMessage::Step {
                session_id: "s1".into(),
                messages: vec![chunk("lo nuevo")],
            },
        )
        .await;
        for socket in [&mut first, &mut second] {
            match next_frame::<ServerMessage>(socket).await {
                ServerMessage::Chunk { content, .. } => assert_eq!(content, "lo nuevo"),
                other => panic!("{other:?}"),
            }
        }

        // One answer to the permission, and then the same answer from the other
        // browser: the first one travels, the second is told it is closed.
        send(
            &mut first,
            &ClientMessage::ApproveToolExecution {
                id: "t1".into(),
                payload: None,
            },
        )
        .await;
        let order: RemoteOwnerCommand = next_frame(&mut owner).await;
        match order {
            RemoteOwnerCommand::Order { session_id, order } => {
                assert_eq!(session_id, "s1");
                assert!(matches!(
                    order,
                    ClientMessage::ApproveToolExecution { id, .. } if id == "t1"
                ));
            }
            other => panic!("{other:?}"),
        }

        send(
            &mut second,
            &ClientMessage::ApproveToolExecution {
                id: "t1".into(),
                payload: None,
            },
        )
        .await;
        match next_frame::<ServerMessage>(&mut second).await {
            ServerMessage::RemoteOrderRejected { id, reason, .. } => {
                assert_eq!(id, "t1");
                assert_eq!(reason, ALREADY_RESOLVED_REASON);
            }
            other => panic!("{other:?}"),
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), owner.next())
                .await
                .is_err(),
            "the losing answer never reaches the owner"
        );

        // The owner goes away: live mode keeps nothing, so the session leaves
        // the list and a new browser is refused.
        owner.close(None).await.expect("close");
        drop(owner);
        until(|| !state.remote.knows("s1")).await;
        assert!(state.remote.list().is_empty());

        let refused = tokio_tungstenite::connect_async(format!(
            "ws://{addr}/ws/remote/watch/s1?token={token}"
        ))
        .await;
        match refused {
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                assert_eq!(response.status().as_u16(), 404)
            }
            Err(other) => panic!("expected a 404, got {other:?}"),
            Ok(_) => panic!("the session is gone: the connection must be refused"),
        }
    }

    /// Without the credential the sockets are closed before anything happens.
    #[tokio::test]
    async fn the_remote_sockets_ask_for_the_token() {
        let (addr, _state, _token, _dir) = live_server().await;
        for path in [
            REMOTE_OWNER_PATH.to_string(),
            "/ws/remote/watch/s1".to_string(),
        ] {
            let refused = tokio_tungstenite::connect_async(format!("ws://{addr}{path}")).await;
            match refused {
                Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                    assert_eq!(response.status().as_u16(), 401, "{path}")
                }
                Err(other) => panic!("expected a 401 for {path}, got {other:?}"),
                Ok(_) => panic!("{path} must not accept an anonymous connection"),
            }
        }
    }

    /// The listing the web reads says where the session runs, on which
    /// computer, and what it is doing — live, not from a file.
    #[tokio::test]
    async fn the_session_list_carries_the_offered_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = crate::project_root_tests::test_state_with_worktrees_dir(dir.path());
        let (tx, _rx) = mpsc::unbounded_channel();
        state.remote.announce(info(RemoteSessionState::Working), tx);
        let state = Arc::new(state);

        let response = crate::sessions::list_sessions_handler(axum::extract::State(Arc::clone(
            &state,
        )))
        .await;
        let body = axum::body::to_bytes(response.into_response().into_body(), usize::MAX)
            .await
            .expect("a body");
        let listing: serde_json::Value = serde_json::from_slice(&body).expect("json");
        let rows = listing["sessions"].as_array().expect("an array");
        let remote_row = rows
            .iter()
            .find(|row| row["origin"] == REMOTE_ORIGIN)
            .expect("the offered session is in the list");
        assert_eq!(remote_row["id"], "s1");
        assert_eq!(remote_row["machine"], "workstation");
        assert_eq!(remote_row["connected"], true);
        assert_eq!(remote_row["state"], "working");

        state.remote.unregister("s1");
        let response = crate::sessions::list_sessions_handler(axum::extract::State(Arc::clone(
            &state,
        )))
        .await;
        let body = axum::body::to_bytes(response.into_response().into_body(), usize::MAX)
            .await
            .expect("a body");
        let listing: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert!(
            listing["sessions"]
                .as_array()
                .expect("an array")
                .iter()
                .all(|row| row["origin"] != REMOTE_ORIGIN),
            "gone from the list once its owner disconnects"
        );
    }
}
