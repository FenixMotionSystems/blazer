use super::list_filter::{edit_filter, show_first_match, FilterEdit};
use super::*;

use super::toast::ToastKind;
use blazer_common::Session;
use blazer_common::{ChatMessage, MessageRole};
use blazer_core::{load_protocol_session as load_local_protocol_session, SessionIndexEntry};
use regex::RegexBuilder;

impl App {
    pub(super) fn open_session_picker(&mut self) -> String {
        let sessions_dir = Self::local_sessions_dir();
        // Heal "Blazer Session" entries whose generated title only made it to
        // the .jsonl (broken-apply era): the auto-namer skips them forever
        // (session_has_generated_meta), so the index is repaired here instead.
        // Cheap when healthy — only default-titled entries read their jsonl.
        if let Ok(repaired) = blazer_core::reconcile_index_titles_from_meta(&sessions_dir) {
            if repaired > 0 {
                tracing::info!(
                    repaired,
                    "adopted jsonl titles into default-titled index entries"
                );
            }
        }
        match blazer_core::load_session_index_in_dir(&sessions_dir) {
            Ok(entries) => {
                // An agent the MCP started is not one of the person's
                // conversations: it is read with `agent_list` / `agent_read`,
                // and the rows here are the person's own (07-12).
                let (entries, mcp_agents) = split_person_sessions(entries);
                // Copies of another computer's sessions come from the server,
                // next to the local ones: same picker, one row per session.
                self.refresh_remote_copies();
                let entries =
                    with_remote_copies(order_picker_entries(entries), &self.remote_copies);

                if entries.is_empty() {
                    return if mcp_agents == 0 {
                        i18n::t_simple(&self.lang, "no-saved-sessions").to_string()
                    } else {
                        // Saying "no saved sessions" here would deny what is on
                        // disk: say what the project holds and where it is read.
                        i18n::t(
                            &self.lang,
                            "no-saved-sessions-only-mcp",
                            &[("count", &mcp_agents.to_string())],
                        )
                        .to_string()
                    };
                }

                let selected = self
                    .active_session()
                    .and_then(|s| s.session.as_ref())
                    .and_then(|session| entries.iter().position(|entry| entry.id == session.id))
                    .unwrap_or(0);
                // Sessions this process no longer needs stop blocking other
                // windows before the rows are marked.
                self.release_idle_session_owners();
                let held_elsewhere = self.sessions_held_elsewhere(&entries, &sessions_dir);

                let subtitle = i18n::t(
                    &self.lang,
                    "session-picker-subtitle",
                    &[("count", &entries.len().to_string())],
                )
                .to_string();
                let subtitle = if mcp_agents == 0 {
                    subtitle
                } else {
                    format!(
                        "{subtitle} · {}",
                        i18n::t(
                            &self.lang,
                            "session-picker-mcp-agents",
                            &[("count", &mcp_agents.to_string())],
                        )
                    )
                };

                self.modal = Some(AppModal::SessionPicker(SessionPickerModal {
                    title: i18n::t_simple(&self.lang, "session-picker-title").to_string(),
                    subtitle,
                    filtered_indices: (0..entries.len()).collect(),
                    entries,
                    filter: String::new(),
                    regex_error: None,
                    selected,
                    scroll: 0,
                    pending_delete: None,
                    held_elsewhere,
                    renaming: None,
                }));
                self.modal_scroll = 0;
                String::new()
            }
            Err(error) => i18n::t(
                &self.lang,
                "session-picker-read-error",
                &[("error", &error)],
            )
            .to_string(),
        }
    }

    /// Ctrl+R in the session picker: turn the highlighted row's title into a
    /// field, seeded with the title it has now.
    ///
    /// A copy of another computer's session is refused: its title lives on
    /// that machine, and renaming the copy here would say something the
    /// session itself does not say. Returns the toast to raise, if any.
    pub(super) fn session_picker_start_rename(&mut self) -> Option<(ToastKind, String)> {
        let remote_ids: std::collections::HashSet<String> = self
            .remote_copies
            .iter()
            .map(|row| row.id.clone())
            .collect();
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return None;
        };
        let Some((id, title)) = modal
            .highlighted()
            .map(|entry| (entry.id.clone(), entry.title.clone().unwrap_or_default()))
        else {
            return Some((
                ToastKind::Info,
                i18n::t_simple(&self.lang, "session-rename-nothing").to_string(),
            ));
        };
        if remote_ids.contains(&id) {
            return Some((
                ToastKind::Warning,
                i18n::t_simple(&self.lang, "session-rename-remote").to_string(),
            ));
        }
        modal.pending_delete = None;
        modal.renaming = Some(SessionRename {
            session_id: id,
            input: title,
        });
        None
    }

    /// Keys that land in the rename field, while one is open. Returns false
    /// when no field is open, so the caller can keep treating them normally.
    pub(super) fn session_picker_rename_edit(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        let Some(rename) = modal.renaming.as_mut() else {
            return false;
        };
        match (push, backspace) {
            (Some(ch), _) if !ch.is_control() => rename.input.push(ch),
            (None, true) => {
                rename.input.pop();
            }
            _ => {}
        }
        true
    }

    /// Enter with a title being typed: save it and close the field.
    pub(super) fn session_picker_confirm_rename(&mut self) -> Option<(ToastKind, String)> {
        let sessions_dir = Self::local_sessions_dir();
        self.session_picker_confirm_rename_in(&sessions_dir)
    }

    pub(super) fn session_picker_confirm_rename_in(
        &mut self,
        sessions_dir: &Path,
    ) -> Option<(ToastKind, String)> {
        let (id, input) = match self.modal.as_ref() {
            Some(AppModal::SessionPicker(modal)) => match modal.renaming.as_ref() {
                Some(rename) => (rename.session_id.clone(), rename.input.clone()),
                None => return None,
            },
            _ => return None,
        };
        // The field closes either way: a title that saves and one that cannot
        // both leave the row a row again.
        if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
            modal.renaming = None;
        }
        let title = input.trim().to_string();
        if title.is_empty() {
            return Some((
                ToastKind::Warning,
                i18n::t_simple(&self.lang, "session-rename-empty").to_string(),
            ));
        }
        match self.rename_session_in(sessions_dir, &id, &title) {
            Ok(message) => {
                if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                    if let Some(entry) = modal.entries.iter_mut().find(|entry| entry.id == id) {
                        entry.title = Some(title.clone());
                    }
                }
                Some((ToastKind::Success, message))
            }
            Err(message) => Some((ToastKind::Error, message)),
        }
    }

    /// Esc with a title being typed: throw it away and keep the picker open.
    pub(super) fn session_picker_cancel_rename(&mut self) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.renaming.take().is_some()
    }

    /// Ctrl+D in the session picker: arm, then delete.
    ///
    /// Returns the toast to raise — kind and text. It returns rather than
    /// pushes so the decision stays testable without an `App`, and so the
    /// caller can route the repeated "armed" message onto one toast instead of
    /// stacking a new card per press.
    ///
    /// This used to return a bare String that the run loop pushed into the
    /// conversation. Refuses any session with a RUNNING agent,
    /// not merely the one on screen: the TUI drives several at once (swarm
    /// members, background turns), and deleting the transcript an agent is
    /// mid-write into would leave it writing to a file with no home. The
    /// picker already marks these with a spinner, so the rule the user sees
    /// and the rule enforced here are the same one.
    pub(super) fn session_picker_delete(&mut self) -> Option<(ToastKind, String)> {
        // A row whose title is being typed is not a row to delete: the first
        // Ctrl+D closes the field instead.
        if self.session_picker_cancel_rename() {
            return None;
        }
        let running_ids: std::collections::HashSet<String> = self
            .sessions
            .values()
            .filter(|session| session.is_agent_running)
            .filter_map(|session| session.session.as_ref().map(|entry| entry.id.clone()))
            .collect();
        let active_id = self
            .active_session()
            .and_then(|session| session.session.as_ref())
            .map(|session| session.id.clone());

        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return None;
        };
        let Some(highlighted) = modal.highlighted().map(|entry| entry.id.clone()) else {
            return Some((
                ToastKind::Info,
                i18n::t_simple(&self.lang, "session-delete-nothing").to_string(),
            ));
        };
        if running_ids.contains(&highlighted) {
            modal.pending_delete = None;
            return Some((
                ToastKind::Warning,
                i18n::t_simple(&self.lang, "session-delete-running").to_string(),
            ));
        }
        if modal.held_elsewhere.contains(&highlighted) {
            modal.pending_delete = None;
            return Some((
                ToastKind::Warning,
                i18n::t_simple(&self.lang, "session-delete-elsewhere").to_string(),
            ));
        }
        // A copy of another computer's session is not this computer's to
        // delete: the row is here to be brought, and deleting it here would
        // leave the server's copy untouched behind a row that says otherwise.
        if self.remote_copies.iter().any(|row| row.id == highlighted) {
            modal.pending_delete = None;
            return Some((
                ToastKind::Warning,
                i18n::t_simple(&self.lang, "session-delete-remote").to_string(),
            ));
        }
        if active_id.as_deref() == Some(highlighted.as_str()) {
            modal.pending_delete = None;
            return Some((
                ToastKind::Warning,
                i18n::t_simple(&self.lang, "session-delete-active").to_string(),
            ));
        }

        let Some(id) = modal.press_delete() else {
            let title = modal
                .highlighted()
                .and_then(|entry| entry.title.clone())
                .unwrap_or_else(|| highlighted.clone());
            return Some((
                ToastKind::Warning,
                i18n::t(&self.lang, "session-delete-arm", &[("title", &title)]).to_string(),
            ));
        };

        let title = modal
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.title.clone())
            .unwrap_or_else(|| id.clone());
        let sessions_dir = Self::local_sessions_dir();
        match blazer_core::delete_session_in_dir(&sessions_dir, &id) {
            Ok(_) => {
                // Rebuild from disk rather than patching the in-memory list:
                // the index is the source of truth and a stale row here is the
                // exact ghost this feature exists to remove.
                if let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() {
                    modal.entries.retain(|entry| entry.id != id);
                    modal.selected = modal.selected.min(modal.entries.len().saturating_sub(1));
                    Self::refilter_session_picker(modal);
                }
                Some((
                    ToastKind::Success,
                    i18n::t(&self.lang, "session-deleted", &[("title", &title)]).to_string(),
                ))
            }
            Err(error) => Some((
                ToastKind::Error,
                i18n::t(
                    &self.lang,
                    "session-delete-failed",
                    &[("error", &error.to_string())],
                )
                .to_string(),
            )),
        }
    }

    /// Raise the toast a session-picker action asked for.
    ///
    /// Warnings reuse one card. Holding Ctrl+D re-arms the same delete over and
    /// over (and Ctrl+R on a row that cannot be renamed refuses again), and a
    /// fresh toast per press would fill the stack with four copies of one
    /// sentence and evict everything else. Anything conclusive — deleted,
    /// renamed, failed — gets its own card, because those are events rather
    /// than a state being restated.
    pub(super) fn raise_session_picker_toast(&mut self, kind: ToastKind, message: String) {
        // Translated like the rest: the title used to be the Spanish literal
        // "Sesiones", which is also the picker's own title.
        let title = i18n::t_simple(&self.lang, "session-picker-title");
        if kind != ToastKind::Warning {
            self.session_picker_toast = None;
            self.toasts.push(kind, title, message);
            return;
        }
        if let Some(id) = self.session_picker_toast {
            if self.toasts.refresh(id, message.clone()) {
                return;
            }
        }
        self.session_picker_toast = Some(self.toasts.push(kind, title, message));
    }

    pub(super) fn refilter_session_picker(modal: &mut SessionPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.entries.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            let haystack = format!(
                                "{} {} {} {}",
                                entry.title.as_deref().unwrap_or(""),
                                entry.preview.as_deref().unwrap_or(""),
                                entry.id,
                                entry.project_dir.as_deref().unwrap_or("")
                            );
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    pub(super) fn update_session_picker_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        // With a title being typed, the box is the field: the filter stays as
        // it was and no key of the new title leaks into the search.
        if self.session_picker_rename_edit(push, backspace) {
            return true;
        }
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        let changed = FilterEdit::from_keys(push, backspace)
            .is_some_and(|edit| edit_filter(&mut modal.filter, edit));

        // Typing is not confirming: changing the filter cancels a pending
        // delete, so the row under the cursor after a search is never one
        // press from being removed.
        modal.pending_delete = None;
        Self::refilter_session_picker(modal);
        if changed {
            show_first_match(&mut modal.selected, &mut modal.scroll);
        }
        true
    }

    /// Text pasted while the session picker is open: the title being typed,
    /// when one is, and otherwise the filter.
    pub(super) fn session_picker_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        if let Some(rename) = modal.renaming.as_mut() {
            rename.input.push_str(&text);
            return true;
        }
        modal.filter.push_str(&text);
        // Typing is not confirming: a filter change cancels a pending delete,
        // exactly as a typed character does.
        modal.pending_delete = None;
        Self::refilter_session_picker(modal);
        show_first_match(&mut modal.selected, &mut modal.scroll);
        true
    }

    pub(super) fn update_session_picker_filter_word(&mut self, backspace: bool) -> bool {
        if self.session_picker_rename_edit(None, backspace) {
            return true;
        }
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        let changed = backspace && edit_filter(&mut modal.filter, FilterEdit::DeleteWord);
        modal.pending_delete = None;
        Self::refilter_session_picker(modal);
        if changed {
            show_first_match(&mut modal.selected, &mut modal.scroll);
        }
        true
    }

    pub(super) fn move_session_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        // Walking away from a row abandons a title being typed on it, like it
        // abandons an armed delete.
        modal.renaming = None;
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        modal.selected = (current + delta).clamp(0, len - 1) as usize;
        // Moving off a row disarms it. Matching by id already prevents arming
        // one row and deleting another, but leaving the arm set means walking
        // away and coming back would delete on a SINGLE press — the opposite
        // of what two presses are for.
        modal.pending_delete = None;
        true
    }

    pub(super) fn load_session_from_picker_entry(
        &mut self,
        entry: &SessionIndexEntry,
    ) -> anyhow::Result<String> {
        self.load_session_from_picker_entry_in_dir(entry, &Self::local_sessions_dir())
    }

    /// Re-read the attached headless session from disk, in place.
    ///
    /// The host is a different process, so its messages arrive in the session
    /// file, not on this window's event channel. Polling the file is the same
    /// source of truth the picker uses, and it keeps the transcript, the tool
    /// cards and the cost panel consistent with what the agent actually wrote.
    ///
    /// The file is the session's own: `blazer attach` resumes an id that
    /// `--resume` may have found in another project's folder, and polling the
    /// launch folder found nothing there.
    pub(super) fn refresh_attached_session(&mut self) -> bool {
        let Some(id) = self.active_disk_session_id() else {
            return false;
        };
        let sessions_dir = self.session_store_dir();
        let Ok(Some((_, messages))) = load_local_protocol_session(&sessions_dir, &id) else {
            return false;
        };
        let Some(state) = self.active_session_mut() else {
            return false;
        };
        let same = state.messages.len() == messages.len()
            && state
                .messages
                .last()
                .zip(messages.last())
                .is_some_and(|(old, new)| {
                    old.content == new.content
                        && std::mem::discriminant(&old.role) == std::mem::discriminant(&new.role)
                });
        if same {
            return false;
        }
        state.messages = messages;
        state.scroll_offset = usize::MAX;
        true
    }

    pub(super) fn load_session_from_picker_entry_in_dir(
        &mut self,
        entry: &SessionIndexEntry,
        sessions_dir: &std::path::Path,
    ) -> anyhow::Result<String> {
        // The project this session belongs to, worked out before anything is
        // inserted: the metadata mirror is read from there, and the panel keeps
        // writing there, instead of both following the folder this process was
        // launched in.
        let from_disk = load_local_protocol_session(sessions_dir, &entry.id)?;
        let session_workspace = entry
            .project_dir
            .clone()
            .map(std::path::PathBuf::from)
            .or_else(|| {
                from_disk
                    .as_ref()
                    .map(|(session, _)| std::path::PathBuf::from(session.workspace.trim()))
                    .filter(|dir| dir.is_dir())
            })
            .unwrap_or_else(Self::current_workspace_dir);
        let (session, mut messages) = if let Some((session, messages)) = from_disk {
            (session, messages)
        } else if let Some(history_messages) =
            Self::load_session_history_messages_in(&session_workspace, &entry.id)
        {
            let now = chrono::Utc::now();
            (
                Session {
                    id: entry.id.clone(),
                    name: entry
                        .title
                        .clone()
                        .and_then(|value| blazer_core::sanitize_session_title(&value))
                        .unwrap_or_else(|| i18n::t_simple(&self.lang, "no-title").to_string()),
                    preview: entry
                        .preview
                        .as_deref()
                        .and_then(blazer_core::sanitize_session_preview),
                    // A conversation from the history whose transcript is
                    // gone brings no mode back, so it opens in the factory one
                    // (decided 11-12-2026).
                    mode: crate::tui::session_mode::DEFAULT_SESSION_MODE.to_string(),
                    workspace: entry
                        .project_dir
                        .clone()
                        .unwrap_or_else(|| Self::current_workspace_dir().display().to_string()),
                    created_at: chrono::DateTime::parse_from_rfc3339(&entry.created_at)
                        .map(|value| value.with_timezone(&chrono::Utc))
                        .unwrap_or(now),
                    updated_at: chrono::DateTime::parse_from_rfc3339(&entry.last_updated)
                        .map(|value| value.with_timezone(&chrono::Utc))
                        .unwrap_or(now),
                    message_count: history_messages
                        .iter()
                        .filter(|message| {
                            matches!(message.role, MessageRole::User | MessageRole::Assistant)
                        })
                        .count(),
                    ephemeral: false,
                    agent_slug: None,
                    origin: None,
                    machine: None,
                    connected: None,
                    state: None,
                    model: None,
                },
                history_messages,
            )
        } else {
            anyhow::bail!(
                "{}",
                i18n::t(&self.lang, "session-load-failed", &[("id", &entry.id)])
            );
        };

        if let Some(history_messages) =
            Self::load_session_history_messages_in(&session_workspace, &entry.id)
        {
            if history_messages.len() > messages.len() {
                messages = history_messages;
            }
        }
        Self::show_failures_as_notices(&self.lang, &mut messages);
        // The two cut marks are stored in English (the model reads them back);
        // their rows carry the kind that says the screen words them.
        Self::show_cut_marks_in_the_screen_language(&self.lang, &mut messages);

        // Persist the CURRENT active session before leaving it — but only if it's
        // a *different* session (re-selecting the same one is a no-op). The away
        // summary is injected into the session we LOAD (below), not this one.
        let switching_away = self
            .active_session()
            .and_then(|s| s.session.as_ref())
            .map_or(false, |se| se.id != entry.id);
        if switching_away {
            self.save_history();
        }

        // If the target session is already loaded in self.sessions, just switch to
        // it — do NOT reload or reset it (it may be generating in background).
        //
        // Found by its on-disk id as well as by map key. A panel's key is the
        // id on disk for every session this window starts or opens, but the
        // match is kept on both: looking a running session up by key alone is
        // what once loaded a second copy of it, and that copy met the first
        // one's owner lock: "En otra ventana" about our own session (13-11).
        let existing_key = self.session_key_for_runtime_id(&entry.id);
        let freshly_loaded = existing_key.is_none();
        let key = existing_key.unwrap_or_else(|| entry.id.clone());
        let mut inherited_default_model: Option<String> = None;
        if !freshly_loaded {
            self.active_session_id = Some(key.clone());
            // A read-only session is re-read on every open: the window that
            // owns it may have written since. Reopening is the refresh.
            if let Some(state) = self.sessions.get_mut(&key) {
                if state.read_only {
                    state.messages = messages.clone();
                    state.scroll_offset = usize::MAX;
                    Self::fold_loaded_messages(state, Self::compaction_expanded());
                }
            }
        } else {
            // Create a fresh slot for the loaded session so the previously-active
            // session stays untouched in its own slot.
            let mut state = session_state::TuiSessionState::new(entry.id.clone());
            state.mode = session.mode.clone();
            // Where this panel's turns are written. A session opened from
            // another project's folder keeps writing there: the folder this
            // process was launched in already has its own conversations.
            state.store_dir = Some(sessions_dir.to_path_buf());
            state.workspace_dir = Some(session_workspace.clone());
            // The transcript is authoritative; the index is the mirror a
            // session downloaded from an older server may be missing.
            let stored = blazer_core::load_session_model_pair_in_dir(sessions_dir, &entry.id);
            let stored = if stored.is_empty() {
                blazer_core::SessionModelPair {
                    model: entry.model.clone(),
                    provider_id: entry.provider_id.clone(),
                }
            } else {
                stored
            };
            let from_default = stored.is_empty();
            let (model, provider_id) = super::app_session_model::complete_session_pair(
                stored.model.as_deref(),
                stored.provider_id.as_deref(),
                self.server_backend_state.as_ref(),
                self.default_session_pair(),
            );
            // A pair we could not complete is not a pair: it asks the person
            // with the selector instead of running on a provider nobody chose.
            let unpaired = model.is_some() && provider_id.is_none();
            state.model = model.clone();
            state.provider_id = provider_id.clone();
            state.model_pair_pending = from_default || unpaired;
            if from_default {
                inherited_default_model = model.clone();
            }
            state.session = Some(SessionIndexEntry {
                id: session.id.clone(),
                title: Some(session.name.clone()),
                preview: session.preview.clone(),
                project_dir: Some(session.workspace.clone()),
                agent_slug: None,
                model,
                provider_id,
                parent_session_id: None,
                origin: entry.origin.clone(),
                created_at: session.created_at.to_rfc3339(),
                last_updated: session.updated_at.to_rfc3339(),
            });
            state.messages = messages;
            state.scroll_offset = usize::MAX;
            // Lote 257: a reloaded conversation paints every finished turn's
            // reasoning folded and every compaction marker folded — the live
            // path already folds them when the turn ends, and a reload must
            // look the same. Lote 260: `[ui] compaction_expanded = true`
            // leaves the markers unfolded.
            Self::fold_loaded_messages(&mut state, Self::compaction_expanded());
            state.coauthor = Self::stored_coauthor(sessions_dir, &entry.id);
            if let Ok(usage) = blazer_core::load_session_latest_token_usage(sessions_dir, &entry.id)
            {
                state.last_input_tokens = usage.input.unwrap_or(0);
                state.last_output_tokens = usage.output.unwrap_or(0);
            }
            self.sessions.insert(entry.id.clone(), state);
            self.active_session_id = Some(entry.id.clone());
        }

        // Taking ownership comes before anything that writes: the recap and the
        // skill proposal below both append to the transcript, and a read-only
        // session must not be written from here.
        self.release_idle_session_owners();
        let _ = self.claim_session_owner(&key, sessions_dir, false);

        if freshly_loaded && !self.active_session_is_read_only() {
            // Resuming a session from disk means the TUI had been closed: the
            // one moment a "where you left off" recap is wanted. The recap
            // decides between nothing, the stored one, a fresh model call and
            // (last resort) the mechanical away summary.
            self.begin_resume_recap();
            self.reoffer_skill_proposal(sessions_dir, &entry.id);
        }

        // Update UI status from the target session.
        let loaded_title = self
            .active_session()
            .and_then(|state| state.session.as_ref())
            .and_then(|entry| entry.title.as_deref())
            .and_then(blazer_core::sanitize_session_title)
            .unwrap_or_else(|| session.name.clone());

        let running = self.active_session().map_or(false, |s| s.is_agent_running);
        self.status = if running {
            AppStatus::Generating
        } else {
            AppStatus::Ready
        };

        let mut loaded_message =
            i18n::t(&self.lang, "session-loaded", &[("title", &loaded_title)]).to_string();
        if let Some(model) = inherited_default_model {
            loaded_message.push('\n');
            loaded_message.push_str(
                &i18n::t(&self.lang, "session-model-defaulted", &[("model", &model)]).to_string(),
            );
        }

        Ok(loaded_message)
    }

    /// Lote 257: after loading a session's messages from disk, file every
    /// finished turn's reasoning under `collapsed_thinking` and every
    /// compaction marker under `collapsed_compaction`, so a reopened
    /// conversation paints them folded — the same state the live path leaves
    /// them in when the turn ends. What the person expands by hand afterwards
    /// is a click toggle and stays as they left it. Lote 260: with `[ui]
    /// compaction_expanded = true` the markers are left unfolded instead.
    fn fold_loaded_messages(state: &mut session_state::TuiSessionState, compaction_expanded: bool) {
        for message in &state.messages {
            if message
                .thinking
                .as_deref()
                .is_some_and(|thinking| !thinking.trim().is_empty())
            {
                state.collapsed_thinking.insert(message.id.clone());
            }
            if !compaction_expanded && message.content.starts_with("[Compactado") {
                state.collapsed_compaction.insert(message.id.clone());
            }
        }
    }

    /// The same mirror, for a session that lives in `workspace`.
    pub(super) fn load_session_history_messages_in(
        workspace: &std::path::Path,
        session_id: &str,
    ) -> Option<Vec<ChatMessage>> {
        let history_path = Self::project_session_history_path_in(workspace, session_id)?;
        let raw = std::fs::read_to_string(history_path).ok()?;
        serde_json::from_str::<Vec<ChatMessage>>(&raw).ok()
    }

    pub(super) fn current_session_picker_entry(&self) -> Option<SessionIndexEntry> {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let idx = *modal.filtered_indices.get(modal.selected)?;
        modal.entries.get(idx).cloned()
    }
}

/// Rows of the session picker: newest first, one row per session id.
///
/// Never collapsed by title. Two sessions can share a title (both were named
/// from the same first message), and the picker used to drop the older one and
/// report a smaller count than the index held.
pub(super) fn order_picker_entries(mut entries: Vec<SessionIndexEntry>) -> Vec<SessionIndexEntry> {
    entries.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));
    entries
}

/// The picker's rows and how many agents it left out.
///
/// An agent `blazer mcp` started (`origin = mcp`) is not one of the person's
/// conversations: decided on 07-12, those agents are throwaway tools read with
/// the MCP's own `agent_list` and `agent_read`, and mixing them with what the
/// person opened made `/sessions` look like somebody else's desk. The count is
/// returned instead of dropped in silence: the subtitle says where they went.
pub(super) fn split_person_sessions(
    entries: Vec<SessionIndexEntry>,
) -> (Vec<SessionIndexEntry>, usize) {
    let mut conversations = Vec::with_capacity(entries.len());
    let mut agents = 0;
    for entry in entries {
        if blazer_core::is_mcp_agent_session(&entry) {
            agents += 1;
        } else {
            conversations.push(entry);
        }
    }
    (conversations, agents)
}

/// The local rows plus a row for each copy of another computer's session that
/// is not here already. The copy's row says where it runs and when its owner
/// last saved it; opening it brings the session here read-only.
pub(super) fn with_remote_copies(
    mut entries: Vec<SessionIndexEntry>,
    copies: &[super::app_remote::RemoteCopyRow],
) -> Vec<SessionIndexEntry> {
    for copy in copies {
        if entries.iter().any(|entry| entry.id == copy.id) {
            continue;
        }
        entries.push(SessionIndexEntry {
            id: copy.id.clone(),
            title: copy.title.clone(),
            preview: None,
            project_dir: Some(copy.workspace.clone()),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: Some(blazer_common::remote_session::REMOTE_ORIGIN.to_string()),
            created_at: copy.uploaded_at.clone().unwrap_or_default(),
            last_updated: copy.uploaded_at.clone().unwrap_or_default(),
        });
    }
    entries.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));
    entries
}

#[cfg(test)]
mod listing_tests {
    use super::{order_picker_entries, split_person_sessions, with_remote_copies};
    use crate::tui::app_remote::RemoteCopyRow;
    use blazer_core::SessionIndexEntry;

    fn entry(id: &str, title: &str, last_updated: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: Some(title.to_string()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: last_updated.to_string(),
        }
    }

    fn copy_row(id: &str, last_updated: &str) -> RemoteCopyRow {
        RemoteCopyRow {
            id: id.to_string(),
            title: Some(format!("copia {id}")),
            machine: "workstation".into(),
            install_id: "inst-workstation".into(),
            uploaded_at: Some(last_updated.to_string()),
            workspace: "/home/user/proyectos/blazer".into(),
            connected: false,
        }
    }

    #[test]
    fn sessions_with_the_same_title_are_all_listed() {
        let rows = order_picker_entries(vec![
            entry(
                "ade04fa0",
                "En E:fenixDeckapp crea la worktree",
                "2026-11-09T21:20:00Z",
            ),
            entry(
                "8a690756",
                "En E:fenixDeckapp crea la worktree",
                "2026-11-09T21:31:00Z",
            ),
            entry("2c496be4", "Otra sesion", "2026-11-09T20:00:00Z"),
            entry("493b8fef", "Tercera", "2026-11-09T19:00:00Z"),
        ]);
        assert_eq!(rows.len(), 4);
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert!(ids.contains(&"ade04fa0"));
        assert!(ids.contains(&"8a690756"));
        assert_eq!(ids[0], "8a690756", "newest first");
    }

    /// Another computer's copies sit in the same list, marked as remote and in
    /// the order of their last upload — and a session that is already here is
    /// not listed twice.
    #[test]
    fn the_copies_of_another_computer_join_the_list_once() {
        let local = vec![entry("aqui", "La de aquí", "2026-11-18T12:00:00Z")];
        let copies = vec![
            copy_row("workstation", "2026-11-18T10:00:00Z"),
            copy_row("aqui", "2026-11-18T11:00:00Z"),
        ];

        let rows = with_remote_copies(local, &copies);

        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["aqui", "workstation"], "newest first, one row per id");
        let remote = rows.iter().find(|row| row.id == "workstation").expect("the copy");
        assert_eq!(
            remote.origin.as_deref(),
            Some(blazer_common::remote_session::REMOTE_ORIGIN)
        );
        assert_eq!(remote.last_updated, "2026-11-18T10:00:00Z");
        assert_eq!(
            remote.project_dir.as_deref(),
            Some("/home/user/proyectos/blazer")
        );
        // The local row is untouched: its origin is still its own.
        let local = rows.iter().find(|row| row.id == "aqui").expect("the local");
        assert!(local.origin.is_none());
    }

    /// An agent the MCP started is not one of the person's conversations
    /// (decided 07-12: those are throwaway, they are read with the MCP's own
    /// `agent_list` / `agent_read`, and the picker never mixes them in). It is
    /// counted, though: a session that silently disappears is worse than one
    /// listed under its own heading.
    #[test]
    fn the_mcps_agents_are_left_apart_from_the_persons_conversations() {
        let mut agent = entry("agente", "arregla el lote 131", "2026-11-18T13:00:00Z");
        agent.origin = Some(blazer_core::MCP_ORIGIN.to_string());
        let mut second = entry("agente-2", "otro encargo", "2026-11-18T09:00:00Z");
        second.origin = Some(blazer_core::MCP_ORIGIN.to_string());

        let (rows, apart) = split_person_sessions(vec![
            entry("persona", "La de la persona", "2026-11-18T12:00:00Z"),
            agent,
            entry("cli", "blazer run", "2026-11-18T11:00:00Z"),
            second,
        ]);

        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["persona", "cli"], "every non-MCP row stays");
        assert_eq!(apart, 2, "and the MCP's are counted, not dropped in silence");
    }
}

#[cfg(test)]
mod delete_arming_tests {
    use crate::tui::modals::SessionPickerModal;
    use blazer_core::SessionIndexEntry;

    fn entry(id: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: Some(format!("titulo {id}")),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: String::new(),
        }
    }

    fn modal(ids: &[&str]) -> SessionPickerModal {
        let entries: Vec<_> = ids.iter().map(|id| entry(id)).collect();
        SessionPickerModal {
            title: String::new(),
            subtitle: String::new(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            pending_delete: None,
            held_elsewhere: Default::default(),
            renaming: None,
        }
    }

    #[test]
    fn the_first_press_arms_and_the_second_deletes() {
        let mut m = modal(&["a", "b"]);
        assert_eq!(m.press_delete(), None, "one press must never delete");
        assert_eq!(m.pending_delete.as_deref(), Some("a"));
        assert_eq!(m.press_delete().as_deref(), Some("a"));
        assert_eq!(m.pending_delete, None, "the arm is spent once it fires");
    }

    #[test]
    fn arming_one_row_cannot_delete_another() {
        // The arm stores an id, not an index, so a press on a different row
        // re-arms rather than firing at whatever happens to be highlighted.
        let mut m = modal(&["a", "b"]);
        m.press_delete();
        m.selected = 1;
        assert_eq!(m.press_delete(), None, "must re-arm, not delete b");
        assert_eq!(m.pending_delete.as_deref(), Some("b"));
    }

    #[test]
    fn an_empty_list_has_nothing_to_arm() {
        let mut m = modal(&[]);
        assert_eq!(m.press_delete(), None);
        assert_eq!(m.pending_delete, None);
        assert!(m.highlighted().is_none());
    }

    #[test]
    fn the_highlight_follows_the_filter_not_the_raw_list() {
        let mut m = modal(&["a", "b", "c"]);
        m.filtered_indices = vec![2];
        m.selected = 0;
        assert_eq!(m.highlighted().map(|e| e.id.as_str()), Some("c"));
        m.press_delete();
        assert_eq!(m.pending_delete.as_deref(), Some("c"));
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;
    use crate::tui::app_remote::RemoteCopyRow;
    use crate::tui::modals::{SessionPickerModal, SessionRename};
    use crate::tui::session_state::TuiSessionState;

    fn entry(id: &str, title: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: Some(title.to_string()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: String::new(),
            last_updated: String::new(),
        }
    }

    fn picker(app: &mut App, rows: &[(&str, &str)]) {
        let entries: Vec<_> = rows.iter().map(|(id, title)| entry(id, title)).collect();
        app.modal = Some(AppModal::SessionPicker(SessionPickerModal {
            title: String::new(),
            subtitle: String::new(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            pending_delete: None,
            held_elsewhere: Default::default(),
            renaming: None,
        }));
    }

    fn app_with_picker(rows: &[(&str, &str)]) -> App {
        let mut app = App::default();
        picker(&mut app, rows);
        app
    }

    fn renaming(app: &App) -> Option<&SessionRename> {
        match app.modal.as_ref() {
            Some(AppModal::SessionPicker(modal)) => modal.renaming.as_ref(),
            _ => None,
        }
    }

    fn row_title(app: &App, id: &str) -> Option<String> {
        match app.modal.as_ref() {
            Some(AppModal::SessionPicker(modal)) => modal
                .entries
                .iter()
                .find(|entry| entry.id == id)
                .and_then(|entry| entry.title.clone()),
            _ => None,
        }
    }

    /// Ctrl+R turns the highlighted row's title into a field, seeded with the
    /// title it has now: the person edits what they see.
    #[test]
    fn ctrl_r_opens_the_title_in_place() {
        let mut app = app_with_picker(&[("s1", "La de antes"), ("s2", "Otra")]);
        assert!(app.session_picker_start_rename().is_none());
        let open = renaming(&app).expect("a field opens on the highlighted row");
        assert_eq!(open.session_id, "s1");
        assert_eq!(open.input, "La de antes");
    }

    /// Typing goes into the title, not into the filter that would hide the row
    /// under the person's own keystrokes.
    #[test]
    fn typing_goes_to_the_title_and_not_to_the_filter() {
        let mut app = app_with_picker(&[("s1", "viejo")]);
        app.session_picker_start_rename();
        for ch in "Vega y el mar".chars() {
            assert!(app.update_session_picker_filter(Some(ch), false));
        }
        assert_eq!(
            renaming(&app).map(|rename| rename.input.as_str()),
            Some("viejoVega y el mar"),
            "the field is seeded with the old title and typing extends it"
        );
        match app.modal.as_ref() {
            Some(AppModal::SessionPicker(modal)) => {
                assert_eq!(modal.filter, "", "the search box was not touched")
            }
            _ => panic!("picker closed"),
        }
        // Backspace edits the title too.
        assert!(app.update_session_picker_filter(None, true));
        assert_eq!(
            renaming(&app).map(|rename| rename.input.as_str()),
            Some("viejoVega y el ma")
        );
    }

    /// Enter writes the title into that session's transcript on disk and the
    /// row says the new one at once.
    #[test]
    fn enter_saves_the_title_to_disk_and_to_the_row() {
        let sessions = tempfile::TempDir::new().unwrap();
        let mut app = app_with_picker(&[("s1", "viejo")]);
        app.session_picker_start_rename();
        match app.modal.as_mut() {
            Some(AppModal::SessionPicker(modal)) => {
                modal.renaming = Some(SessionRename {
                    session_id: "s1".into(),
                    input: "  Nuevo título  ".into(),
                })
            }
            _ => unreachable!(),
        }

        let (kind, message) = app
            .session_picker_confirm_rename_in(sessions.path())
            .expect("Enter answers");
        assert_eq!(kind, ToastKind::Success, "{message}");
        assert!(
            blazer_core::session_has_locked_title(sessions.path(), "s1"),
            "the title is on disk, locked against the auto-namer"
        );
        assert_eq!(row_title(&app, "s1").as_deref(), Some("Nuevo título"));
        assert!(renaming(&app).is_none(), "the field closes after saving");
    }

    /// Esc throws the title away: nothing on disk, the row as it was, and the
    /// picker still open.
    #[test]
    fn esc_drops_the_title_and_leaves_the_row_alone() {
        let mut app = app_with_picker(&[("s1", "viejo")]);
        app.session_picker_start_rename();
        app.update_session_picker_filter(Some('X'), false);

        assert!(app.session_picker_cancel_rename());
        assert!(renaming(&app).is_none());
        assert_eq!(row_title(&app, "s1").as_deref(), Some("viejo"));
        assert!(
            app.modal.is_some(),
            "Esc on the field is not Esc on the picker"
        );
    }

    /// A copy of another computer's session keeps its title there: renaming the
    /// copy here would say something the session itself does not say.
    #[test]
    fn a_remote_copy_is_not_renamed_from_here() {
        let mut app = app_with_picker(&[("workstation", "La de la workstation")]);
        app.remote_copies = vec![RemoteCopyRow {
            id: "workstation".into(),
            title: Some("La de la workstation".into()),
            machine: "workstation".into(),
            install_id: "inst-workstation".into(),
            uploaded_at: None,
            workspace: "/home/user/proyectos/blazer".into(),
            connected: false,
        }];

        let (kind, message) = app.session_picker_start_rename().expect("a refusal");
        assert_eq!(kind, ToastKind::Warning);
        assert!(!message.is_empty());
        assert!(renaming(&app).is_none(), "no field opens on that row");
    }

    /// A blank title would leave a row nobody can find; it is refused and the
    /// field closes rather than swallowing the next keystroke.
    #[test]
    fn an_empty_title_is_refused() {
        let sessions = tempfile::TempDir::new().unwrap();
        let mut app = app_with_picker(&[("s1", "viejo")]);
        app.session_picker_start_rename();
        match app.modal.as_mut() {
            Some(AppModal::SessionPicker(modal)) => {
                modal.renaming = Some(SessionRename {
                    session_id: "s1".into(),
                    input: "   ".into(),
                })
            }
            _ => unreachable!(),
        }

        let (kind, _) = app
            .session_picker_confirm_rename_in(sessions.path())
            .expect("Enter answers");
        assert_eq!(kind, ToastKind::Warning);
        assert_eq!(row_title(&app, "s1").as_deref(), Some("viejo"));
        assert!(!blazer_core::session_has_locked_title(
            sessions.path(),
            "s1"
        ));
        assert!(renaming(&app).is_none());
    }

    /// Ctrl+D with a title being typed closes the field instead of arming a
    /// delete on the row the person was editing.
    #[test]
    fn ctrl_d_on_a_row_being_renamed_only_closes_the_field() {
        let mut app = app_with_picker(&[("s1", "viejo")]);
        app.session_picker_start_rename();
        assert!(app.session_picker_delete().is_none());
        match app.modal.as_ref() {
            Some(AppModal::SessionPicker(modal)) => {
                assert!(modal.renaming.is_none());
                assert_eq!(modal.pending_delete, None, "nothing was armed");
            }
            _ => unreachable!(),
        }
    }

    /// The new title reaches the panel that is open on that session.
    #[test]
    fn the_open_session_panel_shows_the_new_title() {
        let sessions = tempfile::TempDir::new().unwrap();
        let mut app = app_with_picker(&[("s1", "viejo")]);
        let mut state = TuiSessionState::new("s1".into());
        state.session = Some(entry("s1", "viejo"));
        app.sessions.insert("s1".into(), state);

        app.session_picker_start_rename();
        match app.modal.as_mut() {
            Some(AppModal::SessionPicker(modal)) => {
                modal.renaming = Some(SessionRename {
                    session_id: "s1".into(),
                    input: "Renombrada".into(),
                })
            }
            _ => unreachable!(),
        }
        app.session_picker_confirm_rename_in(sessions.path());

        assert_eq!(
            app.sessions["s1"]
                .session
                .as_ref()
                .and_then(|session| session.title.as_deref()),
            Some("Renombrada"),
            "the panel's header reads the session title, so it follows at once"
        );
    }

    /// The session on screen is renamed from the picker like any other row:
    /// Ctrl+R on it, Enter, and the conversation being read carries the new
    /// title. `/rename` is gone, so this is the way to rename the one you are
    /// in (03-12).
    #[test]
    fn the_session_on_screen_is_renamed_from_the_picker() {
        let sessions = tempfile::TempDir::new().unwrap();
        let mut app = app_with_picker(&[("s1", "viejo")]);
        let mut state = TuiSessionState::new("s1".into());
        state.session = Some(entry("s1", "viejo"));
        app.sessions.insert("s1".into(), state);
        app.active_session_id = Some("s1".into());

        assert!(app.session_picker_start_rename().is_none());
        match app.modal.as_mut() {
            Some(AppModal::SessionPicker(modal)) => modal.renaming = Some(SessionRename {
                session_id: "s1".into(),
                input: "La de ahora".into(),
            }),
            _ => unreachable!(),
        }

        let (kind, message) = app
            .session_picker_confirm_rename_in(sessions.path())
            .expect("Enter answers");
        assert_eq!(kind, ToastKind::Success, "{message}");
        assert_eq!(
            app.active_session()
                .and_then(|state| state.session.as_ref())
                .and_then(|session| session.title.clone()),
            Some("La de ahora".to_string()),
            "the conversation on screen reads the new title"
        );
        assert_eq!(row_title(&app, "s1").as_deref(), Some("La de ahora"));
    }

    /// The row is renamed by the id the session lives under on disk, never by
    /// the panel key: `/new` keeps the key on the conversation before, so
    /// keying this write by the key renamed a session that was not on screen
    /// (11-11). The picker carries the entry's id, and that is what it writes.
    #[test]
    fn the_picker_renames_by_the_disk_id_and_not_by_the_panel_key() {
        let sessions = tempfile::TempDir::new().unwrap();
        let mut app = app_with_picker(&[("disco-1", "viejo")]);
        let mut state = TuiSessionState::new("panel-1".into());
        state.session = Some(entry("disco-1", "viejo"));
        app.sessions.insert("panel-1".into(), state);
        app.active_session_id = Some("panel-1".into());

        assert!(app.session_picker_start_rename().is_none());
        match app.modal.as_mut() {
            Some(AppModal::SessionPicker(modal)) => modal.renaming = Some(SessionRename {
                session_id: "disco-1".into(),
                input: "Nuevo titulo".into(),
            }),
            _ => unreachable!(),
        }

        app.session_picker_confirm_rename_in(sessions.path());
        assert!(
            blazer_core::session_has_locked_title(sessions.path(), "disco-1"),
            "the title is in the transcript of the disk id"
        );
        assert!(
            !blazer_core::session_has_locked_title(sessions.path(), "panel-1"),
            "nothing is written under the panel key"
        );
        assert_eq!(
            app.sessions["panel-1"]
                .session
                .as_ref()
                .and_then(|session| session.title.as_deref()),
            Some("Nuevo titulo"),
            "the header shows the new title"
        );
    }

    /// The picker's footer is where the key is learnt: `Ctrl+R renombrar`, in
    /// the language the interface is in, and said once — the catalogue entry
    /// carried the key inside the label as well.
    #[test]
    fn the_picker_footer_names_the_rename_key() {
        use ratatui::{backend::TestBackend, Terminal};

        for (lang, word) in [
            (crate::tui::i18n::lang_es(), "renombrar"),
            (crate::tui::i18n::lang_en(), "rename"),
        ] {
            let mut app = app_with_picker(&[("s1", "viejo")]);
            app.lang = lang;
            let theme = crate::tui::theme::Theme::default();
            let mut terminal = Terminal::new(TestBackend::new(160, 30)).unwrap();
            terminal
                .draw(|frame| {
                    crate::tui::modals::render_session_picker_modal(frame, &mut app, &theme)
                })
                .unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(
                screen.contains(&format!("Ctrl+R {word}")),
                "the footer does not offer renaming in {word}:\n{screen}"
            );
            assert!(
                !screen.contains("Ctrl+R Ctrl+R"),
                "the key is said twice:\n{screen}"
            );
        }
    }

    /// The row is drawn as a field, and the key line swaps to the two keys
    /// that end the edit: nobody has to remember Ctrl+R to find out about it.
    #[test]
    fn the_modal_draws_the_field_and_its_keys() {
        use ratatui::{backend::TestBackend, Terminal};

        let mut app = app_with_picker(&[("s1", "viejo"), ("s2", "otra")]);
        app.lang = crate::tui::i18n::lang_es();
        app.session_picker_start_rename();
        match app.modal.as_mut() {
            Some(AppModal::SessionPicker(modal)) => {
                modal.renaming = Some(SessionRename {
                    session_id: "s1".into(),
                    input: "Nuevo título".into(),
                })
            }
            _ => unreachable!(),
        }

        let theme = crate::tui::theme::Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
        terminal
            .draw(|frame| crate::tui::modals::render_session_picker_modal(frame, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("✎"), "no field marker:\n{screen}");
        assert!(
            screen.contains("Nuevo título"),
            "the typed title is not in the row:\n{screen}"
        );
        assert!(
            screen.contains("Enter") && screen.contains("guardar"),
            "the key line does not offer Enter to save:\n{screen}"
        );
        assert!(
            screen.contains("Esc") && screen.contains("cancelar"),
            "the key line does not offer Esc to cancel:\n{screen}"
        );
        assert!(
            !screen.contains("aplazar"),
            "sanity: the screen is the picker"
        );
    }
}

#[cfg(test)]
mod mcp_agent_tests {
    use super::*;
    use crate::tui::modals::AppModal;
    use crate::tui::test_env::HomeGuard;

    fn entry(id: &str, title: &str, origin: Option<&str>) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: Some(title.to_string()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: origin.map(str::to_string),
            created_at: "2026-11-18T10:00:00Z".to_string(),
            last_updated: "2026-11-18T10:00:00Z".to_string(),
        }
    }

    /// `/sessions` in a project where `blazer mcp` started an agent: the row
    /// is the person's conversation, the agent is not in the list, and the
    /// subtitle says where it went. Drawn, in both languages, because this is
    /// what the person reads.
    #[test]
    fn the_picker_never_mixes_the_mcps_agents_with_the_persons_conversations() {
        use ratatui::{backend::TestBackend, Terminal};

        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let index = vec![
            entry("persona", "Mi conversacion", None),
            entry("agente", "Encargo del MCP", Some(blazer_core::MCP_ORIGIN)),
        ];
        std::fs::write(dir.join("index.json"), serde_json::to_string(&index).unwrap()).unwrap();

        for (lang, apart) in [
            (crate::tui::i18n::lang_es(), "aparte"),
            (crate::tui::i18n::lang_en(), "apart"),
        ] {
            let mut app = App::default();
            app.lang = lang;
            assert!(
                app.open_session_picker().is_empty(),
                "the picker opens on a project with one agent and one conversation"
            );

            let modal = match app.modal.as_ref() {
                Some(AppModal::SessionPicker(modal)) => modal,
                _ => panic!("no session picker"),
            };
            let ids: Vec<&str> = modal.entries.iter().map(|row| row.id.as_str()).collect();
            assert_eq!(ids, ["persona"], "only the person's row is listed");
            assert!(
                modal.subtitle.contains('1'),
                "the subtitle counts the one row that is listed: {}",
                modal.subtitle
            );
            assert!(
                modal.subtitle.contains(apart),
                "the subtitle does not say the MCP agent is kept apart: {}",
                modal.subtitle
            );

            let theme = crate::tui::theme::Theme::default();
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal
                .draw(|frame| {
                    crate::tui::modals::render_session_picker_modal(frame, &mut app, &theme)
                })
                .unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(
                screen.contains("Mi conversacion"),
                "the person's conversation is missing:\n{screen}"
            );
            assert!(
                !screen.contains("Encargo del MCP"),
                "an MCP agent is drawn among the conversations:\n{screen}"
            );
            assert!(
                screen.contains(apart),
                "the screen does not say the agent is apart:\n{screen}"
            );
        }
    }

    /// A project where every session came from the MCP has no conversation to
    /// list, and saying "no saved sessions" alone would deny what is on disk:
    /// the answer names them and the tool that shows them.
    #[test]
    fn a_project_with_only_mcp_agents_says_where_they_are() {
        let _home = HomeGuard::new();
        let dir = App::local_sessions_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let index = vec![entry("agente", "Encargo del MCP", Some(blazer_core::MCP_ORIGIN))];
        std::fs::write(dir.join("index.json"), serde_json::to_string(&index).unwrap()).unwrap();

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let message = app.open_session_picker();

        assert!(app.modal.is_none(), "there is no row to open a picker on");
        assert!(
            message.contains("agent_list"),
            "the answer does not say where the agents are: {message}"
        );
        assert!(
            !message.contains("No hay sesiones guardadas. Usa /new"),
            "it claims there is nothing at all: {message}"
        );
    }
}
