//! `/recap`: a one-card summary of "where we left off", from a side call to the
//! cheapest model of the active provider (spec:
//! `design-notes/diseno/2026-10-02-recap-al-volver.md`).
//!
//! The card is a `System` message with `kind = "recap"`. `System` never reaches
//! the model — the JSONL entries do not carry it and the live mapping sends it
//! nowhere — so the card costs the main conversation zero context by
//! construction. The card itself is transient; the text of the last recap is
//! kept beside the session (`<id>.recap`) for the next resume.
//!
//! It only fires on its own when a session is reopened from disk (the TUI had
//! been closed) **and** the automatic recap is turned on: `[recap]` in
//! `client.toml`, or the Recap row of `/models` (03-12, block A, point 5 — a
//! recap is a model call nobody asked for, and no provider's safety or quota is
//! knowable from here). A TUI that stays open never recaps by itself; `/recap`
//! is always there by hand, switch or no switch.

use super::*;
use super::task_models::recap_settings;
use blazer_core::recap::{
    recap_card, recap_prompt, recap_visible_messages, RECAP_KIND, RECAP_MAX_TOKENS,
    RECAP_MIN_VISIBLE, RECAP_SYSTEM, RECAP_TRANSCRIPT_BUDGET,
};
use chrono::{Duration, Utc};

/// The "generating…" notice that stands in for the card until it arrives.
pub(super) const RECAP_PENDING_KIND: &str = "recap-pending";
/// Same threshold as the mechanical away summary, so the two never disagree
/// about what "away" means.
const RECAP_IDLE_MINUTES: i64 = 10;

/// How a recap gets its model.
///
/// Two sources, and neither of them is the server's own route: the pair must
/// be one the person can see in the bar while the card is being written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RecapRoute {
    /// The "Recap" row of `/models` — or the `[recap]` table of
    /// `client.toml`: the person pinned a pair for this, so that is what
    /// answers even when it is not the session's. Both halves travel in server
    /// mode: a bare model is not a route there, and the server would resolve
    /// it against whichever provider it happened to have active.
    Slot {
        server_provider: Option<String>,
        server_model: Option<String>,
    },
    /// Nothing pinned: the pair this session is on, provider included.
    ///
    /// A recap is part of the conversation it describes, so it answers with
    /// the conversation's own model. Asking the server's active route instead
    /// is how a ChatGPT session came back recapped by the local Inkling while
    /// the person believed they were in ChatGPT (03-12); a cheaper model for
    /// recaps is a choice the person makes in `/models`, never one made for
    /// them underneath.
    Session {
        provider: Option<String>,
        model: Option<String>,
    },
}

impl RecapRoute {
    /// The model a card being written belongs to, for the notice that says so.
    fn model(&self) -> Option<&str> {
        match self {
            RecapRoute::Slot { server_model, .. } => server_model.as_deref(),
            RecapRoute::Session { model, .. } => model.as_deref(),
        }
    }
}

/// What to do with a session that was just loaded from disk, i.e. the TUI had
/// been closed. A TUI that stayed open never recaps by itself.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ResumePlan {
    /// Back within the threshold: nothing to say.
    Nothing,
    /// Too little conversation for a model call; the mechanical away summary
    /// (which has its own gate) is the whole answer.
    Mechanical,
    /// The conversation has not moved since the stored recap: reuse it, free.
    ShowStored,
    /// Ask the model.
    Generate,
}

pub(super) fn resume_plan(
    gap: Duration,
    visible: usize,
    stored_count: Option<usize>,
) -> ResumePlan {
    if gap < Duration::minutes(RECAP_IDLE_MINUTES) {
        ResumePlan::Nothing
    } else if visible < RECAP_MIN_VISIBLE {
        ResumePlan::Mechanical
    } else if stored_count == Some(visible) {
        ResumePlan::ShowStored
    } else {
        ResumePlan::Generate
    }
}

/// The plan for a session that was just loaded from disk, with the automatic
/// recap's switch applied first.
///
/// OFF means nothing at all happens on a resume — not the model call, not the
/// card, and not the mechanical away summary either, which is part of this
/// same plan (03-12, block A, point 5: with the recap off, a resume says
/// nothing). A typed `/recap` is a different thing and is never gated here:
/// the person asking for one, right now, is not a call nobody asked for.
pub(super) fn resume_recap_plan(
    enabled: bool,
    gap: Duration,
    visible: usize,
    stored_count: Option<usize>,
) -> ResumePlan {
    if !enabled {
        return ResumePlan::Nothing;
    }
    resume_plan(gap, visible, stored_count)
}

/// The last recap of a session, kept beside it (`<id>.recap`) so a later resume
/// can reuse it. Not part of the session metadata: that file is rewritten on
/// every save and belongs to blazer-core.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct StoredRecap {
    /// Visible-message count the recap was written from.
    pub count: usize,
    pub text: String,
    pub at: String,
}

fn load_stored_recap(path: &std::path::Path) -> Option<StoredRecap> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn store_recap(path: &std::path::Path, count: usize, text: &str) {
    let stored = StoredRecap {
        count,
        text: text.to_string(),
        at: Utc::now().to_rfc3339(),
    };
    if let Ok(json) = serde_json::to_string(&stored) {
        // Best effort: losing it only costs one model call on the next resume.
        let _ = std::fs::write(path, json);
    }
}

fn recap_sidecar_path(session_id: &str) -> Option<std::path::PathBuf> {
    Some(App::project_sessions_dir()?.join(format!("{session_id}.recap")))
}
/// Where a recap came from decides what happens when it lands or fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecapOrigin {
    /// `/recap` typed by hand: errors are shown.
    Typed,
    /// A session reopened from disk: a "generating" placeholder is waiting to
    /// be replaced, and failure falls back instead of complaining.
    Resume,
}

/// What a finished background recap leaves for the loop to pick up.
pub(super) struct RecapOutcome {
    session_id: String,
    /// Visible-message count the recap was built from.
    count: usize,
    origin: RecapOrigin,
    card: Result<String, String>,
    /// An older recap of this session, shown if the call fails.
    fallback: Option<String>,
    store_to: Option<std::path::PathBuf>,
}

impl App {
    /// `/recap`, typed. Only LAUNCHES the side call — it must not hold the loop.
    /// The card arrives through `poll_recap_inbox`.
    ///
    /// Never gated by the switch that keeps the automatic recap off: typing
    /// `/recap` IS asking for one, which is the opposite of the call nobody
    /// asked for. `[recap]`'s pair still writes it, because that is the pair
    /// the person chose for recaps.
    pub(super) fn start_recap(&mut self) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        let Some(transcript) = self.active_session().map(|s| s.messages.clone()) else {
            return;
        };
        let visible = recap_visible_messages(&transcript);
        if visible.len() < RECAP_MIN_VISIBLE {
            self.push_system_message(tr!(self, "recap-too-short").to_string());
            return;
        }
        // One at a time per session: a held-down `/recap` must not stack calls.
        if self.recap_inflight.contains(&session_id) {
            return;
        }
        let route = self.recap_route(&self.connection_snapshot.clone());
        self.launch_recap(session_id, RecapOrigin::Typed, &visible, None, None, route);
    }

    /// Called by the session picker right after loading a session FROM DISK —
    /// the only moment the TUI "comes back". Decides between nothing, the
    /// mechanical summary, the stored recap and a fresh call.
    pub(super) fn begin_resume_recap(&mut self) {
        // Off unless the person asked for it. Turned on in `/models` → Recap,
        // or with `[recap] enabled = true` in `client.toml` (03-12, block A,
        // point 5: nobody can know from here whether a provider is safe or has
        // quota left, so a recap is never shipped on).
        //
        // Read once and used for the plan too: the switch is the file's, and
        // reading it twice could straddle a `/models` save.
        let recap_on = self.recap_enabled();
        if !recap_on {
            return;
        }
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        let Some((transcript, last_updated)) = self.active_session().and_then(|s| {
            let entry = s.session.as_ref()?;
            let updated = chrono::DateTime::parse_from_rfc3339(&entry.last_updated)
                .ok()?
                .with_timezone(&Utc);
            Some((s.messages.clone(), updated))
        }) else {
            return;
        };
        let visible = recap_visible_messages(&transcript);
        let gap = Utc::now().signed_duration_since(last_updated);
        let sidecar = recap_sidecar_path(&session_id);
        let stored = sidecar.as_deref().and_then(load_stored_recap);
        match resume_recap_plan(
            recap_on,
            gap,
            visible.len(),
            stored.as_ref().map(|r| r.count),
        ) {
            ResumePlan::Nothing => {}
            ResumePlan::Mechanical => self.inject_away_summary_if_needed(),
            ResumePlan::ShowStored => {
                if let Some(stored) = stored {
                    self.push_card(&session_id, Some(RECAP_KIND), stored.text);
                }
            }
            ResumePlan::Generate => {
                if self.recap_inflight.contains(&session_id) {
                    return;
                }
                let route = self.recap_route(&self.connection_snapshot.clone());
                // The notice names the model writing it: the bar and the card
                // then say the same thing, which is the whole point.
                self.push_card(
                    &session_id,
                    Some(RECAP_PENDING_KIND),
                    tr!(
                        self,
                        "recap-generating",
                        model = route.model().unwrap_or("—")
                    )
                    .to_string(),
                );
                let fallback = stored.map(|r| r.text);
                self.launch_recap(
                    session_id,
                    RecapOrigin::Resume,
                    &visible,
                    Some(gap),
                    fallback,
                    route,
                );
            }
        }
    }

    fn launch_recap(
        &mut self,
        session_id: String,
        origin: RecapOrigin,
        visible: &[&ChatMessage],
        away: Option<Duration>,
        fallback: Option<String>,
        route: RecapRoute,
    ) {
        self.recap_inflight.insert(session_id.clone());
        let count = visible.len();
        let prompt = recap_prompt(visible, away, RECAP_TRANSCRIPT_BUDGET);
        let store_to = recap_sidecar_path(&session_id);
        // The session's own provider rides along in direct mode too: the
        // process default is another provider entirely.
        let connection = self.session_connection_snapshot();
        let (slot, provider, model) = match &route {
            RecapRoute::Slot {
                server_provider,
                server_model,
            } => (
                Some(TaskSlot::Recap),
                server_provider.clone(),
                server_model.clone(),
            ),
            RecapRoute::Session { provider, model } => (None, provider.clone(), model.clone()),
        };
        let inbox = self.recap_inbox.clone();
        tokio::spawn(async move {
            let result = Self::backend_complete_for(
                &connection,
                slot,
                RECAP_SYSTEM.to_string(),
                prompt,
                RECAP_MAX_TOKENS,
                provider,
                model,
                Some(session_id.clone()),
            )
            .await;
            let outcome = RecapOutcome {
                card: result.and_then(|raw| recap_card(&raw)),
                session_id,
                count,
                origin,
                fallback,
                store_to,
            };
            if let Ok(mut queue) = inbox.lock() {
                queue.push(outcome);
            }
        });
    }

    /// Whether the automatic recap is on as `client.toml` stands NOW.
    ///
    /// Read live, on every resume, never snapshotted at startup: `/models`
    /// writes the switch, and a session reopened right after must obey the
    /// file the person just edited. A file that does not parse is OFF — a
    /// preference nobody can read must not spend money.
    pub(super) fn recap_enabled(&self) -> bool {
        let Ok((_, config)) = Self::load_client_toml_for_write() else {
            return false;
        };
        recap_settings(&config, &self.resolved_connection_mode_snapshot()).enabled
    }

    /// Decide where the recap's model comes from (see [`RecapRoute`]).
    ///
    /// `[recap]`'s pair (or the `recap` slot it is laid over) wins over the
    /// session's, and it arrives here as an ordinary task binding, so direct
    /// mode dials the provider's own `base_url` and key exactly as any other
    /// background call does.
    fn recap_route(&self, connection: &BlazerClientTomlConnection) -> RecapRoute {
        if let Some(binding) = Self::task_binding(connection, TaskSlot::Recap) {
            let server = Self::resolved_connection_mode_for(connection) == "server";
            return RecapRoute::Slot {
                // The pair, not the model alone: with eleven providers
                // announcing the same model, a bare name is how a request ends
                // up on whichever provider the server has active.
                server_provider: if server {
                    binding.provider().map(str::to_string)
                } else {
                    None
                },
                server_model: server.then(|| binding.model().to_string()),
            };
        }
        // No slot: the session's own pair, the same one the bar shows and the
        // next turn would use.
        let (model, provider) = self.active_turn_model_pair();
        RecapRoute::Session { provider, model }
    }

    /// Drains finished recaps into the chat. Returns whether anything changed
    /// (so the loop knows to redraw).
    pub(super) fn poll_recap_inbox(&mut self) -> bool {
        let finished = match self.recap_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for outcome in finished {
            let sid = outcome.session_id.clone();
            self.recap_inflight.remove(&sid);
            match outcome.card {
                Ok(content) => {
                    if let Some(path) = &outcome.store_to {
                        store_recap(path, outcome.count, &content);
                    }
                    self.settle_card(&sid, Some(content));
                }
                Err(error) => match (outcome.origin, outcome.fallback) {
                    // Back from a closed TUI: an older recap beats nothing.
                    (RecapOrigin::Resume, Some(older)) => {
                        tracing::warn!(target: "blazer::recap", %error, "recap failed, showing the stored one");
                        self.settle_card(&sid, Some(older));
                    }
                    // Nothing stored: the mechanical summary of old is the last resort.
                    (RecapOrigin::Resume, None) => {
                        tracing::warn!(target: "blazer::recap", %error, "recap failed, falling back to the mechanical summary");
                        self.settle_card(&sid, None);
                        if self.active_session_id.as_deref() == Some(sid.as_str()) {
                            self.inject_away_summary_if_needed();
                        }
                    }
                    (RecapOrigin::Typed, _) => {
                        let message = i18n::t(&self.lang, "recap-error", &[("error", &error)]);
                        self.push_card(&sid, None, message.into_owned());
                    }
                },
            }
        }
        true
    }

    /// Turns the "generating…" placeholder into the card, in place (or removes
    /// it when there is nothing to show). With no placeholder around — a typed
    /// `/recap` — the card is appended.
    fn settle_card(&mut self, session_id: &str, card: Option<String>) {
        let Some(session) = self.sessions.get_mut(session_id) else {
            return;
        };
        let placeholder = session
            .messages
            .iter()
            .position(|m| m.kind.as_deref() == Some(RECAP_PENDING_KIND));
        match (placeholder, card) {
            (Some(i), Some(text)) => {
                session.messages[i].kind = Some(RECAP_KIND.to_string());
                session.messages[i].content = text;
            }
            (Some(i), None) => {
                session.messages.remove(i);
            }
            (None, Some(text)) => self.push_card(session_id, Some(RECAP_KIND), text),
            (None, None) => {}
        }
    }

    /// A `System` message in a given session (not necessarily the active one:
    /// the user may have switched while the call was in flight). Transient on
    /// purpose — no `save_history`.
    fn push_card(&mut self, session_id: &str, kind: Option<&str>, content: String) {
        // A blank card is a «System» row with nothing in it. A model that
        // answers nothing, or a fallback with no text, must not leave one.
        if content.trim().is_empty() {
            return;
        }
        let follow =
            self.active_session_id.as_deref() == Some(session_id) && self.is_scrolled_to_bottom();
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::System,
                content,
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: kind.map(str::to_string),
                timestamp: Utc::now(),
            });
        }
        if follow {
            self.scroll_to_bottom();
        }
    }
}

#[cfg(test)]
mod blank_card_tests {
    use super::*;

    /// La tarjeta de recap es otro `System`: un recap vacío (un modelo que
    /// contesta nada, un fallo que no dice nada) no puede dejar el renglón en
    /// blanco en el transcript.
    #[test]
    fn a_blank_recap_card_is_not_painted() {
        let mut app = App::default();
        let Some(session_id) = app.active_session_id.clone() else {
            panic!("the app starts with a session");
        };

        app.push_card(&session_id, Some(RECAP_KIND), "  ".to_string());
        app.push_card(&session_id, Some(RECAP_KIND), String::new());

        let blank = app
            .active_session()
            .expect("the session is there")
            .messages
            .iter()
            .filter(|message| matches!(message.role, MessageRole::System))
            .filter(|message| message.content.trim().is_empty())
            .count();
        assert_eq!(blank, 0, "no blank System card");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- when the TUI comes back --------------------------------------------

    #[test]
    fn a_short_absence_says_nothing() {
        assert_eq!(
            resume_plan(Duration::minutes(9), 6, None),
            ResumePlan::Nothing
        );
    }

    #[test]
    fn a_long_absence_asks_the_model() {
        assert_eq!(
            resume_plan(Duration::minutes(194), 6, None),
            ResumePlan::Generate
        );
    }

    #[test]
    fn if_the_conversation_has_not_moved_the_stored_recap_is_reused_for_free() {
        assert_eq!(
            resume_plan(Duration::hours(5), 6, Some(6)),
            ResumePlan::ShowStored
        );
        // …but once it has, a stale one is not enough.
        assert_eq!(
            resume_plan(Duration::hours(5), 8, Some(6)),
            ResumePlan::Generate
        );
    }

    #[test]
    fn a_nearly_empty_session_leaves_it_to_the_mechanical_summary() {
        assert_eq!(
            resume_plan(Duration::hours(5), 1, None),
            ResumePlan::Mechanical
        );
    }

    /// The decision, with no network anywhere near it. With the recap off the
    /// plan is `Nothing` for every gap: not the model call, not the stored
    /// card, and not the mechanical away summary either — a resume with the
    /// recap off says nothing (03-12, block A, point 5).
    #[test]
    fn with_the_recap_off_a_resume_plans_nothing_at_all() {
        // Every shape of "away", including the short one that never planned
        // anything: off is Nothing for all of them.
        let cases = [
            (Duration::hours(194), 6, None),
            (Duration::hours(5), 1, None),
            (Duration::hours(5), 6, Some(6)),
            (Duration::minutes(1), 2, None),
        ];
        for (gap, visible, stored) in cases {
            assert_eq!(
                resume_recap_plan(false, gap, visible, stored),
                ResumePlan::Nothing,
                "off: {gap:?}, {visible} visible, stored {stored:?}"
            );
        }
        // …and ON, the cases that were a recap before the switch existed still
        // are one: the switch only ever takes a plan away.
        for (gap, visible, stored) in &cases[..3] {
            assert_ne!(
                resume_recap_plan(true, *gap, *visible, *stored),
                ResumePlan::Nothing,
                "on: {gap:?}, {visible} visible, stored {stored:?}"
            );
        }
        assert_eq!(
            resume_recap_plan(true, Duration::hours(194), 6, None),
            ResumePlan::Generate
        );
    }

    #[test]
    fn the_stored_recap_survives_a_round_trip_on_disk() {
        let dir = std::env::temp_dir().join(format!("blazer-recap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("abc.recap");
        assert!(load_stored_recap(&path).is_none(), "nothing stored yet");
        store_recap(&path, 7, "Estabas con el login");
        let stored = load_stored_recap(&path).unwrap();
        assert_eq!(
            (stored.count, stored.text.as_str()),
            (7, "Estabas con el login")
        );
        std::fs::write(&path, "no es json").unwrap();
        assert!(
            load_stored_recap(&path).is_none(),
            "a corrupt file is just 'nothing stored'"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- the card and the inbox -------------------------------------------

    #[test]
    fn the_card_shows_the_summary_then_the_next_step_after_an_arrow() {
        let card = recap_card(r#"{"summary":"Vas por el login.","next_action":"Probar el token"}"#);
        assert_eq!(card.unwrap(), "Vas por el login.\n\n→ Probar el token");
        assert_eq!(
            recap_card(r#"{"summary":"Solo esto.","next_action":null}"#).unwrap(),
            "Solo esto."
        );
        assert!(
            recap_card("   ").is_err(),
            "an empty reply is an error, not a blank card"
        );
    }

    fn outcome(
        app: &App,
        origin: RecapOrigin,
        card: Result<String, String>,
        fallback: Option<&str>,
    ) -> RecapOutcome {
        RecapOutcome {
            session_id: app.active_session_id.clone().unwrap(),
            count: 4,
            origin,
            card,
            fallback: fallback.map(str::to_string),
            store_to: None,
        }
    }

    fn deliver(app: &mut App, o: RecapOutcome) -> bool {
        app.recap_inflight.insert(o.session_id.clone());
        app.recap_inbox.lock().unwrap().push(o);
        app.poll_recap_inbox()
    }

    fn messages(app: &App) -> Vec<ChatMessage> {
        app.active_session().unwrap().messages.clone()
    }

    fn put_placeholder(app: &mut App) {
        let id = app.active_session_id.clone().unwrap();
        app.push_card(&id, Some(RECAP_PENDING_KIND), "Generando recap…".into());
    }

    #[test]
    fn a_finished_typed_recap_lands_as_a_system_card() {
        let mut app = App::default();
        let o = outcome(&app, RecapOrigin::Typed, Ok("Resumen listo".into()), None);
        assert!(
            deliver(&mut app, o),
            "something changed, the loop must redraw"
        );
        let card = messages(&app).pop().unwrap();
        assert!(
            matches!(card.role, MessageRole::System),
            "System never reaches the model"
        );
        assert_eq!(card.kind.as_deref(), Some(RECAP_KIND));
        assert_eq!(card.content, "Resumen listo");
        assert!(app.recap_inflight.is_empty());
        assert!(!app.poll_recap_inbox(), "an empty inbox changes nothing");
    }

    #[test]
    fn on_resume_the_generating_notice_turns_into_the_card_in_place() {
        let mut app = App::default();
        put_placeholder(&mut app);
        let before = messages(&app).len();
        let o = outcome(
            &app,
            RecapOrigin::Resume,
            Ok("Llevabas 3 h fuera".into()),
            None,
        );
        deliver(&mut app, o);
        let after = messages(&app);
        assert_eq!(after.len(), before, "replaced, not appended");
        let card = after.last().unwrap();
        assert_eq!(card.kind.as_deref(), Some(RECAP_KIND));
        assert_eq!(card.content, "Llevabas 3 h fuera");
    }

    #[test]
    fn if_the_call_fails_on_resume_the_older_stored_recap_is_shown() {
        let mut app = App::default();
        put_placeholder(&mut app);
        let o = outcome(
            &app,
            RecapOrigin::Resume,
            Err("timeout".into()),
            Some("El de la otra vez"),
        );
        deliver(&mut app, o);
        let card = messages(&app).pop().unwrap();
        assert_eq!(card.kind.as_deref(), Some(RECAP_KIND));
        assert_eq!(card.content, "El de la otra vez");
    }

    #[test]
    fn if_the_call_fails_with_nothing_stored_the_notice_just_goes_away() {
        let mut app = App::default();
        put_placeholder(&mut app);
        let o = outcome(&app, RecapOrigin::Resume, Err("timeout".into()), None);
        deliver(&mut app, o);
        assert!(
            messages(&app)
                .iter()
                .all(|m| m.kind.as_deref() != Some(RECAP_PENDING_KIND)),
            "a 'generating' notice must never be left hanging"
        );
    }

    #[test]
    fn a_typed_recap_that_fails_says_so() {
        let mut app = App::default();
        let o = outcome(
            &app,
            RecapOrigin::Typed,
            Err("timeout".into()),
            Some("viejo"),
        );
        deliver(&mut app, o);
        let notice = messages(&app).pop().unwrap();
        assert!(notice.content.contains("timeout"), "{}", notice.content);
        assert_eq!(notice.kind, None, "an error is a plain notice, not a card");
    }

    #[test]
    fn recap_on_an_empty_conversation_explains_instead_of_calling_the_model() {
        let mut app = App::default();
        app.handle_command("/recap");
        assert!(matches!(
            messages(&app).pop().unwrap().role,
            MessageRole::System
        ));
        assert!(
            app.recap_inflight.is_empty(),
            "no call may have been launched"
        );
    }

    #[test]
    fn the_alias_is_wired_too() {
        let mut app = App::default();
        app.handle_command("/rc");
        assert!(matches!(
            messages(&app).pop().unwrap().role,
            MessageRole::System
        ));
    }
}

#[cfg(test)]
mod route_tests {
    //! Which model a recap asks. Live, 03-12: a ChatGPT session reopened in
    //! server mode was recapped by the server's own provider (Inkling, heard on
    //! the server's GPU) while the person believed they were in ChatGPT.
    use super::*;
    use crate::tui::models::BlazerClientTomlConnection;
    use std::sync::{Arc, Mutex};

    /// A server-mode app whose session is on `provider`/`model` and whose
    /// server sits on a different pair, as it did that night (server: local /
    /// inkling, session: chatgpt / gpt-6-astra).
    fn server_app_on(url: &str, provider: &str, model: &str) -> App {
        let mut app = App::default();
        app.connection_snapshot = BlazerClientTomlConnection {
            mode: Some("server".into()),
            server_url: Some(url.into()),
            ..Default::default()
        };
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [
                    {"id": "local", "label": "Local", "provider": "openai",
                     "baseUrl": "http://server:8181", "activeModel": "inkling-2-mini",
                     "models": ["inkling-2-mini"]},
                    {"id": "chatgpt", "label": "ChatGPT", "provider": "openai",
                     "baseUrl": "https://chatgpt.com/backend-api/codex",
                     "activeModel": "gpt-6.2-sol",
                     "models": ["gpt-6.2-sol", "gpt-6-astra"]}
                ]
            }))
            .unwrap(),
        );
        app.active_session_mut().unwrap().provider_id = Some(provider.to_string());
        app.active_session_mut().unwrap().model = Some(model.to_string());
        let id = app.active_session_id.clone().unwrap();
        let updated = (chrono::Utc::now() - chrono::Duration::hours(5)).to_rfc3339();
        app.active_session_mut().unwrap().session = Some(blazer_core::SessionIndexEntry {
            id: id.clone(),
            title: Some("Sesión de ChatGPT".into()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: Some(model.to_string()),
            provider_id: Some(provider.to_string()),
            parent_session_id: None,
            origin: None,
            created_at: updated.clone(),
            last_updated: updated,
        });
        app.push_user_message("arregla el login");
        app.active_session_mut()
            .unwrap()
            .messages
            .push(ChatMessage {
                id: "m2".into(),
                role: MessageRole::Assistant,
                content: "Voy a revisar el módulo".into(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Utc::now(),
            });
        app
    }

    /// A `/api/backend/complete` that answers a recap JSON and keeps every body
    /// it was asked with.
    fn recording_server() -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; length];
                let _ = reader.read_exact(&mut body);
                sink.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&body).to_string());
                let answer = serde_json::json!({
                    "content": "{\"summary\":\"Vas por el login.\"}",
                    "providerId": "chatgpt",
                    "model": "gpt-6-astra",
                })
                .to_string();
                let mut stream = stream;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    answer.len(),
                    answer
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (url, seen)
    }

    async fn finish_recap(app: &mut App) {
        for _ in 0..200 {
            if app.poll_recap_inbox() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("the recap never came back");
    }

    #[tokio::test]
    async fn the_recap_asks_the_sessions_own_provider_and_model() {
        // A config of this test's own: a `[workloads].recap` pinned on the
        // machine running the suite would otherwise be the route.
        let (_home, _path) = client_toml("");
        let (url, seen) = recording_server();
        let mut app = server_app_on(&url, "chatgpt", "gpt-6-astra");
        app.start_recap();
        finish_recap(&mut app).await;

        let bodies = seen.lock().unwrap().clone();
        let body: serde_json::Value =
            serde_json::from_str(bodies.first().expect("one call")).unwrap();
        assert_eq!(body["providerId"], "chatgpt", "{body}");
        assert_eq!(body["model"], "gpt-6-astra", "{body}");
    }

    /// The card names the model that is writing it, so the person is never
    /// told «Generating…» about a model they cannot see.
    /// One thread per test, not one per runtime: the config override the
    /// switch reads is thread-local, and a multi-threaded runtime would poll
    /// this body on a worker that never saw it.
    #[tokio::test]
    async fn the_generating_card_names_the_model_doing_the_recap() {
        let (url, _seen) = recording_server();
        let (_home, _path) = client_toml(RECAP_ON_IN_THE_FILE);
        let mut app = server_app_on(&url, "chatgpt", "gpt-6-astra");
        app.begin_resume_recap();
        let pending = app
            .active_session()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.kind.as_deref() == Some(RECAP_PENDING_KIND))
            .expect("the generating card is there");
        assert!(
            pending.content.contains("gpt-6-astra"),
            "{}",
            pending.content
        );
        finish_recap(&mut app).await;
    }

    // ---- the switch, 03-12 -------------------------------------------------
    //
    // Javiju, 03-12 (block A, point 5): the recap that fires on coming back to
    // a session is OFF unless somebody asked for it. A recap is a model call
    // nobody requested, and no provider's safety or quota is knowable from
    // here, so the default spends nothing and says nothing.

    /// The smallest `client.toml` that turns the automatic recap on — the
    /// same line the docs teach.
    const RECAP_ON_IN_THE_FILE: &str = "[recap]\nenabled = true\n";

    /// A `client.toml` this test alone reads. The override is thread-local, so
    /// no parallel test writes into (or reads from) this file, and nothing
    /// touches the real `~/.blazer` — the same seam the omen-alpha config
    /// tests use (`config_paths::test_override`).
    fn client_toml(
        text: &str,
    ) -> (
        tempfile::TempDir,
        crate::tui::config_paths::test_override::Guard,
    ) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("client.toml");
        std::fs::write(&path, text).expect("write the test config");
        let guard = crate::tui::config_paths::test_override::override_client_config_path(path);
        (dir, guard)
    }

    /// Nothing in the file, nothing pinned in `/models`: coming back to the
    /// session plans nothing, starts nothing and asks the server nothing.
    #[tokio::test]
    async fn a_resume_with_no_recap_configuration_asks_nothing() {
        let (_home, _path) = client_toml("");
        let (url, seen) = recording_server();
        let mut app = server_app_on(&url, "chatgpt", "gpt-6-astra");

        app.begin_resume_recap();

        assert!(
            app.recap_inflight.is_empty(),
            "no call may have been launched"
        );
        assert!(
            !app.active_session()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.kind.as_deref() == Some(RECAP_PENDING_KIND)),
            "not even the «Generating…» notice: a resume with the recap off says nothing"
        );
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(
            seen.lock().unwrap().is_empty(),
            "no model call, not even one that fails: {:?}",
            seen.lock().unwrap()
        );
    }

    /// `[recap] enabled = true, provider, model`: the call goes to that pair,
    /// not to the session's.
    #[tokio::test]
    async fn the_recap_table_names_the_pair_the_side_call_carries() {
        let (_home, _path) = client_toml(
            "[recap]\nenabled = true\nprovider = \"opencode-go\"\nmodel = \"deepseek-v4-flash\"\n",
        );
        let (url, seen) = recording_server();
        let mut app = server_app_on(&url, "chatgpt", "gpt-6-astra");

        app.begin_resume_recap();
        finish_recap(&mut app).await;

        let bodies = seen.lock().unwrap().clone();
        let body: serde_json::Value =
            serde_json::from_str(bodies.first().expect("one call")).unwrap();
        assert_eq!(body["providerId"], "opencode-go", "{body}");
        assert_eq!(body["model"], "deepseek-v4-flash", "{body}");
    }

    /// `[recap] enabled = true` and no pair: on, with the session's own model
    /// and provider — the pair the bar shows.
    #[tokio::test]
    async fn a_recap_with_no_pair_of_its_own_uses_the_sessions() {
        let (_home, _path) = client_toml(RECAP_ON_IN_THE_FILE);
        let (url, seen) = recording_server();
        let mut app = server_app_on(&url, "chatgpt", "gpt-6-astra");

        app.begin_resume_recap();
        finish_recap(&mut app).await;

        let bodies = seen.lock().unwrap().clone();
        let body: serde_json::Value =
            serde_json::from_str(bodies.first().expect("one call")).unwrap();
        assert_eq!(body["providerId"], "chatgpt", "{body}");
        assert_eq!(body["model"], "gpt-6-astra", "{body}");
    }

    /// `[recap] enabled = false` and nothing pinned: nothing, as with no file
    /// at all. An explicit «no» beats the absence of a file.
    #[tokio::test]
    async fn an_explicit_false_leaves_the_resume_silent() {
        let (_home, _path) = client_toml("[recap]\nenabled = false\n");
        let (url, seen) = recording_server();
        let mut app = server_app_on(&url, "chatgpt", "gpt-6-astra");

        app.begin_resume_recap();

        assert!(
            app.recap_inflight.is_empty(),
            "no call may have been launched"
        );
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert!(
            seen.lock().unwrap().is_empty(),
            "no model call: {:?}",
            seen.lock().unwrap()
        );
    }
}
