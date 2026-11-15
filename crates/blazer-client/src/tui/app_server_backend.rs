use super::*;

fn server_http_status_error(
    lang: &unic_langid::LanguageIdentifier,
    status: u16,
    had_token: bool,
) -> String {
    if status == reqwest::StatusCode::UNAUTHORIZED.as_u16() {
        let key = if had_token {
            "server-auth-rejected"
        } else {
            "server-auth-missing"
        };
        return i18n::t_simple(lang, key).to_string();
    }
    i18n::t(lang, "server-http-status", &[("status", &status)]).to_string()
}

impl App {
    pub(super) fn server_api_token() -> Option<String> {
        std::env::var("BLAZER_API_TOKEN")
            .ok()
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty())
            .or_else(|| {
                let namespace = Self::current_client_connection()
                    .ok()
                    .and_then(|connection| connection.auth_namespace)
                    .unwrap_or_else(|| "tui".into());
                let namespaces = blazer_common::auth_lookup_namespaces(Some(&namespace));
                blazer_common::resolve_provider_api_key(
                    &namespaces,
                    blazer_common::BLAZER_SERVER_PROVIDER_ID,
                )
            })
    }

    /// `server_api_token`, but the auth namespace comes from
    /// `self.connection_snapshot` instead of a fresh disk read — the
    /// omen-alpha fix. Used by `llm_for_server_relay`, on the turn-sending
    /// path.
    /// `server_api_token`, against an explicit `[connection]` snapshot — the
    /// form `backend_complete`/`backend_title` use, since they run detached
    /// from `self` inside a `tokio::spawn`.
    pub(super) fn server_api_token_for(connection: &BlazerClientTomlConnection) -> Option<String> {
        std::env::var("BLAZER_API_TOKEN")
            .ok()
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty())
            .or_else(|| {
                let namespace = connection
                    .auth_namespace
                    .clone()
                    .unwrap_or_else(|| "tui".into());
                let namespaces = blazer_common::auth_lookup_namespaces(Some(&namespace));
                blazer_common::resolve_provider_api_key(
                    &namespaces,
                    blazer_common::BLAZER_SERVER_PROVIDER_ID,
                )
            })
    }

    /// `server_api_token_for`, against `self.connection_snapshot`.
    pub(super) fn server_api_token_snapshot(&self) -> Option<String> {
        Self::server_api_token_for(&self.connection_snapshot)
    }

    pub(super) fn server_http_client() -> reqwest::Client {
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(token) = Self::server_api_token() {
            if let Ok(value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token))
            {
                headers.insert(reqwest::header::AUTHORIZATION, value);
            }
        }
        reqwest::Client::builder()
            .default_headers(headers)
            .build()
            .expect("valid blazer-server HTTP client configuration")
    }

    pub(super) async fn sync_list_request(
        base_url: &str,
        slug: &str,
    ) -> std::result::Result<Vec<serde_json::Value>, String> {
        let lang = i18n::resolve_lang();
        let token = Self::server_api_token()
            .ok_or_else(|| i18n::t_simple(&lang, "server-no-api-token").to_string())?;
        let sessions = blazer_common::session_sync::list_sessions(base_url, &token, slug).await?;
        Ok(sessions
            .into_iter()
            .map(|s| {
                let mut map = serde_json::Map::new();
                map.insert("id".into(), serde_json::Value::String(s.id));
                if let Some(title) = s.title {
                    map.insert("title".into(), serde_json::Value::String(title));
                }
                if let Some(updated) = s.updated_at {
                    map.insert("updatedAt".into(), serde_json::Value::String(updated));
                }
                map.insert(
                    "sizeBytes".into(),
                    serde_json::Value::Number(s.size_bytes.into()),
                );
                serde_json::Value::Object(map)
            })
            .collect())
    }

    pub(super) async fn sync_list_slugs(
        base_url: &str,
    ) -> std::result::Result<Vec<blazer_common::session_sync::SyncFolder>, String> {
        let lang = i18n::resolve_lang();
        let token = Self::server_api_token()
            .ok_or_else(|| i18n::t_simple(&lang, "server-no-api-token").to_string())?;
        blazer_common::session_sync::list_folders(base_url, &token).await
    }

    pub(super) async fn sync_pull(
        base_url: &str,
        slug: &str,
        ids: Option<&[String]>,
    ) -> std::result::Result<Vec<u8>, String> {
        let lang = i18n::resolve_lang();
        let token = Self::server_api_token()
            .ok_or_else(|| i18n::t_simple(&lang, "server-no-api-token").to_string())?;
        blazer_common::session_sync::pull(base_url, &token, slug, ids).await
    }

    pub(super) async fn sync_push(
        base_url: &str,
        slug: &str,
        bundle: Vec<u8>,
    ) -> std::result::Result<Vec<serde_json::Value>, String> {
        let lang = i18n::resolve_lang();
        let token = Self::server_api_token()
            .ok_or_else(|| i18n::t_simple(&lang, "server-no-api-token").to_string())?;
        blazer_common::session_sync::push(base_url, &token, slug, bundle).await
    }

    pub(super) async fn refresh_sync_folders(&mut self) {
        let url = Self::resolved_server_url();
        let token = match Self::server_api_token() {
            Some(t) => t,
            None => return,
        };
        match blazer_common::session_sync::list_folders(&url, &token).await {
            Ok(folders) => {
                self.sync_folders = folders;
            }
            Err(e) => {
                self.sync_folders = Vec::new();
                self.push_system_message(i18n::t(
                    &self.lang,
                    "server-sync-folders-list-error",
                    &[("error", &e)],
                ));
            }
        }
    }

    pub(super) async fn fetch_memory_index(&mut self) {
        let url = Self::resolved_server_url();
        let _token = match Self::server_api_token() {
            Some(t) => t,
            None => return,
        };
        let base = Self::server_http_base_url(&url);
        match Self::server_http_client()
            .get(format!("{}/api/memory", base))
            .send()
            .await
        {
            Ok(res) if res.status().is_success() => {
                if let Ok(value) = res.json::<serde_json::Value>().await {
                    let entries = value
                        .get("entries")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    Some(blazer_common::RemoteMemoryEntry {
                                        scope: item.get("scope")?.as_str()?.to_string(),
                                        name: item.get("name")?.as_str()?.to_string(),
                                        title: item
                                            .get("title")
                                            .and_then(|v| v.as_str())
                                            .map(|s| s.to_string()),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.memory_entries = entries;
                }
            }
            _ => {
                self.memory_entries = Vec::new();
            }
        }
    }

    pub(super) async fn workspace_list(
        base_url: &str,
    ) -> std::result::Result<(Vec<serde_json::Value>, Vec<String>), String> {
        let lang = i18n::resolve_lang();
        let url = format!("{}/api/tools/execute", base_url.trim_end_matches('/'));
        let body = serde_json::json!({
            "tool_name": "workspace_manage",
            "args": { "action": "list" }
        });
        let resp = Self::server_http_client()
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| {
                i18n::t(
                    &lang,
                    "server-workspace-connect-error",
                    &[("url", &url), ("error", &e.to_string())],
                )
                .to_string()
            })?;
        let status = resp.status();
        let payload: serde_json::Value = resp.json().await.map_err(|e| {
            i18n::t(
                &lang,
                "server-workspace-non-json-response",
                &[("error", &e.to_string())],
            )
            .to_string()
        })?;
        if !status.is_success() {
            let err = payload
                .get("error")
                .and_then(|e| e.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| i18n::t_simple(&lang, "server-unknown-error").to_string());
            return Err(err);
        }
        let output = payload.get("output").and_then(|o| o.as_str()).unwrap_or("");
        let parsed: serde_json::Value =
            serde_json::from_str(output).unwrap_or(serde_json::json!({}));
        let workspaces = parsed
            .get("workspaces")
            .and_then(|w| w.as_array())
            .cloned()
            .unwrap_or_default();
        let busy = parsed
            .get("busy")
            .and_then(|b| b.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Ok((workspaces, busy))
    }

    pub(super) async fn workspace_attach(
        base_url: &str,
        workspace_id: &str,
    ) -> std::result::Result<String, String> {
        let lang = i18n::resolve_lang();
        let url = format!("{}/api/tools/execute", base_url.trim_end_matches('/'));
        let body = serde_json::json!({
            "tool_name": "workspace_manage",
            "args": { "action": "attach", "workspace_id": workspace_id }
        });
        let resp = Self::server_http_client()
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| {
                i18n::t(
                    &lang,
                    "server-workspace-connect-error",
                    &[("url", &url), ("error", &e.to_string())],
                )
                .to_string()
            })?;
        let status = resp.status();
        let payload: serde_json::Value = resp.json().await.map_err(|e| {
            i18n::t(
                &lang,
                "server-workspace-non-json-response",
                &[("error", &e.to_string())],
            )
            .to_string()
        })?;
        if !status.is_success() {
            let err = payload
                .get("error")
                .and_then(|e| e.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| i18n::t_simple(&lang, "server-unknown-error").to_string());
            return Err(err);
        }
        Ok(payload
            .get("output")
            .and_then(|o| o.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| i18n::t_simple(&lang, "server-workspace-attached").to_string()))
    }

    pub(super) fn resolved_server_url() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.server_url)
            .map(|url| url.trim().trim_end_matches('/').to_string())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "http://localhost:8080".into())
    }

    /// `resolved_server_url`, snapshot-backed — the omen-alpha fix. Used by
    /// `llm_for_server_relay`, on the turn-sending path.
    /// `resolved_server_url`, against an explicit `[connection]` snapshot —
    /// see `server_api_token_for`.
    pub(super) fn resolved_server_url_for(connection: &BlazerClientTomlConnection) -> String {
        connection
            .server_url
            .as_deref()
            .map(|url| url.trim().trim_end_matches('/').to_string())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "http://localhost:8080".into())
    }

    /// `resolved_server_url_for`, against `self.connection_snapshot`.
    pub(super) fn resolved_server_url_snapshot(&self) -> String {
        Self::resolved_server_url_for(&self.connection_snapshot)
    }

    pub(super) fn preferred_server_provider_id() -> Option<String> {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.server_provider)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    pub(super) fn preferred_server_model() -> Option<String> {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.server_model)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    /// `preferred_server_model`, snapshot-backed — the omen-alpha fix. Used
    /// by `llm_for_server_relay` as the fallback when this process has not
    /// yet fetched `server_backend_state.active_model`.
    /// `preferred_server_model`, against an explicit `[connection]` snapshot
    /// — see `server_api_token_for`.
    pub(super) fn preferred_server_model_for(
        connection: &BlazerClientTomlConnection,
    ) -> Option<String> {
        connection
            .server_model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    /// `preferred_server_model_for`, against `self.connection_snapshot`.
    pub(super) fn preferred_server_model_snapshot(&self) -> Option<String> {
        Self::preferred_server_model_for(&self.connection_snapshot)
    }

    pub(super) fn remember_server_backend_selection(
        &mut self,
        provider_id: &str,
        model_name: Option<&str>,
    ) -> std::result::Result<(), String> {
        let provider_id = provider_id.trim().to_string();
        let model_name = model_name
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        self.update_client_connection(|connection| {
            connection.server_provider = Some(provider_id);
            connection.server_model = model_name;
        })
        .map(|_| ())
    }

    /// Tool-calling mode for a server-mode turn on `model`: what the server
    /// resolved for its active model, and text for anything it did not
    /// describe (another model, or a server too old to say).
    pub(super) fn server_tool_mode(
        state: Option<&ServerBackendStateView>,
        model: &str,
    ) -> blazer_common::llm::ToolMode {
        use blazer_common::llm::ToolMode;
        let Some(state) = state else {
            return ToolMode::Text;
        };
        let same_model = state.active_model.as_deref().map(str::trim) == Some(model.trim());
        match state.active_tool_mode.as_deref() {
            Some("native") if same_model => ToolMode::Native,
            _ => ToolMode::Text,
        }
    }

    pub(super) fn current_server_provider_kind(state: &ServerBackendStateView) -> String {
        state
            .providers
            .iter()
            .find(|provider| provider.id == state.active_provider_id)
            .map(|provider| provider.provider.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| state.active_provider_kind.clone())
    }

    pub(super) fn server_provider_display_name(state: &ServerBackendStateView) -> String {
        provider_kind_label(&Self::current_server_provider_kind(state)).to_string()
    }

    pub(super) fn server_chat_ws_url(server_url: &str) -> String {
        let normalized = server_url.trim().trim_end_matches('/');
        let with_scheme = if normalized.starts_with("ws://")
            || normalized.starts_with("wss://")
            || normalized.starts_with("http://")
            || normalized.starts_with("https://")
        {
            normalized.to_string()
        } else {
            format!("http://{}", normalized)
        };

        let ws_url = if with_scheme.ends_with("/ws/chat") {
            with_scheme
                .replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1)
        } else {
            let ws_base = with_scheme
                .replacen("https://", "wss://", 1)
                .replacen("http://", "ws://", 1);
            format!("{}/ws/chat", ws_base)
        };

        match Self::server_api_token() {
            Some(token) => format!("{}?token={}", ws_url, urlencoding::encode(&token)),
            None => ws_url,
        }
    }

    /// The DIRECT-mode provider config, despite living in the server-backend
    /// file: every caller (`backend_complete`'s non-server arm, the model
    /// picker, `/provider models`) uses it to dial the user's own endpoint, not
    /// the server. Same constructor as the main turn and `/compact`.
    ///
    /// Going through the constructor also gives this path a resolved
    /// `max_tokens`, which the hand-built literal left at `None`. Inert at all
    /// three callers: `backend_complete` overwrites it with its own per-call
    /// cap on the very next line, and `fetch_openai_compat_models` reads only
    /// `base_url` and `api_key`.
    ///
    /// Pure over `connection` — the omen-alpha fix — so this one function
    /// serves `active_provider_config_snapshot` (via `self.connection_snapshot`)
    /// and `backend_complete`/`backend_title` directly (they run detached from
    /// `self` inside a `tokio::spawn` and are handed a clone captured before
    /// the spawn), so the answer always matches the connection that was
    /// actually captured, never whatever a sibling TUI wrote most recently.
    pub(super) fn active_provider_config_for(
        connection: &BlazerClientTomlConnection,
    ) -> std::result::Result<ProviderConfig, String> {
        Ok(Self::resolved_direct_provider_config_for(
            connection,
            &Self::llm_from_env_for(connection)?,
        ))
    }

    /// `active_provider_config_for`, against `self.connection_snapshot`.
    pub(super) fn active_provider_config_snapshot(
        &self,
    ) -> std::result::Result<ProviderConfig, String> {
        Self::active_provider_config_for(&self.session_connection_snapshot())
    }

    /// In server mode the parent's provider catalog is the SERVER's providers,
    /// each as a client of the relay that names its own `provider_id`. A child
    /// pinned to another provider then reaches that provider through the
    /// server, with its model's context, output cap and tool mode. Tools still
    /// run in the TUI: this only changes who the model call is addressed to.
    pub(super) fn server_provider_catalog_snapshot(
        &mut self,
    ) -> std::collections::HashMap<String, ProviderConfig> {
        let Some(state) = self.server_backend_state.clone() else {
            return std::collections::HashMap::new();
        };
        let server_url = self.resolved_server_url_snapshot();
        let token = self.server_api_token_snapshot();
        let mut catalog = std::collections::HashMap::new();

        for provider in &state.providers {
            let model = provider
                .active_model
                .clone()
                .or_else(|| provider.models.first().cloned())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            let Some(model) = model else {
                continue;
            };
            let Ok(mut config) = server_relay_provider_config(&server_url, model.clone()) else {
                continue;
            };
            config.api_key = token.clone();
            config.model_name = Some(model.clone());
            config.vision_supported = provider.vision_supported;
            config.max_tokens = provider.model_output_tokens.get(&model).copied();
            config.context_window_tokens = provider
                .model_context_sizes
                .get(&model)
                .copied()
                .map(|value| value as usize)
                .or_else(|| provider.context_size.map(|value| value as usize));

            let active_pair = state.active_provider_id == provider.id
                && state.active_model.as_deref().map(str::trim) == Some(model.as_str());
            let tool_mode = if active_pair {
                Self::server_tool_mode(Some(&state), &model)
            } else if let Some(cached) =
                self.cached_server_tool_mode(Some(&provider.id), &model)
            {
                cached
            } else {
                Self::fetch_server_model_tool_mode(&server_url, &provider.id, &model)
                    .unwrap_or(blazer_common::llm::ToolMode::Text)
            };
            config.tool_mode = Some(tool_mode);
            config.extra_body = Some(serde_json::json!({
                "provider_id": provider.id,
            }));
            catalog.insert(provider.id.clone(), config);
        }
        catalog
    }

    pub(super) fn server_http_base_url(server_url: &str) -> String {
        blazer_common::normalize_http_base_url(server_url)
    }

    /// How long `/server on` waits for an address to answer before calling it
    /// dead. The background refresh (`fetch_server_backend_state`) sets no
    /// timeout of its own and can hang on a black-holed address; this probe is
    /// what the person waits on with the keyboard blocked, so it is short. A
    /// LAN round trip is single-digit milliseconds; three seconds leaves room
    /// for a slow name lookup and still feels like an answer.
    pub(super) const SERVER_PROBE_TIMEOUT: std::time::Duration =
        std::time::Duration::from_secs(3);

    /// One blocking read of `/api/backend` with a deadline — what `/server on`
    /// uses to decide whether the address it was given is worth switching to.
    pub(super) fn probe_server_connection(
        server_url: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        Self::fetch_server_backend_state_within(server_url, Some(Self::SERVER_PROBE_TIMEOUT))
    }

    pub(super) fn fetch_server_backend_state(
        server_url: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        Self::fetch_server_backend_state_within(server_url, None)
    }

    pub(super) fn fetch_server_backend_state_within(
        server_url: &str,
        timeout: Option<std::time::Duration>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(server_url);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let request = Self::server_http_client().get(format!("{}/api/backend", base));
                let request = match timeout {
                    Some(timeout) => request.timeout(timeout),
                    None => request,
                };
                let res = request.send().await.map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    let status_code = res.status().as_u16();
                    return Err(server_http_status_error(
                        &lang,
                        status_code,
                        Self::server_api_token().is_some(),
                    ));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    pub(super) fn select_server_backend(
        server_url: &str,
        provider_id: &str,
        model_name: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let model_name = model_name
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                    "modelName": model_name,
                });
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/select", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    let status_code = res.status().as_u16();
                    return Err(server_http_status_error(
                        &lang,
                        status_code,
                        Self::server_api_token().is_some(),
                    ));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    pub(super) fn refresh_server_backend_models(
        server_url: &str,
        provider_id: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                });
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/refresh-models", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    let status_code = res.status().as_u16();
                    return Err(server_http_status_error(
                        &lang,
                        status_code,
                        Self::server_api_token().is_some(),
                    ));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    pub(super) fn update_server_backend_routes(
        server_url: &str,
        oracle_provider_id: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(server_url);
        let oracle = oracle_provider_id.map(str::to_string);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let mut payload = serde_json::Map::new();
                if let Some(id) = oracle {
                    payload.insert(
                        "oracleProviderId".to_string(),
                        serde_json::Value::String(id),
                    );
                } else {
                    payload.insert(
                        "oracleProviderId".to_string(),
                        serde_json::Value::String(String::new()),
                    );
                }
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/routes", base))
                    .json(&serde_json::Value::Object(payload))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    let status_code = res.status().as_u16();
                    return Err(server_http_status_error(
                        &lang,
                        status_code,
                        Self::server_api_token().is_some(),
                    ));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    /// Set (or clear, when `reasoning_effort` is `None`) the reasoning effort for
    /// one model of a provider. Reasoning effort is stored per-model on the
    /// server (a provider like OpenRouter hosts many models with wildly
    /// different reasoning-effort support), so this hits the dedicated
    /// `/api/backend/set-model-reasoning-effort` endpoint scoped by `model` —
    /// NOT the flat `/api/backend/update` route, which has no reasoning-effort
    /// field at all since tonight's per-model migration.
    pub(super) fn update_server_backend_reasoning_effort(
        server_url: &str,
        provider_id: &str,
        model: &str,
        reasoning_effort: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let model = model.trim().to_string();
        let reasoning_effort = reasoning_effort
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                    "model": model,
                    "reasoningEffort": reasoning_effort,
                });
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/set-model-reasoning-effort", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    let status_code = res.status().as_u16();
                    return Err(server_http_status_error(
                        &lang,
                        status_code,
                        Self::server_api_token().is_some(),
                    ));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                serde_json::from_value::<ServerBackendStateView>(value).map_err(|e| e.to_string())
            })
        })
    }

    pub(super) fn update_server_backend_cache(&mut self, state: ServerBackendStateView) {
        self.server_backend_state = Some(state);
        self.invalidate_max_context_cache();
        self.server_backend_fetched_at = Some(std::time::Instant::now());
    }

    pub(super) fn clear_server_backend_cache(&mut self) {
        self.server_backend_state = None;
        self.server_backend_fetched_at = None;
    }

    /// How long a cached `/api/backend` answer is trusted at turn start.
    ///
    /// Re-reading it on every turn costs one round trip on the local network,
    /// which is nothing next to the model call that follows — but a person
    /// sending several messages in a row would pay it each time for a value
    /// that changes at most a few times a day.
    pub(super) const SERVER_STATE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(5);

    /// Refresh the cached server state if it is older than
    /// [`SERVER_STATE_MAX_AGE`], so a tool-mode change reaches the agent this
    /// turn instead of the next session.
    ///
    /// A failed read keeps the cache it already has and says nothing: the turn
    /// is about to fail on its own if the server is unreachable, and a stale
    /// tool mode is never worse than refusing to send. It does mark the cache
    /// as just checked, so a dead server does not cost two timeouts per turn.
    pub(super) fn refresh_server_backend_for_turn(&mut self) {
        if self.server_state_is_fresh() {
            return;
        }
        let server_url = self.resolved_server_url_snapshot();
        // With a deadline: this runs with the keyboard blocked, and the plain
        // fetch has none — a server that accepts and never answers froze the
        // TUI on Enter (review 14-11).
        match Self::fetch_server_backend_state_within(&server_url, Some(Self::SERVER_PROBE_TIMEOUT)) {
            Ok(state) => self.update_server_backend_cache(state),
            Err(_) => {
                self.server_backend_fetched_at = Some(std::time::Instant::now());
            }
        }
    }

    fn server_state_is_fresh(&self) -> bool {
        self.server_backend_fetched_at
            .is_some_and(|at| at.elapsed() < Self::SERVER_STATE_MAX_AGE)
    }

    /// Tool-calling mode for the turn about to be built. The one place turn
    /// start calls, so a test can exercise what the agent actually gets.
    ///
    /// In server mode the answer belongs to the server and can change between
    /// two turns (a `providers.json` edit, or `set-model-tool-mode` from the
    /// web), so the cache is re-read when it has aged out first.
    pub(super) fn tool_mode_for_turn(
        &mut self,
        connection_mode: &str,
        model: &str,
    ) -> blazer_common::llm::ToolMode {
        if connection_mode == "server" {
            let provider_id = self.session_model_pair().1;
            self.server_session_tool_mode(provider_id.as_deref(), model)
        } else {
            self.resolved_tool_mode_snapshot(model)
        }
    }

    /// Fetch the server's effective tool mode for one `(provider, model)`.
    /// Used when the session is on a model that is not the server's active
    /// one: `activeToolMode` describes only the active model.
    pub(super) fn fetch_server_model_tool_mode(
        server_url: &str,
        provider_id: &str,
        model: &str,
    ) -> std::result::Result<blazer_common::llm::ToolMode, String> {
        use blazer_common::llm::ToolMode;
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim();
        let model = model.trim();
        if provider_id.is_empty() || model.is_empty() {
            return Err("providerId and model are required".to_string());
        }
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let url = format!(
                    "{}/api/backend/model-metadata?providerId={}&model={}",
                    base,
                    urlencoding::encode(provider_id),
                    urlencoding::encode(model)
                );
                let res = Self::server_http_client()
                    .get(url)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("model-metadata failed with {}", res.status()));
                }
                let value = res
                    .json::<serde_json::Value>()
                    .await
                    .map_err(|e| e.to_string())?;
                if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                    return Err(error.to_string());
                }
                Ok(match value.get("toolMode").and_then(|v| v.as_str()) {
                    Some("native") => ToolMode::Native,
                    _ => ToolMode::Text,
                })
            })
        })
    }

    /// Tool-calling mode for this session's `(provider, model)` in server
    /// mode. If the pair IS the server's active one, its published
    /// `activeToolMode` is authoritative and costs no round trip; otherwise
    /// the metadata for that exact pair is asked for and cached briefly.
    pub(super) fn server_session_tool_mode(
        &mut self,
        provider_id: Option<&str>,
        model: &str,
    ) -> blazer_common::llm::ToolMode {
        use blazer_common::llm::ToolMode;
        self.refresh_server_backend_for_turn();

        let provider_id = provider_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                self.server_backend_state
                    .as_ref()
                    .map(|state| state.active_provider_id.clone())
            });
        let Some(provider_id) = provider_id else {
            return ToolMode::Text;
        };

        if let Some(state) = self.server_backend_state.as_ref() {
            let same_pair = state.active_provider_id == provider_id
                && state.active_model.as_deref().map(str::trim) == Some(model.trim());
            if same_pair {
                return Self::server_tool_mode(Some(state), model);
            }
        }

        let key = (provider_id.clone(), model.trim().to_string());
        if let Some((at, mode)) = self.server_model_tool_modes.borrow().get(&key) {
            if at.elapsed() < Self::SERVER_STATE_MAX_AGE {
                return *mode;
            }
        }

        let server_url = self.resolved_server_url_snapshot();
        match Self::fetch_server_model_tool_mode(&server_url, &provider_id, model) {
            Ok(mode) => {
                self.server_model_tool_modes
                    .borrow_mut()
                    .insert(key, (std::time::Instant::now(), mode));
                mode
            }
            Err(error) => {
                tracing::warn!(
                    target: "blazer::tui",
                    provider = %provider_id,
                    model = %model,
                    %error,
                    "model-metadata tool mode unavailable; keeping the cached one"
                );
                self.server_model_tool_modes
                    .borrow()
                    .get(&key)
                    .map(|(_, mode)| *mode)
                    .unwrap_or(ToolMode::Text)
            }
        }
    }

    /// The last tool mode fetched for this pair, if it is still within the
    /// cache window. Display-only accessor; the turn path is what fetches.
    pub(super) fn cached_server_tool_mode(
        &self,
        provider_id: Option<&str>,
        model: &str,
    ) -> Option<blazer_common::llm::ToolMode> {
        let provider_id = provider_id.map(str::trim).filter(|value| !value.is_empty())?;
        self.server_model_tool_modes
            .borrow()
            .get(&(provider_id.to_string(), model.trim().to_string()))
            .filter(|(at, _)| at.elapsed() < Self::SERVER_STATE_MAX_AGE)
            .map(|(_, mode)| *mode)
    }

    pub(super) fn refresh_server_backend_state(
        &mut self,
    ) -> std::result::Result<ServerBackendStateView, String> {
        if Self::resolved_connection_mode() != "server" {
            self.clear_server_backend_cache();
            return Err(i18n::t_simple(&self.lang, "server-direct-mode-active").to_string());
        }

        if let Some(ref tx) = self.backend_refresh_tx {
            if !self.refreshing_backend {
                self.refreshing_backend = true;
                let tx = tx.clone();
                let server_url = Self::resolved_server_url();
                let preferred_provider_id = Self::preferred_server_provider_id();
                let preferred_model = Self::preferred_server_model();
                let lang = self.lang.clone();

                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        let mut state = Self::fetch_server_backend_state(&server_url)?;
                        if let Some(preferred_provider_id) = preferred_provider_id {
                            let provider_exists = state
                                .providers
                                .iter()
                                .any(|provider| provider.id == preferred_provider_id);
                            let current_model = state
                                .providers
                                .iter()
                                .find(|provider| provider.id == state.active_provider_id)
                                .and_then(|provider| provider.active_model.clone())
                                .or_else(|| state.active_model.clone());
                            let provider_differs =
                                state.active_provider_id != preferred_provider_id;
                            let model_differs = preferred_model
                                .as_deref()
                                .is_some_and(|model| current_model.as_deref() != Some(model));

                            if provider_exists && (provider_differs || model_differs) {
                                state = Self::select_server_backend(
                                    &server_url,
                                    &preferred_provider_id,
                                    preferred_model.as_deref(),
                                )?;
                            }
                        }
                        Ok(state)
                    })
                    .await;

                    let send_res = match res {
                        Ok(inner_res) => inner_res,
                        Err(e) => Err(i18n::t(
                            &lang,
                            "server-task-panicked",
                            &[("error", &e.to_string())],
                        )
                        .to_string()),
                    };

                    let _ = tx.send(send_res);
                });
            }
        }

        if let Some(ref state) = self.server_backend_state {
            Ok(state.clone())
        } else {
            Err(i18n::t_simple(&self.lang, "server-loading-state").to_string())
        }
    }

    pub(super) async fn set_server_model_context(
        &mut self,
        provider_id: &str,
        model: &str,
        ctx: Option<u32>,
    ) -> Result<(), String> {
        let base = Self::resolved_server_url();
        let body = serde_json::json!({
            "providerId": provider_id, "model": model, "contextTokens": ctx,
        });
        let res = Self::server_http_client()
            .post(format!(
                "{}/api/backend/set-model-context",
                base.trim_end_matches('/')
            ))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            let status_code = res.status().as_u16();
            return Err(i18n::t(
                &self.lang,
                "server-model-context-error",
                &[("status", &status_code)],
            )
            .to_string());
        }
        self.clear_server_backend_cache();
        let _ = self.refresh_server_backend_state();
        Ok(())
    }

    pub(super) async fn set_server_model_tool_mode(
        &mut self,
        provider_id: &str,
        model: &str,
        mode: Option<&str>,
    ) -> Result<(), String> {
        let base = Self::resolved_server_url();
        let body = serde_json::json!({
            "providerId": provider_id, "model": model, "mode": mode,
        });
        let res = Self::server_http_client()
            .post(format!(
                "{}/api/backend/set-model-tool-mode",
                base.trim_end_matches('/')
            ))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            let status_code = res.status().as_u16();
            return Err(i18n::t(
                &self.lang,
                "toolmode-server-error",
                &[("status", &status_code)],
            )
            .to_string());
        }
        self.clear_server_backend_cache();
        let _ = self.refresh_server_backend_state();
        Ok(())
    }

    pub(super) async fn set_server_model_output_tokens(
        &mut self,
        provider_id: &str,
        model: &str,
        output_tokens: Option<u32>,
    ) -> Result<(), String> {
        let base = Self::resolved_server_url();
        let body = serde_json::json!({
            "providerId": provider_id, "model": model, "outputTokens": output_tokens,
        });
        let res = Self::server_http_client()
            .post(format!(
                "{}/api/backend/set-model-output-tokens",
                base.trim_end_matches('/')
            ))
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            let status_code = res.status().as_u16();
            return Err(i18n::t(
                &self.lang,
                "server-model-output-error",
                &[("status", &status_code)],
            )
            .to_string());
        }
        self.clear_server_backend_cache();
        let _ = self.refresh_server_backend_state();
        Ok(())
    }
}

#[cfg(test)]
mod server_http_status_tests {
    use super::*;

    #[test]
    fn unauthorized_without_a_token_tells_the_user_how_to_login() {
        let lang = "es".parse().expect("valid locale");
        let message = server_http_status_error(&lang, 401, false);
        assert!(message.contains("/login"));
        assert!(message.contains("no tiene credenciales"));
    }

    #[test]
    fn unauthorized_with_a_token_explains_that_it_was_rejected() {
        let lang = "en".parse().expect("valid locale");
        let message = server_http_status_error(&lang, 401, true);
        assert!(message.contains("/login"));
        assert!(message.contains("rejected"));
    }

    #[test]
    fn another_status_keeps_the_generic_http_message() {
        let lang = "es".parse().expect("valid locale");
        let message = server_http_status_error(&lang, 503, false);
        assert!(message.starts_with("HTTP "));
        assert!(message.contains("503"));
    }
}

impl App {
    /// `/search` — show the provider chain, or set which tier to buy.
    ///
    /// Server mode only, deliberately. In server mode the search tool runs on
    /// the server, so the server's setting is the one that decides — a local
    /// override here would be a knob that changes nothing, which is worse than
    /// no knob at all.
    pub(super) fn search_providers_command(
        &mut self,
        provider: Option<&str>,
        tier: Option<&str>,
    ) -> String {
        if Self::resolved_connection_mode() != "server" {
            return crate::tui::i18n::t_simple(&self.lang, "search-direct-mode").to_string();
        }
        let base = Self::server_http_base_url(&Self::resolved_server_url());
        let token = Self::server_api_token();

        let request = |method: String, url: String, body: Option<serde_json::Value>| {
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(async move {
                    let client = reqwest::Client::builder()
                        .timeout(std::time::Duration::from_secs(20))
                        .build()
                        .map_err(|e| e.to_string())?;
                    let mut req = match method.as_str() {
                        "PUT" => client.put(&url),
                        _ => client.get(&url),
                    };
                    if let Some(token) = token.clone() {
                        req = req.bearer_auth(token);
                    }
                    if let Some(body) = body {
                        req = req.json(&body);
                    }
                    req.send()
                        .await
                        .map_err(|e| e.to_string())?
                        .json::<serde_json::Value>()
                        .await
                        .map_err(|e| e.to_string())
                })
            })
        };

        // `/search <provider> <tier>` sets it; anything less just reports.
        if let (Some(provider), Some(tier)) = (provider, tier) {
            let url = format!("{base}/api/tools/search-tier/{provider}");
            return match request("PUT".into(), url, Some(serde_json::json!({ "tier": tier }))) {
                Ok(value) => match value.get("error").and_then(|e| e.as_str()) {
                    Some(error) => crate::tui::i18n::t(
                        &self.lang,
                        "search-tier-failed",
                        &[("error", &error.to_string())],
                    )
                    .to_string(),
                    None => crate::tui::i18n::t(
                        &self.lang,
                        "search-tier-set",
                        &[("provider", &provider.to_string()), ("tier", &tier.to_string())],
                    )
                    .to_string(),
                },
                Err(error) => crate::tui::i18n::t(
                    &self.lang,
                    "search-tier-failed",
                    &[("error", &error.to_string())],
                )
                .to_string(),
            };
        }

        match request("GET".into(), format!("{base}/api/tools/search-keys"), None) {
            Err(error) => crate::tui::i18n::t(
                &self.lang,
                "search-read-failed",
                &[("error", &error.to_string())],
            )
            .to_string(),
            Ok(value) => {
                let providers = value
                    .get("providers")
                    .and_then(|p| p.as_array())
                    .cloned()
                    .unwrap_or_default();
                if providers.is_empty() {
                    return crate::tui::i18n::t_simple(&self.lang, "search-none").to_string();
                }
                let mut out = crate::tui::i18n::t_simple(&self.lang, "search-header").to_string();
                out.push('\n');
                for (index, entry) in providers.iter().enumerate() {
                    let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                    let configured = entry
                        .get("configured")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let tier = entry
                        .get("tier")
                        .and_then(|v| v.as_str())
                        .unwrap_or("—");
                    let tiers = entry
                        .get("tiers")
                        .and_then(|v| v.as_array())
                        .map(|list| {
                            list.iter()
                                .filter_map(|t| t.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let state = if configured {
                        crate::tui::i18n::t_simple(&self.lang, "search-with-key").to_string()
                    } else {
                        crate::tui::i18n::t_simple(&self.lang, "search-without-key").to_string()
                    };
                    let tiers_suffix = if tiers.is_empty() {
                        String::new()
                    } else {
                        crate::tui::i18n::t(
                            &self.lang,
                            "search-tier-possible",
                            &[("tiers", &tiers)],
                        )
                        .to_string()
                    };
                    out.push_str(
                        &crate::tui::i18n::t(
                            &self.lang,
                            "search-line",
                            &[
                                ("index", &(index + 1).to_string()),
                                ("id", &id.to_string()),
                                ("state", &state),
                                ("tier", &tier.to_string()),
                                ("tiers", &tiers_suffix),
                            ],
                        )
                        .to_string(),
                    );
                    out.push('\n');
                }
                out.push_str(
                    &crate::tui::i18n::t_simple(&self.lang, "search-change").to_string(),
                );
                out
            }
        }
    }
}

#[cfg(test)]
mod server_tool_mode_tests {
    use super::*;
    use blazer_common::llm::ToolMode;

    fn state(tool_mode: Option<&str>) -> ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "xiaomi-token-plan-ams",
            "activeProviderLabel": "Xiaomi",
            "activeModel": "mimo-v2.6-pro",
            "activeToolMode": tool_mode,
            "providers": [],
        }))
        .expect("state parses")
    }

    // 2026-10-26: server-mode TUI agents always ran the text protocol, and
    // MiMo wrote half of its calls in a shape nobody could read.
    #[test]
    fn the_server_mode_agent_follows_the_servers_tool_mode() {
        let native = state(Some("native"));
        assert_eq!(
            App::server_tool_mode(Some(&native), "mimo-v2.6-pro"),
            ToolMode::Native
        );
        // The relay may serve another model than the active one: only the
        // active model's mode is known.
        assert_eq!(
            App::server_tool_mode(Some(&native), "glm-5.2"),
            ToolMode::Text
        );
        assert_eq!(
            App::server_tool_mode(Some(&state(Some("text"))), "mimo-v2.6-pro"),
            ToolMode::Text
        );
        // An older server says nothing: text, as before.
        assert_eq!(
            App::server_tool_mode(Some(&state(None)), "mimo-v2.6-pro"),
            ToolMode::Text
        );
        assert_eq!(App::server_tool_mode(None, "mimo-v2.6-pro"), ToolMode::Text);
    }

    /// A `[connection]` in server mode pointed at `url`, as a TUI started that
    /// way would have snapshotted at boot.
    fn server_mode_app(url: &str) -> App {
        let mut app = App::default();
        app.connection_snapshot = crate::tui::models::BlazerClientTomlConnection {
            mode: Some("server".into()),
            server_url: Some(url.into()),
            ..Default::default()
        };
        app
    }

    /// One canned `/api/backend` answer per request, in order, on a local port.
    /// The last answer repeats. Returns the URL.
    fn pretend_server(bodies: Vec<&'static str>) -> String {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let bodies = std::sync::Arc::new(bodies);
        let served = std::sync::Arc::new(AtomicUsize::new(0));
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let index = served.fetch_add(1, Ordering::SeqCst);
                let body = bodies[index.min(bodies.len() - 1)];
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        url
    }

    const NATIVE_STATE: &str = r#"{
        "activeProviderId": "qwencloud",
        "activeProviderLabel": "Qwen",
        "activeModel": "mimo-v2.6-pro",
        "activeToolMode": "native",
        "providers": []
    }"#;

    const TEXT_STATE: &str = r#"{
        "activeProviderId": "qwencloud",
        "activeProviderLabel": "Qwen",
        "activeModel": "mimo-v2.6-pro",
        "activeToolMode": "text",
        "providers": []
    }"#;

    // 2026-11-13 (encargo 37): a server-mode session never learned that the
    // server's tool mode had changed — the cache was read once and reused for
    // the life of the process. Building the agent asks again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_mode_agent_picks_up_a_tool_mode_change_on_the_next_turn() {
        let url = pretend_server(vec![TEXT_STATE, NATIVE_STATE]);
        let mut app = server_mode_app(&url);

        // Turn 1: the cache is empty, so this reads the server.
        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Text
        );

        // Between turns the person switched the model to native tools on the
        // server. Age the cache past its window, as a real pause would.
        app.server_backend_fetched_at = Some(
            std::time::Instant::now()
                - App::SERVER_STATE_MAX_AGE
                - std::time::Duration::from_secs(1),
        );

        // Turn 2 — what `handle_submit` hands the `AgentBuilder`.
        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Native,
            "the next turn must run with the mode the server reports now"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cache_inside_its_window_is_not_read_again() {
        // The refresh is worth one round trip per turn, not one per keystroke
        // burst: several messages in a row reuse the answer for a few seconds.
        let url = pretend_server(vec![TEXT_STATE, NATIVE_STATE]);
        let mut app = server_mode_app(&url);

        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Text
        );
        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Text,
            "the second call must have used the cache, not the second answer"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_refresh_keeps_the_mode_it_already_had() {
        // A dead server must not silently downgrade the session to the text
        // protocol: the turn is about to fail anyway, and losing native tools
        // on a transient blip would be a second, unrelated failure.
        let mut app = server_mode_app("http://127.0.0.1:1");
        app.update_server_backend_cache(
            serde_json::from_str::<ServerBackendStateView>(NATIVE_STATE).unwrap(),
        );
        app.server_backend_fetched_at = Some(
            std::time::Instant::now()
                - App::SERVER_STATE_MAX_AGE
                - std::time::Duration::from_secs(1),
        );

        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Native
        );
    }

    #[test]
    fn a_server_profile_on_another_provider_gets_a_relay_client_with_its_provider_id() {
        let mut app = server_mode_app("http://127.0.0.1:1");
        app.update_server_backend_cache(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "qwen",
                "activeProviderLabel": "Qwen",
                "activeModel": "qwen4-max-preview",
                "activeToolMode": "native",
                "providers": [
                    {
                        "id": "qwen",
                        "label": "Qwen",
                        "provider": "openai",
                        "baseUrl": "https://qwen.example",
                        "activeModel": "qwen4-max-preview",
                        "models": ["qwen4-max-preview"],
                        "contextSize": 262144,
                        "modelContextSizes": {"qwen4-max-preview": 262144},
                        "modelOutputTokens": {"qwen4-max-preview": 32768},
                        "visionSupported": false
                    },
                    {
                        "id": "deepseek",
                        "label": "DeepSeek",
                        "provider": "openai",
                        "baseUrl": "https://deepseek.example",
                        "activeModel": "deepseek-v4",
                        "models": ["deepseek-v4"],
                        "contextSize": 131072,
                        "modelContextSizes": {"deepseek-v4": 131072},
                        "modelOutputTokens": {"deepseek-v4": 8192},
                        "visionSupported": true
                    }
                ]
            }))
            .unwrap(),
        );
        app.server_model_tool_modes.borrow_mut().insert(
            ("deepseek".to_string(), "deepseek-v4".to_string()),
            (std::time::Instant::now(), ToolMode::Native),
        );

        let catalog = app.server_provider_catalog_snapshot();
        let deepseek = catalog
            .get("deepseek")
            .expect("the server's other provider is in the child catalog");
        assert_eq!(
            deepseek.extra_body.as_ref().unwrap()["provider_id"],
            "deepseek",
            "the child's requests must name the server provider"
        );
        assert_eq!(deepseek.model_name.as_deref(), Some("deepseek-v4"));
        assert_eq!(deepseek.max_tokens, Some(8192));
        assert_eq!(deepseek.context_window_tokens, Some(131_072));
        assert_eq!(deepseek.tool_mode, Some(ToolMode::Native));
        assert!(
            catalog.contains_key("qwen"),
            "the parent's own provider stays available too"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_on_a_non_active_model_gets_its_own_tool_mode() {
        const METADATA_NATIVE: &str = r#"{
            "providerId": "other",
            "model": "session-model",
            "toolMode": "native",
            "toolModeOrigin": "model"
        }"#;
        const METADATA_TEXT: &str = r#"{
            "providerId": "other",
            "model": "session-model",
            "toolMode": "text",
            "toolModeOrigin": "model"
        }"#;
        let url = pretend_server(vec![METADATA_NATIVE, METADATA_TEXT]);
        let mut app = server_mode_app(&url);
        app.update_server_backend_cache(serde_json::from_str::<ServerBackendStateView>(NATIVE_STATE).unwrap());
        app.active_session_mut().unwrap().provider_id = Some("other".into());
        app.active_session_mut().unwrap().model = Some("session-model".into());

        assert_eq!(
            app.tool_mode_for_turn("server", "session-model"),
            ToolMode::Native,
            "the session's own (provider, model) decides its tool mode"
        );
        assert_eq!(
            app.tool_mode_for_turn("server", "session-model"),
            ToolMode::Native,
            "the second turn uses the cached pair, not the newer server answer"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_that_never_answers_does_not_freeze_the_turn() {
        // The refresh runs with the keyboard blocked (`block_in_place` on the
        // UI loop). A server that accepts the connection and then says nothing
        // (aura asleep behind Tailscale, a black-holed address) must cost a
        // short wait, never the whole TCP timeout.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept() {
                held.push(stream);
            }
        });
        let mut app = server_mode_app(&url);
        app.update_server_backend_cache(
            serde_json::from_str::<ServerBackendStateView>(NATIVE_STATE).unwrap(),
        );
        app.server_backend_fetched_at = Some(
            std::time::Instant::now()
                - App::SERVER_STATE_MAX_AGE
                - std::time::Duration::from_secs(1),
        );

        let started = std::time::Instant::now();
        let mode = app.tool_mode_for_turn("server", "mimo-v2.6-pro");
        assert_eq!(mode, ToolMode::Native, "the cached mode is kept");
        assert!(
            started.elapsed() <= App::SERVER_PROBE_TIMEOUT + std::time::Duration::from_secs(1),
            "the turn waited {:?} on a silent server",
            started.elapsed()
        );
    }
}
