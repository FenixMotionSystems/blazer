//! llama-server slot positions, per provider.
//!
//! llama.cpp serves `-np N` slots and, handed a request with no `id_slot`,
//! gives it the slot used least recently. That is not the same as giving it the
//! cheapest one: on 2026-11-27 a stray 735-token request (a title, most
//! likely) landed in the slot holding an agent's 43k-token cache and flattened
//! it, while the other slot held 893 tokens. Re-reading a conversation of that
//! size costs minutes; keeping it in its slot costs seconds.
//!
//! So a provider may declare which slots exist (`agentSlots`, `auxSlot` in
//! providers.json) and this module does the bookkeeping: a conversation comes
//! back to the slot it already has, a new one takes the main slot nobody is
//! using — or the one whose conversation has been idle longest, whose cache is
//! written to disk first when the provider asked for that — and a conversation
//! that finds every main slot working waits in the queue.
//!
//! The two kinds of slot are not interchangeable (lote 198, decision 21 of
//! 10-12). The main slots are the big ones and they are Blazer's: a
//! conversation and a swarm sub-agent's turn — a conversation with its own
//! history, which will be resumed — always take one of those and never the aux
//! slot, because a conversation does not fit in a slot sized for a title (100k
//! against 450k in the box this was written for), and one of its two caches
//! would be thrown away going in and again coming out. The aux slot is for the
//! loose work that is made and thrown away: a title, a recap, the web filter,
//! an image analysis, a goal check, a skill reflection, the mail. A provider
//! that declares no main slot keeps exactly the behaviour it had.
//!
//! It lives in `blazer-common` and not in `blazer-server` because both
//! surfaces own llama.cpp providers: the server relays for the TUI in server
//! mode, and the TUI talks to the endpoint itself in direct mode. The
//! scheduler of a provider has to outlive a turn and be shared by every
//! conversation using it, so it belongs to whoever resolves the provider in
//! that process — `BackendManager` there, `app_slots` here.
//!
//! With `slotCacheToDisk` on, a conversation that leaves its slot has its KV
//! cache saved first (`POST /slots/{id}?action=save`) and a conversation coming
//! back has its file restored, so the move costs seconds instead of a full
//! re-read (measured 27-11 at 30k: 3.5 s to save, 3.3 s to restore, 61 s to
//! re-read). The instructions every new chat starts with are kept the same way
//! (see `opening`).
//!
//! Nothing here runs unless the provider declares slots: with no agent slots
//! and no aux slot no wrapper is built, and every request stays exactly what
//! it was before.

mod opening;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::llm::{CallKind, ChatInput, LlmHealth, LlmProvider, StreamEvent};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// How long a conversation waits for a slot before giving up. A turn
/// legitimately holds a slot for minutes (a local model reading 100k and then
/// writing a long answer), so this is generous on purpose: it bounds a queue
/// that will never clear, it does not hurry anybody.
pub const DEFAULT_SLOT_WAIT: Duration = Duration::from_secs(900);

/// Disk ceiling for the saved caches, when the provider does not say.
pub const DEFAULT_SLOT_CACHE_MAX_GB: u32 = 10;

/// The slots one provider has reserved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotConfig {
    pub agent_slots: Vec<u32>,
    pub aux_slot: Option<u32>,
    pub cache_to_disk: bool,
    pub cache_max_gb: u32,
    pub wait: Duration,
}

impl SlotConfig {
    pub fn new(agent_slots: Vec<u32>, aux_slot: Option<u32>) -> Self {
        Self {
            agent_slots,
            aux_slot,
            cache_to_disk: false,
            cache_max_gb: DEFAULT_SLOT_CACHE_MAX_GB,
            wait: DEFAULT_SLOT_WAIT,
        }
    }

    pub fn with_disk_cache(mut self, enabled: bool, max_gb: Option<u32>) -> Self {
        self.cache_to_disk = enabled;
        self.cache_max_gb = max_gb.unwrap_or(DEFAULT_SLOT_CACHE_MAX_GB).max(1);
        self
    }

    pub fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
    }

    /// Neither agent slots nor an aux slot: no slot logic applies at all.
    pub fn is_empty(&self) -> bool {
        self.agent_slots.is_empty() && self.aux_slot.is_none()
    }

    pub fn cache_max_bytes(&self) -> u64 {
        u64::from(self.cache_max_gb) * 1_000_000_000
    }
}

/// The key a conversation is known by, for the model it runs.
///
/// A model variant — a LoRA, say — is a different KV state in llama-server, so
/// it is a different occupant of a slot: `conv-a` and `conv-a#qwen4+lora` are
/// two keys, and each keeps its own cache, in memory and on disk.
pub fn slot_key(session: &str, adapter: Option<&str>) -> String {
    match adapter.map(str::trim).filter(|adapter| !adapter.is_empty()) {
        Some(adapter) => format!("{session}#{adapter}"),
        None => session.to_string(),
    }
}

/// The conversation a slot key belongs to: `conv-a#qwen4+lora` → `conv-a`.
///
/// The key carries the model ([`slot_key`]); the surfaces, the saved cache and
/// the person all speak of the conversation.
pub fn conversation_of(key: &str) -> &str {
    key.split_once('#').map(|(session, _)| session).unwrap_or(key)
}

/// The `POST /slots/{id}?action=…` endpoint, at the server ROOT: providers are
/// configured with `/v1`, but `/slots` is not under it.
pub fn slots_url(base_url: &str, slot: u32, action: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    format!(
        "{}/slots/{}?action={}",
        root.trim_end_matches('/'),
        slot,
        action
    )
}

/// The name of a file Blazer asks llama-server to write: `memory-3`,
/// `opening-0`.
///
/// Only `[A-Za-z0-9-]` survives — stricter than llama-server's own check (it
/// refuses separators, `..` and spaces) — and the provider hash keeps two
/// providers' files apart.
pub fn cache_file_name(provider_id: &str, name: &str) -> String {
    let provider = short_hash(provider_id);
    let name: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    format!("blazer-{provider}-{name}.bin")
}

/// The file a conversation's cache goes to, by number and not by session.
///
/// llama-server cannot delete a file, only write over one. Named after the
/// session, every conversation left its own behind for good: 45 GB of them
/// filled a disk on 24-12 under a ceiling of 10. A number is used again, by the
/// next save and after a restart too.
fn memory_file_name(provider_id: &str, file: usize) -> String {
    cache_file_name(provider_id, &format!("memory-{file}"))
}

fn short_hash(value: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(value.as_bytes());
    digest[..4].iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone)]
struct DiskEntry {
    /// The session the file belongs to — the id, never its content.
    session: String,
    /// The number of the file it is in (`memory_file_name`).
    file: usize,
    /// Bytes, when they are known. llama-server does not report a saved
    /// cache's size outside the `n_written` of the save response, so these are
    /// usually unknown and the entry budget below is what bounds the disk.
    bytes: Option<u64>,
}

#[derive(Debug, Default)]
struct SlotState {
    /// Agent slot → the conversation it is assigned to. An assignment survives
    /// between turns (that is the whole point); `busy` says whether it is
    /// serving one right now.
    holders: HashMap<u32, String>,
    /// Conversations currently running in each slot. A count, not a flag: two
    /// turns of one conversation legitimately share its slot.
    busy: HashMap<u32, usize>,
    /// Slot → when it last served a request, to pick the idlest holder.
    last_used: HashMap<u32, Instant>,
    /// Conversations that moved out of a slot: the slot they came from, so
    /// coming back prefers it.
    anchor: HashMap<String, u32>,
    /// The conversations queued right now, oldest request first. Kept by id
    /// because the surfaces say "this one is queued", not "one is queued".
    waiting: Vec<String>,
    /// Saved caches, the one written or restored longest ago first.
    disk: Vec<DiskEntry>,
    /// Files whose cache was forgotten, with their size: still on disk, and
    /// the first ones to be written over.
    stale: Vec<(usize, u64)>,
    /// How many file numbers have been handed out.
    files: usize,
    /// The instructions new conversations start with, kept already read.
    openings: opening::Openings,
}

/// The bookkeeping for one provider's slots. One per provider, shared by every
/// surface (the relay, the web chat, the coder) so two of them cannot hand one
/// conversation to different slots.
#[derive(Debug)]
pub struct SlotScheduler {
    provider_id: String,
    config: SlotConfig,
    state: Mutex<SlotState>,
    /// A slot came free: wake the waiters instead of making them poll.
    wake: tokio::sync::Notify,
    /// The endpoint refused an `id_slot` this provider declared. Set once, by
    /// [`SlotScheduler::note_refusal`]: from then on nothing is pinned here,
    /// because a slot that does not exist costs a request every time it is
    /// tried and the answers come back unpinned either way.
    pinning_off: std::sync::atomic::AtomicBool,
}

/// A reserved slot. Dropping it frees the slot and wakes the next in line,
/// which is what makes a stopped turn or a closed tab give its slot back
/// instead of leaking it.
#[derive(Debug)]
pub struct SlotLease {
    scheduler: Arc<SlotScheduler>,
    slot: u32,
    session: Option<String>,
}

impl SlotLease {
    pub fn slot(&self) -> u32 {
        self.slot
    }

    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }
}

impl Drop for SlotLease {
    fn drop(&mut self) {
        let Ok(mut state) = self.scheduler.state.lock() else {
            return;
        };
        if let Some(count) = state.busy.get_mut(&self.slot) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.busy.remove(&self.slot);
            }
        }
        state.last_used.insert(self.slot, Instant::now());
        drop(state);
        self.scheduler.wake.notify_waiters();
    }
}

/// Why a request could not get a slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotError {
    /// Every agent slot stayed busy for longer than the configured wait.
    Timeout { waited: Duration, slots: usize },
}

impl std::fmt::Display for SlotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout { waited, slots } => write!(
                f,
                "los {slots} huecos del modelo local están ocupados y esta petición esperó {} s; \
                 all {slots} local model slots stayed busy and this request waited {} s",
                waited.as_secs(),
                waited.as_secs()
            ),
        }
    }
}

/// What has to happen around a slot change, in this order: save the
/// conversation leaving the slot, then restore the one arriving.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlotHandover {
    pub save: Option<CacheMove>,
    pub restore: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheMove {
    pub slot: u32,
    pub session: String,
}

impl SlotScheduler {
    pub fn new(provider_id: impl Into<String>, config: SlotConfig) -> Arc<Self> {
        Arc::new(Self {
            provider_id: provider_id.into(),
            config,
            state: Mutex::new(SlotState::default()),
            wake: tokio::sync::Notify::new(),
            pinning_off: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn config(&self) -> &SlotConfig {
        &self.config
    }

    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    /// Take a slot for this request.
    ///
    /// A conversation's own slot is an *affinity*, not a lock: two turns of the
    /// same conversation in flight both go to its slot, because moving either
    /// would throw the cache away.
    pub async fn acquire(
        self: &Arc<Self>,
        session: Option<&str>,
        kind: CallKind,
        cancel: &CancellationToken,
    ) -> Result<(Option<SlotLease>, SlotHandover), SlotError> {
        self.acquire_in(session, kind, None, cancel).await
    }

    /// [`Self::acquire`] for a request that runs a model variant — a LoRA
    /// switched on per request, say.
    ///
    /// llama-server keeps one KV cache per slot, and a request asking for an
    /// adapter the slot did not last serve throws that cache away. So a variant
    /// of a conversation asks for a slot of its own, in this order:
    ///
    ///   1. the slot it already has (its own assignment, or where it was);
    ///   2. a main slot nobody holds and nobody is using — no conversation is
    ///      displaced for it;
    ///   3. the slot the conversation itself holds, sharing it: nobody is
    ///      displaced, and the switch costs that slot its cache (the parameter
    ///      the docs call out);
    ///   4. everything a conversation does: the least recently used main slot,
    ///      or the queue.
    ///
    /// The model without the adapter is a slot apart too: `qwen4-35b-a3b` and
    /// `qwen4-35b-a3b+lora` in the same conversation keep two caches while two
    /// slots are free, which is exactly what comparing them needs.
    pub async fn acquire_in(
        self: &Arc<Self>,
        session: Option<&str>,
        kind: CallKind,
        adapter: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<(Option<SlotLease>, SlotHandover), SlotError> {
        // Everything below keys a conversation by the model it runs: the cache
        // file name comes from that key too, so two adapters of one
        // conversation never overwrite each other's saved memory.
        let conversation = session.map(str::to_string);
        let session = session.map(|session| slot_key(session, adapter));

        // A provider whose slots the endpoint refused is not pinned at all:
        // every request leaves `id_slot` out and llama.cpp chooses, which is
        // the behaviour of a provider that declared nothing.
        if self.pinning_disabled() {
            return Ok((None, SlotHandover::default()));
        }

        // Loose work goes to the background slot when one is declared, taken
        // straight away even while its last request runs: it is throwaway by
        // design, llama.cpp queues the second request in the same slot, and
        // nothing worth keeping is there.
        //
        // With no background slot declared, a one-shot is NOT pinned at all —
        // the behaviour of every provider before slot positions existed.
        // Pinning it to a main slot is exactly what flattened the 43k cache on
        // 27-11.
        if kind == CallKind::Aux {
            let Some(aux) = self.config.aux_slot else {
                return Ok((None, SlotHandover::default()));
            };
            return Ok((Some(self.ride(aux, None)), SlotHandover::default()));
        }

        // Work of the background — a swarm sub-agent's turn — is a conversation
        // with its own history, and it is resumed: it takes a main slot of its
        // own and keeps it, exactly like the one a person is reading (lote
        // 198). Only a provider that declares no main slot has nowhere else to
        // go, and there it shares the background one as it always did.
        if kind == CallKind::Background && self.config.agent_slots.is_empty() {
            if let Some(aux) = self.config.aux_slot {
                return Ok((Some(self.ride(aux, None)), SlotHandover::default()));
            }
        }

        if let Some(session) = session.as_deref() {
            if let Some((slot, handover)) = self.reserve_own(session) {
                return Ok((
                    Some(SlotLease {
                        scheduler: Arc::clone(self),
                        slot,
                        session: Some(session.to_string()),
                    }),
                    handover,
                ));
            }
        }

        // A variant that has no slot yet takes one nobody is using, before any
        // conversation's cache is at stake (2). When every main slot is held it
        // rides the conversation's own slot instead (3), paying that slot's
        // cache rather than someone else's: nothing is displaced either way.
        if adapter.is_some() {
            if let Some(session) = session.as_deref() {
                if let Some((slot, handover)) = self.take_unheld_agent_slot(session) {
                    return Ok((
                        Some(SlotLease {
                            scheduler: Arc::clone(self),
                            slot,
                            session: Some(session.to_string()),
                        }),
                        handover,
                    ));
                }
            }
            if let Some(slot) = conversation.as_deref().and_then(|id| self.holder_of(id)) {
                tracing::debug!(
                    provider = %self.provider_id,
                    slot,
                    session = session.as_deref().unwrap_or(""),
                    "no free slot for this model variant: it shares the conversation's slot, \
                     and that slot's cache is re-read"
                );
                return Ok((Some(self.ride(slot, session.clone())), SlotHandover::default()));
            }
        }

        let started = Instant::now();
        // The main slots are the first choice, and a conversation only queues
        // once they are all working AND there is nowhere else to go.
        if let Some((slot, handover)) = self.take_agent_slot(session.as_deref()) {
            return Ok((
                Some(SlotLease {
                    scheduler: Arc::clone(self),
                    slot,
                    session,
                }),
                handover,
            ));
        }
        // A provider that declares no main slot is the only one where a
        // conversation may still land on the background one: there is nowhere
        // else to go, and that is the behaviour it had before lote 198. With
        // main slots declared it never does — the background slot is the small
        // one, a conversation does not fit in it, and its cache would be lost
        // on the way in and again on the way out — so it queues instead.
        if self.config.agent_slots.is_empty() {
            if let Some(aux) = self.config.aux_slot {
                tracing::debug!(
                    provider = %self.provider_id,
                    slot = aux,
                    session = session.as_deref().unwrap_or(""),
                    "this provider declares no main slot: the request runs in the aux one"
                );
                return Ok((Some(self.ride(aux, None)), SlotHandover::default()));
            }
        }

        self.join_queue(session.as_deref());
        let taken = loop {
            if let Some(taken) = self.take_agent_slot(session.as_deref()) {
                break Some(taken);
            }
            if cancel.is_cancelled() {
                break None;
            }
            let remaining = self.config.wait.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                break None;
            }
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(remaining.min(Duration::from_millis(500))) => {}
                _ = cancel.cancelled() => {}
            }
        };
        self.leave_queue(session.as_deref());

        match taken {
            Some((slot, handover)) => Ok((
                Some(SlotLease {
                    scheduler: Arc::clone(self),
                    slot,
                    session,
                }),
                handover,
            )),
            None => Err(SlotError::Timeout {
                waited: started.elapsed(),
                slots: self.config.agent_slots.len(),
            }),
        }
    }

    /// A lease on a slot this request only rides in: it counts as busy while
    /// the request runs and it holds no assignment, so the conversation it
    /// belongs to (if any) keeps whatever main slot it had.
    fn ride(self: &Arc<Self>, slot: u32, session: Option<String>) -> SlotLease {
        self.enter(slot);
        SlotLease {
            scheduler: Arc::clone(self),
            slot,
            session,
        }
    }

    fn enter(&self, slot: u32) {
        if let Ok(mut state) = self.state.lock() {
            *state.busy.entry(slot).or_insert(0) += 1;
            state.last_used.insert(slot, Instant::now());
        }
    }

    fn join_queue(&self, session: Option<&str>) {
        if let (Ok(mut state), Some(session)) = (self.state.lock(), session) {
            state.waiting.push(session.to_string());
        }
    }

    fn leave_queue(&self, session: Option<&str>) {
        if let (Ok(mut state), Some(session)) = (self.state.lock(), session) {
            if let Some(position) = state.waiting.iter().position(|id| id == session) {
                state.waiting.remove(position);
            }
        }
    }

    /// The slot a conversation is assigned to right now, if any.
    fn holder_of(&self, session: &str) -> Option<u32> {
        let state = self.state.lock().ok()?;
        state
            .holders
            .iter()
            .find(|(_, held)| held.as_str() == session)
            .map(|(slot, _)| *slot)
    }

    /// A main slot nobody holds and nobody is using, taken for `session` —
    /// without displacing anybody. `None` when every main slot is held or busy.
    fn take_unheld_agent_slot(&self, session: &str) -> Option<(u32, SlotHandover)> {
        let mut state = self.state.lock().ok()?;
        let slot = self
            .config
            .agent_slots
            .iter()
            .copied()
            .find(|slot| !state.busy.contains_key(slot) && !state.holders.contains_key(slot))?;
        let restore = self
            .config
            .cache_to_disk
            .then(|| self.file_to_restore(&mut state, session))
            .flatten();
        state.holders.insert(slot, session.to_string());
        *state.busy.entry(slot).or_insert(0) += 1;
        state.last_used.insert(slot, Instant::now());
        Some((
            slot,
            SlotHandover {
                save: None,
                restore,
            },
        ))
    }

    /// The slot a conversation already has (its assignment, or where it last
    /// was), when it is free to return to it.
    fn reserve_own(&self, session: &str) -> Option<(u32, SlotHandover)> {
        let mut state = self.state.lock().ok()?;
        let own = state
            .holders
            .iter()
            .find(|(_, held)| held.as_str() == session)
            .map(|(slot, _)| *slot)
            .or_else(|| state.anchor.get(session).copied())?;
        if !self.config.agent_slots.contains(&own) {
            return None;
        }
        match state.holders.get(&own) {
            // Its own turn is still running: the new one queues behind it in
            // the same slot, which is what keeps the cache warm.
            Some(held) if held.as_str() == session => {}
            // Somebody else took it: this conversation waits for a free slot
            // like anybody else.
            Some(_) => return None,
            // Nobody holds it: welcome back.
            None => {
                state.holders.insert(own, session.to_string());
            }
        }
        // Coming back into a slot whose memory is on disk: bring it back
        // instead of paying a full re-read. A slot that is still serving this
        // conversation has its memory in the GPU already.
        let restore = if !state.busy.contains_key(&own) && self.config.cache_to_disk {
            self.file_to_restore(&mut state, session)
        } else {
            None
        };
        *state.busy.entry(own).or_insert(0) += 1;
        state.last_used.insert(own, Instant::now());
        Some((
            own,
            SlotHandover {
                save: None,
                restore,
            },
        ))
    }

    /// The first agent slot nobody is using: an unassigned one first, else the
    /// slot whose conversation has been idle longest.
    fn take_agent_slot(&self, session: Option<&str>) -> Option<(u32, SlotHandover)> {
        let mut state = self.state.lock().ok()?;
        let slot = self
            .config
            .agent_slots
            .iter()
            .copied()
            .filter(|slot| !state.busy.contains_key(slot))
            .min_by_key(|slot| {
                // An unheld slot first; between two held ones, the idle
                // longest goes — that is the conversation whose cache is the
                // least likely to be wanted right now.
                let unheld = !state.holders.contains_key(slot);
                let idle_for = state
                    .last_used
                    .get(slot)
                    .map(|at| at.elapsed())
                    .unwrap_or(Duration::MAX);
                (if unheld { 0 } else { 1 }, std::cmp::Reverse(idle_for))
            })?;

        let mut handover = SlotHandover::default();
        // The conversation leaving the slot is parked, not forgotten: it keeps
        // the slot as its anchor, and its memory is saved first when the
        // provider asked for that.
        if let Some(previous) = state.holders.remove(&slot) {
            if Some(previous.as_str()) != session {
                state.anchor.insert(previous.clone(), slot);
                if self.config.cache_to_disk {
                    handover.save = Some(CacheMove {
                        slot,
                        session: previous,
                    });
                }
            } else {
                // Its own slot, handed back after a race: nothing moves.
                state.holders.insert(slot, previous);
            }
        }
        if let Some(session) = session {
            state.holders.insert(slot, session.to_string());
            if self.config.cache_to_disk {
                handover.restore = self.file_to_restore(&mut state, session);
            }
        }
        *state.busy.entry(slot).or_insert(0) += 1;
        state.last_used.insert(slot, Instant::now());
        Some((slot, handover))
    }

    /// The file holding a conversation's cache, when there is one. It becomes
    /// the last to be forgotten: it is about to be read.
    fn file_to_restore(&self, state: &mut SlotState, session: &str) -> Option<String> {
        let position = state.disk.iter().position(|entry| entry.session == session)?;
        let entry = state.disk.remove(position);
        let file = entry.file;
        state.disk.push(entry);
        Some(memory_file_name(&self.provider_id, file))
    }

    /// The file the next save of `session` goes to: its own, else the largest
    /// forgotten one, else a new number. Until the save ends nobody else gets
    /// it and nothing can be restored from it, so every claim is followed by
    /// [`Self::note_cache_saved`] or [`Self::note_cache_failed`].
    fn claim_cache_file(&self, session: &str) -> Option<usize> {
        let mut state = self.state.lock().ok()?;
        if let Some(position) = state.disk.iter().position(|entry| entry.session == session) {
            return Some(state.disk.remove(position).file);
        }
        let largest = (0..state.stale.len()).max_by_key(|at| state.stale[*at].1);
        if let Some(at) = largest {
            return Some(state.stale.swap_remove(at).0);
        }
        state.files += 1;
        Some(state.files - 1)
    }

    /// The save did not work: whatever is in the file is no use to anybody.
    fn note_cache_failed(&self, file: usize) {
        if let Ok(mut state) = self.state.lock() {
            state.stale.push((file, 0));
        }
    }

    /// Record that a conversation's cache was written, and forget the oldest
    /// ones until the ceiling is met again.
    ///
    /// llama-server can save, restore and erase a slot, but has no endpoint to
    /// delete a saved file (checked against the server source, 27-11), so a
    /// forgotten cache keeps its place on disk until the next saves write over
    /// it: the disk holds the ceiling plus what was forgotten last. The
    /// size comes from the save's own `n_written` (`slot_save`); when a save
    /// does not say it, the ceiling falls back to counting entries. So the
    /// ceiling governs what the scheduler keeps and will restore: by bytes when
    /// every size is known, and by a budget of entries — three per agent slot,
    /// because a 100k-token cache is roughly 2.8 GB and the default ceiling is
    /// 10 — when one is not. The newest is never forgotten: it is the one about
    /// to be restored.
    fn note_cache_saved(&self, session: &str, file: usize, bytes: Option<u64>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        // Two saves of one conversation at once: the one that ends last stays.
        if let Some(position) = state.disk.iter().position(|entry| entry.session == session) {
            let older = state.disk.remove(position);
            state.stale.push((older.file, older.bytes.unwrap_or(0)));
        }
        state.disk.push(DiskEntry {
            session: session.to_string(),
            file,
            bytes,
        });
        let total =
            |state: &SlotState| -> u64 { state.disk.iter().filter_map(|entry| entry.bytes).sum() };
        let over_ceiling = |state: &SlotState| -> bool {
            if state.disk.len() <= 1 {
                return false;
            }
            if state.disk.iter().all(|entry| entry.bytes.is_some()) {
                total(state) > self.config.cache_max_bytes()
            } else {
                state.disk.len() > self.max_disk_entries()
            }
        };
        while over_ceiling(&state) {
            let forgotten = state.disk.remove(0);
            state.stale.push((forgotten.file, forgotten.bytes.unwrap_or(0)));
        }
    }

    /// What to do with the instructions of a request about to run in `slot`.
    /// Nothing without the disk, and nothing in the aux slot: the loose work
    /// that runs there has none worth keeping.
    fn plan_opening(
        &self,
        slot: u32,
        opening: Option<&opening::Opening>,
    ) -> opening::OpeningPlan {
        if !self.config.cache_to_disk || !self.config.agent_slots.contains(&slot) {
            return opening::OpeningPlan::default();
        }
        self.state
            .lock()
            .map(|mut state| state.openings.plan(slot, opening))
            .unwrap_or_default()
    }

    fn with_openings<T>(&self, work: impl FnOnce(&mut opening::Openings) -> T) -> Option<T> {
        self.state.lock().ok().map(|mut state| work(&mut state.openings))
    }

    /// How many unknown-size caches may be kept: three per agent slot.
    fn max_disk_entries(&self) -> usize {
        self.config.agent_slots.len().max(1) * 3
    }

    /// Who holds each agent slot and how many wait. For the tests and the
    /// `GET /api/backend` view.
    pub fn snapshot(&self) -> (HashMap<u32, String>, usize) {
        let Ok(state) = self.state.lock() else {
            return (HashMap::new(), 0);
        };
        (state.holders.clone(), state.waiting.len())
    }

    /// The endpoint refused a slot this provider declared — an `id_slot` the
    /// server does not have, or a server that will not take one at all.
    ///
    /// Pinning stops here, for the life of the process, and the warning is
    /// printed once: the requests still run (llama.cpp chooses a slot, as it
    /// did before any of this existed), and a config file naming slots the
    /// server does not have costs one refused request instead of one per turn.
    pub fn note_refusal(&self, slot: u32, reason: &str) {
        use std::sync::atomic::Ordering;
        if self.pinning_off.swap(true, Ordering::SeqCst) {
            return;
        }
        tracing::warn!(
            provider = %self.provider_id,
            slot,
            reason,
            "llama-server refused id_slot: this provider stops pinning slots and goes on without them"
        );
    }

    /// True once the endpoint refused a slot: nothing is pinned here any more.
    pub fn pinning_disabled(&self) -> bool {
        self.pinning_off.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The sessions whose caches are on disk, oldest first.
    pub fn cached_sessions(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|state| state.disk.iter().map(|e| e.session.clone()).collect())
            .unwrap_or_default()
    }

    /// What `/api/backend` shows for this provider.
    pub fn view(&self) -> SlotSchedulerView {
        let Ok(state) = self.state.lock() else {
            return SlotSchedulerView {
                agent_slots: self.config.agent_slots.clone(),
                aux_slot: self.config.aux_slot,
                cache_to_disk: self.config.cache_to_disk,
                ..Default::default()
            };
        };
        SlotSchedulerView {
            agent_slots: self.config.agent_slots.clone(),
            aux_slot: self.config.aux_slot,
            slots: self
                .config
                .agent_slots
                .iter()
                .map(|slot| SlotView {
                    slot: *slot,
                    // The surfaces ask «is MY conversation queued / in a slot»
                    // and compare against a session id: the model a variant
                    // runs is bookkeeping here, not something a person picks a
                    // conversation by.
                    session: state.holders.get(slot).map(|held| conversation_of(held).to_string()),
                    busy: state.busy.contains_key(slot),
                })
                .collect(),
            waiting: state.waiting.len(),
            waiting_sessions: state
                .waiting
                .iter()
                .map(|key| conversation_of(key).to_string())
                .collect(),
            cache_to_disk: self.config.cache_to_disk,
            cache_bytes: state.disk.iter().filter_map(|entry| entry.bytes).sum(),
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotSchedulerView {
    pub agent_slots: Vec<u32>,
    pub aux_slot: Option<u32>,
    pub slots: Vec<SlotView>,
    /// How many wait, and which conversations they are.
    pub waiting: usize,
    #[serde(default)]
    pub waiting_sessions: Vec<String>,
    pub cache_to_disk: bool,
    pub cache_bytes: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotView {
    pub slot: u32,
    pub session: Option<String>,
    pub busy: bool,
}

/// One llama-server slot action, as it goes on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotAction {
    pub slot: u32,
    pub action: &'static str,
    pub file: String,
}

/// A provider that pins every request to a llama-server slot, according to its
/// scheduler.
pub struct SlotPinnedProvider {
    inner: Arc<dyn LlmProvider>,
    scheduler: Arc<SlotScheduler>,
    base_url: String,
    /// Only for the slot actions: the completions go through `inner`.
    http: reqwest::Client,
    api_key: Option<String>,
}

impl SlotPinnedProvider {
    pub fn new(
        inner: Arc<dyn LlmProvider>,
        scheduler: Arc<SlotScheduler>,
        base_url: &str,
        api_key: Option<String>,
    ) -> Self {
        Self {
            inner,
            scheduler,
            base_url: base_url.to_string(),
            http: crate::llm::provider_client_builder()
                .build()
                .unwrap_or_default(),
            api_key,
        }
    }

    pub fn scheduler(&self) -> &Arc<SlotScheduler> {
        &self.scheduler
    }

    /// `POST /slots/{id}?action=…`. A failure is a warning, never an error: a
    /// cache that could not be moved costs time, and the request still has to
    /// go through.
    async fn slot_action(&self, action: SlotAction) -> bool {
        let url = slots_url(&self.base_url, action.slot, action.action);
        let mut request = self
            .http
            .post(&url)
            .json(&serde_json::json!({ "filename": action.file }));
        if let Some(key) = self.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
            request = request.bearer_auth(key);
        }
        match request.send().await {
            Ok(response) if response.status().is_success() => true,
            Ok(response) => {
                tracing::warn!(
                    slot = action.slot,
                    action = action.action,
                    status = %response.status(),
                    "llama-server refused a slot action; going on without it"
                );
                false
            }
            Err(error) => {
                tracing::warn!(
                    slot = action.slot,
                    action = action.action,
                    %error,
                    "llama-server did not answer a slot action; going on without it"
                );
                false
            }
        }
    }

    /// `POST /slots/{id}?action=save`, and the size it reports.
    ///
    /// The save's answer carries `n_written`, and that is the only place the
    /// size of a cache file is known: without it the ceiling can only count
    /// entries, which is why `slotCacheMaxGb` used to bind nothing (lote 204).
    /// `(saved, bytes)`: a save that worked but did not say still has to be
    /// recorded, or the scheduler would not know the file is there to restore.
    async fn slot_save(&self, slot: u32, file: &str) -> (bool, Option<u64>) {
        let url = slots_url(&self.base_url, slot, "save");
        let mut request = self
            .http
            .post(&url)
            .json(&serde_json::json!({ "filename": file }));
        if let Some(key) = self.api_key.as_deref().filter(|k| !k.trim().is_empty()) {
            request = request.bearer_auth(key);
        }
        match request.send().await {
            Ok(response) if response.status().is_success() => {
                let bytes = response
                    .json::<serde_json::Value>()
                    .await
                    .ok()
                    .and_then(|body| body.get("n_written").and_then(serde_json::Value::as_u64));
                (true, bytes)
            }
            Ok(response) => {
                tracing::warn!(
                    slot,
                    status = %response.status(),
                    "llama-server refused to save a slot's cache; going on without it"
                );
                (false, None)
            }
            Err(error) => {
                tracing::warn!(
                    slot,
                    %error,
                    "llama-server did not answer a slot save; going on without it"
                );
                (false, None)
            }
        }
    }

    /// Load instructions already read into a slot. `false` when the server
    /// could not: the request reads them, and the next save writes them again.
    async fn load_opening(&self, slot: u32, opening: &opening::Opening, file: usize) -> bool {
        let loaded = self
            .slot_action(SlotAction {
                slot,
                action: "restore",
                file: opening::opening_file_name(self.scheduler.provider_id(), file),
            })
            .await;
        if !loaded {
            self.scheduler
                .with_openings(|openings| openings.forget(opening));
        }
        loaded
    }

    /// Keep the instructions a slot has just read for the next new chat.
    async fn save_opening(&self, slot: u32, opening: &opening::Opening) {
        let Some(file) = self.scheduler.with_openings(opening::Openings::claim_file) else {
            return;
        };
        let name = opening::opening_file_name(self.scheduler.provider_id(), file);
        let (saved, _) = self.slot_save(slot, &name).await;
        if saved {
            self.scheduler
                .with_openings(|openings| openings.note_saved(file, opening));
        }
    }

    /// Save the conversation leaving the slot, then restore the one arriving.
    async fn hand_over(&self, lease: &SlotLease, handover: SlotHandover) {
        if let Some(save) = handover.save {
            if let Some(file) = self.scheduler.claim_cache_file(&save.session) {
                let name = memory_file_name(self.scheduler.provider_id(), file);
                let (saved, bytes) = self.slot_save(save.slot, &name).await;
                if saved {
                    // The ceiling is by bytes from here on, and by entry budget
                    // only when the server did not say how big the file is.
                    self.scheduler.note_cache_saved(&save.session, file, bytes);
                } else {
                    self.scheduler.note_cache_failed(file);
                }
            }
        }
        if let Some(file) = handover.restore {
            self.slot_action(SlotAction {
                slot: lease.slot(),
                action: "restore",
                file,
            })
            .await;
        }
    }
}

/// Build the wrapper for a provider around a scheduler the CALLER owns.
///
/// The scheduler is never created here: it has to outlive one request (that is
/// the whole point of a slot), so it belongs to whoever resolves the provider
/// — `BackendManager` — and is handed in. `None` when nothing is reserved, so
/// a provider with no slots keeps its untouched client.
pub fn pinned_provider(
    inner: Arc<dyn LlmProvider>,
    scheduler: Arc<SlotScheduler>,
    base_url: &str,
    api_key: Option<String>,
) -> Option<Arc<SlotPinnedProvider>> {
    if scheduler.config().is_empty() {
        return None;
    }
    Some(Arc::new(SlotPinnedProvider::new(
        inner, scheduler, base_url, api_key,
    )))
}

impl LlmProvider for SlotPinnedProvider {
    fn health(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<LlmHealth>> + Send + '_>>
    {
        self.inner.health()
    }

    fn stream_completion(
        &self,
        input: ChatInput,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent> {
        let (tx, rx) = mpsc::channel(64);
        let session = input.session_id.clone();
        let kind = input.slot_call_kind;
        // Which model this request runs, when it is a variant: asked of the
        // client, which is the one place that knows.
        let adapter = self.inner.variant_id().map(str::to_string);
        let inner = Arc::clone(&self.inner);
        let scheduler = Arc::clone(&self.scheduler);
        let base_url = self.base_url.clone();
        let api_key = self.api_key.clone();
        let http = self.http.clone();
        tokio::spawn(async move {
            // The scheduler reserves the slot; this provider performs the disk
            // work it asks for. The work happens in the task, not in
            // `stream_completion`, because that has to hand back its channel at
            // once like every other provider does.
            let provider = SlotPinnedProvider {
                inner: Arc::clone(&inner),
                scheduler: Arc::clone(&scheduler),
                base_url,
                http,
                api_key,
            };
            let opening = opening::Opening::of(&input, adapter.as_deref());
            let mut plan = opening::OpeningPlan::default();
            let mut loaded = false;
            let lease = match scheduler
                .acquire_in(session.as_deref(), kind, adapter.as_deref(), &cancel)
                .await
            {
                Ok((lease, handover)) => {
                    if let Some(lease) = &lease {
                        let its_own = handover.restore.is_some();
                        provider.hand_over(lease, handover).await;
                        plan = scheduler.plan_opening(lease.slot(), opening.as_ref());
                        // A conversation that brought its own memory back has
                        // the instructions in it.
                        if let (Some(opening), Some(file), false) = (&opening, plan.load, its_own) {
                            loaded = provider.load_opening(lease.slot(), opening, file).await;
                        }
                    }
                    lease
                }
                Err(error) => {
                    let _ = tx
                        .send(StreamEvent::Error {
                            message: error.to_string(),
                        })
                        .await;
                    return;
                }
            };
            let mut input = input;
            let pinned = lease.as_ref().map(SlotLease::slot);
            // No lease (a one-shot with no aux slot): the request leaves
            // `id_slot` out and llama.cpp chooses, exactly as before.
            input.id_slot = pinned;
            let mut inner_rx = inner.stream_completion(input.clone(), cancel.clone());
            // An endpoint that will not take the slot says so before it writes
            // a byte, so the first answer is the one to look at. One retry
            // without `id_slot`, never two: a turn must not be lost to a wrong
            // number in a config file.
            let mut retried = false;
            let mut wrote_something = false;
            let mut reused = None;
            let mut answered = false;
            loop {
                let Some(event) = inner_rx.recv().await else {
                    break;
                };
                if let (StreamEvent::Error { message }, Some(slot), false) =
                    (&event, pinned, wrote_something)
                {
                    if !retried {
                        retried = true;
                        tracing::warn!(
                            slot,
                            %message,
                            "the local model refused the reserved slot: retrying this request without id_slot"
                        );
                        // A message that names the slot is the server telling
                        // us the positions are wrong; a timeout is not, and
                        // must not cost this provider its pinning for good.
                        if message.to_ascii_lowercase().contains("slot") {
                            scheduler.note_refusal(slot, message);
                        }
                        input.id_slot = None;
                        inner_rx = inner.stream_completion(input.clone(), cancel.clone());
                        continue;
                    }
                }
                let terminal =
                    matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
                if let StreamEvent::CacheUsage { read, .. } = &event {
                    reused = *read;
                }
                answered = matches!(event, StreamEvent::Done { .. });
                if !matches!(event, StreamEvent::Error { .. }) {
                    wrote_something = true;
                }
                if tx.send(event).await.is_err() || terminal {
                    break;
                }
            }
            // The answer is already delivered. The slot is still held, so what
            // is saved is these instructions and one short turn, not whatever
            // conversation comes next.
            if let (Some(slot), Some(opening), true, false) =
                (pinned, opening.as_ref(), answered, retried)
            {
                scheduler
                    .with_openings(|openings| openings.answered(slot, opening, loaded, reused));
                if plan.save {
                    provider.save_opening(slot, opening).await;
                }
            }
            drop(lease);
        });
        rx
    }

    fn stream_limits(&self) -> Option<crate::stream_guard::StreamLimits> {
        self.inner.stream_limits()
    }
}

#[cfg(test)]
mod tests;
