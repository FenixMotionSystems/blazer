//! `/fork [nombre]`: the same conversation again, as a session of its own.
//!
//! It is not `/rewind`: the starting point is where the conversation is now, not
//! an earlier message. The original is left exactly as it was — the copy has a
//! new id on disk, its own transcript, and the title, model and settings of the
//! one it came from.

use super::*;
use std::path::Path;

impl App {
    pub(super) fn fork_session_command(&mut self, args: &[&str]) -> String {
        // Inside a margin (`/btw`), `/fork` is how the person keeps it: the copy
        // stops being a copy and becomes a session, so it lands where sessions
        // live — the folder of the conversation it was taken from — and not in
        // the temp folder that disappears when the margin is left.
        let sessions_dir = if self.in_the_margin() {
            Self::sessions_dir_for_workspace(&self.session_workspace_dir())
        } else {
            self.session_store_dir()
        };
        self.fork_session_in(&sessions_dir, args.first().copied())
    }

    /// The fork itself. `sessions_dir` is a parameter so a test can point it at
    /// a temporary directory instead of the person's real one.
    pub(super) fn fork_session_in(
        &mut self,
        sessions_dir: &Path,
        name: Option<&str>,
    ) -> String {
        let Some(source_id) = self.active_disk_session_id() else {
            return i18n::t_simple(&self.lang, "no-active-session").to_string();
        };
        let (messages, model, provider_id, show_thinking, title, preview, project_dir) =
            match self.active_session() {
                Some(session) => (
                    session.messages.clone(),
                    session.model.clone(),
                    session.provider_id.clone(),
                    session.show_thinking,
                    session
                        .session
                        .as_ref()
                        .and_then(|entry| entry.title.clone())
                        .unwrap_or_default(),
                    session.session.as_ref().and_then(|entry| entry.preview.clone()),
                    session
                        .session
                        .as_ref()
                        .and_then(|entry| entry.project_dir.clone()),
                ),
                None => return i18n::t_simple(&self.lang, "no-active-session").to_string(),
            };

        let asked = name.map(str::trim).filter(|value| !value.is_empty());
        let title = asked
            .map(str::to_string)
            .unwrap_or_else(|| {
                if title.trim().is_empty() {
                    i18n::t_simple(&self.lang, "fork-default-title").to_string()
                } else {
                    title.clone()
                }
            });

        let new_id = uuid::Uuid::new_v4().to_string();
        // The transcript being copied is where this conversation really keeps
        // it, which is the target folder for every fork but the margin's: its
        // copy lives in the temp folder and its fork must not.
        let source_dir = self.session_store_dir();
        if let Err(error) = copy_session_files_within(
            &source_dir,
            &source_id,
            sessions_dir,
            &new_id,
            &messages,
            &title,
            asked.is_some(),
        ) {
            return i18n::t(&self.lang, "fork-failed", &[("error", &error)]).to_string();
        }
        if let Err(error) = blazer_core::update_session_index_in_dir(
            sessions_dir,
            &new_id,
            project_dir.as_deref(),
            Some(&title),
            preview.as_deref(),
            None,
        ) {
            return i18n::t(&self.lang, "fork-failed", &[("error", &error.to_string())]).to_string();
        }

        let now = chrono::Utc::now().to_rfc3339();
        let mut state = session_state::TuiSessionState::new(new_id.clone());
        // The copy's turns go where its transcript was written, not where this
        // process was launched.
        state.store_dir = Some(sessions_dir.to_path_buf());
        // The mode is the new conversation's own and starts at the factory one
        // (`TuiSessionState::new`), never the copied session's: `/fork` is a
        // conversation that begins here, so it begins in `auto` like any other
        // (decision 10.1, «siempre auto, no se hereda nada»).
        state.model = model.clone();
        state.provider_id = provider_id.clone();
        state.model_pair_pending = false;
        state.show_thinking = show_thinking;
        state.messages = messages;
        state.scroll_offset = usize::MAX;
        state.session = Some(SessionIndexEntry {
            id: new_id.clone(),
            title: Some(title.clone()),
            preview,
            project_dir,
            agent_slug: None,
            model,
            provider_id,
            parent_session_id: None,
            origin: None,
            created_at: now.clone(),
            last_updated: now,
        });
        self.sessions.insert(new_id.clone(), state);
        self.active_session_id = Some(new_id.clone());
        self.release_idle_session_owners();
        let _ = self.claim_session_owner(&new_id, sessions_dir, false);
        self.status = AppStatus::Ready;
        self.save_history();

        let short: String = new_id.chars().take(8).collect();
        i18n::t(&self.lang, "fork-done", &[("title", &title), ("id", &short)]).to_string()
    }
}

/// Write the new session's transcript: a byte copy of the old one with only the
/// starting entry's id replaced (tool calls and the exact wire turns come along,
/// which is what makes resuming the fork cost no cache), or — for a session
/// that never reached the disk — what the screen holds.
///
/// The source and the target folder are separate parameters because `/btw`
/// copies a transcript into a folder that is not a sessions folder at all: its
/// margin is thrown away when the person goes back and never reaches the index.
fn copy_session_files(
    sessions_dir: &Path,
    source_id: &str,
    new_id: &str,
    messages: &[ChatMessage],
    title: &str,
    lock_title: bool,
) -> Result<(), String> {
    copy_session_files_within(
        sessions_dir,
        source_id,
        sessions_dir,
        new_id,
        messages,
        title,
        lock_title,
    )
}

pub(super) fn copy_session_files_within(
    from_dir: &Path,
    source_id: &str,
    to_dir: &Path,
    new_id: &str,
    messages: &[ChatMessage],
    title: &str,
    lock_title: bool,
) -> Result<(), String> {
    let source = blazer_core::session_file_path(from_dir, source_id);
    let target = blazer_core::session_file_path(to_dir, new_id);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    if source.exists() {
        let text = std::fs::read_to_string(&source).map_err(|error| error.to_string())?;
        let mut out = String::with_capacity(text.len());
        for line in text.lines() {
            let rewritten = match serde_json::from_str::<serde_json::Value>(line) {
                Ok(mut value) if value.get("type").and_then(|t| t.as_str()) == Some("session_start") => {
                    value["session_id"] = serde_json::Value::String(new_id.to_string());
                    serde_json::to_string(&value).map_err(|error| error.to_string())?
                }
                _ => line.to_string(),
            };
            out.push_str(&rewritten);
            out.push('\n');
        }
        std::fs::write(&target, out).map_err(|error| error.to_string())?;
    } else {
        let mut store =
            blazer_core::SessionStore::new_in_dir(to_dir, new_id).map_err(|e| e.to_string())?;
        for message in messages {
            let entry = match message.role {
                blazer_common::MessageRole::User => Some(blazer_core::SessionEntry::User {
                    content: message.content.clone(),
                    ts: message.timestamp.to_rfc3339(),
                    kind: message.kind.clone(),
                }),
                blazer_common::MessageRole::Assistant => {
                    Some(blazer_core::SessionEntry::Assistant {
                        content: message.content.clone(),
                        thinking: message.thinking.clone(),
                        ts: message.timestamp.to_rfc3339(),
                        input_tokens: None,
                        output_tokens: None,
                        model: None,
                        provider: None,
                        kind: message.kind.clone(),
                    })
                }
                blazer_common::MessageRole::System => None,
            };
            if let Some(entry) = entry {
                store.append(&entry).map_err(|e| e.to_string())?;
            }
        }
    }
    if lock_title {
        let mut store =
            blazer_core::SessionStore::new_in_dir(to_dir, new_id).map_err(|e| e.to_string())?;
        store
            .append_locked_title(title)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::MessageRole;
    use chrono::{TimeZone, Utc};

    fn message(role: MessageRole, text: &str) -> ChatMessage {
        ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            content: text.to_string(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: Utc.timestamp_opt(1_700_000_000, 0).unwrap().into(),
        }
    }

    /// The session as the person has it on screen: a title, a model, a mode and
    /// a couple of messages, already written to disk once.
    fn app_with_a_session(sessions_dir: &Path) -> App {
        let mut store = blazer_core::SessionStore::new_in_dir(sessions_dir, "vieja").unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola".to_string(),
                ts: "2026-11-15T10:00:00Z".to_string(),
                kind: None,
            })
            .unwrap();

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        if let Some(session) = app.active_session_mut() {
            session.id = "vieja".to_string();
            session.messages = vec![
                message(MessageRole::User, "hola"),
                message(MessageRole::Assistant, "buenas"),
            ];
            session.mode = "edit".to_string();
            session.model = Some("modelo-x".to_string());
            session.provider_id = Some("proveedor-y".to_string());
            session.show_thinking = false;
            session.session = Some(SessionIndexEntry {
                id: "vieja".to_string(),
                title: Some("La conversación de siempre".to_string()),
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
        app
    }

    /// The state holding a given on-disk id, whatever its panel key is.
    fn session_named<'a>(app: &'a App, id: &str) -> Option<&'a session_state::TuiSessionState> {
        app.sessions
            .values()
            .find(|state| state.session.as_ref().is_some_and(|entry| entry.id == id))
    }

    /// Two sessions, different ids, the same conversation and the same
    /// settings — and the screen is now on the copy.
    #[test]
    fn a_fork_is_a_second_session_with_the_same_conversation_and_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_session(dir.path());

        let answer = app.fork_session_in(dir.path(), None);
        assert!(!answer.trim().is_empty());

        assert_eq!(app.sessions.len(), 2, "both sessions are open");
        let original = session_named(&app, "vieja").expect("the original stays");
        assert_eq!(original.messages.len(), 2);

        let active_id = app.active_session_id.clone().expect("a session is active");
        let copy = app.active_session().unwrap();
        assert_eq!(
            copy.session.as_ref().map(|entry| entry.id.as_str()),
            Some(active_id.as_str()),
            "the copy is the session on screen"
        );
        assert_ne!(active_id, "vieja", "the copy is a new session");
        assert_eq!(copy.messages.len(), 2);
        assert_eq!(copy.messages[0].content, "hola");
        // The conversation, the model and the rest of the settings come along;
        // the permission mode does not. A fork is a conversation of its own and
        // every conversation is born in `auto` (decision 10.1): a copy of a
        // `yolo` session that kept `yolo` would be a second place where tools
        // run unwatched without anybody saying so.
        assert_eq!(copy.mode, blazer_core::DEFAULT_SESSION_MODE);
        assert_eq!(copy.model.as_deref(), Some("modelo-x"));
        assert_eq!(copy.provider_id.as_deref(), Some("proveedor-y"));
        assert!(!copy.show_thinking, "the settings come along");
        assert_eq!(
            copy.session.as_ref().unwrap().title.as_deref(),
            Some("La conversación de siempre")
        );
    }

    /// The copy is a real session on disk, with its own id inside the file.
    #[test]
    fn the_fork_gets_a_new_id_on_disk_and_the_name_you_give_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_session(dir.path());

        app.fork_session_in(dir.path(), Some("prueba de bifurcación"));
        let new_id = app.active_session_id.clone().unwrap();
        assert_ne!(new_id, "vieja");

        let path = blazer_core::session_file_path(dir.path(), &new_id);
        assert!(path.exists(), "the fork has a transcript of its own");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(&format!("\"session_id\":\"{new_id}\"")),
            "the starting entry names the new id: {text}"
        );
        assert!(
            !text.contains("\"session_id\":\"vieja\""),
            "the old id must not survive in the copy: {text}"
        );
        assert!(text.contains("hola"), "the conversation came along");
        assert!(
            text.contains("prueba de bifurcación"),
            "the name you gave it is in the transcript: {text}"
        );
        assert_eq!(
            app.active_session().unwrap().session.as_ref().unwrap().title.as_deref(),
            Some("prueba de bifurcación")
        );
    }

    /// The original is not touched — not on disk, not on screen.
    #[test]
    fn the_original_session_is_left_exactly_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_with_a_session(dir.path());
        let before = std::fs::read_to_string(blazer_core::session_file_path(dir.path(), "vieja"))
            .unwrap();

        app.fork_session_in(dir.path(), Some("otra"));

        let after = std::fs::read_to_string(blazer_core::session_file_path(dir.path(), "vieja"))
            .unwrap();
        assert_eq!(before, after, "the original file is byte for byte the same");
        let original = session_named(&app, "vieja").expect("the original stays");
        assert_eq!(original.messages.len(), 2);
        assert_eq!(
            original.session.as_ref().unwrap().title.as_deref(),
            Some("La conversación de siempre")
        );
    }

    /// A session that never reached the disk still forks: the conversation the
    /// screen holds is written as the copy's transcript.
    #[test]
    fn a_session_with_no_file_yet_forks_from_what_is_on_screen() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        if let Some(session) = app.active_session_mut() {
            session.id = "sin-disco".to_string();
            session.messages = vec![
                message(MessageRole::User, "primera"),
                message(MessageRole::Assistant, "segunda"),
            ];
        }

        app.fork_session_in(dir.path(), None);
        let new_id = app.active_session_id.clone().unwrap();
        let text =
            std::fs::read_to_string(blazer_core::session_file_path(dir.path(), &new_id)).unwrap();
        assert!(text.contains("primera") && text.contains("segunda"), "{text}");
        assert!(text.contains(&format!("\"session_id\":\"{new_id}\"")), "{text}");
    }
}
