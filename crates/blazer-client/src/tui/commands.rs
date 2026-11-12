use super::*;

/// A settings change made mid-generation cannot retarget the call in flight —
/// say so instead of leaving the person guessing when it lands. Quiet when the
/// agent is idle: then it lands now.
fn next_turn_note(busy: bool) -> &'static str {
    if busy {
        "  ·  se aplica en el siguiente turno (la generación en curso sigue con lo anterior)"
    } else {
        ""
    }
}

/// The chat message that `/server on` and `/server <address>` leave behind.
///
/// `ws_url` is the one string in it that carries a credential: the server API
/// token rides in its `?token=` query. This message is written to
/// `conversation.jsonl` and uploaded by `/sync push`, so it is redacted the
/// same way the `/server` status block is — shape and last four characters,
/// never the token.
fn server_activated_message(
    url: &str,
    config_path: &str,
    ws_url: &str,
    backend_note: &str,
    busy_note: &str,
) -> String {
    format!(
        "Modo server activado\nserver_url: {}\nconfig: {}\nWS chat: {}{}{}",
        url.trim(),
        config_path,
        crate::tui::utils::redact_url_token(ws_url),
        backend_note,
        busy_note
    )
}

impl App {
    pub(crate) fn handle_command(&mut self, cmd: &str) {
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let command = parts.first().copied().unwrap_or("");

        match command {
            "/clear" | "/c" => {
                if let Some(s) = self.active_session_mut() {
                    s.messages.clear();
                    s.streaming_response = None;
                }
                self.last_response_tokens_used = 0;
                let m = crate::tr!(self, "cmd-buffer-cleared").to_string();
                self.push_system_message(m);
            }
            "/new" | "/n" => {
                let m = crate::tr!(self, "cmd-new-session-ready").to_string();
                self.start_new_session(Some(m.as_str()));
            }
            "/compact" | "/cmp" => {
                self.command_queue.push(
                    QueuedCommand::SlashCommand(cmd.to_string()),
                    CommandPriority::High,
                );
            }
            "/mode" | "/m" => {
                let msg = match parts
                    .get(1)
                    .map(|m| (*m, super::session_mode::canonical_mode(m)))
                {
                    Some((_, Some(new_mode))) => {
                        self.set_active_session_mode(new_mode);
                        let desc = match new_mode {
                            "chat" => crate::tr!(self, "cmd-mode-desc-chat").to_string(),
                            "ask" => crate::tr!(self, "cmd-mode-desc-ask").to_string(),
                            "edit" => crate::tr!(self, "cmd-mode-desc-edit").to_string(),
                            "auto" => crate::tr!(self, "cmd-mode-desc-auto").to_string(),
                            "yolo" => crate::tr!(self, "cmd-mode-desc-yolo").to_string(),
                            "plan" => crate::tr!(self, "cmd-mode-desc-plan").to_string(),
                            _ => String::new(),
                        };
                        let mode_name = self.display_mode_name().to_string();
                        crate::tr!(self, "cmd-mode-activated", mode = mode_name, desc = desc)
                            .to_string()
                    }
                    Some((other, None)) => {
                        crate::tr!(self, "cmd-mode-invalid", mode = other).to_string()
                    }
                    None => {
                        self.open_mode_picker();
                        String::new()
                    }
                };
                if !msg.trim().is_empty() {
                    if let Some(s) = self.active_session_mut() {
                        s.messages.push(ChatMessage {
                            id: uuid::Uuid::new_v4().to_string(),
                            role: MessageRole::System,
                            content: msg,
                            thinking: None,
                            tools: vec![],
                            attachments: vec![],
                            kind: None,
                            timestamp: chrono::Local::now().into(),
                        });
                    }
                }
            }
            "/model" | "/lm" => {
                let msg = match parts.get(1) {
                    Some(model) if !model.trim().is_empty() => {
                        self.set_model_for_current_connection(model.trim())
                    }
                    _ => self.open_model_picker(),
                };
                self.push_system_message(msg);
            }
            "/effort" | "/e" => {
                let msg = match parts.get(1).copied() {
                    Some(value) if !value.trim().is_empty() => {
                        self.set_reasoning_effort_for_current_connection(Some(value))
                    }
                    _ => self.open_effort_picker(),
                };
                self.push_system_message(msg);
            }
            "/search" | "/s" => {
                let msg =
                    self.search_providers_command(parts.get(1).copied(), parts.get(2).copied());
                self.push_system_message(msg);
            }
            "/provider" | "/p" => {
                // Snapshot-backed: which arm even runs (server vs direct)
                // must match THIS process's own connection.
                let connection_mode = self.resolved_connection_mode_snapshot();
                let msg = match (connection_mode.as_str(), parts.get(1).copied()) {
                    ("server", None) => self.open_provider_picker(),
                    ("server", Some("models")) => {
                        let server_url = self.resolved_server_url_snapshot();
                        let active_provider_id = self
                            .server_backend_state
                            .as_ref()
                            .map(|state| state.active_provider_id.clone())
                            .or_else(|| {
                                self.refresh_server_backend_state()
                                    .ok()
                                    .map(|state| state.active_provider_id)
                            });
                        match active_provider_id
                            .ok_or_else(|| {
                                "No se pudo resolver el provider activo del server.".to_string()
                            })
                            .and_then(|provider_id| {
                                Self::refresh_server_backend_models(&server_url, &provider_id)
                                    .or_else(|_| Self::fetch_server_backend_state(&server_url))
                            }) {
                            Ok(state) => {
                                self.update_server_backend_cache(state.clone());
                                if let Some(provider) = state
                                    .providers
                                    .iter()
                                    .find(|provider| provider.id == state.active_provider_id)
                                {
                                    let preview = provider
                                        .models
                                        .iter()
                                        .take(30)
                                        .map(|model| format!("  - {}", model))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    let suffix = if provider.models.len() > 30 {
                                        let count = provider.models.len() - 30;
                                        crate::tr!(
                                            self,
                                            "provider-models-more-suffix",
                                            count = count
                                        )
                                        .to_string()
                                    } else {
                                        String::new()
                                    };
                                    format!(
                                        "Modelos anunciados por {}\nBase URL: {}\n{}{}\n\nUsa /model <id> para activar uno.",
                                        provider_kind_label(&provider.provider),
                                        provider.base_url,
                                        preview,
                                        suffix
                                    )
                                } else {
                                    crate::tr!(self, "model-picker-active-provider-not-found")
                                        .to_string()
                                }
                            }
                            Err(error) => {
                                format!("No se pudieron leer los modelos del server: {}", error)
                            }
                        }
                    }
                    ("server", Some("routes")) => {
                        // A2 parity: show the server's full workload routing
                        // (agent/title/vision/oracle/ocr/fim/embeddings) — the
                        // TUI used to discard all of it on deserialize.
                        let server_url = self.resolved_server_url_snapshot();
                        match Self::fetch_server_backend_state(&server_url) {
                            Ok(state) => {
                                self.update_server_backend_cache(state.clone());
                                match state.routes {
                                    Some(routes) => {
                                        let fmt =
                                            |name: &str,
                                             route: &Option<ServerBackendRouteView>|
                                             -> String {
                                                match route {
                                                    Some(r) => {
                                                        let model = r
                                                            .model
                                                            .as_deref()
                                                            .filter(|m| !m.trim().is_empty())
                                                            .map(|m| format!(" ({m})"))
                                                            .unwrap_or_default();
                                                        let pinned =
                                                            if r.configured_provider_id.is_some() {
                                                                ""
                                                            } else {
                                                                " · fallback=agent"
                                                            };
                                                        format!(
                                                            "  {name:<11} → {}{model}{pinned}",
                                                            r.provider_id
                                                        )
                                                    }
                                                    None => {
                                                        let none =
                                                            tr!(self, "route-not-configured");
                                                        format!("  {name:<11} → {none}")
                                                    }
                                                }
                                            };
                                        let header = tr!(self, "server-routes-header").into_owned();
                                        [
                                            header,
                                            fmt("agent", &routes.agent),
                                            fmt("title", &routes.title),
                                            fmt("vision", &routes.vision),
                                            fmt("oracle", &routes.oracle),
                                            fmt("ocr", &routes.ocr),
                                            fmt("fim", &routes.fim),
                                            fmt("embeddings", &routes.embeddings),
                                        ]
                                        .join("\n")
                                    }
                                    None => tr!(self, "server-routes-unavailable").into_owned(),
                                }
                            }
                            Err(error) => {
                                format!("No se pudo leer el estado del server: {}", error)
                            }
                        }
                    }
                    ("server", Some("oracle")) => {
                        let server_url = self.resolved_server_url_snapshot();
                        let oracle_id = parts.get(2).copied();
                        let current = self
                            .server_backend_state
                            .as_ref()
                            .and_then(|s| s.configured_oracle_provider_id.clone());
                        let available = self
                            .server_backend_state
                            .as_ref()
                            .map(|s| {
                                s.providers
                                    .iter()
                                    .map(|p| format!("  • {} ({})", p.label, p.id))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default();
                        match oracle_id {
                            None => {
                                let status = match current {
                                    Some(ref id) => format!("Oracle provider: {}", id),
                                    None => {
                                        "Oracle provider: no configurado (deshabilitado)".into()
                                    }
                                };
                                if available.is_empty() {
                                    status
                                } else {
                                    format!(
                                        "{}\n\nProviders disponibles:\n{}\n\n/provider oracle <id>  — activar\n/provider oracle clear — deshabilitar",
                                        status, available
                                    )
                                }
                            }
                            Some("clear") | Some("none") | Some("disable") => {
                                match Self::update_server_backend_routes(&server_url, None) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated);
                                        "Oracle provider deshabilitado.".into()
                                    }
                                    Err(error) => {
                                        format!("No se pudo deshabilitar el oracle: {}", error)
                                    }
                                }
                            }
                            Some(id) if !id.trim().is_empty() => {
                                match Self::update_server_backend_routes(
                                    &server_url,
                                    Some(id.trim()),
                                ) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated.clone());
                                        let configured = updated
                                            .configured_oracle_provider_id
                                            .as_deref()
                                            .unwrap_or(id.trim());
                                        format!("Oracle provider configurado: {}", configured)
                                    }
                                    Err(error) => {
                                        format!("No se pudo configurar el oracle: {}", error)
                                    }
                                }
                            }
                            _ => {
                                "Usa /provider oracle <provider_id> o /provider oracle clear".into()
                            }
                        }
                    }
                    ("server", Some("api-key")) => {
                        let api_key = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if api_key.trim().is_empty() {
                            "Usa /provider api-key <token|clear>".to_string()
                        } else {
                            let server_url = self.resolved_server_url_snapshot();
                            let provider_id = self
                                .server_backend_state
                                .as_ref()
                                .map(|state| state.active_provider_id.clone())
                                .or_else(|| {
                                    self.refresh_server_backend_state()
                                        .ok()
                                        .map(|state| state.active_provider_id)
                                });
                            match provider_id {
                                Some(provider_id) => {
                                    let key = if matches!(
                                        api_key.trim().to_lowercase().as_str(),
                                        "clear" | "none" | "remove"
                                    ) {
                                        ""
                                    } else {
                                        api_key.trim()
                                    };
                                    match Self::update_server_backend_api_key(
                                        &server_url,
                                        &provider_id,
                                        key,
                                    ) {
                                        Ok(()) => {
                                            if let Ok(updated) = self.refresh_server_backend_state()
                                            {
                                                self.update_server_backend_cache(updated);
                                            }
                                            if key.is_empty() {
                                                format!(
                                                    "API key eliminada del provider '{}'.",
                                                    provider_id
                                                )
                                            } else {
                                                format!(
                                                    "API key actualizada para el provider '{}'.",
                                                    provider_id
                                                )
                                            }
                                        }
                                        Err(error) => {
                                            format!("No se pudo actualizar la API key: {}", error)
                                        }
                                    }
                                }
                                None => "No se pudo resolver el provider activo del server.".into(),
                            }
                        }
                    }
                    ("server", Some("disconnect" | "remove")) => {
                        let server_url = self.resolved_server_url_snapshot();
                        let provider_id = parts
                            .get(2)
                            .map(|value| value.trim().to_string())
                            .filter(|value| !value.is_empty())
                            .or_else(|| {
                                self.server_backend_state
                                    .as_ref()
                                    .map(|state| state.active_provider_id.clone())
                            })
                            .or_else(|| {
                                self.refresh_server_backend_state()
                                    .ok()
                                    .map(|state| state.active_provider_id)
                            });
                        match provider_id {
                            Some(provider_id) => {
                                match Self::remove_server_provider(&server_url, &provider_id) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated);
                                        format!(
                                            "Provider '{}' desconectado del server.",
                                            provider_id
                                        )
                                    }
                                    Err(error) => {
                                        format!(
                                            "No se pudo desconectar '{}': {}",
                                            provider_id, error
                                        )
                                    }
                                }
                            }
                            None => "No se pudo resolver el provider a desconectar.".into(),
                        }
                    }
                    ("server", Some("add" | "custom")) => {
                        let provider_id = parts.get(2).map(|value| value.trim()).unwrap_or("");
                        let base_url = parts.get(3).map(|value| value.trim()).unwrap_or("");
                        let model = parts.get(4).map(|value| value.trim()).unwrap_or("");
                        if provider_id.is_empty() || base_url.is_empty() || model.is_empty() {
                            "Usa /provider add <id> <base_url> <model> [label] [--api-key TOKEN | --api-key-env ENV] [--provider openai_compat|anthropic_compat]".into()
                        } else {
                            let mut label_parts = Vec::new();
                            let mut api_key: Option<String> = None;
                            let mut api_key_env: Option<String> = None;
                            let mut provider_kind = "openai_compat".to_string();
                            let mut i = 5usize;
                            while i < parts.len() {
                                match parts[i] {
                                    "--api-key" => {
                                        if let Some(value) = parts.get(i + 1) {
                                            api_key = Some((*value).to_string());
                                            i += 2;
                                        } else {
                                            label_parts.push(parts[i]);
                                            i += 1;
                                        }
                                    }
                                    "--api-key-env" => {
                                        if let Some(value) = parts.get(i + 1) {
                                            api_key_env = Some((*value).to_string());
                                            i += 2;
                                        } else {
                                            label_parts.push(parts[i]);
                                            i += 1;
                                        }
                                    }
                                    "--provider" | "--format" => {
                                        if let Some(value) = parts.get(i + 1) {
                                            provider_kind = (*value).to_string();
                                            i += 2;
                                        } else {
                                            label_parts.push(parts[i]);
                                            i += 1;
                                        }
                                    }
                                    value => {
                                        label_parts.push(value);
                                        i += 1;
                                    }
                                }
                            }

                            let label = if label_parts.is_empty() {
                                provider_id.to_string()
                            } else {
                                label_parts.join(" ")
                            };
                            let step = ApiKeyStep {
                                provider_id: provider_id.to_string(),
                                label,
                                api_key_env,
                                provider_kind: Some(provider_kind),
                                base_url: Some(base_url.trim_end_matches('/').to_string()),
                                model_name: Some(model.to_string()),
                                source: ProviderPickerSource::ServerAddable,
                                input: String::new(),
                                cursor: 0,
                                show_key: false,
                            };
                            let server_url = self.resolved_server_url_snapshot();
                            match Self::add_server_provider(
                                &server_url,
                                &step,
                                api_key.as_deref().unwrap_or(""),
                            ) {
                                Ok(()) => {
                                    if let Ok(updated) = self.refresh_server_backend_state() {
                                        self.update_server_backend_cache(updated.clone());
                                        let _ = self.remember_server_backend_selection(
                                            &updated.active_provider_id,
                                            updated.active_model.as_deref(),
                                        );
                                    }
                                    crate::tr!(
                                        self,
                                        "provider-add-server-success",
                                        provider = provider_id,
                                        url = base_url,
                                        model = model
                                    )
                                    .to_string()
                                }
                                Err(error) => {
                                    crate::tr!(self, "provider-add-error-server", error = error)
                                        .to_string()
                                }
                            }
                        }
                    }
                    ("server", Some(provider_id)) if !provider_id.trim().is_empty() => {
                        let server_url = self.resolved_server_url_snapshot();
                        match Self::select_server_backend(&server_url, provider_id.trim(), None) {
                            Ok(updated) => {
                                self.update_server_backend_cache(updated.clone());
                                let _ = self.remember_server_backend_selection(
                                    &updated.active_provider_id,
                                    updated.active_model.as_deref(),
                                );
                                format!(
                                    "Provider activo en server: {}\nModelo: {}",
                                    Self::server_provider_display_name(&updated),
                                    updated.active_model.unwrap_or_else(|| "—".into())
                                )
                            }
                            Err(error) => {
                                format!("No se pudo cambiar el provider del server: {}", error)
                            }
                        }
                    }
                    (_, None) => self.open_provider_picker(),
                    (_, Some("models")) => match self.active_provider_config_snapshot() {
                        Ok(provider_config) => {
                            match tokio::task::block_in_place(|| {
                                tokio::runtime::Handle::current()
                                    .block_on(fetch_openai_compat_models(&provider_config))
                            }) {
                                Ok(models) => {
                                    let preview = models
                                        .iter()
                                        .take(20)
                                        .map(|model| format!("  - {}", model))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                    let suffix = if models.len() > 20 {
                                        let count = models.len() - 20;
                                        crate::tr!(
                                            self,
                                            "provider-models-more-suffix",
                                            count = count
                                        )
                                        .to_string()
                                    } else {
                                        String::new()
                                    };
                                    format!(
                                        "Modelos disponibles en {}:\n{}{}\n\nUsa /model <id> para cambiar.",
                                        provider_config.base_url,
                                        preview,
                                        suffix
                                    )
                                }
                                Err(error) => {
                                    format!("No se pudieron consultar modelos: {}", error)
                                }
                            }
                        }
                        Err(error) => format!("Configura primero el provider: {}", error),
                    },
                    (_, Some("endpoint")) | (_, Some("base-url")) => {
                        let endpoint = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if endpoint.trim().is_empty() {
                            "Usa /provider endpoint <url>".to_string()
                        } else {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.base_url = Some(endpoint.trim().to_string());
                            }) {
                                Ok(path) => {
                                    format!(
                                        "Endpoint directo guardado en {}: {}",
                                        path,
                                        endpoint.trim()
                                    )
                                }
                                Err(error) => {
                                    format!("No se pudo guardar el endpoint: {}", error)
                                }
                            }
                        }
                    }
                    (_, Some("api-key")) => {
                        let api_key = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if api_key.trim().is_empty() {
                            "Usa /provider api-key <token>".to_string()
                        } else {
                            // Snapshot-backed: the provider/namespace this key
                            // gets filed under is THIS process's own.
                            match Ok::<_, String>(self.connection_snapshot.clone()) {
                                Err(error) => {
                                    format!("No se pudo leer la config actual: {}", error)
                                }
                                Ok(connection) => {
                                    if let Some(provider_id) = connection
                                        .provider
                                        .clone()
                                        .filter(|value| !value.trim().is_empty())
                                    {
                                        let auth_namespace = connection
                                            .auth_namespace
                                            .clone()
                                            .unwrap_or_else(|| "tui".into());
                                        let result = if matches!(
                                            api_key.trim().to_lowercase().as_str(),
                                            "clear" | "none" | "remove"
                                        ) {
                                            remove_provider_credential(
                                                &auth_namespace,
                                                &provider_id,
                                            )
                                        } else {
                                            store_provider_api_key(
                                                &auth_namespace,
                                                &provider_id,
                                                api_key.trim(),
                                            )
                                        };

                                        match result {
                                            Ok(auth_path) => {
                                                match self.update_client_connection(|connection| {
                                                    connection.mode = Some("direct".into());
                                                    connection.api_key = None;
                                                    connection.api_key_env = None;
                                                }) {
                                                    Ok(config_path) => {
                                                        if matches!(
                                                            api_key.trim().to_lowercase().as_str(),
                                                            "clear" | "none" | "remove"
                                                        ) {
                                                            format!(
                                                        "Credencial eliminada de {} para {}. Config actualizada en {}",
                                                        auth_path.display(),
                                                        provider_id,
                                                        config_path
                                                    )
                                                        } else {
                                                            format!(
                                                        "API key guardada en {} bajo {}:{} y activada desde {}",
                                                        auth_path.display(),
                                                        auth_namespace,
                                                        provider_id,
                                                        config_path
                                                    )
                                                        }
                                                    }
                                                    Err(error) => {
                                                        let path = auth_path.display().to_string();
                                                        crate::tr!(
                                                            self,
                                                            "provider-api-key-save-config-error",
                                                            path = path,
                                                            error = error
                                                        )
                                                        .to_string()
                                                    }
                                                }
                                            }
                                            Err(error) => {
                                                format!("No se pudo guardar la API key: {}", error)
                                            }
                                        }
                                    } else {
                                        "Configura primero /provider <id> antes de guardar la API key."
                                            .to_string()
                                    }
                                }
                            }
                        }
                    }
                    (_, Some("api-key-env")) => match parts.get(2) {
                        Some(var_name) if !var_name.trim().is_empty() => {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.api_key = None;
                                connection.api_key_env = Some(var_name.trim().to_string());
                            }) {
                                Ok(path) => format!(
                                    "API key via env var {} guardada en {}",
                                    var_name.trim(),
                                    path
                                ),
                                Err(error) => {
                                    format!("No se pudo guardar api_key_env: {}", error)
                                }
                            }
                        }
                        _ => "Usa /provider api-key-env <ENV_VAR>".to_string(),
                    },
                    (_, Some("remote")) => match (parts.get(2), parts.get(3)) {
                        (Some(provider), Some(api_key))
                            if !provider.trim().is_empty() && !api_key.trim().is_empty() =>
                        {
                            let provider_trimmed = provider.trim().to_string();
                            let catalog = std::env::current_dir().ok().and_then(|cwd| {
                                resolve_direct_provider(Some(&cwd), &provider_trimmed)
                            });
                            let auth_namespace = self
                                .connection_snapshot
                                .auth_namespace
                                .clone()
                                .unwrap_or_else(|| "tui".into());
                            match store_provider_api_key(&auth_namespace, &provider_trimmed, api_key.trim()) {
                                Ok(auth_path) => match self.update_client_connection(|connection| {
                                    connection.mode = Some("direct".into());
                                    connection.provider = Some(provider_trimmed.clone());
                                    connection.api_key = None;
                                    connection.api_key_env = None;
                                    if let Some(entry) = catalog {
                                        connection.base_url = Some(entry.base_url);
                                        if connection
                                            .model
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|value| !value.is_empty())
                                            .is_none()
                                        {
                                            connection.model = entry.default_model;
                                            connection.model_name = None;
                                        }
                                    }
                                }) {
                                    Ok(config_path) => format!(
                                        "Provider remoto {} guardado en {} y credencial almacenada en {} bajo {}:{}",
                                        provider.trim(),
                                        config_path,
                                        auth_path.display(),
                                        auth_namespace,
                                        provider_trimmed
                                    ),
                                    Err(error) => {
                                        let path = auth_path.display().to_string();
                                        crate::tr!(
                                            self,
                                            "provider-api-key-save-config-error",
                                            path = path,
                                            error = error
                                        )
                                        .to_string()
                                    }
                                },
                                Err(error) => {
                                    format!("No se pudo guardar provider remoto: {}", error)
                                }
                            }
                        }
                        _ => "Usa /provider remote <provider> <api-key>".to_string(),
                    },
                    (_, Some("local")) => match parts.get(2) {
                        Some(provider) if !provider.trim().is_empty() => {
                            let provider_trimmed = provider.trim().to_string();
                            let catalog = std::env::current_dir().ok().and_then(|cwd| {
                                resolve_direct_provider(Some(&cwd), &provider_trimmed)
                            });
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.provider = Some(provider_trimmed.clone());
                                connection.api_key = None;
                                if let Some(entry) = catalog {
                                    connection.base_url = Some(entry.base_url);
                                    if connection
                                        .model
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|value| !value.is_empty())
                                        .is_none()
                                    {
                                        connection.model = entry.default_model;
                                        connection.model_name = None;
                                    }
                                }
                            }) {
                                Ok(path) => format!(
                                    "Provider local {} guardado en {}",
                                    provider.trim(),
                                    path
                                ),
                                Err(error) => {
                                    format!("No se pudo guardar provider local: {}", error)
                                }
                            }
                        }
                        _ => "Usa /provider local <provider>".to_string(),
                    },
                    (_, Some(provider_name)) => {
                        let provider_trimmed = provider_name.trim().to_string();
                        let catalog = std::env::current_dir()
                            .ok()
                            .and_then(|cwd| resolve_direct_provider(Some(&cwd), &provider_trimmed));
                        // The ChatGPT subscription is not in the models.dev
                        // catalogue and never will be: it is an account, not a
                        // provider you can point a base URL at. Without this
                        // arm the switch would keep the PREVIOUS provider's
                        // base_url, model and api_key_env, and the first
                        // request would carry OpenCode's model to OpenAI's
                        // backend on a Kimi environment variable.
                        let is_chatgpt = provider_trimmed == "chatgpt";
                        match self.update_client_connection(|connection| {
                            let previous_provider = connection.provider.clone();
                            connection.mode = Some("direct".into());
                            connection.provider = Some(provider_trimmed.clone());
                            if is_chatgpt {
                                connection.base_url = Some(
                                    blazer_common::chatgpt_oauth::SUBSCRIPTION_ENDPOINT.to_string(),
                                );
                                connection.api_format = Some("responses".into());
                                // The credential is an OAuth token from the
                                // store, resolved per request. Any key or env
                                // var left here belongs to another provider.
                                connection.api_key = None;
                                connection.api_key_env = None;
                                let model_is_openai = connection
                                    .model_name
                                    .as_deref()
                                    .or(connection.model.as_deref())
                                    .is_some_and(|model| model.starts_with("gpt-"));
                                if !model_is_openai {
                                    connection.model = Some(
                                        blazer_common::chatgpt_oauth::DEFAULT_SUBSCRIPTION_MODEL
                                            .to_string(),
                                    );
                                    connection.model_name = None;
                                }
                            } else if let Some(entry) = catalog {
                                switch_connection_to_catalog_provider(
                                    connection,
                                    previous_provider.as_deref(),
                                    entry,
                                );
                            }
                        }) {
                            Ok(path) => {
                                // Ask the new provider what its models hold,
                                // now, while the user is here and expecting a
                                // moment's work. Leaving it until they happen
                                // to open `/model` means the context reads as
                                // unknown in between, and "abre el selector una
                                // vez" is not something anyone should have to
                                // know.
                                self.refresh_declared_contexts();
                                format!(
                                    "Provider activo: {}  —  guardado en {}",
                                    provider_name.trim(),
                                    path
                                )
                            }
                            Err(error) => format!("No se pudo guardar el provider: {}", error),
                        }
                    }
                };
                if let Some(s) = self.active_session_mut() {
                    s.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: msg,
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        kind: None,
                        timestamp: chrono::Local::now().into(),
                    });
                }
            }
            "/apiformat" | "/af" => {
                let msg = match parts.get(1).copied() {
                    Some(fmt) if matches!(fmt.to_lowercase().as_str(), "openai" | "anthropic") => {
                        let fmt_lower = fmt.to_lowercase();
                        match self.update_client_connection(|connection| {
                            connection.api_format = Some(fmt_lower.clone());
                        }) {
                            Ok(path) => {
                                format!("Formato de API: {}  —  guardado en {}", fmt_lower, path)
                            }
                            Err(error) => format!("No se pudo guardar el formato: {}", error),
                        }
                    }
                    Some(other) => format!(
                        "Formato '{}' desconocido. Opciones: openai | anthropic",
                        other
                    ),
                    None => {
                        let current = self.resolved_api_format_snapshot();
                        format!(
                            "Formato actual: {}  —  Usa /apiformat openai o /apiformat anthropic",
                            current
                        )
                    }
                };
                self.push_system_message(msg);
            }
            "/server" | "/srv" => {
                // `/server on` goes to server mode with the server_url already
                // saved, instead of making the user type the address again.
                let saved_url = self
                    .connection_snapshot
                    .server_url
                    .clone()
                    .filter(|url| !url.trim().is_empty());
                let wants_saved = matches!(
                    parts.get(1).copied(),
                    Some("on") | Some("enable") | Some("connect") | Some("server")
                );
                let target = if wants_saved {
                    saved_url.clone()
                } else {
                    parts.get(1).map(|s| s.to_string())
                };
                let msg = if wants_saved && saved_url.is_none() {
                    "No hay ninguna dirección de server guardada. Usa /server <http://host:8080> la primera vez; después basta con /server on.".to_string()
                } else {
                    match target.as_deref() {
                        Some("direct") | Some("off") | Some("disable") => {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                            }) {
                                Ok(path) => {
                                    self.clear_server_backend_cache();
                                    // The status of a running turn belongs to the
                                    // turn: writing Ready/Error over it made the UI
                                    // think the generation had ended — the reason
                                    // this command used to be queued. The switch
                                    // lands on the next turn instead (the agent is
                                    // rebuilt per turn).
                                    if !self.is_agent_busy() {
                                        self.status = if self.llm_from_env_snapshot().is_ok() {
                                            AppStatus::Ready
                                        } else {
                                            AppStatus::Error(
                                            "Crea blazer-client.toml, ~/.blazer/client.toml o blazer-server.toml"
                                                .to_string(),
                                        )
                                        };
                                    }
                                    format!(
                                        "Modo directo activado  —  guardado en {}{}",
                                        path,
                                        next_turn_note(self.is_agent_busy())
                                    )
                                }
                                Err(error) => {
                                    format!("No se pudo cambiar a modo directo: {}", error)
                                }
                            }
                        }
                        Some(url) if !url.trim().is_empty() => {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("server".into());
                                connection.server_url = Some(url.trim().to_string());
                            }) {
                                Ok(path) => {
                                    let refresh_note = match self.refresh_server_backend_state() {
                                        Ok(state) => {
                                            format!(
                                                "\nBackend: {}\nModelo: {}",
                                                Self::server_provider_display_name(&state),
                                                state.active_model.unwrap_or_else(|| "—".into())
                                            )
                                        }
                                        Err(error) => {
                                            self.clear_server_backend_cache();
                                            format!(
                                                "\nNo se pudo leer el backend ahora mismo: {}",
                                                error
                                            )
                                        }
                                    };
                                    server_activated_message(
                                        url,
                                        &path,
                                        &Self::server_chat_ws_url(url.trim()),
                                        &refresh_note,
                                        next_turn_note(self.is_agent_busy()),
                                    )
                                }
                                Err(error) => format!("No se pudo guardar server_url: {}", error),
                            }
                        }
                        // Snapshot-backed status display: THIS process's own
                        // server_url/mode, not whatever the file currently says.
                        _ => match Self::client_config_path_for_write() {
                            Ok(path) => {
                                let connection = self.connection_snapshot.clone();
                                let server_url = connection
                                    .server_url
                                    .unwrap_or_else(|| "http://localhost:8080".into());
                                let mode = connection.mode.unwrap_or_else(|| "direct".into());
                                // The ws URL carries `?token=<server API token>`.
                                // Printing it put a live credential into the chat
                                // — which is persisted to conversation.jsonl and
                                // uploaded by `/sync push`, so the secret left the
                                // machine. Only the shape is useful here; the last
                                // four characters are enough to tell two tokens
                                // apart.
                                let ws = crate::tui::utils::redact_url_token(
                                    &Self::server_chat_ws_url(&server_url),
                                );
                                // In direct mode the server fields are configured
                                // but unused. Saying so beats listing them as if
                                // they were what the TUI is talking to.
                                let note = if mode == "direct" {
                                    "\n(en modo directo estos datos del server estan guardados pero no se usan)"
                                } else {
                                    ""
                                };
                                format!(
                                "Modo de conexion: {}\nserver_url: {}\nws: {}\nfile: {}{}\nUsa /server on para ir por server con esta dirección, /server <http://host:8080> para cambiarla, o /server direct para volver a directo.",
                                mode,
                                server_url,
                                ws,
                                path.display(),
                                note
                            )
                            }
                            Err(error) => format!("No se pudo leer server_url: {}", error),
                        },
                    }
                };
                if let Some(s) = self.active_session_mut() {
                    s.messages.push(ChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: msg,
                        thinking: None,
                        tools: vec![],
                        attachments: vec![],
                        kind: None,
                        timestamp: chrono::Local::now().into(),
                    });
                }
            }
            "/usage" | "/uso" => {
                let message = self.usage_report();
                self.push_system_message(message);
            }
            "/status" | "/st" => {
                self.open_status_modal();
            }
            "/recap" | "/rc" => {
                self.start_recap();
            }
            "/key" | "/k" => {
                self.start_key_entry(&parts[1..]);
            }
            "/probe" | "/pb" => {
                self.start_probe(&parts[1..]);
            }
            "/todo" | "/todos" => {
                let message = self.todo_command(&parts[1..]);
                self.push_system_message(message);
            }
            "/skill" | "/skills" => {
                let message = self.skill_command(&parts[1..]);
                self.push_system_message(message);
            }
            "/permisos" | "/permissions" | "/perm" => {
                let args = parts[1..].join(" ");
                let m = self.permissions_command(&args);
                self.push_system_message(m);
            }
            "/extras" | "/ext" | "/conectores" | "/connectors" => {
                let args = parts[1..].join(" ");
                let m = self.extras_command(&args);
                self.push_system_message(m);
            }
            "/cost" | "/spend" => match parts.get(1).copied() {
                // The export stays a one-line answer; everything else is the
                // screen.
                Some("csv") => {
                    let message = self.spend_command(&parts[1..]);
                    self.push_system_message(message);
                }
                Some("session") | Some("conversation") => {
                    self.open_cost_modal(super::app_cost_modal::CostView::Conversation)
                }
                Some("accounts") => self.open_cost_modal(super::app_cost_modal::CostView::Accounts),
                _ => self.open_cost_modal(super::app_cost_modal::CostView::Models),
            },
            "/thinking" | "/t" => {
                if let Some(s) = self.active_session_mut() {
                    s.show_thinking = !s.show_thinking;
                }
            }
            "/attach" | "/att" => {
                let path_arg = parts.get(1).copied();
                match attach_image(path_arg) {
                    Ok(path) => self.attach_image_at_cursor(path),
                    Err(e) => self.push_system_message(e),
                }
            }
            "/sessions" | "/ls" => {
                let message = self.open_session_picker();
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            "/revert" | "/rv" => {
                if let Err(error) = self.open_revert_picker() {
                    self.push_system_message(error);
                }
            }
            "/models" | "/mods" => {
                self.open_task_models_modal();
            }
            "/generation" | "/gen" => match parts.get(1).copied() {
                // `/gen key` files the fal key (the one generation needs);
                // `/gen key openrouter` another service's.
                Some("key") => {
                    let service = parts.get(2).copied().unwrap_or("fal");
                    self.start_key_entry(&[service]);
                }
                _ => self.open_generation_tiers_modal(),
            },
            "/agents" | "/ag" => match (parts.get(1).copied(), parts.get(2).copied()) {
                (Some("new"), _) => {
                    self.open_agents_list();
                    self.open_agent_new_from_list();
                }
                (Some("delete"), Some(name)) => {
                    let name = name.to_string();
                    let path = crate::tui::agents_config_io::config_path();
                    match crate::tui::agents_config_io::remove_profile_from_path(&path, &name) {
                        Ok(()) => self.push_system_message(format!(
                            "Profile '{}' deleted from {}",
                            name,
                            path.display()
                        )),
                        Err(e) => self.push_system_message(format!("/agents delete: {}", e)),
                    }
                }
                _ => self.open_agents_list(),
            },
            "/ask" | "/a" => match parse_ask_command(cmd) {
                Ok((profile, question)) => {
                    let message = build_ask_message(&profile, &question);
                    let priority = if self.is_agent_busy() {
                        CommandPriority::Normal
                    } else {
                        CommandPriority::High
                    };
                    self.command_queue
                        .push(QueuedCommand::UserMessage(message), priority);
                }
                Err(error) => self.push_system_message(error),
            },
            "/goal" | "/g" if parts.len() == 1 => {
                let m = self.goal_status_command(false);
                self.push_system_message(m);
            }
            "/goal" | "/g"
                if parts.len() == 2 && matches!(parts[1], "clear" | "stop" | "off" | "cancel") =>
            {
                let m = self.goal_status_command(true);
                self.push_system_message(m);
            }
            "/goal" | "/g" => match parse_goal_command(cmd) {
                Ok(objective) => {
                    if self.active_goal_objective.is_some() {
                        self.push_system_message(
                            "Reemplazando el objetivo activo anterior.".to_string(),
                        );
                    }
                    let message = build_goal_activation_message(&objective);
                    let priority = if self.is_agent_busy() {
                        CommandPriority::Normal
                    } else {
                        CommandPriority::High
                    };
                    self.command_queue
                        .push(QueuedCommand::UserMessage(message), priority);
                }
                Err(error) => self.push_system_message(error),
            },
            "/computer-use" | "/cu" => {
                if blazer_core::tools::computer_use::is_computer_use_enabled() {
                    blazer_core::tools::computer_use::disable_computer_use();
                    self.push_system_message(
                        "Computer-use tools DISABLED (screenshot, mouse, keyboard).".to_string(),
                    );
                } else {
                    blazer_core::tools::computer_use::enable_computer_use();
                    self.push_system_message(
                        "Computer-use tools ENABLED (screenshot, mouse, keyboard).".to_string(),
                    );
                }
            }
            "/browser" | "/br" => {
                if blazer_core::tools::browser::is_browser_enabled() {
                    blazer_core::tools::browser::disable_browser();
                    let m = crate::tr!(self, "cmd-browser-disabled").to_string();
                    self.push_system_message(m);
                } else {
                    blazer_core::tools::browser::enable_browser();
                    let m = crate::tr!(self, "cmd-browser-enabled").to_string();
                    self.push_system_message(m);
                }
            }
            // The master skills switch. OFF is not a filter: `build_skills_prompt`
            // is never called, so the index never reaches the system prompt and
            // the agent has no idea skills exist. The messages say exactly that.
            "/sk" => {
                use crate::tui::utils::{parse_skills_command, SkillsCommand};
                let msg = match parse_skills_command(cmd) {
                    SkillsCommand::Status => {
                        if Self::skills_enabled() {
                            crate::tr!(self, "cmd-skills-status-on").to_string()
                        } else {
                            crate::tr!(self, "cmd-skills-status-off").to_string()
                        }
                    }
                    SkillsCommand::Set(enabled) => match Self::set_skills_enabled(enabled) {
                        Ok(path) => {
                            let key = if enabled {
                                "cmd-skills-on"
                            } else {
                                "cmd-skills-off"
                            };
                            i18n::t(&self.lang, key, &[("path", &path)]).to_string()
                        }
                        Err(error) => {
                            crate::tr!(self, "cmd-skills-save-failed", error = error).to_string()
                        }
                    },
                    SkillsCommand::Invalid => crate::tr!(self, "cmd-skills-usage").to_string(),
                };
                self.push_system_message(msg);
            }
            "/exa" => {
                use crate::tui::utils::{mask_secret, parse_exa_command, ExaCommand};
                let namespace = self
                    .connection_snapshot
                    .auth_namespace
                    .clone()
                    .unwrap_or_else(|| "tui".to_string());
                match parse_exa_command(cmd) {
                    ExaCommand::Set(key) => {
                        match blazer_common::store_provider_api_key(
                            &namespace,
                            blazer_common::EXA_PROVIDER_ID,
                            key.trim(),
                        ) {
                            Ok(_) => {
                                let mask = mask_secret(&key);
                                let m =
                                    crate::tr!(self, "cmd-exa-key-saved", mask = mask).to_string();
                                self.push_system_message(m);
                            }
                            Err(e) => {
                                let m = crate::tr!(self, "cmd-exa-key-save-failed", error = e)
                                    .to_string();
                                self.push_system_message(m);
                            }
                        }
                    }
                    ExaCommand::Clear => {
                        match blazer_common::remove_provider_credential(
                            &namespace,
                            blazer_common::EXA_PROVIDER_ID,
                        ) {
                            Ok(_) => {
                                let m = crate::tr!(self, "cmd-exa-key-deleted").to_string();
                                self.push_system_message(m);
                            }
                            Err(e) => {
                                let m = crate::tr!(self, "cmd-exa-key-clear-failed", error = e)
                                    .to_string();
                                self.push_system_message(m);
                            }
                        }
                    }
                    ExaCommand::Status => {
                        let namespaces =
                            blazer_common::auth_lookup_namespaces(Some(namespace.as_str()));
                        let configured = blazer_common::resolve_provider_api_key(
                            &namespaces,
                            blazer_common::EXA_PROVIDER_ID,
                        )
                        .is_some()
                            || std::env::var("EXA_API_KEY")
                                .ok()
                                .filter(|v| !v.trim().is_empty())
                                .is_some();
                        let status = if configured {
                            "configurada"
                        } else {
                            "sin configurar"
                        };
                        self.push_system_message(format!(
                            "Exa: {}.  Uso: /exa <api-key>  |  /exa clear",
                            status
                        ));
                    }
                }
            }
            "/help" | "/h" | "/?" => {
                self.open_help_modal();
            }
            "/rename" | "/rn" => {
                let new_title = if parts.len() > 1 {
                    parts[1..].join(" ")
                } else {
                    String::new()
                };
                let new_title = new_title.trim().to_string();
                let lang = self.lang.clone();
                if new_title.is_empty() {
                    let m = i18n::t_simple(&lang, "cmd-rename-usage").to_string();
                    self.push_system_message(m);
                } else if self.active_session_mut().is_some() {
                    let store_dir = Self::local_sessions_dir();
                    let message = self.rename_active_session_in(&store_dir, &new_title);
                    self.push_system_message(message);
                }
            }
            "/theme" | "/th" => {
                let msg = match parts.get(1).copied() {
                    Some(name) if !name.trim().is_empty() => self.set_active_theme(name.trim()),
                    // P13 — no args opens the picker modal (live preview);
                    // the plain text listing stays available via the modal's filter.
                    _ => self.open_theme_picker(),
                };
                self.push_system_message(msg);
            }
            // Easter egg: replay the startup Matrix rain for a couple of
            // seconds. Registered in COMMANDS (with /mx alias) so it never
            // leaks to the LLM as a plain user message.
            "/matrix" | "/mx" => {
                if self.startup_complete {
                    self.matrix_started = Some(Instant::now());
                }
            }
            "/lang" | "/language" => match parts.get(1).copied() {
                Some("en") => {
                    self.lang = i18n::lang_en();
                    let m = crate::tr!(self, "cmd-lang-changed-en").to_string();
                    self.push_system_message(m);
                }
                Some("es") => {
                    self.lang = i18n::lang_es();
                    let m = crate::tr!(self, "cmd-lang-changed-es").to_string();
                    self.push_system_message(m);
                }
                _ => {
                    let current = if self.lang == i18n::lang_en() {
                        "en"
                    } else {
                        "es"
                    };
                    let m = crate::tr!(self, "cmd-lang-current", lang = current).to_string();
                    self.push_system_message(m);
                }
            },
            // Reaching this means the router resolved the command — so it has a
            // row in COMMANDS and the menu offered it — and then no arm ran it.
            // `every_listed_command_reaches_a_dispatcher_arm` is what keeps that
            // from shipping; this is what makes it visible if it ever does,
            // instead of the command quietly doing nothing.
            unhandled => {
                tracing::warn!(
                    target: "blazer::commands",
                    command = unhandled,
                    "resolved slash command with no handler"
                );
                self.push_system_message(format!(
                    "{unhandled} is listed but has no handler — please report it."
                ));
            }
        }
        self.save_history();
    }

    /// `/rename` writes the title into the transcript on disk. That file is
    /// named by `session.id`, not by the panel key: `/new` keeps the key on
    /// the conversation before, so keying the store by the key renamed a
    /// session that was not on screen (11-11).
    pub(super) fn rename_active_session_in(
        &mut self,
        sessions_dir: &Path,
        new_title: &str,
    ) -> String {
        let Some(disk_id) = self.active_disk_session_id() else {
            return i18n::t_simple(&self.lang, "cmd-rename-usage").into_owned();
        };
        match blazer_core::SessionStore::new_in_dir(sessions_dir, &disk_id) {
            Ok(mut store) => {
                if let Err(e) = store.append_locked_title(new_title) {
                    return i18n::t(&self.lang, "cmd-rename-save-failed", &[("error", &e)])
                        .into_owned();
                }
                if let Some(session) = self.active_session_mut().and_then(|s| s.session.as_mut())
                {
                    session.title = Some(new_title.to_string());
                }
                i18n::t(&self.lang, "cmd-rename-set", &[("title", &new_title)]).into_owned()
            }
            Err(e) => {
                i18n::t(&self.lang, "cmd-rename-open-failed", &[("error", &e)]).into_owned()
            }
        }
    }
}

/// Point the connection at a catalogue provider.
///
/// Changing provider takes the new one's settings and drops the old one's:
/// its inline key, its key variable, its wire format and a model it does not
/// serve. Keeping them was the bug the ChatGPT arm above already warns about,
/// and it bit again on 2026-10-02: after OpenCode, PrimaLabs inherited
/// `api_key_env = "OPENCODE_API_KEY"` and `api_format = "responses"`.
/// Re-selecting the same provider keeps what is there.
pub(super) fn switch_connection_to_catalog_provider(
    connection: &mut super::models::BlazerClientTomlConnection,
    previous_provider: Option<&str>,
    entry: blazer_common::llm::DirectProviderCatalogEntry,
) {
    let changed = previous_provider.map(str::trim) != Some(entry.id.trim());
    let blank = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .is_none()
    };
    connection.base_url = Some(entry.base_url.clone());
    if changed {
        connection.api_key = None;
        connection.api_key_env = entry.api_key_env.clone();
        connection.api_format = None;
        let served = connection.model.as_deref().is_some_and(|model| {
            entry.models.iter().any(|m| m == model) || entry.default_model.as_deref() == Some(model)
        });
        if !served {
            connection.model = entry.default_model.clone();
            connection.model_name = None;
        }
        return;
    }
    if blank(&connection.api_key) && blank(&connection.api_key_env) {
        connection.api_key_env = entry.api_key_env.clone();
    }
    if blank(&connection.model) {
        connection.model = entry.default_model.clone();
        connection.model_name = None;
    }
}

#[cfg(test)]
mod server_activation_tests {
    use super::server_activated_message;

    /// `/server on` and `/server <address>` print a WS URL that carries the
    /// server API token in its query string. That message is persisted to
    /// `conversation.jsonl` and uploaded by `/sync push`, so the token leaves
    /// the machine unless it is redacted here — the `/server` status block
    /// already did it, and this path did not.
    #[test]
    fn the_activation_message_never_carries_the_token() {
        let token = "blazer_notARealTokenOnlyForTests_TAIL";
        let ws = format!("ws://h:8181/ws/chat?token={token}");
        let msg = server_activated_message("http://h:8181", "/tmp/client.toml", &ws, "", "");

        assert!(
            !msg.contains(token),
            "the whole token went into the chat: {msg}"
        );
        assert!(
            msg.contains("…TAIL"),
            "the last four characters are how two tokens are told apart: {msg}"
        );
        assert!(
            msg.contains("ws://h:8181/ws/chat?token="),
            "the shape of the URL is still useful: {msg}"
        );
    }
}

#[cfg(test)]
mod provider_switch_tests {
    use super::switch_connection_to_catalog_provider;
    use crate::tui::models::BlazerClientTomlConnection;
    use blazer_common::llm::DirectProviderCatalogEntry;

    fn primalabs() -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: "primalabs".into(),
            base_url: "https://api.primalabs.ai/v1".into(),
            default_model: Some("primalabs-ai/MiMo-V2.6-Pro".into()),
            models: vec!["primalabs-ai/MiMo-V2.6-Pro".into()],
            ..Default::default()
        }
    }

    #[test]
    fn switching_provider_drops_the_old_ones_key_format_and_model() {
        let mut connection = BlazerClientTomlConnection {
            provider: Some("opencode-go".into()),
            api_key_env: Some("OPENCODE_API_KEY".into()),
            api_format: Some("responses".into()),
            model: Some("glm-5.3".into()),
            ..Default::default()
        };
        switch_connection_to_catalog_provider(&mut connection, Some("opencode-go"), primalabs());
        assert_eq!(
            connection.base_url.as_deref(),
            Some("https://api.primalabs.ai/v1")
        );
        assert_eq!(connection.api_key_env, None);
        assert_eq!(connection.api_format, None);
        assert_eq!(
            connection.model.as_deref(),
            Some("primalabs-ai/MiMo-V2.6-Pro")
        );
    }

    #[test]
    fn reselecting_the_same_provider_keeps_what_is_there() {
        let mut connection = BlazerClientTomlConnection {
            provider: Some("primalabs".into()),
            api_format: Some("responses".into()),
            model: Some("primalabs-ai/DeepSeek-V4-Flash-0731".into()),
            ..Default::default()
        };
        switch_connection_to_catalog_provider(&mut connection, Some("primalabs"), primalabs());
        assert_eq!(connection.api_format.as_deref(), Some("responses"));
        assert_eq!(
            connection.model.as_deref(),
            Some("primalabs-ai/DeepSeek-V4-Flash-0731")
        );
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    /// The panel's map key is not the id the session lives under on disk: after
    /// `/new` the key stays on the conversation before. `/rename` must write to
    /// the transcript of `session.id`, or the title lands on a session that is
    /// not on screen (11-11).
    fn app_showing_disk_session(key: &str, disk_id: &str) -> App {
        let mut app = App::default();
        let mut state = crate::tui::session_state::TuiSessionState::new(key.to_string());
        state.session = Some(blazer_core::SessionIndexEntry {
            id: disk_id.to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            parent_session_id: None,
            created_at: "2026-11-11T00:00:00Z".into(),
            last_updated: "2026-11-11T00:00:00Z".into(),
        });
        app.sessions.clear();
        app.sessions.insert(key.to_string(), state);
        app.active_session_id = Some(key.to_string());
        app
    }

    #[test]
    fn rename_writes_the_title_to_the_disk_session_transcript() {
        let sessions = tempfile::TempDir::new().unwrap();
        let mut app = app_showing_disk_session("panel-1", "disco-1");

        let message = app.rename_active_session_in(sessions.path(), "Nuevo titulo");
        assert!(!message.is_empty(), "the person gets an answer");

        assert!(
            blazer_core::session_has_locked_title(sessions.path(), "disco-1"),
            "the title is in the transcript of the disk id"
        );
        assert!(
            !blazer_core::session_has_locked_title(sessions.path(), "panel-1"),
            "nothing is written under the panel key"
        );
        assert_eq!(
            app.active_session()
                .unwrap()
                .session
                .as_ref()
                .unwrap()
                .title
                .as_deref(),
            Some("Nuevo titulo"),
            "the header shows the new title"
        );
    }
}
