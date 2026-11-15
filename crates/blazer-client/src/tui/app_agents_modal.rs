//! App-level handlers for the `/agents` modal family.

use super::agents_config_io::{
    append_profile_to_path, builtin_agent_names, config_path, load_profile_full,
    load_profiles_from_path, profile_identifier, profile_name_problem, remove_profile_from_path,
    update_profile_in_path, AgentsConfigError, NameProblem, NewProfile, ProfileEntry,
};
use super::modals::{AgentNewModal, AgentsListModal, AppModal};
use super::App;
use crate::tui::i18n;
use blazer_common::llm::load_configured_provider_catalog;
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
        self.modal_scroll = 0;
    }

    /// Gather base/provider/model options shared by the create and edit forms.
    /// Only the providers a spawned sub_agent/swarm member can actually resolve
    /// are offered — NOT the full models.dev catalog (V2). Server mode: the
    /// server's configured providers; direct mode: user-configured catalog
    /// entries (exclude models.dev).
    ///
    /// V3 adds a per-provider model list, read from the SAME cached catalogs
    /// the `/model` picker uses (`ServerBackendProviderView.models` /
    /// `DirectProviderCatalogEntry.models` — see `app_model_picker.rs`)
    /// rather than issuing a new fetch. When a provider has no cached models
    /// (e.g. a direct-mode catalog entry that was never refreshed against its
    /// API), the Model field falls back to free text in the modal — it never
    /// blocks profile creation.
    fn agent_form_options(&self) -> (Vec<String>, Vec<String>, Vec<(String, Vec<String>)>) {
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
        let cwd = std::env::current_dir().ok();
        agent_form_options_for(is_server, &server_providers, cwd.as_deref())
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
        let (base_options, provider_options, models_by_provider) = self.agent_form_options();
        let inherited = self.inherited_provider_id();
        self.modal = Some(AppModal::AgentNew(
            AgentNewModal::new(base_options, provider_options, models_by_provider)
                .with_inherited_provider(inherited),
        ));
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
        let (base_options, provider_options, models_by_provider) = self.agent_form_options();
        let inherited = self.inherited_provider_id();
        self.modal = Some(AppModal::AgentNew(
            AgentNewModal::new_for_edit(
                base_options,
                provider_options,
                models_by_provider,
                &existing,
            )
            .with_inherited_provider(inherited),
        ));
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
    pub(super) fn agent_delete_cancel(&mut self) -> bool {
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
        let base = modal
            .selected_base()
            .map(str::to_string)
            .unwrap_or_default();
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
        if !builtin_agent_names().iter().any(|n| n == &base) {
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

        let reasoning_effort = {
            let text = modal.reasoning_effort.trim();
            (!text.is_empty()).then(|| text.to_string())
        };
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

    /// Route a typed character into the focused field. Returns true if consumed.
    pub(super) fn agent_new_type_char(&mut self, c: char) -> bool {
        let Some(AppModal::AgentNew(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.type_char(c);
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

/// Gather the create/edit form's options for one runtime.
///
/// Server mode: the providers the server itself has configured — the runtime
/// that will launch the profile. Direct mode: the providers this machine has
/// actually configured (see `load_configured_provider_catalog`), never the
/// whole models.dev catalogue.
fn agent_form_options_for(
    is_server: bool,
    server_providers: &[(String, Vec<String>)],
    anchor: Option<&Path>,
) -> (Vec<String>, Vec<String>, Vec<(String, Vec<String>)>) {
    let mut base_options = builtin_agent_names();
    base_options.sort();

    let (provider_options, models_by_provider) = if is_server {
        (
            server_providers
                .iter()
                .map(|(id, _)| id.clone())
                .collect(),
            server_providers.to_vec(),
        )
    } else {
        let configured = load_configured_provider_catalog(anchor);
        (
            configured.iter().map(|entry| entry.id.clone()).collect(),
            configured
                .iter()
                .map(|entry| (entry.id.clone(), entry.models.clone()))
                .collect(),
        )
    };
    (base_options, provider_options, models_by_provider)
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
    use super::super::modals::{AgentFormField, AgentNewModal, AgentsListModal};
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

    fn draw_agent_new(app: &mut super::App) -> String {
        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(90, 40)).unwrap();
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
        let dir = std::env::temp_dir().join(format!(
            "blazer-agent-form-providers-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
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

        let (_, providers, models) = super::agent_form_options_for(false, &[], Some(&dir));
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

    /// Server mode answers from the server's own providers — the runtime that
    /// will actually launch the profile.
    #[test]
    fn server_mode_offers_the_runtimes_providers() {
        let server = vec![(
            "minimax".to_string(),
            vec!["m2".to_string()],
        )];
        let (_, providers, models) = super::agent_form_options_for(true, &server, None);
        assert_eq!(providers, vec!["minimax".to_string()]);
        assert_eq!(models, server);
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
}
