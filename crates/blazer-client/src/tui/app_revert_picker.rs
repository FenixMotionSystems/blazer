use super::*;
use blazer_core::SnapshotManager;

impl App {
    /// Resolve the workspace root (project root) for the current process,
    /// matching the logic used elsewhere in the TUI.
    fn workspace_root_for_snapshots() -> std::path::PathBuf {
        let cwd = std::env::current_dir().ok();
        cwd.as_deref()
            .and_then(|p| blazer_core::find_project_root(Some(p)).or_else(|| Some(p.to_path_buf())))
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }

    /// Open the `/revert` modal — instantiated locally because the TUI does
    /// not hold a long-lived `SnapshotManager`.
    pub(super) fn open_revert_picker(&mut self) -> Result<(), String> {
        let workspace = Self::workspace_root_for_snapshots();
        let manager = SnapshotManager::new(&workspace).map_err(|e| e.to_string())?;

        let (session_id, message_count) = {
            let s = self
                .active_session()
                .ok_or(i18n::t_simple(&self.lang, "no-active-session").to_string())?;
            (
                s.session
                    .as_ref()
                    .map(|x| x.id.clone())
                    .unwrap_or_else(|| s.id.clone()),
                s.messages.len(),
            )
        };

        let modal = RevertPickerModal::new(&session_id, &manager, message_count)
            .map_err(|e| e.to_string())?;

        if modal.snapshots.is_empty() {
            return Err(i18n::t_simple(&self.lang, "no-snapshots").to_string());
        }

        self.modal = Some(AppModal::RevertPicker(modal));
        self.modal_scroll = 0;
        Ok(())
    }

    /// Move selection inside the revert picker. Returns true if the event
    /// was consumed (modal is currently RevertPicker).
    pub(super) fn move_revert_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::RevertPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if delta < 0 {
            for _ in 0..(-delta) {
                modal.move_up();
            }
        } else {
            for _ in 0..delta {
                modal.move_down();
            }
        }
        true
    }

    /// Handle Enter on the revert picker. Returns true if the event was
    /// consumed. On confirmation (second Enter) this performs the revert
    /// AND truncates the session history.
    pub(super) fn confirm_revert_picker(&mut self) -> bool {
        let Some(AppModal::RevertPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        if modal.confirming.is_none() {
            // First Enter — move into confirmation step.
            let _ = modal.select();
            return true;
        }

        // Already confirming — execute the revert.
        let snapshot_id = modal.confirming.clone().unwrap_or_default();
        let truncate_to = modal
            .snapshots
            .iter()
            .find(|s| s.id == snapshot_id)
            .map(|s| (s.message_index, s.created_at))
            .unwrap_or((0, std::time::SystemTime::now()));

        self.modal = None;
        self.modal_rendered_area = None;
        self.modal_scroll = 0;

        let workspace = Self::workspace_root_for_snapshots();
        let manager = match SnapshotManager::new(&workspace) {
            Ok(m) => m,
            Err(e) => {
                self.push_system_message(
                    i18n::t(
                        &self.lang,
                        "snapshot-open-failed",
                        &[("error", &e.to_string())],
                    )
                    .to_string(),
                );
                return true;
            }
        };

        if let Err(e) = manager.rollback_to(&snapshot_id) {
            self.push_system_message(
                i18n::t(&self.lang, "revert-failed", &[("error", &e.to_string())]).to_string(),
            );
            return true;
        }

        // Truncate session history: keep messages up to `truncate_to.0`.
        let cutoff_index = truncate_to.0;
        if let Some(s) = self.active_session_mut() {
            if cutoff_index < s.messages.len() {
                s.messages.truncate(cutoff_index);
            }
        }

        let age_secs = std::time::SystemTime::now()
            .duration_since(truncate_to.1)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let when = if age_secs < 60 {
            i18n::t(
                &self.lang,
                "duration-seconds-ago",
                &[("seconds", &age_secs.to_string())],
            )
            .to_string()
        } else if age_secs < 3600 {
            i18n::t(
                &self.lang,
                "duration-minutes-ago",
                &[("minutes", &(age_secs / 60).to_string())],
            )
            .to_string()
        } else if age_secs < 86_400 {
            i18n::t(
                &self.lang,
                "duration-hours-ago",
                &[("hours", &(age_secs / 3600).to_string())],
            )
            .to_string()
        } else {
            i18n::t(
                &self.lang,
                "duration-days-ago",
                &[("days", &(age_secs / 86_400).to_string())],
            )
            .to_string()
        };
        self.push_system_message(
            i18n::t(&self.lang, "reverted-to", &[("when", &when)]).to_string(),
        );
        self.save_history();
        true
    }

    /// Handle Esc / cancel inside the revert picker. If in confirmation
    /// step, only that step is dismissed. Returns true if consumed.
    pub(super) fn cancel_revert_picker(&mut self) -> bool {
        let Some(AppModal::RevertPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.confirming.is_some() {
            modal.unconfirm();
        } else {
            self.modal = None;
            self.modal_rendered_area = None;
            self.modal_scroll = 0;
        }
        true
    }
}
