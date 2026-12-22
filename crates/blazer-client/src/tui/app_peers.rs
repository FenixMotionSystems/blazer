//! The other sessions of this Blazer, as seen from the TUI.
//!
//! Two jobs, both cheap: keep the process-wide registry in step with the
//! sessions this window has open, and start a turn for a session another agent
//! woke while it was stopped.
//!
//! A message to a session that is working does not come through here: it goes
//! down the turn's own channel and the agent reads it between two tools. What
//! arrives here is the `wake` of a session that had nothing running.
//!
//! The third job is the one a message from another machine needs: with
//! `peers.remote = ask` it is **held**, and the person has to see it and
//! decide. [`App::paint_held_peer_notice`] says on screen that one waits
//! without touching the turn, and [`PeerHeldModal`] is where it is opened,
//! read and accepted or rejected (`/peers`). A rejection is not silence: it
//! goes back to the sender as a peer message that answers the held one.

use super::{App, SubmitKind};
use crate::tui::i18n;
use crate::tui::modals::AppModal;
use crate::tui::theme::Theme;
use blazer_common::remote_session::RemotePeerMessage;
use blazer_core::peer_sessions::{
    PeerHome, PeerMessage, PeerRefusal, PeerRegistration, PeerSend, PeerState, RemoteInbound,
};
use ratatui::Frame;

/// The screen's sentence for a refusal, one catalogue key per reason.
///
/// The core hands the facts and the English its model reads; the person reads
/// this, in the language of the interface (lote 219). A reason nobody has a
/// sentence for says what the core says instead of nothing: a refusal with no
/// words is exactly what this is here to avoid.
pub(crate) fn refusal_text(
    lang: &unic_langid::LanguageIdentifier,
    reason: &PeerRefusal,
) -> String {
    use PeerRefusal::*;
    let say = |key: &str| i18n::t_simple(lang, key).to_string();
    match reason {
        Empty => say("peer-refused-empty"),
        NoLiveSession { target } => i18n::t(lang, "peer-refused-no-live-session", &[("target", target)]).to_string(),
        AmbiguousTarget { target } => {
            i18n::t(lang, "peer-refused-ambiguous", &[("target", target)]).to_string()
        }
        NoLocalSession { target } => {
            i18n::t(lang, "peer-refused-no-local-session", &[("target", target)]).to_string()
        }
        SeveralWithThatName { target } => {
            i18n::t(lang, "peer-refused-several", &[("target", target)]).to_string()
        }
        Itself => say("peer-refused-itself"),
        Disconnected { address } => {
            i18n::t(lang, "peer-refused-disconnected", &[("address", address)]).to_string()
        }
        RemoteOff => say("peer-refused-remote-off"),
        QueueFull { address, max } => i18n::t(
            lang,
            "peer-refused-queue-full",
            &[("address", address), ("max", &max.to_string())],
        )
        .to_string(),
        Gone => say("peer-refused-gone"),
        HeldFull { max } => i18n::t(
            lang,
            "peer-refused-held-full",
            &[("max", &max.to_string())],
        )
        .to_string(),
        NoAnswer { address, why } => i18n::t(
            lang,
            "peer-refused-no-answer",
            &[("address", address), ("why", why)],
        )
        .to_string(),
    }
}

/// How often the sessions other machines offer are asked for. They appear and
/// go with their owners' links, so a handful of seconds is enough and it never
/// runs on the drawing thread.
const OFFERED_REFRESH: std::time::Duration = std::time::Duration::from_secs(15);

/// How long that request waits. A LAN or a tunnel answers in milliseconds, and
/// a server that is away must not keep a task (or the list) hanging.
const OFFERED_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// How often the answers waiting for this window's sessions are asked for.
/// Shorter than the listing: somebody wrote to a person and is waiting on the
/// answer, and a look with nothing waiting is one small GET.
const PEER_INBOX_REFRESH: std::time::Duration = std::time::Duration::from_secs(5);

/// How long that look waits. The same reasoning as the listing: a server that
/// is away fails, it does not hold the frame.
const PEER_INBOX_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// What the person can answer on a held message. The order here is the
/// screen's order, and the one a stray Enter lands on is the one that lets
/// nothing in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerHeldChoice {
    /// It enters the conversation as a message of that peer, marked as such.
    Accept,
    /// It is dropped, and the sender is told.
    Reject,
}

impl PeerHeldChoice {
    pub const ALL: [PeerHeldChoice; 2] = [PeerHeldChoice::Accept, PeerHeldChoice::Reject];

    /// The row the screen opens on: the answer that lets nothing in.
    pub const DEFAULT: PeerHeldChoice = PeerHeldChoice::Reject;

    pub fn index(self) -> usize {
        PeerHeldChoice::ALL
            .iter()
            .position(|choice| *choice == self)
            .unwrap_or(1)
    }
}

/// One message from another machine, waiting for the person's yes: who wrote
/// it, where from, which session here it is for, and what it says.
#[derive(Clone, Debug)]
pub struct PeerHeldModal {
    /// The held message's id: what the answer names.
    pub id: String,
    /// `machine/session`, the sender's address.
    pub from: String,
    /// The session here it is addressed to, by the name it answers to.
    pub session: String,
    pub text: String,
    pub selected: usize,
    /// How many others wait behind this one.
    pub waiting: usize,
}

/// A peer message as the server's relay carries it: the id travels, so the
/// destination's duplicate guard sees the same message twice as one and an
/// answer can name it.
pub(crate) fn relayed_message(message: &PeerMessage) -> RemotePeerMessage {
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

/// A message that answers a held one, on its way back to the sender.
#[derive(Clone, Debug)]
pub(crate) struct PeerReply {
    /// The sender's session id on its own machine: where the answer goes.
    pub to: String,
    /// Its address (`machine/session`), for the line that says what happened.
    pub from: String,
    pub body: serde_json::Value,
}

/// What the server did with an answer on its way back.
#[derive(Clone, Debug)]
pub(crate) struct PeerReplyOutcome {
    pub to: String,
    pub from: String,
    pub result: Result<(), String>,
}

/// The body that tells a sender its message was rejected.
///
/// A peer message, not a receipt frame: it answers the held one (`reply_to`),
/// travels the route that brought it, and the sender reads it under the same
/// rules as any other peer message — its own `peers.remote` included. Pure, so
/// the payload is pinned by a test and not by what happens to arrive.
pub(crate) fn rejection_reply(message: &PeerMessage, text: &str) -> serde_json::Value {
    serde_json::json!({
        "to": message.from_id,
        "from": message.to,
        "from_id": message.to_id,
        "text": text,
        "reply_to": message.id,
    })
}

impl App {
    /// `[peers] remote` from the client config, read once at startup: what
    /// this client does with a message from a session on another machine. A
    /// file that cannot be read, or a value this build does not know, keeps
    /// asking — the answer that moves nothing without the person. A file with
    /// nothing said about it is the factory answer: `allow` (decided 11-12).
    pub(super) fn peers_remote_policy() -> RemoteInbound {
        crate::tui::config_paths::find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<super::models::BlazerClientToml>(&content).ok())
            .map(|config| Self::peers_remote_in(&config))
            .unwrap_or_default()
    }

    /// The policy a parsed config names. Split from the file read so the three
    /// answers and the typo rule are pinned without touching a real file.
    pub(super) fn peers_remote_in(config: &super::models::BlazerClientToml) -> RemoteInbound {
        RemoteInbound::from_setting(
            config
                .peers
                .as_ref()
                .and_then(|peers| peers.remote.as_deref()),
        )
    }

    /// A message from a session on another machine, handed over by the
    /// server's relay. The client's `peers.remote` decides: `off` refuses it,
    /// `ask` holds it for the person and `allow` delivers it like a local one.
    ///
    /// Held is not silent: [`App::paint_held_peer_notice`] says on screen that one
    /// waits, and `/peers` opens it to say yes or no. What waits is capped by
    /// the registry, never dropped on the floor, and never enters without the
    /// person.
    pub(super) fn receive_remote_peer(
        &mut self,
        session_id: &str,
        message: RemotePeerMessage,
    ) -> PeerSend {
        let from = message.from.clone();
        let sender_id = message.from_id.clone();
        // `off` is a refusal, not silence: this machine owes the sender an
        // answer that says why, on its way back by the route that brought the
        // message. The registry composes it; the post below takes it out.
        let refusal = self.session_peers.remote_refusal(
            session_id,
            &message,
            &blazer_core::peer_sessions::off_refusal_text(&self.session_label(session_id)),
        );
        let outcome = self.session_peers.receive_remote(session_id, message);
        match &outcome {
            PeerSend::Held { .. } => {
                tracing::info!(
                    target: "blazer::peers",
                    session = %session_id,
                    %from,
                    "a peer message from another machine is held until the person answers"
                );
                self.paint_held_peer_notice();
            }
            PeerSend::Refused { reason } => tracing::warn!(
                target: "blazer::peers",
                session = %session_id,
                %from,
                reason = ?reason,
                "a peer message from another machine did not enter"
            ),
            _ => {}
        }
        if let Some(body) = refusal {
            self.peer_reply_out.push(PeerReply {
                to: sender_id,
                from,
                body,
            });
        }
        outcome
    }

    /// The name this window calls a session by, for a line that says which one
    /// a peer message was for.
    pub(super) fn session_label(&self, session_id: &str) -> String {
        self.sessions
            .get(session_id)
            .map(|session| peer_name(session_id, session))
            .unwrap_or_else(|| session_id.to_string())
    }

    /// Say on screen that a message from another machine waits, and where it
    /// is opened — or take the card back when nothing waits any more.
    ///
    /// A card and not a modal: the agent's turn is not interrupted, the
    /// composer keeps the keyboard, and nothing enters the conversation until
    /// the person decides. It is `Critical` — it does not scroll past unseen —
    /// and there is one for all of them: a second arrival refreshes the card
    /// with the count instead of stacking a second one.
    ///
    /// It is painted from the registry every time, never from the arrival's
    /// copy: a message answered, refused or gone changes the card for the same
    /// reason, and no state has to be kept in step by hand.
    pub(super) fn paint_held_peer_notice(&mut self) {
        let held = self.session_peers.held();
        let Some(oldest) = held.first() else {
            if let Some(id) = self.peer_held_notice.take() {
                self.toasts.dismiss(id);
            }
            return;
        };
        let body = if held.len() > 1 {
            crate::tr!(self, "peer-held-notice-more", count = held.len().to_string()).to_string()
        } else {
            crate::tr!(
                self,
                "peer-held-notice-body",
                from = oldest.from.clone(),
                session = self.held_session_label(oldest)
            )
            .to_string()
        };
        let title = crate::tr!(self, "peer-held-notice-title").to_string();
        let fresh = self
            .peer_held_notice
            .is_some_and(|id| self.toasts.refresh(id, body.clone()));
        if !fresh {
            let id = self
                .toasts
                .push(crate::tui::toast::ToastKind::Critical, title, body);
            self.peer_held_notice = Some(id);
        }
    }

    /// The name the session a held message is addressed to answers to here.
    fn held_session_label(&self, message: &PeerMessage) -> String {
        self.sessions
            .get(&message.to_id)
            .map(|session| peer_name(&message.to_id, session))
            .unwrap_or_else(|| message.to.clone())
    }

    /// `/peers`: open the screen where a held message is read and answered.
    /// Without an id it opens the oldest; false when there is nothing to open.
    pub(super) fn open_peer_held(&mut self, id: Option<&str>) -> bool {
        let held = self.session_peers.held();
        let message = match id {
            Some(id) => held.into_iter().find(|message| message.id == id),
            None => held.into_iter().next(),
        };
        let Some(message) = message else {
            return false;
        };
        let session = self.held_session_label(&message);
        let waiting = self.session_peers.held().len().saturating_sub(1);
        self.modal = Some(AppModal::PeerHeld(PeerHeldModal {
            id: message.id,
            from: message.from,
            session,
            text: message.text,
            selected: PeerHeldChoice::DEFAULT.index(),
            waiting,
        }));
        self.modal_scroll = 0;
        true
    }

    /// Up/Down on the held screen: the two answers, and nothing past them.
    pub(super) fn move_peer_held(&mut self, delta: isize) -> bool {
        let Some(AppModal::PeerHeld(modal)) = self.modal.as_mut() else {
            return false;
        };
        let len = PeerHeldChoice::ALL.len() as isize;
        modal.selected = (modal.selected as isize + delta).clamp(0, len - 1) as usize;
        true
    }

    /// Enter on the held screen: the answer the cursor sits on runs, and the
    /// screen closes. True whenever the key was this screen's.
    pub(super) fn confirm_peer_held(&mut self) -> bool {
        let Some(AppModal::PeerHeld(modal)) = self.modal.clone() else {
            return false;
        };
        let choice = PeerHeldChoice::ALL
            .get(modal.selected)
            .copied()
            .unwrap_or(PeerHeldChoice::DEFAULT);
        self.close_modal();
        let answer = match choice {
            PeerHeldChoice::Accept => self.accept_held_peer(&modal.id),
            PeerHeldChoice::Reject => self.reject_held_peer(&modal.id),
        };
        self.push_system_message(answer);
        true
    }

    /// Esc on the held screen: it closes and the message keeps waiting. The
    /// card stays, because what it says is still true; nothing has to be
    /// marked as seen for it not to come back.
    pub(super) fn cancel_peer_held(&mut self) -> bool {
        if !matches!(self.modal, Some(AppModal::PeerHeld(_))) {
            return false;
        }
        self.close_modal();
        self.push_system_message(crate::tr!(self, "peer-held-closed").to_string());
        true
    }

    /// `/peers [accept|reject] [id]`: what waits, and the two answers written
    /// as an order. The screen is the way to answer; this is the shortcut the
    /// other orders of the same family keep.
    pub(super) fn peers_command(&mut self, args: &[&str]) -> String {
        let words: Vec<&str> = args
            .iter()
            .map(|word| word.trim())
            .filter(|word| !word.is_empty())
            .collect();
        let (answer, id) = match words.as_slice() {
            [] => return self.open_peer_held_as_order(),
            [answer] => (*answer, None),
            [answer, id] => (*answer, Some(*id)),
            _ => return crate::tr!(self, "peers-usage").to_string(),
        };
        // A word that is not one of the two answers is answered with how the
        // order is used, before anything else: a typo is not a «no».
        let accepting = matches!(
            answer.to_lowercase().as_str(),
            "accept" | "aceptar" | "si" | "sí" | "yes"
        );
        let rejecting = matches!(answer.to_lowercase().as_str(), "reject" | "rechazar" | "no");
        if !accepting && !rejecting {
            return crate::tr!(self, "peers-usage").to_string();
        }
        // Without an id, the order answers the oldest, exactly as the screen
        // opens it: one rule for both.
        let id = match id {
            Some(id) => id.to_string(),
            None => match self.session_peers.held().first() {
                Some(message) => message.id.clone(),
                None => return crate::tr!(self, "peers-none").to_string(),
            },
        };
        if accepting {
            return self.accept_held_peer(&id);
        }
        self.reject_held_peer(&id)
    }

    /// The bare `/peers`: the oldest held message, opened; or the line that
    /// says there is nothing waiting.
    fn open_peer_held_as_order(&mut self) -> String {
        if self.open_peer_held(None) {
            String::new()
        } else {
            crate::tr!(self, "peers-none").to_string()
        }
    }

    /// The person said yes: the message goes to its session, where the agent
    /// reads it between two tools (or a new turn starts, when the sender asked
    /// for it). Either way it is recorded as a message of that peer, never as
    /// the person's.
    pub(super) fn accept_held_peer(&mut self, id: &str) -> String {
        let Some(message) = self
            .session_peers
            .held()
            .into_iter()
            .find(|message| message.id == id)
        else {
            return crate::tr!(self, "peers-unknown").to_string();
        };
        let session = self.held_session_label(&message);
        let answer = match self.session_peers.accept_held(id) {
            Some(PeerSend::Delivered { .. }) | Some(PeerSend::Queued { .. }) => {
                crate::tr!(self, "peer-held-accepted", session = session).to_string()
            }
            // The sender asked for a turn too: the session was stopped and now
            // it is not.
            Some(PeerSend::Woken { .. }) => {
                crate::tr!(self, "peer-held-accepted-woken", session = session).to_string()
            }
            Some(PeerSend::Refused { reason }) => {
                let said = refusal_text(&self.lang, &reason);
                crate::tr!(self, "peer-held-refused", reason = said).to_string()
            }
            Some(_) | None => crate::tr!(self, "peer-held-gone").to_string(),
        };
        self.paint_held_peer_notice();
        answer
    }

    /// The person said no: the message is dropped here and the sender is told,
    /// with a peer message that answers the held one. The answer travels the
    /// route that brought it, so the sender's own `peers.remote` still decides
    /// what it does with it.
    pub(super) fn reject_held_peer(&mut self, id: &str) -> String {
        let Some(message) = self
            .session_peers
            .held()
            .into_iter()
            .find(|message| message.id == id)
        else {
            return crate::tr!(self, "peers-unknown").to_string();
        };
        self.session_peers.reject_held(id);
        let text = crate::tr!(
            self,
            "peer-held-reply",
            session = self.held_session_label(&message)
        )
        .to_string();
        let sender = message.from.clone();
        self.peer_reply_out.push(PeerReply {
            to: message.from_id.clone(),
            from: sender.clone(),
            body: rejection_reply(&message, &text),
        });
        self.paint_held_peer_notice();
        crate::tr!(self, "peer-held-rejected", from = sender).to_string()
    }

    /// Take the answers back to their senders. The request runs on the runtime
    /// and leaves its outcome in `peer_reply_inbox`: a refusal to reject must
    /// never hold up a frame, the same reason `/take` answers through an inbox.
    fn post_peer_replies(&mut self) {
        if self.peer_reply_out.is_empty() {
            return;
        }
        let replies: Vec<PeerReply> = std::mem::take(&mut self.peer_reply_out);
        let Some((url, token)) = self.remote_endpoint() else {
            let reason = crate::tr!(self, "peer-held-no-server").to_string();
            for reply in replies {
                self.queue_reply_outcome(PeerReplyOutcome {
                    to: reply.to,
                    from: reply.from,
                    result: Err(reason.clone()),
                });
            }
            return;
        };
        let base = blazer_common::normalize_http_base_url(&url);
        let endpoint = format!("{base}/api/peers/send");
        for reply in replies {
            let client = crate::server_agent::http_client(Some(&token));
            let inbox = std::sync::Arc::clone(&self.peer_reply_inbox);
            let to = reply.to.clone();
            let from = reply.from.clone();
            let body = reply.body;
            let endpoint = endpoint.clone();
            tokio::spawn(async move {
                let result = match client
                    .post(&endpoint)
                    .json(&body)
                    .timeout(std::time::Duration::from_secs(15))
                    .send()
                    .await
                {
                    Ok(answer) if answer.status().is_success() => Ok(()),
                    Ok(answer) => {
                        let status = answer.status().as_u16();
                        let body = answer.json::<serde_json::Value>().await.unwrap_or_default();
                        Err(body
                            .get("error")
                            .and_then(|value| value.as_str())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("HTTP {status}")))
                    }
                    Err(error) => Err(error.to_string()),
                };
                if let Ok(mut queue) = inbox.lock() {
                    queue.push(PeerReplyOutcome { to, from, result });
                }
            });
        }
    }

    fn queue_reply_outcome(&mut self, outcome: PeerReplyOutcome) {
        if let Ok(mut queue) = self.peer_reply_inbox.lock() {
            queue.push(outcome);
        }
    }

    /// Settle what the server did with the answers going back. True when there
    /// was something to settle, so the loop redraws.
    pub(super) fn poll_peer_reply_inbox(&mut self) -> bool {
        let outcomes = self
            .peer_reply_inbox
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        for outcome in &outcomes {
            let text = match &outcome.result {
                Ok(()) => {
                    crate::tr!(self, "peer-held-told", from = outcome.from.clone()).to_string()
                }
                Err(reason) => crate::tr!(
                    self,
                    "peer-held-not-told",
                    from = outcome.from.clone(),
                    reason = reason.clone()
                )
                .to_string(),
            };
            self.push_system_message(text);
        }
        !outcomes.is_empty()
    }

    /// Register every session of this window, by name, with the state it is in
    /// right now. Called once per frame: a handful of hash lookups, and it
    /// keeps names honest after renaming from the picker and `/new` without threading
    /// a call through every command.
    ///
    /// The sessions other machines offer are not touched here: the listing owns
    /// that half ([`App::adopt_offered_peers`]), and a frame that paints must
    /// not wait on the network.
    pub(super) fn sync_peer_sessions(&mut self) {
        // This computer's name: a message that leaves for another machine has
        // to say where it came from, and `here` is not the same here.
        let machine = blazer_common::client_identity::machine_name();
        // The folders first: the loop below borrows self.sessions, and the
        // shared-worktree notice (encargo 272) compares these by git root.
        let cwds: std::collections::HashMap<String, String> = self
            .sessions
            .keys()
            .map(|id| {
                let dir = self.workspace_dir_of(self.sessions.get(id));
                (id.clone(), dir.to_string_lossy().to_string())
            })
            .collect();
        for (id, session) in &self.sessions {
            let registration = PeerRegistration {
                id: id.clone(),
                name: peer_name(id, session),
                project: peer_project(session),
                cwd: cwds.get(id).cloned(),
                machine: machine.clone(),
                home: PeerHome::Instance,
                state: if session.is_agent_running {
                    PeerState::Working
                } else {
                    PeerState::Idle
                },
            };
            let registered = self.session_peers.register(registration);
            self.session_peers
                .set_waker(&registered.id, self.peer_wake_tx.clone());
            if session.is_subagent {
                self.session_peers.keep_inside(&registered.id);
            }
        }
        // A session that closed is no longer a destination.
        for peer in self.session_peers.list() {
            if peer.home == PeerHome::Instance && !self.sessions.contains_key(&peer.id) {
                self.session_peers.unregister(&peer.id);
            }
        }
    }

    /// The shared-worktree notice (encargo 272). When a turn starts in a git
    /// worktree that another **live** session of this machine is working in,
    /// the person gets one short card per distinct session, and the model gets
    /// one note on the runtime channel — the tail of the turn, never the
    /// system prompt (frozen per session so the prompt cache survives), and
    /// never painted as a message of the person.
    ///
    /// «Live» is real live: the look around asks the other processes now, and
    /// a window that closed or was killed does not answer. The comparison is
    /// the git worktree root, so two worktrees of one repository never match
    /// while two subfolders of one worktree do. A subagent answers to its own
    /// session: it neither triggers the notice nor is named in it. Nothing is
    /// blocked and nobody is asked — it only warns.
    pub(super) async fn notice_shared_worktree(
        &mut self,
        session_id: &str,
        workspace_dir: &std::path::Path,
    ) {
        use blazer_core::shared_folder::{model_note, sharers, Candidate, Sharer};
        // A subagent's work is its parent's: no notice of its own.
        if self
            .sessions
            .get(session_id)
            .is_some_and(|state| state.is_subagent)
        {
            return;
        }
        // Outside git there is no worktree to step on, and the look around is
        // not paid for either.
        if blazer_core::worktree::worktree_root(workspace_dir).is_none() {
            return;
        }
        // Who else is alive right now: a fresh look, so a session that closed
        // or crashed since the last frame does not count.
        self.session_peers.look_around().await;
        let mut candidates: Vec<Candidate> = Vec::new();
        // This window's other sessions.
        for (id, state) in &self.sessions {
            // Open but at rest is not working in the folder: a person keeps
            // several windows open, and warning about each would be noise.
            if id == session_id || !state.is_agent_running {
                continue;
            }
            // The turning session's own subagents do not count.
            if state.is_subagent && state.parent_session_id.as_deref() == Some(session_id) {
                continue;
            }
            candidates.push(Candidate {
                id: id.clone(),
                name: peer_name(id, state),
                cwd: Some(self.workspace_dir_of(Some(state))),
            });
        }
        // The other processes of this machine, as the look left them. A
        // session on another machine cannot share a folder.
        for peer in self.session_peers.list() {
            if peer.home != PeerHome::Machine
                || peer.state != PeerState::Working
                || candidates.iter().any(|c| c.id == peer.id)
            {
                continue;
            }
            candidates.push(Candidate {
                id: peer.id.clone(),
                name: peer.name.clone(),
                cwd: peer.cwd.map(std::path::PathBuf::from),
            });
        }
        let found = sharers(workspace_dir, &candidates);
        if found.is_empty() {
            return;
        }
        // The person: one card per distinct session, and again only when a
        // different one appears.
        for sharer in &found {
            if self.shared_folder_toasted.insert(sharer.id.clone()) {
                let title = crate::tr!(self, "shared-folder-title").to_string();
                let body =
                    crate::tr!(self, "shared-folder-body", name = sharer.name.clone()).to_string();
                self.toasts
                    .push(crate::tui::toast::ToastKind::Warning, title, body);
            }
        }
        // The model: one note naming the sessions it has not been told about
        // yet. It rides `pending_runtime_notes`, which the build hands to the
        // agent's runtime channel before the turn's first call.
        let noted: std::collections::HashSet<String> = self
            .sessions
            .get(session_id)
            .map(|state| state.shared_folder_noted.clone())
            .unwrap_or_default();
        let new_ones: Vec<Sharer> = found
            .into_iter()
            .filter(|sharer| !noted.contains(&sharer.id))
            .collect();
        if new_ones.is_empty() {
            return;
        }
        let note = model_note(&new_ones);
        if let Some(state) = self.sessions.get_mut(session_id) {
            for sharer in &new_ones {
                state.shared_folder_noted.insert(sharer.id.clone());
            }
            state.pending_runtime_notes.push(note);
        }
    }

    /// What the other machines are offering, registered as destinations, or the
    /// sessions that stopped being offered, taken out.
    ///
    /// This is the advertisement the remote control already makes
    /// (`RemoteSessionInfo`, `remote_link.rs`): a session with `/remote live` or
    /// `/remote all` announces itself to the server, the server lists it while
    /// its owner is connected, and that listing is the discovery peers need.
    /// Nothing else is announced — a session that is not on offer has no link
    /// for a message to cross, and fase 3 of the design keeps cross-machine
    /// peers to the sessions with `/remote` on.
    ///
    /// A session of this machine announced by **another** installation (another
    /// TUI, the host) is `PeerHome::Machine`; one on another computer is
    /// `PeerHome::Server`. Our own announcements are skipped: those sessions are
    /// already registered as this instance's own.
    pub(super) fn adopt_offered_peers(
        &mut self,
        offered: Vec<blazer_common::peer_relay::OfferedSession>,
    ) {
        let own_install = blazer_common::client_identity::install_id();
        let own_machine = blazer_common::client_identity::machine_name();
        let mut still_offered: std::collections::HashSet<String> = std::collections::HashSet::new();
        for row in offered {
            if row.install_id == own_install {
                continue;
            }
            // Another window of this computer that answers by itself: the road
            // without the server is the better one.
            if self.session_peers.is_neighbour(&row.id) {
                continue;
            }
            let registered = self.session_peers.register(PeerRegistration {
                id: row.id,
                name: row.name,
                project: row.project,
                cwd: None,
                machine: row.machine.clone(),
                home: if row.machine == own_machine {
                    PeerHome::Machine
                } else {
                    PeerHome::Server
                },
                state: if row.working {
                    PeerState::Working
                } else {
                    PeerState::Idle
                },
            });
            still_offered.insert(registered.id);
        }
        // One that is not in the listing any more is not a destination: its
        // owner stopped offering it, or went away.
        for peer in self.session_peers.list() {
            if peer.home != PeerHome::Instance
                && !still_offered.contains(&peer.id)
                && !self.session_peers.is_neighbour(&peer.id)
            {
                self.session_peers.unregister(&peer.id);
            }
        }
    }

    /// Ask the server what the other machines offer, on the runtime and no more
    /// often than [`OFFERED_REFRESH`]: the answer lands in `peer_offered_inbox`
    /// and the next frame registers it. A server that is away is asked again
    /// later, and the destinations already known stay — a stale one is refused
    /// with words, which is better than a list that blinks.
    fn ask_offered_peers(&mut self) {
        if self
            .peer_offered_at
            .is_some_and(|asked| asked.elapsed() < OFFERED_REFRESH)
        {
            return;
        }
        let Some((url, token)) = self.remote_endpoint() else {
            return;
        };
        self.peer_offered_at = Some(std::time::Instant::now());
        let inbox = std::sync::Arc::clone(&self.peer_offered_inbox);
        let client = crate::server_agent::http_client(Some(&token));
        tokio::spawn(async move {
            let relay = blazer_common::peer_relay::Relay::with_client(&url, &token, client);
            let Ok(offered) = relay.offered(OFFERED_TIMEOUT).await else {
                return;
            };
            if let Ok(mut queue) = inbox.lock() {
                queue.extend(offered);
            }
        });
    }

    /// Register what the last listing brought. True when there was something,
    /// so the loop redraws.
    pub(super) fn poll_peer_offered_inbox(&mut self) -> bool {
        let offered = self
            .peer_offered_inbox
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        if offered.is_empty() {
            return false;
        }
        self.adopt_offered_peers(offered);
        true
    }

    /// Take the messages for other machines to the server, each on its own
    /// task, and answer the tool call that left it with what the server said.
    /// The request never holds a frame: a tool call waits on its answer, the
    /// screen does not.
    fn post_peer_relay(&mut self) {
        if self.peer_relay_rx.is_empty() {
            return;
        }
        let endpoint = self.remote_endpoint();
        let (base, token, client) = match &endpoint {
            Some((url, token)) => (
                blazer_common::normalize_http_base_url(url),
                token.clone(),
                crate::server_agent::http_client(Some(token)),
            ),
            // No server, nothing to reach another machine with. Said here and
            // not left hanging: the sender reads it as a delivery that did not
            // happen.
            None => {
                let reason = blazer_core::peer_sessions::NO_SERVER_ROUTE.to_string();
                while let Ok(outgoing) = self.peer_relay_rx.try_recv() {
                    let _ = outgoing.reply.send(Err(reason.clone()));
                }
                return;
            }
        };
        while let Ok(outgoing) = self.peer_relay_rx.try_recv() {
            let to = outgoing.message.to_id.clone();
            let relayed = relayed_message(&outgoing.message);
            let reply = outgoing.reply;
            let base = base.clone();
            let token = token.clone();
            let client = client.clone();
            tokio::spawn(async move {
                let relay = blazer_common::peer_relay::Relay::with_client(&base, &token, client);
                let _ = reply.send(relay.send(&to, &relayed).await);
            });
        }
    }

    /// Ask the server what waits for this window's sessions.
    ///
    /// A message to another machine never required being on offer, so its
    /// answer cannot require it either: the server keeps answers for sessions
    /// that are not announcing anything, and this is how one is taken. The ids
    /// asked for are the sessions this window holds — the only ones whose
    /// `peers.remote` can be applied here — so a look never takes an answer
    /// another window would drop.
    fn ask_peer_inbox(&mut self) {
        if self
            .peer_taken_at
            .is_some_and(|asked| asked.elapsed() < PEER_INBOX_REFRESH)
        {
            return;
        }
        let Some((url, token)) = self.remote_endpoint() else {
            return;
        };
        if self.sessions.is_empty() {
            return;
        }
        self.peer_taken_at = Some(std::time::Instant::now());
        let sessions: Vec<String> = self.sessions.keys().cloned().collect();
        let inbox = std::sync::Arc::clone(&self.peer_taken_inbox);
        let client = crate::server_agent::http_client(Some(&token));
        tokio::spawn(async move {
            let relay = blazer_common::peer_relay::Relay::with_client(&url, &token, client);
            let Ok(taken) = relay.inbox(&sessions, PEER_INBOX_TIMEOUT).await else {
                return;
            };
            if let Ok(mut queue) = inbox.lock() {
                queue.extend(taken);
            }
        });
    }

    /// Hand over what the last look at the inbox brought. Each answer enters by
    /// the same door as one that arrives down the owner link, so this client's
    /// `peers.remote` applies to it exactly as it does there. True when there
    /// was something, so the loop redraws.
    pub(super) fn poll_peer_taken_inbox(&mut self) -> bool {
        let taken = self
            .peer_taken_inbox
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();
        if taken.is_empty() {
            return false;
        }
        for (session_id, message) in taken {
            // A session this window closed between the look and the answer has
            // nowhere to put it: the registry would refuse it as unknown, which
            // is not a decision worth making here.
            if !self.sessions.contains_key(&session_id) {
                continue;
            }
            self.receive_remote_peer(&session_id, message);
        }
        true
    }

    /// Start the turns other sessions asked for. A stopped session only runs
    /// because its sender set `wake`; the message itself is already in the
    /// registry's queue and goes down the turn's channel when it starts.
    ///
    /// It is also where the answers to other machines leave: a rejection that
    /// no sender ever hears is the delivery that fails in silence the design
    /// warns about.
    pub(super) async fn peer_wake_pump(&mut self) {
        self.sync_peer_sessions();
        self.post_peer_replies();
        self.post_peer_relay();
        self.ask_offered_peers();
        self.poll_peer_offered_inbox();
        self.ask_peer_inbox();
        self.poll_peer_taken_inbox();
        let mut wakes: Vec<PeerMessage> = Vec::new();
        while let Ok(message) = self.peer_wake_rx.try_recv() {
            wakes.push(message);
        }
        for message in wakes {
            let target = message.to_id.clone();
            let Some(session) = self.sessions.get(&target) else {
                continue;
            };
            // It started working on its own in the meantime: the message is
            // already in its queue and will be read there.
            if session.is_agent_running {
                continue;
            }
            if self.active_session_id.as_deref() == Some(target.as_str()) {
                self.handle_submit_kind(SubmitKind::InternalMailbox).await;
            } else {
                self.answer_behind(&target, &message.from).await;
            }
        }
    }

    /// Start the turn of a session that is not the one on screen, and leave the
    /// screen as it was: whoever wrote to it did not ask the person to look
    /// there. A card says it, because a session that works on its own is
    /// something to know about.
    async fn answer_behind(&mut self, target: &str, from: &str) {
        let on_screen = self.active_session_id.clone();
        // Focusing a session clears what belongs to the one left behind, and
        // this one is only being visited.
        let toasts = std::mem::take(&mut self.toasts);
        let menus = (
            self.input_selection_anchor,
            self.command_menu_selected,
            self.mention_popup_selected,
        );
        let counters = (
            self.last_input_tokens,
            self.last_output_tokens,
            self.last_response_tokens_used,
        );
        self.switch_to_session_key(target);
        self.handle_submit_kind(SubmitKind::InternalMailbox).await;
        let Some(on_screen) = on_screen else {
            return;
        };
        self.switch_to_session_key(&on_screen);
        self.toasts = toasts;
        (
            self.input_selection_anchor,
            self.command_menu_selected,
            self.mention_popup_selected,
        ) = menus;
        (
            self.last_input_tokens,
            self.last_output_tokens,
            self.last_response_tokens_used,
        ) = counters;
        let session = self.session_label(target);
        let title = crate::tr!(self, "peer-woke-title").to_string();
        let body = crate::tr!(
            self,
            "peer-woke-body",
            from = from.to_string(),
            session = session
        )
        .to_string();
        self.toasts
            .push(crate::tui::toast::ToastKind::Info, title, body);
    }
}

/// The screen where a held message is read and answered: who wrote it, from
/// which machine, which session here it is for, what it says — the body can be
/// long, so it scrolls — and the two answers, with the one that lets nothing in
/// under the cursor.
pub fn render_peer_held_modal(f: &mut Frame, app: &mut App, theme: &Theme) {
    use ratatui::layout::{Constraint, Direction, Layout};
    use ratatui::style::{Modifier, Style};
    use ratatui::text::{Line, Span};
    use ratatui::widgets::{Block, BorderType, Borders, Clear, ListItem, Paragraph, Wrap};

    let area = crate::tui::modals::centered_rect(70, 60, f.area());
    app.modal_rendered_area = Some(area);
    let Some(AppModal::PeerHeld(modal)) = app.modal.as_ref() else {
        return;
    };
    let modal = modal.clone();

    f.render_widget(Clear, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(format!(
            " {} ",
            i18n::t_simple(&app.lang, "peer-held-title")
        ))
        .border_style(Style::default().fg(theme.primary));
    f.render_widget(block, area);

    let inner = area.inner(ratatui::layout::Margin {
        vertical: 1,
        horizontal: 1,
    });
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .split(inner);

    f.render_widget(
        Paragraph::new(
            i18n::t(
                &app.lang,
                "peer-held-from",
                &[("from", &modal.from), ("session", &modal.session)],
            )
            .to_string(),
        )
        .style(Style::default().fg(theme.fg_dim)),
        chunks[0],
    );

    // What it says, with the envelope off: the model's `<peer-message>` marker
    // is for the agent, and the person reads the words the other session wrote.
    f.render_widget(
        Paragraph::new(modal.text.clone())
            .style(Style::default().fg(theme.fg).add_modifier(Modifier::ITALIC))
            .wrap(Wrap { trim: false })
            .scroll((app.modal_scroll.min(u16::MAX as usize) as u16, 0)),
        chunks[1],
    );

    let items: Vec<ListItem> = PeerHeldChoice::ALL
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            let key = match choice {
                PeerHeldChoice::Accept => "peer-held-accept",
                PeerHeldChoice::Reject => "peer-held-reject",
            };
            let label = i18n::t_simple(&app.lang, key).to_string();
            ListItem::new(Line::from(Span::raw(label))).style(if index == modal.selected {
                Style::default().bg(theme.list_selected_bg).fg(theme.list_selected_fg)
            } else {
                Style::default().fg(theme.fg)
            })
        })
        .collect();
    // Two rows that always fit: the geometry is still said, so the pointer
    // answers on them as it does on every other list of the TUI.
    let mut list_scroll = 0usize;
    app.modal_list = Some(crate::tui::list_view::draw(
        f,
        chunks[2],
        items,
        1,
        modal.selected,
        &mut list_scroll,
        &mut app.modal_list_seen,
    ));

    let footer = if modal.waiting > 0 {
        i18n::t(
            &app.lang,
            "peer-held-keys-more",
            &[("count", &modal.waiting.to_string())],
        )
        .to_string()
    } else {
        i18n::t_simple(&app.lang, "peer-held-keys").to_string()
    };
    f.render_widget(
        Paragraph::new(footer).style(Style::default().fg(theme.fg_dim)),
        chunks[3],
    );
}

/// The name a session answers to. Its own title when it has one a person would
/// use; otherwise a short, stable handle, because two sessions titled "Blazer
/// Session" are one name too many.
pub(super) fn peer_name(id: &str, session: &super::session_state::TuiSessionState) -> String {
    if let Some(title) = session
        .session
        .as_ref()
        .and_then(|entry| entry.title.as_deref())
        .map(str::trim)
        .filter(|title| !title.is_empty() && *title != "Blazer Session")
    {
        return title.to_string();
    }
    let short: String = id.chars().take(8).collect();
    format!("sesion-{short}")
}

/// The project a session works in, as the folder that holds it.
fn peer_project(session: &super::session_state::TuiSessionState) -> String {
    session
        .session
        .as_ref()
        .and_then(|entry| entry.project_dir.as_deref())
        .map(std::path::Path::new)
        .and_then(|dir| dir.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| {
            App::current_workspace_dir()
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three answers, and the one a typo gets: asking. The value is text
    /// so a build that does not know it still reads the rest of the file.
    #[test]
    fn the_peers_remote_answer_comes_from_the_client_config() {
        let allow: super::super::models::BlazerClientToml =
            toml::from_str("[peers]\nremote = \"allow\"\n").expect("client toml");
        assert_eq!(App::peers_remote_in(&allow), RemoteInbound::Allow);

        let off: super::super::models::BlazerClientToml =
            toml::from_str("[peers]\nremote = \"off\"\n").expect("client toml");
        assert_eq!(App::peers_remote_in(&off), RemoteInbound::Off);

        let absent: super::super::models::BlazerClientToml =
            toml::from_str("[connection]\nmode = \"direct\"\n").expect("client toml");
        assert_eq!(
            App::peers_remote_in(&absent),
            RemoteInbound::Allow,
            "nothing said means the factory answer: they enter (11-12)"
        );

        let asking: super::super::models::BlazerClientToml =
            toml::from_str("[peers]\nremote = \"ask\"\n").expect("client toml");
        assert_eq!(App::peers_remote_in(&asking), RemoteInbound::Ask);

        let typo: super::super::models::BlazerClientToml =
            toml::from_str("[peers]\nremote = \"allowed?\"\n").expect("client toml");
        assert_eq!(
            App::peers_remote_in(&typo),
            RemoteInbound::Ask,
            "a typo never opens the door"
        );
    }

    /// Read from the file the rest of the settings come from, and a file that
    /// is not there keeps asking.
    #[test]
    fn the_peers_policy_is_read_from_the_client_config_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("client.toml");
        std::fs::write(&path, "[peers]\nremote = \"off\"\n").expect("config");
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());
        assert_eq!(App::peers_remote_policy(), RemoteInbound::Off);

        std::fs::write(&path, "[peers]\nremote = \"allow\"\n").expect("config");
        assert_eq!(App::peers_remote_policy(), RemoteInbound::Allow);

        std::fs::write(&path, "[peers]\nremote = \"vete\"\n").expect("config");
        assert_eq!(App::peers_remote_policy(), RemoteInbound::Ask);

        std::fs::remove_file(&path).expect("remove");
        assert_eq!(
            App::peers_remote_policy(),
            RemoteInbound::Allow,
            "no file is the factory answer: remote messages enter (11-12)"
        );
    }

    /// A started TUI hands the policy to the registry it will use, so the
    /// answer is not something `/remote` has to remember to apply.
    #[test]
    fn a_started_tui_takes_its_peers_policy_from_the_config() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("client.toml");
        std::fs::write(
            &path,
            "[connection]\nmode = \"direct\"\nprovider = \"custom\"\nmodel = \"llama3\"\n\n\
             [peers]\nremote = \"off\"\n",
        )
        .expect("config");
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path);

        let app = App::new();

        assert_eq!(app.session_peers.remote_policy(), RemoteInbound::Off);
    }

    /// The frame the server relays is not delivered by the server: it is this
    /// client's own `peers.remote` that says allow, ask or off, here where the
    /// person's config lives.
    #[test]
    fn a_relayed_message_follows_this_clients_policy() {
        let relayed = || RemotePeerMessage {
            id: "m-1".into(),
            from_id: "b".into(),
            from: "casa/fix-build".into(),
            text: "traigo un parche".into(),
            reply_to: None,
            wake: false,
            ts: "2026-12-06T00:00:00Z".into(),
        };
        let mut app = App::default();
        let id = app.active_session_id.clone().unwrap();

        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Allow);
        app.sync_peer_sessions();
        let outcome = app.receive_remote_peer(&id, relayed());
        assert!(matches!(outcome, PeerSend::Queued { .. }), "{outcome:?}");

        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Ask);
        app.sync_peer_sessions();
        let outcome = app.receive_remote_peer(&id, relayed());
        assert!(matches!(outcome, PeerSend::Held { .. }), "{outcome:?}");
        assert_eq!(app.session_peers.held().len(), 1);

        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Off);
        app.sync_peer_sessions();
        let outcome = app.receive_remote_peer(&id, relayed());
        assert!(matches!(outcome, PeerSend::Refused { .. }), "{outcome:?}");
    }

    #[test]
    fn every_session_of_this_window_is_in_the_registry_and_nothing_else_is() {
        let mut app = App::default();
        let first = app.active_session_id.clone().unwrap();
        app.new_session();
        let second = app.active_session_id.clone().unwrap();
        app.sync_peer_sessions();

        let peers: Vec<String> = app
            .session_peers
            .list()
            .iter()
            .map(|peer| peer.id.clone())
            .collect();
        assert!(peers.contains(&first), "{peers:?}");
        assert!(peers.contains(&second), "{peers:?}");
        assert_eq!(peers.len(), 2, "only this window's sessions belong here");
        assert!(app
            .session_peers
            .list()
            .iter()
            .all(|peer| peer.home == PeerHome::Instance));
    }

    #[test]
    fn a_session_of_another_window_is_never_painted_as_one_of_ours() {
        let app = App::default();
        app.session_peers.register(PeerRegistration {
            id: "otra".into(),
            name: "fix-build".into(),
            project: "web".into(),
            cwd: None,
            machine: "casa".into(),
            home: PeerHome::Machine,
            state: PeerState::Idle,
        });

        let other = app
            .session_peers
            .list()
            .into_iter()
            .find(|peer| peer.id == "otra")
            .expect("listed");
        assert!(!other.is_local());
        assert_eq!(other.address(), "casa/fix-build");
    }

    /// A message from another machine, as the server relays it.
    fn relayed(id: &str, from: &str, text: &str) -> RemotePeerMessage {
        RemotePeerMessage {
            id: id.into(),
            from_id: "b".into(),
            from: from.into(),
            text: text.into(),
            reply_to: None,
            wake: false,
            ts: "2026-12-06T00:00:00Z".into(),
        }
    }

    /// A window asking about everything that came from another machine.
    fn asking() -> App {
        let mut app = App::default();
        app.session_peers = blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Ask);
        app.sync_peer_sessions();
        app
    }

    /// With `ask`, the message is held — and the session says so at once. The
    /// announcement is the whole point of «que la sesión destino avise»: until
    /// it existed, `ask` held in silence and the person never knew.
    #[test]
    fn a_held_message_is_announced_and_nothing_enters_the_turn() {
        let mut app = asking();
        let id = app.active_session_id.clone().unwrap();
        let before = app.sessions.get(&id).unwrap().messages.len();

        let outcome = app.receive_remote_peer(&id, relayed("m-1", "casa/fix-build", "traigo un parche"));

        assert!(matches!(outcome, PeerSend::Held { .. }), "{outcome:?}");
        assert_eq!(
            app.sessions.get(&id).unwrap().messages.len(),
            before,
            "nothing enters the conversation before the person says yes"
        );
        assert!(
            app.modal.is_none(),
            "the announcement does not take the keyboard off what the person is typing"
        );
        let notice = app
            .toasts
            .iter()
            .next()
            .expect("a held message is announced on screen");
        assert_eq!(
            notice.kind,
            crate::tui::toast::ToastKind::Critical,
            "it waits until somebody answers it"
        );
        assert!(notice.body.contains("casa/fix-build"), "{}", notice.body);
        assert!(notice.body.contains("/peers"), "{}", notice.body);
    }

    /// A window that received one message from another machine and held it.
    fn held_app() -> (App, String) {
        let mut app = asking();
        let id = app.active_session_id.clone().unwrap();
        let outcome =
            app.receive_remote_peer(&id, relayed("m-1", "casa/fix-build", "traigo un parche"));
        assert!(matches!(outcome, PeerSend::Held { .. }), "{outcome:?}");
        (app, id)
    }

    fn held_modal(app: &App) -> PeerHeldModal {
        match app.modal.as_ref() {
            Some(AppModal::PeerHeld(modal)) => modal.clone(),
            _ => panic!("the held screen is not open"),
        }
    }

    /// The screen says what the person needs before answering: who wrote it,
    /// from which machine, which session here it is for, and what it says.
    #[test]
    fn the_held_screen_names_the_machine_the_session_and_what_it_says() {
        let (mut app, id) = held_app();
        assert!(app.open_peer_held(None), "/peers opens the oldest one");

        let modal = held_modal(&app);
        assert_eq!(modal.from, "casa/fix-build", "the machine and the session");
        assert_eq!(modal.text, "traigo un parche");
        assert_eq!(
            modal.session,
            app.session_label(&id),
            "the session here it is addressed to, by the name it answers to"
        );
        assert!(
            !modal.session.contains('/'),
            "here it answers to its name, not to the machine's address: {}",
            modal.session
        );
        assert_eq!(modal.waiting, 0);
        assert_eq!(
            PeerHeldChoice::ALL[modal.selected],
            PeerHeldChoice::Reject,
            "the row a stray Enter lands on lets nothing in"
        );
    }

    /// Enter without moving anything is the answer that keeps it out — and the
    /// message never enters the conversation; only the line saying so does.
    #[test]
    fn a_stray_enter_on_the_held_screen_lets_nothing_in() {
        let (mut app, id) = held_app();
        assert!(app.open_peer_held(None));
        let before = app.sessions.get(&id).unwrap().messages.len();

        assert!(app.confirm_peer_held());

        assert!(app.modal.is_none(), "the answer closes the screen");
        assert!(app.session_peers.held().is_empty(), "it was answered");
        let session = app.sessions.get(&id).unwrap();
        assert_eq!(session.messages.len(), before + 1, "one line, not the message");
        let last = session.messages.last().unwrap();
        assert!(matches!(
            last.role,
            blazer_common::protocol::MessageRole::System
        ));
        assert!(
            !last.content.contains("traigo un parche"),
            "{}",
            last.content
        );
    }

    /// Accepting hands it to the session down the same path any peer message
    /// takes, marked as that peer's, which is what the chat header reads.
    #[test]
    fn accepting_hands_it_to_the_session_as_a_message_of_that_peer() {
        let (mut app, id) = held_app();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.session_peers.bind_live(&id, tx);
        assert!(app.open_peer_held(None));

        assert!(app.move_peer_held(-1), "up moves to the accepting row");
        assert_eq!(held_modal(&app).selected, PeerHeldChoice::Accept.index());
        assert!(app.confirm_peer_held());

        assert!(app.session_peers.held().is_empty());
        let delivered = rx.try_recv().expect("the session's turn got it");
        assert_eq!(delivered.text, "traigo un parche");
        assert_eq!(
            delivered.session_kind(),
            "peer:casa/fix-build",
            "the conversation shows whose message it is, not the person's"
        );
        assert!(
            delivered.render_for_model().contains("<peer-message"),
            "and the model reads it as information, not as an order"
        );
    }

    /// Rejecting drops it here and does not leave the sender waiting: a peer
    /// message answers the held one, through the route that brought it.
    #[test]
    fn rejecting_drops_it_and_leaves_the_answer_for_the_sender() {
        let (mut app, _id) = held_app();
        assert!(app.open_peer_held(None));

        assert!(app.confirm_peer_held());

        assert!(app.session_peers.held().is_empty());
        let reply = app
            .peer_reply_out
            .first()
            .expect("the sender has to find out");
        assert_eq!(reply.to, "b", "the answer goes to the sender's own session");
        assert_eq!(reply.body["to"], "b");
        assert_eq!(reply.body["reply_to"], "m-1", "it answers that message");
        assert!(
            reply.body["text"].as_str().unwrap_or_default().contains("Rechacé"),
            "{}",
            reply.body["text"]
        );
    }

    /// Esc answers nothing: the message keeps waiting, the card stays, and
    /// `/peers` opens it again. Nothing has to be marked as seen for it not to
    /// come back on its own.
    #[test]
    fn escape_closes_the_screen_and_leaves_the_message_waiting() {
        let (mut app, _id) = held_app();
        assert!(app.open_peer_held(None));

        assert!(app.cancel_peer_held());

        assert!(app.modal.is_none());
        assert_eq!(app.session_peers.held().len(), 1, "Esc answers nothing");
        assert!(app.peer_reply_out.is_empty(), "and it tells nobody anything");
        assert_eq!(app.toasts.iter().count(), 1, "the card stays: it is true");
        assert!(app.open_peer_held(None), "and the screen opens again");
    }

    /// The order and the screen are the same two answers: `/peers` opens the
    /// oldest, and the written shortcuts answer one by id.
    #[test]
    fn the_peers_order_opens_the_screen_and_answers_by_id() {
        let (mut app, _id) = held_app();

        assert_eq!(app.peers_command(&[]), String::new(), "the screen answers");
        assert!(matches!(app.modal, Some(AppModal::PeerHeld(_))));
        app.modal = None;

        assert!(app.peers_command(&["reject", "m-1"]).contains("Rechazado"));
        assert!(app.session_peers.held().is_empty());
        assert_eq!(
            app.peers_command(&[]),
            i18n::t_simple(&app.lang, "peers-none").to_string(),
            "nothing waiting says so"
        );
        assert_eq!(
            app.peers_command(&["accept", "no-existe"]),
            i18n::t_simple(&app.lang, "peers-unknown").to_string()
        );
        assert_eq!(
            app.peers_command(&["quizá"]),
            i18n::t_simple(&app.lang, "peers-usage").to_string()
        );
    }

    /// Two of them are one card with a count — not a stack — and the screen
    /// says how many wait behind the one it shows.
    #[test]
    fn two_held_messages_are_one_card_and_the_screen_says_how_many_wait() {
        let (mut app, id) = held_app();
        app.receive_remote_peer(&id, relayed("m-2", "casa/otra", "¿sigues ahí?"));

        assert_eq!(app.toasts.iter().count(), 1, "one card, not a stack");
        assert!(
            app.toasts.iter().next().unwrap().body.contains('2'),
            "{}",
            app.toasts.iter().next().unwrap().body
        );

        assert!(app.open_peer_held(None));
        let modal = held_modal(&app);
        assert_eq!(modal.from, "casa/fix-build", "the oldest one first");
        assert_eq!(modal.waiting, 1);
    }

    /// Lote 219: a refusal is read by the person, so it is said in the language
    /// of the screen. The core hands over the facts and the English the model
    /// reads; nothing English reaches the line.
    #[test]
    fn a_refusal_is_said_in_the_language_of_the_screen() {
        let (mut app, id) = held_app();
        // The session the message was for went away while it waited.
        app.session_peers.unregister(&id);

        let answer = app.accept_held_peer("m-1");

        assert!(answer.starts_with("No ha entrado:"), "{answer}");
        assert!(
            !answer.contains("gone") && !answer.contains("session it was for"),
            "no English on the screen: {answer}"
        );
        assert!(
            answer.contains("ya no está"),
            "the reason is the same one, in Spanish: {answer}"
        );

        // And the same refusal in the other language, for the person reading
        // English.
        let (mut app, id) = held_app();
        app.lang = i18n::lang_en();
        app.session_peers.unregister(&id);
        let answer = app.accept_held_peer("m-1");
        assert!(answer.contains("It did not enter:"), "{answer}");
        assert!(!answer.contains("no está"), "no Spanish: {answer}");
    }

    /// Every reason the core can refuse with has its own sentence: a fact with
    /// a name in it is worth saying with the name.
    #[test]
    fn every_reason_has_a_sentence_and_none_of_them_is_the_cores_english() {
        use blazer_core::peer_sessions::PeerRefusal;
        let reasons = [
            PeerRefusal::Empty,
            PeerRefusal::NoLiveSession {
                target: "fix-build".into(),
            },
            PeerRefusal::AmbiguousTarget {
                target: "fix-build".into(),
            },
            PeerRefusal::NoLocalSession {
                target: "fix-build".into(),
            },
            PeerRefusal::SeveralWithThatName {
                target: "fix-build".into(),
            },
            PeerRefusal::Itself,
            PeerRefusal::Disconnected {
                address: "casa/fix-build".into(),
            },
            PeerRefusal::RemoteOff,
            PeerRefusal::QueueFull {
                address: "casa/fix-build".into(),
                max: 20,
            },
            PeerRefusal::Gone,
            PeerRefusal::HeldFull { max: 20 },
        ];
        for reason in reasons {
            let es = refusal_text(&i18n::lang_es(), &reason);
            let en = refusal_text(&i18n::lang_en(), &reason);
            assert!(!es.is_empty() && !en.is_empty(), "{reason:?}");
            assert_ne!(es, en, "each one is worded twice: {reason:?}");
            assert_ne!(
                es,
                reason.model_text(),
                "the screen never shows the core's English: {reason:?}"
            );
        }
    }

    /// The card is not decoration: it goes away when there is nothing left to
    /// answer, and only then.
    #[test]
    fn the_card_goes_away_when_nothing_waits_any_more() {
        let (mut app, _id) = held_app();
        assert_eq!(app.toasts.iter().count(), 1);

        app.accept_held_peer("m-1");

        assert!(app.toasts.is_empty(), "answered: the card stopped being true");
    }

    /// The answer leaves, and whether anybody took it comes back as a line:
    /// a rejection is never a silence in either direction. With no server to
    /// tell, the person reads that instead of a made-up delivery.
    #[tokio::test]
    async fn a_rejection_says_whether_the_sender_could_be_told() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, id) = held_app();
        assert!(app.open_peer_held(None));
        assert!(app.confirm_peer_held());

        assert_eq!(app.peer_reply_out.len(), 1, "the answer is on its way out");
        app.post_peer_replies();
        assert!(app.peer_reply_out.is_empty(), "it left the queue");
        assert!(app.poll_peer_reply_inbox(), "the outcome is settled");

        let last = app
            .sessions
            .get(&id)
            .and_then(|session| session.messages.last())
            .expect("a line saying what happened");
        assert!(matches!(
            last.role,
            blazer_common::protocol::MessageRole::System
        ));
        assert!(
            last.content.contains("casa/fix-build"),
            "it names the sender: {}",
            last.content
        );
        assert!(
            last.content.contains(
                i18n::t_simple(&app.lang, "peer-held-no-server").as_ref()
            ),
            "and why it could not be told: {}",
            last.content
        );
    }

    /// The payload that goes back is a peer message that answers the held one,
    /// addressed to the sender's own session. Pure, so the shape is pinned.
    #[test]
    fn the_answer_to_a_sender_answers_the_held_message() {
        let message = PeerMessage {
            id: "m-1".into(),
            from_id: "b".into(),
            from: "casa/fix-build".into(),
            to_id: "a".into(),
            to: "workstation".into(),
            text: "traigo un parche".into(),
            reply_to: None,
            wake: false,
            ts: "2026-12-06T00:00:00Z".into(),
        };

        let body = rejection_reply(&message, "no");

        assert_eq!(body["to"], "b");
        assert_eq!(body["from"], "workstation");
        assert_eq!(body["from_id"], "a");
        assert_eq!(body["reply_to"], "m-1");
        assert_eq!(body["text"], "no");
    }

    /// With other windows able to wake a session, a wake is no longer something
    /// only this window's own agents do: it must not take the person out of the
    /// conversation they are typing in, nor clear what is on it.
    #[tokio::test]
    async fn a_wake_for_a_session_behind_leaves_the_screen_as_it_was() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let on_screen = app.active_session_id.clone().unwrap();
        app.sessions.insert(
            "otra".into(),
            super::super::session_state::TuiSessionState::new("otra".into()),
        );
        if let Some(session) = app.active_session_mut() {
            session.input = "a medio escribir".into();
            session.input_cursor = session.input.len();
        }
        app.input_selection_anchor = Some(2);
        app.last_input_tokens = 1_234;
        app.toasts
            .push(crate::tui::toast::ToastKind::Info, "Copiado", "el código");

        app.answer_behind("otra", "casa/diseño").await;

        assert_eq!(app.active_session_id, Some(on_screen));
        assert_eq!(app.active_session().unwrap().input, "a medio escribir");
        assert_eq!(app.input_selection_anchor, Some(2));
        assert_eq!(app.last_input_tokens, 1_234);
        let cards = format!("{:?}", app.toasts);
        assert!(cards.contains("el código"), "{cards}");
        assert!(cards.contains("casa/diseño"), "it says who wrote: {cards}");
    }

    /// The server's listing knows nothing of the windows that answer by
    /// themselves, so it cannot take them out either.
    #[tokio::test]
    async fn the_servers_listing_does_not_remove_another_window() {
        struct OneWindow;
        impl blazer_core::peer_sessions::Neighbours for OneWindow {
            fn sessions(
                &self,
            ) -> futures::future::BoxFuture<'static, Vec<PeerRegistration>> {
                Box::pin(async {
                    vec![PeerRegistration {
                        machine: "casa".into(),
                        ..PeerRegistration::local("b", "diseño", "landing")
                    }]
                })
            }
            fn deliver(
                &self,
                _: PeerMessage,
            ) -> futures::future::BoxFuture<'static, PeerSend> {
                unreachable!("nothing is sent here")
            }
        }
        let mut app = App::default();
        app.session_peers.set_neighbours(std::sync::Arc::new(OneWindow));
        app.session_peers.look_around().await;

        app.adopt_offered_peers(Vec::new());

        assert!(app.session_peers.is_neighbour("b"));
        assert!(app.session_peers.get("b").is_some());
    }

    #[tokio::test]
    async fn a_wake_for_a_session_this_window_does_not_have_is_ignored() {
        let mut app = App::default();
        let before = app.active_session_id.clone();

        app.peer_wake_tx
            .send(PeerMessage {
                id: "m-1".into(),
                from_id: "otra".into(),
                from: "workstation".into(),
                to_id: "no-existe".into(),
                to: "no-existe".into(),
                text: "hola".into(),
                reply_to: None,
                wake: true,
                ts: "2026-11-18T00:00:00Z".into(),
            })
            .unwrap();
        app.peer_wake_pump().await;

        assert_eq!(app.active_session_id, before, "nothing to focus, nothing runs");
    }

    #[tokio::test]
    async fn a_wake_does_not_start_a_second_turn_on_a_working_session() {
        let mut app = App::default();
        let id = app.active_session_id.clone().unwrap();
        if let Some(session) = app.sessions.get_mut(&id) {
            session.is_agent_running = true;
        }
        app.sync_peer_sessions();

        app.peer_wake_tx
            .send(PeerMessage {
                id: "m-2".into(),
                from_id: "otra".into(),
                from: "workstation".into(),
                to_id: id.clone(),
                to: "esta".into(),
                text: "hola".into(),
                reply_to: None,
                wake: true,
                ts: "2026-11-18T00:00:00Z".into(),
            })
            .unwrap();
        app.peer_wake_pump().await;

        let session = app.sessions.get(&id).unwrap();
        assert!(session.is_agent_running);
        assert!(
            session.agent_run_active.is_none(),
            "a wake must not run a turn over the one in flight"
        );
    }

    fn offered(
        id: &str,
        name: &str,
        project: &str,
        machine: &str,
        install: &str,
        working: bool,
    ) -> blazer_common::peer_relay::OfferedSession {
        blazer_common::peer_relay::OfferedSession {
            id: id.into(),
            name: name.into(),
            project: project.into(),
            machine: machine.into(),
            install_id: install.into(),
            working,
        }
    }

    /// The discovery peers need is the announcement the remote control already
    /// makes: a session another machine offers is a destination here, under
    /// `machine/name`, and one that stops being offered stops being one. Our
    /// own announcements are not destinations — those sessions are already this
    /// window's.
    #[test]
    fn the_sessions_another_machine_offers_are_destinations_by_machine_and_name() {
        // The install id lives in the home: a sibling test that swaps it
        // halfway would make our own announcement look like someone else's.
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let own = blazer_common::client_identity::install_id();
        let here = blazer_common::client_identity::machine_name();

        app.adopt_offered_peers(vec![
            offered("s-1", "Arreglar el build", "blazer", "oficina", "inst-oficina", true),
            offered("s-2", "Otra ventana", "web", &here, "inst-vecina", false),
            offered("s-3", "La de aquí", "blazer", &here, &own, false),
        ]);

        let peers = app.session_peers.list();
        let remote = peers.iter().find(|peer| peer.id == "s-1").expect("listed");
        assert_eq!(remote.home, PeerHome::Server);
        assert_eq!(remote.address(), "oficina/Arreglar el build");
        assert_eq!(remote.state, PeerState::Working);
        assert_eq!(
            app.session_peers
                .lookup("oficina/Arreglar el build")
                .expect("a destination by machine and name")
                .id,
            "s-1"
        );

        let window = peers.iter().find(|peer| peer.id == "s-2").expect("listed");
        assert_eq!(
            window.home,
            PeerHome::Machine,
            "the same computer, another installation"
        );

        assert!(
            peers.iter().all(|peer| peer.id != "s-3"),
            "our own announcement is not a destination: {peers:?}"
        );

        // One that is no longer offered is no longer a destination.
        app.adopt_offered_peers(vec![offered(
            "s-2",
            "Otra ventana",
            "web",
            &here,
            "inst-vecina",
            false,
        )]);
        assert!(app.session_peers.get("s-1").is_none(), "{:?}", app.session_peers.list());
        assert!(app.session_peers.get("s-2").is_some());
    }

    /// `off` is a refusal with words: the machine that says no tells the sender
    /// why, instead of dropping the message in silence. `ask` owes nothing yet —
    /// the person's answer is what travels back.
    #[test]
    fn a_machine_that_says_off_answers_the_sender_instead_of_dropping_it() {
        let mut app = App::default();
        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Off);
        app.sync_peer_sessions();
        let id = app.active_session_id.clone().unwrap();

        let outcome = app.receive_remote_peer(&id, relayed("m-1", "casa/fix-build", "traigo un parche"));

        assert!(matches!(outcome, PeerSend::Refused { .. }), "{outcome:?}");
        assert_eq!(app.peer_reply_out.len(), 1, "the sender is owed an answer");
        let reply = &app.peer_reply_out[0];
        assert_eq!(reply.to, "b", "it goes to the session that wrote");
        assert_eq!(reply.body["to"], "b");
        assert_eq!(reply.body["reply_to"], "m-1", "it answers the refused one");
        assert_eq!(reply.body["from_id"], id);
        let from = reply.body["from"].as_str().unwrap().to_string();
        assert!(
            from.ends_with(&app.session_label(&id)),
            "the answer says which session refused it: {from}"
        );
        assert!(
            reply.body["text"]
                .as_str()
                .unwrap()
                .contains("peers.remote = off"),
            "{}",
            reply.body["text"]
        );

        let mut asking_app = asking();
        let asking_id = asking_app.active_session_id.clone().unwrap();
        asking_app.receive_remote_peer(&asking_id, relayed("m-2", "casa/fix-build", "otra cosa"));
        assert!(
            asking_app.peer_reply_out.is_empty(),
            "ask holds it: the answer is the person's, not the machine's"
        );
    }

    /// The body of that answer crosses to another machine and is read by the
    /// model there, so it is English even from a window in Spanish: this side
    /// cannot know the reader's language, and every tool result the model sees
    /// is English.
    #[test]
    fn the_refusal_that_crosses_is_english_even_from_a_spanish_window() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Off);
        app.sync_peer_sessions();
        let id = app.active_session_id.clone().unwrap();

        app.receive_remote_peer(&id, relayed("m-3", "casa/fix-build", "traigo un parche"));

        let body = app.peer_reply_out[0].body["text"]
            .as_str()
            .expect("the answer carries words")
            .to_string();
        assert!(
            body.contains("this machine does not take messages from other machines"),
            "the sender's model reads English: {body}"
        );
        assert!(
            body.is_ascii() && !body.contains('«') && !body.contains('»'),
            "no Spanish punctuation in what the model reads: {body}"
        );
    }

    /// What crosses is the message the registry built: the id too, so the
    /// destination sees a repeated relay as one message and an answer can name
    /// it.
    #[test]
    fn a_message_leaves_for_another_machine_with_who_wrote_it_and_its_id() {        let message = PeerMessage {
            id: "m-1".into(),
            from_id: "a".into(),
            from: "casa/workstation".into(),
            to_id: "b".into(),
            to: "oficina/fix-build".into(),
            text: "traigo un parche".into(),
            reply_to: Some("m-0".into()),
            wake: true,
            ts: "2026-12-06T00:00:00Z".into(),
        };

        let relayed = relayed_message(&message);

        assert_eq!(relayed.id, "m-1");
        assert_eq!(relayed.from, "casa/workstation");
        assert_eq!(relayed.from_id, "a");
        assert_eq!(relayed.text, "traigo un parche");
        assert_eq!(relayed.reply_to.as_deref(), Some("m-0"));
        assert!(relayed.wake);
    }

    /// 11-12-2026 (25.2): an answer the server was holding comes in by the same
    /// door as one that arrived down the owner link — this client's
    /// `peers.remote` applies to it — and a row for a session this window does
    /// not hold is dropped rather than refused as a strange one.
    #[test]
    fn an_answer_taken_from_the_inbox_enters_like_a_relayed_one() {
        let mut app = App::default();
        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Ask);
        app.sync_peer_sessions();
        let id = app.active_session_id.clone().unwrap();
        let answer = || RemotePeerMessage {
            id: "m-2".into(),
            from_id: "b".into(),
            from: "casa/fix-build".into(),
            text: "no, gracias".into(),
            reply_to: Some("m-1".into()),
            wake: false,
            ts: "2026-12-11T00:00:00Z".into(),
        };
        {
            let mut taken = app.peer_taken_inbox.lock().expect("the taken inbox");
            taken.push(("otra".into(), answer()));
            taken.push((id.clone(), answer()));
        }

        assert!(app.poll_peer_taken_inbox(), "there was something to take");

        let held = app.session_peers.held();
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(held[0].id, "m-2");
        assert_eq!(held[0].reply_to.as_deref(), Some("m-1"));
        assert_eq!(held[0].to_id, id);
        assert!(
            !app.poll_peer_taken_inbox(),
            "a look that brings nothing has nothing to say"
        );
    }

    // ---- the shared-worktree notice (encargo 272) --------------------------

    /// `git` for the fixture, with its own identity and without the machine's
    /// config, like the `/review` tests: a `commit.gpgsign` in somebody's
    /// global file must not turn these tests red.
    fn git_ok(dir: &std::path::Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// A git repository with one commit. `None` when this machine has no git.
    fn git_repo() -> Option<tempfile::TempDir> {
        if !std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
        {
            return None;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        if !git_ok(dir.path(), &["init", "-q"]) {
            return None;
        }
        std::fs::write(dir.path().join("a.txt"), "v1\n").unwrap();
        git_ok(dir.path(), &["add", "a.txt"]);
        git_ok(dir.path(), &["commit", "-q", "-m", "uno"]);
        Some(dir)
    }

    /// An app with two sessions, both working in `dir`.
    fn app_in(dir: &std::path::Path) -> (App, String, String) {
        let mut app = App::default();
        let first = app.active_session_id.clone().unwrap();
        app.new_session();
        let second = app.active_session_id.clone().unwrap();
        for id in [&first, &second] {
            if let Some(state) = app.sessions.get_mut(id) {
                state.workspace_dir = Some(dir.to_path_buf());
                state.is_agent_running = true;
            }
        }
        (app, first, second)
    }

    /// Two live sessions in the same worktree warn — once — and a different
    /// session appearing warns again.
    #[tokio::test]
    async fn two_live_sessions_in_the_same_worktree_warn_once() {
        let Some(dir) = git_repo() else { return };
        let (mut app, first, second) = app_in(dir.path());
        let other_name = peer_name(&second, app.sessions.get(&second).unwrap());

        app.notice_shared_worktree(&first, dir.path()).await;

        // The person: one card naming the other session.
        assert_eq!(app.toasts.iter().count(), 1, "one card");
        let card = app.toasts.iter().next().unwrap();
        assert!(
            card.body.contains(&other_name),
            "the card names the other session: {}",
            card.body
        );
        // The model: one note on the runtime channel, naming the other.
        let notes = &app.sessions.get(&first).unwrap().pending_runtime_notes;
        assert_eq!(notes.len(), 1, "one note");
        assert!(notes[0].contains(&other_name), "{}", notes[0]);
        assert!(notes[0].contains("Do not undo"), "{}", notes[0]);

        // Once: the same pair does not warn again.
        app.notice_shared_worktree(&first, dir.path()).await;
        assert_eq!(app.toasts.iter().count(), 1, "no second card");
        assert_eq!(
            app.sessions.get(&first).unwrap().pending_runtime_notes.len(),
            1,
            "no second note"
        );

        // A different session appearing does warn again.
        app.new_session();
        let third = app.active_session_id.clone().unwrap();
        app.sessions.get_mut(&third).unwrap().workspace_dir = Some(dir.path().to_path_buf());
        app.sessions.get_mut(&third).unwrap().is_agent_running = true;
        app.notice_shared_worktree(&first, dir.path()).await;
        assert_eq!(app.shared_folder_toasted.len(), 2, "a new session warns");
        assert_eq!(
            app.sessions.get(&first).unwrap().pending_runtime_notes.len(),
            2,
            "and the model hears about it"
        );
    }

    /// A session that closed does not count: it is no longer in the window.
    #[tokio::test]
    async fn a_closed_session_does_not_warn() {
        let Some(dir) = git_repo() else { return };
        let (mut app, first, second) = app_in(dir.path());
        app.sessions.remove(&second);

        app.notice_shared_worktree(&first, dir.path()).await;

        assert_eq!(app.toasts.iter().count(), 0);
        assert!(app.sessions.get(&first).unwrap().pending_runtime_notes.is_empty());
    }

    /// A session that is open but at rest is not working in the folder.
    #[tokio::test]
    async fn a_session_at_rest_does_not_warn_until_it_works() {
        let Some(dir) = git_repo() else { return };
        let (mut app, first, second) = app_in(dir.path());
        app.sessions.get_mut(&second).unwrap().is_agent_running = false;
        app.notice_shared_worktree(&first, dir.path()).await;
        assert_eq!(app.toasts.iter().count(), 0, "at rest: nothing to say");

        app.sessions.get_mut(&second).unwrap().is_agent_running = true;
        app.notice_shared_worktree(&first, dir.path()).await;
        assert_eq!(app.toasts.iter().count(), 1, "working: now it warns");
    }

    /// Two worktrees of one repository do not step on each other.
    #[tokio::test]
    async fn two_worktrees_of_one_repo_do_not_warn() {
        let Some(dir) = git_repo() else { return };
        let holder = tempfile::tempdir().unwrap();
        let other = holder.path().join("wt");
        assert!(git_ok(
            dir.path(),
            &[
                "worktree",
                "add",
                "-b",
                "blazer/other",
                &other.to_string_lossy(),
                "HEAD"
            ]
        ));
        let (mut app, first, second) = app_in(dir.path());
        app.sessions.get_mut(&second).unwrap().workspace_dir = Some(other);

        app.notice_shared_worktree(&first, dir.path()).await;

        assert_eq!(app.toasts.iter().count(), 0, "two worktrees never warn");
        assert!(app.sessions.get(&first).unwrap().pending_runtime_notes.is_empty());
    }

    /// Two subfolders of one worktree do step on each other.
    #[tokio::test]
    async fn two_subfolders_of_one_worktree_do_warn() {
        let Some(dir) = git_repo() else { return };
        let sub = dir.path().join("crates").join("deep");
        std::fs::create_dir_all(&sub).unwrap();
        let (mut app, first, second) = app_in(dir.path());
        app.sessions.get_mut(&second).unwrap().workspace_dir = Some(sub);

        app.notice_shared_worktree(&first, dir.path()).await;

        assert_eq!(app.toasts.iter().count(), 1, "subfolders share the root");
    }

    /// Outside git there is no worktree to step on.
    #[tokio::test]
    async fn outside_git_nobody_warns() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, first, _second) = app_in(dir.path());

        app.notice_shared_worktree(&first, dir.path()).await;

        assert_eq!(app.toasts.iter().count(), 0);
        assert!(app.sessions.get(&first).unwrap().pending_runtime_notes.is_empty());
    }

    /// The own session's subagents neither trigger the notice nor are named
    /// in it.
    #[tokio::test]
    async fn a_sessions_own_subagents_do_not_warn() {
        let Some(dir) = git_repo() else { return };
        let (mut app, first, second) = app_in(dir.path());
        {
            let state = app.sessions.get_mut(&second).unwrap();
            state.is_subagent = true;
            state.parent_session_id = Some(first.clone());
        }

        app.notice_shared_worktree(&first, dir.path()).await;
        assert_eq!(app.toasts.iter().count(), 0, "own subagents are not named");

        // A subagent starting a turn gets no notice of its own either.
        app.notice_shared_worktree(&second, dir.path()).await;
        assert_eq!(app.toasts.iter().count(), 0);
        assert!(app.sessions.get(&second).unwrap().pending_runtime_notes.is_empty());
    }

    /// Another window of this machine, answering with the sessions it has.
    struct OtherWindow {
        sessions: std::sync::Mutex<Vec<PeerRegistration>>,
    }

    impl blazer_core::peer_sessions::Neighbours for OtherWindow {
        fn sessions(&self) -> futures::future::BoxFuture<'static, Vec<PeerRegistration>> {
            let found = self.sessions.lock().unwrap().clone();
            Box::pin(async move { found })
        }
        fn deliver(
            &self,
            _: PeerMessage,
        ) -> futures::future::BoxFuture<'static, PeerSend> {
            unreachable!("nothing is sent here")
        }
    }

    /// Another window in the same worktree warns; once it closes, the next
    /// look brings nobody and nothing new is said.
    #[tokio::test]
    async fn another_window_in_the_same_worktree_warns_and_a_closed_one_does_not() {
        let Some(dir) = git_repo() else { return };
        let mut app = App::default();
        let first = app.active_session_id.clone().unwrap();
        app.sessions.get_mut(&first).unwrap().workspace_dir = Some(dir.path().to_path_buf());
        let window = std::sync::Arc::new(OtherWindow {
            sessions: std::sync::Mutex::new(vec![PeerRegistration {
                id: "b".into(),
                name: "fix-build".into(),
                project: "repo".into(),
                cwd: Some(dir.path().to_string_lossy().to_string()),
                machine: "casa".into(),
                home: PeerHome::Machine,
                state: PeerState::Working,
            }]),
        });
        app.session_peers.set_neighbours(window.clone());

        app.notice_shared_worktree(&first, dir.path()).await;

        assert_eq!(app.toasts.iter().count(), 1);
        let card = app.toasts.iter().next().unwrap();
        assert!(card.body.contains("fix-build"), "{}", card.body);
        let notes = &app.sessions.get(&first).unwrap().pending_runtime_notes;
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("fix-build"), "{}", notes[0]);

        // The window closed: the look brings nobody now.
        window.sessions.lock().unwrap().clear();
        app.notice_shared_worktree(&first, dir.path()).await;
        assert_eq!(
            app.toasts.iter().count(),
            1,
            "no new card for a window that closed"
        );
        assert_eq!(
            app.sessions.get(&first).unwrap().pending_runtime_notes.len(),
            1,
            "no new note either"
        );
    }
}
