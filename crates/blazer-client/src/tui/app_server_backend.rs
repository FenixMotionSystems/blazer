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
    /// The credential `/login` minted for `blazer-server`, under the auth
    /// store's own slot. Shared with the headless host: sending anything else
    /// (a provider key) to the relay is a 401.
    pub(super) fn server_api_token() -> Option<String> {
        let namespace = Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.auth_namespace);
        crate::server_agent::token(namespace.as_deref())
    }

    /// `server_api_token`, but the auth namespace comes from
    /// `self.connection_snapshot` instead of a fresh disk read — the
    /// omen-alpha fix. Used by `llm_for_server_relay`, on the turn-sending
    /// path.
    /// `server_api_token`, against an explicit `[connection]` snapshot — the
    /// form `backend_complete`/`backend_title` use, since they run detached
    /// from `self` inside a `tokio::spawn`.
    pub(super) fn server_api_token_for(connection: &BlazerClientTomlConnection) -> Option<String> {
        crate::server_agent::token(connection.auth_namespace.as_deref())
    }

    /// `server_api_token_for`, against `self.connection_snapshot`.
    pub(super) fn server_api_token_snapshot(&self) -> Option<String> {
        Self::server_api_token_for(&self.connection_snapshot)
    }

    pub(super) fn server_http_client() -> reqwest::Client {
        crate::server_agent::http_client(Self::server_api_token().as_deref())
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

    /// The projects that exist on the server, by name and slug — what
    /// `/server link` offers and what a typed slug has to be one of.
    ///
    /// The list used to come from `session-sync/`, which only holds the slugs
    /// somebody pushed sessions to: a project created in the web was not
    /// there. `GET /api/projects` is the server's own list.
    pub(super) async fn server_projects(
        base_url: &str,
    ) -> std::result::Result<Vec<crate::folder_link::ServerProject>, String> {
        let lang = i18n::resolve_lang();
        if Self::server_api_token().is_none() {
            return Err(i18n::t_simple(&lang, "server-no-api-token").to_string());
        }
        let url = format!("{}/api/projects", base_url.trim_end_matches('/'));
        let resp = Self::server_http_client()
            .get(&url)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        let body = resp.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(i18n::t(
                &lang,
                "server-http-status",
                &[("status", &status.as_u16().to_string())],
            )
            .to_string());
        }
        crate::folder_link::projects_from_api(&body)
    }

    /// Tell the server which folder this is, when it is linked to a project.
    ///
    /// The link itself lives on the folder (`link.toml`); the server keeps only
    /// this list so the Proyecto tab can say «portatil · ~/proyectos/x». A
    /// folder that is not linked announces nothing — there is no project to
    /// announce it to.
    pub(super) async fn announce_folder_link(&mut self) -> std::result::Result<(), String> {
        let workspace_dir = Self::current_workspace_dir();
        let legacy = self
            .connection_snapshot
            .sync_slug
            .as_deref()
            .map(str::to_string);
        let Some(slug) = crate::folder_link::project_for(
            &blazer_core::blazer_workspaces_dir(),
            &workspace_dir,
            legacy.as_deref(),
        ) else {
            return Ok(());
        };
        if Self::server_api_token().is_none() {
            return Err(i18n::t_simple(&i18n::resolve_lang(), "server-no-api-token").to_string());
        }
        let machine = blazer_common::client_identity::machine_name();
        let machine = if machine.trim().is_empty() {
            "unknown".to_string()
        } else {
            machine
        };
        let url = crate::folder_link::announce_url(&Self::resolved_server_url(), &slug);
        let body = crate::folder_link::announce_body(&workspace_dir, &machine);
        let resp = Self::server_http_client()
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            let status = resp.status().as_u16().to_string();
            return Err(i18n::t(
                &i18n::resolve_lang(),
                "server-http-status",
                &[("status", &status)],
            )
            .to_string());
        }
        Ok(())
    }

    /// The titles of the project's memory on the server, for the prompt block.
    ///
    /// Titles only: the block is an index, and the note itself is read with
    /// `memory_read shared:<name>` when the model needs it. A folder that is
    /// not linked, or a server that does not answer, leaves the list empty and
    /// the prompt says nothing about a memory that is not there.
    pub(super) async fn refresh_shared_memory_index(&mut self) {
        self.shared_memory_entries.clear();
        let workspace_dir = Self::current_workspace_dir();
        let legacy = self
            .connection_snapshot
            .sync_slug
            .as_deref()
            .map(str::to_string);
        let Some(slug) = crate::folder_link::project_for(
            &blazer_core::blazer_workspaces_dir(),
            &workspace_dir,
            legacy.as_deref(),
        ) else {
            return;
        };
        let Some(token) = Self::server_api_token() else {
            return;
        };
        let url = format!(
            "{}/api/memory/project:{}",
            Self::resolved_server_url().trim_end_matches('/'),
            slug
        );
        let Ok(resp) = Self::server_http_client()
            .get(&url)
            .bearer_auth(&token)
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
        else {
            return;
        };
        let Ok(body) = resp.json::<serde_json::Value>().await else {
            return;
        };
        self.shared_memory_entries = body
            .as_array()
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| {
                        let name = entry.get("name")?.as_str()?.trim();
                        if name.is_empty() {
                            return None;
                        }
                        Some(blazer_common::agentsmd::RemoteMemoryEntry {
                            scope: blazer_core::tools::memory::SHARED_SCOPE.to_string(),
                            name: name.to_string(),
                            title: entry
                                .get("title")
                                .and_then(|t| t.as_str())
                                .map(str::to_string),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
    }

    /// The instructions of the project this folder is linked to, for the prompt.
    ///
    /// The same text the web's chats of that project carry (DA5): the person
    /// wrote it once in the Proyecto tab, and this folder is one of the project's
    /// chats. Fetched with the memory index — at start and when the folder is
    /// linked — so the head of the prompt does not move mid-conversation. A
    /// folder that is not linked, a project with no text, or a server that does
    /// not answer leaves it empty and the prompt says nothing about it.
    pub(super) async fn refresh_project_instructions(&mut self) {
        self.shared_project_instructions = None;
        let workspace_dir = Self::current_workspace_dir();
        let legacy = self
            .connection_snapshot
            .sync_slug
            .as_deref()
            .map(str::to_string);
        let Some(slug) = crate::folder_link::project_for(
            &blazer_core::blazer_workspaces_dir(),
            &workspace_dir,
            legacy.as_deref(),
        ) else {
            return;
        };
        let Ok(projects) = Self::server_projects(&Self::resolved_server_url()).await else {
            return;
        };
        self.shared_project_instructions = crate::folder_link::instructions_for(&projects, &slug);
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

    /// `server_model` from client.toml, snapshot-backed — the omen-alpha fix. Used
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
    ///
    /// The recipe itself is `server_agent::child_catalog`, shared with the
    /// headless host so the two cannot disagree about what a child gets.
    ///
    /// **No round trips on this thread.** Asking the server for the tool mode
    /// of every provider here is what turned one Enter into a frozen screen:
    /// 333 providers meant 333 blocking requests (each one building its own
    /// HTTP client, so 333 reloads of the system CA store) before a single
    /// token had been generated — 4 s on 2026-12-02. The pairs the cache does
    /// not know are asked for once, in the background, and a child that needs
    /// one before it lands falls back to the text protocol, exactly as a server
    /// that does not answer leaves it today.
    pub(super) fn server_provider_catalog_snapshot(
        &mut self,
    ) -> std::collections::HashMap<String, ProviderConfig> {
        let Some(state) = self.server_backend_state.clone() else {
            return std::collections::HashMap::new();
        };
        let server_url = self.resolved_server_url_snapshot();
        let token = self.server_api_token_snapshot();
        let mut missing: Vec<(String, String)> = Vec::new();
        let catalog = {
            let mut lookup = |provider_id: &str, model: &str| {
                match self.cached_server_tool_mode(Some(provider_id), model) {
                    Some(mode) => Some(mode),
                    None => {
                        missing.push((provider_id.to_string(), model.to_string()));
                        None
                    }
                }
            };
            crate::server_agent::child_catalog(&state, &server_url, token.as_deref(), &mut lookup)
        };
        self.warm_server_tool_modes(&server_url, missing);
        catalog
    }

    /// Lote 75 — the server's own providers and their models, as the agent's
    /// list: what a worker can be put on when the keys are the server's.
    ///
    /// From the state already in hand (the provider picker fetched it), so this
    /// costs no round trip per turn. The label a person would recognise is not
    /// here — the server's view carries ids, and the models.dev names live in
    /// the 5 MB catalogue this must not load per turn — so a search finds them
    /// by provider and id, which is what the coordinator is asked to say.
    pub(super) fn server_spawn_model_choices(
        &self,
    ) -> Vec<blazer_common::model_search::ModelChoice> {
        use blazer_common::model_search::{ModelChoice, ModelOrigin};

        let Some(state) = self.server_backend_state.clone() else {
            return Vec::new();
        };
        let mut choices = Vec::new();
        for provider in &state.providers {
            // A provider the server switched off is not a model a worker can be
            // named on (lote 163): the relay refuses that turn, so offering it
            // here would only teach the coordinator a pair that always fails.
            if !provider.is_enabled() {
                continue;
            }
            for model in &provider.models {
                choices.push(
                    ModelChoice::new(
                        provider.id.clone(),
                        model.clone(),
                        ModelOrigin::Server,
                    )
                    .with_context(
                        provider
                            .model_context_sizes
                            .get(model)
                            .copied()
                            .or(provider.context_size),
                    )
                    .with_subscription(blazer_common::usage::is_subscription_provider(
                        &provider.id,
                    )),
                );
            }
        }
        choices
    }

    /// Ask for the tool modes a turn could not resolve from the cache, once,
    /// on the runtime. One task for all of them, and nothing about the answer
    /// touches the screen until `poll_server_tool_modes` drains it.
    pub(super) fn warm_server_tool_modes(
        &mut self,
        server_url: &str,
        pairs: Vec<(String, String)>,
    ) {
        // Once per window, not once per turn: a turn every minute does not mean
        // a question per provider per minute.
        if self
            .server_tool_modes_warmed_at
            .is_some_and(|at| at.elapsed() < Self::SERVER_TOOL_MODE_MAX_AGE)
        {
            return;
        }
        let pairs: Vec<(String, String)> = pairs
            .into_iter()
            .filter(|pair| self.server_tool_mode_inflight.insert(pair.clone()))
            .collect();
        if pairs.is_empty() {
            return;
        }
        self.server_tool_modes_warmed_at = Some(std::time::Instant::now());
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            // No runtime (a unit test drives the catalogue directly): there is
            // nothing to ask on, and leaving the pairs marked in flight would
            // keep them from ever being asked again.
            for pair in pairs {
                self.server_tool_mode_inflight.remove(&pair);
            }
            return;
        };
        let client = Self::server_http_client();
        let base = server_url.to_string();
        let inbox = std::sync::Arc::clone(&self.server_tool_mode_inbox);
        handle.spawn(async move {
            for (provider_id, model) in pairs {
                let answer = crate::server_agent::fetch_model_tool_mode_async(
                    &client,
                    &base,
                    &provider_id,
                    &model,
                )
                .await
                .ok();
                if let Ok(mut queue) = inbox.lock() {
                    queue.push(((provider_id, model), answer));
                }
            }
        });
    }

    /// Ask the server how its pieces are, off the thread that draws the screen
    /// (design 07-12, §5 step 2).
    ///
    /// The same discipline as `warm_server_tool_modes`, and for the same
    /// reason: this is a network read, and a settings row — or `/status` —
    /// must never wait on one. A read is worth asking for every
    /// [`REFRESH_EVERY`](super::server_pieces::REFRESH_EVERY), which is the
    /// clock the server's own probe runs on. Direct mode has no pieces: it
    /// clears what an earlier server left and asks nobody.
    pub(super) fn warm_server_pieces(&mut self) {
        if self.resolved_connection_mode_snapshot() != "server" {
            self.server_pieces.clear();
            self.server_pieces_fetched_at = None;
            return;
        }
        if self.server_pieces_inflight {
            return;
        }
        if self.server_pieces_fetched_at.is_some_and(|at| {
            at.elapsed() < super::server_pieces::REFRESH_EVERY
        }) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            // No runtime (a unit test drives `/status` directly): nothing to
            // ask on, and the rows already in hand are what there is.
            return;
        };
        self.server_pieces_inflight = true;
        let server_url = self.resolved_server_url_snapshot();
        let inbox = std::sync::Arc::clone(&self.server_pieces_inbox);
        handle.spawn(async move {
            let answer = super::server_pieces::fetch(
                &Self::server_http_client(),
                &server_url,
                super::server_pieces::FETCH_TIMEOUT,
            )
            .await;
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some(answer);
            }
        });
    }

    /// Take whatever the background read answered since the last frame.
    /// Returns whether anything landed, so the caller redraws only then.
    pub(super) fn poll_server_pieces(&mut self) -> bool {
        let landed = match self.server_pieces_inbox.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        let Some(answer) = landed else {
            return false;
        };
        self.server_pieces_inflight = false;
        // Either way the clock starts again: a server that does not answer must
        // not be asked once per frame. A failed read keeps the rows already in
        // hand — silence is not "the server has no pieces".
        self.server_pieces_fetched_at = Some(std::time::Instant::now());
        match answer {
            Ok(pieces) => {
                self.server_pieces = pieces;
                true
            }
            Err(_) => false,
        }
    }

    /// Take whatever the background warm-up answered since the last frame.
    /// Returns whether anything landed, so the caller redraws only then.
    pub(super) fn poll_server_tool_modes(&mut self) -> bool {
        let landed = match self.server_tool_mode_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for (pair, answer) in landed {
            self.server_tool_mode_inflight.remove(&pair);
            if let Some(mode) = answer {
                self.server_model_tool_modes
                    .borrow_mut()
                    .insert(pair, (std::time::Instant::now(), mode));
            }
        }
        true
    }

    pub(super) fn server_http_base_url(server_url: &str) -> String {
        crate::server_agent::http_base(server_url)
    }

    /// How long `/server on` waits for an address to answer before calling it
    /// dead. The background refresh (`fetch_server_backend_state`) sets no
    /// timeout of its own and can hang on a black-holed address; this probe is
    /// what the person waits on with the keyboard blocked, so it is short. A
    /// LAN round trip is single-digit milliseconds; three seconds leaves room
    /// for a slow name lookup and still feels like an answer.
    pub(super) const SERVER_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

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

    /// `fetch_server_backend_state` without blocking the calling thread — what
    /// a selector uses after it finishes a write, so the picker never waits on
    /// the round trip.
    pub(super) async fn fetch_server_backend_state_async(
        server_url: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        use crate::server_agent::FetchError;
        let lang = i18n::resolve_lang();
        let had_token = Self::server_api_token().is_some();
        crate::server_agent::fetch_state_async(&Self::server_http_client(), server_url, None)
            .await
            .map_err(|error| match error {
                FetchError::Unauthorized => server_http_status_error(&lang, 401, had_token),
                FetchError::Status(status) => server_http_status_error(&lang, status, had_token),
                FetchError::Api(message) => message,
                FetchError::Transport(message) => message,
            })
    }

    pub(super) fn fetch_server_backend_state_within(
        server_url: &str,
        timeout: Option<std::time::Duration>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        use crate::server_agent::FetchError;
        let lang = i18n::resolve_lang();
        let had_token = Self::server_api_token().is_some();
        crate::server_agent::fetch_state(&Self::server_http_client(), server_url, timeout).map_err(
            |error| match error {
                FetchError::Unauthorized => server_http_status_error(&lang, 401, had_token),
                FetchError::Status(status) => server_http_status_error(&lang, status, had_token),
                FetchError::Api(message) => message,
                FetchError::Transport(message) => message,
            },
        )
    }

    /// Point the server at `(provider, model)`. Async on purpose: this ran
    /// inside `block_on` on the UI thread, and the picker that calls it froze
    /// for as long as the server took to answer (30-11).
    pub(super) async fn select_server_backend(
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
    }

    /// Ask the server to re-read one provider's model list. Async: `/models`
    /// and `/provider models` called the blocking version while the picker was
    /// being opened on the UI thread.
    pub(super) async fn refresh_server_backend_models(
        server_url: &str,
        provider_id: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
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
    }

    pub(super) fn update_server_backend_routes(
        server_url: &str,
        oracle_provider_id: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        Self::post_server_routes(
            server_url,
            Some(oracle_provider_id.unwrap_or("")),
            None,
            None,
        )
    }

    /// Set the `auto`-mode reviewer's route on the server (`/models`' decision
    /// row, server mode). An empty provider clears it — the same shape as the
    /// oracle route — and the server then has no reviewer.
    pub(super) fn update_server_decision_route(
        provider_id: &str,
        model: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        Self::post_server_routes(&Self::resolved_server_url(), None, Some(provider_id), model)
    }

    /// The one `POST /api/backend/routes` behind both route setters. Each
    /// argument that is `Some` goes on the wire; a cleared route is the empty
    /// string, which is what the server reads as "no route".
    fn post_server_routes(
        server_url: &str,
        oracle_provider_id: Option<&str>,
        decision_provider_id: Option<&str>,
        decision_model: Option<&str>,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(server_url);
        let oracle = oracle_provider_id.map(str::to_string);
        let decision = decision_provider_id.map(str::to_string);
        let decision_model = decision_model.map(str::to_string);
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let mut payload = serde_json::Map::new();
                if let Some(id) = oracle {
                    payload.insert(
                        "oracleProviderId".to_string(),
                        serde_json::Value::String(id),
                    );
                }
                if let Some(id) = decision {
                    payload.insert(
                        "decisionProviderId".to_string(),
                        serde_json::Value::String(id.clone()),
                    );
                    // A cleared route clears the model with it: a model with no
                    // provider is a route nobody can resolve.
                    payload.insert(
                        "decisionModel".to_string(),
                        serde_json::Value::String(
                            decision_model
                                .filter(|model| !model.trim().is_empty())
                                .unwrap_or_default(),
                        ),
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

    /// Point the server's DEFAULT pair at `(provider, model)` — the pair a
    /// request that names neither gets, and what a new session inherits.
    /// `POST /api/backend/default`; `/api/backend/select` is its deprecated
    /// alias, which the `/provider` add-key flow still posts to.
    ///
    /// Snapshot-backed on purpose: a sibling process that rewrote
    /// `client.toml` must not send this installation's choice to another
    /// address.
    pub(super) fn set_server_default_pair(
        &self,
        provider_id: &str,
        model: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let lang = i18n::resolve_lang();
        let base = Self::server_http_base_url(&self.resolved_server_url_snapshot());
        let token = self.server_api_token_snapshot();
        let client = crate::server_agent::http_client(token.as_deref());
        let payload = serde_json::json!({
            "providerId": provider_id,
            "modelName": model,
        });
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                let res = client
                    .post(format!("{}/api/backend/default", base))
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !res.status().is_success() {
                    let status_code = res.status().as_u16();
                    return Err(server_http_status_error(
                        &lang,
                        status_code,
                        token.is_some(),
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

    /// How long an answer about a `(provider, model)`'s tool protocol is kept.
    ///
    /// Longer than the backend state on purpose. The state changes when somebody
    /// edits the server's providers; a model's tool protocol changes when
    /// somebody runs `set-model-tool-mode`, which is rare. Keeping these for
    /// five seconds meant asking the server about every provider the catalogue
    /// carries — hundreds of questions — over and over, which is a load the
    /// server pays for nothing. The session's own pair still wins from the
    /// published `activeToolMode`, refreshed on the shorter clock.
    pub(super) const SERVER_TOOL_MODE_MAX_AGE: std::time::Duration =
        std::time::Duration::from_secs(600);

    /// Refresh the cached server state if it is older than
    /// [`SERVER_STATE_MAX_AGE`], so a tool-mode change reaches the agent this
    /// turn instead of the next session.
    ///
    /// The read itself is not done here: `/api/backend` builds the server's
    /// whole provider view (hundreds of models' worth of metadata) and this
    /// runs on the thread that draws the screen, while the person waits for
    /// their message to go out. The request goes to the runtime and the loop
    /// takes the answer when it lands; this turn uses the state already
    /// cached, which is what the previous one used too.
    ///
    /// A failed read keeps the cache it already has and says nothing: the turn
    /// is about to fail on its own if the server is unreachable, and a stale
    /// tool mode is never worse than refusing to send. The timestamp is marked
    /// now so a dead server does not cost one attempt per turn.
    pub(super) fn refresh_server_backend_for_turn(&mut self) {
        if self.server_state_is_fresh() {
            return;
        }
        self.server_backend_fetched_at = Some(std::time::Instant::now());
        let _ = self.refresh_server_backend_state();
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
        crate::server_agent::fetch_model_tool_mode(
            &Self::server_http_client(),
            server_url,
            provider_id,
            model,
        )
    }

    /// Tool-calling mode for this session's `(provider, model)` in server
    /// mode. If the pair IS the server's active one, its published
    /// `activeToolMode` is authoritative and costs no round trip; otherwise
    /// the metadata for that exact pair is asked for and cached briefly.
    ///
    /// The rule is `server_agent::session_tool_mode`, shared with the headless
    /// host; what is TUI-only is the cache and the refresh above it.
    pub(super) fn server_session_tool_mode(
        &mut self,
        provider_id: Option<&str>,
        model: &str,
    ) -> blazer_common::llm::ToolMode {
        use blazer_common::llm::ToolMode;
        self.refresh_server_backend_for_turn();

        let state = self.server_backend_state.clone();
        let server_url = self.resolved_server_url_snapshot();
        let mut lookup = |provider_id: &str, model: &str| -> Option<ToolMode> {
            if let Some(mode) = self.cached_server_tool_mode(Some(provider_id), model) {
                return Some(mode);
            }
            let key = (provider_id.to_string(), model.trim().to_string());
            match Self::fetch_server_model_tool_mode(&server_url, provider_id, model) {
                Ok(mode) => {
                    self.server_model_tool_modes
                        .borrow_mut()
                        .insert(key, (std::time::Instant::now(), mode));
                    Some(mode)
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
                }
            }
        };
        crate::server_agent::session_tool_mode(state.as_ref(), provider_id, model, &mut lookup)
    }

    /// The last tool mode fetched for this pair, if it is still within the
    /// cache window. Display-only accessor; the turn path is what fetches.
    pub(super) fn cached_server_tool_mode(
        &self,
        provider_id: Option<&str>,
        model: &str,
    ) -> Option<blazer_common::llm::ToolMode> {
        let provider_id = provider_id
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        self.server_model_tool_modes
            .borrow()
            .get(&(provider_id.to_string(), model.trim().to_string()))
            .filter(|(at, _)| at.elapsed() < Self::SERVER_TOOL_MODE_MAX_AGE)
            .map(|(_, mode)| *mode)
    }

    /// Ask the server which conversations are WAITING for a llama-server slot,
    /// and keep that in the cached state the footer reads.
    ///
    /// Only the queue is refreshed here, not the whole provider view: this runs
    /// while a turn is in flight, and rebuilding everything every three seconds
    /// would be a lot of work to learn one list.
    ///
    /// The question goes to the runtime. It used to run inside `block_in_place`
    /// with a ten-second deadline, on the thread that draws the screen, once
    /// every three seconds for the length of every turn — with a fresh HTTP
    /// client every time, so the system CA store was read again every three
    /// seconds. `poll_server_slot_queue` applies whatever came back.
    pub(super) fn refresh_server_slot_queue(&mut self) {
        if self.resolved_connection_mode_snapshot() != "server" || self.server_slot_queue_inflight {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let base = Self::server_http_base_url(&self.resolved_server_url_snapshot());
        let client = Self::server_http_client();
        let inbox = std::sync::Arc::clone(&self.server_slot_queue_inbox);
        self.server_slot_queue_inflight = true;
        handle.spawn(async move {
            let fetched = async move {
                let res = client
                    .get(format!("{}/api/backend", base))
                    .timeout(std::time::Duration::from_secs(10))
                    .send()
                    .await
                    .ok()?;
                if !res.status().is_success() {
                    return None;
                }
                res.json::<ServerBackendStateView>().await.ok()
            }
            .await;
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some(fetched);
            }
        });
    }

    /// Take the queue the background read left, if it left one. Returns whether
    /// the waiting conversations changed, so the caller redraws only then.
    pub(super) fn poll_server_slot_queue(&mut self) -> bool {
        let fetched = match self.server_slot_queue_inbox.lock() {
            Ok(mut slot) => match slot.take() {
                Some(fetched) => fetched,
                None => return false,
            },
            Err(_) => return false,
        };
        self.server_slot_queue_inflight = false;
        let Some(fetched) = fetched else {
            return false;
        };
        let Some(state) = self.server_backend_state.as_mut() else {
            return false;
        };
        let before: Vec<String> = state
            .local_slots
            .iter()
            .flat_map(|slots| slots.waiting_sessions.clone())
            .collect();
        let after: Vec<String> = fetched
            .local_slots
            .iter()
            .flat_map(|slots| slots.waiting_sessions.clone())
            .collect();
        state.local_slots = fetched.local_slots;
        before != after
    }

    pub(super) fn refresh_server_backend_state(
        &mut self,
    ) -> std::result::Result<ServerBackendStateView, String> {
        // Snapshot-backed, like every other display/operational site: a
        // sibling TUI writing `mode = "direct"` to the shared file must not
        // make THIS process (still on server mode) drop its cache.
        if self.resolved_connection_mode_snapshot() != "server" {
            self.clear_server_backend_cache();
            return Err(i18n::t_simple(&self.lang, "server-direct-mode-active").to_string());
        }

        if let Some(ref tx) = self.backend_refresh_tx {
            if !self.refreshing_backend {
                self.refreshing_backend = true;
                let tx = tx.clone();
                let server_url = self.resolved_server_url_snapshot();
                let lang = self.lang.clone();

                // Read only. This used to POST /api/backend/select whenever the
                // server's active provider differed from this machine's
                // `server_provider` in client.toml: every refresh of every TUI
                // moved the whole server's default (web and other clients
                // included) back to that TUI's preference. A session's model
                // belongs to the session pair; the server default is changed
                // only by an explicit choice (live, 2026-11-27: a Windows TUI
                // kept putting OpenCode back while the box was meant to run local).
                tokio::spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        Self::fetch_server_backend_state(&server_url)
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
                        &[
                            ("provider", &provider.to_string()),
                            ("tier", &tier.to_string()),
                        ],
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
                    let tier = entry.get("tier").and_then(|v| v.as_str()).unwrap_or("—");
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
                out.push_str(&crate::tui::i18n::t_simple(&self.lang, "search-change").to_string());
                out
            }
        }
    }
}

#[cfg(test)]
mod decision_route_tests {
    use super::*;

    /// The backend view of a server that has a decision route carries it with
    /// its own keys, and the reviewer row of `/models` reads exactly those. A
    /// server without one leaves both absent — and that absence is what makes
    /// `auto` ask the person instead of reviewing (§5.6 of lot 104's report).
    #[test]
    fn the_servers_decision_route_arrives_with_its_own_keys() {
        let without: ServerBackendStateView = serde_json::from_str(
            r#"{"activeProviderId": "alpha", "activeProviderLabel": "Alpha", "providers": []}"#,
        )
        .unwrap();
        assert!(without.configured_decision_provider_id.is_none());
        assert!(without.configured_decision_model.is_none());

        let with: ServerBackendStateView = serde_json::from_str(
            r#"{
                "activeProviderId": "alpha",
                "activeProviderLabel": "Alpha",
                "configuredDecisionProviderId": "d1-decision",
                "configuredDecisionModel": "d1-2B",
                "routes": { "decision": { "route": "decision", "providerId": "d1-decision", "providerLabel": "D1", "model": "d1-2B" } },
                "providers": []
            }"#,
        )
        .unwrap();
        assert_eq!(
            with.configured_decision_provider_id.as_deref(),
            Some("d1-decision")
        );
        assert_eq!(with.configured_decision_model.as_deref(), Some("d1-2B"));
        let route = with.routes.and_then(|routes| routes.decision).unwrap();
        assert_eq!(route.provider_id, "d1-decision");
        assert_eq!(route.model.as_deref(), Some("d1-2B"));
    }

    /// A server that predates P4 keeps deserializing: every field of the
    /// decision row is optional, so an older payload is not an error.
    #[test]
    fn an_older_server_payload_still_parses() {
        let state: ServerBackendStateView = serde_json::from_str(
            r#"{"activeProviderId": "a", "activeProviderLabel": "A", "providers": []}"#,
        )
        .unwrap();
        assert!(state.routes.is_none());
        assert!(state.configured_decision_provider_id.is_none());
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
    //
    // Since 2026-12-03 it asks without waiting: a stale cache used to mean a
    // blocking `/api/backend` on the thread the person is typing on, and one
    // Enter in the log of that day spent 333 blocking reads on it. The read
    // goes to the runtime, the loop takes the answer, and the next turn runs
    // with it — which is what this test now walks.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_mode_agent_picks_up_a_tool_mode_change_on_the_next_turn() {
        let url = pretend_server(vec![TEXT_STATE, NATIVE_STATE]);
        let mut app = server_mode_app(&url);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.backend_refresh_tx = Some(tx);

        // Turn 1: the cache is empty, so this asks the server and goes on with
        // the text protocol it already assumed.
        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Text
        );
        let first = rx
            .recv()
            .await
            .expect("the first read answers")
            .expect("a state");
        app.refreshing_backend = false;
        app.update_server_backend_cache(first);

        // Between turns the person switched the model to native tools on the
        // server. Age the cache past its window, as a real pause would.
        app.server_backend_fetched_at = Some(
            std::time::Instant::now()
                - App::SERVER_STATE_MAX_AGE
                - std::time::Duration::from_secs(1),
        );

        // Turn 2 — what `handle_submit` hands the `AgentBuilder` — uses what it
        // already has and leaves the read on its way. It does not wait.
        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Text
        );
        assert!(
            app.refreshing_backend,
            "the read must be on the runtime, not on the drawing thread"
        );

        // The loop takes the answer, exactly as `run_loop` does.
        let state = rx
            .recv()
            .await
            .expect("the refresh answers")
            .expect("a state");
        app.refreshing_backend = false;
        app.update_server_backend_cache(state);

        // Turn 3 runs with the mode the server reports now.
        assert_eq!(
            app.tool_mode_for_turn("server", "mimo-v2.6-pro"),
            ToolMode::Native,
            "the next turn after the answer must run with the mode the server reports"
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

    /// Lote 163: what a worker may be named on, from the server's side. A
    /// provider the server switched off is not one of the pairs — the relay
    /// refuses that turn, and a listing that offered it would teach the
    /// coordinator a combination that always fails.
    #[test]
    fn the_servers_switched_off_provider_is_not_a_pair_a_worker_can_be_named_on() {
        let mut app = server_mode_app("http://127.0.0.1:1");
        app.update_server_backend_cache(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "live",
                "activeProviderLabel": "Live",
                "activeModel": "m1",
                "providers": [
                    {"id": "live", "label": "Live", "provider": "openai_compat",
                     "baseUrl": "http://live", "activeModel": "m1", "models": ["m1", "m2"],
                     "configured": true},
                    {"id": "lapsed", "label": "Lapsed", "provider": "openai_compat",
                     "baseUrl": "http://lapsed", "activeModel": "m9", "models": ["m9"],
                     "configured": true, "enabled": false}
                ]
            }))
            .expect("the payload the server writes"),
        );

        let choices = app.server_spawn_model_choices();
        assert!(
            choices
                .iter()
                .any(|choice| choice.provider == "live" && choice.model == "m1"),
            "the provider that is on stays: {choices:?}"
        );
        assert!(
            !choices.iter().any(|choice| choice.provider == "lapsed"),
            "the switched-off one is not offered: {choices:?}"
        );

        let catalog = app.server_provider_catalog_snapshot();
        assert!(
            !catalog.contains_key("lapsed"),
            "and it is not in the listing a child agent is given: {:?}",
            catalog.keys().collect::<Vec<_>>()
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
        app.update_server_backend_cache(
            serde_json::from_str::<ServerBackendStateView>(NATIVE_STATE).unwrap(),
        );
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
        // (the box asleep behind Tailscale, a black-holed address) must cost a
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

/// Step 8 of the 2026-11-14 design: asking the server what it is never changes
/// what it is.
///
/// On 2026-11-27 a Windows TUI kept putting OpenCode back on a box that was
/// meant to run local: every refresh of every client POSTed
/// `/api/backend/select` when the server's active provider differed from that
/// machine's `server_provider`, and the default belonged to whoever refreshed
/// last. The call is gone; this is the guard that keeps it gone.
#[cfg(test)]
mod server_probe_is_read_only_tests {
    use super::*;

    /// A `/api/backend` that answers `SERVER_STATE` and keeps the request line
    /// and body of everything it was asked with.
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
                let answer = SERVER_STATE;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    answer.len(),
                    answer
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (url, seen)
    }

    const SERVER_STATE: &str = r#"{
        "defaultProviderId": "local",
        "defaultModel": "inkling-2-mini",
        "activeProviderId": "local",
        "activeProviderLabel": "Local",
        "activeModel": "inkling-2-mini",
        "providers": [
            {"id": "local", "label": "Local", "provider": "openai",
             "baseUrl": "http://server:8181", "activeModel": "inkling-2-mini",
             "models": ["inkling-2-mini"]}
        ]
    }"#;

    #[test]
    fn probing_the_server_reads_it_and_moves_nothing() {
        let (url, seen) = recording_server();
        let state = App::probe_server_connection(&url).expect("the probe reads the state");
        assert_eq!(
            state.default_provider_id.as_deref(),
            Some("local"),
            "the probe hands back the pair the server reports"
        );

        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "one round trip: {requests:?}");
        let (line, body) = &requests[0];
        assert!(
            line.starts_with("GET /api/backend"),
            "a probe is a read: {line}"
        );
        assert!(body.is_empty(), "and a GET carries no pair: {body:?}");
    }

    /// The refresh the loop runs while a session is open is the same read: it
    /// must not be a second way to move the default.
    #[tokio::test(flavor = "multi_thread")]
    async fn refreshing_the_server_state_never_writes_the_default() {
        let (url, seen) = recording_server();
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some(url.clone());
        // A state already in hand, as a running TUI has: the refresh returns it
        // and leaves the read on the runtime.
        app.server_backend_state =
            Some(serde_json::from_str(SERVER_STATE).expect("the server view parses"));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.backend_refresh_tx = Some(tx);

        app.refresh_server_backend_state().expect("the read starts");
        let fetched = rx.recv().await.expect("the read answers");
        assert!(fetched.is_ok(), "{:?}", fetched.err());

        let requests = seen.lock().unwrap().clone();
        assert!(
            requests
                .iter()
                .all(|(line, _)| line.starts_with("GET /api/backend")),
            "a refresh only reads: {requests:?}"
        );
    }
}

#[cfg(test)]
mod server_pieces_tests {
    use super::*;
    use crate::tui::server_pieces::ServerPiece;

    fn piece(id: &str, state: &str) -> ServerPiece {
        ServerPiece {
            id: id.into(),
            state: state.into(),
            ..Default::default()
        }
    }

    /// The rule this read has to obey: a server that does not answer is not a
    /// server without pieces. The rows already in hand stay, and the clock
    /// starts again so the next ask waits its turn instead of firing on every
    /// frame.
    #[test]
    fn a_failed_read_keeps_the_rows_in_hand_and_restarts_the_clock() {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        let known = piece("runner", "on");
        app.server_pieces = vec![known.clone()];

        *app.server_pieces_inbox.lock().unwrap() = Some(Err("HTTP 502".into()));
        assert!(
            !app.poll_server_pieces(),
            "nothing new landed, so there is nothing to redraw"
        );
        assert_eq!(app.server_pieces, vec![known], "silence is not a verdict");
        assert!(
            app.server_pieces_fetched_at.is_some(),
            "the read is worth trying again, but not this instant"
        );
        assert!(!app.server_pieces_inflight);

        // A good read replaces them, and the answer is the server's.
        let fresh = piece("snippet-runner", "broken");
        *app.server_pieces_inbox.lock().unwrap() = Some(Ok(vec![fresh.clone()]));
        assert!(app.poll_server_pieces(), "a good read is worth a redraw");
        assert_eq!(app.server_pieces, vec![fresh]);
    }

    /// Direct mode talks to a provider: it has no pieces, and it must not keep
    /// naming the ones an earlier server left behind.
    #[test]
    fn direct_mode_keeps_no_pieces_and_asks_nobody() {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.server_pieces = vec![piece("runner", "on")];
        app.warm_server_pieces();
        assert!(app.server_pieces.is_empty());
        assert!(app.server_pieces_fetched_at.is_none());
        assert!(!app.server_pieces_inflight, "nobody was asked");
    }
}
