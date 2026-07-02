use blazer_common::session_sync::SyncSessionInfo;
use blazer_core::SessionIndexEntry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncScreen {
    Target,
    Sessions,
    Confirm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncAction {
    Push,
    Pull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncCategory {
    Memory,
    Sessions,
    Both,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionDiffTag {
    Nuevo,
    Editado,
    Eliminado,
    SinCambios,
}

#[derive(Clone)]
pub struct SyncModal {
    pub screen: SyncScreen,
    pub available_slugs: Vec<blazer_common::session_sync::SyncFolder>,
    pub target_index: usize,      // index into available_slugs; usize::MAX = "nuevo"
    pub new_slug_name: String,    // only used when target_index == usize::MAX
    pub category: SyncCategory,
    pub action: Option<SyncAction>, // None until explicitly chosen; Pull disabled (not auto-set) when "nuevo"
    pub diff: Vec<(String, SessionDiffTag)>,
    pub selected_session_ids: std::collections::HashSet<String>,
    pub error: Option<String>,
    /// Highlighted row on the Sessions screen (index into `diff`).
    pub sessions_cursor: usize,
}

impl SyncModal {
    /// Never auto-selects — the caller (a keypress/click handler) always
    /// calls this in response to an EXPLICIT Push/Pull button activation,
    /// never as a side effect of picking "nuevo".
    pub fn set_action(&mut self, action: SyncAction) -> Result<(), &'static str> {
        if action == SyncAction::Pull && self.target_index == usize::MAX {
            return Err("Pull no está disponible: 'nuevo' no tiene nada remoto que traer.");
        }
        self.action = Some(action);
        Ok(())
    }

    /// Move the target-list selection on screen 1. The list is
    /// `["nuevo", ...available_slugs]` visually — "nuevo" is always the
    /// first row (`target_index == usize::MAX`), followed by each known
    /// slug (`target_index == 0..available_slugs.len()`). Wraps at both ends.
    pub fn move_target(&mut self, delta: isize) {
        let n = self.available_slugs.len();
        // Visual position: 0 = "nuevo", 1..=n = available_slugs[0..n].
        let visual = if self.target_index == usize::MAX {
            0isize
        } else {
            self.target_index as isize + 1
        };
        let total = n as isize + 1;
        if total <= 0 {
            return;
        }
        let next_visual = (visual + delta).rem_euclid(total);
        self.target_index = if next_visual == 0 {
            usize::MAX
        } else {
            (next_visual - 1) as usize
        };
    }

    /// Cycle the categoria field (Tab). Wraps Memory -> Sessions -> Both -> Memory.
    pub fn cycle_category(&mut self) {
        self.category = match self.category {
            SyncCategory::Memory => SyncCategory::Sessions,
            SyncCategory::Sessions => SyncCategory::Both,
            SyncCategory::Both => SyncCategory::Memory,
        };
    }

    /// Toggle a session id's inclusion in the push/pull selection (screen 2).
    /// An empty selection means "all" downstream (see `sync_modal_confirm`),
    /// so toggling is purely additive/subtractive — no implicit "select all".
    pub fn toggle_session_selected(&mut self, id: &str) {
        if !self.selected_session_ids.remove(id) {
            self.selected_session_ids.insert(id.to_string());
        }
    }
}

/// Pure: which screen follows the diff fetch (or the "nuevo" skip-the-diff
/// case), given the chosen categoria. Memoria-only never needs the session
/// picker — straight to confirm.
pub fn next_screen_after_diff(category: SyncCategory) -> SyncScreen {
    match category {
        SyncCategory::Memory => SyncScreen::Confirm,
        SyncCategory::Sessions | SyncCategory::Both => SyncScreen::Sessions,
    }
}

impl super::App {
    pub(super) async fn open_sync_modal(&mut self) {
        let url = Self::resolved_server_url();
        let available_slugs = Self::sync_list_slugs(&url).await.unwrap_or_default();
        self.modal = Some(super::modals::AppModal::Sync(SyncModal {
            screen: SyncScreen::Target,
            available_slugs,
            target_index: 0,
            new_slug_name: String::new(),
            category: SyncCategory::Both,
            action: None,
            diff: Vec::new(),
            selected_session_ids: Default::default(),
            error: None,
            sessions_cursor: 0,
        }));
    }

    /// Fires when leaving screen 1. If target is an existing slug: fetches
    /// the diff ("call 2"). If target is "nuevo": nothing to diff against
    /// (everything is trivially new) — skip straight through.
    pub(super) async fn sync_modal_advance_from_target(&mut self) {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return;
        };
        let category = modal.category;
        let is_new = modal.target_index == usize::MAX;

        if !is_new {
            let slug = modal.available_slugs[modal.target_index].slug.clone();
            let action = modal.action;
            let url = Self::resolved_server_url();
            let dir = Self::local_sessions_dir();
            let local = blazer_core::load_session_index_in_dir(&dir).unwrap_or_default();
            let remote_raw = Self::sync_list_request(&url, &slug).await.unwrap_or_default();
            // sync_list_request returns serde_json::Value today (app_server_backend.rs:42) —
            // deserialize into SyncSessionInfo here rather than changing that
            // function's contract, since /sync list (the text form) still
            // consumes the untyped Value shape.
            let remote: Vec<blazer_common::session_sync::SyncSessionInfo> = remote_raw
                .into_iter()
                .filter_map(|v| serde_json::from_value(v).ok())
                .collect();
            if let (Some(action), Some(super::modals::AppModal::Sync(modal))) =
                (action, self.modal.as_mut())
            {
                modal.diff = diff_sessions(&local, &remote, action);
            }
        }

        if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
            modal.screen = next_screen_after_diff(category);
        }
    }

    /// Fires on the confirm screen's final confirmation. Handles memory and/or
    /// sessions depending on `category`, in whichever direction `action` says.
    pub(super) async fn sync_modal_confirm(&mut self) {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
            return;
        };
        let slug = if modal.target_index == usize::MAX {
            modal.new_slug_name.clone()
        } else {
            modal.available_slugs[modal.target_index].slug.clone()
        };
        let category = modal.category;
        let Some(action) = modal.action else { return };
        let selected: Vec<String> = modal.selected_session_ids.iter().cloned().collect();

        let url = Self::resolved_server_url();

        if matches!(category, SyncCategory::Memory | SyncCategory::Both) {
            self.sync_modal_transfer_memory(&url, &slug, action).await;
        }
        if matches!(category, SyncCategory::Sessions | SyncCategory::Both) {
            self.sync_modal_transfer_sessions(&url, &slug, action, &selected)
                .await;
        }

        self.modal = None;
    }

    async fn sync_modal_transfer_memory(&mut self, url: &str, slug: &str, action: SyncAction) {
        let base = Self::server_http_base_url(url);
        let client = Self::server_http_client();
        match action {
            SyncAction::Push => {
                let local_path = Self::local_memory_dir().join(slug).join("MEMORY.md");
                let content = std::fs::read_to_string(&local_path).unwrap_or_default();
                let res = client
                    .put(format!("{base}/api/projects/{slug}/memory"))
                    .json(&serde_json::json!({ "content": content }))
                    .send()
                    .await;
                if res.is_err() {
                    self.push_system_message(format!("Push de memoria a '{slug}' falló."));
                }
            }
            SyncAction::Pull => {
                let res = client
                    .get(format!("{base}/api/projects/{slug}/memory"))
                    .send()
                    .await;
                if let Ok(res) = res {
                    if let Ok(json) = res.json::<serde_json::Value>().await {
                        if let Some(content) = json.get("content").and_then(|v| v.as_str()) {
                            let local_dir = Self::local_memory_dir().join(slug);
                            let _ = std::fs::create_dir_all(&local_dir);
                            let _ = std::fs::write(local_dir.join("MEMORY.md"), content);
                        }
                    }
                }
            }
        }
    }

    async fn sync_modal_transfer_sessions(
        &mut self,
        url: &str,
        slug: &str,
        action: SyncAction,
        selected: &[String],
    ) {
        let dir = Self::local_sessions_dir();
        match action {
            SyncAction::Push => {
                let ids: Vec<String> = if selected.is_empty() {
                    blazer_core::load_session_index_in_dir(&dir)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|e| e.id)
                        .collect()
                } else {
                    selected.to_vec()
                };
                if let Ok(bundle) = crate::tui::session_sync::build_bundle(&dir, &ids) {
                    let _ = Self::sync_push(url, slug, bundle).await;
                }
            }
            SyncAction::Pull => {
                let ids_opt = if selected.is_empty() {
                    None
                } else {
                    Some(selected)
                };
                if let Ok(bytes) = Self::sync_pull(url, slug, ids_opt).await {
                    if let Ok(ids) = crate::tui::session_sync::extract_bundle(&dir, &bytes) {
                        for id in &ids {
                            let _ =
                                blazer_core::update_session_index_in_dir(&dir, id, None, None, None);
                        }
                    }
                }
            }
        }
    }

    /// Move the current screen's selection (Target's target list, or
    /// Sessions' diff cursor). Returns true if consumed (Sync modal open).
    pub(super) fn move_sync_selection(&mut self, delta: isize) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        match modal.screen {
            SyncScreen::Target => modal.move_target(delta),
            SyncScreen::Sessions => {
                if !modal.diff.is_empty() {
                    let n = modal.diff.len() as isize;
                    let next = (modal.sessions_cursor as isize + delta).rem_euclid(n);
                    modal.sessions_cursor = next as usize;
                }
            }
            SyncScreen::Confirm => {}
        }
        true
    }

    /// Tab on the Target screen cycles categoria. Returns true if consumed.
    pub(super) fn sync_cycle_category(&mut self) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen == SyncScreen::Target {
            modal.cycle_category();
        }
        true
    }

    /// Space on the Sessions screen toggles the highlighted row's selection.
    /// Returns true if consumed.
    pub(super) fn sync_toggle_current_session(&mut self) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen == SyncScreen::Sessions {
            if let Some((id, _)) = modal.diff.get(modal.sessions_cursor).cloned() {
                modal.toggle_session_selected(&id);
            }
        }
        true
    }

    /// Explicit Push/Pull activation (key or click). Surfaces rejection
    /// (e.g. Pull on "nuevo") via a system message rather than silently
    /// failing. Returns true if consumed (Sync modal open).
    pub(super) fn sync_set_action(&mut self, action: SyncAction) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if let Err(msg) = modal.set_action(action) {
            self.push_system_message(msg.to_string());
        }
        true
    }

    /// Enter on the Sync modal: advances from Target (fires the diff fetch)
    /// or executes the confirm screen. Returns true if consumed.
    pub(super) async fn sync_modal_advance_or_confirm(&mut self) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
            return false;
        };
        match modal.screen {
            SyncScreen::Target => {
                self.sync_modal_advance_from_target().await;
            }
            SyncScreen::Sessions => {
                if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
                    modal.screen = SyncScreen::Confirm;
                }
            }
            SyncScreen::Confirm => {
                self.sync_modal_confirm().await;
            }
        }
        true
    }
}

/// Diffs a LOCAL session list against a REMOTE one, relative to a single
/// direction (push or pull) — never both at once, so there's no "modified
/// here AND there" state to reconcile. "Editado" means the source side's
/// timestamp is strictly newer than the destination side's.
pub fn diff_sessions(
    local: &[SessionIndexEntry],
    remote: &[SyncSessionInfo],
    action: SyncAction,
) -> Vec<(String, SessionDiffTag)> {
    use std::collections::HashMap;

    let local_by_id: HashMap<&str, &str> = local
        .iter()
        .map(|e| (e.id.as_str(), e.last_updated.as_str()))
        .collect();
    let remote_by_id: HashMap<&str, Option<&str>> = remote
        .iter()
        .map(|s| (s.id.as_str(), s.updated_at.as_deref()))
        .collect();

    let mut all_ids: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    all_ids.extend(local_by_id.keys());
    all_ids.extend(remote_by_id.keys());

    all_ids
        .into_iter()
        .map(|id| {
            let l = local_by_id.get(id).copied();
            let r = remote_by_id.get(id).copied().flatten();
            let tag = match action {
                SyncAction::Push => match (l, r) {
                    (Some(_), None) => SessionDiffTag::Nuevo,
                    (None, Some(_)) => SessionDiffTag::Eliminado,
                    (Some(lt), Some(rt)) if lt > rt => SessionDiffTag::Editado,
                    (Some(_), Some(_)) => SessionDiffTag::SinCambios,
                    (None, None) => unreachable!("id came from one of the two maps"),
                },
                SyncAction::Pull => match (l, r) {
                    (None, Some(_)) => SessionDiffTag::Nuevo,
                    (Some(_), None) => SessionDiffTag::Eliminado,
                    (Some(lt), Some(rt)) if rt > lt => SessionDiffTag::Editado,
                    (Some(_), Some(_)) => SessionDiffTag::SinCambios,
                    (None, None) => unreachable!("id came from one of the two maps"),
                },
            };
            (id.to_string(), tag)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::SessionIndexEntry;
    use blazer_common::session_sync::SyncSessionInfo;

    fn local(id: &str, last_updated: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.into(),
            title: Some(format!("session {id}")),
            preview: None,
            project_dir: None,
            created_at: last_updated.into(),
            last_updated: last_updated.into(),
        }
    }

    fn remote(id: &str, updated_at: &str) -> SyncSessionInfo {
        SyncSessionInfo {
            id: id.into(),
            title: None,
            updated_at: Some(updated_at.into()),
            size_bytes: 100,
        }
    }

    #[test]
    fn push_diff_tags_local_only_as_nuevo_newer_local_as_editado_remote_only_as_eliminado() {
        let locals = vec![
            local("a", "2026-07-02T10:00:00Z"), // only local -> nuevo
            local("b", "2026-07-02T12:00:00Z"), // newer than remote -> editado
            local("c", "2026-07-02T08:00:00Z"), // same as remote -> sin cambios
        ];
        let remotes = vec![
            remote("b", "2026-07-02T09:00:00Z"),
            remote("c", "2026-07-02T08:00:00Z"),
            remote("d", "2026-07-02T07:00:00Z"), // only remote -> eliminado (from push's POV)
        ];

        let mut diff = diff_sessions(&locals, &remotes, SyncAction::Push);
        diff.sort_by(|a, b| a.0.cmp(&b.0));

        assert_eq!(
            diff,
            vec![
                ("a".to_string(), SessionDiffTag::Nuevo),
                ("b".to_string(), SessionDiffTag::Editado),
                ("c".to_string(), SessionDiffTag::SinCambios),
                ("d".to_string(), SessionDiffTag::Eliminado),
            ]
        );
    }

    #[test]
    fn set_action_rejects_pull_when_target_is_new() {
        let mut modal = SyncModal {
            screen: SyncScreen::Target,
            available_slugs: vec![],
            target_index: usize::MAX, // "nuevo"
            new_slug_name: String::new(),
            category: SyncCategory::Both,
            action: None,
            diff: vec![],
            selected_session_ids: Default::default(),
            error: None,
            sessions_cursor: 0,
        };

        let result = modal.set_action(SyncAction::Pull);
        assert!(result.is_err());
        assert_eq!(modal.action, None); // never auto-set, stays None on rejection

        let result = modal.set_action(SyncAction::Push);
        assert!(result.is_ok());
        assert_eq!(modal.action, Some(SyncAction::Push)); // still requires the explicit call
    }

    #[test]
    fn next_screen_after_target_skips_sessions_when_category_is_memory_only() {
        assert_eq!(
            next_screen_after_diff(SyncCategory::Memory),
            SyncScreen::Confirm
        );
        assert_eq!(
            next_screen_after_diff(SyncCategory::Sessions),
            SyncScreen::Sessions
        );
        assert_eq!(
            next_screen_after_diff(SyncCategory::Both),
            SyncScreen::Sessions
        );
    }

    #[test]
    fn pull_diff_is_symmetric_to_push() {
        let locals = vec![local("a", "2026-07-02T10:00:00Z")];
        let remotes = vec![
            remote("a", "2026-07-02T09:00:00Z"), // same age -> sin cambios (local not older)
            remote("b", "2026-07-02T07:00:00Z"), // only remote -> nuevo (from pull's POV)
        ];

        let mut diff = diff_sessions(&locals, &remotes, SyncAction::Pull);
        diff.sort_by(|a, b| a.0.cmp(&b.0));

        assert_eq!(
            diff,
            vec![
                ("a".to_string(), SessionDiffTag::SinCambios),
                ("b".to_string(), SessionDiffTag::Nuevo),
            ]
        );
    }
}
