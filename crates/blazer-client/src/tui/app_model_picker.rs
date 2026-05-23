use super::*;

use blazer_common::llm::fetch_openai_compat_models;

impl App {
    pub(super) fn open_model_picker_modal(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        models: Vec<String>,
        current_model: Option<String>,
    ) -> String {
        if models.is_empty() {
            return "El provider actual no anunció modelos para mostrar.".into();
        }

        let selected = current_model
            .as_ref()
            .and_then(|current| models.iter().position(|model| model == current))
            .unwrap_or(0);

        self.modal = Some(AppModal::ModelPicker(ModelPickerModal {
            title: title.into(),
            subtitle: subtitle.into(),
            all_models: models.clone(),
            filtered_indices: (0..models.len()).collect(),
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
        }));
        self.modal_scroll = 0;
        "Selector de modelos abierto. Usa ↑↓ y Enter para elegir, escribe para filtrar.".into()
    }

    pub(super) fn open_model_picker(&mut self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                let server_url = Self::resolved_server_url();
                let active_provider_id = self
                    .server_backend_state
                    .as_ref()
                    .map(|state| state.active_provider_id.clone())
                    .or_else(|| {
                        self.refresh_server_backend_state()
                            .ok()
                            .map(|state| state.active_provider_id)
                    });

                match active_provider_id {
                    Some(provider_id) => {
                        let refreshed =
                            Self::refresh_server_backend_models(&server_url, &provider_id);
                        let state = match refreshed {
                            Ok(state) => {
                                self.update_server_backend_cache(state.clone());
                                state
                            }
                            Err(refresh_error) => match self.refresh_server_backend_state() {
                                Ok(state) => {
                                    let picker_msg = if let Some(provider) = state
                                        .providers
                                        .iter()
                                        .find(|provider| provider.id == state.active_provider_id)
                                    {
                                        self.open_model_picker_modal(
                                            format!(
                                                "Modelos de {}",
                                                provider_kind_label(&provider.provider)
                                            ),
                                            format!(
                                                "Server {}  │  {}  │  lista cacheada",
                                                server_url,
                                                provider_kind_label(&provider.provider)
                                            ),
                                            provider.models.clone(),
                                            state.active_model.clone(),
                                        )
                                    } else {
                                        "No se encontró el provider activo en la respuesta del server.".into()
                                    };
                                    return format!(
                                        "{}\nNo se pudieron refrescar modelos ahora mismo: {}",
                                        picker_msg, refresh_error
                                    );
                                }
                                Err(snapshot_error) => {
                                    return format!(
                                        "No se pudieron leer los modelos del server: {} (refresh también falló: {})",
                                        snapshot_error, refresh_error
                                    );
                                }
                            },
                        };

                        if let Some(provider) = state
                            .providers
                            .iter()
                            .find(|provider| provider.id == state.active_provider_id)
                        {
                            self.open_model_picker_modal(
                                format!("Modelos de {}", provider_kind_label(&provider.provider)),
                                format!(
                                    "Server {}  │  {}",
                                    server_url,
                                    provider_kind_label(&provider.provider)
                                ),
                                provider.models.clone(),
                                state.active_model.clone(),
                            )
                        } else {
                            "No se encontró el provider activo en la respuesta del server.".into()
                        }
                    }
                    None => "No se pudo resolver el provider activo del server.".into(),
                }
            }
            _ => match Self::active_provider_config() {
                Ok(provider_config) => match tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current()
                        .block_on(fetch_openai_compat_models(&provider_config))
                }) {
                    Ok(models) => self.open_model_picker_modal(
                        "Modelos directos",
                        provider_config.base_url.clone(),
                        models,
                        provider_config.model_name.clone(),
                    ),
                    Err(error) => format!("No se pudieron consultar modelos: {}", error),
                },
                Err(error) => format!("Configura primero el provider: {}", error),
            },
        }
    }

    pub(super) fn move_model_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        let next = (current + delta).clamp(0, len - 1) as usize;
        modal.selected = next;
        true
    }

    pub(super) fn update_model_picker_filter_word(&mut self, _backspace: bool) -> bool {
        // Model picker filter doesn't have word-boundary logic yet — no-op placeholder
        // so Ctrl+Backspace doesn't fall through to the main input.
        matches!(self.modal, Some(AppModal::ModelPicker(_)))
    }

    pub(super) async fn confirm_model_picker(&mut self) -> bool {
        let Some(AppModal::ModelPicker(_)) = self.modal.as_ref() else {
            return false;
        };
        let Some(model) = self.current_model_picker_model() else {
            self.push_system_message("No hay modelos que coincidan con el filtro actual.");
            return true;
        };

        self.close_modal();
        let message = self.set_model_for_current_connection(&model);
        self.push_system_message(message);
        true
    }
}
