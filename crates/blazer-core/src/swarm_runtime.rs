//! Targeted delivery of durable swarm events.
//!
//! The rule this module exists to enforce: **the mailbox on disk is the
//! correctness boundary, and the in-process broadcast is only a hint.** An
//! event is durable in the recipient's mailbox before anyone is told it
//! exists, so a host that never hears the hint — it subscribed late, its
//! channel lagged, the process restarted — loses nothing. It finds the same
//! work by asking the queue.
//!
//! That is why [`WakeSubscription`] reports a dropped hint as
//! [`WakeSignal::Resync`] rather than as an error: a gap in the stream means
//! "go and look", never "work was lost".

use crate::session::blazer_dir;
use crate::swarm_event::{AgentEventEnvelope, AgentEventId, AgentSessionId, WakePolicy};
use crate::swarm_mailbox::{
    AckResult, EnqueueResult, MailboxClaim, MailboxError, MailboxState, RecoveryReport,
    SwarmMailbox,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::broadcast;

/// How many hints the broadcast holds before the slowest subscriber starts
/// missing them. Generous, because catching up is cheap and a miss only costs
/// a resync — but bounded, because a host that stopped reading must not pin
/// memory for the life of the process.
const WAKE_HINT_CAPACITY: usize = 1024;

/// A hint that `target_session_id` has durable work waiting.
///
/// It carries no payload on purpose. Everything a host acts on comes from the
/// mailbox, so a stale or duplicated hint can only cost a wasted look.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailboxWake {
    pub target_session_id: AgentSessionId,
    pub event_id: AgentEventId,
    pub wake_policy: WakePolicy,
}

/// What a subscriber gets from the hint stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WakeSignal {
    Wake(MailboxWake),
    /// Hints were dropped because this subscriber fell behind. Nothing durable
    /// was lost; the host must sweep the mailboxes it cares about instead of
    /// trusting the stream to have told it everything.
    Resync {
        missed: u64,
    },
    /// The hub is gone. Only happens at shutdown.
    Closed,
}

/// A host's view of the hint stream.
pub struct WakeSubscription {
    receiver: broadcast::Receiver<MailboxWake>,
}

impl WakeSubscription {
    pub async fn next(&mut self) -> WakeSignal {
        match self.receiver.recv().await {
            Ok(wake) => WakeSignal::Wake(wake),
            Err(broadcast::error::RecvError::Lagged(missed)) => WakeSignal::Resync { missed },
            Err(broadcast::error::RecvError::Closed) => WakeSignal::Closed,
        }
    }

    /// Non-blocking form for hosts that poll at their own boundaries.
    /// `None` means "nothing waiting right now", which is not the same as
    /// [`WakeSignal::Closed`].
    pub fn try_next(&mut self) -> Option<WakeSignal> {
        match self.receiver.try_recv() {
            Ok(wake) => Some(WakeSignal::Wake(wake)),
            Err(broadcast::error::TryRecvError::Lagged(missed)) => {
                Some(WakeSignal::Resync { missed })
            }
            Err(broadcast::error::TryRecvError::Closed) => Some(WakeSignal::Closed),
            Err(broadcast::error::TryRecvError::Empty) => None,
        }
    }
}

/// What happened to an event that was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendOutcome {
    /// Durable in the recipient's mailbox, and a hint went out.
    Queued,
    /// This event id was already in the mailbox. Sending is idempotent, so a
    /// retry after a crash mid-send is safe and cheap.
    AlreadyQueued { state: MailboxState },
}

/// Per-runtime-root delivery point. Hosts subscribe once; senders call
/// [`MailboxHub::send_event`].
pub struct MailboxHub {
    runtime_root: PathBuf,
    hints: broadcast::Sender<MailboxWake>,
    mailboxes: Mutex<HashMap<AgentSessionId, SwarmMailbox>>,
}

static HUBS: OnceLock<Mutex<HashMap<PathBuf, Arc<MailboxHub>>>> = OnceLock::new();

impl MailboxHub {
    pub fn new(runtime_root: impl AsRef<Path>) -> Result<Self, MailboxError> {
        let (hints, _) = broadcast::channel(WAKE_HINT_CAPACITY);
        Ok(Self {
            runtime_root: runtime_root.as_ref().to_path_buf(),
            hints,
            mailboxes: Mutex::new(HashMap::new()),
        })
    }

    /// The hub for a runtime root, created once per process. Two callers that
    /// name the same root must get the same hub, or a subscriber would miss
    /// hints raised through the other one.
    ///
    /// Keyed by the *resolved* directory rather than the path as written: two
    /// spellings of one root — a relative path, a `..`, a symlink — are the
    /// same runtime, and handing them separate hubs would make each deaf to
    /// the other.
    pub fn for_root(runtime_root: impl AsRef<Path>) -> Result<Arc<Self>, MailboxError> {
        let requested = runtime_root.as_ref();
        std::fs::create_dir_all(requested)?;
        let key = std::fs::canonicalize(requested)?;
        let mut hubs = HUBS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(hub) = hubs.get(&key) {
            return Ok(hub.clone());
        }
        let hub = Arc::new(Self::new(&key)?);
        hubs.insert(key, hub.clone());
        Ok(hub)
    }

    pub fn shared() -> Result<Arc<Self>, MailboxError> {
        Self::for_root(blazer_dir().join("swarm-runtime"))
    }

    pub fn runtime_root(&self) -> &Path {
        &self.runtime_root
    }

    /// Persist first, then hint. Never the other way round: a host that acts
    /// on a hint for an event that is not yet on disk would find an empty
    /// mailbox and conclude there was nothing to do.
    pub fn send_event(&self, event: &AgentEventEnvelope) -> Result<SendOutcome, MailboxError> {
        let mailbox = self.mailbox(&event.to_session_id)?;
        let outcome = match mailbox.enqueue(event)? {
            EnqueueResult::Enqueued { .. } => SendOutcome::Queued,
            EnqueueResult::AlreadyExists { state } => SendOutcome::AlreadyQueued { state },
        };

        // A delivered event has already been incorporated by the recipient;
        // hinting again would send a host to look at work that is done.
        let worth_hinting = !matches!(
            outcome,
            SendOutcome::AlreadyQueued {
                state: MailboxState::Delivered
            }
        );
        if worth_hinting {
            // No subscribers is the ordinary case, not a failure: the target
            // may not be running anywhere yet. The event is already durable.
            let _ = self.hints.send(MailboxWake {
                target_session_id: event.to_session_id.clone(),
                event_id: event.event_id.clone(),
                wake_policy: event.wake_policy.clone(),
            });
        }
        Ok(outcome)
    }

    pub fn subscribe(&self) -> WakeSubscription {
        WakeSubscription {
            receiver: self.hints.subscribe(),
        }
    }

    /// Put back anything a previous process claimed but never acknowledged.
    /// Call it before trusting `pending_for_session` after a restart.
    pub fn recover_pending(
        &self,
        session_id: &AgentSessionId,
    ) -> Result<RecoveryReport, MailboxError> {
        self.mailbox(session_id)?.recover_processing()
    }

    pub fn pending_for_session(&self, session_id: &AgentSessionId) -> Result<usize, MailboxError> {
        self.mailbox(session_id)?.pending_count()
    }

    /// Take the next durable event for a session, in send order.
    pub fn claim_next(
        &self,
        session_id: &AgentSessionId,
    ) -> Result<Option<MailboxClaim>, MailboxError> {
        self.mailbox(session_id)?.claim_next()
    }

    /// Acknowledge an event the session has durably incorporated. Do this
    /// *after* the session append, never before: an ack that lands first turns
    /// a crash into a silently dropped event.
    pub fn ack(
        &self,
        session_id: &AgentSessionId,
        claim: &MailboxClaim,
    ) -> Result<AckResult, MailboxError> {
        self.mailbox(session_id)?.ack(claim)
    }

    /// Hand the event back for a later boundary. Used when the recipient was
    /// interrupted before it could incorporate what it claimed.
    pub fn nack(
        &self,
        session_id: &AgentSessionId,
        claim: &MailboxClaim,
    ) -> Result<(), MailboxError> {
        self.mailbox(session_id)?.nack(claim).map(|_| ())
    }

    #[cfg(test)]
    fn with_hint_capacity_for_test(
        runtime_root: impl AsRef<Path>,
        capacity: usize,
    ) -> Result<Self, MailboxError> {
        let (hints, _) = broadcast::channel(capacity);
        Ok(Self {
            runtime_root: runtime_root.as_ref().to_path_buf(),
            hints,
            mailboxes: Mutex::new(HashMap::new()),
        })
    }

    fn mailbox(&self, session_id: &AgentSessionId) -> Result<SwarmMailbox, MailboxError> {
        if let Some(mailbox) = self
            .mailboxes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(session_id)
        {
            return Ok(mailbox.clone());
        }
        // Built outside the lock guard's scope above so a slow filesystem does
        // not stall sends to unrelated sessions.
        let mailbox = SwarmMailbox::new(&self.runtime_root, session_id.clone())?;
        let mut mailboxes = self
            .mailboxes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Ok(mailboxes
            .entry(session_id.clone())
            .or_insert(mailbox)
            .clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::swarm_event::{AgentEndpoint, AgentEventKind, EndpointKind, SwarmId};
    use chrono::{TimeZone, Utc};
    use tempfile::TempDir;

    fn event_to(target: &AgentSessionId, sequence: u64) -> AgentEventEnvelope {
        AgentEventEnvelope {
            version: 1,
            event_id: AgentEventId::new(),
            swarm_id: Some(SwarmId::new()),
            from: AgentEndpoint {
                kind: EndpointKind::Agent,
                session_id: Some(AgentSessionId::new()),
                display_name: Some("coordinator".into()),
                role: Some("coordinate".into()),
            },
            to_session_id: target.clone(),
            kind: AgentEventKind::Message,
            body: format!("event {sequence}"),
            description: None,
            correlation_id: None,
            reason: None,
            wake_policy: WakePolicy::IfIdleStartTurn,
            created_at: Utc
                .timestamp_opt(1_800_000_000 + sequence as i64, 0)
                .unwrap(),
            sequence,
        }
    }

    /// Nobody is listening, and that is the ordinary case — the target may not
    /// be running in this process, or anywhere. The event still has to survive.
    #[tokio::test]
    async fn an_event_for_an_idle_target_is_durable_with_no_listener() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();

        let outcome = hub.send_event(&event_to(&target, 1)).unwrap();

        assert_eq!(outcome, SendOutcome::Queued);
        assert_eq!(hub.pending_for_session(&target).unwrap(), 1);
        assert!(hub.claim_next(&target).unwrap().is_some());
    }

    /// A busy recipient is told, but nothing is taken from it. The event waits
    /// in the queue until the recipient reaches a boundary it chooses.
    #[tokio::test]
    async fn a_busy_target_is_hinted_but_the_event_waits_for_it() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut subscription = hub.subscribe();

        let event = event_to(&target, 1);
        hub.send_event(&event).unwrap();

        let signal = subscription.next().await;
        assert_eq!(
            signal,
            WakeSignal::Wake(MailboxWake {
                target_session_id: target.clone(),
                event_id: event.event_id.clone(),
                wake_policy: WakePolicy::IfIdleStartTurn,
            })
        );
        // Hinting must not consume: the recipient was busy and claimed nothing.
        assert_eq!(hub.pending_for_session(&target).unwrap(), 1);
    }

    /// Two paths racing to deliver the same event — a retry after a crash
    /// mid-send, or a hint and a sweep landing together — must leave exactly
    /// one copy for the recipient to incorporate.
    #[tokio::test]
    async fn sending_the_same_event_twice_queues_it_once() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let event = event_to(&target, 1);

        assert_eq!(hub.send_event(&event).unwrap(), SendOutcome::Queued);
        assert_eq!(
            hub.send_event(&event).unwrap(),
            SendOutcome::AlreadyQueued {
                state: MailboxState::Pending
            }
        );

        assert_eq!(hub.pending_for_session(&target).unwrap(), 1);
    }

    /// After the recipient has incorporated an event, a late duplicate send
    /// must not raise a hint: it would send a host to look at finished work.
    #[tokio::test]
    async fn a_duplicate_of_an_incorporated_event_raises_no_hint() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let event = event_to(&target, 1);
        hub.send_event(&event).unwrap();
        let claim = hub.claim_next(&target).unwrap().unwrap();
        hub.ack(&target, &claim).unwrap();

        let mut subscription = hub.subscribe();
        let outcome = hub.send_event(&event).unwrap();

        assert_eq!(
            outcome,
            SendOutcome::AlreadyQueued {
                state: MailboxState::Delivered
            }
        );
        assert!(subscription.try_next().is_none(), "no hint for done work");
    }

    /// The ordering guarantee, stated as something observable: a send that
    /// never made it to disk must raise no hint at all. Hinting first would
    /// send a host to a mailbox that has nothing in it.
    #[tokio::test]
    async fn a_send_that_did_not_persist_raises_no_hint() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut subscription = hub.subscribe();
        let mut unwritable = event_to(&target, 1);
        // Before the epoch: the mailbox names files by timestamp and refuses it.
        unwritable.created_at = Utc.timestamp_opt(-1, 0).unwrap();

        assert!(hub.send_event(&unwritable).is_err());

        assert!(subscription.try_next().is_none());
        assert_eq!(hub.pending_for_session(&target).unwrap(), 0);
    }

    /// A subscriber that falls behind is told to go and look, not handed an
    /// error. Nothing durable was lost — that is the whole point of persisting
    /// before hinting.
    #[tokio::test]
    async fn a_subscriber_that_falls_behind_is_told_to_resync() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::with_hint_capacity_for_test(root.path(), 2).unwrap();
        let target = AgentSessionId::new();
        let mut subscription = hub.subscribe();

        for sequence in 1..=4 {
            hub.send_event(&event_to(&target, sequence)).unwrap();
        }

        assert!(matches!(
            subscription.try_next(),
            Some(WakeSignal::Resync { missed }) if missed > 0
        ));
        // The hints were dropped; the work was not.
        assert_eq!(hub.pending_for_session(&target).unwrap(), 4);
    }

    /// The host that was told is gone. A fresh one on the same root finds the
    /// work by asking the queue, in the order it was sent.
    #[tokio::test]
    async fn a_restarted_host_finds_the_old_pending_events_in_order() {
        let root = TempDir::new().unwrap();
        let target = AgentSessionId::new();
        let bodies = {
            let hub = MailboxHub::new(root.path()).unwrap();
            let events: Vec<_> = (1..=3).map(|n| event_to(&target, n)).collect();
            for event in &events {
                hub.send_event(event).unwrap();
            }
            events.iter().map(|e| e.body.clone()).collect::<Vec<_>>()
        };

        let restarted = MailboxHub::new(root.path()).unwrap();
        restarted.recover_pending(&target).unwrap();

        assert_eq!(restarted.pending_for_session(&target).unwrap(), 3);
        let mut claimed = Vec::new();
        while let Some(claim) = restarted.claim_next(&target).unwrap() {
            claimed.push(claim.event().body.clone());
            restarted.ack(&target, &claim).unwrap();
        }
        assert_eq!(claimed, bodies);
    }

    /// A host that crashed mid-turn left the event claimed but unincorporated.
    /// The next host must find it pending again, not lost in `processing`.
    #[tokio::test]
    async fn an_event_claimed_but_never_acknowledged_comes_back() {
        let root = TempDir::new().unwrap();
        let target = AgentSessionId::new();
        let hub = MailboxHub::new(root.path()).unwrap();
        hub.send_event(&event_to(&target, 1)).unwrap();
        let _abandoned = hub.claim_next(&target).unwrap().unwrap();
        assert_eq!(hub.pending_for_session(&target).unwrap(), 0);

        let restarted = MailboxHub::new(root.path()).unwrap();
        let report = restarted.recover_pending(&target).unwrap();

        assert_eq!(report.requeued, 1);
        assert_eq!(restarted.pending_for_session(&target).unwrap(), 1);
    }

    /// Two callers naming the same root must share one hub, or a subscriber
    /// registered through the first would never hear what the second sends.
    #[tokio::test]
    async fn one_hub_per_runtime_root() {
        let root = TempDir::new().unwrap();
        let first = MailboxHub::for_root(root.path()).unwrap();
        let second = MailboxHub::for_root(root.path()).unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        let other_root = TempDir::new().unwrap();
        let elsewhere = MailboxHub::for_root(other_root.path()).unwrap();
        assert!(!Arc::ptr_eq(&first, &elsewhere));

        let mut subscription = first.subscribe();
        let target = AgentSessionId::new();
        second.send_event(&event_to(&target, 1)).unwrap();
        assert!(matches!(
            subscription.next().await,
            WakeSignal::Wake(wake) if wake.target_session_id == target
        ));
    }

    /// "Same root" is about the directory, not about how it was spelled. Two
    /// hosts that reach one runtime root by different paths must still share a
    /// hub, or each would be deaf to what the other sends.
    #[tokio::test]
    async fn the_same_root_spelled_differently_is_still_one_hub() {
        let root = TempDir::new().unwrap();
        let plain = MailboxHub::for_root(root.path()).unwrap();
        let roundabout = MailboxHub::for_root(root.path().join("nested").join("..")).unwrap();

        assert!(Arc::ptr_eq(&plain, &roundabout));
    }

    /// Events for one session must not be visible to another. The mailbox
    /// refuses a mismatched recipient outright.
    #[tokio::test]
    async fn an_event_never_lands_in_someone_elses_mailbox() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let bystander = AgentSessionId::new();

        hub.send_event(&event_to(&target, 1)).unwrap();

        assert_eq!(hub.pending_for_session(&bystander).unwrap(), 0);
        assert!(hub.claim_next(&bystander).unwrap().is_none());
    }
}
