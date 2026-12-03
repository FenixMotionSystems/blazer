//! `/review`: a side call that reads the repository's current diff and answers
//! in the chat as an ordinary assistant message.
//!
//! Two things here are deliberate and easy to get wrong:
//!
//! * The answer is an `Assistant` message, not the recap's `System` card. A
//!   review belongs to the conversation — the next turn has to be able to say
//!   «arregla el segundo hallazgo» and know what that is — so it is written to
//!   the session's own JSONL as well: the agent rebuilds its history from the
//!   file, never from this panel (`agent::builder`), and a review that only
//!   lived in memory would vanish on a panel switch and never reach the model.
//! * Nothing runs the agent loop. The diff is read on the blocking pool, the
//!   call is a one-shot (`backend_complete_for`), and the answer comes back
//!   through an inbox the run loop drains, like the recap's: a `git diff` of a
//!   large tree or a slow provider must not hold the screen.

use super::*;
use blazer_core::review::{collect_diff, review_prompt, REVIEW_MAX_TOKENS, REVIEW_SYSTEM};
use chrono::Utc;

/// The «reviewing…» notice that stands in for the answer until it arrives.
/// Flagged with a kind so the answer can take its place, and so a failure
/// never leaves a row saying it is still working.
pub(super) const REVIEW_PENDING_KIND: &str = "review-pending";

/// How a review gets its model, the same two sources a recap has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReviewRoute {
    /// The «Revisión» row of `/models`: the person pinned a model for this, so
    /// that is what answers even when it is not the session's. `server_model`
    /// names it for the server.
    Slot { server_model: Option<String> },
    /// Nothing pinned: the pair this session is on, provider included.
    Session {
        provider: Option<String>,
        model: Option<String>,
    },
}

impl ReviewRoute {
    /// The model a review in flight belongs to, for the notice that says so.
    fn model(&self) -> Option<&str> {
        match self {
            ReviewRoute::Slot { server_model } => server_model.as_deref(),
            ReviewRoute::Session { model, .. } => model.as_deref(),
        }
    }
}

/// What a finished background review leaves for the loop to pick up.
pub(super) struct ReviewOutcome {
    /// The panel that asked. The answer lands there even when another session
    /// is on screen by the time it arrives.
    session_id: String,
    answer: Result<String, String>,
}

impl App {
    /// `/review`, typed. Only LAUNCHES the side call — it must not hold the
    /// loop. The answer arrives through `poll_review_inbox`.
    pub(super) fn start_review(&mut self) {
        let Some(session_id) = self.active_session_id.clone() else {
            return;
        };
        // One at a time per session: a held-down `/review` must not stack calls
        // on the same diff.
        if self.review_inflight.contains(&session_id) {
            return;
        }
        // The call rides this process's runtime, like every other side call.
        // A build without one — the composer-clearing test walks every order —
        // has nowhere to leave an answer, so nothing is started and nothing is
        // announced: a «reviewing…» row nobody will ever settle is worse than
        // silence.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let route = self.review_route(&self.connection_snapshot.clone());
        // The repo is the folder this session's turn belongs to, not wherever
        // the process was started: a session resumed from another project is
        // reviewed in ITS tree.
        let dir = self.session_workspace_dir();
        let store = self.review_store_target(&session_id);
        // The session's own provider rides along in direct mode too: the
        // process default is another provider entirely.
        let connection = self.session_connection_snapshot();
        let (slot, provider, model) = match &route {
            ReviewRoute::Slot { server_model } => {
                (Some(TaskSlot::Review), None, server_model.clone())
            }
            ReviewRoute::Session { provider, model } => (None, provider.clone(), model.clone()),
        };
        self.review_inflight.insert(session_id.clone());
        let notice = tr!(
            self,
            "review-start",
            model = route.model().unwrap_or("—")
        )
        .to_string();
        self.push_pending_notice(&session_id, notice);
        let inbox = self.review_inbox.clone();
        runtime.spawn(async move {
            let answer =
                Self::review_answer(&connection, slot, provider, model, dir, session_id.clone())
                    .await;
            // On disk BEFORE the loop is told: the agent builds its next turn
            // from the file, and an answer only the screen knows is an answer
            // the model cannot talk about.
            if let (Ok(text), Some((dir, disk_id))) = (&answer, store.as_ref()) {
                store_review_answer(dir, disk_id, text);
            }
            if let Ok(mut queue) = inbox.lock() {
                queue.push(ReviewOutcome { session_id, answer });
            }
        });
    }

    /// The one-shot call: read the diff, ask, and keep the words.
    async fn review_answer(
        connection: &BlazerClientTomlConnection,
        slot: Option<TaskSlot>,
        provider: Option<String>,
        model: Option<String>,
        dir: std::path::PathBuf,
        session_id: String,
    ) -> Result<String, String> {
        // `git diff` on a big tree is slow and blocking: the blocking pool,
        // never the thread that draws the screen.
        let collected = tokio::task::spawn_blocking(move || collect_diff(&dir))
            .await
            .map_err(|error| error.to_string())??;
        let prompt = review_prompt(collected.target, &collected.diff, &collected.stat);
        let raw = Self::backend_complete_for(
            connection,
            slot,
            REVIEW_SYSTEM.to_string(),
            prompt,
            REVIEW_MAX_TOKENS,
            provider,
            model,
            Some(session_id),
        )
        .await?;
        // Reasoning is not the review: the same rule the recap card follows,
        // for the same reason — a model that thought first painted its
        // thinking verbatim in the chat (03-12).
        let text = blazer_core::strip_thinking_blocks(&raw).trim().to_string();
        if text.is_empty() {
            return Err("the model returned an empty review".to_string());
        }
        Ok(text)
    }

    /// Decide where the review's model comes from (see [`ReviewRoute`]).
    fn review_route(&self, connection: &BlazerClientTomlConnection) -> ReviewRoute {
        if let Some(binding) = Self::task_binding(connection, TaskSlot::Review) {
            let server = Self::resolved_connection_mode_for(connection) == "server";
            return ReviewRoute::Slot {
                server_model: server.then(|| binding.model().to_string()),
            };
        }
        // No slot: the session's own pair, the one the bar shows and the next
        // turn would use.
        let (model, provider) = self.active_turn_model_pair();
        ReviewRoute::Session { provider, model }
    }

    /// Where the answer belongs on disk: the store that holds the panel and the
    /// session's on-disk id. `None` when the panel has no session entry yet.
    fn review_store_target(&self, session_id: &str) -> Option<(std::path::PathBuf, String)> {
        let disk_id = self.sessions.get(session_id)?.session.as_ref()?.id.clone();
        Some((self.session_store_dir_of(session_id), disk_id))
    }

    /// Drains finished reviews into the chat. Returns whether anything changed
    /// (so the loop knows to redraw).
    pub(super) fn poll_review_inbox(&mut self) -> bool {
        let finished = match self.review_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for outcome in finished {
            let sid = outcome.session_id;
            self.review_inflight.remove(&sid);
            match outcome.answer {
                Ok(text) => self.append_review_answer(&sid, text),
                Err(error) => {
                    let message =
                        i18n::t(&self.lang, "review-error", &[("error", &error)]).to_string();
                    self.settle_pending(&sid);
                    self.push_system_message_to(&sid, message);
                }
            }
        }
        true
    }

    /// Put the answer in the session's chat as an ordinary assistant message,
    /// in place of the «reviewing…» notice. The session that asked gets it,
    /// focused or not.
    fn append_review_answer(&mut self, session_id: &str, text: String) {
        self.settle_pending(session_id);
        // A blank answer is not an answer: a model that said nothing must not
        // leave an empty row with the assistant's face on it.
        if text.trim().is_empty() {
            return;
        }
        let follow =
            self.active_session_id.as_deref() == Some(session_id) && self.is_scrolled_to_bottom();
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::Assistant,
                content: text,
                thinking: None,
                tools: vec![],
                attachments: vec![],
                // Nothing marks it: it is an answer like any other, and the
                // model reads it back as one.
                kind: None,
                timestamp: Utc::now(),
            });
        }
        if follow {
            self.scroll_to_bottom();
        }
        // The panel on screen keeps its counts (and the picker's
        // `message_count`) honest. A background one is written when it comes
        // back, like every other notice that arrives for it.
        if self.active_session_id.as_deref() == Some(session_id) {
            self.save_history();
        }
    }

    /// The «reviewing…» row, flagged so the answer can take its place.
    fn push_pending_notice(&mut self, session_id: &str, content: String) {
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
                kind: Some(REVIEW_PENDING_KIND.to_string()),
                timestamp: Utc::now(),
            });
        }
        if follow {
            self.scroll_to_bottom();
        }
    }

    /// Take the «reviewing…» row out of a session: its answer either took its
    /// place or never came, and a row that says it is still working is a lie.
    fn settle_pending(&mut self, session_id: &str) {
        if let Some(session) = self.sessions.get_mut(session_id) {
            session
                .messages
                .retain(|message| message.kind.as_deref() != Some(REVIEW_PENDING_KIND));
        }
    }
}

/// Write the answer into the session's JSONL.
///
/// The agent rebuilds its history from that file (`agent::builder`), so this is
/// what makes a review part of the conversation instead of something only the
/// screen knows: the next turn can be «arregla el segundo hallazgo» and the
/// model still has the review it wrote. Best effort — a failed line costs a
/// repeated review, never the answer that is already on screen.
fn store_review_answer(dir: &std::path::Path, session_id: &str, text: &str) {
    let Ok(mut store) = blazer_core::SessionStore::new_in_dir(dir, session_id) else {
        return;
    };
    let _ = store.append(&blazer_core::SessionEntry::Assistant {
        content: text.to_string(),
        thinking: None,
        ts: blazer_core::now_ts(),
        input_tokens: None,
        output_tokens: None,
        model: None,
        provider: None,
        kind: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_asking() -> (App, String) {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let session_id = app
            .active_session_id
            .clone()
            .expect("the app starts with a session");
        (app, session_id)
    }

    fn deliver(app: &mut App, session_id: &str, answer: Result<&str, &str>) -> bool {
        app.review_inflight.insert(session_id.to_string());
        app.review_inbox.lock().unwrap().push(ReviewOutcome {
            session_id: session_id.to_string(),
            answer: answer.map(str::to_string).map_err(str::to_string),
        });
        app.poll_review_inbox()
    }

    fn messages_of(app: &App, session_id: &str) -> Vec<ChatMessage> {
        app.sessions
            .get(session_id)
            .expect("the session is there")
            .messages
            .clone()
    }

    fn put_pending(app: &mut App, session_id: &str) {
        let text =
            i18n::t(&app.lang, "review-start", &[("model", &"gpt-6.2-sol")]).to_string();
        if let Some(session) = app.sessions.get_mut(session_id) {
            session.messages.push(ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: MessageRole::System,
                content: text,
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: Some(REVIEW_PENDING_KIND.to_string()),
                timestamp: chrono::Utc::now(),
            });
        }
    }

    /// The whole point of the order: the answer is an assistant message the
    /// conversation keeps, not a `System` card the model never sees.
    #[test]
    fn a_finished_review_lands_as_a_normal_assistant_message() {
        let (mut app, session_id) = app_asking();
        assert!(
            deliver(&mut app, &session_id, Ok("a.txt:12 — high: se come el error")),
            "something changed, the loop must redraw"
        );
        let answer = messages_of(&app, &session_id).pop().expect("a message");
        assert!(
            matches!(answer.role, MessageRole::Assistant),
            "a review is a normal answer, not a card: {:?}",
            answer.role
        );
        assert_eq!(answer.kind, None, "nothing marks it as something else");
        assert_eq!(answer.content, "a.txt:12 — high: se come el error");
        assert!(app.review_inflight.is_empty(), "nothing is left in flight");
        assert!(!app.poll_review_inbox(), "an empty inbox changes nothing");
    }

    /// The person may have moved to another panel while the model answered.
    /// The answer belongs to the session that asked for it.
    #[test]
    fn the_answer_lands_in_the_session_that_asked_not_the_one_on_screen() {
        let (mut app, asked) = app_asking();
        app.start_new_session(None);
        let showing = app.active_session_id.clone().expect("a second panel");
        assert_ne!(asked, showing, "the person moved to another session");

        deliver(&mut app, &asked, Ok("el hallazgo"));

        let landed = messages_of(&app, &asked).pop().expect("a message");
        assert!(matches!(landed.role, MessageRole::Assistant));
        assert_eq!(landed.content, "el hallazgo");
        assert!(
            messages_of(&app, &showing)
                .iter()
                .all(|message| message.content != "el hallazgo"),
            "the answer cannot leak into the panel on screen"
        );
    }

    /// A failure says so where the person typed the order, and the «reviewing…»
    /// notice goes away: a row that says it is still working is a lie.
    #[test]
    fn a_review_that_fails_says_so_and_takes_the_notice_with_it() {
        let (mut app, session_id) = app_asking();
        put_pending(&mut app, &session_id);

        deliver(&mut app, &session_id, Err("timeout"));

        let mut messages = messages_of(&app, &session_id);
        assert!(
            messages
                .iter()
                .all(|m| m.kind.as_deref() != Some(REVIEW_PENDING_KIND)),
            "the notice is gone"
        );
        let notice = messages.pop().expect("a notice");
        assert!(matches!(notice.role, MessageRole::System));
        assert!(notice.content.contains("timeout"), "{}", notice.content);
    }

    /// The notice is replaced by the answer, not left behind above it.
    #[test]
    fn the_notice_does_not_survive_the_answer() {
        let (mut app, session_id) = app_asking();
        put_pending(&mut app, &session_id);
        let before = messages_of(&app, &session_id).len();

        deliver(&mut app, &session_id, Ok("sin hallazgos"));

        let messages = messages_of(&app, &session_id);
        assert!(
            messages
                .iter()
                .all(|m| m.kind.as_deref() != Some(REVIEW_PENDING_KIND)),
            "the «reviewing…» row must not stay under the answer"
        );
        assert_eq!(messages.len(), before, "one row in, one row out");
        assert_eq!(messages.last().unwrap().content, "sin hallazgos");
    }

    /// A model that answers nothing must not leave a blank «assistant» row.
    #[test]
    fn a_blank_answer_is_not_painted() {
        let (mut app, session_id) = app_asking();
        let before = messages_of(&app, &session_id).len();
        deliver(&mut app, &session_id, Ok("   \n  "));
        assert_eq!(
            messages_of(&app, &session_id).len(),
            before,
            "a blank answer is no answer"
        );
    }

    /// The agent reads the conversation from the JSONL, so the review has to be
    /// there: otherwise the next turn cannot say a word about what it just
    /// reviewed.
    #[test]
    fn the_answer_is_written_to_the_conversations_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        store_review_answer(dir.path(), "la-sesion", "a.txt:12 — high: se come el error");

        let stored = blazer_core::SessionStore::new_in_dir(dir.path(), "la-sesion")
            .expect("a store")
            .load()
            .expect("the file loads");
        let assistant = stored
            .iter()
            .find_map(|entry| match entry {
                blazer_core::SessionEntry::Assistant { content, kind, .. } => {
                    Some((content.clone(), kind.clone()))
                }
                _ => None,
            })
            .expect("the answer is in the file");
        assert_eq!(assistant.0, "a.txt:12 — high: se come el error");
        assert_eq!(assistant.1, None, "a normal answer, nothing marked");
    }
}
