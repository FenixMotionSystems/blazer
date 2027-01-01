//! The Fenix Deck's window into this TUI.
//!
//! The sessions this process has open are published to the agent host as
//! agents of their own — the protocol is `blazer_common::agent_bus`, and the
//! host is the same one `blazer run` and `blazer mcp` use. The connection is
//! a publisher's: a `watch` in reverse, opened only when a host is already
//! there and retried when it is not, so a TUI never starts a process nobody
//! asked for.
//!
//! While it is open, this module does two things:
//!
//! * sends what the sessions look like, grouped into ~¼ s so a burst of steps
//!   is one line and not twenty;
//! * turns the orders that come back (approve, deny, stop, send, focus,
//!   set model) into the same calls a keypress makes, in the session the
//!   order names — never merely the one on screen.
//!
//! `client.toml`'s `[deck] enabled` and `/deck on|off` decide whether this
//! happens at all. Publishing is on unless the file says otherwise: a local
//! socket nobody listens on costs one attempt every ten seconds.

use super::*;
use crate::agents_proto::{AgentSummary, CommandKind, PendingInfo, PublisherCommand, PublisherLine};
use crate::tui::session_state::TuiSessionState;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, oneshot};

/// The name this surface publishes under. The host stamps it on every session
/// as its `origin`.
const PUBLISHER: &str = "tui";

/// How long a change waits before it is written. Long enough to group the
/// steps of one turn, short enough that a Deck key does not feel late.
const DEBOUNCE: Duration = Duration::from_millis(250);

/// How long to wait before trying a host that is not listening again.
const RETRY: Duration = Duration::from_secs(10);

/// One whole picture of what this TUI has open, and what it no longer has.
pub(super) enum DeckUpdate {
    Sessions {
        summaries: Vec<AgentSummary>,
        gone: Vec<String>,
    },
}

/// What the publisher task tells the app.
pub(super) enum DeckEvent {
    /// The connection is open: announce everything again. The task cannot read
    /// the app's sessions, so this is how it asks for a fresh picture.
    Connected,
    /// An order for one session, with the way to answer it.
    Order {
        order: DeckOrder,
        answer: oneshot::Sender<DeckAnswer>,
    },
}

/// One order from the Deck, in the vocabulary the app applies.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum DeckOrder {
    Reply {
        session_id: String,
        id: String,
        decision: String,
        reason: Option<String>,
        answer: Option<String>,
    },
    Stop {
        session_id: String,
    },
    Send {
        session_id: String,
        message: String,
    },
    Focus {
        session_id: String,
    },
    SetModel {
        session_id: String,
        model: Option<String>,
        reasoning_effort: Option<String>,
    },
}

impl DeckOrder {
    fn from_command(session_id: String, body: CommandKind) -> Self {
        match body {
            CommandKind::Reply {
                id,
                decision,
                reason,
                answer,
            } => Self::Reply {
                session_id,
                id,
                decision,
                reason,
                answer,
            },
            CommandKind::Stop => Self::Stop { session_id },
            CommandKind::Send { message } => Self::Send {
                session_id,
                message,
            },
            CommandKind::Focus => Self::Focus { session_id },
            CommandKind::SetModel {
                model,
                reasoning_effort,
            } => Self::SetModel {
                session_id,
                model,
                reasoning_effort,
            },
        }
    }
}

/// What became of one order, as the publisher reports it back to the host.
#[derive(Clone, Debug, Default)]
pub(super) struct DeckAnswer {
    pub ok: bool,
    /// A word the Deck branches on: `already_answered`, `not_found`… The same
    /// codes the host's own answers use.
    pub code: Option<String>,
    pub message: Option<String>,
}

impl DeckAnswer {
    fn ok() -> Self {
        Self {
            ok: true,
            code: None,
            message: None,
        }
    }

    fn refused(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            code: Some(code.into()),
            message: Some(message.into()),
        }
    }

    fn plain(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            code: None,
            message: Some(message.into()),
        }
    }
}

/// Where an answer came from, as the line in the conversation says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeckNotice {
    Approved,
    Denied,
    Answered,
    Stopped,
    Message,
}

impl DeckNotice {
    fn key(self) -> &'static str {
        match self {
            Self::Approved => "deck-approved",
            Self::Denied => "deck-denied",
            Self::Answered => "deck-answered",
            Self::Stopped => "deck-stopped",
            Self::Message => "deck-message",
        }
    }
}

/// The one line that tells the person this did not come from their keyboard.
pub(super) fn deck_notice_text(lang: &LanguageIdentifier, notice: DeckNotice) -> String {
    i18n::t_simple(lang, notice.key()).to_string()
}

/// The app's side of publishing: the switch, the channels, and what was sent.
#[derive(Default)]
pub(crate) struct DeckState {
    /// `/deck on|off` and `client.toml`'s `[deck] enabled`.
    pub(super) enabled: bool,
    updates: Option<mpsc::UnboundedSender<DeckUpdate>>,
    orders: Option<mpsc::UnboundedReceiver<DeckEvent>>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// What was last written, so the same picture is not rewritten every
    /// loop turn.
    last_sent: Option<u64>,
    /// The sessions the Deck currently knows about, so one that closes can
    /// say goodbye by name.
    announced: HashSet<String>,
    /// The last window, model and cost seen for each session while it was on
    /// screen. Only the focused session resolves them; a session that leaves
    /// the screen keeps what it had instead of dropping to nothing.
    last_known: std::collections::HashMap<String, KnownFigures>,
}

#[derive(Clone, Default)]
struct KnownFigures {
    context_window: Option<u64>,
    model: Option<String>,
    cost_usd: Option<f64>,
}

/// Fill what a summary does not know from what was known before, and remember
/// what it does know. Applied to every summary before it is sent.
fn carry_known_figures(
    known: &mut std::collections::HashMap<String, KnownFigures>,
    summary: &mut AgentSummary,
) {
    let entry = known.entry(summary.session_id.clone()).or_default();
    match summary.context_window {
        Some(window) => entry.context_window = Some(window),
        None => summary.context_window = entry.context_window,
    }
    match &summary.model {
        Some(model) => entry.model = Some(model.clone()),
        None => summary.model = entry.model.clone(),
    }
    match summary.cost_usd {
        Some(cost) => entry.cost_usd = Some(cost),
        None => summary.cost_usd = entry.cost_usd,
    }
}

impl DeckState {
    /// A state that starts with the switch where the config put it.
    pub(super) fn with_enabled(enabled: bool) -> Self {
        Self {
            enabled,
            ..Default::default()
        }
    }

    fn is_publishing(&self) -> bool {
        self.updates.is_some()
    }
}

/// `[deck] enabled`, with its "absent means on" rule, split out so a test can
/// prove the default without a config file on disk.
pub(super) fn enabled_in(config: &BlazerClientToml) -> bool {
    config
        .deck
        .as_ref()
        .and_then(|deck| deck.enabled)
        .unwrap_or(true)
}

/// `[deck] enabled` as it stands on disk.
pub(super) fn preference() -> bool {
    find_client_config_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
        .map(|config| enabled_in(&config))
        .unwrap_or(true)
}

fn fingerprint(summaries: &[AgentSummary]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // Only what a Deck draws. `updated_at` moves on every reading for a
    // session with no transcript yet, and hashing it would send a line every
    // quarter second for no change at all.
    for summary in summaries {
        summary.session_id.hash(&mut hasher);
        summary.name.hash(&mut hasher);
        summary.title.hash(&mut hasher);
        summary.status.hash(&mut hasher);
        summary.current.hash(&mut hasher);
        summary.model.hash(&mut hasher);
        summary.provider.hash(&mut hasher);
        summary.mode.hash(&mut hasher);
        summary.focused.hash(&mut hasher);
        summary.cost_usd.map(f64::to_bits).hash(&mut hasher);
        summary.input_tokens.hash(&mut hasher);
        summary.output_tokens.hash(&mut hasher);
        summary.context_tokens.hash(&mut hasher);
        summary.context_window.hash(&mut hasher);
        summary
            .pending
            .as_ref()
            .map(|pending| (&pending.id, &pending.kind, &pending.tool, &pending.question))
            .hash(&mut hasher);
    }
    hasher.finish()
}

impl App {
    /// Wire or unwire publishing in this process. The publisher task itself is
    /// started by the run loop (`deck_pump`), which is the one place inside a
    /// runtime.
    pub(super) fn deck_switch(&mut self, enabled: bool) {
        self.deck.enabled = enabled;
        if !enabled {
            self.deck_stop();
        } else if !self.deck.is_publishing() {
            self.deck.last_sent = None;
        }
    }

    fn deck_stop(&mut self) {
        self.deck.updates = None;
        self.deck.orders = None;
        if let Some(task) = self.deck.task.take() {
            task.abort();
        }
        self.deck.last_sent = None;
        self.deck.announced.clear();
    }

    /// `/deck` — the switch, and the preference that survives the restart.
    pub(super) fn deck_command(&mut self, args: &[&str]) -> String {
        let wanted = match args.first().map(|arg| arg.to_lowercase()).as_deref() {
            None => None,
            Some("on") | Some("si") | Some("sí") | Some("true") => Some(true),
            Some("off") | Some("no") | Some("false") => Some(false),
            Some(_) => {
                return i18n::t_simple(&self.lang, "cmd-deck-unknown-arg").to_string();
            }
        };
        match wanted {
            None => {
                let key = if self.deck.enabled {
                    "cmd-deck-status-on"
                } else {
                    "cmd-deck-status-off"
                };
                i18n::t_simple(&self.lang, key).to_string()
            }
            Some(on) => {
                self.deck_switch(on);
                match Self::set_deck_enabled(on) {
                    Ok(path) => {
                        let key = if on { "cmd-deck-on" } else { "cmd-deck-off" };
                        i18n::t(&self.lang, key, &[("path", &path)]).to_string()
                    }
                    Err(error) => i18n::t(&self.lang, "cmd-deck-save-failed", &[("error", &error)])
                        .to_string(),
                }
            }
        }
    }

    /// Persist the switch to `[deck] enabled`, the way `/remote all` writes
    /// its own: a switch that failed to save would come back on at the next
    /// restart, and the person has to be told.
    pub(super) fn set_deck_enabled(enabled: bool) -> std::result::Result<String, String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        config.deck.get_or_insert_with(Default::default).enabled = Some(enabled);
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    /// Start the publisher if publishing is on and it is not running. Called
    /// from the run loop, every turn; everything about it is cheap.
    pub(super) fn deck_ensure_publisher(&mut self) {
        if !self.deck.enabled || self.deck.is_publishing() {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let (updates, incoming) = mpsc::unbounded_channel();
        let (events, orders) = mpsc::unbounded_channel();
        self.deck.updates = Some(updates);
        self.deck.orders = Some(orders);
        self.deck.last_sent = None;
        let paths = crate::host::RuntimePaths::default_runtime();
        self.deck.task = Some(tokio::spawn(publish_loop(paths, incoming, events)));
    }

    /// What the Deck sees of this TUI right now, or `None` when the switch is
    /// off. Sessions only: a swarm member is a panel of its conversation, and
    /// publishing every panel would flood the Deck with rows the person never
    /// opened. A read-only session belongs to another window, which is the
    /// only one that could answer for it, so it is not announced either.
    pub(super) fn deck_snapshot(&self) -> Option<Vec<AgentSummary>> {
        if !self.deck.enabled {
            return None;
        }
        Some(
            self.sessions
                .values()
                // The margin is this window's own copy and dies with it: the
                // Deck lists sessions, and a copy that is thrown away is not one.
                .filter(|session| !session.is_subagent && !session.is_btw && !session.read_only)
                .map(|session| self.deck_summary_of(session))
                .collect(),
        )
    }

    fn deck_summary_of(&self, session: &TuiSessionState) -> AgentSummary {
        let pending = session
            .pending_approvals
            .first()
            .map(|approval| PendingInfo {
                id: approval.id.clone(),
                kind: "permission".into(),
                tool: Some(approval.tool_name.clone()),
                args: Some(approval.args.clone()),
                question: None,
                options: Vec::new(),
                risk_warning: approval.risk_warning.clone(),
            })
            .or_else(|| {
                session
                    .pending_user_question
                    .as_ref()
                    .map(|question| PendingInfo {
                        id: format!("question:{}", question.question),
                        kind: "question".into(),
                        tool: None,
                        args: None,
                        question: Some(question.question.clone()),
                        options: question.options.clone(),
                        risk_warning: None,
                    })
            });
        let status = if !session.pending_approvals.is_empty() || session.generation_waits() {
            "waiting_permission"
        } else if session.pending_user_question.is_some() {
            "waiting_question"
        } else if session.is_agent_running {
            "running"
        } else if session.agent_errored {
            "error"
        } else {
            // An open conversation waiting for the person to write is not
            // finished: it goes on as soon as they do.
            "idle"
        };
        let entry = session.session.as_ref();
        let focused = self.active_session_id.as_deref() == Some(session.id.as_str());
        let now = chrono::Utc::now().to_rfc3339();
        let short: String = session.id.chars().take(8).collect();
        let title = entry
            .and_then(|entry| entry.title.clone())
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty());
        // The host keeps the first name it gave a session, and the title often
        // arrives a few turns later: the name is the handle, the title is what
        // a screen shows, and it travels on its own.
        let name = title.clone().unwrap_or_else(|| {
            i18n::t(&self.lang, "deck-untitled-session", &[("id", &short)]).to_string()
        });
        // The header's own figures: the session's counts, or the app's while
        // that session has not stored its own yet. The context is what the
        // header's meter measures, the prompt of the last call; the response
        // counter adds the prompt again and read twice the real size.
        let (input_tokens, output_tokens) = if focused {
            let (input, output, _) = self.displayed_token_counts();
            (input, output)
        } else {
            (session.last_input_tokens, session.last_output_tokens)
        };
        AgentSummary {
            worktree: None,
            name,
            session_id: session.id.clone(),
            status: status.into(),
            model: session.model.clone(),
            provider: session.provider_id.clone(),
            cwd: entry
                .and_then(|entry| entry.project_dir.clone())
                .unwrap_or_else(|| {
                    std::env::current_dir()
                        .map(|dir| dir.to_string_lossy().to_string())
                        .unwrap_or_default()
                }),
            mode: session.mode.clone(),
            origin: PUBLISHER.into(),
            started_at: entry
                .map(|entry| entry.created_at.clone())
                .unwrap_or_else(|| now.clone()),
            updated_at: entry
                .map(|entry| entry.last_updated.clone())
                .unwrap_or_else(|| now.clone()),
            current: session.current_tool_activity.clone(),
            cost_usd: (focused && self.session_spend().calls > 0)
                .then(|| self.session_spend().usd),
            input_tokens,
            output_tokens,
            context_tokens: input_tokens,
            // The window is resolved for the model on screen; another
            // session's model has not been resolved, and a guess would draw a
            // ring that lies.
            context_window: focused.then(|| self.resolved_max_context_tokens() as u64),
            profile: None,
            connection: None,
            queued: false,
            pending,
            report: None,
            children: Vec::new(),
            focused,
            ext: None,
            quota_remaining: None,
            quota_resets_at: None,
            title,
        }
    }

    /// What is worth sending, if anything: the sessions as they are and the
    /// ones the Deck already knew that are gone.
    pub(super) fn deck_publishable(&self) -> (Option<Vec<AgentSummary>>, Vec<String>) {
        let Some(summaries) = self.deck_snapshot() else {
            return (None, Vec::new());
        };
        let current: HashSet<String> = summaries
            .iter()
            .map(|summary| summary.session_id.clone())
            .collect();
        let gone: Vec<String> = self
            .deck
            .announced
            .difference(&current)
            .cloned()
            .collect();
        (Some(summaries), gone)
    }

    fn deck_publish_changes(&mut self) {
        let Some(update_tx) = self.deck.updates.as_ref() else {
            return;
        };
        let (summaries, gone) = self.deck_publishable();
        let Some(mut summaries) = summaries else {
            return;
        };
        for summary in &mut summaries {
            carry_known_figures(&mut self.deck.last_known, summary);
        }
        for session_id in &gone {
            self.deck.last_known.remove(session_id);
        }
        let stamp = fingerprint(&summaries);
        if gone.is_empty() && self.deck.last_sent == Some(stamp) {
            return;
        }
        let update = DeckUpdate::Sessions {
            summaries: summaries.clone(),
            gone: gone.clone(),
        };
        if update_tx.send(update).is_err() {
            return;
        }
        for session_id in gone {
            self.deck.announced.remove(&session_id);
        }
        for summary in &summaries {
            self.deck.announced.insert(summary.session_id.clone());
        }
        self.deck.last_sent = Some(stamp);
    }

    /// Everything the publisher needs, once per loop turn: it starts when the
    /// switch is on, applies what the Deck asked, and sends what changed.
    pub(super) fn deck_pump(&mut self) {
        self.deck_ensure_publisher();
        self.deck_apply_orders();
        self.deck_publish_changes();
    }

    fn deck_apply_orders(&mut self) {
        let events: Vec<DeckEvent> = match self.deck.orders.as_mut() {
            Some(orders) => {
                let mut drained = Vec::new();
                while let Ok(event) = orders.try_recv() {
                    drained.push(event);
                }
                drained
            }
            None => return,
        };
        for event in events {
            match event {
                DeckEvent::Connected => {
                    // A fresh connection knows nothing: announce everything,
                    // and say goodbye to nothing that is still here.
                    self.deck.last_sent = None;
                    self.deck.announced.clear();
                }
                DeckEvent::Order { order, answer } => {
                    let result = self.deck_apply_order(order);
                    let _ = answer.send(result);
                }
            }
        }
    }

    /// One order from the Deck, applied where it belongs.
    /// The refusal every order gives for a session this TUI does not hold.
    fn deck_session_missing(&self, session_id: &str) -> DeckAnswer {
        DeckAnswer::refused(
            "not_found",
            i18n::t(
                &self.lang,
                "deck-session-not-found",
                &[("session", &session_id)],
            )
            .to_string(),
        )
    }

    pub(super) fn deck_apply_order(&mut self, order: DeckOrder) -> DeckAnswer {
        match order {
            DeckOrder::Reply {
                session_id,
                id,
                decision,
                reason,
                answer,
            } => self.deck_reply(&session_id, &id, &decision, reason, answer),
            DeckOrder::Stop { session_id } => {
                if !self.sessions.contains_key(&session_id) {
                    return self.deck_session_missing(&session_id);
                }
                self.deck_stop_session(&session_id);
                self.deck_note(&session_id, DeckNotice::Stopped);
                DeckAnswer::ok()
            }
            DeckOrder::Send { session_id, message } => {
                let Some(session) = self.sessions.get(&session_id) else {
                    return self.deck_session_missing(&session_id);
                };
                if session.read_only {
                    return DeckAnswer::plain(
                        i18n::t_simple(&self.lang, "session-read-only-send").to_string(),
                    );
                }
                // The same queue a typed message joins — that session's own —
                // as the person's words (`UserTurn`, no picture): it goes out
                // when that panel is in front, exactly as a message typed there
                // would, and it can be recalled from there with Ctrl+T.
                if let Some(target) = self.sessions.get_mut(&session_id) {
                    target.command_queue.push(
                        QueuedCommand::UserTurn {
                            text: message,
                            images: Vec::new(),
                            citations: Vec::new(),
                        },
                        CommandPriority::Normal,
                    );
                }
                self.deck_note(&session_id, DeckNotice::Message);
                DeckAnswer::ok()
            }
            DeckOrder::Focus { session_id } => {
                if !self.sessions.contains_key(&session_id) {
                    return self.deck_session_missing(&session_id);
                }
                self.switch_to_session_key(&session_id);
                DeckAnswer::ok()
            }
            DeckOrder::SetModel {
                session_id,
                model,
                reasoning_effort,
            } => self.deck_set_model(&session_id, model, reasoning_effort),
        }
    }

    fn deck_reply(
        &mut self,
        session_id: &str,
        id: &str,
        decision: &str,
        reason: Option<String>,
        answer: Option<String>,
    ) -> DeckAnswer {
        if !self.sessions.contains_key(session_id) {
            return self.deck_session_missing(session_id);
        }
        let pending_permission = self
            .sessions
            .get(session_id)
            .is_some_and(|session| {
                session
                    .pending_approvals
                    .iter()
                    .any(|approval| approval.id == id)
            });
        let pending_question = self
            .sessions
            .get(session_id)
            .is_some_and(|session| {
                session.pending_user_question.as_ref().is_some_and(|question| {
                    format!("question:{}", question.question) == id
                })
            });

        match decision {
            "allow" | "deny" if pending_permission => {
                // The same path a keypress takes: the answer goes to the
                // session that asked, and the transcript says where it came
                // from. A «no, y por esto» carries its reason into the tool's
                // result (lote 226), so the model reads it against the call
                // it answers.
                let approve = decision == "allow";
                if approve {
                    self.deck_decide_tool(session_id, id, true, None);
                    self.deck_note(session_id, DeckNotice::Approved);
                } else {
                    self.deck_decide_tool(session_id, id, false, reason.as_deref());
                    self.deck_note(session_id, DeckNotice::Denied);
                }
                DeckAnswer::ok()
            }
            "answer" if pending_question => {
                let Some(text) = answer else {
                    return DeckAnswer::plain(
                        i18n::t_simple(&self.lang, "deck-answer-needs-text").to_string(),
                    );
                };
                if self.deck_answer_question(session_id, text) {
                    self.deck_note(session_id, DeckNotice::Answered);
                    DeckAnswer::ok()
                } else {
                    DeckAnswer::refused(
                        "already_answered",
                        i18n::t(
                            &self.lang,
                            "deck-not-waiting-question",
                            &[("session", &session_id)],
                        )
                        .to_string(),
                    )
                }
            }
            "allow" | "deny" | "answer" => DeckAnswer::refused(
                "already_answered",
                i18n::t(
                    &self.lang,
                    "deck-not-waiting-request",
                    &[("session", &session_id)],
                )
                .to_string(),
            ),
            other => DeckAnswer::plain(
                i18n::t(&self.lang, "deck-unknown-decision", &[("other", &other)]).to_string(),
            ),
        }
    }

    /// Approve or deny one permission by id, without moving the screen: the
    /// head of the list is what the ordinary paths answer, so the one asked
    /// goes first.
    fn deck_decide_tool(
        &mut self,
        session_id: &str,
        tool_id: &str,
        approve: bool,
        reason: Option<&str>,
    ) {
        let Some(session) = self.sessions.get_mut(session_id) else {
            return;
        };
        let Some(position) = session
            .pending_approvals
            .iter()
            .position(|approval| approval.id == tool_id)
        else {
            return;
        };
        let approval = session.pending_approvals.remove(position);
        session.pending_approvals.insert(0, approval);
        if approve {
            self.approve_pending_tool_in(session_id);
        } else {
            self.deny_pending_tool_in_with_reason(session_id, reason);
        }
    }

    /// Answer one question by the id the summary published.
    fn deck_answer_question(&mut self, session_id: &str, answer: String) -> bool {
        let Some(session) = self.sessions.get_mut(session_id) else {
            return false;
        };
        let Some(question) = session.pending_user_question.take() else {
            return false;
        };
        let sent = session
            .agent_host_tx
            .as_ref()
            .is_some_and(|tx| tx.send(HostMessage::UserInputResponse(answer)).is_ok());
        if !sent {
            // Nothing to receive it: put the prompt back where it was.
            session.pending_user_question = Some(question);
            return false;
        }
        // The answer borrowed the composer on the way in; give back what the
        // person was writing when the question arrived.
        if let Some(text) = question.parked_input {
            session.input_cursor = question.parked_input_cursor.min(text.len());
            session.input = text;
            session.pending_images = question.parked_images;
        }
        true
    }

    fn deck_stop_session(&mut self, session_id: &str) {
        if self.active_session_id.as_deref() == Some(session_id) {
            self.abandon_active_turn();
            return;
        }
        self.purge_generation_session(session_id);
        let Some(session) = self.sessions.get_mut(session_id) else {
            return;
        };
        // The same message Esc sends, to a turn that is not the one on screen:
        // the command it is running stops too.
        if let Some(tx) = &session.agent_host_tx {
            let _ = tx.send(HostMessage::Cancel);
        }
        session.agent_host_tx = None;
        if let Some(flag) = session.agent_run_active.take() {
            flag.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(stream) = session.streaming_response.as_mut() {
            for tool in &mut stream.tool_results {
                if matches!(
                    tool.status,
                    ToolStatus::Running { .. }
                        | ToolStatus::Pending
                        | ToolStatus::AwaitingApproval
                ) {
                    tool.status = ToolStatus::Rejected;
                }
            }
        }
        session.pending_approvals.clear();
        session.pending_user_question = None;
        session.is_agent_running = false;
        session.current_tool_activity = None;
        session.completed_at = Some(Instant::now());
    }

    /// The model and effort the next turn will use, through the same path the
    /// `/model` and `/effort` orders take.
    ///
    /// The pair is applied before the effort: an effort is recorded against the
    /// model it was chosen for (`connection_effort_for_pair`), so writing it
    /// first would attribute it to the model this command is replacing.
    fn deck_set_model(
        &mut self,
        session_id: &str,
        model: Option<String>,
        reasoning_effort: Option<String>,
    ) -> DeckAnswer {
        if !self.sessions.contains_key(session_id) {
            return self.deck_session_missing(session_id);
        }
        if let Some(effort) = reasoning_effort.as_deref() {
            if let Err(error) = Self::normalize_reasoning_effort_arg(effort, &self.lang) {
                return DeckAnswer::plain(error);
            }
        }
        if let Some(model) = model {
            if let Err(error) = self.set_session_pair_in(session_id, None, Some(model)) {
                return DeckAnswer::plain(error);
            }
        }
        if let Some(effort) = reasoning_effort.as_deref() {
            self.set_reasoning_effort_for_current_connection(Some(effort));
        }
        DeckAnswer::ok()
    }

    fn deck_note(&mut self, session_id: &str, notice: DeckNotice) {
        let text = deck_notice_text(&self.lang, notice);
        self.push_system_message_to(session_id, text);
    }
}

/// The publisher connection's life: connect, publish, retry.
///
/// It never starts a host. A host that is not there means no Deck is watching
/// yet, and the next attempt is ten seconds away.
async fn publish_loop(
    paths: crate::host::RuntimePaths,
    mut updates: mpsc::UnboundedReceiver<DeckUpdate>,
    events: mpsc::UnboundedSender<DeckEvent>,
) {
    loop {
        if let Some(stream) = connect(&paths).await {
            if !publish_on(stream, &mut updates, &events).await {
                // The TUI is gone: nobody left to publish for.
                return;
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(RETRY) => {}
            update = updates.recv() => {
                // Anything sent while disconnected is stale: on connect the
                // app is asked for a fresh picture.
                if update.is_none() {
                    return;
                }
            }
        }
    }
}

async fn connect(
    paths: &crate::host::RuntimePaths,
) -> Option<Box<dyn crate::host::AsyncStream>> {
    use crate::host::{next_host_line, publish, HostLine};
    let mut stream = publish(paths, PUBLISHER).await.ok()?;
    match next_host_line(&mut *stream).await.ok().flatten() {
        Some(HostLine::Response(crate::agents_proto::Response::Ok)) => Some(stream),
        _ => None,
    }
}

/// Returns `false` when the app went away, `true` when the connection did.
async fn publish_on(
    stream: Box<dyn crate::host::AsyncStream>,
    updates: &mut mpsc::UnboundedReceiver<DeckUpdate>,
    events: &mpsc::UnboundedSender<DeckEvent>,
) -> bool {
    use crate::host::write_json;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let _ = events.send(DeckEvent::Connected);
    // The answers to the orders are written by this loop and nobody else: one
    // owner of the write half, so two answers never interleave.
    let (results, mut answered) = mpsc::unbounded_channel::<PublisherLine>();
    // A half line survives a loop turn: `read` is cancel-safe, a cut line is
    // not, so lines are assembled here and not inside the `select!`.
    let mut incoming: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 512];
    let mut pending: Option<(Vec<AgentSummary>, Vec<String>)> = None;
    let mut due: Option<tokio::time::Instant> = None;
    loop {
        let wake = due.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600));
        tokio::select! {
            update = updates.recv() => match update {
                None => return false,
                Some(DeckUpdate::Sessions { summaries, gone }) => {
                    pending = Some((summaries, gone));
                    due = Some(tokio::time::Instant::now() + DEBOUNCE);
                }
            },
            read = reader.read(&mut chunk) => {
                let read = match read {
                    Ok(0) | Err(_) => return true,
                    Ok(read) => read,
                };
                incoming.extend_from_slice(&chunk[..read]);
                while let Some(end) = incoming.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<u8> = incoming.drain(..=end).collect();
                    let Ok(PublisherCommand::Command { cmd_id, session_id, body }) =
                        serde_json::from_slice::<PublisherCommand>(&line)
                    else {
                        continue;
                    };
                    let (answer, answer_rx) = oneshot::channel();
                    if events
                        .send(DeckEvent::Order {
                            order: DeckOrder::from_command(session_id, body),
                            answer,
                        })
                        .is_err()
                    {
                        return false;
                    }
                    let results = results.clone();
                    // Waiting for the app must not stop this loop from
                    // reading: the answer comes back through the select.
                    tokio::spawn(async move {
                        let answer = answer_rx.await.unwrap_or_else(|_| {
                            DeckAnswer::refused(
                                "unavailable",
                                blazer_common::lang::pick(
                                    "the interface did not answer the order",
                                    "la TUI no contestó la orden",
                                ),
                            )
                        });
                        let _ = results.send(PublisherLine::CommandResult {
                            cmd_id,
                            ok: answer.ok,
                            code: answer.code,
                            message: answer.message,
                        });
                    });
                }
                if incoming.len() > 64 * 1024 {
                    return true;
                }
            }
            line = answered.recv() => {
                let Some(line) = line else { return true };
                if write_json(&mut writer, &line).await.is_err() {
                    return true;
                }
            }
            _ = tokio::time::sleep_until(wake), if due.is_some() => {
                due = None;
                let Some((summaries, gone)) = pending.take() else { continue };
                for summary in summaries {
                    let line = PublisherLine::Session { summary };
                    if write_json(&mut writer, &line).await.is_err() {
                        return true;
                    }
                }
                for session_id in gone {
                    let line = PublisherLine::SessionGone { session_id };
                    if write_json(&mut writer, &line).await.is_err() {
                        return true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::models::{PendingApproval, PendingUserQuestion};
    use crate::tui::session_state::TuiSessionState;
    use blazer_core::protocol::HostMessage;
    use tokio::sync::mpsc;

    fn app_with_two_sessions() -> (
        App,
        mpsc::UnboundedReceiver<HostMessage>,
        mpsc::UnboundedReceiver<HostMessage>,
    ) {
        let mut app = App::default();
        let (parent_tx, parent_rx) = mpsc::unbounded_channel();
        let (child_tx, child_rx) = mpsc::unbounded_channel();
        let mut parent = TuiSessionState::new("parent".into());
        parent.agent_host_tx = Some(parent_tx);
        parent.is_agent_running = true;
        parent.pending_approvals.push(PendingApproval {
            id: "tool-1".into(),
            tool_name: "bash".into(),
            args: serde_json::json!({"command": "ls"}),
            risk_warning: None,
            preview: None,
            review_note: None,
        });
        let mut child = TuiSessionState::new("child".into());
        child.agent_host_tx = Some(child_tx);
        app.sessions.insert("parent".into(), parent);
        app.sessions.insert("child".into(), child);
        app.active_session_id = Some("child".into());
        (app, parent_rx, child_rx)
    }

    fn question(text: &str) -> PendingUserQuestion {
        PendingUserQuestion {
            question: text.into(),
            options: vec!["sí".into(), "no".into()],
            allow_freeform: true,
            selected_option: Some(0),
            freeform_active: false,
            freeform_answer: String::new(),
            freeform_answer_cursor: 0,
            freeform_answer_images: vec![],
            parked_input: None,
            parked_input_cursor: 0,
            parked_images: vec![],
            rich: None,
            position: None,
            toggled: vec![],
        }
    }

    /// What the Deck reported on 24-11 against a real TUI: a quiet session
    /// came out "finished" (the Deck blinked it as done), the key showed
    /// "Sesión d9e7105a" while the conversation had a title, and the ring read
    /// twice the context the header showed.
    #[test]
    fn a_quiet_titled_session_is_idle_with_its_title_and_the_headers_figures() {
        let (mut app, _parent_rx, _child_rx) = app_with_two_sessions();
        app.sessions.get_mut("child").unwrap().session = Some(blazer_core::SessionIndexEntry {
            id: "child".to_string(),
            title: Some("Prueba de permisos".to_string()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: String::new(),
        });
        // The header's counts live on the app until the session stores its own,
        // and the response counter holds the prompt twice over.
        app.last_input_tokens = 21_700;
        app.last_output_tokens = 153;
        app.last_response_tokens_used = 43_400;

        let summary = app.deck_summary_of(&app.sessions["child"]);

        assert_eq!(summary.status, "idle", "waiting for the person is not finished");
        assert_eq!(summary.title.as_deref(), Some("Prueba de permisos"));
        assert_eq!(summary.input_tokens, 21_700);
        assert_eq!(summary.output_tokens, 153);
        assert_eq!(
            summary.context_tokens, 21_700,
            "the ring measures the prompt, as the header's meter does"
        );

        let waiting = app.deck_summary_of(&app.sessions["parent"]);
        assert_eq!(waiting.status, "waiting_permission");
        assert_eq!(waiting.title, None, "no title: the screen shows the name");
    }

    /// A session that leaves the screen kept dropping its window, model and
    /// cost to null, so the Deck flipped from "5 %" to a raw "56k".
    #[test]
    fn a_session_off_screen_keeps_its_last_known_window_model_and_cost() {
        let mut known = std::collections::HashMap::new();
        let mut on_screen = summary_of_a_session("a", "s-a");
        on_screen.context_window = Some(1_000_000);
        on_screen.model = Some("deepseek-v4.1-flash".into());
        on_screen.cost_usd = Some(0.0139);
        carry_known_figures(&mut known, &mut on_screen);

        let mut off_screen = summary_of_a_session("a", "s-a");
        off_screen.model = None;
        carry_known_figures(&mut known, &mut off_screen);

        assert_eq!(off_screen.context_window, Some(1_000_000));
        assert_eq!(off_screen.model.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(off_screen.cost_usd, Some(0.0139));
    }

    /// The Deck answered a permission the session that asked is waiting on —
    /// and the screen is on another session. The approval reaches that one,
    /// exactly as a keypress there would, and the screen does not move: only
    /// a `focus` order moves the focus.
    #[test]
    fn a_reply_from_the_deck_approves_in_the_session_that_asked() {
        let (mut app, mut parent_rx, mut child_rx) = app_with_two_sessions();

        let answer = app.deck_apply_order(DeckOrder::Reply {
            session_id: "parent".into(),
            id: "tool-1".into(),
            decision: "allow".into(),
            reason: None,
            answer: None,
        });

        assert!(answer.ok, "{answer:?}");
        match parent_rx.try_recv() {
            Ok(HostMessage::ApproveTool { tool_id }) => assert_eq!(tool_id, "tool-1"),
            other => panic!("the asking session never got its approval: {other:?}"),
        }
        assert!(
            child_rx.try_recv().is_err(),
            "the approval went to the session on screen"
        );
        assert_eq!(
            app.active_session_id.as_deref(),
            Some("child"),
            "answering must not move the screen"
        );
        assert!(
            app.sessions["parent"].pending_approvals.is_empty(),
            "the permission is answered"
        );
        assert!(
            app.sessions["parent"]
                .messages
                .iter()
                .any(|message| message.content == "Aprobado desde el Deck"),
            "the transcript says where it came from"
        );
    }

    /// Review of lot 66 (B1): the Deck's effort order is the third entry for
    /// `on` — the word the picker offers for «Activado». It went through the
    /// same validator and was refused as unknown.
    #[test]
    fn the_deck_accepts_on_as_an_effort() {
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        let (mut app, _parent_rx, _child_rx) = app_with_two_sessions();

        let answer = app.deck_apply_order(DeckOrder::SetModel {
            session_id: "child".into(),
            model: None,
            reasoning_effort: Some("on".into()),
        });

        assert!(
            answer.ok,
            "the Deck takes the word the picker offers: {:?}",
            answer.message
        );
        assert_eq!(
            app.connection_snapshot.reasoning_effort.as_deref(),
            Some("on")
        );
    }

    /// Denying takes the same path and leaves its own line.
    #[test]
    fn a_deny_from_the_deck_rejects_in_the_session_that_asked() {
        let (mut app, mut parent_rx, mut child_rx) = app_with_two_sessions();
        let answer = app.deck_apply_order(DeckOrder::Reply {
            session_id: "parent".into(),
            id: "tool-1".into(),
            decision: "deny".into(),
            reason: Some("no toques eso".into()),
            answer: None,
        });
        assert!(answer.ok, "{answer:?}");
        assert!(matches!(
            parent_rx.try_recv(),
            Ok(HostMessage::RejectTool { tool_id, reason })
                if tool_id == "tool-1"
                    && reason.as_deref() == Some("no toques eso")
        ));
        assert!(child_rx.try_recv().is_err());
        assert!(app.sessions["parent"]
            .messages
            .iter()
            .any(|message| message.content == "Denegado desde el Deck"));
    }

    /// The first answer wins. The second finds nothing to answer and says so
    /// in a word the Deck reads without translating the sentence.
    #[test]
    fn a_second_answer_from_the_deck_is_told_already_answered() {
        let (mut app, _parent_rx, _child_rx) = app_with_two_sessions();
        let first = app.deck_apply_order(DeckOrder::Reply {
            session_id: "parent".into(),
            id: "tool-1".into(),
            decision: "allow".into(),
            reason: None,
            answer: None,
        });
        assert!(first.ok);

        let second = app.deck_apply_order(DeckOrder::Reply {
            session_id: "parent".into(),
            id: "tool-1".into(),
            decision: "deny".into(),
            reason: None,
            answer: None,
        });
        assert!(!second.ok);
        assert_eq!(second.code.as_deref(), Some("already_answered"));
    }

    /// A question answered from the Deck leaves the prompt as the person
    /// answering it on the keyboard would.
    #[test]
    fn an_answer_from_the_deck_answers_the_question_that_session_was_asked() {
        let (mut app, mut parent_rx, _child_rx) = app_with_two_sessions();
        app.sessions.get_mut("parent").unwrap().pending_approvals.clear();
        app.sessions.get_mut("parent").unwrap().pending_user_question = Some(question("¿Sigo?"));

        let answer = app.deck_apply_order(DeckOrder::Reply {
            session_id: "parent".into(),
            id: "question:¿Sigo?".into(),
            decision: "answer".into(),
            reason: None,
            answer: Some("sí".into()),
        });

        assert!(answer.ok, "{answer:?}");
        assert!(matches!(
            parent_rx.try_recv(),
            Ok(HostMessage::UserInputResponse(text)) if text == "sí"
        ));
        assert!(app.sessions["parent"].pending_user_question.is_none());
    }

    /// A second answer to the same question is refused with the code, not
    /// with a second message to the agent.
    #[test]
    fn a_second_answer_to_a_question_is_already_answered() {
        let (mut app, _parent_rx, _child_rx) = app_with_two_sessions();
        app.sessions.get_mut("parent").unwrap().pending_approvals.clear();
        app.sessions.get_mut("parent").unwrap().pending_user_question = Some(question("¿Sigo?"));
        app.deck_apply_order(DeckOrder::Reply {
            session_id: "parent".into(),
            id: "question:¿Sigo?".into(),
            decision: "answer".into(),
            reason: None,
            answer: Some("sí".into()),
        });
        let second = app.deck_apply_order(DeckOrder::Reply {
            session_id: "parent".into(),
            id: "question:¿Sigo?".into(),
            decision: "answer".into(),
            reason: None,
            answer: Some("no".into()),
        });
        assert_eq!(second.code.as_deref(), Some("already_answered"));
    }

    /// `/deck off` takes the sessions off the Deck: there is no snapshot to
    /// send, so nothing is published until it comes back on.
    #[test]
    fn with_the_deck_off_nothing_is_published() {
        let mut app = App::default();
        app.deck.enabled = true;
        assert!(
            app.deck_snapshot().is_some(),
            "the TUI publishes its sessions by default"
        );

        app.deck_switch(false);
        assert!(app.deck_snapshot().is_none(), "off publishes nothing");

        app.deck_switch(true);
        assert!(app.deck_snapshot().is_some(), "on publishes again");
    }

    /// `[deck] enabled` is on when the file says nothing about it: a config
    /// written before the Deck existed keeps publishing.
    #[test]
    fn a_config_without_the_section_publishes() {
        let config: BlazerClientToml = toml::from_str("[ui]\nlang = \"es\"\n").unwrap();
        assert!(enabled_in(&config));
        let off: BlazerClientToml = toml::from_str("[deck]\nenabled = false\n").unwrap();
        assert!(!enabled_in(&off));
    }

    /// The line that tells the person where an answer came from is born in
    /// both languages, like every other one.
    #[test]
    fn the_from_the_deck_line_speaks_both_languages() {
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_es(), DeckNotice::Approved),
            "Aprobado desde el Deck"
        );
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_en(), DeckNotice::Approved),
            "Approved from the Deck"
        );
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_es(), DeckNotice::Denied),
            "Denegado desde el Deck"
        );
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_en(), DeckNotice::Denied),
            "Denied from the Deck"
        );
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_es(), DeckNotice::Stopped),
            "Parada desde el Deck"
        );
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_en(), DeckNotice::Stopped),
            "Stopped from the Deck"
        );
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_es(), DeckNotice::Message),
            "Mensaje desde el Deck"
        );
        assert_eq!(
            deck_notice_text(&crate::tui::i18n::lang_en(), DeckNotice::Message),
            "Message from the Deck"
        );
    }

    /// What the Deck sees of this TUI: which session is on screen, what each
    /// one is doing, and the request it waits on — the same vocabulary `list`
    /// uses for the host's own agents.
    #[test]
    fn the_snapshot_names_the_focused_session_and_what_it_waits_for() {
        let (app, _parent_rx, _child_rx) = app_with_two_sessions();
        let snapshot = app.deck_snapshot().expect("publishing is on by default");
        assert!(snapshot.len() >= 2, "{snapshot:?}");

        let parent = snapshot
            .iter()
            .find(|agent| agent.session_id == "parent")
            .expect("the session is published");
        assert_eq!(parent.status, "waiting_permission");
        assert_eq!(parent.origin, "tui");
        assert!(!parent.focused);
        let pending = parent.pending.as_ref().expect("the permission comes with it");
        assert_eq!(pending.kind, "permission");
        assert_eq!(pending.id, "tool-1");

        let child = snapshot
            .iter()
            .find(|agent| agent.session_id == "child")
            .expect("the session on screen is published");
        assert!(child.focused, "the session on screen says so");
    }

    /// A session that closed here will not be announced any more: it is named
    /// as gone so the Deck's key disappears at once.
    #[test]
    fn a_closed_session_says_goodbye() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session to start in");
        let (summaries, gone) = app.deck_publishable();
        assert!(summaries.expect("publishing is on").iter().any(|agent| agent.session_id == key));
        assert!(gone.is_empty());

        app.deck.announced.insert(key.clone());
        app.sessions.remove(&key);
        let (summaries, gone) = app.deck_publishable();
        assert!(summaries.is_some());
        assert_eq!(gone, vec![key], "the one that is gone is named");
    }

    fn summary_of_a_session(name: &str, session_id: &str) -> AgentSummary {
        AgentSummary {
            worktree: None,
            name: name.into(),
            session_id: session_id.into(),
            status: "running".into(),
            model: Some("gpt-5".into()),
            provider: Some("openai".into()),
            cwd: "/home/j/trabajo".into(),
            mode: "auto".into(),
            origin: PUBLISHER.into(),
            started_at: "2026-11-23T10:00:00Z".into(),
            updated_at: "2026-11-23T10:00:00Z".into(),
            current: Some("pensando".into()),
            cost_usd: None,
            input_tokens: 0,
            output_tokens: 0,
            context_tokens: 0,
            context_window: None,
            profile: None,
            connection: None,
            queued: false,
            pending: None,
            report: None,
            children: Vec::new(),
            focused: false,
            ext: None,
            quota_remaining: None,
            quota_resets_at: None,
            title: None,
        }
    }

    /// The publisher task against a real host: it connects, announces, gets
    /// the orders and answers them, and says goodbye when a session closes.
    /// This is the shape the Deck sees, end to end — a unit test on either
    /// half would pass with the two halves disagreeing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_publisher_task_puts_this_tuis_sessions_in_the_host() {
        use crate::agents_proto::{Request, Response};
        use crate::host::{connect, request, serve, Host, RuntimePaths};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let paths = RuntimePaths::in_dir(dir.path().join("runtime"));
        let host = Arc::new(Host::new(2));
        let shutdown = tokio_util::sync::CancellationToken::new();
        let server = tokio::spawn({
            let (paths, host, shutdown) = (paths.clone(), host.clone(), shutdown.clone());
            async move { serve(paths, host, shutdown, false).await }
        });
        for _ in 0..100 {
            if connect(&paths).await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let (updates, incoming) = mpsc::unbounded_channel();
        let (events, mut orders) = mpsc::unbounded_channel();
        let publisher = tokio::spawn(publish_loop(paths.clone(), incoming, events));

        // The app answers `Connected` with a fresh picture; this is that.
        match tokio::time::timeout(Duration::from_secs(15), orders.recv())
            .await
            .expect("the publisher reports its connection")
        {
            Some(DeckEvent::Connected) => {}
            _ => panic!("the first thing the task says is that it connected"),
        }
        updates
            .send(DeckUpdate::Sessions {
                summaries: vec![summary_of_a_session("mi sesión", "s-1")],
                gone: Vec::new(),
            })
            .unwrap();

        // `list` shows it to the Deck, after the debounce.
        let listed = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Ok(Response::Agents { agents, .. }) = request(&paths, &Request::List).await {
                    if agents.iter().any(|agent| agent.session_id == "s-1") {
                        return true;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the session reaches the host");
        assert!(listed);

        // An order for it arrives as a `command`, and its answer goes back.
        let paths_for_asker = paths.clone();
        let asker = tokio::spawn(async move {
            request(
                &paths_for_asker,
                &Request::Reply {
                    name: "mi sesión".into(),
                    id: "p1".into(),
                    decision: "allow".into(),
                    reason: None,
                    answer: None,
                },
            )
            .await
        });
        match tokio::time::timeout(Duration::from_secs(15), orders.recv())
            .await
            .expect("the order arrives")
        {
            Some(DeckEvent::Order { order, answer }) => {
                assert!(
                    matches!(&order, DeckOrder::Reply { id, session_id, .. } if id == "p1" && session_id == "s-1"),
                    "unexpected order {order:?}"
                );
                answer.send(DeckAnswer::ok()).unwrap();
            }
            _ => panic!("the publisher never handed the order to the app"),
        }
        assert!(matches!(
            asker.await.unwrap().unwrap(),
            Response::Ack
        ));

        // A closed session is named, and leaves `list` at once.
        updates
            .send(DeckUpdate::Sessions {
                summaries: Vec::new(),
                gone: vec!["s-1".into()],
            })
            .unwrap();
        let gone = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if let Ok(Response::Agents { agents, .. }) = request(&paths, &Request::List).await {
                    if !agents.iter().any(|agent| agent.session_id == "s-1") {
                        return true;
                    }
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the session leaves the host");
        assert!(gone);

        drop(updates);
        let _ = tokio::time::timeout(Duration::from_secs(5), publisher).await;
        shutdown.cancel();
        let _ = server.await;
    }

    /// El Deck aplica la pareja ANTES del esfuerzo.
    ///
    /// Un esfuerzo se guarda con el modelo para el que se elige. Al revés, el
    /// comando grabaría el nivel con el modelo que está sustituyendo, y el
    /// modelo nuevo no lo recibiría.
    #[test]
    fn a_deck_set_model_records_the_effort_for_the_model_it_just_named() {
        let (mut app, _parent_rx, _child_rx) = app_with_two_sessions();
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("chatgpt".into());
        app.sessions.get_mut("child").unwrap().provider_id = Some("chatgpt".into());

        app.deck_apply_order(DeckOrder::SetModel {
            session_id: "child".into(),
            model: Some("gpt-6-luna".into()),
            reasoning_effort: Some("low".into()),
        });

        assert_eq!(
            app.connection_snapshot.reasoning_effort.as_deref(),
            Some("low")
        );
        assert_eq!(
            app.connection_snapshot.reasoning_effort_model.as_deref(),
            Some("gpt-6-luna"),
            "the level belongs to the model this command named"
        );
        assert_eq!(
            app.connection_snapshot.reasoning_effort_provider.as_deref(),
            Some("chatgpt")
        );
    }
}
