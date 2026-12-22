//! Sessions whose owner is somewhere else: the remote-control relay.
//!
//! A TUI owns the session and does all the work on the user's own computer.
//! This module is the server's side of that link, and it only relays: it
//! executes nothing and calls no model for these sessions (`AGENTS.md`). Two
//! WebSockets meet here:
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

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, RawQuery, State};
use axum::response::IntoResponse;
use axum::http::StatusCode;
use axum::Json;
use blazer_common::protocol::{ChatMessage, ClientMessage, ServerMessage, Session};
use blazer_common::remote_session::{
    RemoteOwnerCommand, RemoteOwnerMessage, RemotePeerMessage, RemoteSessionInfo,
    RemoteSessionState, ALREADY_RESOLVED_REASON, STALE_OWNER_REASON,
};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::mpsc;
use tracing::{debug, warn};

/// The origin marker the session list and the web use for these sessions.
pub use blazer_common::remote_session::REMOTE_ORIGIN;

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
    /// Ownership moved (`/take`) and no offer has claimed the new number yet.
    /// Until one does, the registry does not know which installation owns the
    /// session, so an offer only counts if it carries the number that moved.
    owner_unknown: AtomicBool,
    /// A take waiting for the owner to answer that it has let go.
    pending_take: Mutex<Option<tokio::sync::oneshot::Sender<u64>>>,
    /// When the last copy came up, RFC 3339. The disk copy carries its own, but
    /// a live session's uploads never touch the disk, and its picker row says
    /// when the owner last saved it.
    last_copy_at: RwLock<Option<String>>,
    connected: AtomicBool,
    created_at: chrono::DateTime<chrono::Utc>,
    updated_at: RwLock<chrono::DateTime<chrono::Utc>>,
}

/// What became of an announcement.
#[derive(Debug, PartialEq, Eq)]
pub enum AnnounceOutcome {
    /// The offer stands: this connection is the session's owner, under this
    /// number.
    Accepted { epoch: u64 },
    /// Ownership moved since this process last held the session. The offer is
    /// not registered: the session is read-only for this connection, and what
    /// it never uploaded is offered as a session of its own.
    NotOwner { epoch: u64, machine: String },
}

/// What became of a `/take`: the request to move a session to another computer.
#[derive(Debug, PartialEq, Eq)]
pub enum TakeOutcome {
    /// Ownership moved. Whoever asked writes copies under this number now.
    Taken { epoch: u64 },
    /// The owner is away. The person has to be told which computer had it and
    /// say yes before anything moves.
    NeedsConfirmation { machine: String },
    /// Neither the registry nor a copy knows this session.
    Unknown,
    /// The owner is connected but did not answer in time. A live process may
    /// still be writing, so nothing moves.
    NoAnswer,
    /// Somebody else is already waiting for this owner to let go.
    InProgress,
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

/// What became of a peer message from another machine.
#[derive(Debug, PartialEq, Eq)]
pub enum PeerOutcome {
    /// Handed to the destination's owner link. Whether it enters is that
    /// owner's `peers.remote` policy, applied there: the server never decides.
    Handed { machine: String },
    /// The session is known but its owner is not connected.
    NoOwner,
    /// No session on offer with that id.
    Unknown,
}

/// Every remote session this server knows about, and who is watching it.
#[derive(Clone, Default)]
pub struct RemoteSessions {
    inner: Arc<RwLock<HashMap<String, Arc<RemoteSession>>>>,
    next_watcher: Arc<AtomicU64>,
    /// The browser notices to hand a state change to. `None` in tests and in a
    /// server built without a way to reach anybody.
    notifier: Option<crate::push::PushNotifier>,
    /// Answers waiting for the sessions that sent the messages they answer.
    /// A session that writes never had to be on offer, so its answer cannot
    /// need it either: it is held here until that session asks, on the same
    /// link it already uses (`GET /api/peers/inbox`).
    peer_inbox: Arc<Mutex<HashMap<String, VecDeque<RemotePeerMessage>>>>,
}

/// How many answers are kept for one session before the oldest go. Held is
/// never silent and never unbounded: an answer nobody came back for is the
/// sender's session gone, and the cap keeps that from growing forever.
const PEER_INBOX_PER_SESSION: usize = 64;

/// How many sessions one look at the inbox may name: the window that asks has
/// a handful open, and a request that names thousands is not one.
const PEER_INBOX_MAX_QUERY: usize = 64;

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
    ///
    /// An offer is also how an owner that was away for the moment ownership
    /// moved finds out: it comes back with the number it remembers, and a
    /// number the registry has moved past is refused instead of being given
    /// the session back (`AnnounceOutcome::NotOwner`).
    pub fn announce(
        &self,
        info: RemoteSessionInfo,
        owner: mpsc::UnboundedSender<RemoteOwnerCommand>,
    ) -> AnnounceOutcome {
        let now = chrono::Utc::now();
        let mut inner = self.inner.write().expect("remote registry poisoned");
        match inner.get(&info.session_id) {
            Some(existing) => {
                let epoch = existing.owner_epoch.load(Ordering::SeqCst);
                let mut current = existing.info.write().expect("remote info poisoned");
                let unclaimed = existing.owner_unknown.load(Ordering::SeqCst);
                let same_install = !current.install_id.is_empty()
                    && current.install_id == info.install_id;
                // A number proves ownership. Without one, only the installation
                // that already has the session may come back — and never while
                // the session is waiting for its new owner to claim it.
                let accepted = if unclaimed {
                    info.owner_epoch == epoch
                } else if info.owner_epoch == epoch {
                    true
                } else {
                    info.owner_epoch == 0 && same_install
                };
                if !accepted {
                    return AnnounceOutcome::NotOwner {
                        epoch,
                        machine: current.machine.clone(),
                    };
                }
                *current = info;
                drop(current);
                *existing.owner.write().expect("remote owner poisoned") = Some(owner);
                existing.owner_unknown.store(false, Ordering::SeqCst);
                existing.connected.store(true, Ordering::SeqCst);
                *existing.updated_at.write().expect("remote clock poisoned") = now;
                AnnounceOutcome::Accepted { epoch }
            }
            None => {
                // A session nobody knows: the first offer gives out number 1,
                // and an owner that still remembers a higher one keeps it —
                // the registry may have restarted under it.
                let epoch = info.owner_epoch.max(1);
                inner.insert(
                    info.session_id.clone(),
                    Arc::new(RemoteSession {
                        info: RwLock::new(info),
                        owner: RwLock::new(Some(owner)),
                        watchers: Mutex::new(HashMap::new()),
                        answered: Mutex::new(HashSet::new()),
                        owner_epoch: AtomicU64::new(epoch),
                        kept: AtomicBool::new(false),
                        owner_unknown: AtomicBool::new(false),
                        pending_take: Mutex::new(None),
                        last_copy_at: RwLock::new(None),
                        connected: AtomicBool::new(true),
                        created_at: now,
                        updated_at: RwLock::new(now),
                    }),
                );
                AnnounceOutcome::Accepted { epoch }
            }
        }
    }

    /// A session known only from the copy it left on disk (`/take` after a
    /// server restart, or from a computer that is away): it enters the registry
    /// as an owned-by-nobody session, under the number its copy carries.
    pub fn adopt_copy(&self, info: RemoteSessionInfo, epoch: u64) {
        let now = chrono::Utc::now();
        let mut inner = self.inner.write().expect("remote registry poisoned");
        inner.entry(info.session_id.clone()).or_insert_with(|| {
            Arc::new(RemoteSession {
                info: RwLock::new(info),
                owner: RwLock::new(None),
                watchers: Mutex::new(HashMap::new()),
                answered: Mutex::new(HashSet::new()),
                owner_epoch: AtomicU64::new(epoch.max(1)),
                kept: AtomicBool::new(true),
                owner_unknown: AtomicBool::new(false),
                pending_take: Mutex::new(None),
                last_copy_at: RwLock::new(None),
                connected: AtomicBool::new(false),
                created_at: now,
                updated_at: RwLock::new(now),
            })
        });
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

    /// Move this session to whoever asked for it.
    ///
    /// With the owner here, it is asked to let go first, and the number only
    /// moves when the owner answers that it has stopped and uploaded what it
    /// had: a copy that arrives after the number moved would be refused, and
    /// the work it carried would be lost. With the owner away there is nobody
    /// to ask, so the person has to say yes — `confirm` is that yes, and
    /// without it nothing changes.
    pub async fn take(
        &self,
        session_id: &str,
        confirm: bool,
        timeout: std::time::Duration,
    ) -> TakeOutcome {
        let Some(session) = self.session(session_id) else {
            return TakeOutcome::Unknown;
        };
        let machine = session.info.read().expect("remote info poisoned").machine.clone();

        if session.connected.load(Ordering::SeqCst) {
            let (tx, rx) = tokio::sync::oneshot::channel();
            {
                let mut pending = session.pending_take.lock().expect("pending take poisoned");
                if pending.is_some() {
                    return TakeOutcome::InProgress;
                }
                *pending = Some(tx);
            }
            let sent = self.send_to_owner(
                &session,
                RemoteOwnerCommand::Release {
                    session_id: session_id.to_string(),
                },
            );
            if !sent {
                *session.pending_take.lock().expect("pending take poisoned") = None;
            } else {
                return match tokio::time::timeout(timeout, rx).await {
                    Ok(Ok(epoch)) => TakeOutcome::Taken { epoch },
                    Ok(Err(_)) => TakeOutcome::NoAnswer,
                    Err(_) => {
                        *session.pending_take.lock().expect("pending take poisoned") = None;
                        TakeOutcome::NoAnswer
                    }
                };
            }
        }

        if !confirm {
            return TakeOutcome::NeedsConfirmation { machine };
        }
        match self.take_ownership(session_id) {
            Some(epoch) => {
                session.owner_unknown.store(true, Ordering::SeqCst);
                TakeOutcome::Taken { epoch }
            }
            None => TakeOutcome::Unknown,
        }
    }

    /// The owner answered: it stopped, uploaded what it had and is not writing
    /// this session any more. The number moves and whoever was waiting for the
    /// session gets it.
    pub fn release_done(&self, session_id: &str) -> Option<u64> {
        let session = self.session(session_id)?;
        let epoch = session.owner_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        session.owner_unknown.store(true, Ordering::SeqCst);
        *session.owner.write().expect("remote owner poisoned") = None;
        session.connected.store(false, Ordering::SeqCst);
        *session.updated_at.write().expect("remote clock poisoned") = chrono::Utc::now();
        if let Some(waiter) = session
            .pending_take
            .lock()
            .expect("pending take poisoned")
            .take()
        {
            let _ = waiter.send(epoch);
        }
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
            *session.last_copy_at.write().expect("copy clock poisoned") =
                Some(chrono::Utc::now().to_rfc3339());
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
        // A take waiting on this owner will never be answered now: drop it so
        // the person is not left waiting for the timeout.
        let _ = session
            .pending_take
            .lock()
            .expect("pending take poisoned")
            .take();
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
        // When the state it is leaving started: the difference is how long the
        // owner spent working, which is what «tarea larga» means for a session
        // that runs on another machine.
        let worked = (chrono::Utc::now() - *session.updated_at.read().expect("remote clock poisoned"))
            .to_std()
            .unwrap_or_default();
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
        // state is not, and neither is a turn that took less than the threshold
        // the person set: a remote session enters the notices by «long tasks»
        // and by «permissions and questions», and a short one says nothing
        // (decision 6.4). How long it was working is the time since its last
        // state change, which is when it started.
        if previous != state {
            if let (Some(notifier), Some(reason)) = (&self.notifier, push_reason(previous, state)) {
                let info = session.info.read().expect("remote info poisoned").clone();
                let mut event = crate::push::PushEvent::remote(
                    session_id,
                    &info.title,
                    &info.machine,
                    reason,
                );
                let notifier = notifier.clone();
                tokio::spawn(async move {
                    if matches!(event.reason, crate::push::PushReason::Done)
                        && notifier.counts_as_long(worked).await
                    {
                        event = event.long();
                    }
                    // A permission or a question waits 15 s with nobody in
                    // front of it before it is worth a notice (lote 211).
                    if matches!(
                        event.reason,
                        crate::push::PushReason::Permission { .. } | crate::push::PushReason::Answer
                    ) {
                        notifier.notify_after(event, crate::push::ASK_GRACE);
                    } else {
                        notifier.notify_in_background(event);
                    }
                });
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
        // A stop names its session in the route, not in the body (the web's
        // remote stop is a bare `stop_generation`); the owner refuses a stop
        // without one, so stamp the session this order is routed to.
        let order = match order {
            ClientMessage::StopGeneration { session_id: None } => ClientMessage::StopGeneration {
                session_id: Some(session_id.to_string()),
            },
            other => other,
        };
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

    /// A message from a session on another machine, on its way to the
    /// destination's owner over the same link orders use.
    ///
    /// The server does not judge it: it has no `peers.remote` of its own. The
    /// owner applies its setting when the frame arrives, so a message the
    /// server handed over may still be held or refused there, and the words
    /// the caller gets say only what the server did.
    pub fn deliver_peer(&self, session_id: &str, message: RemotePeerMessage) -> PeerOutcome {
        let Some(session) = self.session(session_id) else {
            return PeerOutcome::Unknown;
        };
        if !session.connected.load(Ordering::SeqCst) {
            return PeerOutcome::NoOwner;
        }
        let machine = session.info.read().expect("remote info poisoned").machine.clone();
        let command = RemoteOwnerCommand::Peer {
            session_id: session_id.to_string(),
            message,
        };
        if self.send_to_owner(&session, command) {
            PeerOutcome::Handed { machine }
        } else {
            PeerOutcome::NoOwner
        }
    }

    /// Hold an answer for a session that is not on offer here.
    ///
    /// A message to another machine never required being offered, so the answer
    /// cannot either: the sender is a session of this installation that keeps
    /// its link to the server and asks what waits for it. Nothing is judged
    /// here — the session applies its own `peers.remote` when it takes it.
    pub fn hold_peer_reply(&self, session_id: &str, message: RemotePeerMessage) {
        let mut inbox = self.peer_inbox.lock().expect("peer inbox poisoned");
        let queue = inbox.entry(session_id.to_string()).or_default();
        queue.push_back(message);
        while queue.len() > PEER_INBOX_PER_SESSION {
            queue.pop_front();
        }
    }

    /// What waits for these sessions, oldest first, taken: a message handed
    /// over once is not handed over again. The order per session is the order
    /// the answers arrived in, which is the order the messages were written.
    pub fn take_peer_replies(&self, sessions: &[String]) -> Vec<(String, RemotePeerMessage)> {
        let mut inbox = self.peer_inbox.lock().expect("peer inbox poisoned");
        let mut out = Vec::new();
        for id in sessions {
            let Some(queue) = inbox.remove(id) else {
                continue;
            };
            for message in queue {
                out.push((id.clone(), message));
            }
        }
        out
    }

    /// How many answers wait for one session. For the tests and for a server
    /// that has to say whether anybody is waiting at all.
    pub fn peer_replies_waiting(&self, session_id: &str) -> usize {
        self.peer_inbox
            .lock()
            .expect("peer inbox poisoned")
            .get(session_id)
            .map(VecDeque::len)
            .unwrap_or(0)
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
                let uploaded_at = session
                    .last_copy_at
                    .read()
                    .expect("copy clock poisoned")
                    .clone();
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
                    // Which installation on that computer owns it, and whether
                    // there is a copy to bring: the two things another
                    // computer's picker needs to list a session it could take.
                    "install_id": info.install_id,
                    "has_copy": session.kept.load(Ordering::SeqCst),
                    "uploaded_at": uploaded_at,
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
        | ClientMessage::RejectToolExecution { id, .. }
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
        // Which model the person's computer is on: the header of the pane says
        // it small, and this is the only place the browser learns it.
        model: info.model.clone(),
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
                        let session_id = session.session_id.clone();
                        let outcome = state.remote.announce(session, commands_tx.clone());
                        let told = match outcome {
                            AnnounceOutcome::Accepted { epoch } => {
                                announced.insert(session_id.clone());
                                RemoteOwnerCommand::Epoch {
                                    session_id,
                                    epoch,
                                }
                            }
                            // It lost the session while it was away: it is not
                            // the owner, so nothing of it is registered here and
                            // a disconnect will not take the session away.
                            AnnounceOutcome::NotOwner { epoch, machine } => {
                                announced.remove(&session_id);
                                RemoteOwnerCommand::NotOwner {
                                    session_id,
                                    epoch,
                                    machine,
                                }
                            }
                        };
                        if let Ok(told) = serde_json::to_string(&told) {
                            let _ = frames_tx.send(WsMessage::Text(told.into()));
                        }
                    }
                    RemoteOwnerMessage::Released { session_id } => {
                        if state.remote.release_done(&session_id).is_some() {
                            announced.remove(&session_id);
                            debug!(session = %session_id, "remote owner let go of the session");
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
                                owner_epoch: 0,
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
                            // Filled in where the copy is stored: every
                            // computer that has synced it keeps owning it.
                            owners: Vec::new(),
                            title: info.title.clone(),
                            workspace: info.workspace.clone(),
                            permission_mode: info.permission_mode.clone(),
                            // The copy keeps the number it was written under, so
                            // a take after a server restart moves past it.
                            owner_epoch,
                            uploaded_at: chrono::Utc::now().to_rfc3339(),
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
            // A copy does not keep the model it was written with: there is
            // nobody on that computer to ask, and the header simply says less.
            model: None,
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
            code: None,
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
                            code: None,
                        });
                    }
                }
            }
        }
    }

    state.remote.remove_watcher(&session_id, watcher_id);
}

// =============================================================================
// Taking the session from another computer
// =============================================================================

/// How long `/take` waits for a connected owner to stop, upload and say it has
/// let go. Long enough for a turn to be cut and a folder packaged; short enough
/// that a hung owner does not hold the person on the new computer hostage.
pub const RELEASE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

#[derive(Deserialize, Default)]
pub struct TakeRequest {
    /// The person's yes. Only needed when the owner is away: a connected owner
    /// is asked to let go, and that is the whole question.
    #[serde(default)]
    pub confirm: bool,
}

/// `POST /api/remote/take/{session_id}` — move a session to the computer that
/// asked for it.
///
/// Three answers matter to the client, and they are JSON rather than only a
/// status code because the words differ: taken (with the number to write
/// under), it belongs to a connected owner and it is letting go (nothing yet
/// changed), or the owner is away and this asks the person first.
pub async fn take_session_handler(
    State(state): State<Arc<crate::AppState>>,
    Path(session_id): Path<String>,
    Json(request): Json<TakeRequest>,
) -> impl IntoResponse {
    if !blazer_core::is_safe_session_id(&session_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid session id" })),
        )
            .into_response();
    }
    let dir = crate::sessions_dir(&state.config);
    // A session nobody has on offer — the server restarted under it, or its
    // computer is away — is adopted from the copy it left here, under the
    // number that copy carries. That is what makes a take possible at all
    // after a restart, and what keeps the number going up instead of back to 1.
    if state.remote.info(&session_id).is_none() {
        if let Some((info, _)) = crate::sessions::remote_copy_offer(&dir, &session_id) {
            let epoch = info.owner_epoch;
            state.remote.adopt_copy(info, epoch);
        }
    }

    let outcome = state
        .remote
        .take(&session_id, request.confirm, RELEASE_TIMEOUT)
        .await;
    // The copy may have just been re-uploaded by the owner that let go, so the
    // machine and the time are read after the fact.
    let copy = crate::sessions::remote_copy_offer(&dir, &session_id);
    let machine = copy.as_ref().map(|(info, _)| info.machine.clone());
    let uploaded_at = copy.as_ref().and_then(|(_, uploaded_at)| uploaded_at.clone());

    match outcome {
        TakeOutcome::Taken { epoch } => (
            StatusCode::OK,
            Json(serde_json::json!({
                "taken": true,
                "epoch": epoch,
                "machine": machine,
                "uploaded_at": uploaded_at,
            })),
        )
            .into_response(),
        TakeOutcome::NeedsConfirmation { machine: owner_machine } => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "taken": false,
                "needs_confirmation": true,
                "machine": owner_machine,
                "uploaded_at": uploaded_at,
            })),
        )
            .into_response(),
        TakeOutcome::NoAnswer => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(serde_json::json!({
                "taken": false,
                "error": "the session's owner did not let go in time",
            })),
        )
            .into_response(),
        TakeOutcome::InProgress => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "taken": false,
                "error": "another computer is already taking this session",
            })),
        )
            .into_response(),
        TakeOutcome::Unknown => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "no session and no copy with that id",
            })),
        )
            .into_response(),
    }
}

// =============================================================================
// A message for a session on another machine
// =============================================================================

/// What a sender posts to hand a peer message to another machine's session.
#[derive(Deserialize)]
pub struct SendPeerRequest {
    /// The destination session id, as the remote list shows it.
    pub to: String,
    /// `machine/name`, the sending session's address.
    pub from: String,
    /// The sending session's id on its own machine.
    pub from_id: String,
    pub text: String,
    #[serde(default)]
    pub reply_to: Option<String>,
    #[serde(default)]
    pub wake: bool,
    /// The sender's id for the message. Absent: one is made here, so a caller
    /// that does not keep ids still gets one it can name in a reply.
    #[serde(default)]
    pub id: Option<String>,
}

/// `POST /api/peers/send` — a session on one machine leaves a message for a
/// session another machine has on offer.
///
/// The answer is about the relay, not about the message: `handed` means it
/// reached the destination's owner link. Whether it enters (or waits for the
/// person, or is refused) is that machine's `peers.remote`, applied there.
/// Words here are the server's, so the caller does not report a decision it
/// cannot see.
pub async fn send_peer_handler(
    State(state): State<Arc<crate::AppState>>,
    Json(request): Json<SendPeerRequest>,
) -> impl IntoResponse {
    let to = request.to.trim();
    let from = request.from.trim();
    let text = request.text.trim();
    if !blazer_core::is_safe_session_id(to) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid destination session id" })),
        )
            .into_response();
    }
    if from.is_empty() || request.from_id.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "a peer message has to say who wrote it" })),
        )
            .into_response();
    }
    if text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "an empty message is not a message" })),
        )
            .into_response();
    }
    let message = RemotePeerMessage {
        id: request
            .id
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        from_id: request.from_id.trim().to_string(),
        from: from.to_string(),
        text: text.to_string(),
        reply_to: request
            .reply_to
            .map(|reply| reply.trim().to_string())
            .filter(|reply| !reply.is_empty()),
        wake: request.wake,
        ts: chrono::Utc::now().to_rfc3339(),
    };
    // An answer to a message this server relayed earlier is never lost because
    // the session that wrote it is not on offer, or its link is down for the
    // moment: it waits for that session in its inbox, which the session takes
    // on the link it already keeps (`GET /api/peers/inbox`). A first message to
    // an id nobody offers is still unknown — the inbox is for answers, not a
    // hole anything can be posted into.
    let answer = message.reply_to.is_some().then(|| message.clone());
    let outcome = state.remote.deliver_peer(to, message);
    if !matches!(outcome, PeerOutcome::Handed { .. }) {
        if let Some(answer) = answer {
            state.remote.hold_peer_reply(to, answer);
            return (
                StatusCode::OK,
                Json(serde_json::json!({
                    "handed": true,
                    "route": "inbox",
                    "session_id": to,
                    "decided_by": "the destination's peers.remote",
                })),
            )
                .into_response();
        }
    }
    match outcome {
        PeerOutcome::Handed { machine } => (
            StatusCode::OK,
            Json(serde_json::json!({
                "handed": true,
                "session_id": to,
                "machine": machine,
                "decided_by": "the destination's peers.remote",
            })),
        )
            .into_response(),
        PeerOutcome::NoOwner => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "handed": false,
                "error": "that session is on offer but its owner is not connected",
            })),
        )
            .into_response(),
        PeerOutcome::Unknown => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "handed": false,
                "error": "no session on offer with that id",
            })),
        )
            .into_response(),
    }
}

/// The session ids a look at the inbox names: `session=a&session=b`, each value
/// read the way a URL writes it. Anything that is not an id this server would
/// answer for is dropped — the query is a list of names, not a path — and the
/// same id twice is one look.
pub fn peer_inbox_ids(raw: &str) -> Vec<String> {
    let mut wanted: Vec<String> = Vec::new();
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key != "session" {
            continue;
        }
        let Ok(value) = urlencoding::decode(value) else {
            continue;
        };
        let id = value.trim().to_string();
        if id.is_empty() || !blazer_core::is_safe_session_id(&id) {
            continue;
        }
        if wanted.len() >= PEER_INBOX_MAX_QUERY {
            break;
        }
        if !wanted.contains(&id) {
            wanted.push(id);
        }
    }
    wanted
}

/// `GET /api/peers/inbox` — the answers waiting for sessions that are not on
/// offer here.
///
/// Taking them is what empties the mailbox: an answer read twice is a message
/// answered twice. What comes back is a peer message like the one the relay
/// carries, so the session applies its own `peers.remote` to it exactly as it
/// does to one that arrived down the owner link.
pub async fn peer_inbox_handler(
    State(state): State<Arc<crate::AppState>>,
    RawQuery(query): RawQuery,
) -> impl IntoResponse {
    let wanted = peer_inbox_ids(query.as_deref().unwrap_or_default());
    let messages: Vec<serde_json::Value> = state
        .remote
        .take_peer_replies(&wanted)
        .into_iter()
        .map(|(session_id, message)| {
            serde_json::json!({
                "session_id": session_id,
                "message": message,
            })
        })
        .collect();
    (
        StatusCode::OK,
        Json(serde_json::json!({ "messages": messages })),
    )
        .into_response()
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
            owner_epoch: 0,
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
            selected: vec![],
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
            registry.order(
                "s1",
                ClientMessage::StopGeneration {
                    session_id: Some("s1".into()),
                },
            ),
            OrderOutcome::NoOwner
        );
    }

    /// The web's remote «stop» names the session in the URL, not in the order
    /// (`remote.svelte.ts` sends a bare `stop_generation`). The owner refuses a
    /// stop with no session, so the registry stamps the one it routes to:
    /// otherwise stopping a TUI turn from the browser silently did nothing.
    #[test]
    fn a_remote_stop_without_a_session_reaches_the_owner_with_the_routed_one() {
        let (registry, mut owner) = registry_with_owner();
        assert_eq!(
            registry.order("s1", ClientMessage::StopGeneration { session_id: None }),
            OrderOutcome::Delivered
        );
        match owner.try_recv() {
            Ok(RemoteOwnerCommand::Order { order, .. }) => assert!(
                matches!(
                    order,
                    ClientMessage::StopGeneration { session_id: Some(ref id) } if id == "s1"
                ),
                "{order:?}"
            ),
            other => panic!("expected the stop order, got {other:?}"),
        }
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
            registry.order(
                "s1",
                ClientMessage::StopGeneration {
                    session_id: Some("s1".into()),
                },
            ),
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
        // The model is the owner's business: the browser is told it in this
        // frame or not at all, and the header has nothing else to say it with.
        assert_eq!(frame.model.as_deref(), Some("deepseek"));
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

    // ── A message from another machine (peers, fase 3) ──────────────────────

    fn remote_peer() -> RemotePeerMessage {
        RemotePeerMessage {
            id: "m-1".into(),
            from_id: "b".into(),
            from: "casa/fix-build".into(),
            text: "traigo un parche".into(),
            reply_to: None,
            wake: false,
            ts: "2026-12-06T00:00:00Z".into(),
        }
    }

    /// The message reaches the destination's own link, in the frame its owner
    /// already reads. The server does not decide anything: the owner's
    /// `peers.remote` will.
    #[test]
    fn a_peer_message_is_handed_to_the_destinations_owner_link() {
        let (registry, mut owner) = registry_with_owner();

        let outcome = registry.deliver_peer("s1", remote_peer());

        assert_eq!(
            outcome,
            PeerOutcome::Handed {
                machine: "workstation".into()
            }
        );
        match owner.try_recv().expect("the owner got it") {
            RemoteOwnerCommand::Peer {
                session_id,
                message,
            } => {
                assert_eq!(session_id, "s1");
                assert_eq!(message.from, "casa/fix-build");
                assert_eq!(message.text, "traigo un parche");
            }
            other => panic!("{other:?}"),
        }
    }

    /// A session nobody has on offer, and one whose owner is away: neither is
    /// a delivery, and the answer says which.
    #[test]
    fn a_peer_message_to_a_session_nobody_offers_is_not_a_delivery() {
        let (registry, _owner) = registry_with_owner();
        assert_eq!(
            registry.deliver_peer("nadie", remote_peer()),
            PeerOutcome::Unknown
        );

        // With a copy the session stays known after its owner leaves.
        registry.copy_stored("s1");
        registry.owner_gone("s1");
        assert_eq!(
            registry.deliver_peer("s1", remote_peer()),
            PeerOutcome::NoOwner
        );
    }

    // ── Taking the session from another computer (D7) ───────────────────────

    /// The owner is here: it is asked to let go, and the number moves only when
    /// it answers that it has uploaded what it had. Both halves happen on the
    /// same socket, in that order, so the copy it sends lands under the number
    /// that was still its own.
    #[tokio::test]
    async fn a_present_owner_is_asked_to_release_and_the_number_moves_after_it_does() {
        let (registry, mut owner) = registry_with_owner();
        registry.copy_stored("s1");

        let taking = {
            let registry = registry.clone();
            tokio::spawn(async move {
                registry
                    .take("s1", true, std::time::Duration::from_secs(5))
                    .await
            })
        };
        match owner.recv().await.expect("the order") {
            RemoteOwnerCommand::Release { session_id } => assert_eq!(session_id, "s1"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            registry.owner_epoch("s1"),
            Some(1),
            "nothing moves until the owner says it has uploaded"
        );

        assert_eq!(registry.release_done("s1"), Some(2));
        assert_eq!(
            taking.await.expect("the take finished"),
            TakeOutcome::Taken { epoch: 2 }
        );
        assert!(
            !registry.copy_epoch_is_current("s1", 1),
            "the copy the old owner uploads afterwards is refused"
        );
    }

    /// An offer that lost is refused, with the number and the computer that
    /// hold the session now — never silently re-registered as its owner.
    #[test]
    fn an_offer_that_lost_is_told_who_has_the_session() {
        let (registry, _owner) = registry_with_owner();
        registry.copy_stored("s1");
        registry.owner_gone("s1");
        assert_eq!(registry.take_ownership("s1"), Some(2));

        // The taker announces the number it was given.
        let mut taker = info(RemoteSessionState::Idle);
        taker.machine = "portatil".into();
        taker.install_id = "inst-portatil".into();
        taker.owner_epoch = 2;
        let (taker_tx, mut taker_rx) = mpsc::unbounded_channel();
        assert_eq!(
            registry.announce(taker, taker_tx),
            AnnounceOutcome::Accepted { epoch: 2 }
        );

        // The owner that was away comes back believing it still has number 1.
        let mut old = info(RemoteSessionState::Idle);
        old.owner_epoch = 1;
        let (old_tx, mut old_rx) = mpsc::unbounded_channel();
        assert_eq!(
            registry.announce(old, old_tx),
            AnnounceOutcome::NotOwner {
                epoch: 2,
                machine: "portatil".into(),
            }
        );
        // Its connection did not become the session's owner: orders still go
        // to the computer that took it.
        assert_eq!(
            registry.order(
                "s1",
                ClientMessage::StopGeneration {
                    session_id: Some("s1".into()),
                },
            ),
            OrderOutcome::Delivered
        );
        assert!(taker_rx.try_recv().is_ok(), "the taker keeps the session");
        assert!(
            old_rx.try_recv().is_err(),
            "nothing reaches the offer that lost"
        );
        assert_eq!(registry.list()[0]["machine"], "portatil");
    }

    /// An owner that is away cannot be asked to let go: the person is told when
    /// it last uploaded, and without a yes nothing moves.
    #[tokio::test]
    async fn an_owner_that_is_away_only_lets_go_with_a_yes() {
        let (registry, _owner) = registry_with_owner();
        registry.copy_stored("s1");
        registry.owner_gone("s1");

        assert_eq!(
            registry
                .take("s1", false, std::time::Duration::from_secs(5))
                .await,
            TakeOutcome::NeedsConfirmation {
                machine: "workstation".into(),
            }
        );
        assert_eq!(
            registry.owner_epoch("s1"),
            Some(1),
            "asking is not taking: the number and the copy stay as they were"
        );
        assert!(registry.copy_epoch_is_current("s1", 1));

        assert_eq!(
            registry
                .take("s1", true, std::time::Duration::from_secs(5))
                .await,
            TakeOutcome::Taken { epoch: 2 }
        );
        assert!(!registry.copy_epoch_is_current("s1", 1));
    }

    /// A session nobody knows and no copy of: there is nothing to take.
    #[tokio::test]
    async fn taking_a_session_that_is_not_there_answers_so() {
        let registry = RemoteSessions::new();
        assert_eq!(
            registry
                .take("nadie", true, std::time::Duration::from_secs(5))
                .await,
            TakeOutcome::Unknown
        );
    }

    /// The owner is connected but never answers (a hung process, a network
    /// that swallows the frame): the take gives up instead of moving ownership
    /// behind the back of an owner that may still be writing.
    #[tokio::test]
    async fn an_owner_that_does_not_answer_does_not_lose_the_session() {
        let (registry, _owner) = registry_with_owner();
        registry.copy_stored("s1");

        assert_eq!(
            registry
                .take("s1", true, std::time::Duration::from_millis(50))
                .await,
            TakeOutcome::NoAnswer
        );
        assert_eq!(registry.owner_epoch("s1"), Some(1));
        assert!(registry.copy_epoch_is_current("s1", 1));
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
        let response = crate::sessions::list_sessions_handler(
            axum::extract::State(Arc::clone(&state)),
            axum::extract::Query(crate::sessions::ListQuery::default()),
        )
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
        // Which installation wrote it, that there is a copy at all, and when
        // it last came up: what another computer's picker needs to list it.
        assert_eq!(rows[0]["install_id"], "inst-workstation");
        assert_eq!(rows[0]["has_copy"], true);
        assert!(
            rows[0]["uploaded_at"]
                .as_str()
                .is_some_and(|when| when.starts_with("20")),
            "the upload time: {:?}",
            rows[0]["uploaded_at"]
        );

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
            .route(
                "/api/remote/take/{session_id}",
                axum::routing::post(take_session_handler),
            )
            .route(
                "/api/peers/send",
                axum::routing::post(send_peer_handler),
            )
            .route(
                "/api/peers/inbox",
                axum::routing::get(peer_inbox_handler),
            )
            .route(
                "/api/sessions",
                axum::routing::get(crate::sessions::list_sessions_handler),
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

        let response = crate::sessions::list_sessions_handler(
            axum::extract::State(Arc::clone(&state)),
            axum::extract::Query(crate::sessions::ListQuery::default()),
        )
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
        let response = crate::sessions::list_sessions_handler(
            axum::extract::State(Arc::clone(&state)),
            axum::extract::Query(crate::sessions::ListQuery::default()),
        )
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

    /// `/take` with the owner here, over the real socket and the real endpoint:
    /// the server asks it to let go, the owner uploads what it had and says so,
    /// and only then does the number move. From that moment its uploads are
    /// refused, and so is the offer it makes when it comes back believing it
    /// still owns the session.
    #[tokio::test]
    async fn taking_a_session_from_a_connected_owner_moves_it_and_then_refuses_it() {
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
        let epoch = match next_frame::<RemoteOwnerCommand>(&mut owner).await {
            RemoteOwnerCommand::Epoch { epoch, .. } => epoch,
            other => panic!("{other:?}"),
        };
        assert_eq!(epoch, 1);

        let copy = |epoch: u64| RemoteOwnerMessage::Copy {
            session_id: "s1".into(),
            owner_epoch: epoch,
            machine: "workstation".into(),
            install_id: "inst-workstation".into(),
            bundle: blazer_common::remote_session::encode_bundle(&copy_bundle("s1")),
            messages: vec![ChatMessage::new_user("hola".into())],
        };
        send(&mut owner, &copy(epoch)).await;
        until(|| state.remote.has_copy("s1")).await;

        // The other computer asks for the session.
        let asking = tokio::spawn({
            let url = format!("http://{addr}/api/remote/take/s1");
            let token = token.clone();
            async move {
                reqwest::Client::new()
                    .post(url)
                    .bearer_auth(token)
                    .json(&serde_json::json!({ "confirm": false }))
                    .send()
                    .await
                    .expect("the take request")
                    .json::<serde_json::Value>()
                    .await
                    .expect("an answer")
            }
        });

        match next_frame::<RemoteOwnerCommand>(&mut owner).await {
            RemoteOwnerCommand::Release { session_id } => assert_eq!(session_id, "s1"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            state.remote.owner_epoch("s1"),
            Some(1),
            "the number does not move until the owner has uploaded and said so"
        );

        // What the owner had, uploaded under the number that was still its own,
        // and then its word that it has let go.
        send(&mut owner, &copy(epoch)).await;
        send(
            &mut owner,
            &RemoteOwnerMessage::Released {
                session_id: "s1".into(),
            },
        )
        .await;

        let answer = asking.await.expect("the take finished");
        assert_eq!(answer["taken"], true);
        assert_eq!(answer["epoch"], 2);
        assert_eq!(answer["machine"], "workstation");

        // A later upload from the old owner is refused, not written.
        send(&mut owner, &copy(epoch)).await;
        match next_frame::<RemoteOwnerCommand>(&mut owner).await {
            RemoteOwnerCommand::CopyRefused { reason, .. } => {
                assert_eq!(reason, STALE_OWNER_REASON)
            }
            other => panic!("{other:?}"),
        }

        // And when it comes back offering the session it thinks it still has,
        // it is told who has it now.
        let mut back = info(RemoteSessionState::Idle);
        back.owner_epoch = epoch;
        send(&mut owner, &RemoteOwnerMessage::Announce { session: back }).await;
        match next_frame::<RemoteOwnerCommand>(&mut owner).await {
            RemoteOwnerCommand::NotOwner { epoch, machine, .. } => {
                assert_eq!(epoch, 2);
                assert_eq!(machine, "workstation");
            }
            other => panic!("{other:?}"),
        }
    }

    /// 11-12-2026 (25.2): the answer to a peer message comes back even when the
    /// session that sent it is not on offer — sending one never required being
    /// offered, so the answer cannot require it either. The server holds it for
    /// that session, and the session picks it up on the link it already has
    /// (`GET /api/peers/inbox`).
    #[tokio::test]
    async fn an_answer_reaches_a_sender_that_is_not_on_offer() {
        let (addr, _state, token, _dir) = live_server().await;
        let client = reqwest::Client::new();

        // The machine that was written to answers, addressing a session nobody
        // offers here: that is the whole case.
        let answer = client
            .post(format!("http://{addr}/api/peers/send"))
            .bearer_auth(&token)
            .json(&serde_json::json!({
                "to": "a-sin-oferta",
                "from": "casa/fix-build",
                "from_id": "b",
                "text": "no, gracias",
                "reply_to": "m-1",
            }))
            .send()
            .await
            .expect("the answer goes out");
        assert_eq!(answer.status(), reqwest::StatusCode::OK);
        let answer: serde_json::Value = answer.json().await.expect("an answer");
        assert_eq!(answer["handed"], true);
        assert_eq!(answer["route"], "inbox");

        // The sender asks for what is waiting for its session.
        let inbox = client
            .get(format!("http://{addr}/api/peers/inbox?session=a-sin-oferta"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("the inbox");
        assert_eq!(inbox.status(), reqwest::StatusCode::OK);
        let inbox: serde_json::Value = inbox.json().await.expect("the messages");
        assert_eq!(inbox["messages"][0]["session_id"], "a-sin-oferta");
        assert_eq!(inbox["messages"][0]["message"]["text"], "no, gracias");
        assert_eq!(inbox["messages"][0]["message"]["reply_to"], "m-1");

        // And it is taken: a second look does not hand it over twice.
        let again = client
            .get(format!("http://{addr}/api/peers/inbox?session=a-sin-oferta"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("the second inbox");
        let again: serde_json::Value = again.json().await.expect("the messages");
        assert!(again["messages"]
            .as_array()
            .expect("a list")
            .is_empty());

        // A first message to an id nobody knows is still told as unknown: the
        // inbox is for answers, not a hole where anything can be posted.
        let unknown = client
            .post(format!("http://{addr}/api/peers/send"))
            .bearer_auth(&token)
            .json(&serde_json::json!({
                "to": "nadie",
                "from": "casa/fix-build",
                "from_id": "b",
                "text": "hola",
            }))
            .send()
            .await
            .expect("the unknown request");
        assert_eq!(unknown.status(), reqwest::StatusCode::NOT_FOUND);

        // And asking for another session's inbox says nothing: a session id
        // this server does not hold for that caller is just empty.
        let other = client
            .get(format!("http://{addr}/api/peers/inbox?session=otra"))
            .bearer_auth(&token)
            .send()
            .await
            .expect("another inbox");
        let other: serde_json::Value = other.json().await.expect("the messages");
        assert!(other["messages"].as_array().expect("a list").is_empty());
    }

    /// `/api/peers/send` over the real router: an authenticated caller hands
    /// a message to a session another machine offers, the owner's socket gets
    /// the frame, and the answer says who decides about it — the destination,
    /// not the server.
    #[tokio::test]
    async fn a_peer_message_crosses_the_endpoint_to_the_owners_socket() {
        let (addr, _state, token, _dir) = live_server().await;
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
        match next_frame::<RemoteOwnerCommand>(&mut owner).await {
            RemoteOwnerCommand::Epoch { .. } => {}
            other => panic!("{other:?}"),
        }

        let client = reqwest::Client::new();
        let answer = client
            .post(format!("http://{addr}/api/peers/send"))
            .bearer_auth(&token)
            .json(&serde_json::json!({
                "to": "s1",
                "from": "casa/fix-build",
                "from_id": "b",
                "text": "traigo un parche",
                "wake": true,
            }))
            .send()
            .await
            .expect("the peer request");
        assert_eq!(answer.status(), reqwest::StatusCode::OK);
        let answer: serde_json::Value = answer.json().await.expect("an answer");
        assert_eq!(answer["handed"], true);
        assert_eq!(answer["machine"], "workstation");
        assert_eq!(answer["decided_by"], "the destination's peers.remote");

        match next_frame::<RemoteOwnerCommand>(&mut owner).await {
            RemoteOwnerCommand::Peer {
                session_id,
                message,
            } => {
                assert_eq!(session_id, "s1");
                assert_eq!(message.from, "casa/fix-build");
                assert_eq!(message.from_id, "b");
                assert_eq!(message.text, "traigo un parche");
                assert!(message.wake);
                assert!(!message.id.is_empty(), "a message without an id gets one");
            }
            other => panic!("{other:?}"),
        }

        // A session nobody offers, an empty message and an id that is not an
        // id are refused with words, never half-delivered.
        let unknown = client
            .post(format!("http://{addr}/api/peers/send"))
            .bearer_auth(&token)
            .json(&serde_json::json!({
                "to": "nadie",
                "from": "casa/fix-build",
                "from_id": "b",
                "text": "hola",
            }))
            .send()
            .await
            .expect("the unknown request");
        assert_eq!(unknown.status(), reqwest::StatusCode::NOT_FOUND);

        let empty = client
            .post(format!("http://{addr}/api/peers/send"))
            .bearer_auth(&token)
            .json(&serde_json::json!({
                "to": "s1",
                "from": "casa/fix-build",
                "from_id": "b",
                "text": "   ",
            }))
            .send()
            .await
            .expect("the empty request");
        assert_eq!(empty.status(), reqwest::StatusCode::BAD_REQUEST);

        let bad_id = client
            .post(format!("http://{addr}/api/peers/send"))
            .bearer_auth(&token)
            .json(&serde_json::json!({
                "to": "../../etc",
                "from": "casa/fix-build",
                "from_id": "b",
                "text": "hola",
            }))
            .send()
            .await
            .expect("the bad id request");
        assert_eq!(bad_id.status(), reqwest::StatusCode::BAD_REQUEST);
    }

    /// One machine's session, as its owner announces it: the title is the name
    /// its `list_sessions` gives it, and the machine is where it really runs.
    fn owner_info(session_id: &str, title: &str, machine: &str, install_id: &str) -> RemoteSessionInfo {
        RemoteSessionInfo {
            session_id: session_id.into(),
            title: title.into(),
            machine: machine.into(),
            workspace: "/home/user/proyectos/blazer".into(),
            model: None,
            permission_mode: "ask".into(),
            install_id: install_id.into(),
            owner_epoch: 0,
            state: RemoteSessionState::Idle,
        }
    }

    /// Connect an owner link and announce what it offers, the way the TUI does
    /// with `/remote live`.
    async fn connect_owner(
        addr: std::net::SocketAddr,
        token: &str,
        session: RemoteSessionInfo,
    ) -> Socket {
        let mut socket = tokio_tungstenite::connect_async(format!(
            "ws://{addr}{REMOTE_OWNER_PATH}?token={token}"
        ))
        .await
        .expect("the owner connects")
        .0;
        send(
            &mut socket,
            &RemoteOwnerMessage::Announce { session },
        )
        .await;
        match next_frame::<RemoteOwnerCommand>(&mut socket).await {
            RemoteOwnerCommand::Epoch { .. } => {}
            other => panic!("{other:?}"),
        }
        socket
    }

    /// Two TUIs simulated on two machines, over the real router: **A** asks the
    /// server what the other machines offer, **B**'s session is in that list
    /// under its own machine name, and a message from A to `oficina/fix-build`
    /// leaves by the server and arrives on B's owner link. What happens next is
    /// B's own `peers.remote`: `ask` holds it for B's person, `allow` hands it
    /// to the turn that is open, and `off` refuses it and tells A why.
    #[tokio::test]
    async fn a_peer_message_crosses_from_one_machine_to_the_other_and_its_person_decides() {
        use blazer_common::peer_relay::Relay;
        use blazer_core::peer_sessions::{
            PeerHome, PeerRegistration, PeerSend, PeerSessions, PeerState, RemoteInbound,
        };

        let (addr, _state, token, _dir) = live_server().await;
        let base = format!("http://{addr}");

        // Machine B (`oficina`): one session on offer, and a turn open, which is
        // what a working session looks like from the registry.
        let b = Arc::new(PeerSessions::default());
        b.set_remote_policy(RemoteInbound::Ask);
        b.register(PeerRegistration {
            machine: "oficina".into(),
            ..PeerRegistration::local("b-session", "fix-build", "blazer")
        });
        let (live_tx, mut live_rx) = mpsc::unbounded_channel();
        b.bind_live("b-session", live_tx);
        let mut owner_b = connect_owner(
            addr,
            &token,
            owner_info("b-session", "fix-build", "oficina", "inst-oficina"),
        )
        .await;

        // Machine A (`casa`): its own session, and the discovery the remote
        // control already makes — the server's list of what is on offer.
        let a = Arc::new(PeerSessions::default());
        a.register(PeerRegistration {
            machine: "casa".into(),
            ..PeerRegistration::local("a-session", "workstation", "web")
        });
        let mut owner_a = connect_owner(
            addr,
            &token,
            owner_info("a-session", "workstation", "casa", "inst-casa"),
        )
        .await;
        let relay = Relay::new(&base, &token);
        let offered = relay
            .offered(std::time::Duration::from_secs(5))
            .await
            .expect("the listing");
        let offered_b = offered
            .iter()
            .find(|row| row.id == "b-session")
            .expect("the other machine's session is in the list");
        assert_eq!(offered_b.address(), "oficina/fix-build");
        assert_eq!(offered_b.project, "blazer");
        // And B sees A the same way: one listing, every machine's own session.
        let offered_a = offered
            .iter()
            .find(|row| row.id == "a-session")
            .expect("the other way round too");
        assert_eq!(offered_a.address(), "casa/workstation");
        a.register(PeerRegistration {
            id: offered_b.id.clone(),
            name: offered_b.name.clone(),
            project: offered_b.project.clone(),
            cwd: None,
            machine: offered_b.machine.clone(),
            home: PeerHome::Server,
            state: PeerState::Idle,
        });

        // A writes to `oficina/fix-build`: the registry hands it out, the server
        // hands it to B's owner link.
        let PeerSend::Outbound { message } = a.send(
            "a-session",
            "oficina/fix-build",
            "traigo un parche, ¿lo miras?",
            false,
            None,
        ) else {
            panic!("a session on another machine has to leave by the server");
        };
        assert_eq!(
            message.from, "casa/workstation",
            "the sender says which machine it writes from"
        );
        assert_eq!(
            relay.send("b-session", &relayed_for(&message)).await,
            Ok("oficina".to_string())
        );
        let RemoteOwnerCommand::Peer {
            session_id,
            message,
        } = next_frame::<RemoteOwnerCommand>(&mut owner_b).await
        else {
            panic!("B's owner link gets the message");
        };
        assert_eq!(session_id, "b-session");
        assert_eq!(message.text, "traigo un parche, ¿lo miras?");

        // `ask` (the default): it waits for B's person and nothing enters.
        assert!(matches!(
            b.receive_remote("b-session", message.clone()),
            PeerSend::Held { .. }
        ));
        assert!(live_rx.try_recv().is_err(), "nobody said yes yet");
        let held = b.held();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].from, "casa/workstation");

        // The person says yes: it enters the turn that is open.
        assert!(matches!(
            b.accept_held(&held[0].id.clone()),
            Some(PeerSend::Delivered { .. })
        ));
        let delivered = live_rx.try_recv().expect("the turn reads it");
        assert!(
            delivered.render_for_model().contains("not by the user"),
            "the receiver reads it as information"
        );

        // `allow`: the same road with no question.
        b.set_remote_policy(RemoteInbound::Allow);
        let PeerSend::Outbound { message } = a.send(
            "a-session",
            "oficina/fix-build",
            "y otra cosa más",
            false,
            None,
        ) else {
            panic!("it has to leave");
        };
        relay
            .send("b-session", &relayed_for(&message))
            .await
            .expect("the server takes it");
        let RemoteOwnerCommand::Peer { message, .. } =
            next_frame::<RemoteOwnerCommand>(&mut owner_b).await
        else {
            panic!("B's owner link gets it");
        };
        assert!(matches!(
            b.receive_remote("b-session", message),
            PeerSend::Delivered { .. }
        ));
        assert_eq!(
            live_rx.try_recv().expect("straight into the turn").text,
            "y otra cosa más"
        );
        assert!(b.held().is_empty());

        // `off`: refused before it is held, and A is told why — on the link A
        // itself is offering its session on, so the answer reaches it.
        b.set_remote_policy(RemoteInbound::Off);
        let PeerSend::Outbound { message } = a.send(
            "a-session",
            "oficina/fix-build",
            "¿y esto?",
            false,
            None,
        ) else {
            panic!("it has to leave");
        };
        let outbound = relayed_for(&message);
        relay
            .send("b-session", &outbound)
            .await
            .expect("the server carries it to B");
        let RemoteOwnerCommand::Peer { message, .. } =
            next_frame::<RemoteOwnerCommand>(&mut owner_b).await
        else {
            panic!("B's owner link gets it");
        };
        assert!(matches!(
            b.receive_remote("b-session", message.clone()),
            PeerSend::Refused { .. }
        ));
        assert!(live_rx.try_recv().is_err(), "off means it does not enter");
        // The body is the English the client composes: the sender's model
        // reads it on the other side of the relay.
        let refusal_text = blazer_core::peer_sessions::off_refusal_text("oficina/fix-build");
        let answer = b
            .remote_refusal("b-session", &message, &refusal_text)
            .expect("off owes the sender an answer");
        let posted = reqwest::Client::new()
            .post(format!("{base}/api/peers/send"))
            .bearer_auth(&token)
            .json(&answer)
            .send()
            .await
            .expect("the answer goes back");
        assert_eq!(posted.status(), reqwest::StatusCode::OK);
        let RemoteOwnerCommand::Peer {
            session_id,
            message: refusal,
        } = next_frame::<RemoteOwnerCommand>(&mut owner_a).await
        else {
            panic!("A gets the refusal");
        };
        assert_eq!(session_id, "a-session");
        assert_eq!(refusal.from, "oficina/fix-build");
        assert_eq!(refusal.reply_to.as_deref(), Some(outbound.id.as_str()));
        assert!(
            refusal
                .text
                .contains("this machine does not take messages from other machines"),
            "{}",
            refusal.text
        );
    }

    /// The message as the client's relay carries it: the registry's message
    /// minus the half the destination fills in.
    fn relayed_for(message: &blazer_core::peer_sessions::PeerMessage) -> RemotePeerMessage {
        RemotePeerMessage {
            id: message.id.clone(),
            from_id: message.from_id.clone(),
            from: message.from.clone(),
            text: message.text.clone(),
            reply_to: message.reply_to.clone(),
            wake: message.wake,
            ts: message.ts.clone(),
        }
    }
}
