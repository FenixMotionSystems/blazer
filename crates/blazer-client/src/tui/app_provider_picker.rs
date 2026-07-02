use super::*;

use super::text_utils::prev_char_boundary;
use blazer_common::llm::load_direct_provider_catalog;
use blazer_common::{auth_lookup_namespaces, resolve_provider_api_key, store_provider_api_key};
use regex::RegexBuilder;

impl App {
    fn server_response_error(status: reqwest::StatusCode, body: &str) -> String {
        let body = body.trim();
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
            if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                return format!("HTTP {}: {}", status.as_u16(), error);
            }
            if let Some(message) = value.get("message").and_then(|v| v.as_str()) {
                return format!("HTTP {}: {}", status.as_u16(), message);
            }
        }

        if body.is_empty() {
            format!("HTTP {}", status.as_u16())
        } else {
            let preview: String = body.chars().take(240).collect();
            format!("HTTP {}: {}", status.as_u16(), preview)
        }
    }

    pub(super) fn open_provider_picker_modal(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        entries: Vec<ProviderPickerEntry>,
    ) -> String {
        if entries.is_empty() {
            return "No hay providers disponibles para mostrar.".into();
        }

        let selected = entries.iter().position(|entry| entry.current).unwrap_or(0);
        self.modal = Some(AppModal::ProviderPicker(ProviderPickerModal {
            title: title.into(),
            subtitle: subtitle.into(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
            api_key_step: None,
        }));
        self.modal_scroll = 0;
        String::new()
    }

    pub(super) fn refilter_provider_picker(modal: &mut ProviderPickerModal) {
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
                            let haystack =
                                format!("{} {} {}", entry.label, entry.detail, entry.provider_id);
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

    pub(super) fn update_provider_picker_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        // When in API key step, route input to the key field instead of the filter.
        if let Some(ref mut step) = modal.api_key_step {
            if let Some(ch) = push {
                step.input.insert(step.cursor, ch);
                step.cursor += ch.len_utf8();
            } else if backspace && step.cursor > 0 {
                let new_cur = prev_char_boundary(&step.input, step.cursor);
                step.input.remove(new_cur);
                step.cursor = new_cur;
            }
            return true;
        }

        if let Some(ch) = push {
            modal.filter.push(ch);
        } else if backspace {
            modal.filter.pop();
        }

        Self::refilter_provider_picker(modal);
        true
    }

    /// Toggle show/hide for the API key input field. Returns true if consumed.
    pub(super) fn toggle_api_key_visibility(&mut self) -> bool {
        match self.modal.as_mut() {
            Some(AppModal::ProviderPicker(modal)) => {
                let Some(ref mut step) = modal.api_key_step else {
                    return false;
                };
                step.show_key = !step.show_key;
                true
            }
            Some(AppModal::ProviderCustom(modal)) => {
                modal.show_key = !modal.show_key;
                true
            }
            _ => false,
        }
    }

    pub(super) fn move_provider_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        modal.selected = (current + delta).clamp(0, len - 1) as usize;
        true
    }

    pub(super) fn current_provider_picker_entry(&self) -> Option<ProviderPickerEntry> {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let idx = *modal.filtered_indices.get(modal.selected)?;
        modal.entries.get(idx).cloned()
    }

    pub(super) async fn confirm_provider_picker(&mut self) -> bool {
        // If we're already in the API key step, confirm the key.
        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_ref() {
            if modal.api_key_step.is_some() {
                return self.confirm_api_key_step().await;
            }
        }

        let Some(entry) = self.current_provider_picker_entry() else {
            return false;
        };

        if entry.source == ProviderPickerSource::Custom {
            self.open_provider_custom_modal();
            return true;
        }

        if entry.source == ProviderPickerSource::ServerAddable {
            return self.begin_provider_picker_api_key_edit();
        }

        if entry.requires_api_key() && !entry.api_key_configured {
            // Provider needs a key — switch to API key input step instead of confirming.
            return self.begin_provider_picker_api_key_edit();
        }

        self.close_modal();
        self.handle_command(&format!("/provider {}", entry.provider_id));
        true
    }

    pub(super) fn begin_provider_picker_api_key_edit(&mut self) -> bool {
        let Some(entry) = self.current_provider_picker_entry() else {
            return false;
        };
        if entry.source == ProviderPickerSource::Custom {
            self.open_provider_custom_modal();
            return true;
        }
        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
            modal.api_key_step = Some(ApiKeyStep {
                provider_id: entry.provider_id,
                label: entry.label,
                api_key_env: entry.api_key_env,
                provider_kind: entry.provider_kind,
                base_url: entry.base_url,
                model_name: entry.model_name,
                source: entry.source,
                input: String::new(),
                cursor: 0,
                show_key: false,
            });
        }
        true
    }

    pub(super) async fn disconnect_current_provider_picker_entry(&mut self) -> bool {
        let Some(entry) = self.current_provider_picker_entry() else {
            return false;
        };
        if matches!(
            entry.source,
            ProviderPickerSource::ServerAddable | ProviderPickerSource::Custom
        ) {
            return false;
        }
        self.disconnect_provider_from_picker(&entry).await
    }

    async fn disconnect_provider_from_picker(&mut self, entry: &ProviderPickerEntry) -> bool {
        let provider_id = entry.provider_id.clone();
        let label = entry.label.clone();
        let source = entry.source;

        self.close_modal();

        let msg = match source {
            ProviderPickerSource::Server => {
                let server_url = Self::resolved_server_url();
                match Self::remove_server_provider(&server_url, &provider_id) {
                    Ok(updated) => {
                        self.update_server_backend_cache(updated.clone());
                        format!("Provider '{}' desconectado del server.", label)
                    }
                    Err(error) => format!("No se pudo desconectar '{}': {}", label, error),
                }
            }
            ProviderPickerSource::Direct => {
                let auth_namespace = Self::current_client_connection()
                    .ok()
                    .and_then(|connection| connection.auth_namespace)
                    .unwrap_or_else(|| "tui".into());
                let _ = blazer_common::remove_provider_credential(&auth_namespace, &provider_id);
                if let Some(path) = blazer_common::llm::writable_providers_path() {
                    match blazer_common::providers_store::remove_at(&path, &provider_id) {
                        Ok(true) => {
                            let is_current = Self::current_client_connection()
                                .ok()
                                .and_then(|connection| connection.provider)
                                .as_deref()
                                == Some(provider_id.as_str());
                            if is_current {
                                let _ = self.update_client_connection(|connection| {
                                    connection.provider = None;
                                    connection.api_key = None;
                                    connection.api_key_env = None;
                                });
                            }
                            format!("Provider '{}' desconectado.", label)
                        }
                        Ok(false) => format!("Provider '{}' no estaba configurado.", label),
                        Err(error) => format!("No se pudo desconectar '{}': {}", label, error),
                    }
                } else {
                    "No se pudo determinar la ruta de providers.json".into()
                }
            }
            ProviderPickerSource::ServerAddable => "Este provider no está configurado aún.".into(),
            ProviderPickerSource::Custom => "Abre el formulario custom con Enter.".into(),
        };

        self.push_system_message(msg);
        true
    }

    pub(super) async fn confirm_api_key_step(&mut self) -> bool {
        let step = match self.modal.as_mut() {
            Some(AppModal::ProviderPicker(modal)) => modal.api_key_step.take(),
            _ => None,
        };
        let Some(step) = step else {
            return false;
        };

        let provider_id = step.provider_id.clone();
        let api_key = step.input.trim().to_string();

        if api_key.is_empty() && step.source != ProviderPickerSource::ServerAddable {
            // User pressed Enter on empty input — cancel, go back to list.
            return true;
        }

        let msg = match step.source {
            ProviderPickerSource::Server => {
                let server_url = Self::resolved_server_url();
                match Self::update_server_backend_api_key(&server_url, &provider_id, &api_key) {
                    Ok(()) => {
                        // Now select the provider.
                        match Self::select_server_backend(&server_url, &provider_id, None) {
                            Ok(updated) => {
                                self.update_server_backend_cache(updated.clone());
                                let _ = self.remember_server_backend_selection(
                                    &updated.active_provider_id,
                                    updated.active_model.as_deref(),
                                );
                                self.close_modal();
                                format!(
                                    "API key guardada y provider activo en server: {}\nModelo: {}",
                                    Self::server_provider_display_name(&updated),
                                    updated.active_model.unwrap_or_else(|| "—".into())
                                )
                            }
                            Err(error) => {
                                self.close_modal();
                                format!(
                                    "API key guardada pero no se pudo cambiar el provider: {}",
                                    error
                                )
                            }
                        }
                    }
                    Err(error) => {
                        self.close_modal();
                        format!("No se pudo guardar la API key en el server: {}", error)
                    }
                }
            }
            ProviderPickerSource::Direct => {
                let auth_namespace = Self::current_client_connection()
                    .ok()
                    .and_then(|c| c.auth_namespace)
                    .unwrap_or_else(|| "tui".into());
                match store_provider_api_key(&auth_namespace, &provider_id, &api_key) {
                    Ok(_) => {
                        self.close_modal();
                        self.handle_command(&format!("/provider {}", provider_id));
                        format!("API key guardada para {} y provider activado.", provider_id)
                    }
                    Err(error) => {
                        self.close_modal();
                        format!("No se pudo guardar la API key: {}", error)
                    }
                }
            }
            ProviderPickerSource::ServerAddable => {
                let server_url = Self::resolved_server_url();
                match Self::add_server_provider(&server_url, &step, &api_key) {
                    Ok(()) => {
                        self.close_modal();
                        // Refrescar el estado del server con el nuevo provider
                        if let Ok(updated) = self.refresh_server_backend_state() {
                            let _ = self.remember_server_backend_selection(
                                &updated.active_provider_id,
                                updated.active_model.as_deref(),
                            );
                        }
                        format!(
                            "Provider '{}' añadido al server y API key guardada.",
                            provider_id
                        )
                    }
                    Err(error) => {
                        self.close_modal();
                        format!("No se pudo añadir el provider al server: {}", error)
                    }
                }
            }
            ProviderPickerSource::Custom => {
                self.close_modal();
                "Abre el formulario custom con Enter desde el selector.".into()
            }
        };

        self.push_system_message(msg);
        true
    }

    pub(super) fn open_provider_custom_modal(&mut self) {
        self.modal = Some(AppModal::ProviderCustom(ProviderCustomModal::new()));
        self.modal_scroll = 0;
    }

    pub(super) fn provider_custom_cycle_field(&mut self, reverse: bool) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        if reverse {
            modal.focus_prev();
        } else {
            modal.focus_next();
        }
        true
    }

    pub(super) fn provider_custom_cycle_option(&mut self, delta: isize) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.cycle_option(delta)
    }

    pub(super) fn provider_custom_type_char(&mut self, c: char) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.type_char(c);
        modal.error = None;
        true
    }

    pub(super) fn provider_custom_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.paste_text(text);
        modal.error = None;
        true
    }

    pub(super) fn provider_custom_backspace(&mut self) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.backspace();
        modal.error = None;
        true
    }

    pub(super) fn provider_custom_save(&mut self) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };

        let provider_id = modal.id.trim().to_string();
        let label = modal.label.trim().to_string();
        let base_url = modal.base_url.trim().trim_end_matches('/').to_string();
        let model = modal.model.trim().to_string();
        let provider_kind = modal.format.provider_kind().to_string();
        let auth = modal.auth;
        let api_key = modal.api_key.trim().to_string();
        let api_key_env = modal.api_key_env.trim().to_string();

        if provider_id.is_empty() {
            modal.error = Some("Provider ID es obligatorio.".into());
            return true;
        }
        if !provider_id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            modal.error =
                Some("Provider ID solo admite minusculas, digitos, '-' o '_'.".into());
            return true;
        }
        if base_url.is_empty() {
            modal.error = Some("Endpoint base URL es obligatorio.".into());
            return true;
        }
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            modal.error = Some("Endpoint debe empezar por http:// o https://.".into());
            return true;
        }
        if model.is_empty() {
            modal.error = Some("Modelo inicial es obligatorio.".into());
            return true;
        }
        if auth == ProviderCustomAuth::Inline && api_key.is_empty() {
            modal.error = Some("El modo clave inline necesita una API key.".into());
            return true;
        }
        if auth == ProviderCustomAuth::Env && api_key_env.is_empty() {
            modal.error = Some("El modo env necesita una variable de entorno.".into());
            return true;
        }

        let step = ApiKeyStep {
            provider_id: provider_id.clone(),
            label: if label.is_empty() {
                provider_id.clone()
            } else {
                label
            },
            api_key_env: (auth == ProviderCustomAuth::Env).then_some(api_key_env),
            provider_kind: Some(provider_kind),
            base_url: Some(base_url.clone()),
            model_name: Some(model.clone()),
            source: ProviderPickerSource::ServerAddable,
            input: String::new(),
            cursor: 0,
            show_key: false,
        };
        let api_key_for_request = if auth == ProviderCustomAuth::Inline {
            api_key.as_str()
        } else {
            ""
        };
        let server_url = Self::resolved_server_url();
        match Self::add_server_provider(&server_url, &step, api_key_for_request) {
            Ok(()) => {
                self.close_modal();
                if let Ok(updated) = self.refresh_server_backend_state() {
                    self.update_server_backend_cache(updated.clone());
                    let _ = self.remember_server_backend_selection(
                        &updated.active_provider_id,
                        updated.active_model.as_deref(),
                    );
                }
                self.push_system_message(format!(
                    "Provider custom '{}' añadido y activado: {} ({})",
                    provider_id, base_url, model
                ));
            }
            Err(error) => {
                if let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() {
                    modal.error = Some(format!("No se pudo guardar: {}", error));
                }
            }
        }
        true
    }

    pub(super) fn update_server_backend_api_key(
        server_url: &str,
        provider_id: &str,
        api_key: &str,
    ) -> std::result::Result<(), String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let api_key = api_key.trim().to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                    "apiKey": api_key,
                    "apiKeyEnv": if api_key.is_empty() { Some("") } else { None },
                });
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/update", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = res.status();
                let text = res.text().await.map_err(|e| e.to_string())?;
                if !status.is_success() {
                    return Err(Self::server_response_error(status, &text));
                }
                let value =
                    serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                Ok(())
            })
        })
    }

    pub(super) fn remove_server_provider(
        server_url: &str,
        provider_id: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "id": provider_id,
                });
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/remove-provider", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = res.status();
                let text = res.text().await.map_err(|e| e.to_string())?;
                if !status.is_success() {
                    return Err(Self::server_response_error(status, &text));
                }
                let value =
                    serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value(value).map_err(|e| e.to_string())
            })
        })
    }

    /// Añade un provider conocido al server enviando su configuración de catálogo.
    pub(super) fn add_server_provider(
        server_url: &str,
        step: &ApiKeyStep,
        api_key: &str,
    ) -> std::result::Result<(), String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = step.provider_id.trim().to_string();
        let api_key = api_key.trim().to_string();
        let label = step.label.trim().to_string();
        let provider_kind = step.provider_kind.as_deref().unwrap_or("").trim().to_string();
        let base_url = step.base_url.as_deref().unwrap_or("").trim().to_string();
        let model_name = step.model_name.as_deref().unwrap_or("").trim().to_string();
        let api_key_env = step.api_key_env.as_deref().unwrap_or("").trim().to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let mut payload = serde_json::Map::new();
                payload.insert("id".into(), serde_json::Value::String(provider_id));
                if !label.is_empty() {
                    payload.insert("label".into(), serde_json::Value::String(label));
                }
                if !provider_kind.is_empty() {
                    payload.insert("provider".into(), serde_json::Value::String(provider_kind));
                }
                if !base_url.is_empty() {
                    payload.insert("baseUrl".into(), serde_json::Value::String(base_url));
                }
                if !model_name.is_empty() {
                    payload.insert("modelName".into(), serde_json::Value::String(model_name));
                }
                if !api_key.is_empty() {
                    payload.insert("apiKey".into(), serde_json::Value::String(api_key));
                }
                if !api_key_env.is_empty() {
                    payload.insert("apiKeyEnv".into(), serde_json::Value::String(api_key_env));
                }
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/add-provider", base))
                    .json(&serde_json::Value::Object(payload))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                let status = res.status();
                let text = res.text().await.map_err(|e| e.to_string())?;
                if !status.is_success() {
                    return Err(Self::server_response_error(status, &text));
                }
                let value =
                    serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                Ok(())
            })
        })
    }

    pub(super) fn open_provider_picker(&mut self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                let server_url = Self::resolved_server_url();
                match self.refresh_server_backend_state() {
                    Ok(state) => {
                        let active = state.active_provider_id.clone();
                        // El provider dedicado de OCR (p.ej. glm-ocr) es un
                        // endpoint de extracción de texto, no un modelo de chat:
                        // nunca ofrecerlo en el selector salvo que sea el activo.
                        let ocr_id = state.configured_ocr_provider_id.clone();
                        let is_hidden_ocr =
                            |id: &str| ocr_id.as_deref() == Some(id) && id != active.as_str();
                        // IDs ya configurados en el server
                        let configured_ids: std::collections::HashSet<String> = state
                            .providers
                            .iter()
                            .filter(|provider| {
                                (provider.configured || provider.id == active)
                                    && !is_hidden_ocr(&provider.id)
                                    // Hide workload-only endpoints (title/OCR) from the
                                    // chat-provider list, unless one is the active provider.
                                    && (provider.chat_selectable || provider.id == active)
                            })
                            .map(|provider| provider.id.clone())
                            .collect();

                        let mut entries: Vec<ProviderPickerEntry> = state
                            .providers
                            .iter()
                            .filter(|provider| {
                                (provider.configured || provider.id == active)
                                    && !is_hidden_ocr(&provider.id)
                                    // Hide workload-only endpoints (title/OCR) from the
                                    // chat-provider list, unless one is the active provider.
                                    && (provider.chat_selectable || provider.id == active)
                            })
                            .map(|provider| ProviderPickerEntry {
                                label: provider.label.clone(),
                                detail: format!(
                                    "{} · {}",
                                    provider
                                        .active_model
                                        .clone()
                                        .unwrap_or_else(|| "sin modelo".into()),
                                    provider.base_url
                                ),
                                provider_id: provider.id.clone(),
                                current: provider.id == active,
                                source: ProviderPickerSource::Server,
                                api_key_configured: provider.api_key_configured,
                                api_key_env: provider.api_key_env.clone(),
                                provider_kind: Some(provider.provider.clone()),
                                base_url: Some(provider.base_url.clone()),
                                model_name: provider.active_model.clone(),
                                configured: provider.configured,
                            })
                            .collect();

                        entries.push(ProviderPickerEntry {
                            label: "Custom provider".into(),
                            detail: "Configurar endpoint, modelo y autenticacion".into(),
                            provider_id: "custom".into(),
                            current: false,
                            source: ProviderPickerSource::Custom,
                            api_key_configured: true,
                            api_key_env: None,
                            provider_kind: None,
                            base_url: None,
                            model_name: None,
                            configured: false,
                        });

                        // El server ya devuelve el catálogo completo de models.dev
                        // (~130 providers). Ofrecer como "añadibles" todos los que
                        // no estén configurados, igual que el catálogo de la web,
                        // en vez de una lista corta hardcodeada.
                        for provider in &state.providers {
                            if configured_ids.contains(&provider.id) || is_hidden_ocr(&provider.id)
                            {
                                continue;
                            }
                            entries.push(ProviderPickerEntry {
                                label: provider.label.clone(),
                                detail: provider.base_url.clone(),
                                provider_id: provider.id.clone(),
                                current: false,
                                source: ProviderPickerSource::ServerAddable,
                                api_key_configured: provider.api_key_configured,
                                api_key_env: provider.api_key_env.clone(),
                                provider_kind: Some(provider.provider.clone()),
                                base_url: Some(provider.base_url.clone()),
                                model_name: provider.active_model.clone(),
                                configured: false,
                            });
                        }

                        self.open_provider_picker_modal(
                            "Providers",
                            format!("Server {}", server_url),
                            entries,
                        )
                    }
                    Err(error) => format!("No se pudo leer el backend del server: {}", error),
                }
            }
            _ => {
                let cwd = std::env::current_dir().ok();
                let current_provider = Self::current_client_connection()
                    .ok()
                    .and_then(|connection| connection.provider);
                let auth_namespaces = auth_lookup_namespaces(Some("tui"));
                let configured_ids = blazer_common::llm::writable_providers_path()
                    .map(|path| {
                        blazer_common::providers_store::load_at(&path)
                            .into_iter()
                            .map(|entry| entry.id)
                            .collect::<std::collections::HashSet<_>>()
                    })
                    .unwrap_or_default();
                let entries = load_direct_provider_catalog(cwd.as_deref())
                    .into_iter()
                    .map(|entry| {
                        // Only flag as unconfigured when the catalog entry explicitly declares
                        // an api_key_env (i.e., it's a cloud provider) but we can't resolve it.
                        let api_key_configured = if let Some(ref k) = entry.api_key {
                            !k.trim().is_empty()
                        } else if let Some(ref env_var) = entry.api_key_env {
                            std::env::var(env_var)
                                .map(|v| !v.trim().is_empty())
                                .unwrap_or(false)
                                || resolve_provider_api_key(&auth_namespaces, &entry.id).is_some()
                        } else {
                            // No key info in catalog — assume local provider, no key needed
                            true
                        };
                        let configured = configured_ids.contains(&entry.id);
                        ProviderPickerEntry {
                            label: entry.label.clone().unwrap_or_else(|| entry.id.clone()),
                            detail: format!(
                                "{} · {}",
                                entry.base_url,
                                entry
                                    .default_model
                                    .clone()
                                    .unwrap_or_else(|| "sin modelo por defecto".into())
                            ),
                            current: current_provider.as_deref() == Some(entry.id.as_str()),
                            api_key_env: entry.api_key_env.clone(),
                            provider_kind: entry.provider.clone(),
                            base_url: Some(entry.base_url.clone()),
                            model_name: entry.default_model.clone(),
                            provider_id: entry.id,
                            source: ProviderPickerSource::Direct,
                            api_key_configured,
                            configured,
                        }
                    })
                    .collect::<Vec<_>>();
                self.open_provider_picker_modal("Providers", "Modo directo", entries)
            }
        }
    }

    pub(super) fn update_provider_picker_filter_word(&mut self, _backspace: bool) -> bool {
        matches!(self.modal, Some(AppModal::ProviderPicker(_)))
    }
}
