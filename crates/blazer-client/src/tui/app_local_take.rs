//! D2 — `/take` between two windows of this machine.
//!
//! One session, one owner (D1). A second window opens it read-only, and `/take`
//! there asks the owner to let go: a request file in the session folder
//! (`blazer_core::session_take`), the owner stopping its turn as Esc does and
//! dropping the lock, the window that asked picking the lock up and re-reading
//! the transcript from disk.
//!
//! The mechanism is the lock and two files, which is the simplest thing that
//! behaves the same on Linux and on Windows. No socket, no port and no daemon:
//! the folder both windows already share is the channel, and a process that dies
//! mid-way leaves nothing to clean up — the OS frees the lock and the next
//! request overwrites the file.

use super::*;

use blazer_core::{
    claim_session_owner, session_dir, session_take, SessionOwnerClaim,
};

/// How long a window waits for the owner to answer before saying so. The owner
/// polls a file, so this is a few of its loop turns, not a network wait.
const LOCAL_TAKE_ANSWER_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How often a window looks at the folder: often enough to answer in a blink,
/// rare enough to be free.
const LOCAL_TAKE_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// A `/take` this window asked for and has not won yet.
#[derive(Debug, Clone)]
pub(crate) struct PendingLocalTake {
    pub key: String,
    pub asked_at: std::time::Instant,
}

/// The state of the local hand-over. One window can only be in one of the two
/// roles at a time: it asked (waiting to win) or it owns (waiting to answer).
#[derive(Debug, Default)]
pub(crate) struct LocalTake {
    pub pending: Option<PendingLocalTake>,
    last_poll: Option<std::time::Instant>,
}

impl App {
    /// The folder the panel `key` writes to, which is where the lock and the
    /// request live.
    fn local_session_dir(&self, key: &str) -> Option<std::path::PathBuf> {
        let disk_id = self
            .sessions
            .get(key)
            .and_then(|state| state.session.as_ref())
            .map(|entry| entry.id.clone())
            .unwrap_or_else(|| key.to_string());
        Some(session_dir(&self.session_store_dir_of(key), &disk_id))
    }

    /// `/take` in a window that only reads a session of THIS machine: leave the
    /// request and wait for the owner to let go.
    pub(super) fn local_take_command(&mut self) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "local-take-nothing").to_string();
        };
        if !self.sessions.get(&key).is_some_and(|session| session.read_only) {
            return crate::tr!(self, "local-take-already-owner").to_string();
        }
        if let Some(pending) = &self.local_take.pending {
            if pending.key == key {
                return crate::tr!(self, "local-take-waiting").to_string();
            }
        }
        let Some(dir) = self.local_session_dir(&key) else {
            return crate::tr!(self, "local-take-nothing").to_string();
        };
        if let Err(error) = session_take::request_control(&dir) {
            return crate::tr!(self, "local-take-failed", error = error.to_string()).to_string();
        }
        self.local_take.pending = Some(PendingLocalTake {
            key,
            asked_at: std::time::Instant::now(),
        });
        crate::tr!(self, "local-take-waiting").to_string()
    }

    /// Once per frame, cheaply: answer a request if this window owns a session,
    /// and pick the lock up if this window asked for one.
    pub(super) fn tick_local_take(&mut self) -> bool {
        let now = std::time::Instant::now();
        if self
            .local_take
            .last_poll
            .is_some_and(|last| now.duration_since(last) < LOCAL_TAKE_POLL)
        {
            return false;
        }
        self.local_take.last_poll = Some(now);
        let answered = self.answer_local_take_request();
        let settled = self.settle_own_local_take(now);
        answered || settled
    }

    /// The other window asked: stop the turn as Esc stops it, so nothing is
    /// half-written, then let go of the lock and become a spectator.
    fn answer_local_take_request(&mut self) -> bool {
        let owners: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, state)| state.owner_lock.is_some() && !state.read_only)
            .map(|(key, _)| key.clone())
            .collect();
        for key in owners {
            let Some(dir) = self.local_session_dir(&key) else {
                continue;
            };
            if session_take::another_window_asks_for_control(&dir).is_none() {
                continue;
            }
            if self
                .sessions
                .get(&key)
                .is_some_and(|state| state.is_agent_running)
            {
                self.switch_to_session_key(&key);
                self.abandon_active_turn();
            }
            if let Some(state) = self.sessions.get_mut(&key) {
                state.owner_lock = None;
                state.read_only = true;
                state.read_only_owner = None;
            }
            session_take::clear_request(&dir);
            let text = crate::tr!(self, "local-take-given").to_string();
            self.push_system_message(text);
            return true;
        }
        false
    }

    /// This window asked: when the lock is free, take it and re-read the
    /// session from disk. Nothing is copied between windows — the transcript is
    /// the same file, read again once its only writer has stopped.
    fn settle_own_local_take(&mut self, now: std::time::Instant) -> bool {
        let Some(pending) = self.local_take.pending.clone() else {
            return false;
        };
        let Some(dir) = self.local_session_dir(&pending.key) else {
            self.local_take.pending = None;
            return true;
        };
        match claim_session_owner(&dir) {
            Ok(SessionOwnerClaim::Owned(lock)) => {
                if let Some(state) = self.sessions.get_mut(&pending.key) {
                    state.owner_lock = Some(lock);
                    state.read_only = false;
                    state.read_only_owner = None;
                }
                session_take::clear_request(&dir);
                self.local_take.pending = None;
                if self.active_session_id.as_deref() == Some(pending.key.as_str()) {
                    self.refresh_attached_session();
                }
                let text = crate::tr!(self, "local-take-taken").to_string();
                self.push_system_message(text);
                true
            }
            Ok(SessionOwnerClaim::HeldElsewhere(_)) => {
                if now.duration_since(pending.asked_at) >= LOCAL_TAKE_ANSWER_WAIT {
                    // The design says it plainly: the lock is not taken from a
                    // live process, and the person is told what to do.
                    session_take::clear_request(&dir);
                    self.local_take.pending = None;
                    let text = crate::tr!(self, "local-take-no-answer").to_string();
                    self.push_system_message(text);
                    return true;
                }
                false
            }
            Err(error) => {
                session_take::clear_request(&dir);
                self.local_take.pending = None;
                let text = crate::tr!(self, "local-take-failed", error = error.to_string())
                    .to_string();
                self.push_system_message(text);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::{lang_es, t_simple};
    use crate::tui::session_state::TuiSessionState;
    use crate::tui::test_env::HomeGuard;
    use blazer_core::SessionIndexEntry;
    #[cfg(unix)]
    use std::process::{Child, Command, Stdio};
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    /// A process that holds the session's OS lock the way the other window
    /// would. One process, so killing it releases the lock.
    ///
    /// Unix only: it is `sh` driving `flock(1)`. Windows has no `sh` and no
    /// `flock`; its owner lock is a named mutex, and a test for that would
    /// start a second process a different way (lote 130).
    #[cfg(unix)]
    fn holder(session_dir: &std::path::Path) -> Child {
        let path = session_dir.join(blazer_core::session_owner::OWNER_LOCK_FILE);
        Command::new("sh")
            .arg("-c")
            .arg(format!(
                "exec 9>'{}'; flock -x 9; exec sleep 60",
                path.display()
            ))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("flock is available")
    }

    #[cfg(unix)]
    fn wait_until_held(session_dir: &std::path::Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if blazer_core::session_owner::session_owner_is_held(session_dir).unwrap() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the other process never took the lock");
    }

    fn entry(id: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            parent_session_id: None,
            model: None,
            provider_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: String::new(),
        }
    }

    fn panel(app: &mut App, key: &str, base: &std::path::Path, read_only: bool) {
        let mut state = TuiSessionState::new(key.to_string());
        state.store_dir = Some(base.to_path_buf());
        state.session = Some(entry(key));
        state.read_only = read_only;
        app.sessions.insert(key.to_string(), state);
        app.active_session_id = Some(key.to_string());
    }

    /// `/take` in the read-only window: it asks, and when the owner lets go it
    /// takes the lock and reads the session from disk. The other window is a
    /// real process here, because the owner lock is only meaningful between
    /// processes.
    #[cfg(unix)]
    #[test]
    fn taking_a_session_from_the_other_window_waits_and_then_wins_it() {
        let _home = HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();
        let sd = session_dir(&base, "shared");
        std::fs::create_dir_all(&sd).unwrap();

        let mut other = holder(&sd);
        wait_until_held(&sd);

        let mut app = App::default();
        app.lang = lang_es();
        panel(&mut app, "shared", &base, true);

        assert_eq!(
            app.local_take_command(),
            t_simple(&app.lang, "local-take-waiting")
        );
        let asked = std::fs::read_to_string(
            sd.join(blazer_core::session_take::OWNER_REQUEST_FILE),
        )
        .expect("the request is left in the session folder");
        assert!(
            asked.contains(&std::process::id().to_string()),
            "the owner is told which window asks: {asked}"
        );

        assert!(
            !app.tick_local_take(),
            "nothing happens while the owner still holds the lock"
        );
        assert!(app.sessions["shared"].owner_lock.is_none());
        assert!(app.sessions["shared"].read_only);

        other.kill().unwrap();
        other.wait().unwrap();
        std::thread::sleep(Duration::from_millis(300));

        assert!(app.tick_local_take(), "the free lock is taken");
        assert!(!app.sessions["shared"].read_only);
        assert!(app.sessions["shared"].owner_lock.is_some());
        assert!(
            std::fs::read_to_string(sd.join(blazer_core::session_take::OWNER_REQUEST_FILE))
                .is_err(),
            "the request is answered and gone"
        );
    }

    /// The owner half: another window's request stops nothing but the writing,
    /// and this window says so and turns read-only.
    #[test]
    fn the_owner_answers_a_request_by_letting_go() {
        let _home = HomeGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();
        let sd = session_dir(&base, "owned");
        std::fs::create_dir_all(&sd).unwrap();
        let lock = match claim_session_owner(&sd).unwrap() {
            SessionOwnerClaim::Owned(lock) => lock,
            other => panic!("this window must own the session, got {other:?}"),
        };

        let mut app = App::default();
        app.lang = lang_es();
        panel(&mut app, "owned", &base, false);
        app.sessions.get_mut("owned").unwrap().owner_lock = Some(lock);

        // Another window's request, written the way that window writes it.
        let request = serde_json::to_vec(&blazer_core::OwnerRequest {
            pid: 0,
            requested_at: "2026-12-01T16:00:00Z".into(),
        })
        .unwrap();
        std::fs::write(
            sd.join(blazer_core::session_take::OWNER_REQUEST_FILE),
            request,
        )
        .unwrap();

        assert!(app.tick_local_take());
        assert!(app.sessions["owned"].read_only);
        assert!(app.sessions["owned"].owner_lock.is_none());
        assert!(session_take::another_window_asks_for_control(&sd).is_none());
        assert!(blazer_core::session_owner::session_owner_is_held(&sd).unwrap() == false);
    }

    #[test]
    fn taking_when_there_is_nothing_to_take_says_so() {
        let _home = HomeGuard::new();
        let mut app = App::default();
        app.lang = lang_es();
        app.active_session_id = None;
        assert_eq!(
            app.local_take_command(),
            t_simple(&app.lang, "local-take-nothing")
        );

        // A session this window already writes needs no request either.
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();
        std::fs::create_dir_all(session_dir(&base, "mine")).unwrap();
        panel(&mut app, "mine", &base, false);
        assert_eq!(
            app.local_take_command(),
            t_simple(&app.lang, "local-take-already-owner")
        );
    }
}
