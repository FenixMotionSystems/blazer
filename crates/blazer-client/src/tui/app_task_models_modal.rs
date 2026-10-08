//! App-level handlers for the `/models` per-task model modal.

use super::modals::{AppModal, TaskModelsModal};
use super::models::TaskModelPref;
use super::task_models::{task_model_options, TaskSlot};
use super::App;

/// The stored form of what the modal currently shows, for the modal's mode
/// only. Rows that inherit (provider index 0) or carry no model are absent —
/// an untouched row must not be stamped into the file.
fn workloads_from_modal(modal: &TaskModelsModal) -> super::models::BlazerClientTomlWorkloads {
    let mut out = super::models::BlazerClientTomlWorkloads::default();
    for (i, slot) in modal.rows.iter().enumerate() {
        if modal.provider_index[i] == 0 {
            continue;
        }
        let Some(model) = modal.selected_model_for(i) else {
            continue;
        };
        let pref = TaskModelPref {
            provider: modal.provider_for(i),
            model: Some(model),
        };
        let entries = if modal.is_server {
            &mut out.server
        } else {
            &mut out.direct
        };
        entries.insert(slot.as_str().to_string(), pref);
    }
    out
}

impl App {
    /// Open the `/models` modal. The option lists come from the same cached
    /// catalogs the agents modal reads (`ServerBackendStateView` in server
    /// mode, `load_direct_provider_catalog` in direct mode); rows already
    /// configured open on their saved value.
    pub(super) fn open_task_models_modal(&mut self) {
        let is_server = self.resolved_connection_mode_snapshot() == "server";
        let server_providers: Vec<(String, Vec<String>, Vec<String>)> = self
            .server_backend_state
            .as_ref()
            .map(|state| {
                state
                    .providers
                    .iter()
                    .map(|p| {
                        // The server view carries vision per provider, not per
                        // model, so the vision-capable list is the whole model
                        // list when the provider can see at all, empty when it
                        // cannot.
                        let vision = if p.vision_capable {
                            p.models.clone()
                        } else {
                            vec![]
                        };
                        (p.id.clone(), p.models.clone(), vision)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let cwd = std::env::current_dir().ok();
        let direct_catalog = blazer_common::llm::load_direct_provider_catalog(cwd.as_deref());
        let options: Vec<(Vec<String>, Vec<(String, Vec<String>)>)> = TaskSlot::ALL
            .iter()
            .map(|slot| task_model_options(*slot, is_server, &server_providers, &direct_catalog))
            .collect();
        let header = if is_server {
            format!("pidiendo a Aura · {}", self.resolved_server_url_snapshot())
        } else {
            "configuración local de esta TUI".to_string()
        };
        let mut modal = TaskModelsModal::new(is_server, header, options);
        if let Ok((_, config)) = Self::load_client_toml_for_write() {
            if let Some(workloads) = config.workloads.as_ref() {
                let entries = if is_server {
                    &workloads.server
                } else {
                    &workloads.direct
                };
                for (i, slot) in modal.rows.iter().enumerate() {
                    let Some(pref) = entries.get(slot.as_str()) else {
                        continue;
                    };
                    if let Some(provider) = pref.provider.as_deref() {
                        if let Some(pos) =
                            modal.provider_options[i].iter().position(|p| p == provider)
                        {
                            modal.provider_index[i] = pos;
                        }
                    }
                    if let Some(model) = pref.model.as_deref() {
                        let options = modal.current_model_options_for(i);
                        if let Some(pos) = options.iter().position(|m| m == model) {
                            modal.model_index[i] = pos;
                        } else {
                            // Not in the cached list (renamed upstream, or the
                            // provider was never refreshed) — free text keeps
                            // the stored value visible and re-saveable.
                            modal.model_text[i] = model.to_string();
                        }
                    }
                }
            }
        }
        self.modal = Some(AppModal::TaskModels(modal));
    }

    /// Key handling while the modal is open. Returns true when the key was
    /// consumed, so the run loop can short-circuit.
    pub(super) fn handle_task_models_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        // The generation tiers modal takes the same keys and is routed from
        // the same places in the run loop.
        if matches!(self.modal, Some(AppModal::GenerationTiers(_))) {
            return self.handle_generation_tiers_key(key);
        }
        let Some(AppModal::TaskModels(modal)) = self.modal.as_mut() else {
            return false;
        };
        match key.code {
            crossterm::event::KeyCode::Up => modal.select_previous(),
            crossterm::event::KeyCode::Down => modal.select_next(),
            // Changing the provider invalidates the model beneath it: the new
            // provider's list is different, so keeping the old index would point
            // at an unrelated model — or out of bounds.
            crossterm::event::KeyCode::Left => modal.cycle_provider(-1),
            crossterm::event::KeyCode::Right => modal.cycle_provider(1),
            // Dropdown when the provider has a cached model list, free text when
            // it does not. Same fallback as the agents modal — a provider that was
            // never refreshed must not block the choice.
            crossterm::event::KeyCode::Enter => modal.cycle_or_edit_model(),
            crossterm::event::KeyCode::Backspace => modal.clear_selected_row(),
            crossterm::event::KeyCode::Esc => return self.close_and_save_task_models(),
            _ => return false,
        }
        true
    }

    /// Esc closes AND saves — there is no separate confirm key, because every
    /// edit here is reversible with Backspace and a modal that silently discarded
    /// your choices would be worse than one that saved a change you then undo.
    /// A failed write keeps the modal open with the error rather than closing over
    /// edits it did not persist.
    pub(super) fn close_and_save_task_models(&mut self) -> bool {
        match self.save_task_models() {
            Ok(path) => {
                self.modal = None;
                self.push_system_message(format!("Modelos por tarea guardados en {}", path));
            }
            Err(error) => {
                if let Some(AppModal::TaskModels(modal)) = self.modal.as_mut() {
                    modal.error = Some(error);
                }
            }
        }
        true
    }

    /// Persist the modal's rows into `[workloads]`, replacing only the current
    /// mode's sub-table — the other mode's preferences are left untouched.
    fn save_task_models(&mut self) -> std::result::Result<String, String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let Some(AppModal::TaskModels(modal)) = self.modal.as_ref() else {
            return Err("no task-models modal open".to_string());
        };
        let rows = workloads_from_modal(modal);
        let mut all = config.workloads.take().unwrap_or_default();
        if modal.is_server {
            all.server = rows.server;
        } else {
            all.direct = rows.direct;
        }
        config.workloads = Some(all);
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    /// Type into the free-text model cell (only reachable for a provider with
    /// no cached model list — `TaskModelsModal::type_char` ignores it otherwise).
    pub(super) fn task_models_type_char(&mut self, c: char) {
        if let Some(AppModal::TaskModels(modal)) = self.modal.as_mut() {
            modal.type_char(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_options() -> Vec<(Vec<String>, Vec<(String, Vec<String>)>)> {
        // Providers with NO cached model lists, so the model cell is free text
        // in every row — the simplest state for these save/clear tests.
        vec![
            (vec!["(heredado)".to_string(), "local".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
        ]
    }

    #[test]
    fn saving_writes_only_the_rows_that_were_set_and_only_for_this_mode() {
        // The modal must not stamp every task into the file the first time it is
        // opened and closed — an untouched row is an absent key, not an empty one.
        let mut modal = TaskModelsModal::new(true, "pidiendo a Aura".into(), fixture_options());
        modal.selected = 0; // Título
        modal.provider_index[0] = 1;
        modal.model_text[0] = "qwen3.6-4b".into();

        let workloads = workloads_from_modal(&modal);
        assert_eq!(workloads.server.len(), 1);
        assert_eq!(
            workloads.server["title"].model.as_deref(),
            Some("qwen3.6-4b")
        );
        assert!(
            workloads.direct.is_empty(),
            "the other mode must be untouched"
        );
    }

    #[test]
    fn an_inherited_row_removes_a_previously_saved_preference() {
        // Backspace must actually delete the key, not leave a stale one behind
        // that the resolver keeps honouring.
        let mut modal = TaskModelsModal::new(true, "pidiendo a Aura".into(), fixture_options());
        modal.provider_index[0] = 1;
        modal.model_text[0] = "qwen3.6-4b".into();
        modal.clear_selected_row();
        assert!(workloads_from_modal(&modal).server.is_empty());
    }

    #[test]
    fn a_direct_modal_saves_into_the_direct_block() {
        let mut modal = TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            fixture_options(),
        );
        modal.provider_index[1] = 1;
        modal.model_text[1] = "small-chat".into();
        let workloads = workloads_from_modal(&modal);
        assert!(workloads.server.is_empty());
        assert_eq!(
            workloads.direct["web_filter"].model.as_deref(),
            Some("small-chat")
        );
    }
}
