//! App-level handlers for the `/models` per-task model modal.

use super::modals::{
    task_slot_display, AppModal, ModelPickerModal, PickerTarget, ProviderPickerEntry,
    ProviderPickerModal, ProviderPickerSource, TaskModelsModal,
};
use super::models::TaskModelPref;
use super::models::{
    BlazerClientToml, BlazerClientTomlConnection, BlazerClientTomlRecap, ServerBackendStateView,
};
use super::task_models::{
    recap_provider_options, recap_settings, task_model_options, TaskSlot, RECAP_OFF,
};
use super::App;
use crate::tui::i18n;

/// The stored form of what the modal currently shows, for the modal's mode
/// only. Rows that inherit (provider index 0) or carry no model are absent —
/// an untouched row must not be stamped into the file. The "Por defecto" row
/// is not a task: it changes `[connection]`, not `[workloads]`. The Recap row
/// is not one either: since 03-12 it is a switch as well as a pair, and it
/// lives in `[recap]` alone (`recap_from_modal`).
fn workloads_from_modal(modal: &TaskModelsModal) -> super::models::BlazerClientTomlWorkloads {
    let mut out = super::models::BlazerClientTomlWorkloads::default();
    for (i, slot) in modal.rows.iter().enumerate() {
        if *slot == TaskSlot::Default || *slot == TaskSlot::Recap || modal.provider_index[i] == 0 {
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

/// Which row a slot occupies in `/models`. The rows are `TaskSlot::ALL` in
/// order and the option lists are built in that same order, so one index names
/// the row in both.
fn modal_row_of(slot: TaskSlot) -> Option<usize> {
    TaskSlot::ALL.iter().position(|candidate| *candidate == slot)
}

/// What the Recap row means, as `[recap]` will hold it.
///
/// The row is a switch and a pair at once: «(apagado)» is off, «(heredado)» is
/// on with the session's own model (no pair), and a provider is on with that
/// pair. Choosing off DROPS the pair — `[recap]` is one home for one state,
/// and a pair kept behind a «no» would turn itself back on the moment somebody
/// read it as a preference; choosing a model again is the same gesture that
/// turned it on the first time.
fn recap_from_modal(modal: &TaskModelsModal) -> Option<BlazerClientTomlRecap> {
    let row = modal
        .rows
        .iter()
        .position(|slot| *slot == TaskSlot::Recap)?;
    let selected = modal.provider_label_for(row);
    if selected.as_deref() == Some(RECAP_OFF) {
        return Some(BlazerClientTomlRecap {
            enabled: Some(false),
            provider: None,
            model: None,
        });
    }
    Some(BlazerClientTomlRecap {
        enabled: Some(true),
        provider: modal.provider_for(row),
        model: modal.selected_model_for(row),
    })
}

/// Apply the "Por defecto" row to `[connection]`. In direct mode this is the
/// model/provider a new session inherits. In server mode the pair belongs to
/// the server (`POST /api/backend/default`, pushed by `save_task_models`), and
/// what lands here is this installation's memory of it: the row still knows
/// the pair before the first `/api/backend` answer arrives, and it is what a
/// new session inherits meanwhile.
fn apply_default_row(modal: &TaskModelsModal, config: &mut BlazerClientToml) {
    let Some(row) = modal
        .rows
        .iter()
        .position(|slot| *slot == TaskSlot::Default)
    else {
        return;
    };
    let (Some(provider), Some(model)) = (
        modal.provider_for(row),
        modal.selected_model_for(row),
    ) else {
        return;
    };
    let connection = config
        .connection
        .get_or_insert_with(|| BlazerClientTomlConnection {
            mode: Some(if modal.is_server { "server" } else { "direct" }.into()),
            auth_namespace: Some("tui".into()),
            ..BlazerClientTomlConnection::default()
        });
    if modal.is_server {
        connection.server_provider = Some(provider);
        connection.server_model = Some(model);
    } else {
        connection.provider = Some(provider);
        connection.model = Some(model);
        connection.model_name = None;
    }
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
        // A key saved with `/key` is in the auth store, not in a providers
        // file: asking the configured catalogue alone hid the provider this
        // very TUI runs on (same defect the agents form had).
        let namespaces = blazer_common::auth_lookup_namespaces(
            self.connection_snapshot
                .auth_namespace
                .as_deref()
                .or(Some("tui")),
        );
        let direct_catalog =
            blazer_common::llm::load_keyed_provider_catalog(cwd.as_deref(), &namespaces);
        // Read once: the switch below, the prefill and the save all have to be
        // looking at the same file.
        let config = Self::load_client_toml_for_write()
            .ok()
            .map(|(_, config)| config);
        let mode = if is_server { "server" } else { "direct" };
        let recap = config
            .as_ref()
            .map(|config| recap_settings(config, mode))
            .unwrap_or_default();
        let mut options: Vec<(Vec<String>, Vec<(String, Vec<String>)>)> = TaskSlot::ALL
            .iter()
            .map(|slot| task_model_options(*slot, is_server, &server_providers, &direct_catalog))
            .collect();
        // The Recap row is a switch as well as a pair (03-12): its provider
        // list says which state the row is in before the person touches it.
        if let Some(row) = modal_row_of(TaskSlot::Recap) {
            let providers = std::mem::take(&mut options[row].0);
            options[row].0 = recap_provider_options(providers, recap.enabled);
        }
        let header = if is_server {
            i18n::t(
                &self.lang,
                "task-models-header-server",
                &[("url", &self.resolved_server_url_snapshot())],
            )
            .to_string()
        } else {
            i18n::t_simple(&self.lang, "task-models-header-direct").to_string()
        };
        let mut modal = TaskModelsModal::new(is_server, header, options);
        if let Some(config) = config.as_ref() {
            if let Some(workloads) = config.workloads.as_ref() {
                let entries = if is_server {
                    &workloads.server
                } else {
                    &workloads.direct
                };
                let rows = modal.rows.clone();
                for (i, slot) in rows.iter().enumerate() {
                    let Some(pref) = entries.get(slot.as_str()) else {
                        continue;
                    };
                    // One path for the prefill and for what the pickers leave
                    // behind: a saved model the provider no longer lists stays
                    // as one more option instead of being shown as «(heredado)»
                    // and dropped on the next save.
                    if pref.provider.is_some() || pref.model.is_some() {
                        modal.set_row(i, pref.provider.as_deref(), pref.model.as_deref());
                    }
                }
            }
        }
        // The Recap row opens on what `[recap]` says, not on `[workloads]`:
        // off sits on its «off» entry (whatever pair an older file may still
        // carry, it is not in force), on sits on its pair, and «on with the
        // session's own model» sits on «(heredado)». Opening and Escaping
        // therefore writes nothing at all, because the row already says what
        // the file says.
        if let Some(row) = modal_row_of(TaskSlot::Recap) {
            if recap.enabled {
                modal.set_row(row, recap.provider.as_deref(), recap.model.as_deref());
            }
        }
        // Server mode: the decision row (the `auto`-mode reviewer) is the
        // SERVER's route, so it opens on what the server reports rather than
        // on a local `[workloads]` entry — that is where it is saved too, and
        // the web's Routing edits the same row. A server with none shows
        // «(heredado)», which means "no reviewer" and is written as such.
        if is_server {
            if let Some(row) = modal
                .rows
                .iter()
                .position(|slot| *slot == TaskSlot::Decision)
            {
                if let Some(state) = self.server_backend_state.as_ref() {
                    // Unconditionally: the server is the truth for this row, so
                    // a stale local entry cannot be shown as if it were in
                    // force — and then re-applied on save.
                    modal.set_row(
                        row,
                        state.configured_decision_provider_id.as_deref(),
                        state.configured_decision_model.as_deref(),
                    );
                }
            }
        }
        // The "Por defecto" row starts on the pair new sessions inherit now:
        // `[connection]` in direct mode, the server's own default in server
        // mode — its `defaultModel`, not the provider's own model.
        if let Some(row) = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Default)
        {
            let (model, provider) = self.default_session_pair();
            if provider.is_some() || model.is_some() {
                modal.set_row(row, provider.as_deref(), model.as_deref());
            }
        }
        self.modal = Some(AppModal::TaskModels(modal));
        // The pointer and the shared window start at the top of the rows.
        self.modal_scroll = 0;
    }

    /// Key handling while the modal is open. Returns true when the key was
    /// consumed, so the run loop can short-circuit.
    pub(super) fn handle_task_models_key(&mut self, key: crossterm::event::KeyEvent) -> bool {
        // The generation tiers modal takes the same keys and is routed from
        // the same places in the run loop.
        if matches!(self.modal, Some(AppModal::GenerationTiers(_))) {
            return self.handle_generation_tiers_key(key);
        }
        let Some(AppModal::TaskModels(modal)) = self.modal.as_ref() else {
            return false;
        };
        let row = modal.selected;
        match key.code {
            // Enter borrows the provider and model pickers, with the search
            // and the mouse they already have, instead of cycling one model
            // at a time (decided 11-11). The row is written only at the end of
            // the trip, so Escaping out of it changes nothing.
            crossterm::event::KeyCode::Enter => return self.open_task_row_provider_picker(row),
            crossterm::event::KeyCode::Esc => return self.close_and_save_task_models(),
            _ => {}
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
            // Backspace: back to `(heredado)`. A provider that never had a
            // cached list still takes a hand-typed id (`type_char`).
            crossterm::event::KeyCode::Backspace => modal.clear_selected_row(),
            _ => return false,
        }
        true
    }

    /// Enter on a row: set `/models` aside and open that row's provider list.
    fn open_task_row_provider_picker(&mut self, row: usize) -> bool {
        let Some(AppModal::TaskModels(modal)) = self.modal.take() else {
            return false;
        };
        self.parked_task_models = Some(modal);
        self.task_picker_row = Some(row);
        self.task_picker_provider = None;
        self.open_provider_picker_for_parked_row()
    }

    /// The provider list of the parked row, built from the row's own options.
    /// Not `/provider`'s list: that one carries keys, accounts and add-flows,
    /// none of which mean anything inside `/models`.
    fn open_provider_picker_for_parked_row(&mut self) -> bool {
        let (Some(row), Some(modal)) = (self.task_picker_row, self.parked_task_models.as_ref())
        else {
            return false;
        };
        let Some(providers) = modal.provider_options.get(row) else {
            return false;
        };
        // The row's own entry, sentinel included: «(heredado)» and the recap's
        // «(apagado)» are what a row with no provider says, and the picker has
        // to mark the one the row is actually on.
        let current = self
            .task_picker_provider
            .clone()
            .or_else(|| modal.provider_label_for(row));
        let entries: Vec<ProviderPickerEntry> = providers
            .iter()
            .map(|id| ProviderPickerEntry {
                label: id.clone(),
                // A borrow from `/models` has nothing to add, connect or
                // unlock: the provider is already known to this row.
                detail: String::new(),
                provider_id: id.clone(),
                current: current.as_deref() == Some(id.as_str())
                    || (current.is_none() && id == crate::tui::task_models::INHERITED),
                source: ProviderPickerSource::TaskRow,
                api_key_configured: true,
                api_key_env: None,
                provider_kind: None,
                base_url: None,
                model_name: None,
                configured: true,
            })
            .collect();
        let selected = entries.iter().position(|entry| entry.current).unwrap_or(0);
        self.modal = Some(AppModal::ProviderPicker(ProviderPickerModal {
            title: i18n::t(
                &self.lang,
                "task-models-picker-provider",
                &[("row", &task_slot_display(self, modal.rows[row]))],
            )
            .to_string(),
            subtitle: modal.header.clone(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
            api_key_step: None,
            target: PickerTarget::TaskRow,
            // This list comes from `load_keyed_provider_catalog`, which already
            // leaves out a provider the person switched off (lote 163): a
            // `/models` row is a choice, not the switch.
            disabled: Vec::new(),
        }));
        self.modal_scroll = 0;
        true
    }

    /// The provider list's Enter: keep the name and open its models. A
    /// provider with no cached list has nothing to pick from, so the provider
    /// is the whole choice and the rows come back.
    pub(super) fn apply_task_row_provider(&mut self, provider: &str) -> bool {
        let Some(row) = self.task_picker_row else {
            return false;
        };
        let Some(modal) = self.parked_task_models.as_ref() else {
            return false;
        };
        self.task_picker_provider = Some(provider.to_string());
        // A sentinel is a choice of its own — «(apagado)» on the recap row is
        // how the automatic recap is turned off — so it lands on the row by
        // name instead of being read as "no provider" and dropped.
        let sentinel = crate::tui::task_models::is_row_sentinel(provider);
        let chosen = (!sentinel).then_some(provider);
        let models = modal.model_options_for_provider(row, chosen);
        if sentinel || models.len() <= 1 {
            return self.finish_task_row(row, Some(provider), None);
        }
        self.modal = Some(AppModal::ModelPicker(ModelPickerModal {
            title: i18n::t(
                &self.lang,
                "task-models-picker-model",
                &[("row", &task_slot_display(self, modal.rows[row]))],
            )
            .to_string(),
            subtitle: modal.header.clone(),
            model_labels: Self::catalog_model_labels(&models),
            model_capabilities: self.catalog_model_capabilities(&models),
            kind: blazer_common::llm::ModelKind::Chat,
            model_kinds: vec![None; models.len()],
            show_all: false,
            filtered_indices: (0..models.len()).collect(),
            all_models: models,
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            target: PickerTarget::TaskRow,
            effort: None,
        }));
        self.modal_scroll = 0;
        true
    }

    /// Back to `/models` with the row settled.
    pub(super) fn finish_task_row(
        &mut self,
        row: usize,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> bool {
        let Some(mut modal) = self.parked_task_models.take() else {
            return false;
        };
        modal.set_row(row, provider, model);
        modal.selected = row;
        self.task_picker_row = None;
        self.task_picker_provider = None;
        self.modal = Some(AppModal::TaskModels(modal));
        self.modal_scroll = 0;
        true
    }

    /// Esc on a picker borrowed by `/models`: one step back, and the row
    /// untouched until a choice is complete.
    pub(super) fn return_to_task_models_from_picker(&mut self) -> bool {
        let target = match self.modal.as_ref() {
            Some(AppModal::ModelPicker(modal)) => modal.target,
            Some(AppModal::ProviderPicker(modal)) => modal.target,
            _ => return false,
        };
        if target != PickerTarget::TaskRow {
            return false;
        }
        if matches!(self.modal, Some(AppModal::ModelPicker(_))) {
            // The model step does not exist on its own: back to the provider
            // list of the same row, with the provider just chosen highlighted.
            return self.open_provider_picker_for_parked_row();
        }
        let Some(modal) = self.parked_task_models.take() else {
            return false;
        };
        self.task_picker_row = None;
        self.task_picker_provider = None;
        self.modal = Some(AppModal::TaskModels(modal));
        self.modal_scroll = 0;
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
                let message = i18n::t(&self.lang, "task-models-saved", &[("path", &path)]);
                self.push_system_message(message);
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
    ///
    /// In SERVER mode two rows are not only local preferences: the decision row
    /// (the `auto`-mode reviewer) and the «Por defecto» row both name something
    /// the server owns, so the choice is written through to it (the same routes
    /// the web's Routing edits) and a failure is reported instead of being
    /// hidden behind a saved file.
    fn save_task_models(&mut self) -> std::result::Result<String, String> {
        let saved = self.persist_task_models()?;
        if let Some(connection) = saved.connection {
            self.connection_snapshot = connection;
            self.reset_session_model_caches();
        }
        if let Some((provider, model)) = saved.default_route {
            let updated = self.set_server_default_pair(&provider, &model)?;
            self.update_server_backend_cache(updated);
        }
        if let Some((provider, model)) = saved.decision_route {
            let updated = Self::update_server_decision_route(
                provider.as_deref().unwrap_or(""),
                model.as_deref(),
            )?;
            self.update_server_backend_cache(updated);
        }
        Ok(saved.path.display().to_string())
    }

    /// The file half of `save_task_models`: `[workloads]`, `[recap]` and
    /// `[connection]`, with no server anywhere in it.
    ///
    /// Split out because the route push below is the only thing here that needs
    /// one, and the automatic recap's switch has to be testable without a relay
    /// to talk to: a test lives on what lands in `client.toml`.
    fn persist_task_models(&mut self) -> std::result::Result<PersistedTaskModels, String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let Some(AppModal::TaskModels(modal)) = self.modal.as_ref() else {
            return Err("no task-models modal open".to_string());
        };
        let mode = if modal.is_server { "server" } else { "direct" };
        // What the file says NOW, read before it is rewritten: the Recap row
        // only touches `[recap]` when it changes something, which is what keeps
        // «open /models, press Esc» from rewriting the table.
        let recap_now = recap_settings(&config, mode);
        let stale_recap_slot = config
            .workloads
            .as_ref()
            .map(|workloads| {
                if modal.is_server {
                    &workloads.server
                } else {
                    &workloads.direct
                }
            })
            .is_some_and(|entries| entries.contains_key(TaskSlot::Recap.as_str()));
        let rows = workloads_from_modal(modal);
        let mut all = config.workloads.take().unwrap_or_default();
        if modal.is_server {
            all.server = rows.server;
        } else {
            all.direct = rows.direct;
        }
        // The Recap row has one home now. Whatever `[workloads]` said for this
        // mode is dropped, so the table and the slot can never disagree about
        // whether the automatic recap runs — an old slot is migrated into
        // `[recap]` below, before it goes.
        if modal.is_server {
            all.server.remove(TaskSlot::Recap.as_str());
        } else {
            all.direct.remove(TaskSlot::Recap.as_str());
        }
        if let Some(desired) = recap_from_modal(modal) {
            let unchanged = if desired.enabled == Some(true) {
                recap_now.enabled
                    && recap_now.provider == desired.provider
                    && recap_now.model == desired.model
            } else {
                !recap_now.enabled
            };
            // Unchanged and no slot: `[recap]` is not written, not even
            // normalised, so the bytes stay the person's own (comments and key
            // order included). A slot left from lote 68 is migrated here: the
            // table takes over the state the slot described, so turning the
            // recap off still works after the slot is gone.
            if !unchanged || stale_recap_slot {
                config.recap = Some(desired);
            }
        }
        let decision_route = if modal.is_server {
            Some(Self::decision_route_from_modal(modal))
        } else {
            None
        };
        // Read before the file is written: the comparison is against what the
        // SERVER says (its cached state), and the save below replaces this
        // process's copy of `[connection]` — a fallback source for that pair
        // when the state has not arrived yet.
        let default_route =
            Self::default_route_from_modal(modal, self.server_backend_state.as_ref());
        config.workloads = Some(all);
        apply_default_row(modal, &mut config);
        Self::save_client_toml(&path, &config)?;
        Ok(PersistedTaskModels {
            connection: config.connection.clone(),
            default_route,
            decision_route,
            path,
        })
    }

    /// The decision row of the modal as `(provider, model)`, with `(heredado)`
    /// and an empty model collapsed to "nothing chosen". The server reads an
    /// empty provider as "no reviewer", which is exactly what the row means
    /// when it inherits.
    fn decision_route_from_modal(modal: &TaskModelsModal) -> (Option<String>, Option<String>) {
        let Some(row) = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Decision)
        else {
            return (None, None);
        };
        let provider = modal.provider_for(row);
        match provider {
            Some(provider) => (Some(provider), modal.selected_model_for(row)),
            None => (None, None),
        }
    }

    /// The «Por defecto» row as the pair to write on the server, when the
    /// person changed it. `None` means "leave the server alone": direct mode
    /// has no server default, an inherited row names nothing, and a row that
    /// already says what the server says is not a choice.
    ///
    /// Both halves are required. A provider without a model is `(heredado)` on
    /// the model side, and the server reads a missing model as "keep the one
    /// you have" — which would move the previous provider's model onto the new
    /// one.
    fn default_route_from_modal(
        modal: &TaskModelsModal,
        server_state: Option<&ServerBackendStateView>,
    ) -> Option<(String, String)> {
        if !modal.is_server {
            return None;
        }
        let row = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Default)?;
        let provider = modal.provider_for(row)?;
        let model = modal.selected_model_for(row)?;
        let already = super::app_session_model::server_default_pair(server_state, None, None);
        if already == (Some(model.clone()), Some(provider.clone())) {
            return None;
        }
        Some((provider, model))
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
    use super::App;

    fn fixture_options() -> Vec<(Vec<String>, Vec<(String, Vec<String>)>)> {
        // Providers with NO cached model lists, so the model cell is free text
        // in every row — the simplest state for these save/clear tests. One
        // entry per row of the modal, in `TaskSlot::ALL` order: título, filtro
        // web, visión, recap, revisión, la compactación, el revisor del modo
        // auto y «Por defecto».
        vec![
            (vec!["(heredado)".to_string(), "local".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string(), "local".to_string()], vec![]),
            (vec!["(heredado)".to_string(), "local".to_string()], vec![]),
            (vec!["(heredado)".to_string(), "local".to_string()], vec![]),
        ]
    }

    /// Every row is on screen at the size a terminal is most likely to be.
    /// The modal grows with the rows, and a row nobody can see is a setting
    /// nobody can change: adding «Revisión» brought the rows to eight and the
    /// height to thirty lines, which is exactly a common terminal.
    #[test]
    fn every_row_is_drawn_on_a_small_terminal() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.modal = Some(AppModal::TaskModels(TaskModelsModal::new(
            false,
            "directo".into(),
            fixture_options(),
        )));

        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|frame| crate::tui::modals::render_task_models_modal(frame, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        for slot in TaskSlot::ALL {
            let label = crate::tui::modals::task_slot_display(&app, slot);
            assert!(
                screen.contains(&label),
                "the «{label}» row is not on screen:\n{screen}"
            );
        }
    }

    /// The `/models` rows are filled from the same catalogue the agents form
    /// reads, so they were blind to the same thing: a provider whose key lives
    /// in the auth store (`/key`) was missing from every row.
    #[test]
    fn a_provider_with_a_stored_key_offers_itself_in_the_task_rows() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let anchor = std::env::current_dir().ok();
        let configured: Vec<String> =
            blazer_common::llm::load_configured_provider_catalog(anchor.as_deref())
                .into_iter()
                .map(|entry| entry.id)
                .collect();
        let candidate = blazer_common::llm::load_direct_provider_catalog_shared(anchor.as_deref())
            .iter()
            .find(|entry| !configured.contains(&entry.id) && !entry.models.is_empty())
            .cloned()
            .expect("the catalogue knows a provider this machine has not configured");
        blazer_common::auth::store_provider_api_key("tui", &candidate.id, "clave-guardada")
            .expect("the auth store is writable");

        let mut app = App::default();
        app.open_task_models_modal();

        let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
            panic!("the /models modal did not open");
        };
        assert!(
            modal
                .provider_options
                .iter()
                .flatten()
                .any(|id| id == &candidate.id),
            "the provider behind the stored key is offered: {:?}",
            modal.provider_options
        );
    }

    /// A saved model the provider's list no longer has (renamed upstream, or a
    /// list that was never refreshed) used to be held as free text while the
    /// cell drew the dropdown — so the row read «(heredado)» and the next save
    /// threw the model away. It is one more option of the row's selector now,
    /// the same way the agent form keeps a saved model.
    #[test]
    fn a_saved_model_the_provider_no_longer_lists_stays_in_the_row() {
        let options = vec![
            (
                vec!["(heredado)".to_string(), "local".to_string()],
                vec![(
                    "local".to_string(),
                    vec!["modelo-nuevo".to_string()],
                )],
            ),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
        ];
        let mut modal = TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            options,
        );

        modal.set_row(0, Some("local"), Some("modelo-viejo"));
        assert!(
            modal.model_is_dropdown_mode_for(0),
            "the provider does have a list, so the row stays a selector"
        );
        assert_eq!(
            modal.current_model_options_for(0),
            vec![
                "(heredado)".to_string(),
                "modelo-nuevo".to_string(),
                "modelo-viejo".to_string()
            ],
            "the saved model is one more option"
        );
        assert_eq!(modal.model_cell(0), "modelo-viejo", "and the row shows it");
        assert_eq!(
            modal.selected_model_for(0).as_deref(),
            Some("modelo-viejo")
        );

        // A provider with no list at all keeps taking a hand-typed id: the
        // extra option is not what makes a row a selector.
        modal.set_row(1, Some("suelto"), Some("inventado"));
        assert!(!modal.model_is_dropdown_mode_for(1));
        assert_eq!(modal.model_text[1], "inventado");
        assert_eq!(modal.selected_model_for(1).as_deref(), Some("inventado"));
    }

    #[test]
    fn the_default_row_is_not_written_as_a_workload() {
        let mut modal = TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            fixture_options(),
        );
        let row = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Default)
            .unwrap();
        modal.set_row(row, Some("local"), Some("modelo-defecto"));

        let workloads = workloads_from_modal(&modal);
        assert!(
            !workloads.direct.contains_key("default"),
            "the default row belongs to [connection], not [workloads]"
        );
    }

    #[test]
    fn the_direct_default_row_writes_the_connection() {
        let mut modal = TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            fixture_options(),
        );
        let row = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Default)
            .unwrap();
        modal.set_row(row, Some("local"), Some("modelo-defecto"));

        let mut config = BlazerClientToml::default();
        apply_default_row(&modal, &mut config);

        let connection = config.connection.expect("connection written");
        assert_eq!(connection.mode.as_deref(), Some("direct"));
        assert_eq!(connection.provider.as_deref(), Some("local"));
        assert_eq!(connection.model.as_deref(), Some("modelo-defecto"));
    }

    #[test]
    fn the_server_default_row_is_prepared_without_writing_to_the_server() {
        let mut modal = TaskModelsModal::new(
            true,
            "pidiendo al servidor".into(),
            fixture_options(),
        );
        let row = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Default)
            .unwrap();
        modal.set_row(row, Some("local"), Some("modelo-defecto"));

        let mut config = BlazerClientToml::default();
        apply_default_row(&modal, &mut config);

        let connection = config.connection.expect("connection prepared");
        assert_eq!(connection.mode.as_deref(), Some("server"));
        assert_eq!(connection.server_provider.as_deref(), Some("local"));
        assert_eq!(connection.server_model.as_deref(), Some("modelo-defecto"));
        assert!(
            connection.provider.is_none(),
            "the server default must not overwrite the direct connection"
        );
    }

    #[test]
    fn saving_writes_only_the_rows_that_were_set_and_only_for_this_mode() {
        // The modal must not stamp every task into the file the first time it is
        // opened and closed — an untouched row is an absent key, not an empty one.
        let mut modal = TaskModelsModal::new(
            true,
            "pidiendo al servidor".into(),
            fixture_options(),
        );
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
        let mut modal = TaskModelsModal::new(
            true,
            "pidiendo al servidor".into(),
            fixture_options(),
        );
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

    #[test]
    fn the_decision_row_saves_under_the_decision_key() {
        // The auto-mode reviewer is a task row like the title and the web
        // filter: what it saves is `[workloads] decision`, the same key the
        // server's decision route goes by.
        let mut modal = TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            fixture_options(),
        );
        let row = modal
            .rows
            .iter()
            .position(|slot| slot.as_str() == "decision")
            .expect("the decision row exists");
        modal.provider_index[row] = 1;
        modal.model_text[row] = "d1-2B".into();

        let workloads = workloads_from_modal(&modal);
        assert_eq!(workloads.direct["decision"].model.as_deref(), Some("d1-2B"));
    }

    fn task_models_screen(app: &mut App) -> String {
        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        terminal
            .draw(|frame| crate::tui::modals::render_task_models_modal(frame, app, &theme))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn app_with_decision_row() -> App {
        let mut app = App::default();
        app.modal = Some(AppModal::TaskModels(TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            fixture_options(),
        )));
        if let Some(AppModal::TaskModels(modal)) = app.modal.as_mut() {
            modal.selected = modal
                .rows
                .iter()
                .position(|slot| slot.as_str() == "decision")
                .expect("the decision row exists");
        }
        app
    }

    #[tokio::test]
    async fn the_decision_row_says_revisor_del_modo_auto_in_spanish() {
        let mut app = app_with_decision_row();
        app.lang = crate::tui::i18n::lang_es();

        let screen = task_models_screen(&mut app);
        assert!(
            screen.contains("Revisor del modo auto"),
            "the row's Spanish name is on screen: {screen:?}"
        );
    }

    /// The row collapses to "nothing chosen" exactly when it inherits: the
    /// server reads an empty provider as "no reviewer", which is what
    /// `(heredado)` means here.
    #[test]
    fn the_decision_row_clears_the_route_when_it_inherits() {
        let mut modal = TaskModelsModal::new(
            true,
            "pidiendo al servidor".into(),
            fixture_options(),
        );
        assert_eq!(App::decision_route_from_modal(&modal), (None, None));

        let row = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Decision)
            .expect("the decision row exists");
        modal.provider_index[row] = 1;
        modal.model_text[row] = "d1-2B".into();
        assert_eq!(
            App::decision_route_from_modal(&modal),
            (Some("local".to_string()), Some("d1-2B".to_string()))
        );

        modal.selected = row;
        modal.clear_selected_row();
        assert_eq!(
            App::decision_route_from_modal(&modal),
            (None, None),
            "back to (heredado) clears the server's route too"
        );
    }

    #[tokio::test]
    async fn the_decision_row_says_auto_mode_reviewer_in_english() {
        let mut app = app_with_decision_row();
        app.lang = crate::tui::i18n::lang_en();

        let screen = task_models_screen(&mut app);
        assert!(
            screen.contains("auto-mode reviewer"),
            "the row's English name is on screen: {screen:?}"
        );
    }
}

/// What `persist_task_models` left the caller owing: the connection this
/// process must start using, the server routes to push, and the file written.
struct PersistedTaskModels {
    path: std::path::PathBuf,
    connection: Option<BlazerClientTomlConnection>,
    /// The «Por defecto» row, when it names a pair the server does not already
    /// have — `None` in direct mode, when the row inherits, and when the row is
    /// untouched. It is `POST /api/backend/default`.
    default_route: Option<(String, String)>,
    /// The `auto`-mode reviewer row, which lives on the SERVER — `None` in
    /// direct mode, where there is nothing to push.
    decision_route: Option<(Option<String>, Option<String>)>,
}

/// The automatic recap's row (03-12, block A, point 5): off unless somebody
/// asked for it, and the row is where they ask.
///
/// It is a switch as well as a pair, so it is the one row whose provider list
/// changes meaning with the state of the file: «(apagado)» while off (nothing
/// will write a card), «(heredado)» while on (on, with the session's model),
/// plus the «off» entry so there is a way back from on. Everything it saves
/// goes to `[recap]`, never to `[workloads]`.
#[cfg(test)]
mod recap_row_tests {
    use super::*;
    use crate::tui::config_paths::test_override::override_client_config_path;
    use crossterm::event::{KeyCode, KeyEvent};

    struct Fixture {
        app: App,
        path: std::path::PathBuf,
        // After `path`, so both outlive the app: the thread-local override of
        // the config path, and the directory the file lives in.
        _guard: crate::tui::config_paths::test_override::Guard,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        /// A server-mode app on a `client.toml` of this test's own (the
        /// thread-local override: no parallel test reads or writes this file),
        /// with one provider on the server so the rows are the same on every
        /// machine.
        fn new(text: &str) -> Self {
            let dir = tempfile::TempDir::new().expect("temp dir");
            let path = dir.path().join("client.toml");
            std::fs::write(&path, text).expect("write the test config");
            let guard = override_client_config_path(path.clone());
            let mut app = App::default();
            app.connection_snapshot.mode = Some("server".into());
            app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
            app.server_backend_state = Some(
                serde_json::from_value(serde_json::json!({
                    "activeProviderId": "local",
                    "activeProviderLabel": "Local",
                    "activeModel": "m1",
                    "providers": [{
                        "id": "local",
                        "label": "Local",
                        "provider": "openai",
                        "baseUrl": "http://local",
                        "activeModel": "m1",
                        "models": ["m1", "m2"]
                    }]
                }))
                .expect("the server view parses"),
            );
            Self {
                app,
                path,
                _guard: guard,
                _dir: dir,
            }
        }

        fn open(&mut self) {
            self.app.open_task_models_modal();
        }

        fn recap_row(&self) -> usize {
            let Some(AppModal::TaskModels(modal)) = self.app.modal.as_ref() else {
                panic!("the /models modal is open");
            };
            modal
                .rows
                .iter()
                .position(|slot| *slot == TaskSlot::Recap)
                .expect("the Recap row exists")
        }

        fn modal(&self) -> &TaskModelsModal {
            match self.app.modal.as_ref() {
                Some(AppModal::TaskModels(modal)) => modal,
                _ => panic!("the /models modal is open"),
            }
        }

        fn put_row(&mut self, provider: Option<&str>, model: Option<&str>) {
            let row = self.recap_row();
            match self.app.modal.as_mut() {
                Some(AppModal::TaskModels(modal)) => modal.set_row(row, provider, model),
                _ => panic!("the /models modal is open"),
            }
        }

        /// The save, up to the file. Esc runs exactly this (and then pushes the
        /// reviewer's route, which needs a server this test has no reason to
        /// stand up: what the recap's switch writes is the file).
        fn save(&mut self) {
            self.app
                .persist_task_models()
                .expect("the file is written");
        }

        /// Esc closes AND saves `/models` — there is no other key.
        fn escape(&mut self) {
            assert!(
                self.app
                    .handle_task_models_key(KeyEvent::from(KeyCode::Esc)),
                "Esc is the save key of /models"
            );
        }

        fn file(&self) -> String {
            std::fs::read_to_string(&self.path).expect("the config file is there")
        }

        fn saved(&self) -> BlazerClientToml {
            toml::from_str(&self.file()).expect("the saved config parses")
        }

        /// The `[recap]` table as it stands in the file, one block of text:
        /// what the brief asks to keep byte-identical when nothing changed.
        fn recap_table(&self) -> String {
            let text = self.file();
            let start = text.find("[recap]").expect("the recap table is in the file");
            let rest = &text[start..];
            let end = rest[1..]
                .find("\n[")
                .map(|offset| offset + 1)
                .unwrap_or(rest.len());
            rest[..end].trim_end().to_string()
        }

        fn screen(&mut self) -> String {
            let theme = crate::tui::theme::Theme::default();
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 50)).unwrap();
            terminal
                .draw(|frame| {
                    crate::tui::modals::render_task_models_modal(frame, &mut self.app, &theme)
                })
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect()
        }
    }

    /// Off by default: the row says «off», because «(heredado)» would read as
    /// "on, with the session's model" and no card is coming.
    #[test]
    fn with_the_recap_off_the_row_offers_off_instead_of_inherit() {
        let mut fixture = Fixture::new("");
        fixture.app.lang = crate::tui::i18n::lang_es();
        fixture.open();
        let row = fixture.recap_row();
        assert_eq!(
            fixture.modal().provider_options[row].first().map(String::as_str),
            Some("(apagado)"),
            "the stored sentinel: {:?}",
            fixture.modal().provider_options[row]
        );
        let screen = fixture.screen();
        assert!(
            screen.contains("Apagado"),
            "and it is drawn in the language being read: {screen:?}"
        );
    }

    #[test]
    fn with_the_recap_off_the_row_says_off_in_english_too() {
        let mut fixture = Fixture::new("");
        fixture.app.lang = crate::tui::i18n::lang_en();
        fixture.open();
        let screen = fixture.screen();
        assert!(
            screen.contains("Off"),
            "the English word for the off entry: {screen:?}"
        );
    }

    /// On, index 0 is «(heredado)» — on, with the session's model — and the
    /// «off» entry sits right under it: that is the only way back from on.
    #[test]
    fn with_the_recap_on_the_row_offers_inherit_and_off() {
        let mut fixture = Fixture::new("[recap]\nenabled = true\n");
        fixture.open();
        let row = fixture.recap_row();
        assert_eq!(
            fixture.modal().provider_options[row],
            vec![
                "(heredado)".to_string(),
                "(apagado)".to_string(),
                "local".to_string()
            ]
        );
        assert_eq!(
            fixture.modal().provider_for(row),
            None,
            "neither sentence is a provider"
        );
    }

    /// Choosing a model turns it on and saves it in `[recap]`; the old
    /// `[workloads].recap` slot (lote 68) is dropped, because the table is the
    /// one home now.
    #[test]
    fn choosing_a_model_writes_the_switch_and_drops_the_old_slot() {
        let mut fixture = Fixture::new(
            "[workloads.server.recap]\nprovider = \"local\"\nmodel = \"m1\"\n",
        );
        fixture.open();
        fixture.put_row(Some("local"), Some("m2"));
        fixture.save();

        let saved = fixture.saved();
        let recap = saved.recap.expect("[recap] is written");
        assert_eq!(recap.enabled, Some(true));
        assert_eq!(recap.provider.as_deref(), Some("local"));
        assert_eq!(recap.model.as_deref(), Some("m2"));
        let workloads = saved.workloads.unwrap_or_default();
        assert!(
            !workloads.server.contains_key("recap"),
            "one home now: {:?}",
            workloads.server
        );
    }

    /// Choosing «off» turns it off, and the pair goes with it: a pair kept
    /// behind a «no» is how a file starts contradicting its own switch.
    #[test]
    fn choosing_off_writes_an_explicit_false() {
        let mut fixture = Fixture::new(
            "[recap]\nenabled = true\nprovider = \"local\"\nmodel = \"m1\"\n",
        );
        fixture.open();
        fixture.put_row(Some("(apagado)"), None);
        fixture.save();

        let recap = fixture.saved().recap.expect("[recap] is written");
        assert_eq!(recap.enabled, Some(false));
        assert_eq!(recap.provider, None);
        assert_eq!(recap.model, None);
    }

    /// Opening `/models` and pressing Esc without touching anything must leave
    /// the switch exactly as it was: the row already says what the file says,
    /// so nothing is written over it.
    #[test]
    fn opening_and_escaping_leaves_the_recap_table_as_it_was() {
        let mut fixture = Fixture::new(
            "# mi configuración\n[recap]\nenabled = true\nprovider = \"local\"\nmodel = \"m1\"\n",
        );
        let before = fixture.recap_table();
        fixture.open();
        assert_eq!(
            fixture.modal().provider_for(fixture.recap_row()).as_deref(),
            Some("local"),
            "the row opens on the pair the file names"
        );
        fixture.save();

        assert_eq!(
            fixture.recap_table(),
            before,
            "the recap's bytes are the person's own"
        );
        assert_eq!(fixture.saved().recap.and_then(|recap| recap.enabled), Some(true));
    }

    /// The wiring the other tests cannot press: Esc really does close and save
    /// `/models`, and with the recap off it leaves the file without a `[recap]`
    /// table. Direct mode on purpose — there is no server to push anything to.
    #[test]
    fn escape_closes_and_saves_without_inventing_a_recap_table() {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("client.toml");
        std::fs::write(&path, "[ui]\nlang = \"es\"\n").expect("write the test config");
        let _guard = override_client_config_path(path.clone());

        let mut app = App::default();
        app.open_task_models_modal();
        assert!(
            app.handle_task_models_key(KeyEvent::from(KeyCode::Esc)),
            "Esc is the save key of /models"
        );
        assert!(app.modal.is_none(), "and it closes on a save that worked");
        let saved: BlazerClientToml =
            toml::from_str(&std::fs::read_to_string(&path).expect("the file is there")).unwrap();
        assert!(
            saved.recap.is_none(),
            "off is the absence of the table, not a line saying so"
        );
    }

    /// The same, with the recap off: Esc must not stamp `enabled = false` into
    /// a file that never mentioned the table.
    #[test]
    fn opening_and_escaping_with_the_recap_off_writes_no_table() {
        let mut fixture = Fixture::new("[ui]\nlang = \"es\"\n");
        fixture.open();
        fixture.save();

        assert!(
            fixture.saved().recap.is_none(),
            "off is the absence of the table, not a line saying so: {}",
            fixture.file()
        );
    }
}

/// `/models` borrows the provider and model pickers, with their search and
/// their mouse, instead of growing a third list of its own (decided 11-11).
/// Enter on a row opens the provider list; the model list of the chosen
/// provider follows, and the choice lands in the row — never in the active
/// model, which is what those pickers change on their own.
#[cfg(test)]
mod task_row_picker_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent};

    fn app_with_modal() -> App {
        let mut app = App::default();
        let options = vec![
            (
                vec!["(heredado)".to_string(), "local".into(), "otro".into()],
                vec![
                    ("local".to_string(), vec!["m1".into(), "m2".into()]),
                    ("otro".to_string(), vec!["o1".into(), "o2".into()]),
                ],
            ),
            (
                vec!["(heredado)".to_string(), "sinlista".into()],
                vec![],
            ),
            (vec!["(heredado)".to_string()], vec![]),
            (vec!["(heredado)".to_string()], vec![]),
        ];
        app.modal = Some(AppModal::TaskModels(TaskModelsModal::new(
            false,
            "configuración local de esta TUI".into(),
            options,
        )));
        app
    }

    fn press(app: &mut App, code: KeyCode) {
        assert!(
            app.handle_task_models_key(KeyEvent::from(code)),
            "the /models modal must consume {code:?}"
        );
    }

    fn picker_entries(app: &App) -> Vec<String> {
        match app.modal.as_ref() {
            Some(AppModal::ProviderPicker(m)) => m.entries.iter().map(|e| e.label.clone()).collect(),
            _ => panic!("expected the provider picker"),
        }
    }

    #[tokio::test]
    async fn enter_opens_the_provider_list_and_the_choice_fills_the_row() {
        let mut app = app_with_modal();
        if let Some(AppModal::TaskModels(modal)) = app.modal.as_mut() {
            modal.selected = 0;
            modal.provider_index[0] = 1;
            modal.model_index[0] = 2;
        }

        press(&mut app, KeyCode::Enter);
        assert_eq!(
            picker_entries(&app),
            vec!["(heredado)", "local", "otro"],
            "the row's own providers, in their order"
        );

        app.move_provider_picker_selection(2); // "otro"
        assert!(app.confirm_provider_picker().await);
        match app.modal.as_ref() {
            Some(AppModal::ModelPicker(m)) => {
                assert_eq!(m.all_models, vec!["(heredado)", "o1", "o2"], "that provider's models")
            }
            _ => panic!("expected the model picker"),
        }

        app.move_model_picker_selection(2); // "o2"
        assert!(app.confirm_model_picker().await);
        let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
            panic!("the choice must come back to /models");
        };
        assert_eq!(modal.selected, 0, "the row keeps the highlight");
        assert_eq!(modal.selected_model(), Some("o2".to_string()));
        assert_eq!(modal.selected_provider().as_deref(), Some("otro"));
        assert_eq!(
            modal.provider_index[1], 0,
            "the row nobody touched is untouched"
        );
    }

    #[tokio::test]
    async fn esc_from_the_models_goes_back_to_providers_and_then_changes_nothing() {
        let mut app = app_with_modal();
        press(&mut app, KeyCode::Enter);
        app.move_provider_picker_selection(1); // "local"
        assert!(app.confirm_provider_picker().await);
        assert!(matches!(app.modal, Some(AppModal::ModelPicker(_))));

        assert!(app.return_to_task_models_from_picker());
        assert_eq!(
            picker_entries(&app),
            vec!["(heredado)", "local", "otro"],
            "Esc on the models does not leave the provider list"
        );

        assert!(app.return_to_task_models_from_picker());
        let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
            panic!("Esc on the providers returns to /models");
        };
        assert_eq!(modal.selected_provider(), None, "and changes nothing");
        assert_eq!(modal.selected_model(), None);
    }

    #[tokio::test]
    async fn a_provider_with_no_model_list_fills_the_row_and_returns() {
        let mut app = app_with_modal();
        if let Some(AppModal::TaskModels(modal)) = app.modal.as_mut() {
            modal.selected = 1;
        }
        press(&mut app, KeyCode::Enter);
        app.move_provider_picker_selection(1); // "sinlista"
        assert!(app.confirm_provider_picker().await);

        let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
            panic!("no model list to choose from: straight back to /models");
        };
        assert_eq!(modal.selected, 1);
        assert_eq!(modal.selected_provider().as_deref(), Some("sinlista"));
        assert_eq!(modal.selected_model(), None);
    }

    #[tokio::test]
    async fn the_borrowed_provider_list_paints_the_rows_providers() {
        let mut app = app_with_modal();
        press(&mut app, KeyCode::Enter);

        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| {
                crate::tui::modals::render_provider_picker_modal(frame, &mut app, &theme)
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
            screen.contains("local") && screen.contains("otro"),
            "the row's providers are on screen: {screen}"
        );
        assert!(
            screen.contains("Título"),
            "the title names the row it will fill: {screen}"
        );
        assert!(
            screen.contains("elegir"),
            "the hint says what Enter does here: {screen}"
        );
    }

    #[tokio::test]
    async fn a_click_outside_steps_back_instead_of_losing_the_rows() {
        let mut app = app_with_modal();
        if let Some(AppModal::TaskModels(modal)) = app.modal.as_mut() {
            modal.selected = 0;
            modal.provider_index[0] = 1;
        }
        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(app.modal, Some(AppModal::ProviderPicker(_))),
            "Enter must have opened the provider list first"
        );
        app.modal_rendered_area = Some(ratatui::layout::Rect::new(10, 5, 40, 20));

        app.handle_click(0, 0);

        let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
            panic!("a click outside is an Esc: back to /models, not gone");
        };
        assert_eq!(
            modal.provider_index[0], 1,
            "the rows edited before the trip are still there"
        );
        assert!(app.parked_task_models.is_none(), "nothing left parked");
    }

    #[tokio::test]
    async fn the_pickers_opened_for_the_active_model_are_left_alone() {
        // Their Esc belongs to them: only a picker that came from /models
        // hands Esc back to the rows.
        let mut app = app_with_modal();
        app.modal = Some(AppModal::ModelPicker(crate::tui::modals::ModelPickerModal {
            title: "Modelo".into(),
            subtitle: String::new(),
            all_models: vec!["m1".into()],
            model_labels: vec![None],
            model_capabilities: vec![Vec::new()],
            kind: blazer_common::llm::ModelKind::Chat,
            model_kinds: vec![None],
            show_all: false,
            filtered_indices: vec![0],
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            target: crate::tui::modals::PickerTarget::Active,
            effort: None,
        }));

        assert!(!app.return_to_task_models_from_picker());
        assert!(matches!(app.modal, Some(AppModal::ModelPicker(_))));
    }
}

/// The «Por defecto» row: the pair a NEW session inherits.
///
/// Since 2026-12-01 that pair belongs to the server — `POST
/// /api/backend/default`, stored as `default_provider_id`/`default_model` in
/// `routes.json` — and this row said «prepared, not written to the server
/// yet» while it only wrote `[connection]` on this machine. The design's step 5
/// is the endpoint; this is the row that was left without it.
#[cfg(test)]
mod default_row_tests {
    use super::*;
    use crate::tui::config_paths::test_override::override_client_config_path;
    use crossterm::event::{KeyCode, KeyEvent};

    /// A server whose DEFAULT model is not the default provider's own model:
    /// exactly what a restart leaves behind, because `routes.json` keeps the
    /// pair and the provider keeps the model it was configured with.
    const SERVER_STATE: &str = r#"{
        "defaultProviderId": "cloud",
        "defaultModel": "mimo-v2-300b",
        "activeProviderId": "cloud",
        "activeProviderLabel": "Cloud",
        "activeModel": "the-providers-own-model",
        "providers": [
            {"id": "cloud", "label": "Cloud", "provider": "openai",
             "baseUrl": "http://cloud", "activeModel": "the-providers-own-model",
             "models": ["the-providers-own-model", "mimo-v2-300b"]},
            {"id": "local", "label": "Local", "provider": "openai",
             "baseUrl": "http://local", "activeModel": "qwen3.6-4b",
             "models": ["qwen3.6-4b"]}
        ]
    }"#;

    fn server_state() -> ServerBackendStateView {
        serde_json::from_str(SERVER_STATE).expect("the server view parses")
    }

    /// A server-mode app on a `client.toml` of this test's own, pointing at
    /// `server_url` so the save's server calls land on the test's own port.
    fn app_on(
        server_url: &str,
    ) -> (
        App,
        crate::tui::config_paths::test_override::Guard,
        tempfile::TempDir,
    ) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("client.toml");
        std::fs::write(
            &path,
            format!(
                "[ui]\nlang = \"es\"\n\n[connection]\nmode = \"server\"\nserver_url = \"{server_url}\"\n"
            ),
        )
        .expect("write the test config");
        let guard = override_client_config_path(path);
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some(server_url.into());
        app.server_backend_state = Some(server_state());
        (app, guard, dir)
    }

    fn default_row(app: &App) -> usize {
        let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
            panic!("the /models modal is open");
        };
        modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Default)
            .expect("the default row exists")
    }

    fn pick(app: &mut App, provider: &str, model: &str) {
        let row = default_row(app);
        let Some(AppModal::TaskModels(modal)) = app.modal.as_mut() else {
            panic!("the /models modal is open");
        };
        modal.set_row(row, Some(provider), Some(model));
    }

    /// Options shaped like the modal's own: two providers, one model each.
    fn options() -> Vec<(Vec<String>, Vec<(String, Vec<String>)>)> {
        TaskSlot::ALL
            .iter()
            .map(|_| {
                (
                    vec![
                        crate::tui::task_models::INHERITED.to_string(),
                        "cloud".into(),
                        "local".into(),
                    ],
                    vec![
                        ("cloud".to_string(), vec!["mimo-v2-300b".to_string()]),
                        ("local".to_string(), vec!["qwen3.6-4b".to_string()]),
                    ],
                )
            })
            .collect()
    }

    fn modal(is_server: bool) -> TaskModelsModal {
        TaskModelsModal::new(
            is_server,
            if is_server {
                "pidiendo al servidor".into()
            } else {
                "configuración local de esta TUI".into()
            },
            options(),
        )
    }

    fn set(modal: &mut TaskModelsModal, provider: Option<&str>, model: Option<&str>) {
        let row = modal
            .rows
            .iter()
            .position(|slot| *slot == TaskSlot::Default)
            .expect("the default row exists");
        modal.set_row(row, provider, model);
    }

    /// The row has to open on the pair the SERVER says is the default, not on
    /// the model the provider's own config carries.
    #[test]
    fn the_default_row_opens_on_the_pair_the_server_reports() {
        let (mut app, _guard, _dir) = app_on("http://127.0.0.1:9");
        app.open_task_models_modal();
        let row = default_row(&app);
        let Some(AppModal::TaskModels(modal)) = app.modal.as_ref() else {
            panic!("the /models modal is open");
        };
        assert_eq!(modal.provider_for(row).as_deref(), Some("cloud"));
        assert_eq!(
            modal.selected_model_for(row).as_deref(),
            Some("mimo-v2-300b"),
            "the server's default model, not the provider's own"
        );
    }

    /// Closing `/models` without touching the row leaves the server alone: the
    /// row is a setting, and opening it is not a choice.
    #[test]
    fn an_untouched_default_row_is_not_a_pair_to_write() {
        let mut modal = modal(true);
        set(&mut modal, Some("cloud"), Some("mimo-v2-300b"));
        assert_eq!(
            App::default_route_from_modal(&modal, Some(&server_state())),
            None
        );
    }

    /// Choosing another pair is exactly the pair the server has to store.
    #[test]
    fn a_changed_default_row_is_the_pair_to_write() {
        let mut modal = modal(true);
        set(&mut modal, Some("local"), Some("qwen3.6-4b"));
        assert_eq!(
            App::default_route_from_modal(&modal, Some(&server_state())),
            Some(("local".to_string(), "qwen3.6-4b".to_string()))
        );
    }

    /// Direct mode has no server default: the row is `[connection]`, and
    /// nothing is pushed anywhere.
    #[test]
    fn a_direct_modal_has_no_server_default_to_write() {
        let mut modal = modal(false);
        set(&mut modal, Some("local"), Some("qwen3.6-4b"));
        assert_eq!(
            App::default_route_from_modal(&modal, Some(&server_state())),
            None
        );
    }

    /// The whole trip: Esc on `/models` with the row moved is one
    /// `POST /api/backend/default` carrying that pair.
    #[tokio::test(flavor = "multi_thread")]
    async fn escaping_writes_a_changed_default_to_the_server() {
        let (url, seen) = recording_server();
        let (mut app, _guard, _dir) = app_on(&url);
        app.open_task_models_modal();
        pick(&mut app, "local", "qwen3.6-4b");

        assert!(
            app.handle_task_models_key(KeyEvent::from(KeyCode::Esc)),
            "Esc is the save key of /models"
        );

        let requests = seen.lock().unwrap().clone();
        let (line, body) = requests
            .iter()
            .find(|(line, _)| line.contains("/api/backend/default"))
            .unwrap_or_else(|| panic!("the default was written: {requests:?}"));
        assert!(line.starts_with("POST "), "{line}: the default is a POST");
        let body: serde_json::Value = serde_json::from_str(body).expect("the body is JSON");
        assert_eq!(body["providerId"], "local", "{body}");
        assert_eq!(body["modelName"], "qwen3.6-4b", "{body}");
    }

    /// And with the row untouched, Esc writes nothing there: no `select`, no
    /// `default`, nothing that moves the pair a sibling session inherits.
    #[tokio::test(flavor = "multi_thread")]
    async fn escaping_without_a_change_does_not_write_the_default() {
        let (url, seen) = recording_server();
        let (mut app, _guard, _dir) = app_on(&url);
        app.open_task_models_modal();

        assert!(app.handle_task_models_key(KeyEvent::from(KeyCode::Esc)));

        let requests = seen.lock().unwrap().clone();
        assert!(
            !requests
                .iter()
                .any(|(line, _)| line.contains("/api/backend/default")),
            "no default write for a row nobody touched: {requests:?}"
        );
    }

    /// The row used to say, on screen, that it was not written to the server.
    #[test]
    fn the_default_row_shows_the_servers_pair_without_the_unwritten_note() {
        let (mut app, _guard, _dir) = app_on("http://127.0.0.1:9");
        app.lang = crate::tui::i18n::lang_es();
        app.open_task_models_modal();

        let theme = crate::tui::theme::Theme::default();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 50)).unwrap();
        terminal
            .draw(|frame| crate::tui::modals::render_task_models_modal(frame, &mut app, &theme))
            .unwrap();
        let screen: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("Por defecto"), "{screen:?}");
        assert!(
            screen.contains("mimo-v2-300b"),
            "the row shows the server's default model: {screen:?}"
        );
        assert!(
            !screen.contains("sin escribir en el servidor"),
            "the row is written now: {screen:?}"
        );
    }

    /// A `/api/backend` that answers `SERVER_STATE` and keeps every request
    /// line and body it was asked with.
    fn recording_server() -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    ) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = std::sync::Arc::clone(&seen);
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                let _ = reader.read_line(&mut request_line);
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0u8; length];
                let _ = reader.read_exact(&mut body);
                sink.lock().unwrap().push((
                    request_line.trim_end().to_string(),
                    String::from_utf8_lossy(&body).to_string(),
                ));
                let mut stream = stream;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    SERVER_STATE.len(),
                    SERVER_STATE
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (url, seen)
    }
}
