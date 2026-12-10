use super::*;

impl App {
    /// The effort this connection asks for, when the turn is for a `(provider,
    /// model)` it speaks for.
    ///
    /// `[connection].reasoning_effort` is ONE flat value, and it belongs to the
    /// pair it was chosen for. `/effort` records that pair beside it
    /// (`reasoning_effort_provider`/`reasoning_effort_model`); a file written
    /// before those existed names its pair through `provider`/`model` (direct)
    /// or `server_provider`/`server_model` (the pair this install last picked on
    /// the server). It used to follow every turn instead, so the `high` typed
    /// next to `deepseek-v4.1-flash` ran `gpt-6.2-sol` at `high` as well: the
    /// ChatGPT subscription has its own per-model default (Codex's), and `high`
    /// is several times its five-hour window for work that comes out the same
    /// (audit finding 5, 2026-12-03).
    ///
    /// `None` means "this effort is not about this model": the caller then
    /// falls back to what the model's own configuration says — the provider's
    /// `model_reasoning_efforts`, and for the subscription its model default
    /// (`blazer_common::reasoning::chatgpt_default_effort`).
    ///
    /// A connection that names no model at all is not a contradiction: it has
    /// nothing to attribute the effort to, and the effort is the only statement
    /// the person made, so it speaks for whatever the turn carries.
    pub(super) fn connection_effort_for_pair(
        connection: &BlazerClientTomlConnection,
        provider_id: Option<&str>,
        model: &str,
    ) -> Option<String> {
        let effort = connection
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())?
            .to_string();

        // A recorded pair is the whole answer: once `/effort` has said which
        // model the level is for, an older pair in the same file must not
        // resurrect it.
        if let Some(recorded) = connection
            .reasoning_effort_model
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return (Self::same_model(recorded, model)
                && Self::same_provider(connection.reasoning_effort_provider.as_deref(), provider_id))
            .then_some(effort);
        }

        let direct_model = connection
            .model
            .as_deref()
            .or(connection.model_name.as_deref());
        let pairs = [
            (direct_model, connection.provider.as_deref()),
            (
                connection.server_model.as_deref(),
                connection.server_provider.as_deref(),
            ),
        ];
        let mut names_a_model = false;
        for (named_model, named_provider) in pairs {
            let Some(named_model) = named_model.map(str::trim).filter(|m| !m.is_empty()) else {
                continue;
            };
            names_a_model = true;
            if Self::same_provider(named_provider, provider_id)
                && Self::same_model(named_model, model)
            {
                return Some(effort);
            }
        }

        (!names_a_model).then_some(effort)
    }

    /// Whether two spellings of a provider id name the same provider.
    ///
    /// A missing half on either side is not a mismatch: a direct connection may
    /// name no provider (a custom endpoint), and a relay request may travel with
    /// the model alone.
    fn same_provider(known: Option<&str>, provider_id: Option<&str>) -> bool {
        match (
            known.map(str::trim).filter(|value| !value.is_empty()),
            provider_id.map(str::trim).filter(|value| !value.is_empty()),
        ) {
            (Some(known), Some(turn)) => known.eq_ignore_ascii_case(turn),
            _ => true,
        }
    }

    /// Whether two spellings of a model id name the same model, with the same
    /// namespace-aware rule the per-model maps use (`provider/model` vs
    /// `model`).
    fn same_model(known: &str, model: &str) -> bool {
        let known = known.trim();
        let model = model.trim();
        if known.is_empty() || model.is_empty() {
            return false;
        }
        let suffix = |value: &str| {
            value
                .rsplit_once('/')
                .map(|(_, tail)| tail.to_string())
                .unwrap_or_else(|| value.to_string())
        };
        known.eq_ignore_ascii_case(model)
            || suffix(known).eq_ignore_ascii_case(model)
            || suffix(model).eq_ignore_ascii_case(known)
    }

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
    ///
    /// Pure over its `connection` argument — the omen-alpha fix — so
    /// `resolved_direct_provider_config_snapshot` (reads
    /// `self.connection_snapshot`) and `backend_complete`/`backend_title`
    /// (which run detached from `self` in a `tokio::spawn` and are handed a
    /// clone captured before the spawn) share one implementation. Every
    /// caller goes through this or the `_snapshot` wrapper now; nothing
    /// builds a provider config from a fresh disk read any more.
    pub(super) fn resolved_direct_provider_config_for(
        connection: &BlazerClientTomlConnection,
        llm: &ResolvedLlmConfig,
    ) -> ProviderConfig {
        let mut config = Self::direct_provider_config(
            Self::resolved_provider_kind_for(connection),
            llm,
            Self::resolved_max_output_tokens_for(connection, &llm.model),
        );
        Self::apply_chatgpt_subscription_for(
            Self::current_client_direct_provider_id_for(connection).as_deref(),
            &mut config,
        );
        config.stream_limits = Self::stream_limits_for(connection, &llm.endpoint);
        Self::apply_declared_media(connection, &llm.model, &mut config);
        Self::apply_model_sampling(connection, &llm.model, &mut config);
        config
    }

    /// What the model accepts as input. `direct_provider_config` builds from
    /// `ProviderConfig::default()`, whose vision is "yes": every model was sent
    /// images (a generated picture, a screenshot) until the provider refused.
    /// Where the catalogue declares it, believe it; where it does not, keep the
    /// default and let the first refusal switch images off.
    ///
    /// Audio and video have no such default — they were hard `false`, so a
    /// model the catalogue does not describe could never receive either. What
    /// the endpoint said about itself on its last refresh (`[connection]`
    /// `model_input_modalities`, written by `refresh_declared_models`) is the
    /// layer that fixes it: a `.mp4` read with `read_file` travels as
    /// `video_url` instead of becoming a note that drops the file (lote 190).
    fn apply_declared_media(
        connection: &BlazerClientTomlConnection,
        model: &str,
        config: &mut ProviderConfig,
    ) {
        let entry = Self::current_client_direct_provider_id_for(connection).and_then(|id| {
            let cwd = std::env::current_dir().ok();
            let wanted = blazer_common::models_dev::normalize_provider_id(&id);
            blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref())
                .iter()
                .find(|entry| entry.id == wanted)
                .cloned()
        });
        // The catalogue first, then what the provider declared, then the
        // provider-wide list — one order for every surface, in
        // `blazer_common::llm::declared_input_modalities`.
        let declared = connection.declared_model_facts();
        let inputs = blazer_common::llm::declared_input_modalities(
            entry.as_ref(),
            Some(&declared.model_input_modalities),
            Some(model),
        );
        let accepts = |modality: &str| {
            inputs.is_some_and(|inputs| {
                inputs
                    .iter()
                    .any(|input| input.eq_ignore_ascii_case(modality))
            })
        };
        config.audio_supported = accepts("audio");
        config.video_supported = accepts("video");
        match entry
            .as_ref()
            .and_then(|entry| blazer_common::llm::declared_vision(entry, Some(model)))
        {
            Some(vision) => config.vision_supported = vision,
            // Nothing in the catalogue: only a declaration can speak, and a
            // model nobody describes keeps the permissive default.
            None => {
                if inputs.is_some() {
                    config.vision_supported = accepts("image");
                }
            }
        }
    }

    /// The stream deadlines for the provider this connection points at: its
    /// catalogue entry's `source` and per-provider overrides when it has one,
    /// otherwise whatever the endpoint's address suggests (a custom local
    /// llama.cpp gets the generous local limits, a public host the cloud ones).
    fn stream_limits_for(
        connection: &BlazerClientTomlConnection,
        endpoint: &str,
    ) -> blazer_common::stream_guard::StreamLimits {
        let entry = Self::current_client_direct_provider_id_for(connection).and_then(|id| {
            let cwd = std::env::current_dir().ok();
            let wanted = blazer_common::models_dev::normalize_provider_id(&id);
            blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref())
                .iter()
                .find(|entry| entry.id == wanted)
                .cloned()
        });
        match entry {
            Some(entry) => blazer_common::llm::stream_limits_for_entry(&entry),
            None => blazer_common::stream_guard::StreamLimits::for_endpoint(None, endpoint),
        }
    }

    /// The model's own `modelSampling` block, from the provider entry this
    /// connection points at, with `modelTemperatures`/`modelTopP` read as the
    /// same layer.
    ///
    /// A turn built from the catalogue (`provider_config_for_entry`) gets the
    /// block on its own, but the person's own turn is built here — from the
    /// connection — so without this step the block would configure every
    /// surface except the one it exists for. The catalogue is read through its
    /// shared, fingerprint-keyed cache, so an edit to `providers.json` reaches
    /// the next turn without a restart.
    fn apply_model_sampling(
        connection: &BlazerClientTomlConnection,
        model: &str,
        config: &mut ProviderConfig,
    ) {
        let Some(id) = Self::current_client_direct_provider_id_for(connection) else {
            return;
        };
        let cwd = std::env::current_dir().ok();
        let wanted = blazer_common::models_dev::normalize_provider_id(&id);
        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref());
        let Some(entry) = catalog.iter().find(|entry| entry.id == wanted) else {
            return;
        };
        // A variant inherits the block of the model it points at, and lays its
        // own numbers on top of the knobs it names.
        let base = blazer_common::variants::base_model(&entry.model_variants, model);
        let block = entry
            .model_sampling
            .get(base)
            .cloned()
            .unwrap_or_default()
            .with_legacy_values(
                entry.model_temperatures.get(base).copied(),
                entry.model_top_p.get(base).copied(),
            );
        config.model_sampling = match blazer_common::variants::sampling_for(&entry.model_variants, model) {
            Some(higher) => block.overlaid_by(higher),
            None => block,
        };
    }

    /// `resolved_direct_provider_config_for`, against `self.connection_snapshot`.
    pub(super) fn resolved_direct_provider_config_snapshot(
        &self,
        llm: &ResolvedLlmConfig,
    ) -> ProviderConfig {
        Self::resolved_direct_provider_config_for(&self.session_connection_snapshot(), llm)
    }

    /// The provider config for a server-mode turn: the relay client for this
    /// conversation, resolved from the same `ResolvedLlmConfig` the direct
    /// constructor takes.
    ///
    /// The server-mode counterpart of `resolved_direct_provider_config_for`, and
    /// the only difference that matters is whose setting each field is: the
    /// endpoint, the token, the provider id and the session belong to the
    /// server and to this conversation (`server_agent::relay_client_for`), while
    /// the reasoning effort belongs to the person, saved on their `[connection]`
    /// by `/effort`.
    ///
    /// Passing that effort is not cosmetic. `f34a3538` (29-11) stopped pushing
    /// `/effort` into the server's per-model setting — shared with the web and
    /// every sub-agent — and made it ride each request instead. It reached
    /// `llm_for_server_relay`, which nobody builds a client from: the turn used
    /// `relay_client_for` directly, so the field stayed `None`, the relay was
    /// never told the level, the upstream was never asked for
    /// `reasoning: {summary: "auto"}`, and a subscription reasoning model
    /// (`gpt-6.2-sol`, 3-12) answered with no trace to render. Direct mode kept
    /// working because it reads the same field off its own provider config.
    pub(super) fn relay_turn_provider_config(
        llm: &ResolvedLlmConfig,
        provider_id: Option<&str>,
        session_id: &str,
        parent_session: Option<&str>,
    ) -> std::result::Result<ProviderConfig, String> {
        let mut config = crate::server_agent::relay_client_for(
            &llm.endpoint,
            llm.api_key.as_deref(),
            provider_id,
            &llm.model,
            Some(session_id),
            parent_session,
        )?;
        // The relay reads `reasoning_effort` off the body and hands it upstream;
        // `None` leaves the server's own model-wide value in charge, which is
        // what a person who never ran `/effort` expects.
        config.reasoning_effort = llm.reasoning_effort.clone();
        Ok(config)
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
    ///
    /// `provider_id` is a plain parameter (not resolved in here) so this one
    /// body serves every caller — `resolved_direct_provider_config_for` hands
    /// it whatever `current_client_direct_provider_id_for` resolved from that
    /// call's own `[connection]` — without forking the OAuth-refresh logic
    /// between a live-disk and a snapshot variant.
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
        // Which path this machine uses decides which credential may be spent:
        // the two cannot renew each other's tokens, so handing one to the other
        // is a request that works for an hour and then dies (lote 86).
        let method = Self::chatgpt_sign_in();
        let Some(stored) = Self::stored_chatgpt_credential(method) else {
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
                    oauth::subscription_credential(&http, "tui", method, now).await
                })
            })
            .ok()
            .flatten()
        } else {
            None
        };

        config.provider = ProviderKind::OpenAiResponses;
        // One endpoint per path, and the flag that tells the Responses client
        // this is the plan's restricted variant: `api.openai.com` also serves
        // the plain API, so the address alone no longer says it.
        config.base_url = match method {
            oauth::SignInMethod::Codex => oauth::SUBSCRIPTION_ENDPOINT,
            oauth::SignInMethod::Official => oauth::OFFICIAL_RESPONSES_ENDPOINT,
        }
        .to_string();
        config.chatgpt_plan = true;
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
        let reasoning_effort =
            crate::tui::models::lookup_model_value(&llm.model_reasoning_efforts, &model)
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

    /// `llm_config_from_client_toml`, but against an explicit `[connection]`
    /// snapshot instead of a fresh read of `client.toml` — the omen-alpha
    /// fix. Pure over `connection` so this one function serves `self`-based
    /// callers (`llm_from_env_snapshot`, via `&self.connection_snapshot`) and
    /// `backend_complete`/`backend_title`, which run detached from `self`
    /// inside a `tokio::spawn` and are handed a clone captured before the
    /// spawn. Nothing on the send path reads the file itself any more.
    pub(super) fn llm_from_connection_for(
        connection: &BlazerClientTomlConnection,
    ) -> Option<ResolvedLlmConfig> {
        let catalog_base_dir = Self::client_config_path_for_write()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.to_path_buf()));
        Self::llm_config_from_connection(connection, catalog_base_dir.as_deref())
    }

    /// Try `~/.blazer/tui.toml` (user's TUI-specific config).
    pub(super) fn llm_from_tui_toml() -> Option<ResolvedLlmConfig> {
        let path = blazer_core::blazer_dir().join("tui.toml");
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
        Self::llm_from_env_for(&self.session_connection_snapshot())
    }

    /// `llm_from_env_snapshot`, pure over an explicit `[connection]` snapshot
    /// — see `llm_from_connection_for`.
    pub(super) fn llm_from_env_for(
        connection: &BlazerClientTomlConnection,
    ) -> std::result::Result<ResolvedLlmConfig, String> {
        // A connection that names a provider somebody switched off is not
        // answered with another endpoint (lote 163). The two fallbacks below
        // exist for a file that names nothing — `tui.toml` and
        // `blazer-server.toml` are what an install with no `[connection]`
        // resolves against — and letting them answer for a provider that is
        // configured and merely off is the silent move to another model this
        // lot exists to prevent. The sentence says which provider and how to
        // bring it back.
        if let Some(provider) = connection
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let direct = Self::resolved_connection_mode_for(connection) != "server";
            if direct {
                let wanted = blazer_common::models_dev::normalize_provider_id(provider);
                let cwd = std::env::current_dir().ok();
                if blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref())
                    .iter()
                    .any(|entry| entry.id == wanted && !entry.is_enabled())
                {
                    return Err(blazer_common::llm::disabled_provider_message(provider));
                }
            }
        }
        let file_cfg = Self::llm_from_connection_for(connection)
            .or_else(Self::llm_from_tui_toml)
            .or_else(Self::llm_from_blazer_server_toml);
        Self::llm_from_env_with_file_cfg(file_cfg)
    }


    /// The `(model, provider)` this turn is sent with — the ONE answer the
    /// header, the startup badge and `/status` are supposed to give.
    ///
    /// They had drifted into three: `/status` read the local `[connection]`
    /// (a `deepseek-v4.1-flash` / `opencode-go` pair that only described the
    /// connection this install used before it was pointed at the server) while
    /// the header read the session's pair and the request read the same pair
    /// through `llm_for_server_relay` (live, 30-11, TUI on the deploy machine).
    ///
    /// Server mode, exactly what the relay request carries: the session's own
    /// pair, else the server's active provider and model, else the pair this
    /// install last picked there (`server_provider`/`server_model`). Direct
    /// mode: the same chain the local provider config resolves, with the
    /// session's model on top — a resumed session on another model keeps
    /// sending that model, so the screens say so.
    pub(super) fn active_turn_model_pair(&self) -> (Option<String>, Option<String>) {
        let cleaned = |value: Option<String>| {
            value
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        if self.resolved_connection_mode_snapshot() == "server" {
            let (session_model, session_provider) = self.session_model_pair();
            let state = self.server_backend_state.as_ref();
            return (
                session_model
                    .or_else(|| state.and_then(|state| state.active_model.clone()))
                    .or_else(|| self.preferred_server_model_snapshot()),
                session_provider.or_else(|| state.map(|state| state.active_provider_id.clone())),
            );
        }
        (
            cleaned(self.session_model_pair().0)
                .or_else(|| cleaned(self.connection_snapshot.model_name.clone()))
                .or_else(|| cleaned(self.connection_snapshot.model.clone()))
                // Nothing on this connection: `llm_from_env_snapshot` also
                // knows `tui.toml`/`blazer-server.toml`, and those are what the
                // turn would then use.
                .or_else(|| cleaned(self.llm_from_env_snapshot().ok().map(|llm| llm.model))),
            self.session_model_pair()
                .1
                .or_else(|| Self::current_client_direct_provider_id_for(&self.connection_snapshot)),
        )
    }

    /// Whether `provider_id` is one somebody switched off, as this process can
    /// tell (lote 163).
    ///
    /// Server mode answers from the state the server published — its own
    /// switch, its own answer. Direct mode answers from this machine's
    /// catalogue: a preset is on unless a file says otherwise, and the entry
    /// is the only place that can say it. A provider the catalogue does not
    /// describe at all (`custom`, a ChatGPT account) is on: nothing switched
    /// it off.
    pub(super) fn provider_is_switched_off(&self, provider_id: &str) -> bool {
        let wanted = blazer_common::models_dev::normalize_provider_id(provider_id);
        if self.resolved_connection_mode_snapshot() == "server" {
            return self.server_backend_state.as_ref().is_some_and(|state| {
                state.providers.iter().any(|provider| {
                    blazer_common::models_dev::normalize_provider_id(&provider.id) == wanted
                        && !provider.is_enabled()
                })
            });
        }
        let cwd = std::env::current_dir().ok();
        blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref())
            .iter()
            .any(|entry| entry.id == wanted && !entry.is_enabled())
    }

    /// The provider this conversation's next turn would go out with, when it
    /// is one somebody switched off (lote 163).
    ///
    /// The session's own choice comes first: a conversation that named a
    /// provider keeps it — that is exactly the case that has to be refused out
    /// loud instead of moving somewhere else — and a session that named none
    /// would use the one `[connection]` names, in direct mode, so that one
    /// counts too. `None` is the ordinary answer: everything this turn needs is
    /// on.
    pub(super) fn disabled_turn_provider(&self) -> Option<String> {
        let direct = self.resolved_connection_mode_snapshot() != "server";
        let provider = self.session_model_pair().1.or_else(|| {
            direct
                .then(|| Self::current_client_direct_provider_id_for(&self.connection_snapshot))
                .flatten()
        })?;
        self.provider_is_switched_off(&provider)
            .then_some(provider)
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
        let (model, _) = self.active_turn_model_pair();
        let model =
            model.ok_or_else(|| i18n::t_simple(&self.lang, "no-active-server-model").to_string())?;
        // The pair the RELAY REQUEST carries: `relay_turn_provider_config` names
        // the session's provider, so that is the one an effort has to match to
        // be about this turn. Falling back to the server's active provider here
        // would refuse the effort to a session that names none — the exact case
        // where a value written next to the same model must keep working.
        let request_provider = self.session_model_pair().1;

        Ok(ResolvedLlmConfig {
            endpoint,
            model: model.clone(),
            api_key: self.server_api_token_snapshot(),
            // The effort is this client's, and it travels in the request body
            // the relay already reads (`reasoning_effort`). Leaving it `None`
            // is what made `/effort` have to reconfigure the server's model —
            // and with it the web and every sub-agent. It only rides the pair it
            // was chosen for: another provider's model gets the model's own
            // level instead.
            reasoning_effort: Self::connection_effort_for_pair(
                &self.connection_snapshot,
                request_provider.as_deref(),
                &model,
            ),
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

    /// The `[connection]` this process is on, for callers outside the TUI
    /// screens — the headless host, which hands its spending over on the way
    /// out. Missing config reads as direct mode: nothing to hand over.
    pub(crate) fn connection_on_disk() -> BlazerClientTomlConnection {
        Self::current_client_connection().unwrap_or_else(|_| BlazerClientTomlConnection {
            mode: Some("direct".into()),
            ..BlazerClientTomlConnection::default()
        })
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
    ///
    /// The namespace comes from `self.connection_snapshot` — the omen-alpha
    /// fix — while the catalog data itself (presets, models.dev, which
    /// providers this host has credentials for) is shared infrastructure,
    /// not per-process connection identity, so `direct_provider_catalog_for_namespace`
    /// below still looks it up live.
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

    /// Lote 75, tarea 2 — the models a worker may be named on, as `list_models`
    /// answer them, in direct mode: every model the configured providers declare
    /// (`providers.json` + the catalogue's names, contexts and plans), plus the
    /// conversation's own pair even when no entry carries it.
    ///
    /// Server mode adds the server's side to this list (tarea 3): only the
    /// surface sees both catalogues at once, which is why the list is built
    /// here and not in the core.
    pub(super) fn direct_spawn_model_choices(
        &self,
        origin: blazer_common::model_search::ModelOrigin,
    ) -> Vec<blazer_common::model_search::ModelChoice> {
        use blazer_common::model_search::{choices_from_entries, ModelChoice};

        let mut choices = blazer_common::llm::writable_providers_path()
            .map(|path| {
                // A provider that is switched off is not a pair a worker can be
                // named on (lote 163). `choices_from_entries` reads the file
                // directly, so the filter has to be here.
                let entries: Vec<_> = blazer_common::providers_store::load_at(&path)
                    .into_iter()
                    .filter(|entry| entry.is_enabled())
                    .collect();
                choices_from_entries(&entries, origin)
            })
            .unwrap_or_default();
        // The conversation's own model: a `[connection]` in client.toml names a
        // provider that providers.json may not carry, and a worker on it is
        // still worth naming.
        let (model, provider) = self.session_model_pair();
        if let (Some(provider), Some(model)) = (provider, model) {
            if !choices
                .iter()
                .any(|choice| choice.provider == provider && choice.model == model)
            {
                choices.push(ModelChoice::new(provider, model, origin));
            }
        }
        choices
    }

    /// Lote 75 — the whole list a worker may be named on: the server's models
    /// and this machine's, each with its origin.
    ///
    /// `server` mode means the person is connected to a Blazer server but the
    /// keys in `providers.json` are still theirs, so those models are `Tui`:
    /// a worker on one runs here, with these keys, not through the relay.
    /// Direct mode has no server, so everything is `Local`.
    ///
    /// A provider id that exists on both sides is disambiguated the only way it
    /// can be: this machine's carries the `tui:` prefix and the server's keeps
    /// the bare id. The keys `build_agent` registers in the provider catalogue
    /// follow the same rule (`provider_catalog_for_turn`), or a spawn on
    /// `tui:mistral` would name something no client was built for.
    pub(super) fn spawn_model_choices(&self) -> Vec<blazer_common::model_search::ModelChoice> {
        use blazer_common::model_search::ModelOrigin;

        if self.resolved_connection_mode_snapshot() != "server" {
            return self.direct_spawn_model_choices(ModelOrigin::Local);
        }
        let server = self.server_spawn_model_choices();
        let server_ids: std::collections::BTreeSet<String> =
            server.iter().map(|choice| choice.provider.clone()).collect();
        let mut choices = self.direct_spawn_model_choices(ModelOrigin::Tui);
        for choice in &mut choices {
            choice.provider = blazer_common::llm::provider_key_for_origin(
                &choice.provider,
                true,
                server_ids.contains(&choice.provider),
            );
        }
        choices.extend(server);
        choices
    }

    /// Lote 75 — the provider catalogue one turn gets, keyed exactly like the
    /// list above: the server's relay clients, plus this machine's own
    /// providers (`tui:`-prefixed when an id clashes), so a worker named on a
    /// `tui:` provider is built here, with these keys.
    pub(super) fn provider_catalog_for_turn(
        &mut self,
        connection_mode: &str,
    ) -> std::collections::HashMap<String, blazer_common::llm::ProviderConfig> {
        if connection_mode != "server" {
            return self.direct_provider_catalog_snapshot();
        }
        let mut catalog = self.server_provider_catalog_snapshot();
        let this_machine = self.direct_provider_catalog_snapshot();
        for (id, config) in this_machine {
            let key = blazer_common::llm::provider_key_for_origin(&id, true, catalog.contains_key(&id));
            // The server's side wins a clash: its relay client is what a bare
            // id means, and this machine's copy is reachable as `tui:<id>`.
            catalog.entry(key).or_insert(config);
        }
        catalog
    }

    pub(super) fn direct_provider_catalog_for_namespace(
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
        let entries: Vec<_> =
            blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref())
                .iter()
                .filter(|entry| configured.contains(&entry.id))
                // The listing child agents are given (`build_spawn_provider_listing`)
                // and the catalogue a turn is built with (lote 163): a provider
                // that is switched off is not a place to put a worker, and not a
                // route or model choice either — the sentence it would get is the
                // refusal, not a turn.
                .filter(|entry| entry.is_enabled())
                .cloned()
                .collect();

        blazer_common::llm::direct_provider_catalog_configs(&entries, |id| {
            blazer_common::resolve_provider_api_key(&namespaces, id)
        })
    }

    /// This process's own model and per-model context-size map — feeds the
    /// header's context-window figure, which must describe THIS process's
    /// model, not a sibling's (the omen-alpha fix).
    pub(super) fn current_client_model_and_context_map_snapshot(
        &self,
    ) -> (Option<String>, std::collections::BTreeMap<String, u32>) {
        let model = self
            .session_model_pair()
            .0
            .or_else(|| self.connection_snapshot.model_name.clone())
            .or_else(|| self.connection_snapshot.model.clone())
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty());
        (model, self.connection_snapshot.model_context_sizes.clone())
    }

    pub(super) fn current_client_direct_provider_id() -> Option<String> {
        let (_, config) = Self::load_client_toml_for_write().ok()?;
        let conn = config.connection?;
        conn.provider.filter(|p| p != "custom" && !p.is_empty())
    }

    /// `current_client_direct_provider_id`, but against an explicit
    /// `[connection]` snapshot — the omen-alpha fix. Pure over `connection`
    /// so it works both from `self.connection_snapshot` and from a clone
    /// captured before a `tokio::spawn` (`backend_complete`/`backend_title`).
    pub(super) fn current_client_direct_provider_id_for(
        connection: &BlazerClientTomlConnection,
    ) -> Option<String> {
        connection
            .provider
            .clone()
            .filter(|p| p != "custom" && !p.is_empty())
    }

    /// `current_client_direct_provider_id_for`, against `self.connection_snapshot`.
    pub(super) fn current_client_direct_provider_id_snapshot(&self) -> Option<String> {
        if let Some(provider) = self.session_model_pair().1 {
            return Some(provider).filter(|provider| provider != "custom");
        }
        Self::current_client_direct_provider_id_for(&self.connection_snapshot)
    }

    pub(super) fn resolved_connection_mode() -> String {
        Self::current_client_connection()
            .ok()
            .and_then(|connection| connection.mode)
            .map(|mode| mode.trim().to_lowercase())
            .filter(|mode| !mode.is_empty())
            .unwrap_or_else(|| "direct".into())
    }

    /// `resolved_connection_mode`, but against an explicit `[connection]`
    /// snapshot — the omen-alpha fix. Pure over `connection` for the same
    /// reason as `current_client_direct_provider_id_for`.
    pub(super) fn resolved_connection_mode_for(connection: &BlazerClientTomlConnection) -> String {
        connection
            .mode
            .as_deref()
            .map(|mode| mode.trim().to_lowercase())
            .filter(|mode| !mode.is_empty())
            .unwrap_or_else(|| "direct".into())
    }

    /// `resolved_connection_mode_for`, against `self.connection_snapshot`.
    /// Every display/operational site in this process — status line, the
    /// turn-sending path, pickers, `/provider` — reads THIS, never the file:
    /// only a write through `update_client_connection`/`_at` (which syncs
    /// this same snapshot) changes what it returns.
    pub(super) fn resolved_connection_mode_snapshot(&self) -> String {
        Self::resolved_connection_mode_for(&self.connection_snapshot)
    }

    /// The wire format models.dev declares for this exact model, if any.
    ///
    /// One provider can serve several at once: OpenCode Zen answers
    /// `muse-spark-*-contributor-free` only on `/responses` and its Nemotron
    /// models only on `/chat/completions`. A single `[connection].api_format`
    /// cannot express that — set it for one and the other breaks — so the
    /// catalogue decides per model and the config setting becomes the fallback
    /// for models the catalogue says nothing about.
    ///
    /// Pure over `connection` — the omen-alpha fix — so this serves both
    /// `resolved_api_format_snapshot` (via `self.connection_snapshot`) and
    /// `resolved_direct_provider_config_for` (used directly by
    /// `backend_complete`/`backend_title`, which run detached from `self`).
    fn catalog_api_format_for_active_model_for(
        connection: &BlazerClientTomlConnection,
    ) -> Option<String> {
        let provider_id = Self::current_client_direct_provider_id_for(connection)?;
        let model = connection
            .model_name
            .clone()
            .or_else(|| connection.model.clone())
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())?;
        let cwd = std::env::current_dir().ok();
        blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref())
            .iter()
            .find(|entry| {
                entry.id == blazer_common::models_dev::normalize_provider_id(&provider_id)
            })?
            .model_api_formats
            .get(&model)
            .cloned()
    }

    /// `resolved_api_format`, but against an explicit `[connection]` snapshot
    /// instead of a fresh disk read — the omen-alpha fix. Pure over
    /// `connection` for the same reason as `current_client_direct_provider_id_for`.
    pub(super) fn resolved_api_format_for(connection: &BlazerClientTomlConnection) -> String {
        if let Some(format) = Self::catalog_api_format_for_active_model_for(connection) {
            return format;
        }
        connection
            .api_format
            .as_deref()
            .map(|f| f.trim().to_lowercase())
            .filter(|f| matches!(f.as_str(), "openai" | "anthropic" | "responses"))
            .unwrap_or_else(|| "openai".into())
    }

    /// `resolved_api_format_for`, against `self.connection_snapshot` — the
    /// `/apiformat` status line reads THIS process's own format, never the
    /// file (the omen-alpha fix).
    pub(super) fn resolved_api_format_snapshot(&self) -> String {
        Self::resolved_api_format_for(&self.connection_snapshot)
    }

    /// Against an explicit `[connection]` snapshot — see `resolved_api_format_for`.
    pub(super) fn resolved_provider_kind_for(
        connection: &BlazerClientTomlConnection,
    ) -> ProviderKind {
        provider_kind_for_api_format(&Self::resolved_api_format_for(connection))
    }

    /// Read `[agent.generation]` from a TOML config file path.
    pub(crate) fn generation_config_from_toml(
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

    /// The generation settings of the connection's own file (`primary`), plus
    /// every `[agents.*]` profile in `profiles_file` — where `/agents` saves
    /// them. On a name in both, the saved profile wins: it is the one the
    /// person edits. Reading `primary` alone left a profile created in this
    /// very TUI unknown to its own agent (17-11).
    pub(crate) fn generation_config_with_profiles(
        primary: Option<&std::path::Path>,
        profiles_file: &std::path::Path,
    ) -> blazer_core::UserAgentGenerationConfig {
        let mut generation = primary
            .map(Self::generation_config_from_toml)
            .unwrap_or_default();
        if primary != Some(profiles_file) {
            let saved = Self::generation_config_from_toml(profiles_file);
            generation.profiles.extend(saved.profiles);
        }
        generation
    }
}

#[cfg(test)]
mod profile_label_tests {
    use super::*;

    /// The profile editor has always written `name` and `description` into
    /// `[agents.<id>]`; the core struct dropped both, so the listing the agent
    /// reads could only show a bare key. 3-12: «Blazer no me dice qué perfiles
    /// tienes».
    #[test]
    fn a_profiles_name_and_description_survive_the_read() {
        let home = crate::tui::test_env::HomeGuard::new();
        let blazer = home.path().join(".blazer");
        std::fs::create_dir_all(&blazer).unwrap();
        let client = blazer.join("client.toml");
        std::fs::write(&client, "[connection]\nmode = \"direct\"\n").unwrap();
        let saved = blazer.join("config.toml");
        std::fs::write(
            &saved,
            "[agents.oraculo]\nbase = \"plan\"\nname = \"Oráculo\"\n\
             description = \"answers the hard questions about the cache\"\n",
        )
        .unwrap();

        let generation = App::generation_config_with_profiles(Some(&client), &saved);
        let profile = generation
            .profiles
            .get("oraculo")
            .expect("the saved profile is read");

        assert_eq!(profile.name.as_deref(), Some("Oráculo"));
        assert_eq!(
            profile.description.as_deref(),
            Some("answers the hard questions about the cache")
        );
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

    /// Lote 163: a `[connection]` that names a provider somebody switched off is
    /// not answered with `tui.toml`'s endpoint. That fallback is for a file that
    /// names nothing; here it would be the silent move to another provider the
    /// switch exists to stop, and the person would be answered by a model they
    /// did not pick.
    #[test]
    fn a_switched_off_provider_is_not_answered_by_another_endpoint() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let _env = crate::tui::test_env::env_llm_lock();
        std::env::remove_var("CODEX_LLM_ENDPOINT");
        std::env::remove_var("CODEX_LLM_MODEL");
        std::env::remove_var("CODEX_LLM_API_KEY");
        let _providers = crate::tui::test_env::ProvidersFileGuard::with(
            r#"{"providers": [{"id": "lapsed", "baseUrl": "http://lapsed.test/v1",
                "models": ["m1"], "defaultModel": "m1", "enabled": false}]}"#,
        );

        // The file that used to answer instead, and it can: it names a whole
        // endpoint and a model.
        let blazer = blazer_core::blazer_dir();
        std::fs::create_dir_all(&blazer).unwrap();
        std::fs::write(
            blazer.join("tui.toml"),
            "[llm]\nbase_url = \"http://otro.test/v1\"\nmodel_name = \"otro-modelo\"\n",
        )
        .unwrap();

        let connection = BlazerClientTomlConnection {
            mode: Some("direct".into()),
            provider: Some("lapsed".into()),
            base_url: Some("http://lapsed.test/v1".into()),
            model: Some("m1".into()),
            ..Default::default()
        };

        let error = App::llm_from_env_for(&connection)
            .expect_err("a provider that is off is refused, not replaced");

        assert!(error.contains("Proveedor desactivado"), "{error}");
        assert!(error.contains("Provider disabled"), "{error}");
        assert!(error.contains("lapsed"), "{error}");
    }

    /// Lote 163: the catalogue a turn is built with — the one
    /// `build_spawn_provider_listing` is fed — leaves a switched-off provider
    /// out, so no child agent is offered a pair that every turn refuses.
    #[test]
    fn the_child_agent_catalogue_leaves_out_a_switched_off_provider() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let _providers = crate::tui::test_env::ProvidersFileGuard::with(
            r#"{"providers": [
                {"id": "moonshot", "baseUrl": "https://api.moonshot.test/v1",
                 "models": ["k2"], "defaultModel": "k2", "apiKey": "k"},
                {"id": "lapsed", "baseUrl": "https://api.lapsed.test/v1",
                 "models": ["m1"], "defaultModel": "m1", "apiKey": "k", "enabled": false}
            ]}"#,
        );

        let catalog = App::direct_provider_catalog_for_namespace("tui");
        assert!(
            catalog.contains_key("moonshot"),
            "the provider that is on is there: {:?}",
            catalog.keys().collect::<Vec<_>>()
        );
        assert!(
            !catalog.contains_key("lapsed"),
            "a provider that is off is not a place to put a worker"
        );

        // Neither is it a model a worker may be named on.
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        let choices =
            app.direct_spawn_model_choices(blazer_common::model_search::ModelOrigin::Local);
        assert!(
            choices.iter().any(|choice| choice.provider == "moonshot"),
            "the pairs that are on stay: {choices:?}"
        );
        assert!(
            !choices.iter().any(|choice| choice.provider == "lapsed"),
            "and the switched-off one is not offered: {choices:?}"
        );
    }

    /// 17-11: the coordinator answered «unknown profile 'barato'». `/agents`
    /// saves profiles in `~/.blazer/config.toml`, but a direct-mode TUI built
    /// its agent from `~/.blazer/client.toml` alone, so the profile just saved
    /// was invisible to the TUI that saved it.
    ///
    /// No `HomeGuard` here on purpose: both files are passed by path, and
    /// nothing on this road reads `HOME` or `BLAZER_HOME`. The guard only bought
    /// this test a place in the queue behind every sibling that pins the process
    /// environment, plus a part in a `set_var` that is undefined behaviour while
    /// other threads read it. It bought the assertions nothing.
    #[test]
    fn the_profiles_saved_by_the_agents_form_reach_the_agent() {
        let home = tempfile::TempDir::new().expect("temp home");
        let blazer = home.path().join(".blazer");
        std::fs::create_dir_all(&blazer).unwrap();
        let client = blazer.join("client.toml");
        std::fs::write(
            &client,
            "[connection]\nmode = \"direct\"\n\n[agents.viejo]\nbase = \"explore\"\n\n[agents.repetido]\nbase = \"explore\"\n",
        )
        .unwrap();
        let saved = blazer.join("config.toml");
        std::fs::write(
            &saved,
            "[agents.barato]\nbase = \"execute\"\nprovider = \"opencode-go\"\nmodel = \"deepseek-v4.1-flash\"\n\n[agents.repetido]\nbase = \"execute\"\n",
        )
        .unwrap();

        let generation = App::generation_config_with_profiles(Some(&client), &saved);

        assert!(generation.profiles.contains_key("barato"), "{:?}", generation.profiles.keys());
        assert!(generation.profiles.contains_key("viejo"), "the connection file's own still count");
        assert_eq!(
            generation.profiles["repetido"].base, "execute",
            "on a name in both, the one /agents saved wins"
        );
    }

    /// Un turno directo sobre el modelo de la conexión conserva su esfuerzo:
    /// deepseek sigue mandando el `high` que tenía.
    #[test]
    fn a_direct_turn_on_the_connected_model_keeps_its_effort() {
        let connection = BlazerClientTomlConnection {
            mode: Some("direct".into()),
            provider: Some("opencode-go".into()),
            base_url: Some("https://opencode.ai/zen/v1".into()),
            model: Some("deepseek-v4.1-flash".into()),
            reasoning_effort: Some("high".into()),
            ..BlazerClientTomlConnection::default()
        };
        let scoped = App::connection_for_pair(
            &connection,
            Some("opencode-go"),
            Some("deepseek-v4.1-flash"),
        );
        let llm = App::llm_config_from_connection(&scoped, None).expect("the pair resolves");
        assert_eq!(llm.model, "deepseek-v4.1-flash");
        assert_eq!(
            llm.reasoning_effort.as_deref(),
            Some("high"),
            "deepseek conserva el high que tenía"
        );
    }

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

/// The block is configuration, so it has to behave like configuration: read
/// from the provider entry, and read again when the file changes. Both halves
/// are the point of the lot — a value that needed a rebuild to change would be
/// the same problem the card had.
#[cfg(test)]
mod model_sampling_tests {
    use super::*;

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        // The shared lock: `BLAZER_PROVIDERS_FILE` is the answer to «which
        // providers does this machine have» for every test in this binary, and
        // two module-local mutexes are no mutex at all.
        crate::tui::test_env::providers_file_lock()
    }

    /// One providers.json for the whole test, through the variable the
    /// catalogue itself reads. The lock is shared with every other test that
    /// redirects it, because the variable is process-global.
    fn with_providers_file<T>(run: impl FnOnce(&std::path::Path) -> T) -> T {
        let _lock = lock();
        let dir = tempfile::TempDir::new().expect("temp dir");
        let path = dir.path().join("providers.json");
        write_providers(&path, 0.4);
        let previous = std::env::var_os("BLAZER_PROVIDERS_FILE");
        std::env::set_var("BLAZER_PROVIDERS_FILE", &path);
        let value = run(&path);
        match previous {
            Some(previous) => std::env::set_var("BLAZER_PROVIDERS_FILE", previous),
            None => std::env::remove_var("BLAZER_PROVIDERS_FILE"),
        }
        value
    }

    fn write_providers(path: &std::path::Path, temperature: f32) {
        let text = format!(
            r#"{{"providers":[{{
                "id":"local",
                "label":"Local",
                "source":"local",
                "baseUrl":"http://127.0.0.1:8081",
                "defaultModel":"qwen4-35b-a3b",
                "models":["qwen4-35b-a3b"],
                "provider":"llamacpp",
                "contextSize":262144,
                "modelSampling":{{"qwen4-35b-a3b":{{"temperature":{temperature},"top_k":20}}}}
            }}]}}"#
        );
        std::fs::write(path, text).expect("write providers.json");
    }

    fn connection() -> BlazerClientTomlConnection {
        BlazerClientTomlConnection {
            provider: Some("local".into()),
            model: Some("qwen4-35b-a3b".into()),
            base_url: Some("http://127.0.0.1:8081".into()),
            ..BlazerClientTomlConnection::default()
        }
    }

    #[test]
    fn the_model_block_reaches_a_direct_turn() {
        with_providers_file(|_| {
            // Through the constructor the turn itself uses, not through the
            // step: a step nobody calls configures nothing.
            let config = App::resolved_direct_provider_config_for(
                &connection(),
                &ResolvedLlmConfig {
                    endpoint: "http://127.0.0.1:8081".into(),
                    model: "qwen4-35b-a3b".into(),
                    api_key: None,
                    reasoning_effort: None,
                    preserve_reasoning: None,
                },
            );
            let block = config.model_sampling.for_mode(true);
            assert_eq!(block.temperature, Some(0.4));
            assert_eq!(block.top_k, Some(20));
        });
    }

    /// Edited on disk, read on the next turn: the catalogue is asked every
    /// time, and its fingerprint is what notices the file moved.
    #[test]
    fn an_edit_on_disk_is_read_without_a_restart() {
        with_providers_file(|path| {
            let mut config = ProviderConfig::default();
            App::apply_model_sampling(&connection(), "qwen4-35b-a3b", &mut config);
            assert_eq!(config.model_sampling.for_mode(true).temperature, Some(0.4));

            // A different length, so a size-based fingerprint cannot miss it.
            write_providers(path, 0.85);
            let mut again = ProviderConfig::default();
            App::apply_model_sampling(&connection(), "qwen4-35b-a3b", &mut again);
            assert_eq!(
                again.model_sampling.for_mode(true).temperature,
                Some(0.85),
                "the file in force is the one that answers"
            );
        });
    }

    /// A provider whose entry says nothing about this model keeps the layers
    /// below it: the empty block is not a block of zeroes.
    #[test]
    fn a_model_without_a_block_gets_an_empty_one() {
        with_providers_file(|_| {
            let mut config = ProviderConfig::default();
            App::apply_model_sampling(&connection(), "some-other-model", &mut config);
            assert!(config.model_sampling.is_empty());
        });
    }
}
