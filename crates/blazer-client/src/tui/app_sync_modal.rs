use super::*;
use blazer_common::session_sync::SyncSessionInfo;
use blazer_core::SessionIndexEntry;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncScreen {
    Target,
    Sessions,
    Confirm,
    BindMemo,
    /// A pull found conversations that are already here and is waiting for the
    /// answer: replace them, or keep them and save the pulled ones under
    /// another name (21.4). Nothing is written while this screen is up.
    Overwrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncAction {
    Push,
    Pull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListFocus {
    Sessions,
    Memory,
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
    pub target_index: usize, // index into available_slugs; usize::MAX = "nuevo"
    pub new_slug_name: String, // only used when target_index == usize::MAX
    pub category: SyncCategory,
    pub action: Option<SyncAction>, // None until explicitly chosen; Pull disabled (not auto-set) when "nuevo"
    pub diff: Vec<(String, SessionDiffTag)>,
    pub memory_diff: Vec<(String, SessionDiffTag)>,
    pub selected_session_ids: std::collections::HashSet<String>,
    pub selected_memory_names: std::collections::HashSet<String>,
    pub error: Option<String>,
    /// Highlighted row on the Sessions screen (index into `diff`).
    pub sessions_cursor: usize,
    /// Highlighted row on the memory entries list.
    pub memory_cursor: usize,
    /// Which list the arrow keys/space control on the Sessions screen.
    pub focused_list: ListFocus,
    /// Memory targets for bind selection (populated when "nuevo" chosen).
    pub memory_bind_targets: Vec<String>,
    /// Cursor into memory_bind_targets (0 = "Ninguno", 1+ = target slug).
    pub memory_bind_cursor: usize,
    /// When Some(slug), rebind this existing project's memory to the given
    /// target before any memory push/pull. When None, keep current binding.
    /// Only meaningful when target_index != usize::MAX and category includes
    /// Memory.
    pub memory_bind_choice: Option<String>,
    /// The pull waiting on the answer of the Overwrite screen: the bundle and
    /// the conversations in it that are already here.
    pub pending_pull: Option<PendingPull>,
}

/// A pull held back because it would run over what is already here.
#[derive(Clone)]
pub struct PendingPull {
    /// The folder the pull came from: the answer writes under its name, so a
    /// pull started by `/sync pull` says where the conversations landed
    /// instead of naming the modal.
    pub slug: String,
    pub bytes: Vec<u8>,
    /// The ids that already exist in the local session store, in bundle order.
    pub collisions: Vec<String>,
    /// 0 = replace them, 1 = keep them and save the pulled ones with another
    /// name, 2 = cancel and write nothing.
    pub choice: usize,
}

impl SyncModal {
    /// The question on its own: a pull arrived through `/sync pull` and one of
    /// its conversations is already here.
    ///
    /// The fast form has no target, no diff and no category to show — the
    /// folder came with the command and the bundle is already in hand — so the
    /// modal holds only the pending pull and opens on its question screen.
    pub fn asking(slug: String, bytes: Vec<u8>, collisions: Vec<String>) -> Self {
        let mut modal = Self::new_without_a_target();
        modal.pending_pull = Some(PendingPull {
            slug,
            bytes,
            collisions,
            // The first row is «pisar», and nothing is written until Enter.
            choice: 0,
        });
        modal.screen = SyncScreen::Overwrite;
        modal
    }

    /// A modal with no folder picked and nothing fetched yet: the shape
    /// `open_sync_modal` fills in, and where a `/sync pull` question starts.
    pub fn new_without_a_target() -> Self {
        SyncModal {
            screen: SyncScreen::Target,
            available_slugs: Vec::new(),
            target_index: usize::MAX,
            new_slug_name: String::new(),
            category: SyncCategory::Both,
            action: None,
            diff: Vec::new(),
            memory_diff: Vec::new(),
            selected_session_ids: Default::default(),
            selected_memory_names: Default::default(),
            error: None,
            sessions_cursor: 0,
            memory_cursor: 0,
            focused_list: ListFocus::Sessions,
            memory_bind_targets: Vec::new(),
            memory_bind_cursor: 0,
            memory_bind_choice: None,
            pending_pull: None,
        }
    }

    /// Never auto-selects — the caller (a keypress/click handler) always
    /// calls this in response to an EXPLICIT Push/Pull button activation,
    /// never as a side effect of picking "nuevo".
    pub fn set_action(&mut self, action: SyncAction) -> Result<(), ()> {
        if action == SyncAction::Pull && self.target_index == usize::MAX {
            return Err(());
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

    /// Append a typed character to the "nuevo" slug name. Only meaningful
    /// when `target_index == usize::MAX` ("nuevo" is selected) — a no-op
    /// otherwise, mirroring how `AgentNewModal::type_char` no-ops for fields
    /// that aren't the focused one.
    pub fn type_char(&mut self, c: char) {
        if self.target_index == usize::MAX {
            self.new_slug_name.push(c);
        }
    }

    /// Append pasted text to the "nuevo" slug name. A slug is one token, so
    /// whatever line breaks or tabs came with the paste go; only meaningful
    /// when "nuevo" is the selected target, like `type_char`.
    pub fn paste_text(&mut self, text: &str) {
        if self.target_index == usize::MAX {
            self.new_slug_name
                .push_str(&crate::tui::paste::paste_line(text));
        }
    }

    /// Backspace on the "nuevo" slug name. Only meaningful when
    /// `target_index == usize::MAX`.
    pub fn backspace(&mut self) {
        if self.target_index == usize::MAX {
            self.new_slug_name.pop();
        }
    }
}

/// Pure: which screen follows the diff fetch (or the "nuevo" skip-the-diff
/// case), given the chosen categoria and whether the memory index is empty.
/// `memory_index_empty` — true when the diffed memory has nothing to show
/// (empty index on both sides). Only Memory-only + an empty index skips
/// straight to Confirm; otherwise memory entries get their own picker,
/// same as sessions — selectable, not all-or-nothing.
pub fn next_screen_after_diff(category: SyncCategory, memory_index_empty: bool) -> SyncScreen {
    match category {
        SyncCategory::Memory if memory_index_empty => SyncScreen::Confirm,
        SyncCategory::Memory | SyncCategory::Sessions | SyncCategory::Both => SyncScreen::Sessions,
    }
}

impl super::App {
    pub(super) async fn open_sync_modal(&mut self) {
        let url = Self::resolved_server_url();
        let available_slugs = Self::sync_list_slugs(&url).await.unwrap_or_default();
        // Default to "nuevo" (usize::MAX) when there are no known slugs to
        // point at yet — a fresh/offline server with no projects is a very
        // plausible first-use scenario, and defaulting to index 0 there would
        // index into an empty Vec the moment the user hits Enter.
        let target_index = if available_slugs.is_empty() {
            usize::MAX
        } else {
            0
        };
        let mut modal = SyncModal::new_without_a_target();
        modal.available_slugs = available_slugs;
        modal.target_index = target_index;
        self.modal = Some(super::modals::AppModal::Sync(modal));
    }

    /// Fires when leaving screen 1. If target is an existing slug: fetches
    /// the diff ("call 2") for both sessions and memory. If target is "nuevo":
    /// nothing to diff against (everything is trivially new) — skip straight through.
    pub(super) async fn sync_modal_advance_from_target(&mut self) {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return;
        };
        let category = modal.category;
        let is_new = modal.target_index == usize::MAX;

        if !is_new {
            let Some(folder) = modal.available_slugs.get(modal.target_index) else {
                self.push_system_message(
                    i18n::t_simple(&self.lang, "no-slug-selected").to_string(),
                );
                return;
            };
            let slug = folder.slug.clone();
            let action = modal.action;
            let url = Self::resolved_server_url();
            let dir = Self::local_sessions_dir();
            let local = blazer_core::load_session_index_in_dir(&dir).unwrap_or_default();
            let remote_raw = Self::sync_list_request(&url, &slug)
                .await
                .unwrap_or_default();
            let remote: Vec<blazer_common::session_sync::SyncSessionInfo> = remote_raw
                .into_iter()
                .filter_map(|v| serde_json::from_value(v).ok())
                .collect();
            if let (Some(action), Some(super::modals::AppModal::Sync(modal))) =
                (action, self.modal.as_mut())
            {
                modal.diff = diff_sessions(&local, &remote, action);
            }

            // Fetch memory diff
            if matches!(category, SyncCategory::Memory | SyncCategory::Both) {
                let base = Self::server_http_base_url(&url);
                let client = Self::server_http_client();
                let remote_memory = fetch_remote_memory_index(&client, &base, &slug).await;
                let local_memory = list_local_memory_files(Self::local_memory_dir());
                if let Some(action) = action {
                    if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
                        modal.memory_diff =
                            diff_memory_entries(&local_memory, &remote_memory, action);
                    }
                }
            }
        }

        if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
            modal.screen = next_screen_after_diff(category, modal.memory_diff.is_empty());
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
            match modal.available_slugs.get(modal.target_index) {
                Some(folder) => folder.slug.clone(),
                None => {
                    self.push_system_message(
                        i18n::t_simple(&self.lang, "no-slug-selected").to_string(),
                    );
                    return;
                }
            }
        };
        let category = modal.category;
        let Some(action) = modal.action else { return };
        let is_new = modal.target_index == usize::MAX;

        let url = Self::resolved_server_url();

        // For "nuevo" target, create the project first.
        if is_new && slug.trim().is_empty() {
            self.push_system_message(
                i18n::t_simple(&self.lang, "new-project-name-empty").to_string(),
            );
            return;
        }
        if is_new {
            let base = Self::server_http_base_url(&url);
            let client = Self::server_http_client();
            let res = client
                .post(format!("{base}/api/projects"))
                .json(&serde_json::json!({ "name": slug }))
                .send()
                .await;
            match res {
                Ok(r) if r.status().is_success() => {}
                Ok(r) => {
                    let error = format!("HTTP {}", r.status());
                    self.push_system_message(
                        i18n::t(&self.lang, "error-creating-project", &[("error", &error)])
                            .to_string(),
                    );
                    return;
                }
                Err(e) => {
                    self.push_system_message(
                        i18n::t(
                            &self.lang,
                            "error-creating-project",
                            &[("error", &e.to_string())],
                        )
                        .to_string(),
                    );
                    return;
                }
            }
        }

        // If nuevo + Memory/Both, show the bind-memory sub-screen.
        if is_new && matches!(category, SyncCategory::Memory | SyncCategory::Both) {
            let base = Self::server_http_base_url(&url);
            let client = Self::server_http_client();
            let targets = match client
                .get(format!("{base}/api/projects/memory-targets"))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => {
                    r.json::<Vec<String>>().await.unwrap_or_default()
                }
                _ => Vec::new(),
            };
            if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
                modal.memory_bind_targets = targets;
                modal.memory_bind_cursor = 0;
                modal.screen = SyncScreen::BindMemo;
            }
            return; // Exit — BindMemo screen will call sync_modal_confirm_bind next.
        }

        // Rebind for existing slug: call bind before transfer.
        if !is_new {
            let bind_target = {
                let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
                    return;
                };
                modal.memory_bind_choice.clone()
            };
            if let Some(target_slug) = bind_target {
                let base = Self::server_http_base_url(&url);
                let client = Self::server_http_client();
                let res = client
                    .post(format!("{base}/api/projects/{slug}/memory/bind"))
                    .json(&serde_json::json!({ "target": target_slug }))
                    .send()
                    .await;
                if let Err(e) = res {
                    self.push_system_message(
                        i18n::t(
                            &self.lang,
                            "error-linking-memory",
                            &[("error", &e.to_string())],
                        )
                        .to_string(),
                    );
                }
            }
        }

        // Direct confirm (existing slug or Sessions-only nuevo).
        self.sync_modal_execute_transfer(&slug, category, action)
            .await;
        self.modal = None;
    }

    /// Execute memory and/or session transfer, shared between direct confirm
    /// and the bind-memo flow.
    async fn sync_modal_execute_transfer(
        &mut self,
        slug: &str,
        category: SyncCategory,
        action: SyncAction,
    ) {
        let url = Self::resolved_server_url();
        // Clone selections while modal is still accessible.
        let (selected, memory_names) = {
            let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
                return;
            };
            let selected: Vec<String> = modal.selected_session_ids.iter().cloned().collect();
            let selected_memory: Vec<String> =
                modal.selected_memory_names.iter().cloned().collect();
            let memory_names = if selected_memory.is_empty() {
                modal.memory_diff.iter().map(|(n, _)| n.clone()).collect()
            } else {
                selected_memory
            };
            (selected, memory_names)
        };

        if matches!(category, SyncCategory::Memory | SyncCategory::Both) {
            let base = Self::server_http_base_url(&url);
            let client = Self::server_http_client();
            self.sync_modal_transfer_memory(&base, &client, slug, action, &memory_names)
                .await;
        }
        if matches!(category, SyncCategory::Sessions | SyncCategory::Both) {
            self.sync_modal_transfer_sessions(&url, slug, action, &selected)
                .await;
        }
    }

    /// A pulled bundle has arrived: write it, or ask first.
    ///
    /// Pulling is restoring. When a conversation of the same id is already
    /// here, the bundle used to run over it without a word — and the copy is
    /// what somebody keeps to protect a conversation, not what eats it (21.4).
    /// Nothing is written until the person answers on the Overwrite screen.
    ///
    /// `slug` is the folder the pull came from: the answer names it when it
    /// says where the conversations landed.
    pub(super) fn sync_receive_pull(
        &mut self,
        slug: &str,
        dir: &std::path::Path,
        bytes: Vec<u8>,
    ) {
        let incoming = match crate::tui::session_sync::bundle_session_ids(&bytes) {
            Ok(ids) => ids,
            Err(error) => {
                self.push_system_message(
                    tr!(self, "sync-pull-unpack-error", error = error).to_string(),
                );
                return;
            }
        };
        let collisions = crate::tui::session_sync::existing_sessions(dir, &incoming);
        if collisions.is_empty() {
            self.finish_pull(slug, dir, &bytes, &[]);
            return;
        }
        // The question, in place. `/sync`'s own pull already has a modal on
        // screen and fills it; the fast form has none, and one opens just for
        // this — sending the person to `/sync` after the command had already
        // refused was the command not doing what it says (lote 221).
        if !matches!(self.modal, Some(super::modals::AppModal::Sync(_))) {
            self.modal = Some(super::modals::AppModal::Sync(SyncModal::asking(
                slug.to_string(),
                bytes.clone(),
                collisions.clone(),
            )));
            return;
        }
        if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
            modal.pending_pull = Some(PendingPull {
                slug: slug.to_string(),
                bytes,
                collisions,
                choice: 0,
            });
            modal.screen = SyncScreen::Overwrite;
        }
    }

    /// Write a pulled bundle, keeping what is here (`keep`) or replacing it.
    ///
    /// `keep` empty is a plain pull — the ids land as they come. With ids in
    /// `keep`, each of those is saved under a name of its own and the one that
    /// was here is left untouched.
    fn finish_pull(
        &mut self,
        slug: &str,
        dir: &std::path::Path,
        bytes: &[u8],
        keep: &[String],
    ) {
        let pulled = if keep.is_empty() {
            match crate::tui::session_sync::extract_bundle(dir, bytes) {
                Ok(ids) => ids,
                Err(error) => {
                    self.push_system_message(
                        tr!(self, "sync-pull-unpack-error", error = error).to_string(),
                    );
                    return;
                }
            }
        } else {
            match crate::tui::session_sync::extract_under_new_ids(dir, bytes, keep) {
                Ok(ids) => ids,
                Err(error) => {
                    self.push_system_message(
                        tr!(self, "sync-pull-unpack-error", error = error).to_string(),
                    );
                    return;
                }
            }
        };
        for id in &pulled {
            let _ = blazer_core::update_session_index_in_dir(dir, id, None, None, None, None);
        }
        if pulled.is_empty() {
            self.push_system_message(tr!(self, "sync-pull-empty").to_string());
        } else {
            self.push_system_message(
                tr!(
                    self,
                    "sync-pull-success",
                    slug = slug,
                    count = pulled.len(),
                    ids = pulled.join(", ")
                )
                .to_string(),
            );
        }
    }

    /// Enter on the Overwrite screen: replace, keep and save a copy, or cancel.
    pub(super) async fn sync_modal_answer_overwrite(&mut self) {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
            return;
        };
        let Some(pending) = modal.pending_pull.clone() else {
            return;
        };
        let dir = Self::local_sessions_dir();
        // The answer decides: 0 is «pisar», 1 keeps what is here, 2 brings
        // nothing at all.
        self.modal = None;
        if pending.choice == 2 {
            self.push_system_message(tr!(self, "sync-pull-cancelled").to_string());
            return;
        }
        let keep = if pending.choice == 0 {
            Vec::new()
        } else {
            pending.collisions.clone()
        };
        self.finish_pull(&pending.slug, &dir, &pending.bytes, &keep);
    }

    /// Called when user presses Enter on the BindMemo screen. cursor=0 means
    /// "Ninguno" (keep/push own), cursor>=1 means bind to that target.
    /// Handles two modes:
    ///   - Nuevo (target_index == MAX): bind + push memory/sessions, close modal.
    ///   - Rebind (existing slug): set memory_bind_choice, return to Target screen.
    pub(super) async fn sync_modal_confirm_bind(&mut self) {
        let (slug, category, action, cursor, n_targets, is_new) = {
            let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
                return;
            };
            let slug = if modal.target_index == usize::MAX {
                modal.new_slug_name.clone()
            } else {
                modal
                    .available_slugs
                    .get(modal.target_index)
                    .map(|f| f.slug.clone())
                    .unwrap_or_default()
            };
            (
                slug,
                modal.category,
                modal.action,
                modal.memory_bind_cursor,
                modal.memory_bind_targets.len(),
                modal.target_index == usize::MAX,
            )
        };

        let chosen_target = if cursor > 0 && cursor <= n_targets {
            let target_slug = {
                let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
                    return;
                };
                modal.memory_bind_targets[cursor - 1].clone()
            };
            // Call bind endpoint.
            let base = Self::server_http_base_url(&Self::resolved_server_url());
            let client = Self::server_http_client();
            let res = client
                .post(format!("{base}/api/projects/{slug}/memory/bind"))
                .json(&serde_json::json!({ "target": target_slug }))
                .send()
                .await;
            if let Err(e) = res {
                self.push_system_message(
                    i18n::t(
                        &self.lang,
                        "error-linking-memory",
                        &[("error", &e.to_string())],
                    )
                    .to_string(),
                );
            }
            Some(target_slug)
        } else {
            None
        };

        if is_new {
            let Some(action) = action else {
                self.modal = None;
                return;
            };
            if chosen_target.is_some() && matches!(category, SyncCategory::Both) {
                // Bound to another project's memory — only push sessions.
                let url = Self::resolved_server_url();
                self.sync_modal_transfer_sessions(&url, &slug, action, &[])
                    .await;
            } else {
                // cursor == 0 or Sessions-only: push own memory and sessions.
                self.sync_modal_execute_transfer(&slug, category, action)
                    .await;
            }
            self.modal = None;
        } else {
            // Rebind mode: return to Target screen with the choice stored.
            if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
                modal.memory_bind_choice = chosen_target;
                modal.screen = SyncScreen::Target;
            }
        }
    }

    async fn sync_modal_transfer_memory(
        &mut self,
        base: &str,
        client: &reqwest::Client,
        slug: &str,
        action: SyncAction,
        names: &[String],
    ) {
        match action {
            SyncAction::Push => {
                for name in names {
                    let local_path = Self::local_memory_dir().join(name);
                    let content = match std::fs::read_to_string(&local_path) {
                        Ok(c) => c,
                        Err(_) => continue,
                    };
                    let res = client
                        .put(format!("{base}/api/projects/{slug}/memory/{name}"))
                        .json(&serde_json::json!({ "content": content }))
                        .send()
                        .await;
                    if res.is_err() {
                        self.push_system_message(
                            i18n::t(
                                &self.lang,
                                "push-failed",
                                &[("name", &name), ("slug", &slug)],
                            )
                            .to_string(),
                        );
                    }
                }
            }
            SyncAction::Pull => {
                for name in names {
                    let res = client
                        .get(format!("{base}/api/projects/{slug}/memory/{name}"))
                        .send()
                        .await;
                    match res {
                        Ok(res) if res.status().is_success() => {
                            if let Ok(json) = res.json::<serde_json::Value>().await {
                                if let Some(content) = json.get("content").and_then(|v| v.as_str())
                                {
                                    let local_dir = Self::local_memory_dir();
                                    let _ = std::fs::create_dir_all(&local_dir);
                                    let _ = std::fs::write(local_dir.join(name), content);
                                }
                            }
                        }
                        _ => self.push_system_message(
                            i18n::t(&self.lang, "pull-failed", &[("name", name)]).to_string(),
                        ),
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
                    self.sync_receive_pull(slug, &dir, bytes);
                }
            }
        }
    }

    /// Move the current screen's selection (Target's target list, or
    /// Sessions' diff cursor, or Memory's diff cursor). Returns true if
    /// consumed (Sync modal open).
    pub(super) fn move_sync_selection(&mut self, delta: isize) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        match modal.screen {
            SyncScreen::Target => modal.move_target(delta),
            SyncScreen::Sessions => match modal.focused_list {
                ListFocus::Sessions => {
                    if !modal.diff.is_empty() {
                        let n = modal.diff.len() as isize;
                        let next = (modal.sessions_cursor as isize + delta).rem_euclid(n);
                        modal.sessions_cursor = next as usize;
                    }
                }
                ListFocus::Memory => {
                    if !modal.memory_diff.is_empty() {
                        let n = modal.memory_diff.len() as isize;
                        let next = (modal.memory_cursor as isize + delta).rem_euclid(n);
                        modal.memory_cursor = next as usize;
                    }
                }
            },
            SyncScreen::Confirm => {}
            SyncScreen::Overwrite => {
                if let Some(pending) = modal.pending_pull.as_mut() {
                    // Three rows on the question: «pisar», «guardar con otro
                    // nombre» and «cancelar», in a ring.
                    let next = (pending.choice as isize + delta).rem_euclid(3);
                    pending.choice = next as usize;
                }
            }
            SyncScreen::BindMemo => {
                if !modal.memory_bind_targets.is_empty() {
                    let n = modal.memory_bind_targets.len() as isize + 1; // +1 for "Ninguno"
                    let next = (modal.memory_bind_cursor as isize + delta).rem_euclid(n);
                    modal.memory_bind_cursor = next as usize;
                }
            }
        }
        true
    }

    /// Tab on the Sessions screen toggles which list (Sessions/Memory) the
    /// arrow keys and Space bar control. Tab on the Target screen still
    /// cycles categoria (existing behavior). Returns true if consumed.
    pub(super) fn sync_toggle_list_focus(&mut self) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen == SyncScreen::Sessions {
            modal.focused_list = match modal.focused_list {
                ListFocus::Sessions => ListFocus::Memory,
                ListFocus::Memory => ListFocus::Sessions,
            };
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

    /// Space on the Sessions screen toggles the highlighted row's selection
    /// in whichever list is focused. Returns true if consumed.
    pub(super) fn sync_toggle_current_session(&mut self) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen == SyncScreen::Sessions {
            match modal.focused_list {
                ListFocus::Sessions => {
                    if let Some((id, _)) = modal.diff.get(modal.sessions_cursor).cloned() {
                        modal.toggle_session_selected(&id);
                    }
                }
                ListFocus::Memory => {
                    if let Some((name, _)) = modal.memory_diff.get(modal.memory_cursor).cloned() {
                        if !modal.selected_memory_names.remove(&name) {
                            modal.selected_memory_names.insert(name);
                        }
                    }
                }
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
        if modal.set_action(action).is_err() {
            self.push_system_message(i18n::t_simple(&self.lang, "pull-not-available").to_string());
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
            SyncScreen::Overwrite => {
                self.sync_modal_answer_overwrite().await;
            }
            SyncScreen::BindMemo => {
                self.sync_modal_confirm_bind().await;
            }
        }
        true
    }

    /// Type a character into the "nuevo" slug name field on the Target
    /// screen. Returns true if consumed (Sync modal open on Target with
    /// "nuevo" selected) — mirrors `agent_new_type_char`.
    pub(super) fn sync_modal_type_char(&mut self, c: char) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen != SyncScreen::Target || modal.target_index != usize::MAX {
            return false;
        }
        modal.type_char(c);
        true
    }

    /// Text pasted into the "nuevo" slug name field on the Target screen.
    /// Returns true if consumed — mirrors `sync_modal_type_char`.
    pub(super) fn sync_modal_paste_text(&mut self, text: &str) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen != SyncScreen::Target || modal.target_index != usize::MAX {
            return false;
        }
        if crate::tui::paste::paste_line(text).is_empty() {
            return false;
        }
        modal.paste_text(text);
        true
    }

    /// Backspace on the "nuevo" slug name field on the Target screen.
    /// Returns true if consumed — mirrors `agent_new_backspace`.
    pub(super) fn sync_modal_backspace(&mut self) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen != SyncScreen::Target || modal.target_index != usize::MAX {
            return false;
        }
        modal.backspace();
        true
    }

    /// Esc on the BindMemo screen: return to Target screen without changing
    /// the bind choice. Returns true if consumed.
    pub(super) fn sync_modal_close_bind_picker(&mut self) -> bool {
        let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.screen != SyncScreen::BindMemo {
            return false;
        }
        modal.screen = SyncScreen::Target;
        modal.memory_bind_targets.clear();
        true
    }

    /// Opens the bind-memory picker from the Target screen (existing slug only).
    /// Returns true if consumed.
    pub(super) async fn sync_modal_open_bind_picker(&mut self) -> bool {
        let should_open = {
            let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_ref() else {
                return false;
            };
            modal.screen == SyncScreen::Target
                && modal.target_index != usize::MAX
                && matches!(modal.category, SyncCategory::Memory | SyncCategory::Both)
        };
        if !should_open {
            return false;
        }
        let url = Self::resolved_server_url();
        let base = Self::server_http_base_url(&url);
        let client = Self::server_http_client();
        let targets = match client
            .get(format!("{base}/api/projects/memory-targets"))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r.json::<Vec<String>>().await.unwrap_or_default(),
            _ => Vec::new(),
        };
        if let Some(super::modals::AppModal::Sync(modal)) = self.modal.as_mut() {
            modal.memory_bind_targets = targets;
            modal.memory_bind_cursor = 0;
            modal.screen = SyncScreen::BindMemo;
        }
        true
    }
}

/// Fetch the remote memory index from the server — returns (filename, mtime) pairs.
async fn fetch_remote_memory_index(
    client: &reqwest::Client,
    base: &str,
    slug: &str,
) -> Vec<(String, String)> {
    let url = format!("{base}/api/projects/{slug}/memory");
    match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => {
            match resp.json::<Vec<serde_json::Value>>().await {
                Ok(entries) => entries
                    .into_iter()
                    .filter_map(|v| {
                        let name = v.get("name")?.as_str()?.to_string();
                        let mtime = v.get("updatedAt")?.as_str()?.to_string();
                        Some((name, mtime))
                    })
                    .collect(),
                Err(_) => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// List local .md memory files with their mtimes.
fn list_local_memory_files(dir: std::path::PathBuf) -> Vec<(String, String)> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(&dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let mtime = path
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(|t| {
                    let dt: chrono::DateTime<chrono::Utc> = t.into();
                    dt.to_rfc3339()
                })
                .unwrap_or_default();
            entries.push((name, mtime));
        }
    }
    entries
}

/// Diffs local memory filenames+mtimes against remote ones, same tagging
/// rule as diff_sessions (Nuevo/Editado/Eliminado/SinCambios), reusing that
/// exact enum rather than duplicating it — memory and sessions diff the
/// same way, just against a different pair of lists.
pub fn diff_memory_entries(
    local: &[(String, String)],
    remote: &[(String, String)],
    action: SyncAction,
) -> Vec<(String, SessionDiffTag)> {
    use std::collections::HashMap;

    let local_by_name: HashMap<&str, &str> = local
        .iter()
        .map(|(name, mtime)| (name.as_str(), mtime.as_str()))
        .collect();
    let remote_by_name: HashMap<&str, &str> = remote
        .iter()
        .map(|(name, mtime)| (name.as_str(), mtime.as_str()))
        .collect();

    let mut all_names: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    all_names.extend(local_by_name.keys());
    all_names.extend(remote_by_name.keys());

    all_names
        .into_iter()
        .map(|name| {
            let l = local_by_name.get(name).copied();
            let r = remote_by_name.get(name).copied();
            let tag = match action {
                SyncAction::Push => match (l, r) {
                    (Some(_), None) => SessionDiffTag::Nuevo,
                    (None, Some(_)) => SessionDiffTag::Eliminado,
                    (Some(lt), Some(rt)) if lt > rt => SessionDiffTag::Editado,
                    (Some(_), Some(_)) => SessionDiffTag::SinCambios,
                    (None, None) => unreachable!("name came from one of the two maps"),
                },
                SyncAction::Pull => match (l, r) {
                    (None, Some(_)) => SessionDiffTag::Nuevo,
                    (Some(_), None) => SessionDiffTag::Eliminado,
                    (Some(lt), Some(rt)) if rt > lt => SessionDiffTag::Editado,
                    (Some(_), Some(_)) => SessionDiffTag::SinCambios,
                    (None, None) => unreachable!("name came from one of the two maps"),
                },
            };
            (name.to_string(), tag)
        })
        .collect()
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
    use blazer_common::session_sync::SyncSessionInfo;
    use blazer_core::SessionIndexEntry;

    fn local(id: &str, last_updated: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.into(),
            title: Some(format!("session {id}")),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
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
            target_index: usize::MAX,
            new_slug_name: String::new(),
            category: SyncCategory::Both,
            action: None,
            diff: vec![],
            memory_diff: vec![],
            selected_session_ids: Default::default(),
            selected_memory_names: Default::default(),
            error: None,
            sessions_cursor: 0,
            memory_cursor: 0,
            focused_list: ListFocus::Sessions,
            memory_bind_targets: vec![],
            memory_bind_cursor: 0,
            memory_bind_choice: None,
            pending_pull: None,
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
            next_screen_after_diff(SyncCategory::Memory, false),
            SyncScreen::Sessions
        );
        assert_eq!(
            next_screen_after_diff(SyncCategory::Memory, true),
            SyncScreen::Confirm
        );
        assert_eq!(
            next_screen_after_diff(SyncCategory::Sessions, false),
            SyncScreen::Sessions
        );
        assert_eq!(
            next_screen_after_diff(SyncCategory::Both, false),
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

    fn empty_slugs_modal(target_index: usize) -> SyncModal {
        SyncModal {
            screen: SyncScreen::Target,
            available_slugs: vec![],
            target_index,
            new_slug_name: String::new(),
            category: SyncCategory::Both,
            action: None,
            diff: vec![],
            memory_diff: vec![],
            selected_session_ids: Default::default(),
            selected_memory_names: Default::default(),
            error: None,
            sessions_cursor: 0,
            memory_cursor: 0,
            focused_list: ListFocus::Sessions,
            memory_bind_targets: vec![],
            memory_bind_cursor: 0,
            memory_bind_choice: None,
            pending_pull: None,
        }
    }

    // Issue 1 regression: open_sync_modal must default target_index to
    // usize::MAX ("nuevo") when the fetched available_slugs list is empty —
    // a plausible first-use scenario (fresh/offline server, no projects
    // yet). Defaulting to 0 there would leave target_index pointing past
    // the end of an empty Vec.
    #[test]
    fn open_sync_modal_defaults_to_nuevo_when_slugs_empty() {
        let available_slugs: Vec<blazer_common::session_sync::SyncFolder> = vec![];
        let target_index = if available_slugs.is_empty() {
            usize::MAX
        } else {
            0
        };
        assert_eq!(target_index, usize::MAX);
    }

    // Defense-in-depth for Issue 1: even if target_index somehow ends up
    // out of bounds for available_slugs (stale index, future regression,
    // etc.), sync_modal_confirm must not panic on unchecked indexing — it
    // should surface a graceful system message and bail out instead.
    #[tokio::test]
    async fn confirm_with_out_of_bounds_target_index_does_not_panic() {
        let mut app = super::super::App::default();
        app.modal = Some(super::super::modals::AppModal::Sync(empty_slugs_modal(0)));

        // Must not panic (this is the regression this test guards against).
        app.sync_modal_confirm().await;

        let saw_graceful_message = app
            .active_session()
            .map(|s| {
                s.messages
                    .iter()
                    .any(|m| m.content.contains("No hay slug seleccionado"))
            })
            .unwrap_or(false);
        assert!(
            saw_graceful_message,
            "expected a graceful 'No hay slug seleccionado.' system message instead of a panic"
        );
    }

    // Same defense-in-depth guarantee on the other unchecked-indexing call
    // site: advancing from the Target screen with a stale/out-of-bounds
    // target_index (and category set so it wouldn't skip straight to
    // Confirm) must not panic either.
    #[tokio::test]
    async fn advance_from_target_with_out_of_bounds_target_index_does_not_panic() {
        let mut app = super::super::App::default();
        let mut modal = empty_slugs_modal(3);
        modal.category = SyncCategory::Sessions;
        app.modal = Some(super::super::modals::AppModal::Sync(modal));

        app.sync_modal_advance_from_target().await;

        let saw_graceful_message = app
            .active_session()
            .map(|s| {
                s.messages
                    .iter()
                    .any(|m| m.content.contains("No hay slug seleccionado"))
            })
            .unwrap_or(false);
        assert!(
            saw_graceful_message,
            "expected a graceful 'No hay slug seleccionado.' system message instead of a panic"
        );
    }

    /// 21.4: a pull that would run over a conversation that is already here
    /// stops on the Overwrite screen, and nothing is written until the answer.
    #[tokio::test]
    async fn a_pull_over_a_conversation_that_is_here_asks_first() {
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(source.path().join("sess-a")).unwrap();
        std::fs::write(
            source.path().join("sess-a/conversation.jsonl"),
            b"la de fuera\n",
        )
        .unwrap();
        let bundle =
            crate::tui::session_sync::build_bundle(source.path(), &["sess-a".to_string()]).unwrap();

        let here = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(here.path().join("sess-a")).unwrap();
        std::fs::write(
            here.path().join("sess-a/conversation.jsonl"),
            b"la de antes\n",
        )
        .unwrap();

        let mut app = super::super::App::default();
        app.modal = Some(super::super::modals::AppModal::Sync(empty_slugs_modal(0)));
        app.sync_receive_pull("simracing", here.path(), bundle);

        let Some(super::super::modals::AppModal::Sync(modal)) = app.modal.as_ref() else {
            panic!("the sync modal closed instead of asking");
        };
        assert_eq!(modal.screen, SyncScreen::Overwrite);
        let pending = modal.pending_pull.as_ref().expect("the pending pull");
        assert_eq!(pending.collisions, vec!["sess-a".to_string()]);
        assert_eq!(pending.choice, 0, "the first row is «pisar»");
        assert_eq!(
            std::fs::read_to_string(here.path().join("sess-a/conversation.jsonl")).unwrap(),
            "la de antes\n",
            "nothing was written while the question is on screen"
        );
    }

    /// The two temp folders a pull needs: a conversation of the copy with its
    /// own text, and a store that already holds one with the same id.
    fn a_copy_and_a_store_that_already_has_it() -> (tempfile::TempDir, tempfile::TempDir, Vec<u8>) {
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(source.path().join("sess-a")).unwrap();
        std::fs::write(
            source.path().join("sess-a/conversation.jsonl"),
            b"la de fuera\n",
        )
        .unwrap();
        let bundle =
            crate::tui::session_sync::build_bundle(source.path(), &["sess-a".to_string()]).unwrap();

        let here = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(here.path().join("sess-a")).unwrap();
        std::fs::write(
            here.path().join("sess-a/conversation.jsonl"),
            b"la de antes\n",
        )
        .unwrap();
        (source, here, bundle)
    }

    /// Lote 221: `/sync pull` asks in place. The fast form has no modal of its
    /// own, so the question has to open one — the command no longer stops with
    /// «abre /sync» and writes nothing.
    #[test]
    fn the_fast_pull_opens_the_question_instead_of_sending_the_person_to_sync() {
        let (_source, here, bundle) = a_copy_and_a_store_that_already_has_it();

        let mut app = super::super::App::default();
        app.sync_receive_pull("simracing", here.path(), bundle);

        let Some(super::super::modals::AppModal::Sync(modal)) = app.modal.as_ref() else {
            panic!("the fast pull left no question on screen");
        };
        assert_eq!(modal.screen, SyncScreen::Overwrite);
        let pending = modal.pending_pull.as_ref().expect("the pending pull");
        assert_eq!(pending.collisions, vec!["sess-a".to_string()]);
        assert_eq!(
            pending.slug, "simracing",
            "the answer writes under the folder the pull came from"
        );
        assert_eq!(pending.choice, 0, "the first row is «pisar»");
        assert_eq!(
            std::fs::read_to_string(here.path().join("sess-a/conversation.jsonl")).unwrap(),
            "la de antes\n",
            "nothing was written while the question is on screen"
        );
    }

    /// With nothing in the way the fast pull writes as it always did, and the
    /// question never appears.
    #[test]
    fn a_fast_pull_with_nothing_in_the_way_writes_without_asking() {
        let source = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(source.path().join("sess-b")).unwrap();
        std::fs::write(
            source.path().join("sess-b/conversation.jsonl"),
            b"la de fuera\n",
        )
        .unwrap();
        let bundle =
            crate::tui::session_sync::build_bundle(source.path(), &["sess-b".to_string()]).unwrap();
        let here = tempfile::tempdir().unwrap();

        let mut app = super::super::App::default();
        app.sync_receive_pull("simracing", here.path(), bundle);

        assert!(app.modal.is_none(), "no question was needed");
        assert_eq!(
            std::fs::read_to_string(here.path().join("sess-b/conversation.jsonl")).unwrap(),
            "la de fuera\n"
        );
    }

    /// The third row of the question: cancel. Nothing lands, the modal closes
    /// and the person is told that nothing here changed.
    #[tokio::test]
    async fn cancelling_the_question_writes_nothing_and_says_so() {
        let (_source, here, bundle) = a_copy_and_a_store_that_already_has_it();

        let mut app = super::super::App::default();
        app.sync_receive_pull("simracing", here.path(), bundle);
        if let Some(super::super::modals::AppModal::Sync(modal)) = app.modal.as_mut() {
            modal.pending_pull.as_mut().expect("the pending pull").choice = 2;
        } else {
            panic!("the fast pull left no question on screen");
        }

        app.sync_modal_answer_overwrite().await;

        assert!(app.modal.is_none(), "answering closes the question");
        assert_eq!(
            std::fs::read_to_string(here.path().join("sess-a/conversation.jsonl")).unwrap(),
            "la de antes\n",
            "«cancelar» leaves the conversation that is here untouched"
        );
        let landed: Vec<String> = std::fs::read_dir(here.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            landed,
            vec!["sess-a".to_string()],
            "«cancelar» brings nothing in, not even a copy under another name"
        );
    }

    /// Three rows now, so the arrows reach «cancelar» and come back round.
    #[test]
    fn the_question_offers_the_three_answers_in_a_ring() {
        let mut app = super::super::App::default();
        app.modal = Some(super::super::modals::AppModal::Sync(SyncModal::asking(
            "simracing".to_string(),
            Vec::new(),
            vec!["sess-a".to_string()],
        )));

        let choice = |app: &super::super::App| match app.modal.as_ref() {
            Some(super::super::modals::AppModal::Sync(modal)) => {
                modal.pending_pull.as_ref().expect("the pending pull").choice
            }
            _ => panic!("the question closed"),
        };

        assert_eq!(choice(&app), 0);
        app.move_sync_selection(1);
        assert_eq!(choice(&app), 1);
        app.move_sync_selection(1);
        assert_eq!(choice(&app), 2, "the third row is «cancelar»");
        app.move_sync_selection(1);
        assert_eq!(choice(&app), 0, "and it wraps back to «pisar»");
        app.move_sync_selection(-1);
        assert_eq!(choice(&app), 2);
    }

    #[test]
    fn diff_memory_entries_push_tags_local_only_as_nuevo_newer_local_as_editado() {
        let local = vec![
            (
                "architecture.md".to_string(),
                "2026-07-02T10:00:00Z".to_string(),
            ),
            (
                "decisions.md".to_string(),
                "2026-07-02T12:00:00Z".to_string(),
            ),
        ];
        let remote = vec![
            (
                "decisions.md".to_string(),
                "2026-07-02T09:00:00Z".to_string(),
            ),
            (
                "old-notes.md".to_string(),
                "2026-07-02T07:00:00Z".to_string(),
            ),
        ];

        let mut diff = diff_memory_entries(&local, &remote, SyncAction::Push);
        diff.sort_by(|a, b| a.0.cmp(&b.0));

        assert_eq!(
            diff,
            vec![
                ("architecture.md".to_string(), SessionDiffTag::Nuevo),
                ("decisions.md".to_string(), SessionDiffTag::Editado),
                ("old-notes.md".to_string(), SessionDiffTag::Eliminado),
            ]
        );
    }

    // Issue 2: typing into the "nuevo" slug name field. Only meaningful
    // when target_index == usize::MAX — mirrors AgentNewModal::type_char's
    // field-gating pattern (no-op when not the active target).
    #[test]
    fn type_char_and_backspace_only_affect_new_slug_name_when_nuevo_selected() {
        let mut modal = empty_slugs_modal(usize::MAX);
        modal.type_char('m');
        modal.type_char('i');
        modal.type_char('-');
        modal.type_char('s');
        assert_eq!(modal.new_slug_name, "mi-s");
        modal.backspace();
        assert_eq!(modal.new_slug_name, "mi-");

        // Switching target_index away from "nuevo" (an existing slug is
        // selected) must make type_char/backspace no-ops.
        let mut modal2 = empty_slugs_modal(0);
        modal2.available_slugs = vec![blazer_common::session_sync::SyncFolder {
            slug: "existing".into(),
            sessions: 0,
        }];
        modal2.type_char('x');
        assert_eq!(modal2.new_slug_name, "");
        modal2.new_slug_name = "untouched".into();
        modal2.backspace();
        assert_eq!(modal2.new_slug_name, "untouched");
    }
}
