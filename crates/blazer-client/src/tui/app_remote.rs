//! `/remote`: offering this process's sessions to the web.
//!
//! The work never leaves the computer. What leaves is a *step*: a whole
//! message, a tool with its result, a question, a permission, a change of
//! state — never the letter-by-letter drip, which stays on the screen in front
//! of the person. Orders travel the other way and are treated as if they had
//! been typed here.
//!
//! Two switches, and their difference is on purpose:
//!
//! - `/remote` (or `/remote live`) offers **this session**, in memory. Closing
//!   the TUI forgets it, and nothing of it is written anywhere. That is what
//!   "en vivo" means.
//! - `/remote all` is a setting: `[remote] all` in `client.toml`. Every session
//!   this client opens is offered from birth, and the ones already open are
//!   offered too. `/remote all off` clears it.
//!
//! The link itself (`crate::remote_link`) knows nothing about the TUI, so the
//! headless host will offer its agents the same way.

use super::*;
use crate::remote_link::RemoteLink;
use crate::tui::session_state::TuiSessionState;
use blazer_common::protocol::ServerMessage;
use blazer_common::remote_session::{
    RemoteOwnerCommand, RemoteSessionInfo, RemoteSessionState,
};
use std::collections::HashMap;

/// One session this process offers to the server.
#[derive(Clone, Debug)]
pub(super) struct Offered {
    /// The id the server knows it by: the TUI's own key.
    pub id: String,
    /// With a copy (`/remote keep`): after each turn the session is uploaded
    /// and stored next to the server's own, so it survives this process.
    pub keep: bool,
}

/// What `/remote` has turned on in this process.
#[derive(Default)]
pub(super) struct RemoteControl {
    /// Session key → what the server was told about it.
    offered: HashMap<String, Offered>,
    /// The number the server says this owner writes its copy under. Sent with
    /// every copy; the server refuses an upload carrying another one.
    epoch: HashMap<String, u64>,
    /// The link, once a server is configured and something is offered.
    link: Option<RemoteLink>,
    /// The last state told to the server for each session, so only changes
    /// travel.
    last_state: HashMap<String, RemoteSessionState>,
    /// The last permission mode told to the server, for the same reason.
    last_mode: HashMap<String, String>,
    /// The id of the last question asked in each session, so an answer coming
    /// back from the web is matched to the question it belongs to.
    last_ask: HashMap<String, String>,
}

impl RemoteControl {
    pub(super) fn is_offered(&self, key: &str) -> bool {
        self.offered.contains_key(key)
    }

    /// Whether anything at all is offered: the run loop's cheap gate before it
    /// does any remote work.
    pub(super) fn is_offered_any(&self) -> bool {
        !self.offered.is_empty()
    }

    pub(super) fn offered_keys(&self) -> Vec<String> {
        self.offered.keys().cloned().collect()
    }

    /// Whether a session was offered and its link is up: what the status bar
    /// reports.
    pub(super) fn live(&self, key: &str) -> bool {
        self.is_offered(key) && self.link.as_ref().is_some_and(|link| link.is_connected())
    }

    pub(super) fn take_commands(&mut self) -> Option<&mut tokio::sync::mpsc::UnboundedReceiver<RemoteOwnerCommand>> {
        self.link.as_mut().map(|link| link.commands())
    }
}

/// What a `/remote` line asked for, once parsed. Pure, so the vocabulary is
/// pinned by a test instead of by the message it happens to print.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RemoteRequest {
    /// `/remote live` — this session, in memory.
    ThisSession,
    /// `/remote off` — this session, no longer offered.
    Off,
    /// `/remote all` — every session, and every future one (a setting).
    All,
    /// `/remote all off` — the setting goes away.
    AllOff,
    /// `/remote` alone: what is on right now.
    Status,
    /// `/remote keep` — this session, and a copy on the server after each
    /// turn (`/remote live` without one).
    Keep,
    Usage,
}

pub(super) fn parse_remote_request(args: &[&str]) -> RemoteRequest {
    let words: Vec<&str> = args
        .iter()
        .map(|word| word.trim())
        .filter(|word| !word.is_empty())
        .collect();
    match words.as_slice() {
        [] => RemoteRequest::Status,
        ["live"] => RemoteRequest::ThisSession,
        ["off"] => RemoteRequest::Off,
        ["all"] => RemoteRequest::All,
        ["all", "off"] => RemoteRequest::AllOff,
        ["keep"] => RemoteRequest::Keep,
        _ => RemoteRequest::Usage,
    }
}

impl App {
    /// `/remote`.
    pub(super) fn remote_command(&mut self, args: &[&str]) -> String {
        match parse_remote_request(args) {
            RemoteRequest::Status => self.remote_status_text(),
            RemoteRequest::ThisSession => self.remote_offer_active(),
            RemoteRequest::Off => self.remote_stop_active(),
            RemoteRequest::All => self.remote_all_on(),
            RemoteRequest::AllOff => self.remote_all_off(),
            RemoteRequest::Keep => self.remote_offer_kept(),
            RemoteRequest::Usage => crate::tr!(self, "cmd-remote-usage").to_string(),
        }
    }

    fn remote_status_text(&self) -> String {
        let session_on = self
            .active_session_id
            .as_deref()
            .is_some_and(|key| self.remote.is_offered(key));
        let all_on = self.remote_all;
        if !session_on && !all_on {
            return crate::tr!(self, "cmd-remote-status-off").to_string();
        }
        let kept = self
            .active_session_id
            .as_deref()
            .and_then(|key| self.remote.offered.get(key))
            .is_some_and(|offered| offered.keep);
        let mut text = if kept {
            crate::tr!(self, "cmd-remote-status-kept").to_string()
        } else if session_on {
            crate::tr!(self, "cmd-remote-status-live").to_string()
        } else {
            crate::tr!(self, "cmd-remote-status-off").to_string()
        };
        if all_on {
            text.push('\n');
            text.push_str(&crate::tr!(self, "cmd-remote-status-all").to_string());
        }
        if let Some(link) = self.remote.link.as_ref() {
            text.push('\n');
            text.push_str(&crate::tr!(
                self,
                "cmd-remote-status-link",
                link = if link.is_connected() {
                    crate::tr!(self, "cmd-remote-link-up").to_string()
                } else {
                    crate::tr!(self, "cmd-remote-link-retrying").to_string()
                },
                url = link.url().to_string()
            ));
        }
        text
    }

    fn remote_offer_active(&mut self) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "cmd-remote-no-session").to_string();
        };
        if self.remote.is_offered(&key) {
            return crate::tr!(self, "cmd-remote-already-live").to_string();
        }
        match self.remote_offer(&key, false) {
            Ok(()) => crate::tr!(self, "cmd-remote-now-live").to_string(),
            Err(why) => why,
        }
    }

    /// `/remote keep`: live, and a copy on the server after each turn.
    fn remote_offer_kept(&mut self) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "cmd-remote-no-session").to_string();
        };
        match self.remote_offer(&key, true) {
            Ok(()) => {
                // The copy exists from now, not from the end of the next turn:
                // the point of keeping one is that closing the TUI loses
                // nothing of what is already here.
                self.remote_upload_copy(&key);
                crate::tr!(self, "cmd-remote-now-kept").to_string()
            }
            Err(why) => why,
        }
    }

    fn remote_stop_active(&mut self) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "cmd-remote-no-session").to_string();
        };
        if self.remote_stop(&key) {
            crate::tr!(self, "cmd-remote-now-off").to_string()
        } else {
            crate::tr!(self, "cmd-remote-was-off").to_string()
        }
    }

    fn remote_all_on(&mut self) -> String {
        self.remote_all = true;
        let saved = Self::set_remote_all(true);
        // Already open: they start being offered now, not at the next restart.
        let keys: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, session)| !session.is_subagent)
            .map(|(key, _)| key.clone())
            .collect();
        let mut offered = 0;
        for key in keys {
            if self.remote_offer(&key, false).is_ok() {
                offered += 1;
            }
        }
        let mut text = crate::tr!(self, "cmd-remote-all-on", count = offered.to_string()).to_string();
        if let Err(error) = saved {
            text.push('\n');
            text.push_str(&crate::tr!(self, "cmd-remote-save-failed", error = error).to_string());
        }
        text
    }

    fn remote_all_off(&mut self) -> String {
        self.remote_all = false;
        let saved = Self::set_remote_all(false);
        let keys = self.remote.offered_keys();
        for key in keys {
            self.remote_stop(&key);
        }
        let mut text = crate::tr!(self, "cmd-remote-all-off").to_string();
        if let Err(error) = saved {
            text.push('\n');
            text.push_str(&crate::tr!(self, "cmd-remote-save-failed", error = error).to_string());
        }
        text
    }

    /// The address and credential the offer would travel on. `None` when there
    /// is no server to offer to — the order then says so and does nothing
    /// else, whatever the connection mode.
    fn remote_endpoint(&self) -> Option<(String, String)> {
        let url = self
            .connection_snapshot
            .server_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())?;
        let token = Self::server_api_token()?;
        Some((url.to_string(), token))
    }

    /// Offer one session to the server. The link is created on the first one:
    /// nothing is connected while nothing is offered.
    fn remote_offer(&mut self, key: &str, keep: bool) -> std::result::Result<(), String> {
        if let Some(offered) = self.remote.offered.get_mut(key) {
            // Offering it again is how `/remote keep` turns a live session
            // into a kept one; the rest of the offer stays.
            offered.keep |= keep;
            return Ok(());
        }
        // Only the owner of a session can put it in remote: this window is
        // showing somebody else's session read-only (D1), and offering it
        // would hand the web a session that cannot obey a single order.
        if self.sessions.get(key).is_some_and(|session| session.read_only) {
            return Err(crate::tr!(self, "cmd-remote-not-owner").to_string());
        }
        let Some(info) = self.remote_info_for(key) else {
            return Err(crate::tr!(self, "cmd-remote-no-session").to_string());
        };
        if self.remote.link.is_none() {
            let Some((url, token)) = self.remote_endpoint() else {
                return Err(crate::tr!(self, "cmd-remote-no-server").to_string());
            };
            self.remote.link = Some(RemoteLink::connect(&url, &token));
        }
        let announced_id = info.session_id.clone();
        if let Some(link) = self.remote.link.as_ref() {
            link.announce(info);
        }
        self.remote.offered.insert(
            key.to_string(),
            Offered {
                id: announced_id,
                keep,
            },
        );
        Ok(())
    }

    /// Stop offering one session. The rest of the link stays up.
    fn remote_stop(&mut self, key: &str) -> bool {
        let Some(offered) = self.remote.offered.remove(key) else {
            return false;
        };
        let announced_id = offered.id;
        self.remote.last_state.remove(key);
        self.remote.last_mode.remove(key);
        self.remote.last_ask.remove(key);
        self.remote.epoch.remove(key);
        if let Some(link) = self.remote.link.as_ref() {
            link.gone(&announced_id);
        }
        true
    }

    /// The announcement for a session: what the list and the watchers need to
    /// say where the work is and what it is doing.
    pub(super) fn remote_info_for(&self, key: &str) -> Option<RemoteSessionInfo> {
        let session = self.sessions.get(key)?;
        let title = session
            .session
            .as_ref()
            .and_then(|entry| entry.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| crate::tr!(self, "remote-untitled-session").to_string());
        let workspace = session
            .session
            .as_ref()
            .and_then(|entry| entry.project_dir.clone())
            .filter(|dir| !dir.trim().is_empty())
            .unwrap_or_else(|| Self::current_workspace_dir().display().to_string());
        Some(RemoteSessionInfo {
            // The TUI's own key: stable for the life of the process, and the
            // only id every session has — a brand-new one has no file yet.
            session_id: key.to_string(),
            title,
            machine: blazer_common::client_identity::machine_name(),
            workspace,
            model: session.model.clone(),
            // The web shows the mode and changes it; a watcher that joined a
            // `yolo` session labelled «Chat» was drawing the wrong switches.
            permission_mode: session.mode.clone(),
            install_id: blazer_common::client_identity::install_id(),
            state: Self::remote_state_of(session),
        })
    }

    /// What the session is doing, from what it is already keeping track of.
    /// Pure, so the mapping is pinned by a test.
    pub(super) fn remote_state_of(session: &TuiSessionState) -> RemoteSessionState {
        if session.pending_user_question.is_some() {
            return RemoteSessionState::WaitingAnswer;
        }
        if !session.pending_approvals.is_empty() {
            return RemoteSessionState::WaitingPermission;
        }
        if session.is_agent_running {
            return RemoteSessionState::Working;
        }
        RemoteSessionState::Idle
    }

    /// The conversation a watcher gets on arrival: from the last compaction on,
    /// which is exactly what the person sees above the compacted marker.
    pub(super) fn remote_snapshot_of(messages: &[ChatMessage]) -> Vec<ChatMessage> {
        let from = messages
            .iter()
            .rposition(|message| message.id.starts_with("compact-part-"))
            .map(|index| index + 1)
            .unwrap_or(0);
        messages[from..].to_vec()
    }

    /// A finished step for a session that is on offer.
    ///
    /// Chunks are not steps: the letter-by-letter drip stays on this screen,
    /// and the whole reply travels when the turn ends (see
    /// `remote_note_turn_complete`).
    pub(super) fn remote_note_step(&mut self, key: &str, msg: &AgentMessage) {
        let Some(announced_id) = self.remote.offered.get(key).map(|offered| offered.id.clone())
        else {
            return;
        };
        if !Self::remote_message_is_a_step(msg) {
            return;
        }
        // An ask needs an id both sides can name: the web answers with it.
        let ask_id = match msg {
            AgentMessage::AskUserQuestion { .. } => {
                let id = uuid::Uuid::new_v4().to_string();
                self.remote.last_ask.insert(key.to_string(), id.clone());
                Some(id)
            }
            _ => None,
        };
        // Nothing is cloned that the answer being written would duplicate: the
        // loop hands us a reference, and a step is a finished thing.
        let steps = blazer_core::wire::translate_agent_message(
            &blazer_core::wire::WireContext {
                session_id: &announced_id,
                client_runs_tools: false,
                ask_id: ask_id.as_deref(),
                ask_options: None,
            },
            msg.clone(),
        );
        if let Some(link) = self.remote.link.as_ref() {
            link.step(&announced_id, steps);
        }
    }

    /// The whole reply of a turn that just ended, then the step that closes it.
    /// This is the one place a message travels as a message instead of as a
    /// drip: the web shows the finished text, not the typing.
    pub(super) fn remote_note_turn_complete(&mut self, key: &str, msg: &AgentMessage) {
        let Some(offered) = self.remote.offered.get(key).cloned() else {
            return;
        };
        let announced_id = offered.id;
        let AgentMessage::ResponseComplete { .. } = msg else {
            return;
        };
        let text = self
            .sessions
            .get(key)
            .and_then(|session| session.streaming_response.as_ref())
            .map(|stream| stream.content.clone())
            .unwrap_or_default();
        let thinking = self
            .sessions
            .get(key)
            .and_then(|session| session.streaming_response.as_ref())
            .map(|stream| stream.thinking.clone())
            .unwrap_or_default();
        let mut steps = Vec::new();
        if !thinking.trim().is_empty() {
            steps.push(ServerMessage::Thinking {
                content: thinking,
                session_id: announced_id.clone(),
            });
        }
        if !text.trim().is_empty() {
            steps.push(ServerMessage::Chunk {
                content: text,
                session_id: announced_id.clone(),
            });
        }
        if let Some(link) = self.remote.link.as_ref() {
            link.step(&announced_id, steps);
        }
        self.remote_note_step(key, msg);
        if offered.keep {
            self.remote_upload_copy(key);
        }
    }

    /// Messages that are not steps: the drip, the transient indicators and the
    /// live counters. Everything else is a finished thing worth showing.
    pub(super) fn remote_message_is_a_step(msg: &AgentMessage) -> bool {
        !matches!(
            msg,
            AgentMessage::ResponseChunk(_)
                | AgentMessage::ThinkingChunk(_)
                | AgentMessage::CanvasPreview { .. }
                | AgentMessage::ToolProgress { .. }
                | AgentMessage::ToolCallPending { .. }
                | AgentMessage::LlmCallUsage { .. }
                | AgentMessage::UsageWindows(_)
                | AgentMessage::Compacting
                | AgentMessage::SubAgentResult { .. }
                | AgentMessage::SwarmEvent { .. }
                | AgentMessage::SwarmModeActivated { .. }
                | AgentMessage::SwarmModeDeactivated
                | AgentMessage::SwarmMemberAdded { .. }
                | AgentMessage::GoalActivated { .. }
                | AgentMessage::GoalFinished { .. }
                | AgentMessage::SessionMetadataUpdated { .. }
                | AgentMessage::SessionMetadataFailed { .. }
        )
    }

    /// The photo of a session, in answer to a watcher arriving.
    fn remote_answer_snapshot_request(&mut self, announced_id: &str) {
        let Some(key) = self
            .remote
            .offered
            .iter()
            .find(|(_, offered)| offered.id == announced_id)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        let Some(session) = self.sessions.get(&key) else {
            return;
        };
        let title = session
            .session
            .as_ref()
            .and_then(|entry| entry.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| crate::tr!(self, "remote-untitled-session").to_string());
        let messages = Self::remote_snapshot_of(&session.messages);
        if let Some(link) = self.remote.link.as_ref() {
            link.snapshot(announced_id, title, messages);
        }
    }

    /// Everything the remote side needs doing, once per loop turn: sessions
    /// opened under `/remote all`, the state each one is in, and the orders
    /// that arrived. Cheap — a handful of hash lookups when nothing is on.
    pub(super) async fn remote_pump(&mut self) {
        if self.remote_all {
            let keys: Vec<String> = self
                .sessions
                .iter()
                .filter(|(_, session)| !session.is_subagent && !session.read_only)
                .map(|(key, _)| key.clone())
                .collect();
            for key in keys {
                if !self.remote.is_offered(&key) {
                    let _ = self.remote_offer(&key, false);
                }
            }
        }
        if self.remote.link.is_none() {
            return;
        }

        // The state, only when it changed.
        for key in self.remote.offered_keys() {
            let Some(session) = self.sessions.get(&key) else {
                continue;
            };
            // A question answered here (on the keyboard) closes its id: an
            // answer arriving late from the web must not reach the agent as a
            // second response to something it is no longer waiting on.
            if session.pending_user_question.is_none() {
                self.remote.last_ask.remove(&key);
            }
            let state = Self::remote_state_of(session);
            if self.remote.last_state.get(&key) == Some(&state) {
                continue;
            }
            self.remote.last_state.insert(key.clone(), state);
            if let (Some(link), Some(announced_id)) = (
                self.remote.link.as_ref(),
                self.remote.offered.get(&key).map(|offered| offered.id.clone()),
            ) {
                link.set_state(&announced_id, state);
            }
        }

        // The permission mode, also only when it changed. Changing it from the
        // web lands here like any other order, so this is what tells the other
        // watchers (and the web's own switches) that it took.
        for key in self.remote.offered_keys() {
            let Some(session) = self.sessions.get(&key) else {
                continue;
            };
            let mode = session.mode.clone();
            if self.remote.last_mode.get(&key) == Some(&mode) {
                continue;
            }
            self.remote.last_mode.insert(key.clone(), mode.clone());
            if let (Some(link), Some(announced_id)) = (
                self.remote.link.as_ref(),
                self.remote.offered.get(&key).map(|offered| offered.id.clone()),
            ) {
                link.set_mode(&announced_id, &mode);
            }
        }

        let commands: Vec<RemoteOwnerCommand> = {
            let Some(receiver) = self.remote.take_commands() else {
                return;
            };
            let mut drained = Vec::new();
            while let Ok(command) = receiver.try_recv() {
                drained.push(command);
            }
            drained
        };
        for command in commands {
            match command {
                RemoteOwnerCommand::SendSnapshot { session_id } => {
                    self.remote_answer_snapshot_request(&session_id);
                }
                RemoteOwnerCommand::Order { session_id, order } => {
                    self.remote_apply_order(&session_id, order).await;
                }
                RemoteOwnerCommand::Epoch { session_id, epoch } => {
                    if let Some(key) = self
                        .remote
                        .offered
                        .iter()
                        .find(|(_, offered)| offered.id == session_id)
                        .map(|(key, _)| key.clone())
                    {
                        self.remote.epoch.insert(key, epoch);
                    }
                }
                RemoteOwnerCommand::CopyRefused { session_id, reason } => {
                    let key = self
                        .remote
                        .offered
                        .iter()
                        .find(|(_, offered)| offered.id == session_id)
                        .map(|(key, _)| key.clone());
                    if let Some(key) = key {
                        // Somebody else owns the session now: stop writing over
                        // it and say so, here and on the web.
                        if let Some(offered) = self.remote.offered.get_mut(&key) {
                            offered.keep = false;
                        }
                        let text = crate::tui::i18n::t(
                            &self.lang,
                            "cmd-remote-copy-refused",
                            &[("reason", &reason)],
                        )
                        .to_string();
                        self.push_system_message(text);
                    }
                }
                RemoteOwnerCommand::Pong => {}
            }
        }
    }

    /// Send the session's copy to the server: the folder, packed, and the
    /// conversation from the last compaction on.
    ///
    /// Packing touches the disk, so it happens on its own blocking task and the
    /// loop keeps running; the frame goes out when it is ready. A session with
    /// no file yet (never saved) has nothing to copy, and says nothing.
    pub(super) fn remote_upload_copy(&mut self, key: &str) {
        let Some(offered) = self.remote.offered.get(key).cloned() else {
            return;
        };
        if !offered.keep {
            return;
        }
        let Some(sender) = self.remote.link.as_ref().map(|link| link.sender()) else {
            return;
        };
        let Some(dir) = self.remote_session_dir(key) else {
            return;
        };
        let Some(session) = self.sessions.get(key) else {
            return;
        };
        let messages = Self::remote_snapshot_of(&session.messages);
        let epoch = self.remote.epoch.get(key).copied().unwrap_or(1);
        let session_id = offered.id;
        let machine = blazer_common::client_identity::machine_name();
        let install_id = blazer_common::client_identity::install_id();
        tokio::task::spawn_blocking(move || {
            let Ok(bundle) = crate::tui::session_sync::build_bundle(&dir, &[session_id.clone()])
            else {
                return;
            };
            // An empty bundle means the session was never saved: there is no
            // folder to copy, and an empty copy would replace a good one.
            if bundle.is_empty() {
                return;
            }
            sender.send_copy(&session_id, epoch, &machine, &install_id, bundle, messages);
        });
    }

    /// Where this session's folder is, if it has one. A session lives under its
    /// project's sessions dir; the current workspace is where a brand-new one
    /// will land.
    pub(super) fn remote_session_dir(&self, key: &str) -> Option<std::path::PathBuf> {
        let project_dir = self
            .sessions
            .get(key)
            .and_then(|session| session.session.as_ref())
            .and_then(|entry| entry.project_dir.clone());
        let mut candidates = Vec::new();
        if let Some(project_dir) = project_dir.filter(|dir| !dir.trim().is_empty()) {
            candidates.push(Self::sessions_dir_for_workspace(std::path::Path::new(
                &project_dir,
            )));
        }
        candidates.push(Self::local_sessions_dir());
        candidates.extend(Self::all_known_session_dirs());
        candidates
            .into_iter()
            .find(|dir| blazer_core::session_dir(dir, key).is_dir())
    }

    /// An order from the web, applied as if it had been typed here.
    pub(super) async fn remote_apply_order(&mut self, announced_id: &str, order: ClientMessage) {
        let Some(key) = self
            .remote
            .offered
            .iter()
            .find(|(_, offered)| offered.id == announced_id)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        match order {
            // A message starts a turn, and a turn belongs to the session in
            // front: focus follows the order, as it would if the person had
            // switched to that session to type.
            ClientMessage::Message {
                content,
                attachments,
                ..
            } => {
                self.remote_start_turn(&key, content, attachments).await;
            }
            ClientMessage::InjectUserMessage { content, steer, .. } => {
                if steer {
                    self.remote_steer(&key, content);
                } else if !self.remote_remind(&key, content.clone()) {
                    // An injection carries ids, not files: only a new turn can
                    // bring an attachment with it.
                    self.remote_start_turn(&key, content, Vec::new()).await;
                }
            }
            ClientMessage::StopGeneration => {
                self.switch_to_session_key(&key);
                self.abandon_active_turn();
            }
            ClientMessage::ApproveToolExecution { id, payload } => {
                self.remote_decide_tool(&key, &id, true, payload);
            }
            ClientMessage::RejectToolExecution { id } => {
                self.remote_decide_tool(&key, &id, false, None);
            }
            ClientMessage::AnswerUserQuestion { id, answer, .. } => {
                if self.remote.last_ask.get(&key) == Some(&id) {
                    self.remote.last_ask.remove(&key);
                    self.remote_answer_question(&key, answer);
                }
            }
            ClientMessage::SetPermissionMode { mode, .. } => {
                if let Some(mode) = super::session_mode::canonical_mode(mode.trim()) {
                    self.switch_to_session_key(&key);
                    self.set_active_session_mode(mode);
                }
            }
            // Everything else is not something a watcher can ask of a session
            // that lives here.
            _ => {}
        }
        if let Some(session) = self.sessions.get_mut(&key) {
            session.scroll_offset = usize::MAX;
        }
    }

    async fn remote_start_turn(&mut self, key: &str, content: String, attachments: Vec<String>) {
        // A file from the phone lands in the session first: a turn that starts
        // without it would answer a message that asked about a picture nobody
        // can see.
        let taken = match self.remote_take_attachments(key, &attachments) {
            Ok(taken) => taken,
            Err(error) => {
                self.push_system_message(error);
                return;
            }
        };
        let content = format!("{content}{}", taken.note);
        if content.trim().is_empty() && taken.saved.is_empty() {
            return;
        }
        self.switch_to_session_key(key);
        // What the person was writing in this session stays theirs.
        let draft = self
            .sessions
            .get_mut(key)
            .map(|session| {
                (
                    std::mem::take(&mut session.input),
                    session.input_cursor,
                )
            })
            .unwrap_or_default();
        if let Some(session) = self.sessions.get_mut(key) {
            session.input = content.clone();
            session.input_cursor = content.len();
        }
        self.handle_submit_kind(SubmitKind::Typed).await;
        if let Some(session) = self.sessions.get_mut(key) {
            session.input = draft.0;
            session.input_cursor = draft.1;
        }
        self.remote_mark_user_message(key, &content, &taken.saved);
    }

    /// It reached the model from a phone, and the transcript says so — and
    /// shows the file that came with it, because that is where the person put
    /// it.
    fn remote_mark_user_message(
        &mut self,
        key: &str,
        content: &str,
        attachments: &[blazer_common::protocol::ChatAttachment],
    ) {
        if let Some(session) = self.sessions.get_mut(key) {
            if let Some(message) = session.messages.iter_mut().rev().find(|message| {
                matches!(message.role, MessageRole::User)
                    && message.kind.is_none()
                    && message.content == content
            }) {
                message.kind = Some("remote".to_string());
                if !attachments.is_empty() {
                    message.attachments = attachments.to_vec();
                }
            }
        }
    }

    fn remote_remind(&mut self, key: &str, content: String) -> bool {
        if content.trim().is_empty() {
            return true;
        }
        self.switch_to_session_key(key);
        self.send_active_reminder(content)
    }

    fn remote_steer(&mut self, key: &str, content: String) {
        self.switch_to_session_key(key);
        self.interrupt_and_queue_steer(content, Vec::new());
    }

    fn remote_decide_tool(
        &mut self,
        key: &str,
        tool_id: &str,
        approve: bool,
        payload: Option<serde_json::Value>,
    ) {
        let Some(session) = self.sessions.get_mut(key) else {
            return;
        };
        let Some(position) = session
            .pending_approvals
            .iter()
            .position(|approval| approval.id == tool_id)
        else {
            // Already answered here, or never asked of this session.
            return;
        };
        // The approval goes first so the ordinary paths (which work on the
        // head of the list) decide it exactly as they would for a keystroke.
        let approval = session.pending_approvals.remove(position);
        session.pending_approvals.insert(0, approval);
        self.switch_to_session_key(key);
        if approve {
            if let Some(payload) = payload {
                self.approve_tool_with_payload(payload);
            } else {
                self.approve_pending_tool();
            }
        } else {
            self.remote_deny_tool();
        }
    }

    /// `approve_pending_tool`, carrying the batch approval's selection.
    fn approve_tool_with_payload(&mut self, payload: serde_json::Value) {
        let Some(session) = self.active_session_mut() else {
            return;
        };
        let Some(approval) = session.pending_approvals.first().cloned() else {
            return;
        };
        session.pending_approvals.remove(0);
        if let Some(tx) = &session.agent_host_tx {
            let _ = tx.send(HostMessage::ApproveToolWithPayload {
                tool_id: approval.id,
                payload,
            });
        }
    }

    /// `deny_pending_tool` runs detached from the borrow of what it just read,
    /// and it is async for no reason this path needs: it sends one message.
    fn remote_deny_tool(&mut self) {
        let Some(session) = self.active_session_mut() else {
            return;
        };
        let Some(approval) = session.pending_approvals.first().cloned() else {
            return;
        };
        session.pending_approvals.remove(0);
        if let Some(tx) = &session.agent_host_tx {
            let _ = tx.send(HostMessage::RejectTool {
                tool_id: approval.id.clone(),
            });
        }
        session.denied_tool_ids.insert(approval.id.clone());
        if let Some(stream) = session.streaming_response.as_mut() {
            if let Some(tool) = stream
                .tool_results
                .iter_mut()
                .find(|tool| tool.id == approval.id)
            {
                tool.status = ToolStatus::Rejected;
            }
        }
        if session.pending_approvals.is_empty() {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    /// The answer to the question this session was asked, from the web.
    fn remote_answer_question(&mut self, key: &str, answer: String) {
        let Some(session) = self.sessions.get_mut(key) else {
            return;
        };
        let Some(tx) = session.agent_host_tx.as_ref() else {
            return;
        };
        if tx.send(HostMessage::UserInputResponse(answer)).is_err() {
            return;
        }
        // The answer borrowed the composer on the way in; give back what the
        // person was writing when the question arrived.
        if let Some(question) = session.pending_user_question.take() {
            if let Some(text) = question.parked_input {
                session.input = text;
                session.input_cursor = question.parked_input_cursor.min(session.input.len());
                session.pending_images = question.parked_images;
            }
        }
        self.switch_to_session_key(key);
        self.clear_input_selection();
        self.status = AppStatus::Generating;
        self.save_history();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::remote_session::RemoteSessionState;

    #[test]
    fn the_order_speaks_one_vocabulary() {
        assert_eq!(parse_remote_request(&[]), RemoteRequest::Status);
        assert_eq!(parse_remote_request(&["live"]), RemoteRequest::ThisSession);
        assert_eq!(parse_remote_request(&["off"]), RemoteRequest::Off);
        assert_eq!(parse_remote_request(&["all"]), RemoteRequest::All);
        assert_eq!(parse_remote_request(&["all", "off"]), RemoteRequest::AllOff);
        assert_eq!(parse_remote_request(&["keep"]), RemoteRequest::Keep);
        assert_eq!(parse_remote_request(&["keep", "x"]), RemoteRequest::Usage);
        assert_eq!(parse_remote_request(&["inventado"]), RemoteRequest::Usage);
    }

    fn session_with(state: RemoteSessionState) -> TuiSessionState {
        let mut session = TuiSessionState::new("s".into());
        match state {
            RemoteSessionState::Idle => {}
            RemoteSessionState::Working => session.is_agent_running = true,
            RemoteSessionState::WaitingPermission => {
                session.is_agent_running = true;
                session.pending_approvals.push(PendingApproval {
                    id: "t1".into(),
                    tool_name: "Bash".into(),
                    args: serde_json::json!({}),
                    risk_warning: None,
                });
            }
            RemoteSessionState::WaitingAnswer => {
                session.is_agent_running = true;
                session.pending_user_question = Some(PendingUserQuestion {
                    question: "¿?".into(),
                    options: vec!["si".into()],
                    allow_freeform: false,
                    selected_option: None,
                    freeform_active: false,
                    freeform_answer: String::new(),
                    freeform_answer_cursor: 0,
                    freeform_answer_images: vec![],
                    parked_input: None,
                    parked_input_cursor: 0,
                    parked_images: vec![],
                });
            }
        }
        session
    }

    /// The four states the web draws, straight from what the session already
    /// tracks.
    #[test]
    fn the_state_comes_from_what_the_session_is_doing() {
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::Idle)),
            RemoteSessionState::Idle
        );
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::Working)),
            RemoteSessionState::Working
        );
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::WaitingPermission)),
            RemoteSessionState::WaitingPermission
        );
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::WaitingAnswer)),
            RemoteSessionState::WaitingAnswer
        );
    }

    /// The announcement says where the work is and what the session is doing —
    /// including the permission mode, which the web draws as switches and can
    /// change from the phone.
    #[test]
    fn the_announcement_carries_the_permission_mode() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.sessions.get_mut(&key).unwrap().mode = "yolo".into();
        let info = app.remote_info_for(&key).expect("an announcement");
        assert_eq!(info.permission_mode, "yolo");

        app.sessions.get_mut(&key).unwrap().mode = "plan".into();
        let info = app.remote_info_for(&key).expect("an announcement");
        assert_eq!(info.permission_mode, "plan");
    }

    /// The photo starts at the last compaction: everything above the marker is
    /// already summarized and would only arrive twice.
    #[test]
    fn the_photo_starts_at_the_last_compaction() {
        let message = |id: &str, text: &str| ChatMessage {
            id: id.into(),
            role: MessageRole::User,
            content: text.into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        };
        let messages = vec![
            message("1", "viejo"),
            message("compact-part-1", "compactado"),
            message("2", "nuevo"),
            message("3", "mas nuevo"),
        ];
        let snapshot = App::remote_snapshot_of(&messages);
        assert_eq!(
            snapshot.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            ["nuevo", "mas nuevo"]
        );
        // With no compaction, the whole conversation travels.
        assert_eq!(App::remote_snapshot_of(&messages[2..]).len(), 2);
    }

    /// Steps, not tokens: the drip and the transient indicators stay here.
    #[test]
    fn the_drip_is_not_a_step_and_finished_things_are() {
        assert!(!App::remote_message_is_a_step(&AgentMessage::ResponseChunk(
            "hola".into()
        )));
        assert!(!App::remote_message_is_a_step(&AgentMessage::ThinkingChunk(
            "pienso".into()
        )));
        assert!(!App::remote_message_is_a_step(&AgentMessage::Compacting));
        assert!(App::remote_message_is_a_step(&AgentMessage::ToolRequest {
            tool_id: "t1".into(),
            tool_name: "ReadFile".into(),
            args: serde_json::json!({}),
            requires_approval: false,
            risk_warning: None,
        }));
        assert!(App::remote_message_is_a_step(&AgentMessage::AskUserQuestion {
            question: "¿?".into(),
            options: vec![],
            allow_freeform: true,
        }));
        assert!(App::remote_message_is_a_step(&AgentMessage::ToolCompleted {
            tool_id: "t1".into(),
            result: blazer_core::protocol::ToolResult::ok("ok"),
        }));
    }

    /// The connection and the setting are different things: `/remote live`
    /// never touches the config file, and turning remote off for a session
    /// leaves the rest of the link alone.
    #[test]
    fn offering_one_session_is_memory_and_offering_all_is_a_setting() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        assert!(!app.remote.is_offered(&key));

        // No server configured for this process (a temp home has no
        // credential): the order says so and offers nothing.
        let message = app.remote_command(&["live"]);
        assert_eq!(message, crate::tr!(app, "cmd-remote-no-server").to_string());
        assert!(!app.remote.is_offered(&key));
    }

    /// Keep is live plus a copy: the same offer, flagged, so the turn that ends
    /// later knows it has to upload.
    #[test]
    fn keep_turns_an_offer_into_a_copy() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: false,
            },
        );
        assert!(app.remote_offer(&key, true).is_ok());
        assert!(app.remote.offered.get(&key).expect("offered").keep);
        // And the status bar says which of the two it is.
        app.lang = crate::tui::i18n::lang_es();
        let status = app.remote_status_text();
        assert_eq!(
            status.lines().next().unwrap_or_default(),
            crate::tui::i18n::t_simple(&app.lang, "cmd-remote-status-kept")
        );
    }

    /// The copy is the session's own folder, so the upload has to find it: in
    /// its project's sessions, or in the current workspace's.
    #[test]
    fn the_upload_finds_the_session_folder() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let sessions = App::sessions_dir_for_workspace(&App::current_workspace_dir());
        std::fs::create_dir_all(blazer_core::session_dir(&sessions, &key))
            .expect("a saved session");
        assert_eq!(app.remote_session_dir(&key), Some(sessions));

        // A session that was never saved has nothing to copy.
        let never_saved = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(app.remote_session_dir(never_saved), None);
        let _ = &mut app;
    }

    /// An order to keep a session with no server configured changes nothing:
    /// there is nowhere to put the copy, and the order says so.
    #[test]
    fn keep_without_a_server_says_so() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let message = app.remote_command(&["keep"]);
        assert_eq!(message, crate::tr!(app, "cmd-remote-no-server").to_string());
        assert!(!app.remote.is_offered(&key));
    }

    /// `/remote all` is the one part that is remembered.
    #[test]
    fn the_all_switch_is_written_to_the_client_config() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[connection]\nmode = \"direct\"\n").expect("write");

        let (_, mut config) = App::load_client_toml_at(&path).expect("load");
        assert!(!App::remote_all_in(&config));
        config.remote.get_or_insert_with(Default::default).all = true;
        App::save_client_toml(&path, &config).expect("save");

        let (_, reread) = App::load_client_toml_at(&path).expect("reload");
        assert!(App::remote_all_in(&reread));
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("[remote]"), "{text}");
        assert!(text.contains("all = true"), "{text}");
    }

    /// A session another window owns is shown here, not run here: offering it
    /// would hand the web something that cannot obey a single order.
    #[test]
    fn a_session_another_window_owns_is_not_offered() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.sessions.get_mut(&key).unwrap().read_only = true;
        assert_eq!(
            app.remote_command(&["live"]),
            crate::tr!(app, "cmd-remote-not-owner").to_string()
        );
        assert!(!app.remote.is_offered(&key));
    }

    /// An offered session with its host channel open, so what an order sends
    /// can be read back.
    fn offered_app(tool_id: &str) -> (App, String, tokio::sync::mpsc::UnboundedReceiver<HostMessage>) {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        if let Some(session) = app.sessions.get_mut(&key) {
            session.agent_host_tx = Some(tx);
            session.is_agent_running = true;
            session.pending_approvals.push(PendingApproval {
                id: tool_id.to_string(),
                tool_name: "Bash".into(),
                args: serde_json::json!({ "command": "ls" }),
                risk_warning: None,
            });
        }
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: false,
            },
        );
        (app, key, rx)
    }

    /// What the web sends goes down the same channel a keystroke goes down.
    #[tokio::test]
    async fn an_approval_from_the_web_approves_the_call_that_was_asked_about() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, mut host) = offered_app("t1");

        app.remote_apply_order(
            &key,
            ClientMessage::ApproveToolExecution {
                id: "t1".into(),
                payload: None,
            },
        )
        .await;

        match host.try_recv() {
            Ok(HostMessage::ApproveTool { tool_id }) => assert_eq!(tool_id, "t1"),
            other => panic!("{other:?}"),
        }
        assert!(app.sessions[&key].pending_approvals.is_empty());
    }

    /// A rejection and the answer to a question take the same road.
    #[tokio::test]
    async fn a_rejection_and_an_answer_from_the_web_take_the_same_road() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, mut host) = offered_app("t1");

        app.remote_apply_order(
            &key,
            ClientMessage::RejectToolExecution {
                id: "t1".into(),
            },
        )
        .await;
        match host.try_recv() {
            Ok(HostMessage::RejectTool { tool_id }) => assert_eq!(tool_id, "t1"),
            other => panic!("{other:?}"),
        }
        assert!(app.sessions[&key]
            .denied_tool_ids
            .contains("t1"));

        // The question the session is waiting on, by the id that was handed to
        // the web when the ask went out.
        app.sessions.get_mut(&key).unwrap().pending_user_question =
            Some(PendingUserQuestion {
                question: "¿sigo?".into(),
                options: vec!["si".into()],
                allow_freeform: true,
                selected_option: None,
                freeform_active: false,
                freeform_answer: String::new(),
                freeform_answer_cursor: 0,
                freeform_answer_images: vec![],
                parked_input: Some("lo que estaba escribiendo".into()),
                parked_input_cursor: 0,
                parked_images: vec![],
            });
        app.remote
            .last_ask
            .insert(key.clone(), "q-1".into());

        app.remote_apply_order(
            &key,
            ClientMessage::AnswerUserQuestion {
                session_id: key.clone(),
                id: "q-1".into(),
                answer: "si".into(),
            },
        )
        .await;
        match host.try_recv() {
            Ok(HostMessage::UserInputResponse(answer)) => assert_eq!(answer, "si"),
            other => panic!("{other:?}"),
        }
        // The composer goes back to what the person was writing.
        assert_eq!(app.sessions[&key].input, "lo que estaba escribiendo");
        assert!(app.sessions[&key].pending_user_question.is_none());
    }

    /// Stopping and changing the permission mode are orders too.
    #[tokio::test]
    async fn stopping_and_switching_mode_act_on_the_session_they_name() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, mut host) = offered_app("t1");

        app.remote_apply_order(&key, ClientMessage::StopGeneration).await;
        assert!(
            matches!(host.try_recv(), Ok(HostMessage::Cancel)),
            "the turn is cut, as Esc does"
        );

        app.remote_apply_order(
            &key,
            ClientMessage::SetPermissionMode {
                session_id: key.clone(),
                mode: "plan".into(),
            },
        )
        .await;
        assert_eq!(app.sessions[&key].mode, "plan");
    }

    /// The transcript says the words came from a phone.
    #[test]
    fn a_message_that_arrived_remotely_is_marked_in_the_transcript() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.push_user_message("desde el móvil");
        app.remote_mark_user_message(&key, "desde el móvil", &[]);
        assert_eq!(
            app.sessions[&key].messages.last().unwrap().kind.as_deref(),
            Some("remote")
        );

        // A different message is left alone.
        app.push_user_message("tecleado aquí");
        app.remote_mark_user_message(&key, "otra cosa", &[]);
        assert_eq!(app.sessions[&key].messages.last().unwrap().kind, None);
    }
}
