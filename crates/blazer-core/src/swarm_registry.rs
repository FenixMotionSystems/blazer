//! Live registry of subagent/swarm members and their lifecycle.
//!
//! Evolves the old flat `running_subagents: HashMap<session_id, inject_tx>` into a
//! per-member state machine. Swarm members stay `Idle` (loop alive, reachable) until
//! the coordinator `close`s them; normal subagents close as soon as they finish.
//! Lifecycle model adapted from OpenAI Codex (Apache-2.0): `core/src/agent/{control,registry}.rs`.
//!
//! Registries are scoped to the COORDINATOR session, not to a single `Agent`
//! instance: both surfaces (TUI and server) build a fresh `Agent` per turn, so a
//! per-agent registry would orphan every live member the moment the coordinator's
//! turn closes. [`registry_for_session`] hands out the shared `Arc<SwarmRegistry>`
//! for a session id; member monitors hold their own `Arc` clone, keeping members
//! (and their inject channels) alive across coordinator turns.

use crate::protocol::HostMessage;
use crate::swarm_store::{
    MemberRecord, SwarmFilter, SwarmListing, SwarmRecord, SwarmScope, SwarmStore, SwarmStoreError,
};
use crate::AgentSessionId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc::UnboundedSender;
use tokio_util::sync::CancellationToken;

/// Auto-detected message type for user→member messaging.
/// Maps to Codex's Interrupt/Steer/Queue but keeps blazer's names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberStatus {
    Spawning,
    Running,
    Idle,
    /// The member's turn is suspended on a `swarm_ask_coordinator` question;
    /// it consumes no tokens until the coordinator answers or closes it.
    WaitingCoordinator,
    /// The current turn was paused (double-ESC / swarm_pause); membership,
    /// mailbox, and injectability are intact and a re-task wakes it.
    Paused,
    /// The member is being closed: cancelled, waiting for its run task to
    /// end (bounded), before removal.
    Closing,
    Closed,
    Crashed,
}

#[derive(Clone)]
pub struct MemberHandle {
    pub session_id: String,
    /// The one name this agent goes by everywhere (panel, tools, notices).
    /// Chosen at birth and persisted in its `agent.json`; empty only for a
    /// handle built without one (tests, or a pre-name resume).
    pub name: String,
    /// Las palabras con las que el coordinador encargó el trabajo, para leerlas
    /// al lado del nombre. No es una dirección (lote 226).
    pub label: String,
    pub agent_type: String,
    pub objective: String,
    pub status: MemberStatus,
    /// Live channel to inject messages into the member's running loop.
    pub inject_tx: UnboundedSender<String>,
    /// The member agent's own cancellation token. Cancelling it aborts the
    /// in-flight LLM call/tool NOW — `close` uses it so a hard stop is a hard
    /// stop, not "after the current turn eventually finishes".
    pub cancel: CancellationToken,
    /// Host-message channel into the member's run loop. Carries `Steer` (cuts
    /// the in-flight generation and redirects) and `Reminder` — the messages
    /// `inject_tx` can NOT deliver mid-generation.
    pub host_tx: Option<UnboundedSender<HostMessage>>,
    /// True for swarm members (kept live-idle until closed); false for normal sub_agent
    /// members (closed on completion).
    pub is_swarm: bool,
    pub spawned_at: chrono::DateTime<chrono::Utc>,
    /// Unique-per-spawn nonce. A session id can be re-registered (sub_agent_resume
    /// relaunches a closed session) while the PREVIOUS spawn's monitor is still
    /// draining its dead child's channel; the monitor's final cleanup must only
    /// evict its OWN generation, never the fresh one (see `close_if_token`).
    pub spawn_token: String,
    /// Signalled `true` when this member's run task has ended (its event
    /// channel closed). `close_member` waits on it (bounded) so a clean close
    /// is distinguishable from a forced one.
    pub run_ended: tokio::sync::watch::Sender<bool>,
    /// Where this member's durable record lives, when the host has a swarm
    /// runtime at all. A hand stop goes through the registry, which has no
    /// other way to reach the store and say what happened.
    pub runtime_root: Option<std::path::PathBuf>,
}

impl MemberHandle {
    fn new(
        session_id: &str,
        agent_type: &str,
        objective: &str,
        inject_tx: UnboundedSender<String>,
        cancel: CancellationToken,
        host_tx: Option<UnboundedSender<HostMessage>>,
        is_swarm: bool,
    ) -> Self {
        Self {
            session_id: session_id.to_string(),
            name: String::new(),
            label: String::new(),
            agent_type: agent_type.to_string(),
            objective: objective.to_string(),
            status: MemberStatus::Running,
            inject_tx,
            cancel,
            host_tx,
            is_swarm,
            spawned_at: chrono::Utc::now(),
            spawn_token: uuid::Uuid::new_v4().to_string(),
            run_ended: tokio::sync::watch::channel(false).0,
            runtime_root: None,
        }
    }

    /// Give the handle the name its agent was born with.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Give the handle the label of the job it was given, so panels and tool
    /// results can read «Vega · persistencia».
    pub fn with_label(mut self, label: Option<impl Into<String>>) -> Self {
        self.label = label.map(Into::into).unwrap_or_default();
        self
    }

    /// Tell the handle where the durable records live, so a hand stop can be
    /// recorded. Hosts without a swarm runtime simply never call it.
    pub fn with_runtime_root(mut self, root: impl Into<std::path::PathBuf>) -> Self {
        self.runtime_root = Some(root.into());
        self
    }

    /// Write "a person stopped this" into the durable record. Best effort by
    /// design: this runs while Blazer is quitting, and a member whose record
    /// cannot be reached must not keep the process from exiting.
    fn record_force_closed(&self) {
        let Some(root) = self.runtime_root.as_ref() else {
            return;
        };
        let Ok(member_id) = self.session_id.parse::<AgentSessionId>() else {
            return;
        };
        let Ok(store) = SwarmStore::new(root) else {
            return;
        };
        let _ = store.transition_member(
            &member_id,
            crate::swarm_event::AgentLifecycleStatus::ForceClosed,
            Some("stopped by hand".into()),
        );
    }

    /// Persist a recoverable process stop. Active work becomes `Paused`;
    /// already idle/paused/waiting and terminal states keep their meaning.
    /// The live ownership lease is released when it belongs to this process.
    fn record_application_shutdown(&self) {
        let Some(root) = self.runtime_root.as_ref() else {
            return;
        };
        let Ok(member_id) = self.session_id.parse::<AgentSessionId>() else {
            return;
        };
        let Ok(store) = SwarmStore::new(root) else {
            return;
        };
        if let Ok(Some(mut record)) = store.get_member(&member_id) {
            use crate::swarm_event::AgentLifecycleStatus as S;
            let next = match &record.state {
                S::Spawning | S::Running => Some(S::Paused),
                S::Closing => Some(S::Closed),
                S::Idle
                | S::WaitingCoordinator
                | S::Paused
                | S::Closed
                | S::ForceClosed
                | S::Crashed
                | S::Completed
                | S::Failed
                | S::Unknown(_) => None,
            };
            if let Some(next) = next {
                let now = chrono::Utc::now();
                record
                    .transition_history
                    .push(crate::swarm_store::LifecycleTransition {
                        from: Some(record.state.clone()),
                        to: next.clone(),
                        reason: Some("application shutdown; execution can be resumed".into()),
                        at: now,
                    });
                record.state = next;
                record.last_active_at = now;
                let _ = store.save_member(&record);
            }
        }
        if let Ok(Some(lease)) = store.read_lease(&member_id) {
            let identity = store.identity();
            if lease.host_instance_id == identity.host_instance_id
                && lease.pid == identity.pid
                && lease.process_start_marker == identity.process_start_marker
            {
                let _ = store.release_lease(&member_id, lease.generation);
            }
        }
    }
    pub fn new_swarm(
        session_id: &str,
        agent_type: &str,
        objective: &str,
        inject_tx: UnboundedSender<String>,
        cancel: CancellationToken,
        host_tx: Option<UnboundedSender<HostMessage>>,
    ) -> Self {
        Self::new(
            session_id, agent_type, objective, inject_tx, cancel, host_tx, true,
        )
    }
    pub fn new_subagent(
        session_id: &str,
        agent_type: &str,
        objective: &str,
        inject_tx: UnboundedSender<String>,
        cancel: CancellationToken,
        host_tx: Option<UnboundedSender<HostMessage>>,
    ) -> Self {
        Self::new(
            session_id, agent_type, objective, inject_tx, cancel, host_tx, false,
        )
    }
}

#[derive(Default)]
pub struct SwarmRegistry {
    members: Mutex<HashMap<String, MemberHandle>>,
    /// Members that have stopped but whose result is still on its way to the
    /// parent. They no longer count as reachable, yet a parent waiting "while a
    /// child runs" must keep waiting: leaving then loses the wake.
    reports_in_flight: std::sync::atomic::AtomicUsize,
}

impl SwarmRegistry {
    pub fn new() -> Self {
        Self {
            members: Mutex::new(HashMap::new()),
            reports_in_flight: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, MemberHandle>> {
        self.members.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn insert(&self, handle: MemberHandle) {
        self.lock().insert(handle.session_id.clone(), handle);
    }

    /// Live inject channel for a member, if it is present and reachable (not Closed).
    pub fn get_inject_tx(&self, session_id: &str) -> Option<UnboundedSender<String>> {
        self.lock().get(session_id).map(|m| m.inject_tx.clone())
    }

    /// Live host-message channel for a member (steer/reminder delivery), if the
    /// member is reachable and was spawned with one.
    pub fn get_host_tx(&self, session_id: &str) -> Option<UnboundedSender<HostMessage>> {
        self.lock().get(session_id).and_then(|m| m.host_tx.clone())
    }

    pub fn status(&self, session_id: &str) -> Option<MemberStatus> {
        self.lock().get(session_id).map(|m| m.status)
    }

    pub fn set_status(&self, session_id: &str, status: MemberStatus) {
        if let Some(m) = self.lock().get_mut(session_id) {
            m.status = status;
        }
    }

    /// A member finished a turn. Swarm members go `Idle` (stay reachable). Normal
    /// subagents `close` (removed) — they are not kept alive indefinitely.
    pub fn mark_idle(&self, session_id: &str) {
        let is_swarm = self
            .lock()
            .get(session_id)
            .map(|m| m.is_swarm)
            .unwrap_or(false);
        if is_swarm {
            self.set_status(session_id, MemberStatus::Idle);
        } else {
            self.close(session_id);
        }
    }

    /// Coordinator explicitly closes a member: cancel its token (aborting any
    /// in-flight LLM call/tool NOW) and drop it from the registry, which drops
    /// the last `inject_tx` clone here (the loop's `injection_rx` then ends).
    /// Before the token existed, removal alone let a closed member keep
    /// running until its current turn finished on its own.
    pub fn close(&self, session_id: &str) {
        if let Some(member) = self.lock().remove(session_id) {
            member.cancel.cancel();
        }
    }

    /// Begin a graceful close: mark the member `Closing` and hand back its
    /// lifetime token plus the run-end signal. The member stays in the
    /// registry until [`SwarmRegistry::remove_if_token`] — the closer cancels
    /// the token, waits (bounded) for the run end, then removes it. Returns
    /// `None` if the member is not reachable.
    pub fn mark_closing(
        &self,
        session_id: &str,
    ) -> Option<(
        CancellationToken,
        tokio::sync::watch::Receiver<bool>,
        String,
    )> {
        let mut members = self.lock();
        let member = members.get_mut(session_id)?;
        member.status = MemberStatus::Closing;
        Some((
            member.cancel.clone(),
            member.run_ended.subscribe(),
            member.spawn_token.clone(),
        ))
    }

    /// Remove a member only if it is still OUR generation. Guards against an
    /// old close racing a fresh `sub_agent_resume` registration.
    pub fn remove_if_token(&self, session_id: &str, spawn_token: &str) -> bool {
        let mut members = self.lock();
        if members
            .get(session_id)
            .is_some_and(|m| m.spawn_token == spawn_token)
        {
            members.remove(session_id);
            return true;
        }
        false
    }

    /// Hard-stop the ENTIRE swarm: cancel and remove every member, and record
    /// each one as `ForceClosed`. Returns how many members were closed.
    ///
    /// This is the hand-stop path — double-ESC on the coordinator, or quitting
    /// Blazer with the team running. It is deliberately the ONLY way to reach
    /// `ForceClosed`: an agent closing a member through the tool always goes
    /// through the graceful close, however slow that member turns out to be.
    pub fn close_all(&self) -> usize {
        let members: Vec<MemberHandle> = self.lock().drain().map(|(_, m)| m).collect();
        for member in &members {
            member.cancel.cancel();
            member.record_force_closed();
        }
        members.len()
    }

    /// Stop every execution handle because the host process is exiting while
    /// retaining durable teams for a future attach/resume.
    pub fn shutdown_all(&self) -> usize {
        // Drain first so monitors finishing because of cancellation cannot
        // find their old generation and rewrite the state as a crash.
        let members: Vec<MemberHandle> = self.lock().drain().map(|(_, member)| member).collect();
        for member in &members {
            member.record_application_shutdown();
            member.cancel.cancel();
        }
        members.len()
    }

    /// Remove the member ONLY if the registered handle is still the spawn the
    /// caller speaks for (same `spawn_token`). A dead member's monitor uses
    /// this for its final cleanup so it can't evict a fresh handle registered
    /// under the same session id by `sub_agent_resume`.
    pub fn close_if_token(&self, session_id: &str, spawn_token: &str) {
        let mut members = self.lock();
        if members
            .get(session_id)
            .map(|m| m.spawn_token == spawn_token)
            .unwrap_or(false)
        {
            if let Some(member) = members.remove(session_id) {
                member.cancel.cancel();
            }
        }
    }

    /// Discover durable swarms from the store. The live registry remains a
    /// process-local channel cache; persisted records are the source of truth
    /// for a fresh coordinator or a process that has restarted.
    pub fn persisted_swarms(
        &self,
        store: &SwarmStore,
        scope: SwarmScope,
        filter: &SwarmFilter,
    ) -> Result<SwarmListing<SwarmRecord>, SwarmStoreError> {
        store.list_swarms(scope, filter)
    }

    /// Discover durable members for a coordinator/session without requiring a
    /// live handle to have been registered in this process.
    pub fn persisted_members(
        &self,
        store: &SwarmStore,
        session_id: &AgentSessionId,
    ) -> Result<SwarmListing<MemberRecord>, SwarmStoreError> {
        store.members_for_session(session_id)
    }

    pub fn list(&self) -> Vec<MemberHandle> {
        self.lock().values().cloned().collect()
    }

    /// Reachable = present and not Closed. (Closed members are removed, so presence == reachable.)
    pub fn is_reachable(&self, session_id: &str) -> bool {
        self.lock().contains_key(session_id)
    }

    /// No member at all: nobody in this swarm can be reached through here any
    /// more, so the coordinator's map entry is dead weight.
    pub fn is_empty(&self) -> bool {
        self.reports_in_flight.load(std::sync::atomic::Ordering::SeqCst) == 0
            && self.lock().is_empty()
    }

    /// True while at least one member is actively working (`Running`). `Idle`
    /// members are reachable but NOT working — callers must not treat them as
    /// in-flight background work.
    pub fn has_running(&self) -> bool {
        self.reports_in_flight
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0
            || self
                .lock()
                .values()
                .any(|m| m.status == MemberStatus::Running)
    }

    /// Call before a finished member changes state; `finish_report` once its
    /// result has been handed to the parent.
    pub fn begin_report(&self) {
        self.reports_in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn finish_report(&self) {
        self.reports_in_flight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Resolve a member id by exact match or unique prefix.
    /// Returns the full session id on success, or an error listing candidates.
    pub fn resolve_member_id(&self, id: &str) -> Result<String, String> {
        let members = self.lock();
        // Exact id first.
        if members.contains_key(id) {
            return Ok(id.to_string());
        }
        // Then the one name every surface uses. A person (and the model) talks
        // about «mote», not about 8fd3…; tools that take a member id accept the
        // name for the same reason.
        let by_name: Vec<&str> = members
            .values()
            .filter(|member| !member.name.is_empty() && member.name.eq_ignore_ascii_case(id))
            .map(|member| member.session_id.as_str())
            .collect();
        match by_name.len() {
            1 => return Ok(by_name[0].to_string()),
            n if n > 1 => {
                return Err(format!(
                    "ambiguous name '{id}' — {} members carry it: {}",
                    n,
                    by_name
                        .iter()
                        .take(10)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }
            _ => {}
        }
        // Then the label of the job, which is how the coordinator named the
        // work it gave out («persistencia»). Two members may share it — it is a
        // description, not an address — so only an unambiguous one resolves.
        let by_label: Vec<&str> = members
            .values()
            .filter(|member| !member.label.is_empty() && member.label.eq_ignore_ascii_case(id))
            .map(|member| member.session_id.as_str())
            .collect();
        match by_label.len() {
            1 => return Ok(by_label[0].to_string()),
            n if n > 1 => {
                return Err(format!(
                    "ambiguous label '{id}' — {} members carry it: {}",
                    n,
                    by_label
                        .iter()
                        .take(10)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }
            _ => {}
        }
        // Unique prefix: collect all members whose id starts with the input.
        let matches: Vec<&str> = members
            .keys()
            .filter(|k| k.starts_with(id))
            .map(|k| k.as_str())
            .collect();
        match matches.len() {
            0 => Err(format!("no reachable swarm agent with id {id}")),
            1 => Ok(matches[0].to_string()),
            _ => {
                let candidates: Vec<&str> = matches.iter().copied().take(10).collect();
                Err(format!(
                    "ambiguous id '{id}' — {} candidates: {}",
                    matches.len(),
                    candidates.join(", ")
                ))
            }
        }
    }
}

/// The process-global map from a COORDINATOR session id to its live registry.
///
/// A coordinator's id is stable across turns on every surface, which is why the
/// map is keyed by it and not by the per-turn `Agent`. A struct instead of a
/// bare `HashMap` so the lifecycle of an entry is decided in one place: an
/// entry is born with the session's first turn and dies when the session closes
/// and nobody is left inside it (see [`Self::forget_if_empty`]).
#[derive(Default)]
pub struct SessionRegistries {
    entries: HashMap<String, Arc<SwarmRegistry>>,
}

impl SessionRegistries {
    /// The registry of a coordinator session, created on first use. The same
    /// `Arc` comes back for every agent built for that session, so members stay
    /// reachable across coordinator turns.
    pub fn registry_for(&mut self, session_id: &str) -> Arc<SwarmRegistry> {
        self.entries
            .entry(session_id.to_string())
            .or_insert_with(|| Arc::new(SwarmRegistry::new()))
            .clone()
    }

    /// Drop a coordinator's entry, but only once it holds no member: a swarm
    /// that still has one is reachable only through this map, so dropping it
    /// would strand the member. Returns whether the entry went away.
    pub fn forget_if_empty(&mut self, session_id: &str) -> bool {
        match self.entries.get(session_id) {
            Some(registry) if !registry.is_empty() => false,
            Some(_) => {
                self.entries.remove(session_id);
                true
            }
            None => false,
        }
    }

    pub fn contains(&self, session_id: &str) -> bool {
        self.entries.contains_key(session_id)
    }

    pub fn get(&self, session_id: &str) -> Option<&Arc<SwarmRegistry>> {
        self.entries.get(session_id)
    }

    /// Every registry this process knows about.
    pub fn values(&self) -> impl Iterator<Item = &Arc<SwarmRegistry>> {
        self.entries.values()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Process-global store of per-session registries.
static SESSION_REGISTRIES: OnceLock<Mutex<SessionRegistries>> = OnceLock::new();

fn session_registries() -> &'static Mutex<SessionRegistries> {
    SESSION_REGISTRIES.get_or_init(|| Mutex::new(SessionRegistries::default()))
}

/// Shared registry for a coordinator session. Created on first use; the same
/// `Arc` is returned for every agent built for that session, so members stay
/// reachable across coordinator turns.
pub fn registry_for_session(session_id: &str) -> Arc<SwarmRegistry> {
    session_registries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .registry_for(session_id)
}

/// Forget a coordinator session that has closed: its entry goes away as soon as
/// no member is left in it, and stays if one is still alive.
///
/// The host calls this when a conversation ends (the picker's delete, the TUI
/// closing a session). Without it the map keeps one entry per conversation the
/// process ever answered — the leak the 109 batch fixes.
pub fn forget_session(session_id: &str) -> bool {
    session_registries()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .forget_if_empty(session_id)
}

/// Store-backed discovery helper for hosts that do not yet have a live
/// registry. It intentionally does not create or mutate a process-local cache.
pub fn discover_persisted_swarms(
    store: &SwarmStore,
    session_id: &AgentSessionId,
) -> Result<SwarmListing<SwarmRecord>, SwarmStoreError> {
    store.list_swarms(
        SwarmScope::CurrentSession(session_id.clone()),
        &SwarmFilter::default(),
    )
}

/// Stop every live member across ALL session registries: cancel their tokens,
/// empty the maps, and preserve recoverable durable state. Call this on app
/// shutdown — swarm members / async
/// subagents run their live-idle loop on `spawn_blocking` threads parked on the
/// injection channel, and a multi-thread tokio runtime WAITS for those blocking
/// threads when it drops. Without closing them first, exiting the TUI hangs
/// after printing the resume line (the double-Ctrl+C "no vuelve al prompt" bug).
/// Every entry this process holds is forgotten too: the members are gone, and
/// the process is on its way out, so no coordinator has anything left to reach.
/// Returns how many members were closed.
pub fn close_all_sessions() -> usize {
    let Some(lock) = SESSION_REGISTRIES.get() else {
        return 0;
    };
    let mut registries = lock.lock().unwrap_or_else(|e| e.into_inner());
    let closed: usize = registries
        .values()
        .map(|registry| registry.shutdown_all())
        .sum();
    registries.clear();
    closed
}

/// Read-only peek: does this coordinator session still hold a registry in this
/// process? Never creates an entry, so a session that never spawned anything
/// stays absent.
pub fn session_has_registry(session_id: &str) -> bool {
    SESSION_REGISTRIES
        .get()
        .map(|lock| {
            let map = lock.lock().unwrap_or_else(|e| e.into_inner());
            map.contains(session_id)
        })
        .unwrap_or(false)
}

/// Read-only peek: does this coordinator session currently have any RUNNING
/// member? Unlike [`registry_for_session`] this never creates a map entry, so a
/// session that never spawned anything stays absent.
pub fn session_has_running_members(session_id: &str) -> bool {
    SESSION_REGISTRIES
        .get()
        .map(|lock| {
            let map = lock.lock().unwrap_or_else(|e| e.into_inner());
            map.get(session_id).is_some_and(|reg| reg.has_running())
        })
        .unwrap_or(false)
}

/// Hard-stop every member of ONE coordinator session (cancel tokens + empty its
/// map), returning how many were closed (0 if the session has no registry).
/// Powers the TUI's "ESC on an already-idle coordinator" gesture: tear this one
/// swarm down without touching other sessions or killing the app.
///
/// The entry goes with the members: a coordinator that closed is not a session
/// this process has to keep a place for.
pub fn close_session_members(session_id: &str) -> usize {
    let mut registries = session_registries()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let closed = registries
        .get(session_id)
        .map_or(0, |reg| reg.close_all());
    registries.forget_if_empty(session_id);
    closed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_tx() -> tokio::sync::mpsc::UnboundedSender<String> {
        tokio::sync::mpsc::unbounded_channel().0
    }

    #[test]
    fn swarm_member_stays_reachable_until_closed() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_swarm(
            "s1",
            "execute",
            "do the thing",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        // Running → reachable
        assert!(reg.is_reachable("s1"));
        // Finishing a turn goes Idle (NOT removed) → still reachable (the bug fix)
        reg.mark_idle("s1");
        assert_eq!(reg.status("s1"), Some(MemberStatus::Idle));
        assert!(
            reg.is_reachable("s1"),
            "an idle swarm member must stay reachable"
        );
        // Coordinator closes → gone
        reg.close("s1");
        assert_eq!(reg.status("s1"), None);
        assert!(!reg.is_reachable("s1"));
    }

    #[test]
    fn normal_subagent_closes_on_done() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_subagent(
            "n1",
            "execute",
            "task",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        assert!(reg.is_reachable("n1"));
        // A normal (non-swarm) subagent marking idle == closing (not kept alive)
        reg.mark_idle("n1");
        assert_eq!(
            reg.status("n1"),
            None,
            "a normal subagent must close on done"
        );
        assert!(!reg.is_reachable("n1"));
    }

    #[test]
    fn a_member_answers_to_its_name_as_well_as_its_id() {
        let reg = SwarmRegistry::new();
        reg.insert(
            MemberHandle::new_subagent(
                "n1",
                "execute",
                "task",
                dummy_tx(),
                CancellationToken::new(),
                None,
            )
            .with_name("mote"),
        );
        assert_eq!(
            reg.resolve_member_id("mote").expect("the name resolves"),
            "n1"
        );
        // The screen shows «Mote»; the identifier is «mote». One agent, so
        // either spelling has to reach it.
        assert_eq!(
            reg.resolve_member_id("Mote").expect("the name resolves"),
            "n1"
        );
        // The uuid and its prefix keep working.
        assert_eq!(reg.resolve_member_id("n1").unwrap(), "n1");
    }

    /// La etiqueta del encargo encuentra al miembro mientras no sea ambigua:
    /// es lo que el coordinador escribió al encargar el trabajo, y las
    /// herramientas que toman un nombre tienen que aceptarlo (lote 226).
    #[test]
    fn a_label_finds_the_member_but_an_ambiguous_one_does_not() {
        let reg = SwarmRegistry::new();
        for (id, name, label) in [
            ("n1", "vega", Some("persistencia")),
            ("n2", "rigel", Some("correo")),
            ("n3", "atlas", Some("correo")),
        ] {
            reg.insert(
                MemberHandle::new_subagent(
                    id,
                    "execute",
                    "task",
                    dummy_tx(),
                    CancellationToken::new(),
                    None,
                )
                .with_name(name)
                .with_label(label),
            );
        }
        assert_eq!(
            reg.resolve_member_id("persistencia")
                .expect("the label resolves"),
            "n1"
        );
        let refused = reg
            .resolve_member_id("correo")
            .expect_err("two members carry that label");
        assert!(refused.contains("ambiguous label"), "{refused}");
        assert!(refused.contains("n2") && refused.contains("n3"), "{refused}");
        // El nombre sigue mandando sobre la etiqueta de otro.
        assert_eq!(reg.resolve_member_id("rigel").unwrap(), "n2");
    }

    #[test]
    fn close_cancels_the_member_token() {
        // The "closed but still running" bug: close() removed the member from
        // the registry but its in-flight turn kept burning GPU until it ended
        // on its own. Close must cancel the member's token.
        let reg = SwarmRegistry::new();
        let token = CancellationToken::new();
        reg.insert(MemberHandle::new_swarm(
            "hs1",
            "investigate",
            "read everything",
            dummy_tx(),
            token.clone(),
            None,
        ));
        assert!(!token.is_cancelled());
        reg.close("hs1");
        assert!(token.is_cancelled(), "close must hard-cancel the member");
        assert!(!reg.is_reachable("hs1"));
    }

    #[test]
    fn session_helpers_peek_and_close_by_coordinator_id() {
        let coord = "esc-gesture-coord-1";
        // No registry yet → peek is false and close is a no-op (never creates one).
        assert!(!session_has_running_members(coord));
        assert_eq!(close_session_members(coord), 0);

        // Register a live member under this coordinator id.
        let reg = registry_for_session(coord);
        let token = CancellationToken::new();
        reg.insert(MemberHandle::new_swarm(
            "esc-m1",
            "execute",
            "task",
            dummy_tx(),
            token.clone(),
            None,
        ));
        assert!(
            session_has_running_members(coord),
            "a running member must be visible to the peek"
        );
        // A member id is never a top-level coordinator key, so the ESC gesture
        // can't fire from a member panel.
        assert!(!session_has_running_members("esc-m1"));

        // The gesture closes every member: count returned, token cancelled, peek false.
        assert_eq!(close_session_members(coord), 1);
        assert!(
            token.is_cancelled(),
            "closing the session must cancel its members"
        );
        assert!(!session_has_running_members(coord));
    }

    #[test]
    fn close_all_cancels_and_empties_everyone() {
        let reg = SwarmRegistry::new();
        let t1 = CancellationToken::new();
        let t2 = CancellationToken::new();
        reg.insert(MemberHandle::new_swarm(
            "a1",
            "investigate",
            "x",
            dummy_tx(),
            t1.clone(),
            None,
        ));
        reg.insert(MemberHandle::new_swarm(
            "a2",
            "execute",
            "y",
            dummy_tx(),
            t2.clone(),
            None,
        ));
        assert_eq!(reg.close_all(), 2);
        assert!(t1.is_cancelled() && t2.is_cancelled());
        assert!(reg.list().is_empty());
    }

    #[test]
    fn crashed_member_is_listed_for_relaunch() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_swarm(
            "s2",
            "investigate",
            "look",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        reg.set_status("s2", MemberStatus::Crashed);
        let crashed: Vec<_> = reg
            .list()
            .into_iter()
            .filter(|m| m.status == MemberStatus::Crashed)
            .collect();
        assert_eq!(crashed.len(), 1);
        assert_eq!(crashed[0].session_id, "s2");
    }

    #[test]
    fn stale_generation_close_does_not_evict_respawned_member() {
        let reg = SwarmRegistry::new();
        let old = MemberHandle::new_subagent(
            "r1",
            "execute",
            "task",
            dummy_tx(),
            CancellationToken::new(),
            None,
        );
        let old_token = old.spawn_token.clone();
        reg.insert(old);
        // Member closes, then the SAME session id is resumed (new generation).
        reg.close("r1");
        let fresh = MemberHandle::new_subagent(
            "r1",
            "execute",
            "task",
            dummy_tx(),
            CancellationToken::new(),
            None,
        );
        let fresh_token = fresh.spawn_token.clone();
        reg.insert(fresh);
        // The dead spawn's monitor finishes draining and cleans up: it must NOT
        // evict the fresh handle registered under the same session id.
        reg.close_if_token("r1", &old_token);
        assert!(reg.is_reachable("r1"), "the resumed member must survive");
        // Its own generation still cleans up normally.
        reg.close_if_token("r1", &fresh_token);
        assert!(!reg.is_reachable("r1"));
    }

    #[test]
    fn a_stopped_member_counts_as_running_until_its_report_is_delivered() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_subagent(
            "s1",
            "execute",
            "work",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        reg.begin_report();
        reg.mark_idle("s1");
        assert!(!reg.is_reachable("s1"), "it stopped: nothing can reach it");
        assert!(reg.has_running(), "its result has not reached the parent");
        reg.finish_report();
        assert!(!reg.has_running());
    }

    #[test]
    fn has_running_counts_running_not_idle() {
        let reg = SwarmRegistry::new();
        assert!(!reg.has_running());
        reg.insert(MemberHandle::new_swarm(
            "s1",
            "execute",
            "work",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        assert!(reg.has_running(), "a Running member counts");
        reg.mark_idle("s1");
        assert!(
            !reg.has_running(),
            "an Idle member must NOT count as running"
        );
        reg.insert(MemberHandle::new_subagent(
            "n1",
            "execute",
            "work",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        assert!(reg.has_running());
        reg.mark_idle("n1");
        assert!(
            !reg.has_running(),
            "a finished subagent must NOT count as running"
        );
    }

    #[test]
    fn close_all_sessions_cancels_members_across_registries() {
        // App-shutdown cleanup: every member of every session must be cancelled
        // so its parked spawn_blocking thread exits and the runtime can drop
        // (the double-Ctrl+C exit hang). Registry Arcs stay (only members die).
        //
        // Holds the crate-wide guard because this is the one test that reaches
        // ACROSS sessions: the registries are process-global, so calling the
        // app-shutdown path while another test has a live member closes that
        // member too, and the other test then fails with "no reachable swarm
        // agent" somewhere unrelated. Every swarm test takes this guard, so
        // taking it here serialises this one against all of them.
        let _guard = crate::test_support::blazer_home_guard();
        let a = registry_for_session("close-all-sessions-A-unique");
        let b = registry_for_session("close-all-sessions-B-unique");
        let ta = CancellationToken::new();
        let tb = CancellationToken::new();
        a.insert(MemberHandle::new_swarm(
            "ma",
            "investigate",
            "x",
            dummy_tx(),
            ta.clone(),
            None,
        ));
        b.insert(MemberHandle::new_swarm(
            "mb",
            "execute",
            "y",
            dummy_tx(),
            tb.clone(),
            None,
        ));

        close_all_sessions();

        assert!(ta.is_cancelled(), "member of registry A must be cancelled");
        assert!(tb.is_cancelled(), "member of registry B must be cancelled");
        assert!(!a.is_reachable("ma") && !b.is_reachable("mb"));
        // The Arcs the caller already holds keep working; what the process map
        // drops is its own claim on them. Nobody is left to reach through it.
        assert!(a.is_empty() && b.is_empty());
        assert!(
            !session_has_registry("close-all-sessions-A-unique"),
            "app shutdown forgets the coordinators it closed"
        );
    }

    #[test]
    fn registry_for_session_returns_same_arc_per_session() {
        let a = registry_for_session("test-session-shared-registry");
        let b = registry_for_session("test-session-shared-registry");
        assert!(Arc::ptr_eq(&a, &b), "same session → same registry");
        let c = registry_for_session("test-session-other-registry");
        assert!(
            !Arc::ptr_eq(&a, &c),
            "different session → different registry"
        );
    }

    #[test]
    fn fresh_registry_discovers_durable_swarms_without_live_handles() {
        use crate::swarm_store::{SwarmRecord, SwarmStatus, SwarmStore};
        use chrono::{TimeZone, Utc};
        use tempfile::TempDir;

        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let coordinator = crate::AgentSessionId::new();
        let swarm_id = crate::SwarmId::new();
        let now = Utc.timestamp_opt(5_000, 0).unwrap();
        store
            .save_swarm(&SwarmRecord {
                schema_version: crate::swarm_store::SWARM_RECORD_SCHEMA_VERSION,
                swarm_id: swarm_id.clone(),
                coordinator_session_id: coordinator.clone(),
                status: SwarmStatus::Active,
                member_ids: Vec::new(),
                created_at: now,
                updated_at: now,
                contract_version: 1,
            })
            .unwrap();

        let fresh_registry = SwarmRegistry::new();
        let discovered = fresh_registry
            .persisted_swarms(
                &store,
                SwarmScope::CurrentSession(coordinator),
                &SwarmFilter::default(),
            )
            .unwrap();
        assert_eq!(discovered.records().len(), 1);
        assert_eq!(discovered.records()[0].swarm_id, swarm_id);
        assert!(fresh_registry.list().is_empty());
    }

    /// Double-ESC and quitting Blazer both land here. They cancel the member's
    /// token, but until now they left the durable record saying `running` —
    /// so after every exit the store described members that had been dead
    /// since the last session, and `swarm_list` repeated it.
    ///
    /// A hand stop is also not the same event as a member finishing or being
    /// closed through the tool: somebody pulled the plug mid-work, and the
    /// record has to say so for anyone later deciding what to resume.
    #[test]
    fn a_hand_stop_records_the_member_as_force_closed() {
        use crate::swarm_store::{MemberRecord, SwarmStore, MEMBER_RECORD_SCHEMA_VERSION};
        use tempfile::TempDir;

        let root = TempDir::new().unwrap();
        let store = SwarmStore::new_in_dir(root.path()).unwrap();
        let member_id = crate::AgentSessionId::new();
        store
            .save_member(&MemberRecord {
                schema_version: MEMBER_RECORD_SCHEMA_VERSION,
                session_id: member_id.clone(),
                swarm_id: None,
                original_swarm_id: None,
                coordinator_session_id: None,
                original_coordinator_session_id: None,
                state: crate::swarm_event::AgentLifecycleStatus::Running,
                objective: "long job".into(),
                last_report: None,
                last_error: None,
                launch: crate::swarm_store::AgentLaunchSpec::default(),
                created_at: chrono::Utc::now(),
                last_active_at: chrono::Utc::now(),
                resume_count: 0,
                transition_history: Vec::new(),
            })
            .unwrap();

        let registry = SwarmRegistry::new();
        registry.insert(
            MemberHandle::new_swarm(
                member_id.as_str(),
                "execute",
                "long job",
                dummy_tx(),
                CancellationToken::new(),
                None,
            )
            .with_runtime_root(root.path()),
        );

        assert_eq!(registry.close_all(), 1);
        assert_eq!(
            store.get_member(&member_id).unwrap().unwrap().state,
            crate::swarm_event::AgentLifecycleStatus::ForceClosed,
            "a member somebody stopped by hand is force-closed, not just gone"
        );
    }

    #[test]
    fn app_shutdown_pauses_active_work_and_preserves_idle_or_paused_state() {
        use crate::swarm_store::{MemberRecord, SwarmStore, MEMBER_RECORD_SCHEMA_VERSION};
        use tempfile::TempDir;

        let root = TempDir::new().unwrap();
        let store = SwarmStore::new(root.path()).unwrap();
        let registry = SwarmRegistry::new();
        let cases = [
            (
                crate::AgentLifecycleStatus::Running,
                crate::AgentLifecycleStatus::Paused,
                MemberStatus::Running,
            ),
            (
                crate::AgentLifecycleStatus::Idle,
                crate::AgentLifecycleStatus::Idle,
                MemberStatus::Idle,
            ),
            (
                crate::AgentLifecycleStatus::Paused,
                crate::AgentLifecycleStatus::Paused,
                MemberStatus::Paused,
            ),
        ];
        let mut members = Vec::new();
        for (persisted, expected, live) in cases {
            let member_id = crate::AgentSessionId::new();
            store
                .save_member(&MemberRecord {
                    schema_version: MEMBER_RECORD_SCHEMA_VERSION,
                    session_id: member_id.clone(),
                    swarm_id: None,
                    original_swarm_id: None,
                    coordinator_session_id: None,
                    original_coordinator_session_id: None,
                    state: persisted,
                    objective: "survive restart".into(),
                    last_report: None,
                    last_error: None,
                    launch: crate::swarm_store::AgentLaunchSpec::default(),
                    created_at: chrono::Utc::now(),
                    last_active_at: chrono::Utc::now(),
                    resume_count: 0,
                    transition_history: Vec::new(),
                })
                .unwrap();
            let token = CancellationToken::new();
            registry.insert(
                MemberHandle::new_swarm(
                    member_id.as_str(),
                    "execute",
                    "survive restart",
                    dummy_tx(),
                    token.clone(),
                    None,
                )
                .with_runtime_root(root.path()),
            );
            registry.set_status(member_id.as_str(), live);
            members.push((member_id, expected, token));
        }

        assert_eq!(registry.shutdown_all(), 3);
        assert!(registry.list().is_empty());
        for (member_id, expected, token) in members {
            assert!(token.is_cancelled());
            assert_eq!(
                store.get_member(&member_id).unwrap().unwrap().state,
                expected
            );
        }
    }

    // ── Phase 3 small fix: unique-prefix id resolution ──

    #[test]
    fn resolve_exact_match() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_swarm(
            "abc-12345-full",
            "execute",
            "work",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        let result = reg.resolve_member_id("abc-12345-full");
        assert_eq!(result, Ok("abc-12345-full".into()));
    }

    #[test]
    fn resolve_unique_prefix() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_swarm(
            "abc-12345-full",
            "execute",
            "work",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        reg.insert(MemberHandle::new_swarm(
            "def-67890-other",
            "explore",
            "look",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        let result = reg.resolve_member_id("abc-1");
        assert_eq!(result, Ok("abc-12345-full".into()));
    }

    #[test]
    fn resolve_ambiguous_prefix_lists_candidates() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_swarm(
            "abc-11111",
            "execute",
            "work",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        reg.insert(MemberHandle::new_swarm(
            "abc-22222",
            "explore",
            "look",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        let result = reg.resolve_member_id("abc-");
        assert!(result.is_err(), "ambiguous prefix must error");
        let err = result.unwrap_err();
        assert!(err.contains("abc-11111"), "must list candidates: {err}");
        assert!(err.contains("abc-22222"), "must list candidates: {err}");
    }

    #[test]
    fn resolve_unknown_id() {
        let reg = SwarmRegistry::new();
        reg.insert(MemberHandle::new_swarm(
            "abc-12345",
            "execute",
            "work",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        let result = reg.resolve_member_id("zzz-99999");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("no reachable"));
    }

    /// The leak: one map entry per conversation the process ever answered, and
    /// nothing ever took them out. A host that runs for weeks grows without
    /// bound. Closing a coordinator leaves nothing behind.
    #[test]
    fn closing_one_hundred_coordinators_leaves_no_entries() {
        let mut registries = SessionRegistries::default();
        for index in 0..100 {
            let session = format!("lote109-closed-{index}");
            let registry = registries.registry_for(&session);
            registry.insert(MemberHandle::new_swarm(
                &format!("lote109-member-{index}"),
                "execute",
                "task",
                dummy_tx(),
                CancellationToken::new(),
                None,
            ));
            assert_eq!(registry.close_all(), 1);
            assert!(
                registries.forget_if_empty(&session),
                "a coordinator with no members left must be forgotten"
            );
        }
        assert!(
            registries.is_empty(),
            "the map must be empty once every coordinator closed: {} entries left",
            registries.len()
        );
    }

    /// The other half: an entry whose swarm is still alive is not garbage. Its
    /// members answer on a channel the map's `Arc` is what keeps reachable.
    #[test]
    fn a_coordinator_with_a_live_member_keeps_its_entry() {
        let mut registries = SessionRegistries::default();
        let session = "lote109-live-coordinator";
        let registry = registries.registry_for(session);
        registry.insert(MemberHandle::new_swarm(
            "lote109-live-member",
            "execute",
            "task",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        assert!(
            !registries.forget_if_empty(session),
            "a live member keeps its coordinator's entry"
        );
        assert_eq!(registries.len(), 1);

        // Idle is alive too: the member waits for its next order.
        registry.mark_idle("lote109-live-member");
        assert!(!registries.forget_if_empty(session));
        assert_eq!(registries.len(), 1);

        registry.close("lote109-live-member");
        assert!(registries.forget_if_empty(session));
        assert!(registries.is_empty());
    }

    /// The same two cases through the process-global map, which is what the
    /// hosts actually call.
    #[test]
    fn the_global_map_forgets_closed_coordinators_and_keeps_live_ones() {
        let _guard = crate::test_support::blazer_home_guard();
        for index in 0..100 {
            let session = format!("lote109-global-{index}");
            let registry = registry_for_session(&session);
            registry.insert(MemberHandle::new_swarm(
                &format!("lote109-global-member-{index}"),
                "execute",
                "task",
                dummy_tx(),
                CancellationToken::new(),
                None,
            ));
        }
        for index in 0..100 {
            let session = format!("lote109-global-{index}");
            assert_eq!(
                close_session_members(&session),
                1,
                "the hand stop closes the member"
            );
            assert!(
                !session_has_registry(&session),
                "a coordinator that closed is gone from the process map"
            );
        }

        // A coordinator with a member alive survives the hand stop of another.
        let live = registry_for_session("lote109-global-live");
        live.insert(MemberHandle::new_swarm(
            "lote109-global-live-member",
            "execute",
            "task",
            dummy_tx(),
            CancellationToken::new(),
            None,
        ));
        assert_eq!(close_session_members("lote109-global-closed"), 0);
        assert!(
            session_has_registry("lote109-global-live"),
            "closing one coordinator must not drop another one's entry"
        );
        live.close_all();
        assert!(forget_session("lote109-global-live"));
        assert!(!session_has_registry("lote109-global-live"));
    }
}
