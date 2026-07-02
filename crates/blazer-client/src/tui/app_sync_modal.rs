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
        }));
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
        };

        let result = modal.set_action(SyncAction::Pull);
        assert!(result.is_err());
        assert_eq!(modal.action, None); // never auto-set, stays None on rejection

        let result = modal.set_action(SyncAction::Push);
        assert!(result.is_ok());
        assert_eq!(modal.action, Some(SyncAction::Push)); // still requires the explicit call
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
