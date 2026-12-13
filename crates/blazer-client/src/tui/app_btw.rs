//! `/btw`: a question off to the side, in an ephemeral fork.
//!
//! Codex's `/side`, under the name the other harnesses spell: the conversation
//! is copied to a folder of its own — under the system's temp directory, never
//! under `sessions/` — and the copy inherits the whole history, so a question
//! about what just happened has the context to answer it. What makes it a
//! margin and not a `/fork` is what happens on the way back: `Esc` (or `Ctrl+C`)
//! puts the original back on screen and throws the copy away. Nothing of the
//! margin reaches the main conversation, its transcript or the session list.
//!
//! The inherited history is material, not a task. The margin says so in its own
//! system prompt (`btw_policy`), one paragraph per language, so no message of
//! the transcript carries the instruction and the person cannot delete it by
//! accident. Read-only tools work; anything that changes files waits for the
//! person to ask for it in the margin. The permission mode is not inherited
//! either: a margin is a conversation that begins here, so it begins in `auto`
//! like every other one (decision 10.1).
//!
//! With a local model the margin rides in the main conversation's slot: the
//! request names the parent session (see `app_slots::btw_provider`), so
//! llama-server serves it from the KV cache that is already there, and the
//! prefix the main reuses on the way back costs nothing to reread. One slot
//! means one generation at a time: whoever is answering finishes first, and the
//! line under the composer says so while the margin works.

use super::*;

/// The margin's text and the prompt composition live in the core
/// (`blazer_core::btw`): the TUI and the server answer margins, and one text is
/// the only way the two cannot drift.
pub(super) use blazer_core::btw::{btw_policy, prompt_with_btw_policy, BTW_POLICY_EN, BTW_POLICY_ES};

/// The margin's hidden instruction in the conversation's own language.
pub(super) fn btw_policy_for(lang: &unic_langid::LanguageIdentifier) -> &'static str {
    btw_policy(i18n::code(lang))
}

impl App {
    /// The panel key of the margin that is open, if any. One at a time: the
    /// copy shares a transcript with the conversation it came from, and two
    /// copies of one conversation answer from two different states of it.
    pub(super) fn btw_open_key(&self) -> Option<String> {
        self.sessions
            .iter()
            .find(|(_, state)| state.is_btw)
            .map(|(key, _)| key.clone())
    }

    /// Is the screen inside a margin right now?
    pub(super) fn in_the_margin(&self) -> bool {
        self.active_session().is_some_and(|state| state.is_btw)
    }

    /// The panel key of the conversation the margin was taken from.
    pub(super) fn btw_parent_of(&self, key: &str) -> Option<String> {
        self.sessions
            .get(key)
            .filter(|state| state.is_btw)
            .and_then(|state| state.btw_parent.clone())
    }

    /// The folder margins are born in: the system's temp directory, so a copy
    /// is never in `sessions/` and the picker never offers it. A field so a
    /// test can point it at a folder of its own.
    pub(super) fn btw_root(&self) -> PathBuf {
        self.btw_home
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("blazer-btw"))
    }

    /// Is the margin open, on screen, and free to read a key that means "go
    /// back"? A modal in front owns Esc, and a half-written question would be
    /// thrown away with the copy.
    pub(super) fn margin_key_available(&self) -> bool {
        self.modal.is_none()
            && self.active_session().is_some_and(|state| {
                state.is_btw && state.input.trim().is_empty() && state.pending_images.is_empty()
            })
    }

    /// `/btw [pregunta]`. Returns the line to answer with, when there is one to
    /// keep; opening the margin says it with a toast instead, because the
    /// margin's own transcript is the conversation and not a place for notes.
    pub(super) fn btw_command(&mut self, args: &[&str]) -> Option<String> {
        let question = args.join(" ");
        let question = question.trim();
        if let Some(open) = self.btw_open_key() {
            // A second question goes to the margin that is already open, which
            // is also how a person returns to it without leaving the panel
            // they wandered into.
            self.active_session_id = Some(open.clone());
            if question.is_empty() {
                return Some(i18n::t_simple(&self.lang, "btw-already-open").to_string());
            }
            self.queue_question_in_the_margin(question);
            return None;
        }
        match self.open_the_margin() {
            Ok(()) => {
                let body = i18n::t(
                    &self.lang,
                    "btw-opened",
                    &[("title", &self.btw_parent_title())],
                )
                .to_string();
                let name = i18n::t_simple(&self.lang, "btw-name").to_string();
                self.toasts
                    .push(crate::tui::toast::ToastKind::Info, name, body);
                if !question.is_empty() {
                    self.queue_question_in_the_margin(question);
                }
                None
            }
            Err(key) => Some(i18n::t_simple(&self.lang, key).to_string()),
        }
    }

    fn btw_parent_title(&self) -> String {
        self.active_session_id
            .as_deref()
            .and_then(|key| self.btw_parent_of(key))
            .and_then(|parent| self.sessions.get(&parent))
            .and_then(|state| state.session.as_ref())
            .and_then(|entry| entry.title.clone())
            .or_else(|| self.visible_session_title())
            .unwrap_or_default()
    }

    /// The margin's first turn: the question the person typed after `/btw`.
    /// Queued rather than started here because a turn is async and this is the
    /// sync dispatcher; the queue drains on the next pass, on the margin.
    fn queue_question_in_the_margin(&mut self, question: &str) {
        self.command_queue().push(
            QueuedCommand::UserMessage(question.to_string()),
            CommandPriority::High,
        );
    }

    /// Copy the focused conversation into a margin and put it on screen.
    ///
    /// The copy is a byte copy of the transcript — the same one `/fork` makes,
    /// with the starting entry's id rewritten — so the wire turns of the
    /// original come along and the model sees the conversation it just had.
    /// The screen starts empty on purpose: the inherited part is context, not
    /// a transcript to scroll, exactly as Codex draws its side conversation.
    fn open_the_margin(&mut self) -> Result<(), &'static str> {
        let Some(parent_key) = self.active_session_id.clone() else {
            return Err("btw-needs-conversation");
        };
        let Some(parent) = self.sessions.get(&parent_key) else {
            return Err("btw-needs-conversation");
        };
        if parent.is_btw {
            return Err("btw-already-open");
        }
        let parent_disk_id = parent
            .session
            .as_ref()
            .map(|entry| entry.id.clone())
            .unwrap_or_else(|| parent.id.clone());
        let parent_dir = Self::store_dir_of(Some(parent));
        let has_transcript = blazer_core::session_file_path(&parent_dir, &parent_disk_id).exists();
        if parent.messages.is_empty() && !has_transcript {
            return Err("btw-needs-conversation");
        }
        let messages = parent.messages.clone();
        let model = parent.model.clone();
        let provider_id = parent.provider_id.clone();
        let show_thinking = parent.show_thinking;
        let workspace_dir = parent.workspace_dir.clone();
        let project_dir = parent
            .session
            .as_ref()
            .and_then(|entry| entry.project_dir.clone());
        let parent_title = parent
            .session
            .as_ref()
            .and_then(|entry| entry.title.clone())
            .unwrap_or_default();
        let launched_in = parent
            .launched_in_conversation
            .clone()
            .or_else(|| Some(parent_disk_id.clone()));

        let id = uuid::Uuid::new_v4().to_string();
        let root = self.btw_root();
        let dir = root.join(&id);
        std::fs::create_dir_all(&dir).map_err(|_| "btw-open-failed")?;
        if let Err(_error) = app_fork::copy_session_files_within(
            &parent_dir,
            &parent_disk_id,
            &dir,
            &id,
            &messages,
            &parent_title,
            false,
        ) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err("btw-open-failed");
        }

        let now = chrono::Utc::now().to_rfc3339();
        let mut state = session_state::TuiSessionState::new(id.clone());
        state.store_dir = Some(dir);
        state.workspace_dir = workspace_dir;
        // The margin begins here, so it begins in `auto` like every other
        // conversation (decision 10.1): the transcript is inherited, the
        // permission mode is not.
        state.model = model.clone();
        state.provider_id = provider_id.clone();
        state.model_pair_pending = false;
        state.show_thinking = show_thinking;
        state.scroll_offset = usize::MAX;
        state.is_btw = true;
        state.btw_parent = Some(parent_key.clone());
        state.launched_in_conversation = launched_in;
        state.session = Some(SessionIndexEntry {
            id: id.clone(),
            title: Some(
                i18n::t(&self.lang, "btw-title", &[("title", &parent_title)]).to_string(),
            ),
            preview: None,
            project_dir,
            agent_slug: None,
            model,
            provider_id,
            parent_session_id: None,
            origin: None,
            created_at: now.clone(),
            last_updated: now,
        });
        self.sessions.insert(id.clone(), state);
        self.active_session_id = Some(id);
        Ok(())
    }

    /// `Esc` / `Ctrl+C` in the margin: back to the conversation it came from,
    /// with the copy thrown away. Returns whether a margin was left, so the key
    /// handler can tell this apart from the turns and modals it also closes.
    pub(super) fn leave_the_margin(&mut self) -> bool {
        let Some(key) = self.active_session_id.clone() else {
            return false;
        };
        let Some(state) = self.sessions.get(&key) else {
            return false;
        };
        if !state.is_btw {
            return false;
        }
        let parent = state.btw_parent.clone();
        let dir = state.store_dir.clone();
        let running = state.is_agent_running;
        if running {
            // A margin that is still answering is stopped like any turn: the
            // person asked to go back, and the answer is not kept.
            self.abandon_active_turn();
        }
        self.sessions.remove(&key);
        // A margin is a session of its own, and it is over: the language
        // servers only it was using go with it. The conversation it came from
        // keeps the ones it shares.
        blazer_core::lsp::registry::release_session(&key);
        if let Some(dir) = dir {
            // Best effort: a leftover in the temp folder is a stray copy, not
            // a session; the sweeper of the OS empties it eventually.
            let _ = std::fs::remove_dir_all(dir);
        }
        self.active_session_id = parent;
        // The main conversation's metadata may have been waiting while the
        // margin was on screen (its turn ended in the background): it is
        // written now, on the conversation it belongs to.
        self.save_history();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::MessageRole;

    fn message(role: MessageRole, text: &str) -> ChatMessage {
        ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            content: text.to_string(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now().into(),
        }
    }

    /// A conversation on disk, with its panel and its transcript: what a person
    /// has in front of them when they type `/btw`.
    fn app_with_a_conversation(dir: &Path, lang: unic_langid::LanguageIdentifier) -> App {
        let mut store = blazer_core::SessionStore::new_in_dir(dir, "principal").unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "arregla el parser".to_string(),
                ts: "2026-12-06T10:00:00Z".to_string(),
                kind: None,
            })
            .unwrap();
        store
            .append(&blazer_core::SessionEntry::Assistant {
                content: "hecho, y los tests pasan".to_string(),
                thinking: None,
                ts: "2026-12-06T10:00:05Z".to_string(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();

        let mut app = App::default();
        app.lang = lang;
        let key = app.active_session_id.clone().expect("a session");
        if let Some(session) = app.active_session_mut() {
            session.id = "principal".to_string();
            session.store_dir = Some(dir.to_path_buf());
            session.workspace_dir = Some(dir.to_path_buf());
            session.messages = vec![
                message(MessageRole::User, "arregla el parser"),
                message(MessageRole::Assistant, "hecho, y los tests pasan"),
            ];
            session.mode = "edit".to_string();
            session.model = Some("modelo-x".to_string());
            session.provider_id = Some("proveedor-y".to_string());
            session.session = Some(SessionIndexEntry {
                id: "principal".to_string(),
                title: Some("La principal".to_string()),
                preview: None,
                project_dir: None,
                agent_slug: None,
                model: Some("modelo-x".to_string()),
                provider_id: Some("proveedor-y".to_string()),
                parent_session_id: None,
                origin: None,
                created_at: String::new(),
                last_updated: String::new(),
            });
        }
        app.btw_home = Some(dir.join("margenes"));
        let _ = key;
        app
    }

    fn open_margin(app: &mut App) -> String {
        assert_eq!(app.btw_command(&[]), None, "opening shows a toast, not a note");
        app.active_session_id.clone().expect("the margin is on screen")
    }

    /// The instruction is not decoration: it says where the history came from
    /// and that nothing in it is an order for this conversation, in both
    /// languages, because the margin is read in the conversation's language.
    #[test]
    fn the_hidden_instruction_says_the_history_is_only_reference() {
        for (code, policy) in [("es", BTW_POLICY_ES), ("en", BTW_POLICY_EN)] {
            assert!(
                policy.contains("historial heredado") || policy.contains("inherited history"),
                "{code}: the instruction names what came along"
            );
            assert!(
                policy.contains("material de consulta") || policy.contains("reference material"),
                "{code}: and that it is only reference"
            );
            assert!(
                policy.to_lowercase().contains("solo lo que la persona escriba")
                    || policy.to_lowercase().contains("only what the person writes"),
                "{code}: only what is written here is an order"
            );
            assert!(
                policy.contains("No modifiques") || policy.contains("Do not modify"),
                "{code}: the margin does not touch files unless asked here"
            );
            assert!(
                policy.contains("fuera de juego") || policy.contains("off-limits"),
                "{code}: no sub-agents from the margin"
            );
        }
    }

    /// The language of the conversation, not the language of the interface's
    /// first launch: the question is answered from the language id it is given.
    #[test]
    fn the_hidden_instruction_follows_the_language_of_the_conversation() {
        assert_eq!(btw_policy_for(&i18n::lang_es()), BTW_POLICY_ES);
        assert_eq!(btw_policy_for(&i18n::lang_en()), BTW_POLICY_EN);
    }

    /// The instruction travels in the system prompt, never as a message: a
    /// message would be visible, scrollable and deletable with `/clear`.
    #[test]
    fn the_instruction_goes_into_the_system_prompt_only_inside_the_margin() {
        let plain = prompt_with_btw_policy(
            "eres Blazer".to_string(),
            i18n::code(&i18n::lang_es()),
            false,
        );
        assert_eq!(plain, "eres Blazer", "outside the margin nothing changes");

        let margin = prompt_with_btw_policy(
            "eres Blazer".to_string(),
            i18n::code(&i18n::lang_es()),
            true,
        );
        assert!(margin.starts_with("eres Blazer"), "the session's prompt stays");
        assert!(
            margin.ends_with(BTW_POLICY_ES),
            "and the margin's instruction is appended, not woven in"
        );
    }

    /// The whole point: the margin answers with the conversation in hand,
    /// because its transcript is a copy of the one on screen.
    #[test]
    fn the_margin_inherits_the_transcript_of_the_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_conversation(dir.path(), i18n::lang_es());
        let parent_key = app.active_session_id.clone().unwrap();
        let id = open_margin(&mut app);

        let margin = app.active_session().expect("the margin is open");
        assert!(margin.is_btw);
        assert_eq!(margin.btw_parent.as_deref(), Some(parent_key.as_str()));
        assert!(
            margin.messages.is_empty(),
            "the inherited part is context, not a transcript to scroll"
        );
        let store = margin.store_dir.clone().expect("its own folder");
        assert!(
            store.starts_with(dir.path().join("margenes")),
            "inside the temp root: {store:?}"
        );
        assert_ne!(store, dir.path(), "never in the sessions folder");

        let inherited = std::fs::read_to_string(blazer_core::session_file_path(&store, &id))
            .expect("the copy has a transcript");
        assert!(
            inherited.contains("arregla el parser") && inherited.contains("hecho, y los tests pasan"),
            "both turns came along: {inherited}"
        );
        assert!(
            inherited.contains(&format!("\"session_id\":\"{id}\"")),
            "the copy starts with its own id"
        );
        // The transcript comes along; the permission mode does not. A margin is
        // a conversation of its own and every conversation is born in `auto`
        // (decision 10.1), whatever the one it was taken from was set to.
        assert_eq!(
            margin.mode,
            blazer_core::DEFAULT_SESSION_MODE,
            "a margin is a conversation of its own: born in auto"
        );
    }

    /// Going back is the other half of the feature: the copy is discarded and
    /// the conversation is exactly as it was, down to its messages.
    #[test]
    fn going_back_discards_the_margin_and_leaves_the_main_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_conversation(dir.path(), i18n::lang_es());
        let parent_key = app.active_session_id.clone().unwrap();
        let before = app.active_session().unwrap().messages.len();
        let id = open_margin(&mut app);
        let store = app.active_session().unwrap().store_dir.clone().unwrap();

        // The margin's own turns, as the turn runner would leave them.
        if let Some(margin) = app.active_session_mut() {
            margin.messages.push(message(MessageRole::User, "¿por qué fallaba?"));
            margin
                .messages
                .push(message(MessageRole::Assistant, "por un `?` de más"));
        }

        assert!(app.leave_the_margin(), "Esc has something to leave");
        assert_eq!(app.active_session_id.as_deref(), Some(parent_key.as_str()));
        let parent = app.active_session().unwrap();
        assert_eq!(parent.messages.len(), before, "the main keeps its turns");
        assert!(
            parent.messages.iter().all(|m| !m.content.contains("por qué fallaba")),
            "and none of the margin's"
        );
        assert!(!app.sessions.contains_key(&id), "the panel is gone");
        assert!(app.btw_open_key().is_none());
        assert!(!store.exists(), "and the copy with it: {store:?}");
        assert!(!app.leave_the_margin(), "there is nothing else to leave");
    }

    /// Keeping it is `/fork`, and it costs nothing: inside the margin the fork
    /// lands where sessions live, with the margin's own turns — the copy stops
    /// being a copy because the person said so.
    #[test]
    fn a_margin_kept_as_a_fork_lands_in_the_sessions_folder_with_its_turns() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_conversation(dir.path(), i18n::lang_es());
        let id = open_margin(&mut app);
        // A margin's turn as the turn runner leaves it: on screen and in its own
        // transcript, which is the one `/fork` copies.
        let (margin_dir, margin_id) = {
            let margin = app.active_session_mut().expect("the margin");
            margin.messages.push(message(MessageRole::User, "¿por qué fallaba?"));
            margin
                .messages
                .push(message(MessageRole::Assistant, "por un `?` de más"));
            (margin.store_dir.clone().unwrap(), margin.id.clone())
        };
        let mut store = blazer_core::SessionStore::new_in_dir(&margin_dir, &margin_id).unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "¿por qué fallaba?".to_string(),
                ts: "2026-12-06T10:01:00Z".to_string(),
                kind: None,
            })
            .unwrap();

        let answer = app.fork_session_command(&[]);
        assert!(!answer.trim().is_empty(), "it answers: {answer}");
        let fork = app.active_session().expect("the fork is on screen");
        assert!(!fork.is_btw, "a fork is a session, not a margin");
        let fork_id = fork.id.clone();
        let fork_dir = fork.store_dir.clone().expect("its own folder");
        assert!(
            !fork_dir.starts_with(dir.path().join("margenes")),
            "in a sessions folder, never where margins live: {fork_dir:?}"
        );
        assert_eq!(
            fork_dir.file_name().map(|name| name.to_string_lossy().to_string()),
            Some("sessions".to_string()),
            "the fork is a session: {fork_dir:?}"
        );
        let kept = std::fs::read_to_string(blazer_core::session_file_path(&fork_dir, &fork_id))
            .expect("the fork has its transcript");
        assert!(
            kept.contains("arregla el parser"),
            "the inherited conversation came along: {kept}"
        );
        assert!(
            kept.contains("¿por qué fallaba?"),
            "and what was said in the margin: {kept}"
        );
        assert!(
            app.sessions.contains_key(&id),
            "and the margin is still there to be left"
        );
    }

    /// One at a time: the margin is a fork of the conversation in front of the
    /// person, and a second copy of it would answer from another state of it.
    #[test]
    fn only_one_margin_is_open_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_conversation(dir.path(), i18n::lang_es());
        open_margin(&mut app);

        let answer = app.btw_command(&[]).expect("it answers");
        assert_eq!(
            answer,
            i18n::t_simple(&app.lang, "btw-already-open").to_string()
        );
    }

    /// A margin needs a conversation to inherit. Answering with an empty fork
    /// would be a question with no context and a session nobody asked for.
    #[test]
    fn a_margin_needs_a_conversation_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.btw_home = Some(dir.path().join("margenes"));
        let answer = app.btw_command(&[]).expect("it answers");
        assert_eq!(
            answer,
            i18n::t_simple(&app.lang, "btw-needs-conversation").to_string()
        );
        assert_eq!(app.sessions.len(), 1, "and opens nothing");
    }
}
