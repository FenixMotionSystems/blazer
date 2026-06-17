use super::*;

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

    /// Log in to the blazer-server's local-accounts endpoint and return the JWT.
    /// The login route is public (no bearer), so this uses a bare client rather
    /// than `server_http_client` (which would attach any stale token). The caller
    /// persists the token via `store_provider_api_key` for the next turn.
    pub(super) async fn server_login_request(
        base_url: &str,
        username: &str,
        password: &str,
    ) -> std::result::Result<String, String> {
        let url = format!("{}/api/auth/login", base_url.trim_end_matches('/'));
        let resp = reqwest::Client::new()
            .post(&url)
            .json(&serde_json::json!({ "username": username, "password": password }))
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| format!("no se pudo conectar a {url}: {e}"))?;
        let status = resp.status();
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("respuesta no-JSON del server: {e}"))?;
        if !status.is_success() {
            let err = body
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("credenciales inválidas");
            return Err(err.to_string());
        }
        body.get("token")
            .and_then(|t| t.as_str())
            .map(str::to_string)
            .ok_or_else(|| "el server no devolvió un token".to_string())
    }

    /// Mint a long-lived, revocable API key on the server using a freshly
    /// obtained JWT. Returns the raw key (shown once by the server).
    pub(super) async fn server_create_api_key(
        base_url: &str,
        jwt: &str,
        label: &str,
    ) -> std::result::Result<String, String> {
        let base = Self::server_http_base_url(base_url);
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .map_err(|e| e.to_string())?;
        let resp = client
            .post(format!("{}/api/auth/api-keys", base))
            .bearer_auth(jwt)
            .json(&serde_json::json!({ "label": label }))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let payload: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        payload
            .get("key")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| "missing key in response".to_string())
    }

    /// List the sessions stored under a sync slug on the server (the "git remote"
    /// for sessions). Authenticated GET; returns the raw session objects so the
    /// caller can render id/title/date/size.
    pub(super) async fn sync_list_request(
        base_url: &str,
        slug: &str,
    ) -> std::result::Result<Vec<serde_json::Value>, String> {
        // The slug is validated (`is_safe_session_id`) before we ever get here, so
        // it contains no characters that need percent-encoding.
        let url = format!(
            "{}/api/sync/{}/sessions",
            base_url.trim_end_matches('/'),
            slug
        );
        let resp = Self::server_http_client()
            .get(&url)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| format!("no se pudo conectar a {url}: {e}"))?;
        let status = resp.status();
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("respuesta no-JSON del server: {e}"))?;
        if !status.is_success() {
            let err = body
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("error desconocido");
            return Err(err.to_string());
        }
        Ok(body
            .get("sessions")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// List the sync slugs available on the server (for `/link` discovery).
    pub(super) async fn sync_list_slugs(
        base_url: &str,
    ) -> std::result::Result<Vec<serde_json::Value>, String> {
        let url = format!("{}/api/sync", base_url.trim_end_matches('/'));
        let resp = Self::server_http_client()
            .get(&url)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| format!("no se pudo conectar a {url}: {e}"))?;
        let status = resp.status();
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("respuesta no-JSON del server: {e}"))?;
        if !status.is_success() {
            let err = body
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("error desconocido");
            return Err(err.to_string());
        }
        Ok(body
            .get("slugs")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// Download a `.tar.zst` bundle of the slug's sessions (all, or the given ids).
    pub(super) async fn sync_pull(
        base_url: &str,
        slug: &str,
        ids: Option<&[String]>,
    ) -> std::result::Result<Vec<u8>, String> {
        let mut url = format!("{}/api/sync/{}/pull", base_url.trim_end_matches('/'), slug);
        if let Some(ids) = ids.filter(|v| !v.is_empty()) {
            url.push_str("?ids=");
            url.push_str(&ids.join(","));
        }
        let resp = Self::server_http_client()
            .get(&url)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| format!("no se pudo conectar a {url}: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let err = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Err(err);
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| format!("error leyendo el bundle: {e}"))
    }

    /// Upload a `.tar.zst` bundle (one or more sessions) to the slug. Returns the
    /// server's per-session outcomes (written / skipped_older / unchanged).
    pub(super) async fn sync_push(
        base_url: &str,
        slug: &str,
        bundle: Vec<u8>,
    ) -> std::result::Result<Vec<serde_json::Value>, String> {
        let url = format!("{}/api/sync/{}/push", base_url.trim_end_matches('/'), slug);
        let resp = Self::server_http_client()
            .post(&url)
            .header(reqwest::header::CONTENT_TYPE, "application/zstd")
            .timeout(std::time::Duration::from_secs(120))
            .body(bundle)
            .send()
            .await
            .map_err(|e| format!("no se pudo conectar a {url}: {e}"))?;
        let status = resp.status();
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("respuesta no-JSON del server: {e}"))?;
        if !status.is_success() {
            let err = body
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("error desconocido");
            return Err(err.to_string());
        }
        Ok(body
            .get("pushed")
            .and_then(|p| p.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// List runner workspaces via the server's workspace_manage tool endpoint.
    pub(super) async fn workspace_list(
        base_url: &str,
    ) -> std::result::Result<(Vec<serde_json::Value>, Vec<String>), String> {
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
            .map_err(|e| format!("no se pudo conectar a {url}: {e}"))?;
        let status = resp.status();
        let payload: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("respuesta no-JSON del server: {e}"))?;
        if !status.is_success() {
            let err = payload
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("error desconocido");
            return Err(err.to_string());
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

    /// Attach the current session to a runner workspace by id.
    pub(super) async fn workspace_attach(
        base_url: &str,
        workspace_id: &str,
    ) -> std::result::Result<String, String> {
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
            .map_err(|e| format!("no se pudo conectar a {url}: {e}"))?;
        let status = resp.status();
        let payload: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("respuesta no-JSON del server: {e}"))?;
        if !status.is_success() {
            let err = payload
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("error desconocido");
            return Err(err.to_string());
        }
        Ok(payload
            .get("output")
            .and_then(|o| o.as_str())
            .unwrap_or("attached")
            .to_string())
    }

    pub(super) fn resolved_server_url() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.server_url)
            .map(|url| url.trim().trim_end_matches('/').to_string())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "http://localhost:8080".into())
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

    pub(super) fn active_provider_config() -> std::result::Result<ProviderConfig, String> {
        let llm = Self::llm_from_env()?;
        Ok(ProviderConfig {
            provider: Self::resolved_provider_kind(),
            base_url: llm.endpoint,
            api_key: llm.api_key,
            model_name: Some(llm.model),
            reasoning_effort: llm.reasoning_effort,
            ..ProviderConfig::default()
        })
    }

    pub(super) fn server_http_base_url(server_url: &str) -> String {
        let trimmed = server_url.trim().trim_end_matches('/');
        if trimmed.ends_with("/ws/chat") {
            return trimmed
                .trim_end_matches("/ws/chat")
                .replacen("ws://", "http://", 1)
                .replacen("wss://", "https://", 1);
        }
        trimmed
            .replacen("ws://", "http://", 1)
            .replacen("wss://", "https://", 1)
    }

    pub(super) fn fetch_server_backend_state(
        server_url: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let res = Self::server_http_client()
                    .get(format!("{}/api/backend", base))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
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
                    return Err(format!("HTTP {}", res.status()));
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
                    return Err(format!("HTTP {}", res.status()));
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
                    return Err(format!("HTTP {}", res.status()));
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

    pub(super) fn update_server_backend_reasoning_effort(
        server_url: &str,
        provider_id: &str,
        reasoning_effort: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let reasoning_effort = reasoning_effort
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("")
            .to_string();
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let payload = serde_json::json!({
                    "providerId": provider_id,
                    "reasoningEffort": reasoning_effort,
                });
                let res = Self::server_http_client()
                    .post(format!("{}/api/backend/update", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    return Err(format!("HTTP {}", res.status()));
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
    }

    pub(super) fn clear_server_backend_cache(&mut self) {
        self.server_backend_state = None;
    }

    pub(super) fn refresh_server_backend_state(
        &mut self,
    ) -> std::result::Result<ServerBackendStateView, String> {
        if Self::resolved_connection_mode() != "server" {
            self.clear_server_backend_cache();
            return Err("modo directo activo".into());
        }

        if let Some(ref tx) = self.backend_refresh_tx {
            if !self.refreshing_backend {
                self.refreshing_backend = true;
                let tx = tx.clone();
                let server_url = Self::resolved_server_url();
                let preferred_provider_id = Self::preferred_server_provider_id();
                let preferred_model = Self::preferred_server_model();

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
                        Err(e) => Err(format!("Task panicked: {}", e)),
                    };

                    let _ = tx.send(send_res);
                });
            }
        }

        if let Some(ref state) = self.server_backend_state {
            Ok(state.clone())
        } else {
            Err("Cargando estado del servidor...".into())
        }
    }

    /// POST /api/backend/set-model-context, then refresh cached backend state.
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
            return Err(format!("server returned {}", res.status()));
        }
        self.clear_server_backend_cache();
        let _ = self.refresh_server_backend_state();
        Ok(())
    }
}
