use super::*;

impl App {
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

    pub(super) fn llm_config_from_client_toml(path: &std::path::Path) -> Option<ResolvedLlmConfig> {
        load_dotenv_for_path(path.parent());
        let content = std::fs::read_to_string(path).ok()?;
        let config: BlazerClientToml = toml::from_str(&content).ok()?;
        let connection = config.connection?;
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
            .map(|value| value.trim().to_lowercase())
            .filter(|value| !value.is_empty());
        let catalog_entry = provider_id
            .as_deref()
            .and_then(|provider| resolve_direct_provider(path.parent(), provider));
        let endpoint = expand_env_placeholders(
            &connection
                .base_url
                .or_else(|| catalog_entry.as_ref().map(|entry| entry.base_url.clone()))?,
        )
        .trim()
        .to_string();
        let model =
            expand_env_placeholders(&connection.model.or(connection.model_name).or_else(|| {
                catalog_entry
                    .as_ref()
                    .and_then(|entry| entry.default_model.clone())
            })?)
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
                connection.api_key,
                connection.api_key_env.or_else(|| {
                    catalog_entry
                        .as_ref()
                        .and_then(|entry| entry.api_key_env.clone())
                }),
            ),
            reasoning_effort,
            preserve_reasoning: connection.preserve_reasoning,
        })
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

    /// LLM resolution priority:
    ///   1. Env vars CODEX_LLM_ENDPOINT / CODEX_LLM_MODEL / CODEX_LLM_API_KEY (partial overrides allowed)
    ///   2. blazer-client.toml / ~/.blazer/client.toml
    ///   3. ~/.blazer/tui.toml
    ///   4. blazer-server.toml (CWD → ancestors → ~/.blazer/config.toml)
    pub(super) fn llm_from_env() -> std::result::Result<ResolvedLlmConfig, String> {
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

        let file_cfg = Self::llm_from_client_toml()
            .or_else(Self::llm_from_tui_toml)
            .or_else(Self::llm_from_blazer_server_toml);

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

    pub(super) fn llm_for_server_relay(&self) -> std::result::Result<ResolvedLlmConfig, String> {
        let endpoint =
            server_relay_base_url(&Self::resolved_server_url()).map_err(|err| err.to_string())?;
        let model = self
            .server_backend_state
            .as_ref()
            .and_then(|state| state.active_model.clone())
            .or_else(Self::preferred_server_model)
            .ok_or_else(|| i18n::t_simple(&self.lang, "no-active-server-model").to_string())?;

        Ok(ResolvedLlmConfig {
            endpoint,
            model,
            api_key: Self::server_api_token(),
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
        let namespaces = blazer_common::auth_lookup_namespaces(Some(namespace.as_str()));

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

    pub(super) fn resolved_connection_mode() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.mode)
            .map(|mode| mode.trim().to_lowercase())
            .filter(|mode| !mode.is_empty())
            .unwrap_or_else(|| "direct".into())
    }

    pub(super) fn resolved_api_format() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.api_format)
            .map(|f| f.trim().to_lowercase())
            .filter(|f| matches!(f.as_str(), "openai" | "anthropic"))
            .unwrap_or_else(|| "openai".into())
    }

    pub(super) fn resolved_provider_kind() -> ProviderKind {
        match Self::resolved_api_format().as_str() {
            "anthropic" => ProviderKind::AnthropicCompat,
            _ => ProviderKind::OpenAiCompat,
        }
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
