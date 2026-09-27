use super::*;

impl App {
    /// The single lowering from "what the TUI resolved about the user's
    /// provider" to a `blazer_common::llm::ProviderConfig`, for DIRECT mode.
    ///
    /// The client's counterpart to the server's
    /// `ProviderSettings::to_provider_config_for` (`blazer-server/src/config.rs`):
    /// one constructor, many callers. Until 2026-09-05 the same struct literal
    /// was copy-pasted into three places — the main turn (`mod.rs`), manual
    /// `/compact` (`app_compaction.rs`) and `active_provider_config`
    /// (`app_server_backend.rs`, title/summary + `/provider models`) — and the
    /// copies had already drifted: `4deace61` added the `preserve_reasoning`
    /// toggle to two of the three and never opened `mod.rs`, so the main turn,
    /// the one path that replays reasoning on every single turn, ignored the
    /// user's setting. That is why this exists.
    ///
    /// `provider` and `max_tokens` are PARAMETERS rather than resolved in here,
    /// so this stays a pure function of its inputs and can be pinned by tests
    /// without a `blazer-client.toml` on disk; `resolved_direct_provider_config`
    /// is the thin wrapper that reads both from the host config. Same split as
    /// `resolve_task_binding` / `App::task_binding` in `task_models.rs`.
    ///
    /// Deliberately does NOT set `tool_mode`: the main turn resolves the
    /// (provider, model) tool mode separately and hands it to the
    /// `AgentBuilder`, not to the provider config. Setting it here would arm
    /// native tool calling on the compaction and title paths, which have always
    /// run the text protocol.
    ///
    /// Nothing here knows about `x-opencode-session`, and nothing should: that
    /// header is added in `blazer-common` at request-build time precisely so no
    /// construction site has to carry it (`43c213b1`).
    pub(super) fn direct_provider_config(
        provider: ProviderKind,
        llm: &ResolvedLlmConfig,
        max_tokens: Option<u32>,
    ) -> ProviderConfig {
        ProviderConfig {
            provider,
            base_url: llm.endpoint.clone(),
            api_key: llm.api_key.clone(),
            model_name: Some(llm.model.clone()),
            reasoning_effort: llm.reasoning_effort.clone(),
            // Absent = on, which is also every config file written before the
            // toggle existed. The one hard exception (Anthropic + native tools,
            // where off is not an option because the API refuses the turn)
            // lives in the Anthropic client, not here — so honouring `false`
            // at a construction site cannot break that turn.
            preserve_reasoning: llm.preserve_reasoning.unwrap_or(true),
            max_tokens,
            ..ProviderConfig::default()
        }
    }

    /// `direct_provider_config` with the two host-dependent inputs resolved
    /// from the local config: the API shape (`[connection].api_format`) and the
    /// per-model output cap (user override > models.dev `limit.output` >
    /// provider `maxTokens`; `None` = nothing declared anywhere, so the request
    /// omits `max_tokens` — sin tope, no artificial floor).
    ///
    /// Direct mode only. Server mode leaves both resolutions to the server and
    /// builds its config through `server_relay_provider_config`
    /// (main turn, `/compact`) or `task_models::relay_provider_config`
    /// (per-task models) instead.
    pub(super) fn resolved_direct_provider_config(llm: &ResolvedLlmConfig) -> ProviderConfig {
        let mut config = Self::direct_provider_config(
            Self::resolved_provider_kind(),
            llm,
            Self::resolved_max_output_tokens(&llm.model),
        );
        Self::apply_chatgpt_subscription(&mut config);
        config
    }

    /// `resolved_direct_provider_config`, but the provider KIND comes from
    /// `self.connection_snapshot` instead of a fresh disk read — the
    /// omen-alpha fix. The output-token cap (`resolved_max_output_tokens`)
    /// deliberately still reads live: it tunes a request to whatever model IS
    /// selected, it does not decide which provider/model that is.
    pub(super) fn resolved_direct_provider_config_snapshot(
        &self,
        llm: &ResolvedLlmConfig,
    ) -> ProviderConfig {
        let mut config = Self::direct_provider_config(
            self.resolved_provider_kind_snapshot(),
            llm,
            Self::resolved_max_output_tokens(&llm.model),
        );
        self.apply_chatgpt_subscription_snapshot(&mut config);
        config
    }

    /// Point the config at the ChatGPT subscription when that is the active
    /// provider.
    ///
    /// A subscription is not a provider you can describe in `client.toml`: the
    /// endpoint is fixed and first-party, the credential is an OAuth token that
    /// expires hourly, and it needs an account header alongside the bearer. So
    /// the three fields are overwritten here from the credential store rather
    /// than read from the file — a stale `base_url` or `api_key` left over from
    /// the previous provider must not survive into a subscription request.
    ///
    /// Silent when no account is linked: the request then goes out on whatever
    /// the config held and fails at the provider with its own message, which is
    /// the same thing that happens for any unconfigured provider. Announcing it
    /// here would mean this pure-ish constructor growing a channel to the UI.
    fn apply_chatgpt_subscription(config: &mut ProviderConfig) {
        Self::apply_chatgpt_subscription_for(
            Self::current_client_direct_provider_id().as_deref(),
            config,
        );
    }

    /// Same as `apply_chatgpt_subscription`, but told which provider is
    /// active (the caller's `connection_snapshot`) rather than re-reading the
    /// file — the omen-alpha fix. `provider_id` split out as a plain
    /// parameter is what lets both the live and the snapshotted resolver
    /// share this OAuth-refresh body instead of forking the credential logic.
    fn apply_chatgpt_subscription_snapshot(&self, config: &mut ProviderConfig) {
        Self::apply_chatgpt_subscription_for(
            self.current_client_direct_provider_id_snapshot().as_deref(),
            config,
        );
    }

    fn apply_chatgpt_subscription_for(provider_id: Option<&str>, config: &mut ProviderConfig) {
        use blazer_common::chatgpt_oauth as oauth;

        if provider_id != Some("chatgpt") {
            return;
        }

        // Reading the store needs no runtime; renewing the token does. This
        // constructor is called from sync paths too (`active_provider_config`
        // serves `/provider models` and the title pass), and both
        // `block_in_place` and `Handle::current` PANIC outside a runtime — on a
        // current-thread runtime the first one panics as well. A panic here
        // takes the whole TUI down over a credential that was merely stale.
        //
        // So: refresh when there is a multi-threaded runtime to do it on, and
        // otherwise send what is stored. A token a few minutes past its expiry
        // earns a 401 the user can act on; that is strictly better than losing
        // the session, and the next turn through the async path renews it.
        let stored = blazer_common::auth::AuthStore::load()
            .ok()
            .and_then(|store| {
                store
                    .get_oauth_token("tui", "chatgpt")
                    .and_then(oauth::StoredTokens::from_credential)
            });
        let Some(stored) = stored else {
            return;
        };

        let now = chrono::Utc::now().timestamp();
        // MultiThread specifically: `block_in_place` panics on a current-thread
        // runtime as surely as it does with no runtime at all.
        let can_block = matches!(
            tokio::runtime::Handle::try_current().map(|handle| handle.runtime_flavor()),
            Ok(tokio::runtime::RuntimeFlavor::MultiThread)
        );
        let fresh = if stored.needs_refresh(now) && can_block {
            tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(async {
                    let http = reqwest::Client::new();
                    oauth::subscription_credential(&http, "tui", now).await
                })
            })
            .ok()
            .flatten()
        } else {
            None
        };

        config.provider = ProviderKind::OpenAiResponses;
        config.base_url = oauth::SUBSCRIPTION_ENDPOINT.to_string();
        match fresh {
            Some(credential) => {
                config.api_key = Some(credential.access_token);
                config.extra_headers = credential.extra_headers;
            }
            None => {
                config.extra_headers = stored.extra_headers();
                config.api_key = Some(stored.access_token);
            }
        }
    }

    pub(super) fn resolve_api_key(
        provider_id: Option<&str>,
        auth_namespace: Option<&str>,
        api_key: Option<String>,
        api_key_env: Option<String>,
    ) -> Option<String> {
        api_key
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                api_key_env
                    .map(|name| expand_env_placeholders(&name))
                    .filter(|name| !name.trim().is_empty())
                    .and_then(|name| std::env::var(&name).ok())
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| {
                provider_id.and_then(|provider_id| {
                    let namespaces = auth_lookup_namespaces(auth_namespace.or(Some("tui")));
                    resolve_provider_api_key(&namespaces, provider_id)
                })
            })
    }

    /// Parse a TOML config file and extract endpoint/model/api_key.
    pub(super) fn llm_config_from_toml(path: &std::path::Path) -> Option<ResolvedLlmConfig> {
        load_dotenv_for_path(path.parent());
        let content = std::fs::read_to_string(path).ok()?;
        let config: BlazerServerToml = toml::from_str(&content).ok()?;

        if let Some(cfg) = Self::llm_config_from_multi_provider(&config) {
            return Some(cfg);
        }

        let llm = config.llm?;
        let _provider = llm
            .provider
            .unwrap_or_else(|| "openai_compat".to_string())
            .to_lowercase();
        // All provider strings are openai-compat — only guard against empty provider field
        let endpoint = expand_env_placeholders(&llm.base_url?).trim().to_string();
        let model = expand_env_placeholders(&llm.model_name.or(llm.model)?)
            .trim()
            .to_string();
        if endpoint.is_empty() || model.is_empty() {
            return None;
        }
        let reasoning_effort = crate::tui::models::lookup_model_value(&llm.model_reasoning_efforts, &model)
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        Some(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: Self::resolve_api_key(None, Some("tui"), llm.api_key, llm.api_key_env),
            reasoning_effort,
            preserve_reasoning: llm.preserve_reasoning,
        })
    }

    pub(super) fn llm_config_from_multi_provider(
        config: &BlazerServerToml,
    ) -> Option<ResolvedLlmConfig> {
        let providers = config.providers.as_ref()?;
        if providers.is_empty() {
            return None;
        }

        let requested_active = config
            .backend
            .as_ref()
            .and_then(|backend| backend.active_provider.as_deref())
            .map(expand_env_placeholders);

        let active_id = requested_active
            .filter(|id| providers.contains_key(id))
            .or_else(|| providers.get("default").map(|_| "default".to_string()))
            .or_else(|| providers.keys().next().cloned())?;

        let provider = providers.get(&active_id)?;
        let endpoint = provider
            .base_url
            .as_deref()
            .map(expand_env_placeholders)?
            .trim()
            .to_string();

        let model = provider
            .model_name
            .as_deref()
            .map(expand_env_placeholders)
            .or_else(|| provider.model.as_deref().map(expand_env_placeholders))
            .or_else(|| {
                provider
                    .models
                    .as_ref()
                    .and_then(|models| models.first())
                    .map(|value| expand_env_placeholders(value))
            })?
            .trim()
            .to_string();

        if endpoint.is_empty() || model.is_empty() {
            return None;
        }

        let reasoning_effort =
            crate::tui::models::lookup_model_value(&provider.model_reasoning_efforts, &model)
                .map(|value| expand_env_placeholders(&value))
                .filter(|value| !value.trim().is_empty());

        Some(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: Self::resolve_api_key(
                Some(&active_id),
                config
                    .backend
                    .as_ref()
                    .and_then(|backend| backend.auth_namespace.as_deref())
                    .or(Some("server")),
                provider.api_key.clone(),
                provider.api_key_env.clone(),
            ),
            reasoning_effort,
            preserve_reasoning: provider.preserve_reasoning,
        })
    }

    /// The direct-mode resolution logic, taking the `[connection]` struct
    /// directly rather than a file path — split out of
    /// `llm_config_from_client_toml` so `llm_from_connection_snapshot` can
    /// run the exact same resolution against `self.connection_snapshot`
    /// instead of a fresh read of `client.toml`. `catalog_base_dir` is only
    /// used to locate project-level catalog files (models.dev overrides,
    /// presets) — that data is shared infrastructure, not per-process
    /// connection identity, so it is fine for both callers to resolve it the
    /// same (live) way.
    pub(super) fn llm_config_from_connection(
        connection: &BlazerClientTomlConnection,
        catalog_base_dir: Option<&std::path::Path>,
    ) -> Option<ResolvedLlmConfig> {
        let mode = connection
            .mode
            .as_deref()
            .map(str::trim)
            .unwrap_or("direct")
            .to_lowercase();

        if mode != "direct" {
            return None;
        }

        let provider_id = connection
            .provider
            .clone()
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty());
        let catalog_entry = provider_id
            .as_deref()
            .and_then(|provider| resolve_direct_provider(catalog_base_dir, provider));
        let endpoint = expand_env_placeholders(
            &connection
                .base_url
                .clone()
                .or_else(|| catalog_entry.as_ref().map(|entry| entry.base_url.clone()))?,
        )
        .trim()
        .to_string();
        let model = expand_env_placeholders(
            &connection
                .model
                .clone()
                .or_else(|| connection.model_name.clone())
                .or_else(|| {
                    catalog_entry
                        .as_ref()
                        .and_then(|entry| entry.default_model.clone())
                })?,
        )
        .trim()
        .to_string();

        if endpoint.is_empty() || model.is_empty() {
            return None;
        }

        let reasoning_effort = connection
            .reasoning_effort
            .clone()
            .or_else(|| {
                catalog_entry
                    .as_ref()
                    .and_then(|entry| entry.model_reasoning_efforts.get(&model).cloned())
            })
            .map(|value| expand_env_placeholders(&value))
            .filter(|value| !value.trim().is_empty());

        Some(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: Self::resolve_api_key(
                provider_id.as_deref(),
                connection.auth_namespace.as_deref().or(Some("tui")),
                connection.api_key.clone(),
                connection.api_key_env.clone().or_else(|| {
                    catalog_entry
                        .as_ref()
                        .and_then(|entry| entry.api_key_env.clone())
                }),
            ),
            reasoning_effort,
            preserve_reasoning: connection.preserve_reasoning,
        })
    }

    pub(super) fn llm_config_from_client_toml(path: &std::path::Path) -> Option<ResolvedLlmConfig> {
        load_dotenv_for_path(path.parent());
        let content = std::fs::read_to_string(path).ok()?;
        let config: BlazerClientToml = toml::from_str(&content).ok()?;
        let connection = config.connection?;
        Self::llm_config_from_connection(&connection, path.parent())
    }

    /// `llm_config_from_client_toml`, but against `self.connection_snapshot`
    /// instead of a fresh read of `client.toml` — the omen-alpha fix. This is
    /// what `handle_submit_kind`/`trigger_manual_compact` call for direct
    /// mode; nothing on the send path reads the file itself any more.
    pub(super) fn llm_from_connection_snapshot(&self) -> Option<ResolvedLlmConfig> {
        let catalog_base_dir = Self::client_config_path_for_write()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.to_path_buf()));
        Self::llm_config_from_connection(&self.connection_snapshot, catalog_base_dir.as_deref())
    }

    /// Try `~/.blazer/tui.toml` (user's TUI-specific config).
    pub(super) fn llm_from_tui_toml() -> Option<ResolvedLlmConfig> {
        let path = dirs::home_dir()?.join(".blazer").join("tui.toml");
        Self::llm_config_from_toml(&path)
    }

    /// Try `blazer-client.toml` found by walking CWD → ancestors → `~/.blazer/client.toml`.
    pub(super) fn llm_from_client_toml() -> Option<ResolvedLlmConfig> {
        let path = find_client_config_path()?;
        Self::llm_config_from_client_toml(&path)
    }

    /// Try `blazer-server.toml` found by walking CWD → ancestors → `~/.blazer/config.toml`.
    pub(super) fn llm_from_blazer_server_toml() -> Option<ResolvedLlmConfig> {
        let path = find_server_config_path()?;
        Self::llm_config_from_toml(&path)
    }

    /// The env-var overlay shared by `llm_from_env` and `llm_from_env_snapshot`
    /// — everything after "how was `file_cfg` obtained" is identical between
    /// the live-disk resolver and the snapshot resolver, so only the two
    /// thin wrappers below differ.
    fn llm_from_env_with_file_cfg(
        file_cfg: Option<ResolvedLlmConfig>,
    ) -> std::result::Result<ResolvedLlmConfig, String> {
        let endpoint = std::env::var("CODEX_LLM_ENDPOINT")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let model = std::env::var("CODEX_LLM_MODEL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let api_key = std::env::var("CODEX_LLM_API_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        if endpoint.is_some() || model.is_some() || api_key.is_some() {
            let mut resolved = file_cfg.clone().unwrap_or(ResolvedLlmConfig {
                endpoint: String::new(),
                model: String::new(),
                api_key: None,
                reasoning_effort: None,
                preserve_reasoning: None,
            });

            if let Some(ep) = endpoint {
                resolved.endpoint = ep;
            }
            if let Some(m) = model {
                resolved.model = m;
            }
            if let Some(key) = api_key {
                resolved.api_key = Some(key);
            }

            if !resolved.endpoint.trim().is_empty() && !resolved.model.trim().is_empty() {
                return Ok(resolved);
            }
        }

        if let Some(cfg) = file_cfg {
            return Ok(cfg);
        }

        Err(i18n::t_simple(&i18n::resolve_lang(), "llm-config-hint-detail").to_string())
    }

    /// LLM resolution priority:
    ///   1. Env vars CODEX_LLM_ENDPOINT / CODEX_LLM_MODEL / CODEX_LLM_API_KEY (partial overrides allowed)
    ///   2. blazer-client.toml / ~/.blazer/client.toml
    ///   3. ~/.blazer/tui.toml
    ///   4. blazer-server.toml (CWD → ancestors → ~/.blazer/config.toml)
    ///
    /// Reads the file live — for UI/status/title-generation callers, not the
    /// turn-sending path. See `llm_from_env_snapshot`.
    pub(super) fn llm_from_env() -> std::result::Result<ResolvedLlmConfig, String> {
        let file_cfg = Self::llm_from_client_toml()
            .or_else(Self::llm_from_tui_toml)
            .or_else(Self::llm_from_blazer_server_toml);
        Self::llm_from_env_with_file_cfg(file_cfg)
    }

    /// `llm_from_env`, but step 2 resolves against `self.connection_snapshot`
    /// instead of re-reading `client.toml` — the omen-alpha fix. Steps 3/4
    /// (`tui.toml`, `blazer-server.toml`) stay live: they are not the
    /// `[connection]` file this bug is about, and direct-mode users who rely
    /// on them are rare enough that freezing them too is not worth the extra
    /// surface for this fix.
    pub(super) fn llm_from_env_snapshot(&self) -> std::result::Result<ResolvedLlmConfig, String> {
        let file_cfg = self
            .llm_from_connection_snapshot()
            .or_else(Self::llm_from_tui_toml)
            .or_else(Self::llm_from_blazer_server_toml);
        Self::llm_from_env_with_file_cfg(file_cfg)
    }

    /// Server-mode relay target. Already `&self`, and now fully
    /// snapshot-backed (`resolved_server_url_snapshot`,
    /// `preferred_server_model_snapshot`, `server_api_token_snapshot` — all
    /// in `app_server_backend.rs`, next to their live-disk counterparts): the
    /// omen-alpha fix. `self.server_backend_state.active_model` is untouched
    /// — that is server-authoritative state THIS process fetched over its own
    /// connection, not a local file another process could have rewritten.
    pub(super) fn llm_for_server_relay(&self) -> std::result::Result<ResolvedLlmConfig, String> {
        let endpoint = server_relay_base_url(&self.resolved_server_url_snapshot())
            .map_err(|err| err.to_string())?;
        let model = self
            .server_backend_state
            .as_ref()
            .and_then(|state| state.active_model.clone())
            .or_else(|| self.preferred_server_model_snapshot())
            .ok_or_else(|| i18n::t_simple(&self.lang, "no-active-server-model").to_string())?;

        Ok(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: self.server_api_token_snapshot(),
            reasoning_effort: None,
            preserve_reasoning: None,
        })
    }

    pub(super) fn current_client_connection(
    ) -> std::result::Result<BlazerClientTomlConnection, String> {
        let (_, config) = Self::load_client_toml_for_write()?;
        Ok(config
            .connection
            .unwrap_or_else(|| BlazerClientTomlConnection {
                mode: Some("direct".into()),
                provider: Some("custom".into()),
                auth_namespace: Some("tui".into()),
                server_url: Some("http://localhost:8080".into()),
                ..BlazerClientTomlConnection::default()
            }))
    }

    /// Every direct provider this host has configured, as configs a child
    /// agent can be built from — keyed by provider id.
    ///
    /// A direct host used to hand the agent nothing at all here, so the only
    /// provider a child could run on was the one already built for the parent.
    /// A profile naming any other configured provider failed with "provider
    /// not found", and a profile naming only a model had no catalog entry to
    /// apply it to. Credentials are resolved through this host's auth
    /// namespaces, per provider.
    pub(super) fn direct_provider_catalog(
    ) -> std::collections::HashMap<String, blazer_common::llm::ProviderConfig> {
        let namespace = Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.auth_namespace)
            .unwrap_or_else(|| "tui".to_string());
        Self::direct_provider_catalog_for_namespace(&namespace)
    }

    /// `direct_provider_catalog`, but the auth namespace comes from
    /// `self.connection_snapshot` instead of a fresh disk read — the
    /// omen-alpha fix. The catalog data itself (presets, models.dev, which
    /// providers this host has credentials for) is shared infrastructure,
    /// not per-process connection identity, so it stays a live lookup for
    /// both callers.
    pub(super) fn direct_provider_catalog_snapshot(
        &self,
    ) -> std::collections::HashMap<String, blazer_common::llm::ProviderConfig> {
        let namespace = self
            .connection_snapshot
            .auth_namespace
            .clone()
            .unwrap_or_else(|| "tui".to_string());
        Self::direct_provider_catalog_for_namespace(&namespace)
    }

    fn direct_provider_catalog_for_namespace(
        namespace: &str,
    ) -> std::collections::HashMap<String, blazer_common::llm::ProviderConfig> {
        let namespaces = blazer_common::auth_lookup_namespaces(Some(namespace));

        // The catalog (presets + models.dev + project files) describes what
        // COULD be configured; providers.json says what this user actually
        // set up. Only the second is offered to a child.
        let configured: std::collections::HashSet<String> =
            blazer_common::llm::writable_providers_path()
                .map(|path| {
                    blazer_common::providers_store::load_at(&path)
                        .into_iter()
                        .map(|entry| entry.id)
                        .collect()
                })
                .unwrap_or_default();
        if configured.is_empty() {
            return std::collections::HashMap::new();
        }

        let cwd = std::env::current_dir().ok();
        let entries: Vec<_> = blazer_common::llm::load_direct_provider_catalog(cwd.as_deref())
            .into_iter()
            .filter(|entry| configured.contains(&entry.id))
            .collect();

        blazer_common::llm::direct_provider_catalog_configs(&entries, |id| {
            blazer_common::resolve_provider_api_key(&namespaces, id)
        })
    }

    pub(super) fn current_client_model_and_context_map(
    ) -> (Option<String>, std::collections::BTreeMap<String, u32>) {
        match Self::load_client_toml_for_write() {
            Ok((_, config)) => {
                let conn = config.connection.unwrap_or_default();
                let model = conn
                    .model_name
                    .or(conn.model)
                    .map(|m| m.trim().to_string())
                    .filter(|m| !m.is_empty());
                (model, conn.model_context_sizes)
            }
            Err(_) => (None, std::collections::BTreeMap::new()),
        }
    }

    pub(super) fn current_client_direct_provider_id() -> Option<String> {
        let (_, config) = Self::load_client_toml_for_write().ok()?;
        let conn = config.connection?;
        conn.provider.filter(|p| p != "custom" && !p.is_empty())
    }

    /// `current_client_direct_provider_id`, but against
    /// `self.connection_snapshot` — the omen-alpha fix.
    pub(super) fn current_client_direct_provider_id_snapshot(&self) -> Option<String> {
        self.connection_snapshot
            .provider
            .clone()
            .filter(|p| p != "custom" && !p.is_empty())
    }

    pub(super) fn resolved_connection_mode() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.mode)
            .map(|mode| mode.trim().to_lowercase())
            .filter(|mode| !mode.is_empty())
            .unwrap_or_else(|| "direct".into())
    }

    /// `resolved_connection_mode`, but against `self.connection_snapshot` —
    /// the omen-alpha fix. `handle_submit_kind`/`trigger_manual_compact` use
    /// this to decide server-vs-direct for the turn they are about to send;
    /// every other caller (status line, pickers, `/provider models`) still
    /// wants the live file and keeps calling `resolved_connection_mode`.
    pub(super) fn resolved_connection_mode_snapshot(&self) -> String {
        self.connection_snapshot
            .mode
            .as_deref()
            .map(|mode| mode.trim().to_lowercase())
            .filter(|mode| !mode.is_empty())
            .unwrap_or_else(|| "direct".into())
    }

    /// The wire format models.dev declares for this exact model, if any.
    ///
    /// One provider can serve several at once: OpenCode Zen answers
    /// `muse-spark-*-contributor-free` only on `/responses` and its Nemotron
    /// models only on `/chat/completions`. A single `[connection].api_format`
    /// cannot express that — set it for one and the other breaks — so the
    /// catalogue decides per model and the config setting becomes the fallback
    /// for models the catalogue says nothing about.
    fn catalog_api_format_for_active_model() -> Option<String> {
        let provider_id = Self::current_client_direct_provider_id()?;
        let connection = Self::current_client_connection().ok()?;
        let model = connection
            .model_name
            .or(connection.model)
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())?;
        let cwd = std::env::current_dir().ok();
        blazer_common::llm::load_direct_provider_catalog(cwd.as_deref())
            .into_iter()
            .find(|entry| {
                entry.id
                    == blazer_common::models_dev::normalize_provider_id(&provider_id)
            })?
            .model_api_formats
            .get(&model)
            .cloned()
    }

    pub(super) fn resolved_api_format() -> String {
        // The catalogue first: it knows what this model actually speaks, and a
        // stale hand-set `api_format` should not override a fact.
        if let Some(format) = Self::catalog_api_format_for_active_model() {
            return format;
        }
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.api_format)
            .map(|f| f.trim().to_lowercase())
            // `responses` is OpenAI's third wire format, not a flavour of the
            // second: turns go in `input` and the stream is typed. The core has
            // spoken it since ProviderKind::OpenAiResponses existed; only this
            // resolver never offered it, so a direct-mode config pointing at a
            // /responses endpoint silently got Chat Completions and failed.
            .filter(|f| matches!(f.as_str(), "openai" | "anthropic" | "responses"))
            .unwrap_or_else(|| "openai".into())
    }

    /// The catalogue lookup behind `resolved_api_format`, against
    /// `self.connection_snapshot`.
    fn catalog_api_format_for_active_model_snapshot(&self) -> Option<String> {
        let provider_id = self.current_client_direct_provider_id_snapshot()?;
        let model = self
            .connection_snapshot
            .model_name
            .clone()
            .or_else(|| self.connection_snapshot.model.clone())
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())?;
        let cwd = std::env::current_dir().ok();
        blazer_common::llm::load_direct_provider_catalog(cwd.as_deref())
            .into_iter()
            .find(|entry| entry.id == blazer_common::models_dev::normalize_provider_id(&provider_id))?
            .model_api_formats
            .get(&model)
            .cloned()
    }

    /// `resolved_api_format`, but against `self.connection_snapshot` instead
    /// of a fresh disk read — the omen-alpha fix. Used by
    /// `resolved_direct_provider_config_snapshot`, which the turn-sending
    /// path (`handle_submit_kind`, `trigger_manual_compact`) goes through.
    pub(super) fn resolved_api_format_snapshot(&self) -> String {
        if let Some(format) = self.catalog_api_format_for_active_model_snapshot() {
            return format;
        }
        self.connection_snapshot
            .api_format
            .as_deref()
            .map(|f| f.trim().to_lowercase())
            .filter(|f| matches!(f.as_str(), "openai" | "anthropic" | "responses"))
            .unwrap_or_else(|| "openai".into())
    }

    pub(super) fn resolved_provider_kind() -> ProviderKind {
        provider_kind_for_api_format(&Self::resolved_api_format())
    }

    /// `resolved_provider_kind`, snapshot-backed — see
    /// `resolved_api_format_snapshot`.
    pub(super) fn resolved_provider_kind_snapshot(&self) -> ProviderKind {
        provider_kind_for_api_format(&self.resolved_api_format_snapshot())
    }

    /// Read `[agent.generation]` from a TOML config file path.
    pub(super) fn generation_config_from_toml(
        path: &std::path::Path,
    ) -> blazer_core::UserAgentGenerationConfig {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|content| {
                toml::from_str::<crate::tui::models::BlazerServerToml>(&content).ok()
            })
            .map(|parsed| {
                let mut gen = parsed.agent.generation;
                gen.profiles = parsed.agents;
                gen
            })
            .unwrap_or_default()
    }
}

/// The wire format a config's `api_format` names.
///
/// Pure so it can be tested without a `client.toml` on disk: the resolver that
/// feeds it reads the file, and a test that needed one would depend on the
/// developer's own machine.
pub(super) fn provider_kind_for_api_format(format: &str) -> ProviderKind {
    match format {
        "anthropic" => ProviderKind::AnthropicCompat,
        "responses" => ProviderKind::OpenAiResponses,
        _ => ProviderKind::OpenAiCompat,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn llm() -> ResolvedLlmConfig {
        ResolvedLlmConfig {
            endpoint: "http://localhost:8081".into(),
            model: "qwen3.6-35b".into(),
            api_key: Some("sk-test".into()),
            reasoning_effort: Some("high".into()),
            preserve_reasoning: None,
        }
    }

    /// Pins the literal the main turn (`mod.rs`) and manual `/compact`
    /// (`app_compaction.rs`) used to build by hand, field for field. If this
    /// test and those two sites ever disagree again, the copies are back.
    #[test]
    fn the_direct_turn_config_is_what_the_hand_built_literal_produced() {
        let config = App::direct_provider_config(ProviderKind::OpenAiCompat, &llm(), Some(4096));

        assert!(matches!(config.provider, ProviderKind::OpenAiCompat));
        assert_eq!(config.base_url, "http://localhost:8081");
        assert_eq!(config.api_key.as_deref(), Some("sk-test"));
        assert_eq!(config.model_name.as_deref(), Some("qwen3.6-35b"));
        assert_eq!(config.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(config.max_tokens, Some(4096));

        // Everything the literals left to `..ProviderConfig::default()`.
        let default = ProviderConfig::default();
        assert_eq!(config.temperature, default.temperature);
        assert_eq!(config.top_p, default.top_p);
        assert_eq!(config.stop_sequences, default.stop_sequences);
        assert_eq!(config.vision_supported, default.vision_supported);
        assert_eq!(config.extra_headers, default.extra_headers);
        assert_eq!(config.extra_body, default.extra_body);
    }

    /// The api_format toggle is the only thing that picks the request shape;
    /// an Anthropic endpoint receiving the OpenAI shape cannot parse it.
    /// The TUI's direct mode used to filter `api_format` down to
    /// openai|anthropic, so a config aimed at a /responses endpoint silently
    /// got Chat Completions and the request failed. The core has spoken the
    /// third format all along.
    #[test]
    fn the_api_format_names_the_wire_format_including_responses() {
        assert!(matches!(
            provider_kind_for_api_format("responses"),
            ProviderKind::OpenAiResponses
        ));
        assert!(matches!(
            provider_kind_for_api_format("anthropic"),
            ProviderKind::AnthropicCompat
        ));
        assert!(matches!(
            provider_kind_for_api_format("openai"),
            ProviderKind::OpenAiCompat
        ));
        // Anything unrecognised stays on the format most endpoints speak.
        assert!(matches!(
            provider_kind_for_api_format("wat"),
            ProviderKind::OpenAiCompat
        ));
    }

    #[test]
    fn the_resolved_api_format_decides_the_provider_kind() {
        let config = App::direct_provider_config(ProviderKind::AnthropicCompat, &llm(), None);
        assert!(matches!(config.provider, ProviderKind::AnthropicCompat));
    }

    /// This is the asymmetry the constructor resolved. Before it, `/compact`
    /// and the title helper honoured `preserve_reasoning` and the main turn
    /// hardcoded it on — the one path where the toggle costs real money.
    #[test]
    fn every_direct_site_honours_the_preserve_reasoning_toggle() {
        let mut off = llm();
        off.preserve_reasoning = Some(false);
        assert!(
            !App::direct_provider_config(ProviderKind::OpenAiCompat, &off, None).preserve_reasoning
        );

        let mut on = llm();
        on.preserve_reasoning = Some(true);
        assert!(
            App::direct_provider_config(ProviderKind::OpenAiCompat, &on, None).preserve_reasoning
        );

        // Absent = on: every config file written before the toggle existed.
        assert!(
            App::direct_provider_config(ProviderKind::OpenAiCompat, &llm(), None)
                .preserve_reasoning
        );
    }

    /// No declared cap anywhere must stay "no cap" — the request then omits
    /// `max_tokens` entirely. There is deliberately no built-in floor, so a
    /// constructor that invented one would silently truncate every answer.
    #[test]
    fn an_undeclared_output_cap_stays_undeclared() {
        let config = App::direct_provider_config(ProviderKind::OpenAiCompat, &llm(), None);
        assert_eq!(config.max_tokens, None);
    }

    /// The main turn resolves the tool mode itself and hands it to the
    /// `AgentBuilder`. If the constructor started filling this in, compaction
    /// and title generation — which have always run the text protocol — would
    /// start emitting native tool calls.
    #[test]
    fn the_constructor_does_not_decide_the_tool_mode() {
        let config = App::direct_provider_config(ProviderKind::OpenAiCompat, &llm(), Some(1024));
        assert!(config.tool_mode.is_none());
    }
}
