//! The TUI's session modes, in ONE place: which ones the picker shows, in what
//! order, and what permission mode each becomes for the agent. This mapping
//! used to be written out three times (agent build, builder definition,
//! context metrics) plus the picker list in five more spots, and they had to
//! be kept in step by hand.

use blazer_core::PermissionMode;

/// Picker order, top to bottom.
pub(crate) const PICKER_MODES: &[&str] = &["ask", "edit", "auto", "yolo", "plan", "chat"];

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
