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
