//! App-level handlers for the `/agents` modal family.

use super::agents_config_io::{
    append_profile_to_path, builtin_agent_names, config_path, load_profile_full,
    load_profiles_from_path, profile_identifier, profile_name_problem, remove_profile_from_path,
    update_profile_in_path, AgentsConfigError, NameProblem, NewProfile, ProfileEntry,
};
use super::list_filter::{edit_filter, FilterEdit};
use crossterm::event::{KeyCode, KeyModifiers};
use super::modals::{AgentNewModal, AgentsListModal, AppModal};
use super::App;
use crate::tui::i18n;
use blazer_common::llm::load_keyed_provider_catalog;
use std::path::Path;
use unic_langid::LanguageIdentifier;

impl App {
    /// The confirmation modal for `/agents delete <nombre>`, built without
    /// touching disk so the behaviour can be tested. `None` when the profile
    /// does not exist (there is nothing to confirm).
    pub(super) fn agent_delete_confirm_for(
        name: &str,
        profiles: Vec<ProfileEntry>,
    ) -> Option<AppModal> {
        let selected = profiles.iter().position(|profile| profile.name == name)?;
        let mut list = AgentsListModal::new(profiles);
        list.selected = selected;
        Some(AppModal::AgentDeleteConfirm {
            name: name.to_string(),
            return_to: Box::new(list),
        })
    }

    /// `/agents delete <nombre>` no longer removes the profile on the spot:
    /// it opens the same confirmation the list's `d` key uses.
    pub(super) fn confirm_agent_delete(&mut self, name: &str) {
        let path = config_path();
        match load_profiles_from_path(&path) {
            Ok(profiles) => match Self::agent_delete_confirm_for(name, profiles) {
                Some(modal) => {
                    self.modal = Some(modal);
                    self.modal_scroll = 0;
                }
                None => {
                    let message = i18n::t(&self.lang, "agent-delete-not-found", &[("name", &name)])
                        .to_string();
                    self.push_system_message(message);
                }
            },
            Err(e) => self.push_system_message(
                i18n::t(
                    &self.lang,
                    "agent-list-read-failed",
                    &[
                        ("path", &path.display().to_string()),
                        ("error", &e.to_string()),
                    ],
                )
                .to_string(),
            ),
        }
    }

    /// Open the `/agents` list modal. Loads profiles from disk; on parse
    /// failure surfaces the error in the chat and does not open the modal.
    pub(super) fn open_agents_list(&mut self) {
        let path = config_path();
        let profiles = match load_profiles_from_path(&path) {
            Ok(p) => p,
            Err(e) => {
                self.push_system_message(
                    i18n::t(
                        &self.lang,
                        "agent-list-read-failed",
                        &[
                            ("path", &path.display().to_string()),
                            ("error", &e.to_string()),
                        ],
                    )
                    .to_string(),
                );
                return;
            }
        };
        self.modal = Some(AppModal::AgentsList(AgentsListModal::new(profiles)));
        // The shared list's window and the pointer start at the top.
        self.modal_scroll = 0;
    }

    /// Gather the options shared by the create and edit forms: only the
    /// providers a spawned sub_agent/swarm member can actually resolve, never
    /// the full models.dev catalog. Server mode: the server's configured
    /// providers; direct mode: the providers this machine has configured,
    /// including the ones whose key was saved with `/key`.
    ///
    /// The per-provider model list comes from the SAME cached catalogs the
    /// `/model` picker uses (`ServerBackendProviderView.models` /
    /// `DirectProviderCatalogEntry.models` — see `app_model_picker.rs`) rather
    /// than issuing a new fetch. When a provider has no cached models (e.g. a
    /// direct-mode catalog entry that was never refreshed against its API), the
    /// Model field falls back to free text in the modal — it never blocks
    /// profile creation. The effort ladders travel with them, so the Effort
    /// field offers what the chosen model takes.
    fn agent_form_options(&self) -> AgentFormOptions {
        let is_server = self.resolved_connection_mode_snapshot() == "server";
        let server_providers: Vec<(String, Vec<String>)> = self
            .server_backend_state
            .as_ref()
            .map(|state| {
                state
                    .providers
                    .iter()
                    .map(|provider| (provider.id.clone(), provider.models.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let namespaces = blazer_common::auth_lookup_namespaces(
            self.connection_snapshot
                .auth_namespace
                .as_deref()
                .or(Some("tui")),
        );
        // Server mode: the ladder goes with the model, from the same view the
        // providers came from. The local catalogue is only consulted for a
        // profile naming a provider this machine configures.
        let server_efforts: Vec<(String, Vec<(String, Vec<String>)>)> = if is_server {
            self.server_backend_state
                .as_ref()
                .map(|state| {
                    state
                        .providers
                        .iter()
                        .map(|provider| {
                            (
                                provider.id.clone(),
                                provider
                                    .model_effort_values
                                    .iter()
                                    .map(|(model, values)| (model.clone(), values.clone()))
                                    .collect(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let cwd = std::env::current_dir().ok();
        let server_labels: Vec<(String, String)> = if is_server {
            self.server_backend_state
                .as_ref()
                .map(|state| {
                    state
                        .providers
                        .iter()
                        .map(|provider| (provider.id.clone(), provider.label.clone()))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        agent_form_options_for(
            is_server,
            &server_providers,
            &server_labels,
            &server_efforts,
            cwd.as_deref(),
            &namespaces,
        )
    }

    /// The provider the current session runs on — what «(inherit)» inherits.
    /// Server mode: the server's active provider; direct mode: the provider
    /// this TUI dials.
    fn inherited_provider_id(&self) -> Option<String> {
        if self.resolved_connection_mode_snapshot() == "server" {
            self.server_backend_state
                .as_ref()
                .map(|state| state.active_provider_id.clone())
        } else {
            self.connection_snapshot.provider.clone()
        }
    }

    /// Open the create-profile modal. Looks up builtin agent names and
    /// the direct-provider catalog so dropdowns are populated.
    pub(super) fn open_agent_new_from_list(&mut self) {
        let options = self.agent_form_options();
        let inherited = self.inherited_provider_id();
        let mut modal = AgentNewModal::new(
            options.base_options,
            options.provider_options,
            options.models_by_provider,
        )
        .with_effort_ladders(options.effort_ladders)
        .with_inherited_provider(inherited)
        .with_provider_labels(options.provider_labels);
        // The first typed character lands at the end of the field, not in
        // front of what was already there.
        modal.park_cursor();
        self.modal = Some(AppModal::AgentNew(modal));
    }

    /// Open the edit-profile modal for `name`, prefilled from disk (V4).
    /// Reuses `AgentNewModal` in "edit mode": same struct, rendering, and
    /// field-cycling as create — just pre-populated, with Name read-only, and
    /// routed through `update_profile_in_path` on save instead of
    /// `append_profile_to_path`. On read failure, leaves the list modal open
    /// with a status message instead of opening a broken editor.
    pub(super) fn open_agent_edit_from_list(&mut self, name: &str) {
        let path = config_path();
        let existing = match load_profile_full(&path, name) {
            Ok(p) => p,
            Err(e) => {
                if let Some(AppModal::AgentsList(modal)) = self.modal.as_mut() {
                    modal.status = Some(
                        i18n::t(
                            &self.lang,
                            "agent-edit-load-failed",
                            &[("name", &name), ("error", &e.to_string())],
                        )
                        .to_string(),
                    );
                }
                return;
            }
        };
        let options = self.agent_form_options();
        let inherited = self.inherited_provider_id();
        let mut modal = AgentNewModal::new_for_edit(
            options.base_options,
            options.provider_options,
            options.models_by_provider,
            &existing,
        )
        .with_effort_ladders(options.effort_ladders)
        .with_inherited_provider(inherited)
        .with_provider_labels(options.provider_labels);
        modal.park_cursor();
        self.modal = Some(AppModal::AgentNew(modal));
    }

    /// Enter-key equivalent of pressing `[e]` on the currently highlighted
    /// list row. Returns true if there was a selection to act on.
    pub(super) fn open_agent_edit_from_list_selected(&mut self) -> bool {
        let Some(AppModal::AgentsList(modal)) = self.modal.as_ref() else {
            return false;
        };
        let Some(name) = modal.selected_name() else {
            return false;
        };
        self.open_agent_edit_from_list(&name);
        true
    }

    /// Move selection in the list modal. Returns true if consumed.
    pub(super) fn move_agents_list_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::AgentsList(modal)) = self.modal.as_mut() else {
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

    /// Narrow the list with what is being typed, the way every other picker
    /// works. The single-letter actions (`n`, `d`, `e`) keep their meaning only
    /// while nothing has been typed: once a filter is running every letter
    /// belongs to it — otherwise typing a profile called «desktop» would delete
    /// one. Backspace empties the filter and hands the keys back.
    pub(super) fn update_agents_list_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(super::modals::AppModal::AgentsList(modal)) = self.modal.as_mut() else {
            return false;
        };
        let Some(edit) = FilterEdit::from_keys(push, backspace) else {
            return false;
        };
        if modal.filter.is_empty() {
            if let FilterEdit::Push(key) = edit {
                if matches!(key, 'n' | 'N' | 'd' | 'D' | 'e' | 'E') {
                    return false;
                }
            }
        }
        if !edit_filter(&mut modal.filter, edit) {
            return false;
        }
        modal.settle();
        true
    }

    /// Handle an action key inside the agents list. Returns true if handled.
    pub(super) fn agents_list_action(&mut self, key: char) -> bool {
        // Borrow short to decide what to do without holding the borrow.
        let action = {
            let Some(AppModal::AgentsList(modal)) = self.modal.as_ref() else {
                return false;
            };
            match key {
                'n' | 'N' => Some(ListAction::New),
                'd' | 'D' => modal.selected_name().map(ListAction::DeleteConfirm),
                'e' | 'E' => modal.selected_name().map(ListAction::Edit),
                _ => None,
            }
        };
        match action {
            Some(ListAction::New) => {
                self.open_agent_new_from_list();
                true
            }
            Some(ListAction::DeleteConfirm(name)) => {
                if let Some(AppModal::AgentsList(modal)) = self.modal.take() {
                    self.modal = Some(AppModal::AgentDeleteConfirm {
                        name,
                        return_to: Box::new(modal),
                    });
                }
                true
            }
            Some(ListAction::Edit(name)) => {
                self.open_agent_edit_from_list(&name);
                true
            }
            None => false,
        }
    }

    /// Confirm Y at the delete confirmation modal. Returns true if the
    /// action was consumed.
    pub(super) fn agent_delete_confirm(&mut self) -> bool {
        let (name, return_to) = match self.modal.take() {
            Some(AppModal::AgentDeleteConfirm { name, return_to }) => (name, *return_to),
            other => {
                // Put it back if it was something else.
                self.modal = other;
                return false;
            }
        };
        let path = config_path();
        match remove_profile_from_path(&path, &name) {
            Ok(()) => {
                // Reload the list to reflect the deletion.
                let profiles = load_profiles_from_path(&path).unwrap_or_default();
                let mut list = AgentsListModal::new(profiles);
                let message = i18n::t(&self.lang, "agent-deleted", &[("name", &name)]).to_string();
                list.status = Some(message.clone());
                // Preserve selection if possible.
                if list.profiles.is_empty() {
                    list.selected = 0;
                } else {
                    list.selected = return_to.selected.min(list.profiles.len() - 1);
                }
                self.modal = Some(AppModal::AgentsList(list));
                self.toasts
                    .push(crate::tui::toast::ToastKind::Success, "Blazer", message);
            }
            Err(e) => {
                let mut list = return_to;
                let message = i18n::t(
                    &self.lang,
                    "agent-delete-failed",
                    &[("error", &e.to_string())],
                )
                .to_string();
                list.status = Some(message.clone());
                self.modal = Some(AppModal::AgentsList(list));
                self.toasts
                    .push(crate::tui::toast::ToastKind::Error, "Blazer", message);
            }
        }
        true
    }

    /// Cancel from the delete confirmation. Returns true if handled.
    ///
    /// The check comes first, on a borrow: taking the modal before knowing it
    /// is this one destroyed whatever modal was open (encargo 270, 4 — Esc on
    /// a picker closed it here, before `close_modal` ever saw it).
    pub(super) fn agent_delete_cancel(&mut self) -> bool {
        if !matches!(self.modal, Some(AppModal::AgentDeleteConfirm { .. })) {
            return false;
        }
        let Some(AppModal::AgentDeleteConfirm { return_to, .. }) = self.modal.take() else {
            return false;
        };
        self.modal = Some(AppModal::AgentsList(*return_to));
        true
    }

    /// Validate the form and persist. On success, transitions back to the
    /// list modal with a status message. On failure, stores an error on
    /// the modal and leaves it open. Returns true when handled.
    ///
    /// Handles both create (`modal.editing == None`, writes via
    /// `append_profile_to_path`) and edit (`modal.editing == Some(original
    /// name)`, writes via `update_profile_in_path`) — V4 repurposes the same
    /// form and save path for both, differing only in which name-collision
    /// check and which disk-write function applies.
    pub(super) fn agent_new_save(&mut self) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        let editing = modal.editing.clone();
        // Pull values out into owned types.
        let display_name = modal.name.trim().to_string();
        // The section key: derived from what the person wrote for a new
        // profile; an existing one keeps the key it has, so editing never
        // silently renames `oracle_deepseek` into `oracle-deepseek`.
        let name = match editing.as_deref() {
            Some(original) => original.to_string(),
            None => profile_identifier(&display_name),
        };
        let display_name = (display_name != name).then_some(display_name);
        let base = modal.selected_base().unwrap_or_default();
        let provider = modal.selected_provider().map(str::to_string);
        let model = modal.selected_model();
        let description = if modal.description.trim().is_empty() {
            None
        } else {
            Some(modal.description.trim().to_string())
        };
        let system_prompt = if modal.system_prompt.trim().is_empty() {
            None
        } else {
            Some(modal.system_prompt.clone())
        };
        let max_iterations: Option<usize> = if modal.max_iterations.trim().is_empty() {
            None
        } else {
            match modal.max_iterations.parse::<usize>() {
                Ok(n) if n > 0 => Some(n),
                Ok(_) => {
                    modal.error = Some(
                        i18n::t_simple(&self.lang, "agent-max-iterations-invalid").to_string(),
                    );
                    return true;
                }
                Err(_) => {
                    modal.error = Some(
                        i18n::t_simple(&self.lang, "agent-max-iterations-invalid").to_string(),
                    );
                    return true;
                }
            }
        };

        // Validate first using the existing profiles on disk. In edit mode the
        // profile being edited is excluded from the collision check so saving
        // without renaming (name field is read-only in edit mode) doesn't
        // reject itself as "already exists".
        let path = config_path();
        let existing_names = load_profiles_from_path(&path)
            .map(|v| v.into_iter().map(|p| p.name).collect::<Vec<_>>())
            .unwrap_or_default();
        let existing_names: Vec<String> = match editing.as_deref() {
            Some(orig) => existing_names
                .into_iter()
                .filter(|name| name != orig)
                .collect(),
            None => existing_names,
        };
        if let Some(problem) = profile_name_problem(&name, &existing_names) {
            modal.error = Some(localized_name_error(&self.lang, problem, &name));
            return true;
        }
        if base.trim().is_empty() {
            modal.error =
                Some(i18n::t_simple(&self.lang, "agent-error-base-required").to_string());
            return true;
        }
        if !builtin_agent_names().iter().any(|n| n == &base)
            && modal.base_extra.as_deref() != Some(base.as_str())
        {
            modal.error = Some(
                i18n::t(
                    &self.lang,
                    "agent-error-base-not-found",
                    &[("base", &base)],
                )
                .to_string(),
            );
            return true;
        }
        // The provider must exist in the runtime that will launch the
        // profile — the same list the form offered, not the world catalogue.
        if let Some(provider) = provider.as_deref() {
            if let Some(message) = provider_runtime_error(
                &self.lang,
                provider,
                &modal.runtime_provider_options,
            ) {
                modal.error = Some(message);
                return true;
            }
        }

        let reasoning_effort = modal.selected_effort();
        let new = NewProfile {
            name: name.clone(),
            display_name: display_name.clone(),
            base,
            provider,
            model,
            description,
            system_prompt,
            max_iterations,
            reasoning_effort,
        };
        let write_result = match editing.as_deref() {
            Some(orig) => update_profile_in_path(&path, orig, &new),
            None => append_profile_to_path(&path, &new),
        };
        match write_result {
            Ok(()) => {
                // Build the post-save list modal and message.
                let profiles = load_profiles_from_path(&path).unwrap_or_default();
                let selected = profiles.iter().position(|p| p.name == name).unwrap_or(0);
                let mut list = AgentsListModal::new(profiles);
                list.selected = selected;
                let status_key = if editing.is_some() {
                    "agent-updated"
                } else {
                    "agent-created"
                };
                let message = i18n::t(
                    &self.lang,
                    status_key,
                    &[
                        ("name", &display_name.as_deref().unwrap_or(&name)),
                        ("path", &path.display().to_string()),
                    ],
                )
                .to_string();
                list.status = Some(message.clone());
                self.modal = Some(AppModal::AgentsList(list));
                self.toasts
                    .push(crate::tui::toast::ToastKind::Success, "Blazer", message);
                true
            }
            Err(AgentsConfigError::Validation(msg)) => {
                if let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() {
                    modal.error = Some(msg);
                }
                true
            }
            Err(e) => {
                let message = i18n::t(
                    &self.lang,
                    "agent-write-failed",
                    &[("error", &e.to_string())],
                )
                .to_string();
                if let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() {
                    modal.error = Some(message.clone());
                }
                self.toasts
                    .push(crate::tui::toast::ToastKind::Error, "Blazer", message);
                true
            }
        }
    }

    /// Handle Tab/Shift+Tab cycling inside the new modal. Returns true if consumed.
    pub(super) fn agent_new_cycle_field(&mut self, reverse: bool) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        if reverse {
            modal.focus_prev();
        } else {
            modal.focus_next();
        }
        true
    }

    /// Cycle dropdown value with arrow keys. Returns true if consumed.
    pub(super) fn agent_new_cycle_dropdown(&mut self, delta: isize) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.cycle_dropdown(delta)
    }

    /// The cursor keys, for the field being typed in: ←/→, Ctrl+←/→ by word,
    /// Inicio/Fin, and Delete. Returns true when the form took the key, so the
    /// arm below does not treat it as a move in the picker behind the form.
    ///
    /// Nothing here did anything before: the form only appended and popped, so
    /// the cursor was wherever the end of the string happened to be and a typo
    /// in the middle could not be reached (2026-12-03).
    pub(super) fn agent_new_cursor_key(
        &mut self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        match code {
            KeyCode::Left if modifiers.contains(KeyModifiers::CONTROL) => modal.cursor_word_left(),
            KeyCode::Right if modifiers.contains(KeyModifiers::CONTROL) => {
                modal.cursor_word_right()
            }
            KeyCode::Left => modal.cursor_left(),
            KeyCode::Right => modal.cursor_right(),
            KeyCode::Home => modal.cursor_home(),
            KeyCode::End => modal.cursor_end(),
            KeyCode::Delete => modal.delete_forward(),
            _ => false,
        }
    }

    /// Route a typed character into the focused field. Returns true if consumed.
    pub(super) fn agent_new_type_char(&mut self, c: char) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.type_char(c);
        modal.error = None;
        true
    }

    /// Text pasted while the agents list is open: the filter, as one line.
    /// A paste is never the single-letter action keys — those are keys, and
    /// nobody presses `d` by pasting a name.
    pub(super) fn agents_list_paste_text(&mut self, text: &str) -> bool {
        let Some(super::modals::AppModal::AgentsList(modal)) = self.modal.as_mut() else {
            return false;
        };
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        modal.filter.push_str(&text);
        modal.settle();
        true
    }

    /// Text pasted into the focused field of the new-profile form.
    pub(super) fn agent_new_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.paste_text(text);
        modal.error = None;
        true
    }

    /// Backspace in the focused field. Returns true if consumed.
    pub(super) fn agent_new_backspace(&mut self) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.backspace();
        modal.error = None;
        true
    }

    /// ↑/↓ in the profile form: on a selector they walk what the filter left.
    /// Returns true when the form took the key, so the arrows do not also
    /// scroll the conversation behind it.
    pub(super) fn agent_new_move_highlight(&mut self, delta: isize) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.move_highlight(delta)
    }

    /// Enter in the profile form: take the option the highlight is on, when
    /// there is one to take. False means nothing was pending, so Enter goes on
    /// to save the form as it always did.
    pub(super) fn agent_new_commit_highlight(&mut self) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.commit_highlight()
    }

    /// Esc with something typed in a selector: unwind the filter and keep the
    /// form open. True when there was a filter to drop.
    pub(super) fn agent_new_clear_filter(&mut self) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.clear_filter()
    }
}

/// The reason a profile identifier is unusable, said in the user's language.
/// The identifier is shown rather than the raw text typed: it is what the
/// collision message and the TOML file both name.
fn localized_name_error(lang: &LanguageIdentifier, problem: NameProblem, name: &str) -> String {
    let key = match problem {
        NameProblem::Empty => "agent-error-name-required",
        NameProblem::Format => "agent-error-name-format",
        NameProblem::Builtin => "agent-error-name-collision",
        NameProblem::Exists => "agent-error-name-exists",
    };
    i18n::t(lang, key, &[("name", &name)]).to_string()
}

/// What the create/edit form is filled from: the bases this build has, the
/// providers the runtime will accept, their models, and the effort levels each
/// model declares.
struct AgentFormOptions {
    base_options: Vec<String>,
    provider_options: Vec<String>,
    /// Provider id -> the name the Proveedores screen shows for it, so the
    /// form can name it the same way and the filter find it by either.
    provider_labels: Vec<(String, String)>,
    models_by_provider: Vec<(String, Vec<String>)>,
    effort_ladders: Vec<(String, Vec<(String, Vec<String>)>)>,
}

/// Gather the create/edit form's options for one runtime.
///
/// Server mode: the providers the server itself has configured — the runtime
/// that will launch the profile. Direct mode: the providers this machine has
/// actually configured — a providers file, a key in the entry, or a key saved
/// with `/key` (see `load_keyed_provider_catalog`) — never the whole models.dev
/// catalogue.
fn agent_form_options_for(
    is_server: bool,
    server_providers: &[(String, Vec<String>)],
    server_provider_labels: &[(String, String)],
    server_efforts: &[(String, Vec<(String, Vec<String>)>)],
    anchor: Option<&Path>,
    auth_namespaces: &[String],
) -> AgentFormOptions {
    let mut base_options = builtin_agent_names();
    base_options.sort();

    let (provider_options, provider_labels, models_by_provider) = if is_server {
        (
            server_providers
                .iter()
                .map(|(id, _)| id.clone())
                .collect(),
            server_provider_labels.to_vec(),
            server_providers.to_vec(),
        )
    } else {
        let configured = load_keyed_provider_catalog(anchor, auth_namespaces);
        (
            configured.iter().map(|entry| entry.id.clone()).collect(),
            configured
                .iter()
                .filter_map(|entry| {
                    let label = entry.label.as_deref()?.trim();
                    (!label.is_empty()).then(|| (entry.id.clone(), label.to_string()))
                })
                .collect(),
            configured
                .iter()
                .map(|entry| (entry.id.clone(), entry.models.clone()))
                .collect(),
        )
    };
    AgentFormOptions {
        effort_ladders: if is_server {
            server_efforts.to_vec()
        } else {
            effort_ladders_for(&models_by_provider, anchor)
        },
        base_options,
        provider_options,
        provider_labels,
        models_by_provider,
    }
}

/// The effort levels each offered model declares in the catalogue, read in one
/// pass over the shared catalogue so the form can answer per model without
/// reloading it. A model with no entry here gets the generic levels instead.
fn effort_ladders_for(
    models_by_provider: &[(String, Vec<String>)],
    anchor: Option<&Path>,
) -> Vec<(String, Vec<(String, Vec<String>)>)> {
    let catalog = blazer_common::llm::load_direct_provider_catalog_shared(anchor);
    models_by_provider
        .iter()
        .map(|(provider, models)| {
            let entry = catalog
                .iter()
                .find(|entry| &entry.id == provider);
            let ladders = models
                .iter()
                .filter_map(|model| {
                    let values =
                        blazer_common::llm::effort_ladder_of(entry?, model)?;
                    Some((model.clone(), values))
                })
                .collect();
            (provider.clone(), ladders)
        })
        .collect()
}

/// Why `provider` cannot be used by this runtime, naming the ones it does
/// have. `None` when the runtime has it.
fn provider_runtime_error(
    lang: &LanguageIdentifier,
    provider: &str,
    available: &[String],
) -> Option<String> {
    if available.iter().any(|id| id == provider) {
        return None;
    }
    let listed = if available.is_empty() {
        i18n::t_simple(lang, "agent-form-none").to_string()
    } else {
        available.join(", ")
    };
    Some(
        i18n::t(
            lang,
            "agent-error-provider-not-in-runtime",
            &[("provider", &provider), ("available", &listed)],
        )
        .to_string(),
    )
}

enum ListAction {
    New,
    DeleteConfirm(String),
    Edit(String),
}

#[cfg(test)]
mod tests {
    use super::super::agents_config_io::{
        append_profile_to_path, load_profiles_from_path, NewProfile,
    };
    use super::super::agents_config_io::NameProblem;
    use super::super::modals::{AgentFormField, AgentNewModal, AgentsListModal, AppModal};
    use crossterm::event::{KeyCode, KeyModifiers};
    use tempfile::tempdir;

    fn profile(name: &str) -> super::super::agents_config_io::ProfileEntry {
        super::super::agents_config_io::ProfileEntry {
            name: name.to_string(),
            display_name: None,
            base: "base".into(),
            provider: None,
            model: None,
            description: None,
        }
    }

    /// `/agents delete <nombre>` asks first. The command hands the same
    /// confirmation the list's `d` key opens, with the row preselected.
    #[test]
    fn deleting_a_profile_opens_a_confirmation_with_it_selected() {
        let profiles = vec![profile("uno"), profile("dos"), profile("tres")];
        let modal = super::App::agent_delete_confirm_for("dos", profiles).expect("profile exists");
        match modal {
            super::AppModal::AgentDeleteConfirm { name, return_to } => {
                assert_eq!(name, "dos");
                assert_eq!(return_to.selected, 1);
                assert_eq!(return_to.selected_name().as_deref(), Some("dos"));
            }
            _ => panic!("expected the delete confirmation modal"),
        }
    }

    #[test]
    fn deleting_a_profile_that_does_not_exist_does_not_confirm_anything() {
        let profiles = vec![profile("uno")];
        assert!(super::App::agent_delete_confirm_for("nadie", profiles).is_none());
    }

    #[test]
    fn an_existing_identifier_is_said_in_spanish() {
        let message =
            super::localized_name_error(&crate::tui::i18n::lang_es(), NameProblem::Exists, "barato-multiusos");
        assert_eq!(
            message,
            "Ya existe un perfil con el identificador 'barato-multiusos'"
        );
    }

    fn draw_agent_new_sized(app: &mut super::App, width: u16, height: u16) -> String {
        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| crate::tui::modals::render_agent_new_modal(f, app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn draw_agent_new(app: &mut super::App) -> String {
        draw_agent_new_sized(app, 90, 40)
    }

    fn agent_form_app(field: super::super::modals::AgentFormField) -> super::App {
        let mut app = super::App::default();
        app.lang = crate::tui::i18n::lang_es();
        let mut modal = AgentNewModal::new(
            vec!["plan".into()],
            vec!["opencode-go".into()],
            vec![("opencode-go".into(), vec!["deepseek-v4.1-flash".into()])],
        );
        modal.focused_field = field;
        app.modal = Some(super::super::modals::AppModal::AgentNew(modal));
        app
    }

    /// The box used to take 80% of the screen whatever the form held, which in
    /// a tall terminal drew a full-height frame with a hole under the last
    /// field. It is now as tall as its eight fields, the help line and the
    /// three-line footer — plus the two borders.
    #[test]
    fn the_box_is_as_tall_as_the_form() {
        let mut app = agent_form_app(super::super::modals::AgentFormField::Name);
        draw_agent_new_sized(&mut app, 90, 60);
        let area = app.modal_rendered_area.expect("the modal records its box");
        // 7 fields of 3 rows + the system prompt's 5 + help 2 + footer 3.
        assert_eq!(area.height, 26 + 5 + 2, "content plus its two borders");
        assert!(
            area.height < 60 * 80 / 100,
            "and well short of the share it used to take: {}",
            area.height
        );
    }

    /// The keys footer ran past the box: 70 characters in a box that is 70% of
    /// the terminal, so at 90 columns the Spanish one lost its tail. It now
    /// takes three lines, and every one of them has to read whole in an
    /// 80-column terminal, in both languages.
    #[test]
    fn the_keys_footer_fits_in_eighty_columns() {
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            let mut app = agent_form_app(super::super::modals::AgentFormField::Name);
            app.lang = lang.clone();
            let screen = draw_agent_new_sized(&mut app, 80, 40);
            for key in [
                "agent-form-footer-nav",
                "agent-form-footer-pick",
                "agent-form-footer-save",
            ] {
                let line = crate::tui::i18n::t_simple(&lang, key).to_string();
                assert!(
                    screen.contains(&line),
                    "{lang}: {key} is cut at 80 columns:\n{screen}"
                );
            }
        }
    }

    /// «Prompt de sistema» gave no clue about what belongs in it. The field's
    /// own line says it, in the language of the TUI, while it has the focus.
    #[test]
    fn the_system_prompt_says_what_belongs_in_it() {
        let mut app = agent_form_app(super::super::modals::AgentFormField::SystemPrompt);
        let screen = draw_agent_new_sized(&mut app, 100, 60);
        assert!(
            screen.contains("Instrucciones extra que este perfil añade al agente"),
            "the help line is there:\n{screen}"
        );

        app.lang = crate::tui::i18n::lang_en();
        let screen = draw_agent_new_sized(&mut app, 100, 60);
        assert!(
            screen.contains("Extra instructions this profile adds to the agent"),
            "and it speaks English too:\n{screen}"
        );
    }

    /// A short terminal keeps the whole form reachable: the field with the
    /// focus is never the one that falls off the screen, and the help line
    /// says which way the rest is.
    #[test]
    fn a_short_terminal_scrolls_the_form_under_the_focus() {
        let mut app = agent_form_app(super::super::modals::AgentFormField::MaxIterations);
        let screen = draw_agent_new_sized(&mut app, 100, 20);
        assert!(
            screen.contains("Máximo de iteraciones"),
            "the focused field is on screen:\n{screen}"
        );
        assert!(
            !screen.contains("Nombre (obligatorio)"),
            "the fields above scrolled away, not cut in half:\n{screen}"
        );
        assert!(
            screen.contains("↑"),
            "and the help line points at what is above:\n{screen}"
        );
        assert!(
            screen.contains("[Tab] siguiente"),
            "the keys stay put at the bottom:\n{screen}"
        );
    }

    /// Nothing disappears for want of width either: a narrower terminal
    /// re-wraps the help instead of cutting its example off.
    #[test]
    fn the_help_line_wraps_instead_of_being_cut() {
        let mut app = agent_form_app(super::super::modals::AgentFormField::SystemPrompt);
        let screen = draw_agent_new_sized(&mut app, 70, 40);
        assert!(
            screen.contains("contesta siempre corto"),
            "the whole example fits, wrapped:\n{screen}"
        );
    }

    /// The form was entirely in English in a Spanish TUI: title, every field
    /// label and the footer. The words now come from the locale files.
    #[test]
    fn the_create_form_is_in_spanish() {
        let mut app = super::App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.modal = Some(super::super::modals::AppModal::AgentNew(
            AgentNewModal::new(
                vec!["plan".into()],
                vec!["opencode-go".into()],
                vec![("opencode-go".into(), vec!["deepseek-v4.1-flash".into()])],
            ),
        ));
        let screen = draw_agent_new(&mut app);
        for expected in [
            "Nuevo perfil de agente",
            "Nombre (obligatorio)",
            "Base (obligatorio)",
            "Proveedor (opcional)",
            "Modelo (opcional",
            "Descripción (opcional)",
            "Prompt de sistema (opcional)",
            "Esfuerzo de razonamiento",
            "Máximo de iteraciones",
            "[Tab] siguiente",
        ] {
            assert!(
                screen.contains(expected),
                "the create form is missing {expected:?} in Spanish:\n{screen}"
            );
        }
    }

    /// With «Provider: (inherit)» the Model field must offer the models of
    /// the provider the session is on, not announce that it knows none.
    #[test]
    fn the_inherited_provider_offers_its_models() {
        let models = vec![
            (
                "opencode-go".to_string(),
                vec!["deepseek-v4.1-flash".to_string()],
            ),
            ("minimax".to_string(), vec!["m2".to_string()]),
        ];
        let mut m = AgentNewModal::new(
            vec!["plan".into()],
            vec!["opencode-go".into(), "minimax".into()],
            models,
        )
        .with_inherited_provider(Some("opencode-go".into()));
        assert_eq!(m.provider_index, 0, "(inherit) is the first entry");
        assert!(
            m.model_is_dropdown_mode(),
            "the inherited provider has a known list, so Model is a dropdown"
        );
        assert_eq!(
            m.current_model_options(),
            vec![
                "(inherit)".to_string(),
                "deepseek-v4.1-flash".to_string()
            ]
        );
        m.model_index = 1;
        assert_eq!(m.selected_model().as_deref(), Some("deepseek-v4.1-flash"));
    }

    /// A profile is launched by the runtime the session is on. Offering a
    /// local provider while in server mode created a profile whose two
    /// members died at birth ("provider 'opencode-go' is not available to the
    /// parent runtime"). The mismatch is now reported when the profile is
    /// created, naming the providers that runtime does have.
    #[test]
    fn a_provider_this_runtime_lacks_is_reported_with_the_ones_it_has() {
        let available = vec!["minimax".to_string(), "local".to_string()];
        let message = super::provider_runtime_error(
            &crate::tui::i18n::lang_es(),
            "opencode-go",
            &available,
        )
        .expect("a provider the runtime lacks is an error");
        assert!(message.contains("opencode-go"), "{message}");
        assert!(message.contains("minimax"), "{message}");
        assert!(message.contains("local"), "{message}");
        assert!(
            super::provider_runtime_error(
                &crate::tui::i18n::lang_es(),
                "minimax",
                &available
            )
            .is_none(),
            "a provider the runtime has must pass"
        );
    }

    /// The real catalogue merged with a single project provider file: the
    /// form offers that one and none of models.dev's 200+. The old filter
    /// (`source == "models.dev"`) matched nothing because the real marker is
    /// `"cloud"`.
    #[test]
    fn the_create_form_offers_only_the_providers_configured_here() {
        let _home_lock = crate::tui::test_env::home_lock();
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-agent-form-providers");
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(
            blazer_dir.join("providers.json"),
            r#"{"providers": [{
                "id": "opencode-go",
                "baseUrl": "https://opencode.example/v1",
                "defaultModel": "deepseek-v4.1-flash",
                "models": ["deepseek-v4.1-flash"]
            }]}"#,
        )
        .unwrap();
        struct HomeGuard(Option<std::ffi::OsString>);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
        let previous_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &dir);
        let _guard = HomeGuard(previous_home);

        let options = super::agent_form_options_for(false, &[], &[], &[], Some(&dir), &[]);
        let (providers, models) = (options.provider_options, options.models_by_provider);
        assert_eq!(
            providers,
            vec!["opencode-go".to_string()],
            "only what this machine configured"
        );
        assert!(
            !providers.iter().any(|id| id == "morph"),
            "morph is in models.dev, not on this machine: {providers:?}"
        );
        assert_eq!(
            models,
            vec![(
                "opencode-go".to_string(),
                vec!["deepseek-v4.1-flash".to_string()]
            )]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A key saved with `/key` lives in the auth store, not in a providers
    /// file. The form asked `load_configured_provider_catalog` alone, which
    /// only counts a providers file or a key in the entry itself, so a
    /// provider configured that way had no catalogue entry in the form: its
    /// Model field fell back to free text (the «sin lista de modelos» of
    /// 17-11) and saving would then refuse the provider as unknown.
    #[test]
    fn a_provider_whose_key_lives_in_the_key_store_offers_its_models() {
        let home = crate::tui::test_env::HomeGuard::new();
        let anchor = home.path().to_path_buf();
        let configured: Vec<String> =
            blazer_common::llm::load_configured_provider_catalog(Some(&anchor))
                .into_iter()
                .map(|entry| entry.id)
                .collect();
        let candidate = blazer_common::llm::load_direct_provider_catalog_shared(Some(&anchor))
            .iter()
            .find(|entry| {
                !configured.contains(&entry.id) && !entry.models.is_empty()
            })
            .cloned()
            .expect("the catalogue knows a provider this machine has not configured");
        blazer_common::auth::store_provider_api_key("tui", &candidate.id, "clave-guardada")
            .expect("the auth store is writable");

        let namespaces = blazer_common::auth_lookup_namespaces(Some("tui"));
        let options = super::agent_form_options_for(false, &[], &[], &[], Some(&anchor), &namespaces);

        assert!(
            options.provider_options.iter().any(|id| id == &candidate.id),
            "a provider with a stored key is configured: {:?}",
            options.provider_options
        );
        assert_eq!(
            options
                .models_by_provider
                .iter()
                .find(|(id, _)| id == &candidate.id)
                .map(|(_, list)| list.clone()),
            Some(candidate.models.clone()),
            "and it brings the models the catalogue lists for it"
        );

        // The symptom seen: the field announced there was no list. With
        // the provider known, it is a selector again.
        let mut app = super::App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.modal = Some(super::super::modals::AppModal::AgentNew(
            AgentNewModal::new(
                options.base_options,
                options.provider_options,
                options.models_by_provider,
            )
            .with_effort_ladders(options.effort_ladders)
            .with_inherited_provider(Some(candidate.id.clone())),
        ));
        let screen = draw_agent_new_sized(&mut app, 120, 60);
        assert!(
            screen.contains("Modelo (opcional) — ←/→ para cambiar"),
            "the model field offers a list:\n{screen}"
        );
        assert!(
            !screen.contains("sin lista de modelos"),
            "and stops saying it knows none:\n{screen}"
        );
    }

    /// The ladders the form offers are the catalogue's own, read through the
    /// same helper `/effort` uses — not a table written in the form.
    ///
    /// The catalogue is built from `HOME` (this machine's `~/.blazer/models.json`
    /// first, the baked snapshot without it), and `HOME` is process-global. The
    /// redirecting tests take `home_lock` to serialize their `set_var`, but this
    /// one read the real home without it, and it reads twice: a redirect landing
    /// between the two took the model it had just picked (from the cache) away
    /// from the second, baked-only read, and the ladder came back empty —
    /// `302ai/MiniMax-M3.1-Flash` on a real machine, 29-11. `HomeGuard` takes
    /// that same lock and pins one home, so both reads see one catalogue.
    #[test]
    fn the_form_reads_the_real_effort_ladders_of_the_catalogue() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(None);
        let (provider, model, declared) = catalog
            .iter()
            .find_map(|entry| {
                entry
                    .model_effort_values
                    .iter()
                    .find(|(_, values)| !values.is_empty())
                    .map(|(model, values)| (entry.id.clone(), model.clone(), values.clone()))
            })
            .expect("the baked catalogue declares effort levels for some model");

        let ladders =
            super::effort_ladders_for(&[(provider.clone(), vec![model.clone()])], None);
        let shown = ladders
            .iter()
            .find(|(id, _)| id == &provider)
            .and_then(|(_, models)| models.iter().find(|(id, _)| id == &model))
            .map(|(_, values)| values.clone())
            .unwrap_or_default();

        // Every level the catalogue declares must reach the form. Equality
        // would be wrong: the form adds `none` to models it knows take it.
        assert!(
            declared.iter().all(|level| shown.contains(level)),
            "{provider}/{model} declares {declared:?} and the form must see them: {ladders:?}"
        );
    }

    /// Server mode answers from the server's own providers — the runtime that
    /// will actually launch the profile.
    #[test]
    fn server_mode_offers_the_runtimes_providers() {
        let server = vec![(
            "minimax".to_string(),
            vec!["m2".to_string()],
        )];
        let options = super::agent_form_options_for(true, &server, &[], &[], None, &[]);
        assert_eq!(options.provider_options, vec!["minimax".to_string()]);
        assert_eq!(options.models_by_provider, server);
    }

    /// A profile may name a base this binary no longer has. The Base selector
    /// used to show the first option, and the first Tab+Enter wrote it over the
    /// saved value. Like a saved model, the saved base becomes one more option.
    #[test]
    fn a_saved_base_that_this_binary_does_not_know_stays_selected() {
        let existing = NewProfile {
            name: "oraculo".into(),
            base: "oracle-2025".into(),
            ..Default::default()
        };
        let m = AgentNewModal::new_for_edit(
            vec!["plan".into(), "review".into()],
            vec![],
            vec![],
            &existing,
        );
        assert_eq!(
            m.current_base_options(),
            vec![
                "plan".to_string(),
                "review".to_string(),
                "oracle-2025".to_string()
            ],
            "the base the profile already has is one more option"
        );
        assert_eq!(m.selected_base().as_deref(), Some("oracle-2025"));
    }

    /// And saving the form back keeps it: the person came to change something
    /// else, not the base.
    #[test]
    fn saving_the_form_keeps_a_base_this_binary_does_not_know() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let path = super::config_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "[agents.oraculo]\nbase = \"oracle-2025\"\n").unwrap();

        let mut app = super::App::default();
        app.lang = crate::tui::i18n::lang_es();
        let existing = NewProfile {
            name: "oraculo".into(),
            base: "oracle-2025".into(),
            ..Default::default()
        };
        let mut modal = AgentNewModal::new_for_edit(vec!["plan".into()], vec![], vec![], &existing);
        modal.description = "otra cosa".into();
        app.modal = Some(super::super::modals::AppModal::AgentNew(modal));

        assert!(app.agent_new_save(), "the form saves");
        let saved = super::super::agents_config_io::load_profile_full(&path, "oraculo").unwrap();
        assert_eq!(saved.description.as_deref(), Some("otra cosa"), "the edit landed");
        assert_eq!(saved.base, "oracle-2025", "the saved base survives");
    }

    /// A profile may name a model the cached catalogue no longer lists (renamed
    /// upstream, or a list that was never refreshed). It has to stay the value
    /// of the selector and survive the save — before, the dropdown silently
    /// showed «(heredar)» and saving threw the model away.
    #[test]
    fn a_saved_model_that_is_not_in_the_list_stays_selected() {
        let existing = NewProfile {
            name: "barato".into(),
            base: "plan".into(),
            provider: Some("opencode-go".into()),
            model: Some("deepseek-viejo".into()),
            ..Default::default()
        };
        let m = AgentNewModal::new_for_edit(
            vec!["plan".into()],
            vec!["opencode-go".into()],
            vec![(
                "opencode-go".into(),
                vec!["deepseek-v4.1-flash".into()],
            )],
            &existing,
        );
        assert!(m.model_is_dropdown_mode(), "the provider does have a list");
        assert_eq!(
            m.current_model_options(),
            vec![
                "(inherit)".to_string(),
                "deepseek-v4.1-flash".to_string(),
                "deepseek-viejo".to_string()
            ],
            "the model the profile already has is one more option"
        );
        assert_eq!(m.selected_model().as_deref(), Some("deepseek-viejo"));
    }

    /// The effort values are the ones the chosen model declares in the
    /// catalogue, the same ladder `/effort` filters its picker with.
    #[test]
    fn the_effort_selector_offers_what_the_model_declares() {
        let mut m = AgentNewModal::new(
            vec!["plan".into()],
            vec!["opencode-go".into()],
            vec![("opencode-go".into(), vec!["deepseek-v4.1-flash".into()])],
        )
        .with_effort_ladders(vec![(
            "opencode-go".into(),
            vec![(
                "deepseek-v4.1-flash".into(),
                vec!["low".to_string(), "max".to_string()],
            )],
        )]);
        m.provider_index = 1;
        m.model_index = 1;

        assert_eq!(
            m.current_effort_options(),
            vec![
                "(inherit)".to_string(),
                "low".to_string(),
                "max".to_string()
            ]
        );

        m.focused_field = AgentFormField::ReasoningEffort;
        assert_eq!(m.selected_effort(), None, "the first option saves nothing");
        m.cycle_dropdown(1);
        assert_eq!(m.selected_effort().as_deref(), Some("low"));
        m.cycle_dropdown(1);
        assert_eq!(m.selected_effort().as_deref(), Some("max"));
        m.cycle_dropdown(1);
        assert_eq!(m.selected_effort(), None, "and it wraps back to «(inherit)»");
    }

    /// Changing the model changes the ladder: the effort pick starts over on
    /// «(heredar)» rather than keeping a value the new model may not take.
    #[test]
    fn the_effort_options_follow_the_chosen_model() {
        let mut m = AgentNewModal::new(
            vec!["plan".into()],
            vec!["opencode-go".into()],
            vec![(
                "opencode-go".into(),
                vec!["uno".into(), "dos".into()],
            )],
        )
        .with_effort_ladders(vec![(
            "opencode-go".into(),
            vec![
                ("uno".into(), vec!["low".to_string()]),
                ("dos".into(), vec!["high".to_string(), "max".to_string()]),
            ],
        )]);
        m.provider_index = 1;
        m.model_index = 1; // "uno"
        m.focused_field = AgentFormField::ReasoningEffort;
        m.cycle_dropdown(1);
        assert_eq!(m.selected_effort().as_deref(), Some("low"));

        m.focused_field = AgentFormField::Model;
        m.cycle_dropdown(1); // "dos"
        assert_eq!(
            m.current_effort_options(),
            vec![
                "(inherit)".to_string(),
                "high".to_string(),
                "max".to_string()
            ]
        );
        assert_eq!(m.selected_effort(), None, "back to «(heredar)»");
    }

    /// A model the catalogue says nothing about still gets a selector instead
    /// of a box to type a word nobody can guess.
    #[test]
    fn a_model_without_declared_values_offers_the_generic_levels() {
        let mut m =
            AgentNewModal::new(vec!["plan".into()], vec!["mystery".into()], vec![]);
        m.provider_index = 1;
        assert_eq!(
            m.current_effort_options(),
            vec![
                "(inherit)".to_string(),
                "none".to_string(),
                "minimal".to_string(),
                "low".to_string(),
                "medium".to_string(),
                "high".to_string(),
                "xhigh".to_string(),
                "max".to_string()
            ]
        );
    }

    /// Same rule as the model: a value the profile already has is never lost,
    /// even when the model's ladder does not list it.
    #[test]
    fn a_saved_effort_the_model_does_not_list_is_kept() {
        let existing = NewProfile {
            name: "barato".into(),
            base: "plan".into(),
            provider: Some("opencode-go".into()),
            model: Some("deepseek-v4.1-flash".into()),
            reasoning_effort: Some("max".into()),
            ..Default::default()
        };
        let m = AgentNewModal::new_for_edit(
            vec!["plan".into()],
            vec!["opencode-go".into()],
            vec![("opencode-go".into(), vec!["deepseek-v4.1-flash".into()])],
            &existing,
        )
        .with_effort_ladders(vec![(
            "opencode-go".into(),
            vec![(
                "deepseek-v4.1-flash".into(),
                vec!["low".to_string(), "high".to_string()],
            )],
        )]);
        assert_eq!(
            m.current_effort_options(),
            vec![
                "(inherit)".to_string(),
                "low".to_string(),
                "high".to_string(),
                "max".to_string()
            ]
        );
        assert_eq!(m.selected_effort().as_deref(), Some("max"));
    }

    /// Text no longer reaches the effort field: its values are a closed list,
    /// so a letter typed while it has the focus changes nothing.
    #[test]
    fn typing_does_not_change_the_effort() {
        let mut m = AgentNewModal::new(vec!["plan".into()], vec![], vec![]);
        m.focused_field = AgentFormField::ReasoningEffort;
        m.type_char('m');
        m.type_char('a');
        m.type_char('x');
        assert_eq!(m.selected_effort(), None);
    }

    /// «(heredar)» means nothing stored: the key is left out of the file, so
    /// the profile keeps following the agent's own setting.
    #[test]
    fn inheriting_the_effort_writes_no_key_and_choosing_one_writes_it() {
        let home = crate::tui::test_env::HomeGuard::new();
        let path = crate::tui::agents_config_io::config_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        let mut app = super::App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.modal = Some(super::super::modals::AppModal::AgentNew(
            AgentNewModal::new(vec!["plan".into()], vec![], vec![]),
        ));
        if let Some(super::super::modals::AppModal::AgentNew(modal)) = app.modal.as_mut() {
            modal.name = "sin-esfuerzo".into();
            modal.base_index = 0;
        }
        assert!(app.agent_new_save());
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            !written.contains("reasoning_effort"),
            "«(heredar)» must write no key:\n{written}"
        );

        let mut app = super::App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.modal = Some(super::super::modals::AppModal::AgentNew(
            AgentNewModal::new(vec!["plan".into()], vec![], vec![]),
        ));
        if let Some(super::super::modals::AppModal::AgentNew(modal)) = app.modal.as_mut() {
            modal.name = "con-esfuerzo".into();
            modal.focused_field = AgentFormField::ReasoningEffort;
            // "(inherit)" then the first generic level: "none".
            modal.cycle_dropdown(1);
            modal.focused_field = AgentFormField::Name;
        }
        assert!(app.agent_new_save());
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("reasoning_effort = \"none\""),
            "the chosen level is written:\n{written}"
        );

        let _ = std::fs::remove_file(&path);
        drop(home);
    }

    #[test]
    fn tab_cycles_fields() {
        let mut m = AgentNewModal::new(vec!["plan".into()], vec!["openai".into()], vec![]);
        assert_eq!(m.focused_field, AgentFormField::Name);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::Base);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::Provider);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::Model);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::Description);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::SystemPrompt);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::ReasoningEffort);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::MaxIterations);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::Name);

        m.focus_prev();
        assert_eq!(m.focused_field, AgentFormField::MaxIterations);
    }

    #[test]
    fn edit_mode_skips_name_in_tab_order() {
        let existing = NewProfile {
            name: "oracle".into(),
            base: "plan".into(),
            ..Default::default()
        };
        let mut m = AgentNewModal::new_for_edit(
            vec!["plan".into()],
            vec!["openai".into()],
            vec![],
            &existing,
        );
        assert_eq!(m.focused_field, AgentFormField::Base);
        m.focus_prev();
        // Skips Name and wraps to the last field instead.
        assert_eq!(m.focused_field, AgentFormField::MaxIterations);
        m.focus_next();
        assert_eq!(m.focused_field, AgentFormField::Base);
    }

    #[test]
    fn dropdown_cycles_only_for_dropdown_fields() {
        let mut m = AgentNewModal::new(
            vec!["plan".into(), "execute".into()],
            vec!["openai".into()],
            vec![],
        );
        m.focused_field = AgentFormField::Name;
        assert!(!m.cycle_dropdown(1));
        m.focused_field = AgentFormField::Base;
        assert!(m.cycle_dropdown(1));
        assert_eq!(m.base_index, 1);
        m.cycle_dropdown(1); // wraps to 0
        assert_eq!(m.base_index, 0);
    }

    #[test]
    fn model_dropdown_follows_selected_provider() {
        let models = vec![
            (
                "openai".to_string(),
                vec!["gpt-4o".to_string(), "gpt-4o-mini".to_string()],
            ),
            ("anthropic".to_string(), vec!["claude-haiku".to_string()]),
        ];
        let mut m = AgentNewModal::new(
            vec!["plan".into()],
            vec!["openai".into(), "anthropic".into()],
            models,
        );
        m.focused_field = AgentFormField::Provider;
        m.cycle_dropdown(1); // "(inherit)" -> "openai"
        assert_eq!(m.provider_index, 1);
        assert!(m.model_is_dropdown_mode());
        assert_eq!(
            m.current_model_options(),
            vec![
                "(inherit)".to_string(),
                "gpt-4o".to_string(),
                "gpt-4o-mini".to_string()
            ]
        );
        m.model_index = 1;
        assert_eq!(m.selected_model().as_deref(), Some("gpt-4o"));

        // Switching provider (via the same cycle path a user drives with
        // arrow keys) resets the now-stale model index and options.
        m.cycle_dropdown(1); // "openai" -> "anthropic"
        assert_eq!(m.provider_index, 2);
        assert_eq!(m.model_index, 0);
        assert_eq!(
            m.current_model_options(),
            vec!["(inherit)".to_string(), "claude-haiku".to_string()]
        );
    }

    #[test]
    fn model_free_text_when_provider_has_no_known_models() {
        let mut m = AgentNewModal::new(vec!["plan".into()], vec!["mystery".into()], vec![]);
        m.provider_index = 1; // "mystery" has no entry in models_by_provider
        assert!(!m.model_is_dropdown_mode());
        m.focused_field = AgentFormField::Model;
        m.type_char('g');
        m.type_char('p');
        m.type_char('t');
        assert_eq!(m.model_text, "gpt");
        assert_eq!(m.selected_model().as_deref(), Some("gpt"));
    }

    #[test]
    fn provider_inherit_returns_none() {
        let m = AgentNewModal::new(vec!["plan".into()], vec!["openai".into()], vec![]);
        // index 0 == "(inherit)"
        assert!(m.selected_provider().is_none());
    }

    #[test]
    fn type_char_routes_to_active_field() {
        let mut m = AgentNewModal::new(vec!["plan".into()], vec![], vec![]);
        m.focused_field = AgentFormField::Name;
        m.type_char('a');
        m.type_char('b');
        assert_eq!(m.name, "ab");
        m.focused_field = AgentFormField::MaxIterations;
        // Non-digits are filtered out for max_iterations.
        m.type_char('x');
        assert_eq!(m.max_iterations, "");
        m.type_char('1');
        m.type_char('5');
        assert_eq!(m.max_iterations, "15");
    }

    #[test]
    fn name_is_read_only_in_edit_mode() {
        let existing = NewProfile {
            name: "oracle".into(),
            base: "plan".into(),
            ..Default::default()
        };
        let mut m = AgentNewModal::new_for_edit(vec!["plan".into()], vec![], vec![], &existing);
        m.focused_field = AgentFormField::Name;
        m.type_char('x');
        assert_eq!(m.name, "oracle");
        m.backspace();
        assert_eq!(m.name, "oracle");
    }

    #[test]
    fn list_modal_navigation_bounds() {
        use super::super::agents_config_io::ProfileEntry;
        let mut m = AgentsListModal::new(vec![
            ProfileEntry {
                name: "a".into(),
                display_name: None,
                base: "plan".into(),
                provider: None,
                model: None,
                description: None,
            },
            ProfileEntry {
                name: "b".into(),
                display_name: None,
                base: "plan".into(),
                provider: None,
                model: None,
                description: None,
            },
        ]);
        m.move_up();
        assert_eq!(m.selected, 0);
        m.move_down();
        assert_eq!(m.selected, 1);
        m.move_down();
        assert_eq!(m.selected, 1);
    }

    #[test]
    fn save_with_valid_data_writes_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        let new = NewProfile {
            name: "ok_profile".into(),
            display_name: None,
            base: "plan".into(),
            provider: None,
            model: None,
            description: None,
            system_prompt: None,
            max_iterations: Some(10),
            reasoning_effort: Some("max".into()),
        };
        append_profile_to_path(&path, &new).unwrap();
        let profiles = load_profiles_from_path(&path).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "ok_profile");
        let round_tripped =
            crate::tui::agents_config_io::load_profile_full(&path, "ok_profile").unwrap();
        assert_eq!(
            round_tripped.reasoning_effort.as_deref(),
            Some("max"),
            "the effort a profile was created with comes back when it is reopened"
        );
    }

    /// In server mode the effort levels come from the server too. The form read
    /// the local catalogue, which knows nothing of the models only the server
    /// carries, so those settled for the generic list.
    #[test]
    fn the_profile_form_offers_the_effort_ladders_the_server_reports() {
        let mut app = super::App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "primalabs",
                "activeProviderLabel": "PrimaLabs",
                "activeModel": "mimo-v3",
                "providers": [{
                    "id": "primalabs",
                    "label": "PrimaLabs",
                    "provider": "primalabs",
                    "baseUrl": "http://local",
                    "activeModel": "mimo-v3",
                    "models": ["mimo-v3"],
                    "modelEffortValues": {"mimo-v3": ["low", "max"]}
                }]
            }))
            .unwrap(),
        );

        let options = app.agent_form_options();

        assert_eq!(
            options.effort_ladders,
            vec![(
                "primalabs".to_string(),
                vec![(
                    "mimo-v3".to_string(),
                    vec!["low".to_string(), "max".to_string()]
                )]
            )],
            "the ladder the server resolved, not the local catalogue's silence"
        );
    }

    fn agents_list_app(names: Vec<&str>) -> super::App {
        let mut app = super::App::default();
        app.lang = crate::tui::i18n::lang_es();
        let profiles = names
            .iter()
            .map(|name| super::super::agents_config_io::ProfileEntry {
                name: name.to_string(),
                display_name: None,
                base: "plan".into(),
                provider: Some("opencode-go".into()),
                model: Some("mimo-v3".into()),
                description: None,
            })
            .collect();
        app.modal = Some(super::super::modals::AppModal::AgentsList(
            AgentsListModal::new(profiles),
        ));
        app
    }

    /// Typing narrows the list, the way every other picker in the TUI does:
    /// the same keys, the same "all the words, in any field" rule.
    #[test]
    fn typing_in_the_list_narrows_it_and_the_cursor_lands_on_a_match() {
        let mut app = agents_list_app(vec!["oraculo", "revisor", "plan-b"]);
        assert!(app.update_agents_list_filter(Some('r'), false));
        assert!(app.update_agents_list_filter(Some('e'), false));

        let Some(super::AppModal::AgentsList(modal)) = app.modal.as_ref() else {
            panic!("the list is still open");
        };
        assert_eq!(modal.visible(), vec![1], "only «revisor» survives «re»");
        assert_eq!(modal.selected, 1, "and the cursor sits on it");
        assert_eq!(modal.selected_name().as_deref(), Some("revisor"));
    }

    /// `n`, `d` and `e` keep their meaning while nothing has been typed, and
    /// stop being actions once a filter is running — otherwise typing a name
    /// with a «d» in it would delete a profile.
    #[test]
    fn the_list_actions_keep_their_keys_until_a_filter_starts() {
        let mut app = agents_list_app(vec!["oraculo", "revisor"]);
        assert!(
            !app.update_agents_list_filter(Some('d'), false),
            "a bare «d» is still the delete key"
        );
        assert!(app.agents_list_action('d'));
        assert!(
            matches!(app.modal, Some(super::AppModal::AgentDeleteConfirm { .. })),
            "the confirmation is open"
        );

        let mut app = agents_list_app(vec!["oraculo", "revisor"]);
        assert!(app.update_agents_list_filter(Some('r'), false));
        assert!(
            app.update_agents_list_filter(Some('d'), false),
            "with a filter running, «d» types into it"
        );
        let Some(super::AppModal::AgentsList(modal)) = app.modal.as_ref() else {
            panic!("nothing was deleted: the letter went into the filter");
        };
        assert_eq!(modal.filter, "rd");
    }

    /// Backspace takes the filter back down; once it is empty the
    /// single-letter keys are actions again.
    #[test]
    fn emptying_the_filter_gives_the_action_keys_back() {
        let mut app = agents_list_app(vec!["oraculo"]);
        app.update_agents_list_filter(Some('o'), false);
        assert!(app.update_agents_list_filter(None, true));

        let Some(super::AppModal::AgentsList(modal)) = app.modal.as_ref() else {
            panic!("the list is still open");
        };
        assert!(modal.filter.is_empty());
        assert!(
            !app.update_agents_list_filter(Some('n'), false),
            "«n» is the new-profile key again"
        );
    }

    /// The rows the filter leaves out are not drawn, and what was typed shows
    /// in the box.
    #[test]
    fn the_list_draws_only_what_the_filter_lets_through() {
        let mut app = agents_list_app(vec!["oraculo", "revisor"]);
        app.update_agents_list_filter(Some('r'), false);
        app.update_agents_list_filter(Some('e'), false);

        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
        terminal
            .draw(|f| crate::tui::modals::render_agents_list_modal(f, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();

        assert!(screen.contains("revisor"), "the match is there:\n{screen}");
        assert!(
            !screen.contains("oraculo"),
            "the filtered-out row is gone:\n{screen}"
        );
        assert!(screen.contains("Filtrar"), "and the box says what it is:\n{screen}");
    }

    /// The list's footer named `[e] editar` and nothing else: Enter opens the
    /// same editor, and typing filters the list above. Both work, so both are
    /// written down, in the two languages.
    #[test]
    fn the_list_footer_names_enter_and_typing() {
        for (lang, enter, typing) in [
            (
                crate::tui::i18n::lang_es(),
                "[e]/[Enter] editar",
                "escribe filtrar",
            ),
            (
                crate::tui::i18n::lang_en(),
                "[e]/[Enter] edit",
                "type to filter",
            ),
        ] {
            let mut app = agents_list_app(vec!["oraculo"]);
            app.lang = lang.clone();
            let theme = crate::tui::theme::Theme::default();
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 30)).unwrap();
            terminal
                .draw(|f| crate::tui::modals::render_agents_list_modal(f, &mut app, &theme))
                .unwrap();
            let screen: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            for expected in [enter, typing] {
                assert!(
                    screen.contains(expected),
                    "{lang}: the list footer must say {expected:?}:\n{screen}"
                );
            }
        }
    }

    /// The form as the person sees it, for the cursor tests below.
    fn form(app: &super::App) -> &AgentNewModal {
        match app.modal.as_ref() {
            Some(AppModal::AgentNew(modal)) => modal,
            _ => panic!("the profile form must be open"),
        }
    }

    fn type_text(app: &mut super::App, text: &str) {
        for c in text.chars() {
            assert!(app.agent_new_type_char(c), "a text field takes {c}");
        }
    }

    /// The bug of 2026-12-03, as a test: the fields only appended and popped, so
    /// the cursor was the end of the string and a typo in the middle could not
    /// be reached without deleting everything after it.
    #[test]
    fn a_form_field_is_edited_where_the_cursor_is() {
        let mut app = agent_form_app(AgentFormField::Description);
        type_text(&mut app, "hola mudo");
        // Two lefts put the cursor between `mu` and `do`.
        for _ in 0..2 {
            assert!(app.agent_new_cursor_key(KeyCode::Left, KeyModifiers::NONE));
        }
        assert_eq!(form(&app).cursor.at(), "hola mu".len());
        type_text(&mut app, "n");
        assert_eq!(form(&app).description, "hola mundo", "the n went in the middle");
        assert_eq!(form(&app).cursor.at(), "hola mun".len());

        // Backspace takes the character BEFORE the cursor, not the last one.
        app.agent_new_backspace();
        assert_eq!(form(&app).description, "hola mudo");
        assert_eq!(form(&app).cursor.at(), "hola mu".len());
    }

    /// Inicio/Fin and Ctrl+←/→ work like they do in the prompt.
    #[test]
    fn home_end_and_the_word_jumps_move_the_form_cursor() {
        let mut app = agent_form_app(AgentFormField::Description);
        type_text(&mut app, "uno dos tres");
        assert_eq!(form(&app).cursor.at(), "uno dos tres".len());

        assert!(app.agent_new_cursor_key(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(form(&app).cursor.at(), 0);
        assert!(app.agent_new_cursor_key(KeyCode::End, KeyModifiers::NONE));
        assert_eq!(form(&app).cursor.at(), "uno dos tres".len());

        assert!(app.agent_new_cursor_key(
            KeyCode::Left,
            KeyModifiers::CONTROL
        ));
        assert_eq!(&form(&app).description[form(&app).cursor.at()..], "tres");
        assert!(app.agent_new_cursor_key(
            KeyCode::Right,
            KeyModifiers::CONTROL
        ));
        assert_eq!(form(&app).cursor.at(), "uno dos tres".len());
    }

    /// Delete removes what is AFTER the cursor; Backspace what is before it.
    #[test]
    fn delete_works_ahead_of_the_cursor() {
        let mut app = agent_form_app(AgentFormField::Description);
        type_text(&mut app, "abc");
        for _ in 0..2 {
            assert!(app.agent_new_cursor_key(KeyCode::Left, KeyModifiers::NONE));
        }
        assert!(app.agent_new_cursor_key(
            KeyCode::Delete,
            KeyModifiers::NONE
        ));
        assert_eq!(form(&app).description, "ac");
    }

    /// A selector keeps its arrows: only a field that takes text answers the
    /// cursor keys, so Base/Provider/Effort still cycle.
    #[test]
    fn a_selector_is_not_a_text_field() {
        let mut app = agent_form_app(AgentFormField::Base);
        assert!(!app.agent_new_cursor_key(KeyCode::Left, KeyModifiers::NONE));
        assert!(!app.agent_new_cursor_key(KeyCode::End, KeyModifiers::NONE));
    }

    /// Moving to another field puts the cursor at the end of THAT field, so the
    /// first character typed does not land in front of what is already there.
    #[test]
    fn changing_field_parks_the_cursor_at_the_end() {
        let mut app = agent_form_app(AgentFormField::Description);
        type_text(&mut app, "descripcion");
        assert!(app.agent_new_cursor_key(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(form(&app).cursor.at(), 0);
        assert!(app.agent_new_cycle_field(false));
        match app.modal.as_ref() {
            Some(AppModal::AgentNew(modal)) => {
                assert_eq!(modal.focused_field, AgentFormField::SystemPrompt);
                assert_eq!(
                    modal.cursor.at(),
                    modal.system_prompt.len(),
                    "the next field starts with the cursor at its end"
                );
            }
            _ => panic!("form"),
        }
    }

    /// And the field shows it: the cell the cursor sits on is drawn reversed
    /// (the screen used to show the text and no cursor at all).
    #[test]
    fn the_focused_field_draws_a_visible_cursor() {
        let mut app = agent_form_app(AgentFormField::Description);
        type_text(&mut app, "hola");
        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 40)).unwrap();
        terminal
            .draw(|f| crate::tui::modals::render_agent_new_modal(f, &mut app, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let reversed = buffer.content.iter().filter(|cell| {
            cell.modifier
                .contains(ratatui::style::Modifier::REVERSED)
        });
        assert!(
            reversed.count() >= 1,
            "the focused field must show where the next character goes"
        );
    }

    #[test]
    fn save_with_invalid_name_does_not_write() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("blazer-server.toml");
        // "plan" collides with a builtin.
        let new = NewProfile {
            name: "plan".into(),
            base: "plan".into(),
            ..Default::default()
        };
        let result = append_profile_to_path(&path, &new);
        assert!(result.is_err());
        assert!(!path.exists());
    }

    /// The four selectors of the profile form, with labels to prove that the
    /// filter and the field read both the id and the name the Proveedores
    /// screen shows.
    fn picker_form() -> AgentNewModal {
        let mut modal = AgentNewModal::new(
            vec!["plan".into(), "build".into()],
            vec![
                "openai".into(),
                "private-cloud".into(),
                "zhipu".into(),
                "zulu".into(),
            ],
            vec![],
        )
        .with_provider_labels(vec![
            ("openai".into(), "OpenAI".into()),
            ("zhipu".into(), "Zeta".into()),
        ]);
        modal.focused_field = AgentFormField::Provider;
        modal
    }

    /// Typing in a selector narrows it; it never lands in the value. Before
    /// this the four fields ignored the keyboard, so a list of thirty
    /// providers could only be walked one arrow at a time.
    #[test]
    fn typing_in_a_selector_filters_it_instead_of_changing_the_value() {
        let mut m = picker_form();
        for c in "pri".chars() {
            m.type_char(c);
        }
        assert_eq!(m.filter, "pri", "what was typed is the filter");
        assert_eq!(
            m.filtered_selector_options(AgentFormField::Provider),
            vec!["private-cloud".to_string()],
            "only the provider that contains it, and no other"
        );
        assert_eq!(m.selected_provider(), None, "nothing has been committed");

        m.backspace();
        assert_eq!(m.filter, "pr", "and ⌫ belongs to the filter too");
    }

    /// A provider is named twice: the id the profile saves and the label the
    /// screen shows. Either one finds it.
    #[test]
    fn the_filter_reads_the_provider_label_as_well_as_its_id() {
        let mut m = picker_form();
        for c in "zeta".chars() {
            m.type_char(c);
        }
        assert_eq!(
            m.filtered_selector_options(AgentFormField::Provider),
            vec!["zhipu".to_string()],
            "the label alone finds the provider"
        );

        m.clear_filter();
        for c in "clo".chars() {
            m.type_char(c);
        }
        assert_eq!(
            m.filtered_selector_options(AgentFormField::Provider),
            vec!["private-cloud".to_string()],
            "and so does the id when no label says it"
        );
    }

    /// ↑↓ walk what the filter left, Enter takes the one under the highlight
    /// and drops the filter.
    #[test]
    fn the_arrows_walk_the_filtered_list_and_enter_takes_the_highlight() {
        let mut m = picker_form();
        m.type_char('z');
        assert_eq!(
            m.filtered_selector_options(AgentFormField::Provider),
            vec!["zhipu".to_string(), "zulu".to_string()]
        );
        assert_eq!(m.highlight, 0, "a fresh filter starts at the first match");

        assert!(m.move_highlight(1));
        assert_eq!(m.highlight, 1);
        assert!(m.move_highlight(1), "the last one is the last one");
        assert_eq!(m.highlight, 1);

        assert!(m.commit_highlight(), "Enter takes the highlight");
        assert_eq!(m.selected_provider(), Some("zulu"));
        assert_eq!(m.filter, "", "and the filter is done with");
    }

    /// Esc with something typed unwinds the filter, not the form.
    #[test]
    fn escape_clears_the_filter_and_leaves_the_form_open() {
        let mut app = agent_form_app(AgentFormField::Provider);
        type_text(&mut app, "pri");
        assert_eq!(form(&app).filter, "pri");

        assert!(
            app.agent_new_clear_filter(),
            "Esc with a filter is the form's"
        );
        assert!(matches!(app.modal, Some(AppModal::AgentNew(_))));
        assert_eq!(form(&app).filter, "");
        assert!(
            !app.agent_new_clear_filter(),
            "and with nothing typed Esc goes back to closing the form"
        );
    }

    /// The arrows belong to a selector; a text field keeps them for the
    /// cursor and the form's scrolling. With nothing typed ↑/↓ do what ←/→
    /// does — a highlight nobody can see would be a cursor nobody follows.
    #[test]
    fn the_form_takes_the_arrows_only_on_a_selector() {
        let mut app = agent_form_app(AgentFormField::Provider);
        assert_eq!(form(&app).selected_provider(), None);
        assert!(app.agent_new_move_highlight(1));
        assert_eq!(
            form(&app).selected_provider(),
            Some("opencode-go"),
            "↓ picked the next provider, and the field shows it"
        );
        assert!(
            !app.agent_new_commit_highlight(),
            "nothing was being filtered, so Enter still saves"
        );

        let mut text = agent_form_app(AgentFormField::Description);
        assert!(!text.agent_new_move_highlight(1));
        let mut free_model = agent_form_app(AgentFormField::Model);
        assert!(
            !free_model.agent_new_move_highlight(1),
            "a provider with no model list leaves the Model field as free text"
        );
    }

    /// Changing field drops the filter and puts the highlight back on what the
    /// field actually holds: the arrows should start from the value.
    #[test]
    fn changing_field_drops_the_filter_and_parks_the_highlight_on_the_value() {
        let mut m = picker_form();
        m.provider_index = 3; // "zhipu"
        m.type_char('z');
        assert!(m.move_highlight(1)); // "zulu", not taken

        m.focus_next(); // → Model
        assert_eq!(m.filter, "", "the filter does not travel to the next field");
        m.focus_prev(); // → Provider
        assert_eq!(m.highlight, 3, "back on the provider the field holds");
    }

    /// A provider reads like it does on the Proveedores screen: its label and,
    /// in brackets, the id the profile saves.
    #[test]
    fn a_provider_reads_with_its_label_and_its_id() {
        let m = picker_form();
        assert_eq!(
            m.selector_display(AgentFormField::Provider, "zhipu", "(heredar)"),
            "Zeta (zhipu)"
        );
        assert_eq!(
            m.selector_display(AgentFormField::Provider, "private-cloud", "(heredar)"),
            "private-cloud",
            "a provider with no label of its own shows its id alone"
        );
        assert_eq!(
            m.selector_display(AgentFormField::Provider, "(inherit)", "(heredar)"),
            "(heredar)",
            "the sentinel keeps the word the locale file gives it"
        );
        assert_eq!(
            m.selector_display(AgentFormField::Base, "plan", "(heredar)"),
            "plan",
            "and the other three selectors are their value"
        );
    }

    /// The footer used to say «[Tab] siguiente», and Shift+Tab worked anyway.
    /// Two more lines name it and the new selector keys, in both languages.
    #[test]
    fn the_footer_says_how_to_go_back_and_how_to_pick() {
        for (lang, back, pick, save) in [
            (
                crate::tui::i18n::lang_es(),
                "[Shift+Tab] anterior",
                "[↑↓] elegir · escribe para filtrar · [Esc] limpiar",
                "[Enter] guardar · [Esc] cancelar",
            ),
            (
                crate::tui::i18n::lang_en(),
                "[Shift+Tab] prev",
                "[↑↓] choose · type to filter · [Esc] clear",
                "[Enter] save · [Esc] cancel",
            ),
        ] {
            let mut app = agent_form_app(AgentFormField::Name);
            app.lang = lang.clone();
            let screen = draw_agent_new_sized(&mut app, 100, 45);
            for expected in [back, pick, save] {
                assert!(
                    screen.contains(expected),
                    "{lang}: the footer must say {expected:?}:\n{screen}"
                );
            }
        }
    }

    /// The form shows the provider the way the Proveedores screen does, not as
    /// a bare id nobody recognises.
    #[test]
    fn the_provider_field_shows_the_label_and_the_id() {
        let mut app = agent_form_app(AgentFormField::Provider);
        match app.modal.as_mut() {
            Some(AppModal::AgentNew(modal)) => {
                modal.provider_labels =
                    vec![("opencode-go".to_string(), "OpenCode Go".to_string())];
                modal.provider_index = 1;
            }
            _ => panic!("the form"),
        }
        let screen = draw_agent_new_sized(&mut app, 100, 45);
        assert!(
            screen.contains("OpenCode Go (opencode-go)"),
            "the provider's label and its id are on screen:\n{screen}"
        );
    }

    /// While something is typed, the field says what is being filtered, which
    /// option the highlight is on and how many are left.
    #[test]
    fn the_focused_selector_shows_the_filter_and_what_is_highlighted() {
        let mut app = agent_form_app(AgentFormField::Provider);
        match app.modal.as_mut() {
            Some(AppModal::AgentNew(modal)) => {
                modal.provider_labels =
                    vec![("opencode-go".to_string(), "OpenCode Go".to_string())];
            }
            _ => panic!("the form"),
        }
        type_text(&mut app, "op");
        let screen = draw_agent_new_sized(&mut app, 100, 45);
        assert!(
            screen.contains("op▏ · OpenCode Go (opencode-go) (1/1)"),
            "the filter, the highlighted option and its place:\n{screen}"
        );
    }
}
