//! Which TUI process runs which session (direct mode).
//!
//! A session's transcript may be appended to by one process only. The owner
//! holds an OS lock on the session directory (`blazer_core::claim_session_owner`).
//! Any other process that opens the session reads it and cannot send to it.
//! Server mode never takes these locks: the server owns its sessions.

use super::*;

use blazer_core::{claim_session_owner, session_dir, session_owner_is_held, SessionOwnerClaim};

/// Why this process could not take ownership of a session.
#[derive(Debug)]
pub(super) enum ClaimRefusal {
    /// Another process has the session open or is running it.
    HeldElsewhere,
    /// The lock file could not be opened or locked.
    Failed(String),
}

impl App {
    /// Whether session ownership is enforced in this process at all.
    fn session_owner_locks_apply(&self) -> bool {
        self.resolved_connection_mode_snapshot() != "server"
    }

    /// Makes this process the owner of the session loaded under `key`.
    ///
    /// The lock is keyed by the id the session is written with: its index
    /// entry's id, or the panel's own id while it has none yet (that is the id
    /// its first turn will write). `create_dir` is for a turn that is about to
    /// write: the directory is made first. Without it a missing directory means
    /// the session has never been written and nobody else can hold it.
    ///
    /// On refusal the session is marked read-only, so every later send is
    /// refused until the session is opened again from the picker.
    pub(super) fn claim_session_owner(
        &mut self,
        key: &str,
        sessions_dir: &Path,
        create_dir: bool,
    ) -> Result<(), ClaimRefusal> {
        if !self.session_owner_locks_apply() {
            return Ok(());
        }
        let Some(state) = self.sessions.get_mut(key) else {
            return Ok(());
        };
        if state.owner_lock.is_some() {
            state.read_only = false;
            state.read_only_owner = None;
            return Ok(());
        }
        // The id the session will be written with. A session with no index
        // entry yet is not held by anyone TODAY, but the first turn is about to
        // write that directory under the panel's own id — so the lock has to be
        // taken here, before anything is written, and not a second time after
        // the composer has been emptied.
        let disk_id = state
            .session
            .as_ref()
            .map(|entry| entry.id.clone())
            .unwrap_or_else(|| state.id.clone());
        let dir = session_dir(sessions_dir, &disk_id);
        if create_dir {
            if let Err(error) = std::fs::create_dir_all(&dir) {
                state.read_only = true;
                return Err(ClaimRefusal::Failed(error.to_string()));
            }
        } else if !dir.is_dir() {
            return Ok(());
        }

        match claim_session_owner(&dir) {
            Ok(SessionOwnerClaim::Owned(lock)) => {
                state.owner_lock = Some(lock);
                state.read_only = false;
                state.read_only_owner = None;
                Ok(())
            }
            Ok(SessionOwnerClaim::HeldElsewhere(owner)) => {
                state.read_only = true;
                state.read_only_owner = owner;
                Err(ClaimRefusal::HeldElsewhere)
            }
            Err(error) => {
                state.read_only = true;
                Err(ClaimRefusal::Failed(error.to_string()))
            }
        }
    }

    /// Whether the focused session is one this process may write to.
    /// True while this session is WAITING for one of the local model's
    /// llama-server slots.
    ///
    /// The turn is not working: it is queued behind conversations whose KV
    /// caches are worth more than the wait (re-reading 100k costs minutes,
    /// waiting costs one). The server says which sessions wait; the footer says
    /// so instead of drawing the typing dots.
    pub(super) fn active_session_is_queued_for_local_model(&self) -> bool {
        let Some(session_id) = self
            .active_disk_session_id()
            .or_else(|| self.active_session().map(|session| session.id.clone()))
        else {
            return false;
        };
        let Some(state) = self.server_backend_state.as_ref() else {
            return false;
        };
        state
            .local_slots
            .iter()
            .any(|slots| slots.waiting_sessions.iter().any(|id| id == &session_id))
    }

    pub(super) fn active_session_is_read_only(&self) -> bool {
        self.active_session().is_some_and(|state| state.read_only)
    }

    /// Gate for anything that would start a turn on the focused session.
    ///
    /// Claims the session for this process when it is not yet owned. A
    /// refusal tells the person why, and the caller must keep their text.
    /// `silent` is for internal turns that have no text of their own to keep.
    pub(super) fn active_session_may_start_turn(&mut self, silent: bool) -> bool {
        let Some(key) = self.active_session_id.clone() else {
            return true;
        };
        // The margin is this process's own copy, born and discarded inside it:
        // there is no second window that could hold it, and its folder is a
        // temp one that must not grow an owner lock.
        if self.in_the_margin() {
            return true;
        }
        if self.active_session_is_read_only() {
            if !silent {
                self.push_read_only_session_notice();
            }
            return false;
        }
        // The session's own folder: one opened from another project is claimed
        // there, where its transcript is, not under the launch folder.
        let sessions_dir = self.session_store_dir();
        match self.claim_session_owner(&key, &sessions_dir, true) {
            Ok(()) => true,
            Err(refusal) => {
                if !silent {
                    self.push_claim_refusal_notice(&refusal);
                }
                false
            }
        }
    }

    pub(super) fn push_read_only_session_notice(&mut self) {
        let message = i18n::t_simple(&self.lang, "session-read-only-send").to_string();
        self.push_system_message(message);
    }

    fn push_claim_refusal_notice(&mut self, refusal: &ClaimRefusal) {
        let message = match refusal {
            ClaimRefusal::HeldElsewhere => {
                i18n::t_simple(&self.lang, "session-read-only-send").to_string()
            }
            ClaimRefusal::Failed(error) => i18n::t(
                &self.lang,
                "session-owner-failed",
                &[("error", error)],
            )
            .to_string(),
        };
        self.push_system_message(message);
    }

    /// Drops the owner lock of every session that is idle and not focused.
    ///
    /// A session that is still running keeps its lock, so a second window
    /// cannot open it while its agent is writing. Called on every switch, so
    /// a session released by leaving it stops blocking other windows at once.
    pub(super) fn release_idle_session_owners(&mut self) {
        let active = self.active_session_id.clone();
        for (key, state) in self.sessions.iter_mut() {
            if Some(key) == active.as_ref() {
                continue;
            }
            if state.owner_lock.is_some() && !state.is_agent_running && state.agent_host_tx.is_none()
            {
                state.owner_lock = None;
            }
        }
    }

    /// Ids (on-disk) of picker rows that another process owns right now.
    ///
    /// Sessions this process holds are left out: the probe would see its own
    /// lock and report them as foreign.
    pub(super) fn sessions_held_elsewhere(
        &self,
        entries: &[SessionIndexEntry],
        sessions_dir: &Path,
    ) -> std::collections::HashSet<String> {
        if !self.session_owner_locks_apply() {
            return Default::default();
        }
        let owned: std::collections::HashSet<&str> = self
            .sessions
            .values()
            .filter(|state| state.owner_lock.is_some())
            .filter_map(|state| state.session.as_ref().map(|entry| entry.id.as_str()))
            .collect();
        entries
            .iter()
            .filter(|entry| !owned.contains(entry.id.as_str()))
            .filter(|entry| {
                session_owner_is_held(&session_dir(sessions_dir, &entry.id)).unwrap_or(false)
            })
            .map(|entry| entry.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod owner_tests {
    use super::*;
    use crate::tui::test_other_window::OtherWindow;
    use blazer_core::session_owner::OWNER_LOCK_FILE;

    #[test]
    fn a_claim_in_another_process_marks_the_session_read_only() {
        let sessions_dir = tempfile::tempdir().unwrap();
        let id = "held-elsewhere";
        let dir = session_dir(sessions_dir.path(), id);
        // Stands in for the other TUI window: a process that owns the directory.
        let _other = OtherWindow::holding(&dir);

        let mut app = App::default();
        let mut state = session_state::TuiSessionState::new(id.to_string());
        state.session = Some(SessionIndexEntry {
            id: id.to_string(),
            title: None,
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
        app.sessions.insert(id.to_string(), state);

        let result = app.claim_session_owner(id, sessions_dir.path(), false);

        assert!(matches!(result, Err(ClaimRefusal::HeldElsewhere)));
        let state = app.sessions.get(id).unwrap();
        assert!(state.read_only);
        assert!(state.owner_lock.is_none());
    }

    /// A transcript on disk for `id`, and its owner lock held by another
    /// process, which stands in for another TUI window.
    fn held_by_other_window(sessions_dir: &Path, id: &str) -> OtherWindow {
        let mut store = blazer_core::SessionStore::new_in_dir(sessions_dir, id).unwrap();
        store.ensure_open().unwrap();
        drop(store);
        OtherWindow::holding(&session_dir(sessions_dir, id))
    }

    fn picker_entry(id: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: Some("Held".into()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-11-09T10:00:00Z".into(),
            last_updated: "2026-11-09T10:05:00Z".into(),
        }
    }

    #[tokio::test]
    async fn a_session_held_by_another_window_opens_read_only_and_refuses_a_send() {
        let sessions_dir = tempfile::tempdir().unwrap();
        let id = "held-by-other-window";
        let _other = held_by_other_window(sessions_dir.path(), id);

        let mut app = App::default();
        app.sessions.clear();
        app.active_session_id = None;
        app.load_session_from_picker_entry_in_dir(&picker_entry(id), sessions_dir.path())
            .unwrap();

        assert!(
            app.active_session().unwrap().read_only,
            "opening a session another window owns must be read-only"
        );

        app.active_session_mut().unwrap().input = "hola".into();
        app.handle_submit().await;

        let session = app.active_session().unwrap();
        assert_eq!(session.input, "hola", "the refused text must stay in the input");
        assert!(!session.is_agent_running, "no agent may start on it");
        assert!(session.owner_lock.is_none());
        let notice = i18n::t_simple(&app.lang, "session-read-only-send").to_string();
        assert!(
            session.messages.last().is_some_and(|m| m.content == notice),
            "the refusal must be explained in the transcript"
        );
        assert!(!matches!(app.status, AppStatus::Generating));
    }

    #[test]
    fn a_session_nobody_else_holds_opens_writable_and_is_claimed() {
        let sessions_dir = tempfile::tempdir().unwrap();
        let id = "free-session";
        let mut store = blazer_core::SessionStore::new_in_dir(sessions_dir.path(), id).unwrap();
        store.ensure_open().unwrap();
        drop(store);

        let mut app = App::default();
        app.sessions.clear();
        app.active_session_id = None;
        app.load_session_from_picker_entry_in_dir(&picker_entry(id), sessions_dir.path())
            .unwrap();

        let session = app.active_session().unwrap();
        assert!(!session.read_only);
        assert!(session.owner_lock.is_some());
    }

    /// The picker marks the session another process holds, and only that one.
    ///
    /// The holder is a process of its own (`OtherWindow`): the lock is
    /// reentrant inside one process, so a claim taken here would be shared
    /// instead of refused — and, worse, a `fork` from a test running alongside
    /// duplicated this process's locked descriptor into the child it started,
    /// so a release-and-reclaim of our own read as `HeldElsewhere` with our own
    /// pid (seen 10-12: about one run in ten). The free session is never
    /// claimed here either: its owner file is the one a window that died left
    /// behind, with no process behind the lock.
    #[test]
    fn the_picker_marks_only_the_sessions_another_process_holds() {
        let sessions_dir = tempfile::tempdir().unwrap();
        let _held = OtherWindow::holding(&session_dir(sessions_dir.path(), "busy-elsewhere"));
        let free = session_dir(sessions_dir.path(), "free");
        std::fs::create_dir_all(&free).unwrap();
        std::fs::write(
            free.join(OWNER_LOCK_FILE),
            "pid=1\nstarted_at=2026-11-09T10:00:00+00:00\n",
        )
        .unwrap();

        let app = App::default();
        let entries = vec![picker_entry("busy-elsewhere"), picker_entry("free")];
        let held = app.sessions_held_elsewhere(&entries, sessions_dir.path());

        assert!(held.contains("busy-elsewhere"));
        assert!(!held.contains("free"));
    }

    /// 13-11: leave a running session for another one and come back
    /// through the picker, and the TUI said "En otra ventana" about its own
    /// session. The panel's map key is not the on-disk id (routine for a
    /// session started in this window), so the picker's id found no slot, a
    /// second copy of the same session was loaded, and that copy met the lock
    /// the first one holds.
    #[test]
    fn coming_back_to_a_session_this_window_runs_finds_it_and_keeps_it_writable() {
        let sessions_dir = tempfile::tempdir().unwrap();
        let disk_id = "disk-id-of-the-running-session";
        let mut store = blazer_core::SessionStore::new_in_dir(sessions_dir.path(), disk_id).unwrap();
        store.ensure_open().unwrap();
        drop(store);

        let mut app = App::default();
        app.sessions.clear();
        let mut running = session_state::TuiSessionState::new("panel-key".to_string());
        running.session = Some(picker_entry(disk_id));
        running.owner_lock = match claim_session_owner(&session_dir(sessions_dir.path(), disk_id))
            .unwrap()
        {
            SessionOwnerClaim::Owned(lock) => Some(lock),
            other => panic!("setup must own the session, got {other:?}"),
        };
        running.is_agent_running = true;
        app.sessions.insert("panel-key".to_string(), running);
        app.sessions.insert(
            "other".to_string(),
            session_state::TuiSessionState::new("other".to_string()),
        );
        app.active_session_id = Some("other".into());

        app.load_session_from_picker_entry_in_dir(&picker_entry(disk_id), sessions_dir.path())
            .unwrap();

        assert_eq!(app.active_session_id.as_deref(), Some("panel-key"));
        assert_eq!(app.sessions.len(), 2, "no second copy of the same session");
        let session = app.active_session().unwrap();
        assert!(!session.read_only, "its own session is not 'in another window'");
        assert!(session.owner_lock.is_some());
        assert!(matches!(app.status, AppStatus::Generating));
    }

    #[test]
    fn a_running_session_keeps_its_lock_and_an_idle_one_gives_it_up() {
        let sessions_dir = tempfile::tempdir().unwrap();
        let mut app = App::default();
        app.sessions.clear();
        for id in ["running", "idle", "focused"] {
            let dir = session_dir(sessions_dir.path(), id);
            std::fs::create_dir_all(&dir).unwrap();
            let mut state = session_state::TuiSessionState::new(id.to_string());
            state.session = Some(picker_entry(id));
            state.owner_lock = match claim_session_owner(&dir).unwrap() {
                SessionOwnerClaim::Owned(lock) => Some(lock),
                other => panic!("setup must own {id}, got {other:?}"),
            };
            app.sessions.insert(id.to_string(), state);
        }
        app.sessions.get_mut("running").unwrap().is_agent_running = true;
        app.active_session_id = Some("focused".into());

        app.release_idle_session_owners();

        assert!(app.sessions["running"].owner_lock.is_some());
        assert!(app.sessions["focused"].owner_lock.is_some());
        assert!(app.sessions["idle"].owner_lock.is_none());
    }

    /// A session with no index entry yet used to count as "nobody can hold it":
    /// the first lock check passed, the composer was emptied, and the second
    /// check — the one that refused — ran after the message was already in the
    /// transcript. It left text that looked sent and never was, and an empty
    /// box. The claim takes the id the session is about to write with, so the
    /// first check is the one that decides, before anything moves.
    #[tokio::test]
    async fn a_session_that_cannot_get_its_directory_keeps_the_typed_text() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let sessions_dir = App::local_sessions_dir();
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let key = "sin-carpeta".to_string();
        let mut app = App::default();
        app.sessions.clear();
        app.sessions
            .insert(key.clone(), session_state::TuiSessionState::new(key.clone()));
        app.active_session_id = Some(key.clone());
        // A plain file where the session's directory has to go: creating the
        // directory fails, so claiming the session does too.
        std::fs::write(session_dir(&sessions_dir, &key), b"not a directory").unwrap();

        app.active_session_mut().unwrap().input = "hola".into();
        app.handle_submit().await;

        let session = app.active_session().unwrap();
        assert_eq!(
            session.input, "hola",
            "a refused message must stay in the composer"
        );
        assert!(
            !session
                .messages
                .iter()
                .any(|m| matches!(m.role, blazer_common::MessageRole::User)),
            "nothing was sent, so nothing may look sent"
        );
        assert!(session.read_only, "the refusal must be reported, not swallowed");
        assert!(!session.is_agent_running);
    }

    /// A message made only of images carries no text, so the check that runs
    /// before the composer is emptied decides nothing is starting and leaves
    /// the claim to the second one — which used to run after the message was
    /// already in the transcript. Refused, that message stayed on screen as if
    /// it had been sent.
    #[tokio::test]
    async fn an_image_only_message_is_not_left_in_the_transcript_when_the_lock_refuses() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let sessions_dir = App::local_sessions_dir();
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let key = "solo-imagen".to_string();
        let mut app = App::default();
        app.sessions.clear();
        app.sessions
            .insert(key.clone(), session_state::TuiSessionState::new(key.clone()));
        app.active_session_id = Some(key.clone());
        std::fs::write(session_dir(&sessions_dir, &key), b"not a directory").unwrap();

        app.active_session_mut().unwrap().pending_images.push(
            blazer_common::llm::ImageAttachment {
                path: "/tmp/blazer-test-image.png".into(),
                mime_type: "image/png".into(),
            },
        );
        app.handle_submit().await;

        let session = app.active_session().unwrap();
        assert!(
            !session
                .messages
                .iter()
                .any(|m| matches!(m.role, blazer_common::MessageRole::User)),
            "a refused message must not be painted as sent: {:?}",
            session.messages.iter().map(|m| &m.content).collect::<Vec<_>>()
        );
        assert!(session.read_only);
        assert!(!session.is_agent_running);
    }
}
