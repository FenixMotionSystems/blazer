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
use crate::swarm_event::{
    AgentEventEnvelope, AgentEventId, AgentSessionId, CoordinatorRequestId, WakePolicy,
};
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

/// What [`MailboxHub::drain_into`] needs from a session in order to hand it
/// events exactly once.
///
/// Deliberately this small: the dedup question is answered from an index the
/// session keeps, never by scanning its history, so a session with tens of
/// thousands of past events costs the same as a fresh one.
pub trait EventSink {
    /// Has this session already taken this event? Must be O(1) — it is asked
    /// once per claimed event, forever.
    fn already_incorporated(&self, event_id: &AgentEventId) -> bool;

    /// Record the event durably. Returning `Err` means "not now": the event
    /// goes back in the queue for a later boundary, and the reason is
    /// reported to the caller.
    fn incorporate(&mut self, event: &AgentEventEnvelope) -> Result<(), String>;
}

/// What one drain did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrainReport {
    /// Events the session took for the first time.
    pub incorporated: usize,
    /// Of those, how many are allowed to make an idle session act. Membership
    /// news is `NeverWake`: the session should carry it into its next turn,
    /// but it is context, not an instruction, and must not start a turn by
    /// itself. Events the session had already taken never count — whatever
    /// they warranted happened on the pass that took them.
    pub wakeable: usize,
    /// Events the session already had — an earlier attempt appended them and
    /// died before acknowledging. Acknowledged now, shown once.
    pub already_known: usize,
    /// Set when the drain stopped early because the session refused an event.
    /// It is back in the queue, ahead of everything after it.
    pub deferred: Option<String>,
}

impl DrainReport {
    pub fn is_empty(&self) -> bool {
        self.incorporated == 0 && self.already_known == 0
    }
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

    pub fn has_wakeable_pending(&self, session_id: &AgentSessionId) -> Result<bool, MailboxError> {
        self.mailbox(session_id)?.has_wakeable_pending()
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

    /// Everything durable this session has not yet taken, in send order,
    /// stopping at the first event it fails to incorporate.
    ///
    /// This is the compatibility adapter Tasks 5–10 will replace: it exists so
    /// a host can consume the durable queue at a boundary it chooses, without
    /// any of the old wake paths being removed yet.
    pub fn drain_into(
        &self,
        session_id: &AgentSessionId,
        sink: &mut impl EventSink,
    ) -> Result<DrainReport, MailboxError> {
        let mailbox = self.mailbox(session_id)?;
        let mut report = DrainReport::default();
        while let Some(claim) = mailbox.claim_next()? {
            let event = claim.event();
            if sink.already_incorporated(&event.event_id) {
                // Appended on an earlier attempt that died before the ack.
                // Finish the acknowledgement rather than showing it twice.
                mailbox.ack(&claim)?;
                report.already_known += 1;
                continue;
            }
            match sink.incorporate(event) {
                Ok(()) => {
                    // Append first, ack second, always. An ack that lands
                    // first turns a crash into an event that the mailbox calls
                    // delivered and the transcript never mentions.
                    mailbox.ack(&claim)?;
                    report.incorporated += 1;
                    if !matches!(event.wake_policy, WakePolicy::NeverWake) {
                        report.wakeable += 1;
                    }
                }
                Err(reason) => {
                    // Put it back rather than dropping it, and stop. Stopping
                    // is not a preference: a refused event is pending again
                    // the instant it is handed back, so carrying on would
                    // claim the same event forever. Draining past it would
                    // also reorder what the session sees.
                    mailbox.nack(&claim)?;
                    report.deferred = Some(reason);
                    break;
                }
            }
        }
        Ok(report)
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


/// How a child's pending `swarm_ask_coordinator` is resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AskResolution {
    /// The coordinator answered through `swarm_reply`.
    Answer { answer: String },
    /// The swarm (or member) was closed while the question was open.
    Closed { reason: String },
}

impl AskResolution {
    pub fn answer(&self) -> Option<&str> {
        match self {
            Self::Answer { answer } => Some(answer),
            Self::Closed { .. } => None,
        }
    }
}

/// Process-local waiters for in-flight coordinator questions. The durable
/// state lives in the swarm store and the member's mailbox; this registry only
/// lets a blocked child's tool call wake up the moment its coordinator answers
/// in the SAME process. A reply for a child that is not waiting here is not
/// lost — the `CoordinatorReply` event is already durable in the child's
/// mailbox, and its next turn incorporates it.
pub struct AskWaiters {
    inner: Mutex<HashMap<CoordinatorRequestId, Waiter>>,
}

/// One request's state in the registry.
enum Waiter {
    /// A child is blocked on this request right now.
    Waiting(tokio::sync::watch::Sender<Option<AskResolution>>),
    /// The answer arrived before anyone waited for it. Held until the asker
    /// registers, then handed over.
    Resolved {
        resolution: AskResolution,
        at: std::time::Instant,
    },
}

static ASK_WAITERS: OnceLock<AskWaiters> = OnceLock::new();

impl AskWaiters {
    /// How long an unclaimed resolution is kept. A coordinator in this process
    /// can resolve an ask for a child in ANOTHER process, and nobody here will
    /// ever register for it — without an expiry those would accumulate for the
    /// life of the host.
    const UNCLAIMED_TTL: std::time::Duration = std::time::Duration::from_secs(600);

    fn shared() -> &'static Self {
        ASK_WAITERS.get_or_init(|| Self {
            inner: Mutex::new(HashMap::new()),
        })
    }

    fn prune(waiters: &mut HashMap<CoordinatorRequestId, Waiter>) {
        waiters.retain(|_, waiter| match waiter {
            Waiter::Resolved { at, .. } => at.elapsed() < Self::UNCLAIMED_TTL,
            Waiter::Waiting(_) => true,
        });
    }

    /// Register a waiter for one request. Returns the receiver the blocked ask
    /// handler awaits (the caller must persist the ask BEFORE registering, so
    /// a crash between the two can never strand a reply the child can no
    /// longer account for).
    ///
    /// The returned receiver may ALREADY carry the resolution: the child
    /// publishes its question — and so wakes the coordinator — before it gets
    /// here, so a fast coordinator can answer in between. The caller must read
    /// `borrow()` before it waits; a child blocked inside the tool call has no
    /// next turn in which to pick the durable reply up instead.
    pub fn register(
        request_id: &CoordinatorRequestId,
    ) -> tokio::sync::watch::Receiver<Option<AskResolution>> {
        let mut waiters = Self::shared()
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune(&mut waiters);
        if let Some(Waiter::Resolved { resolution, .. }) = waiters.remove(request_id) {
            // The sender is dropped on the spot; a `watch` receiver still
            // reads the value it was created with.
            let (_tx, rx) = tokio::sync::watch::channel(Some(resolution));
            return rx;
        }
        let (tx, rx) = tokio::sync::watch::channel(None);
        waiters.insert(request_id.clone(), Waiter::Waiting(tx));
        rx
    }

    /// Resolve a pending ask. Idempotent and race-free: only the first
    /// resolution counts, whether or not anyone is waiting for it yet.
    pub fn resolve(request_id: &CoordinatorRequestId, resolution: AskResolution) {
        let mut waiters = Self::shared()
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune(&mut waiters);
        match waiters.get(request_id) {
            Some(Waiter::Resolved { .. }) => {}
            Some(Waiter::Waiting(_)) => {
                if let Some(Waiter::Waiting(tx)) = waiters.remove(request_id) {
                    let _ = tx.send(Some(resolution));
                }
            }
            None => {
                waiters.insert(
                    request_id.clone(),
                    Waiter::Resolved {
                        resolution,
                        at: std::time::Instant::now(),
                    },
                );
            }
        }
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

    #[test]
    fn pending_wakeable_ignores_membership_only_mail() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut membership = event_to(&target, 1);
        membership.wake_policy = WakePolicy::NeverWake;
        hub.send_event(&membership).unwrap();

        assert!(!hub.has_wakeable_pending(&target).unwrap());

        hub.send_event(&event_to(&target, 2)).unwrap();
        assert!(hub.has_wakeable_pending(&target).unwrap());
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

    /// A session that records everything and can be told to refuse.
    #[derive(Default)]
    struct RecordingSink {
        taken: Vec<AgentEventId>,
        bodies: Vec<String>,
        refuse_after: Option<usize>,
        asked: std::cell::Cell<usize>,
    }

    impl EventSink for RecordingSink {
        fn already_incorporated(&self, event_id: &AgentEventId) -> bool {
            self.asked.set(self.asked.get() + 1);
            self.taken.contains(event_id)
        }

        fn incorporate(&mut self, event: &AgentEventEnvelope) -> Result<(), String> {
            if self.refuse_after == Some(self.taken.len()) {
                return Err("the turn ended before this could be shown".into());
            }
            self.taken.push(event.event_id.clone());
            self.bodies.push(event.body.clone());
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_drain_hands_the_session_every_pending_event_in_order() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        for sequence in 1..=3 {
            hub.send_event(&event_to(&target, sequence)).unwrap();
        }
        let mut sink = RecordingSink::default();

        let report = hub.drain_into(&target, &mut sink).unwrap();

        assert_eq!(report.incorporated, 3);
        assert_eq!(sink.bodies, vec!["event 1", "event 2", "event 3"]);
        assert_eq!(hub.pending_for_session(&target).unwrap(), 0);
    }

    /// The ordering rule, made observable: a session that cannot take the
    /// event now must find it waiting later, not discover it was marked
    /// delivered and lost. This is the crash-between-append-and-ack case.
    #[tokio::test]
    async fn an_event_the_session_refuses_stays_in_the_queue() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        for sequence in 1..=3 {
            hub.send_event(&event_to(&target, sequence)).unwrap();
        }
        let mut sink = RecordingSink {
            refuse_after: Some(1),
            ..RecordingSink::default()
        };

        let report = hub.drain_into(&target, &mut sink).unwrap();

        assert_eq!(report.incorporated, 1);
        assert!(report.deferred.is_some());
        assert_eq!(sink.bodies, vec!["event 1"]);
        // The refused event and everything behind it are still there, in order.
        assert_eq!(hub.pending_for_session(&target).unwrap(), 2);
        let mut later = RecordingSink::default();
        hub.drain_into(&target, &mut later).unwrap();
        assert_eq!(later.bodies, vec!["event 2", "event 3"]);
    }

    /// An event appended by an attempt that died before acknowledging must be
    /// acknowledged, not shown again. Dedup is the session's index answering,
    /// never a scan of its history.
    #[tokio::test]
    async fn an_event_the_session_already_took_is_acknowledged_not_repeated() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let event = event_to(&target, 1);
        hub.send_event(&event).unwrap();
        let mut sink = RecordingSink {
            taken: vec![event.event_id.clone()],
            ..RecordingSink::default()
        };

        let report = hub.drain_into(&target, &mut sink).unwrap();

        assert_eq!(report.already_known, 1);
        assert_eq!(report.incorporated, 0);
        assert!(sink.bodies.is_empty(), "already shown, not shown again");
        assert_eq!(hub.pending_for_session(&target).unwrap(), 0);
    }

    /// Membership news reaches the session but must not buy itself a turn.
    /// Both halves matter: dropping it would hide the team from the model,
    /// waking on it would restart an idle agent for an announcement.
    #[tokio::test]
    async fn news_is_incorporated_without_counting_as_a_reason_to_act() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut news = event_to(&target, 1);
        news.kind = AgentEventKind::MembershipChanged;
        news.wake_policy = WakePolicy::NeverWake;
        hub.send_event(&news).unwrap();
        hub.send_event(&event_to(&target, 2)).unwrap();
        let mut sink = RecordingSink::default();

        let report = hub.drain_into(&target, &mut sink).unwrap();

        assert_eq!(report.incorporated, 2, "both reach the session");
        assert_eq!(report.wakeable, 1, "only the message is a reason to act");
    }

    /// Draining a quiet mailbox must cost one question and change nothing —
    /// it happens at every tool-result boundary of every turn.
    #[tokio::test]
    async fn draining_a_quiet_mailbox_does_nothing() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut sink = RecordingSink::default();

        let report = hub.drain_into(&target, &mut sink).unwrap();

        assert!(report.is_empty());
        assert_eq!(sink.asked.get(), 0);
    }

    /// The steady-state cost of a long-lived session: the dedup question is
    /// asked exactly once per claimed event, no matter how much history the
    /// session is carrying. Anything that scanned history instead would ask
    /// far more, or ask nothing and duplicate the event.
    #[tokio::test]
    async fn dedup_asks_once_per_event_however_long_the_session_is() {
        let root = TempDir::new().unwrap();
        let hub = MailboxHub::new(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut sink = RecordingSink {
            taken: (0..20_000).map(|_| AgentEventId::new()).collect(),
            ..RecordingSink::default()
        };
        for sequence in 1..=5 {
            hub.send_event(&event_to(&target, sequence)).unwrap();
        }

        let report = hub.drain_into(&target, &mut sink).unwrap();

        assert_eq!(report.incorporated, 5);
        assert_eq!(sink.asked.get(), 5);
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

    /// The child persists its question and wakes the coordinator BEFORE it
    /// registers to wait for the answer. A coordinator that is fast enough to
    /// reply inside that window would, with a registry that only forwards
    /// live resolutions, have its answer dropped — and the child would then
    /// wait forever, because a child blocked inside `swarm_ask_coordinator`
    /// has no next turn in which to incorporate the durable reply.
    #[test]
    fn a_resolution_that_lands_before_the_waiter_is_kept() {
        let request_id = crate::swarm_event::CoordinatorRequestId::new();
        AskWaiters::resolve(
            &request_id,
            AskResolution::Answer {
                answer: "ship it".into(),
            },
        );
        let rx = AskWaiters::register(&request_id);
        assert_eq!(
            rx.borrow().clone(),
            Some(AskResolution::Answer {
                answer: "ship it".into()
            }),
            "the early answer must be waiting for the child that asked"
        );
    }

    /// The ordinary order still delivers, and the receiver observes it as a
    /// change rather than an initial value.
    #[tokio::test]
    async fn a_resolution_after_the_waiter_still_wakes_it() {
        let request_id = crate::swarm_event::CoordinatorRequestId::new();
        let mut rx = AskWaiters::register(&request_id);
        assert_eq!(rx.borrow().clone(), None);
        AskWaiters::resolve(
            &request_id,
            AskResolution::Closed {
                reason: "swarm closed".into(),
            },
        );
        rx.changed().await.expect("the waiter is notified");
        assert_eq!(
            rx.borrow().clone(),
            Some(AskResolution::Closed {
                reason: "swarm closed".into()
            })
        );
    }

    /// Only the first resolution counts, whichever side arrived first.
    #[test]
    fn an_early_resolution_is_not_overwritten_by_a_later_one() {
        let request_id = crate::swarm_event::CoordinatorRequestId::new();
        AskWaiters::resolve(
            &request_id,
            AskResolution::Answer {
                answer: "first".into(),
            },
        );
        AskWaiters::resolve(
            &request_id,
            AskResolution::Answer {
                answer: "second".into(),
            },
        );
        let rx = AskWaiters::register(&request_id);
        assert_eq!(
            rx.borrow()
                .clone()
                .and_then(|r| r.answer().map(str::to_string)),
            Some("first".to_string())
        );
    }
}
