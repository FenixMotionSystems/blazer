//! The TUI's session modes, in ONE place: which ones the picker shows, in what
//! order, and what permission mode each becomes for the agent. This mapping
//! used to be written out three times (agent build, builder definition,
//! context metrics) plus the picker list in five more spots, and they had to
//! be kept in step by hand.

use blazer_core::PermissionMode;

/// The mode a conversation starts in, on every surface. It lives in the core
/// because the web, the coder and the headless agents start conversations too,
/// and they all have to answer the same thing (decided 11-12-2026).
pub(crate) const DEFAULT_SESSION_MODE: &str = blazer_core::DEFAULT_SESSION_MODE;

/// Picker order, top to bottom.
pub(crate) const PICKER_MODES: &[&str] = &["ask", "edit", "auto", "yolo", "plan", "chat"];

/// The wheel `Shift+Tab` turns, in order (07-12): the modes of a session that
/// is working, `yolo` among them, and back to the first after the last. `chat`
/// is not a step: it is a mode somebody picked, and a session in anything the
/// wheel does not know starts at the first step.
pub(crate) const MODE_WHEEL: &[&str] = &["ask", "edit", "auto", "yolo", "plan"];

/// The next mode in the wheel. A session in `chat` — or in anything the wheel
/// does not know — starts at the first step.
pub(crate) fn next_mode(current: &str) -> &'static str {
    match MODE_WHEEL.iter().position(|mode| *mode == current) {
        Some(index) => MODE_WHEEL[(index + 1) % MODE_WHEEL.len()],
        None => MODE_WHEEL[0],
    }
}

/// The permission mode the agent runs with for a session mode string.
/// Unknown strings fall back to the safe default.
pub(crate) fn permission_mode_for(mode: &str) -> PermissionMode {
    match mode {
        "auto" => PermissionMode::BypassPermissions,
        "yolo" => PermissionMode::Yolo,
        "plan" => PermissionMode::Plan,
        "edit" => PermissionMode::AcceptEdits,
        "ask" => PermissionMode::Ask,
        _ => PermissionMode::Default,
    }
}

/// Writes a mode change into the session's transcript, so reopening the session
/// restores the mode it had. Only a session already on disk is written: an
/// ephemeral or unsaved one must not get a folder created by a mode change.
pub(crate) fn persist_session_mode(sessions_dir: &std::path::Path, session_id: &str, mode: &str) {
    if !blazer_core::session_file_path(sessions_dir, session_id).exists() {
        return;
    }
    if let Ok(mut store) = blazer_core::SessionStore::new_in_dir(sessions_dir, session_id) {
        let _ = store.append_metadata(None, None, Some(mode));
    }
}

/// Canonical id for what the user typed (`/mode question` is chat).
pub(crate) fn canonical_mode(input: &str) -> Option<&'static str> {
    match input {
        "question" => Some("chat"),
        other => PICKER_MODES.iter().copied().find(|m| *m == other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_change_is_written_to_the_session_so_reopening_restores_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut store = blazer_core::SessionStore::new_in_dir(dir.path(), "sess-mode").unwrap();
        store
            .append(&blazer_core::SessionEntry::User {
                content: "hola".into(),
                ts: blazer_core::now_ts(),
                kind: None,
            })
            .unwrap();

        persist_session_mode(dir.path(), "sess-mode", "auto");

        let (session, _) = blazer_core::load_protocol_session(dir.path(), "sess-mode")
            .unwrap()
            .unwrap();
        assert_eq!(session.mode, "auto");
    }

    /// A conversation that has not started yet is `auto` (decided 11-12-2026):
    /// the mode is not inherited from the tab, nor from the conversation the
    /// new one was born from. `chat` used to be the factory mode everywhere.
    #[test]
    fn a_conversation_that_has_not_started_is_auto() {
        let state = crate::tui::session_state::TuiSessionState::new("nueva".into());
        assert_eq!(state.mode, super::DEFAULT_SESSION_MODE);
        assert_eq!(state.mode, "auto");
    }

    #[test]
    fn a_mode_change_does_not_create_a_session_that_is_not_on_disk() {
        let dir = tempfile::TempDir::new().unwrap();
        persist_session_mode(dir.path(), "sess-ephemeral", "auto");
        assert!(!dir.path().join("sess-ephemeral").exists());
    }

    #[test]
    fn yolo_is_a_selectable_mode_with_its_own_permission() {
        assert!(PICKER_MODES.contains(&"yolo"));
        assert_eq!(permission_mode_for("yolo"), PermissionMode::Yolo);
        assert_eq!(canonical_mode("yolo"), Some("yolo"));
    }

    #[test]
    fn every_picker_mode_maps_to_a_distinct_permission() {
        let mut seen = Vec::new();
        for m in PICKER_MODES {
            let p = permission_mode_for(m);
            assert!(!seen.contains(&p), "{m} shares a permission mode");
            seen.push(p);
        }
    }

    /// Shift+Tab's wheel (07-12): one step per press, in this order, and it
    /// closes on itself. `yolo` is a step of its own — it used to be reachable
    /// only from the picker or `/mode yolo`.
    #[test]
    fn the_wheel_runs_from_ask_to_plan_and_closes_on_itself() {
        let mut mode = MODE_WHEEL[0];
        let mut walked = vec![mode];
        for _ in 0..MODE_WHEEL.len() - 1 {
            mode = next_mode(mode);
            walked.push(mode);
        }
        assert_eq!(walked, vec!["ask", "edit", "auto", "yolo", "plan"]);
        assert_eq!(next_mode("plan"), "ask", "the wheel closes on itself");
    }

    #[test]
    fn yolo_is_a_step_of_the_wheel_between_auto_and_plan() {
        assert_eq!(next_mode("auto"), "yolo");
        assert_eq!(next_mode("yolo"), "plan");
    }

    #[test]
    fn a_session_with_no_mode_of_its_own_starts_the_wheel_at_ask() {
        assert_eq!(next_mode("chat"), "ask");
        assert_eq!(next_mode("question"), "ask");
        assert_eq!(next_mode("anything-else"), "ask");
    }

    /// The wheel and the picker offer the same modes: a step the picker does
    /// not know would be a mode nobody can name in `/help`.
    #[test]
    fn every_step_of_the_wheel_is_a_mode_the_picker_offers() {
        for mode in MODE_WHEEL {
            assert!(PICKER_MODES.contains(mode), "{mode} is not in the picker");
        }
        assert!(
            !MODE_WHEEL.contains(&"chat"),
            "chat is where a session starts, not a step of the wheel"
        );
    }

    #[test]
    fn existing_modes_keep_their_meaning() {
        assert_eq!(
            permission_mode_for("auto"),
            PermissionMode::BypassPermissions
        );
        assert_eq!(permission_mode_for("plan"), PermissionMode::Plan);
        assert_eq!(permission_mode_for("edit"), PermissionMode::AcceptEdits);
        assert_eq!(permission_mode_for("ask"), PermissionMode::Ask);
        assert_eq!(permission_mode_for("chat"), PermissionMode::Default);
        assert_eq!(permission_mode_for("question"), PermissionMode::Default);
        assert_eq!(permission_mode_for("nonsense"), PermissionMode::Default);
        assert_eq!(canonical_mode("question"), Some("chat"));
        assert_eq!(canonical_mode("bypass"), None);
    }
}
