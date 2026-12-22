use super::list_filter::{edit_filter, show_first_match, FilterEdit};
use super::*;
use super::app_selector_inbox::SelectorOutcome;

use blazer_common::llm::{fetch_openai_compat_model_listing, load_direct_provider_catalog_shared};

/// The kind of a model from what somebody declared about it (lote 195):
/// `None` only when the declaration says nothing at all.
///
/// `ModelKind::from_declared_modalities` answers `None` for «text in, text
/// out» on purpose — that is the normal chat case and needs no announcement —
/// but it IS a declaration, and reading it as «nobody describes this model»
/// would badge every model that chats. An empty list is still «nothing
/// declared», as everywhere else.
pub(super) fn kind_from_declared(
    inputs: Option<&[String]>,
    outputs: Option<&[String]>,
) -> Option<blazer_common::llm::ModelKind> {
    let said = |list: Option<&[String]>| list.is_some_and(|names| !names.is_empty());
    if !said(inputs) && !said(outputs) {
        return None;
    }
    Some(
        blazer_common::llm::ModelKind::from_declared_modalities(inputs, outputs)
            .unwrap_or(blazer_common::llm::ModelKind::Chat),
    )
}

/// Whether the catalogue entry has anything to say about `model`: it lists it,
/// or it carries a per-model fact for it.
fn entry_knows_model(entry: &blazer_common::llm::DirectProviderCatalogEntry, model: &str) -> bool {
    entry.models.iter().any(|known| known == model)
        || entry.model_input_modalities.contains_key(model)
        || entry.model_vision_support.contains_key(model)
        || entry.model_tool_call.contains_key(model)
        || entry.model_reasoning_support.contains_key(model)
}

impl App {
    /// Human labels for a served model list, in the same order.
    ///
    /// Looked up across every catalog entry rather than a single provider:
    /// the picker is handed a list of ids with no provider attached, and an id
    /// like `k2p7` is unambiguous anyway. Anything the catalog does not carry
    /// stays `None` and shows as its id, which is the honest fallback.
    ///
    /// Connected to a server, a card is named by the server: the files here do
    /// not know it.
    pub(super) fn catalog_model_labels(&self, models: &[String]) -> Vec<Option<String>> {
        let cwd = std::env::current_dir().ok();
        let catalog = load_direct_provider_catalog_shared(cwd.as_deref());
        let on_server = self
            .server_backend_state
            .as_ref()
            .filter(|_| self.resolved_connection_mode_snapshot() == "server");
        models
            .iter()
            .map(|model| {
                let model = model.trim();
                let card = on_server.and_then(|state| {
                    state.providers.iter().find_map(|provider| {
                        blazer_common::variants::label_for(&provider.model_variants, model)
                    })
                });
                if let Some(label) = card {
                    return Some(label.to_string());
                }
                catalog.iter().find_map(|entry| {
                    entry
                        .model_names
                        .get(model)
                        .or_else(|| {
                            model
                                .rsplit_once('/')
                                .and_then(|(_, suffix)| entry.model_names.get(suffix))
                        })
                        .cloned()
                        // A variant's name is the block's `label`: nothing in
                        // the catalogue knows `qwen4-35b-a3b+lora`.
                        .or_else(|| {
                            blazer_common::variants::label_for(&entry.model_variants, model)
                                .map(str::to_string)
                        })
                        .filter(|label| !label.eq_ignore_ascii_case(model))
                })
            })
            .collect()
    }

    /// What a direct endpoint offers: the models it says it serves, plus the
    /// variants its own `providers.json` entry declares.
    ///
    /// A llama-server serves one id and keeps every LoRA switched off, so its
    /// live `/models` can never name the variant. Without this the variant was
    /// in the config, in the request path and in the server's list, and offered
    /// by every picker except the one direct mode has.
    pub(super) fn models_with_declared_variants(
        endpoint: &str,
        served: Vec<String>,
        catalog: &[blazer_common::llm::DirectProviderCatalogEntry],
    ) -> Vec<String> {
        let Some(entry) = catalog
            .iter()
            .find(|entry| super::app_slots::same_endpoint(&entry.base_url, endpoint))
        else {
            return served;
        };
        let mut models = served;
        for id in entry.model_variants.keys() {
            if !models.iter().any(|model| model == id) {
                models.push(id.clone());
            }
        }
        models
    }

    /// Open the model list of one server provider from the state already in
    /// hand.
    ///
    /// The provider picker fetched this state to draw its own rows, so the
    /// list needs no second round trip: choosing a provider goes straight to
    /// choosing its model. `None` when the state carries no list to show — the
    /// caller then asks `/model`, which refreshes it.
    pub(super) fn open_server_model_picker_from_state(
        &mut self,
        state: &ServerBackendStateView,
        provider_id: &str,
    ) -> Option<String> {
        let provider = state
            .providers
            .iter()
            .find(|provider| provider.id == provider_id)?;
        if provider.models.is_empty() {
            return None;
        }
        let kind = super::utils::provider_kind_label(&provider.provider).to_string();
        let title = i18n::t(
            &self.lang,
            "model-picker-server-models-title",
            &[("provider", &kind)],
        )
        .to_string();
        let subtitle = i18n::t(
            &self.lang,
            "model-picker-server-subtitle",
            &[
                ("url", &self.resolved_server_url_snapshot()),
                ("provider", &kind),
            ],
        )
        .to_string();
        // The session's own model, else the provider's: the list marks what the
        // next turn will send, not the server's default.
        let current = self
            .session_model_pair()
            .0
            .or_else(|| provider.active_model.clone())
            .or_else(|| state.active_model.clone());
        Some(self.open_model_picker_modal_of_kind(
            blazer_common::llm::ModelKind::Chat,
            Some(provider_id),
            title,
            subtitle,
            provider.models.clone(),
            current,
        ))
    }

    /// Write down what a provider's own `/models` said, into the store this
    /// process reads its direct provider from: the context windows, and — for
    /// the models nobody else describes — what each one takes and can do.
    ///
    /// One writer for the three places that ask: landing on a provider
    /// (`refresh_declared_models`), opening `/model`
    /// (`SelectorOutcome::DirectModelPicker`) and `/provider models`. A task
    /// with no `&mut App` uses this and keeps its own snapshot; a path that has
    /// one adopts the `[connection]` that was just written, so the very next
    /// turn already runs on what the endpoint declared.
    ///
    /// `endpoint` is the one that answered: a refresh that lands after the
    /// person moved to another provider must not write one provider's facts
    /// into another's connection.
    pub(super) fn store_declared_listing(
        endpoint: &str,
        listing: &blazer_common::llm::ModelListing,
        known_contexts: &std::collections::BTreeMap<String, u32>,
    ) -> Option<BlazerClientTomlConnection> {
        let path = Self::client_config_path_for_write().ok()?;
        let (_, mut config) = Self::load_client_toml_at(&path).ok()?;
        let connection = config.connection.as_mut()?;
        if !super::app_slots::same_endpoint(
            connection.base_url.as_deref().unwrap_or_default(),
            endpoint,
        ) {
            return None;
        }
        let facts = blazer_common::llm::DeclaredModelFacts::from_declared(&listing.declared);
        if listing.contexts.is_empty() && facts.is_empty() {
            return None;
        }
        // Filling gaps only: a window the person set with `/context` is their
        // decision, and the snapshot says which ones this process already had.
        for (model, window) in &listing.contexts {
            if known_contexts.contains_key(model) {
                continue;
            }
            connection
                .model_context_sizes
                .insert(model.clone(), *window);
        }
        connection.absorb_declared_models(&facts);
        Self::save_client_toml(&path, &config).ok()?;
        config.connection
    }

    /// `store_declared_listing`, on the process that asked: the connection that
    /// was just written replaces this process's own, so a video read right
    /// after a refresh travels as a video instead of waiting for a restart.
    pub(super) fn record_declared_listing(
        &mut self,
        endpoint: &str,
        listing: &blazer_common::llm::ModelListing,
    ) {
        let known = self.connection_snapshot.model_context_sizes.clone();
        if let Some(connection) = Self::store_declared_listing(endpoint, listing, &known) {
            self.connection_snapshot = connection;
        }
    }

    /// Ask the active provider what its models are and what they take, and
    /// write both down.
    ///
    /// Called when switching TO a provider, not only when browsing its models:
    /// otherwise the context stays unknown, and so does a model newer than the
    /// baked catalogue, until the person happens to open the picker — and
    /// "abre `/model` una vez" is not something anybody should have to know.
    /// Best-effort: a provider that cannot be reached, or one that declares
    /// nothing, leaves the gaps it already had.
    pub(super) fn refresh_declared_models(&mut self) {
        let Ok(config) = self.active_provider_config_snapshot() else {
            return;
        };
        let endpoint = config.base_url.clone();
        // Fire and forget on the runtime: the answer only fills maps, and the
        // person is not waiting for it.
        self.spawn_selector(async move {
            match fetch_openai_compat_model_listing(&config).await {
                Ok(listing) => SelectorOutcome::DirectDeclaredModels { endpoint, listing },
                // A gap fill nobody asked for: a provider that cannot be
                // reached leaves the session exactly as it was, with no
                // sentence about it.
                Err(_) => SelectorOutcome::Nothing,
            }
        });
    }

    /// What each entry of a served list is known to take and do, in the same
    /// order: `vision`, `audio`, `video`, `tools`, `reasoning`. Empty for a
    /// model nobody describes, so the row says nothing rather than claiming
    /// «no».
    ///
    /// Two sources, the same two the turn reads: the catalogue, and — when this
    /// process runs direct, whose list this is — what the provider declared on
    /// its own `/models` and the refresh wrote down. Anything the catalogue says
    /// wins, because it already carries the person's own `providers.json`.
    ///
    /// A server list names another machine's providers, so the local
    /// `[connection]` facts are left out of it: the same id there is a different
    /// endpoint.
    pub(super) fn catalog_model_capabilities(&self, models: &[String]) -> Vec<Vec<String>> {
        let cwd = std::env::current_dir().ok();
        let catalog = load_direct_provider_catalog_shared(cwd.as_deref());
        let direct = Self::resolved_connection_mode_for(&self.session_connection_snapshot())
            == "direct";
        let facts = direct.then(|| self.connection_snapshot.declared_model_facts());
        let facts = facts.filter(|facts| !facts.is_empty());
        let own_entry = direct.then(|| {
            Self::current_client_direct_provider_id_for(&self.session_connection_snapshot())
                .map(|id| blazer_common::models_dev::normalize_provider_id(&id).to_string())
                .and_then(|id| catalog.iter().find(|entry| entry.id == id))
        });
        models
            .iter()
            .map(|model| {
                // Direct mode asks the provider this connection names, and only
                // that one: a model served by two providers is described by the
                // endpoint the turn will actually reach. Anywhere else the ids
                // arrive with no provider attached, so every entry that knows
                // the model gets a word and they are put together.
                let own = own_entry.as_ref().and_then(|entry| entry.as_ref());
                let (entries, declared): (
                    Vec<&blazer_common::llm::DirectProviderCatalogEntry>,
                    Option<&blazer_common::llm::DeclaredModelFacts>,
                ) = match own {
                    Some(entry) => (vec![entry], facts.as_ref()),
                    None => (
                        catalog
                            .iter()
                            .filter(|entry| entry_knows_model(entry, model))
                            .collect(),
                        None,
                    ),
                };
                let mut capabilities: Vec<String> = Vec::new();
                for entry in entries {
                    for capability in
                        blazer_common::llm::model_capabilities(Some(entry), declared, model)
                    {
                        if !capabilities.contains(&capability) {
                            capabilities.push(capability);
                        }
                    }
                }
                capabilities
            })
            .collect()
    }

    pub(super) fn open_model_picker_modal(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        models: Vec<String>,
        current_model: Option<String>,
    ) -> String {
        self.open_model_picker_modal_of_kind(
            blazer_common::llm::ModelKind::Chat,
            None,
            title,
            subtitle,
            models,
            current_model,
        )
    }

    /// The same picker, for one kind of model (lote 195): `/model` and the
    /// agents chat, the generation tiers paint and film, the ear listens.
    /// `provider_id` is which provider the list came from, so the kinds are the
    /// ones that provider resolved; `None` lets server mode answer for the
    /// session's provider.
    pub(super) fn open_model_picker_modal_of_kind(
        &mut self,
        kind: blazer_common::llm::ModelKind,
        provider_id: Option<&str>,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        models: Vec<String>,
        current_model: Option<String>,
    ) -> String {
        if models.is_empty() {
            return i18n::t_simple(&self.lang, "model-picker-no-models").into();
        }

        let model_labels = self.catalog_model_labels(&models);
        let model_capabilities = self.catalog_model_capabilities(&models);
        let model_kinds = self.model_kinds_for(provider_id, &models);
        let mut modal = ModelPickerModal {
            title: title.into(),
            subtitle: subtitle.into(),
            all_models: models.clone(),
            model_labels,
            model_capabilities,
            kind,
            model_kinds,
            show_all: false,
            filtered_indices: Vec::new(),
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            target: super::modals::PickerTarget::Active,
            effort: None,
        };
        // Only what this selector serves is offered, so the highlight starts
        // where the current model is IN THAT LIST — the model in force may be
        // one of a kind this picker hides, and then the first row is the
        // honest start.
        modal.filtered_indices = modal.offered_indices();
        let selected = current_model
            .as_deref()
            .and_then(|current| {
                modal
                    .filtered_indices
                    .iter()
                    .position(|idx| modal.all_models.get(*idx).is_some_and(|m| m == current))
            })
            .unwrap_or(0);
        modal.selected = selected;
        self.modal = Some(AppModal::ModelPicker(modal));
        self.modal_scroll = 0;
        // Nothing for the chat: the picker's own border already says how to
        // use it, and «Selector de modelos abierto…» on every `/model` was
        // noise in the conversation (lote 70). The choice says its outcome.
        String::new()
    }

    /// The kind of each id of a list, as this surface can know it (lote 195).
    ///
    /// `None` means nobody describes the model: no hand-written kind, no
    /// catalogue entry that states one, nothing the provider declared. Server
    /// mode reads the table the server resolved (`modelTypes`, `untypedModels`)
    /// — the same one the web reads, so the two surfaces cannot disagree.
    /// Direct mode resolves it here, with the one rule (`ModelKind::
    /// from_declared_modalities`) over this provider's catalogue entry and what
    /// its own `/models` declared.
    pub(super) fn model_kinds_for(
        &self,
        provider_id: Option<&str>,
        models: &[String],
    ) -> Vec<Option<blazer_common::llm::ModelKind>> {
        if self.resolved_connection_mode_snapshot() == "server" {
            let provider_id = provider_id
                .map(str::to_string)
                .or_else(|| self.session_model_pair().1);
            let provider = provider_id.as_deref().and_then(|id| {
                self.server_backend_state
                    .as_ref()?
                    .providers
                    .iter()
                    .find(|provider| provider.id == id)
            });
            return models
                .iter()
                .map(|model| {
                    let provider = provider?;
                    if provider.untyped_models.iter().any(|known| known == model) {
                        return None;
                    }
                    provider.model_types.get(model).copied()
                })
                .collect();
        }

        // Direct mode: the catalogue entry of THIS endpoint (a hand-written
        // `providers.json` is the person's word and it is the catalogue), then
        // what the endpoint declared on its own `/models`.
        let cwd = std::env::current_dir().ok();
        let catalog = load_direct_provider_catalog_shared(cwd.as_deref());
        let connection = self.session_connection_snapshot();
        let provider_id = Self::current_client_direct_provider_id_for(&connection)
            .map(|id| blazer_common::models_dev::normalize_provider_id(&id).to_string());
        let endpoint = connection.base_url.clone().unwrap_or_default();
        let own_entry = provider_id
            .as_deref()
            .and_then(|id| catalog.iter().find(|entry| entry.id == id))
            .or_else(|| {
                catalog
                    .iter()
                    .find(|entry| super::app_slots::same_endpoint(&entry.base_url, &endpoint))
            });
        let declared = self.connection_snapshot.declared_model_facts();
        models
            .iter()
            .map(|model| {
                let inputs = own_entry
                    .and_then(|entry| entry.model_input_modalities.get(model).cloned())
                    .or_else(|| declared.model_input_modalities.get(model).cloned());
                let outputs = own_entry
                    .and_then(|entry| entry.model_output_modalities.get(model).cloned())
                    .or_else(|| declared.model_output_modalities.get(model).cloned());
                kind_from_declared(inputs.as_deref(), outputs.as_deref())
            })
            .collect()
    }

    /// The provider config `/model` asks for its list, in direct mode.
    ///
    /// Not `active_provider_config_snapshot`: that one is `llm_from_env_for`,
    /// which needs a model and, without one, falls back to `tui.toml` /
    /// `blazer-server.toml` — it would list a different endpoint's models. A
    /// provider added with no model has none chosen yet, and `/model` is how
    /// the person picks the first one, so here the endpoint and the credential
    /// come from this connection (or its catalogue entry) and the model may be
    /// absent. `None` when there is no endpoint to ask at all.
    pub(super) fn model_picker_provider_config_for(
        connection: &BlazerClientTomlConnection,
        catalog_base_dir: Option<&std::path::Path>,
    ) -> Option<ProviderConfig> {
        let provider_id = Self::current_client_direct_provider_id_for(connection);
        let entry =
            provider_id
                .as_deref()
                .and_then(|id| resolve_direct_provider(catalog_base_dir, id));
        let endpoint = expand_env_placeholders(
            &connection
                .base_url
                .clone()
                .or_else(|| entry.as_ref().map(|entry| entry.base_url.clone()))?,
        )
        .trim()
        .to_string();
        if endpoint.is_empty() {
            return None;
        }
        let model = connection
            .model
            .clone()
            .or_else(|| connection.model_name.clone())
            .or_else(|| entry.as_ref().and_then(|entry| entry.default_model.clone()))
            .map(|value| expand_env_placeholders(&value).trim().to_string())
            .filter(|value| !value.is_empty());
        let llm = ResolvedLlmConfig {
            endpoint,
            model: model.unwrap_or_default(),
            api_key: Self::resolve_api_key(
                provider_id.as_deref(),
                connection.auth_namespace.as_deref().or(Some("tui")),
                connection.api_key.clone(),
                connection
                    .api_key_env
                    .clone()
                    .or_else(|| entry.as_ref().and_then(|entry| entry.api_key_env.clone())),
            ),
            reasoning_effort: None,
            preserve_reasoning: None,
        };
        let mut config = Self::resolved_direct_provider_config_for(connection, &llm);
        // `/models` sends no model, and an empty one would read as a model
        // named "": the picker asks for a list, not for that model.
        if config
            .model_name
            .as_deref()
            .is_some_and(|model| model.trim().is_empty())
        {
            config.model_name = None;
        }
        Some(config)
    }

    /// Open the model list for this turn's provider.
    ///
    /// Neither arm waits for the network on the UI thread any more: the list
    /// is a round trip (the server's `refresh-models`, or the direct
    /// endpoint's `/models`) and the picker used to make it while the screen
    /// was frozen. The answer arrives through `poll_selector_inbox`, which
    /// opens the dropdown.
    pub(super) fn open_model_picker(&mut self) -> String {
        // A provider somebody switched off has no models to offer (lote 163).
        // Its list would be a full picker of choices that every turn refuses,
        // so the answer is the sentence that says what is off — the same one a
        // send gets — and no modal at all.
        if let Some(provider) = self.disabled_turn_provider() {
            return blazer_common::llm::disabled_provider_message(&provider);
        }
        match self.resolved_connection_mode_snapshot().as_str() {
            "server" => {
                let server_url = self.resolved_server_url_snapshot();
                // The session's provider, not the server's default: the list
                // being picked from is the one the next turn will name.
                let provider_id = self.session_model_pair().1.or_else(|| {
                    self.server_backend_state
                        .as_ref()
                        .map(|state| state.active_provider_id.clone())
                });
                let Some(provider_id) = provider_id else {
                    return i18n::t_simple(&self.lang, "model-picker-no-active-provider").to_string();
                };
                // What this process already knows about that provider's list.
                // Opening the picker with it is instant, and the round trip
                // that refreshes it runs behind: `/model` used to sit on
                // «Consultando los modelos de chatgpt en el servidor…» while
                // the server asked the provider, every single time (03-12).
                if let Some(provider) = self
                    .server_backend_state
                    .as_ref()
                    .and_then(|state| state.providers.iter().find(|p| p.id == provider_id))
                    .filter(|provider| !provider.models.is_empty())
                {
                    let kind = provider_kind_label(&provider.provider).to_string();
                    let models = provider.models.clone();
                    let title = i18n::t(
                        &self.lang,
                        "model-picker-server-models-title",
                        &[("provider", &kind)],
                    )
                    .to_string();
                    let subtitle = i18n::t(
                        &self.lang,
                        "model-picker-server-subtitle-cached",
                        &[
                            ("url", &self.resolved_server_url_snapshot()),
                            ("provider", &kind),
                        ],
                    )
                    .to_string();
                    let current = self.session_model_pair().0.or_else(|| {
                        self.server_backend_state
                            .as_ref()
                            .and_then(|state| state.active_model.clone())
                    });
                    // Read before the modal takes it: the notice of a failed
                    // refresh names the list it is about.
                    let refresh_title = title.clone();
                    let message =
                        self.open_model_picker_modal(title, subtitle, models, current);
                    let refreshed_provider = provider_id.clone();
                    let refresh_url = server_url.clone();
                    let lang = self.lang.clone();
                    self.spawn_selector(async move {
                        match Self::refresh_server_backend_models(&refresh_url, &refreshed_provider)
                            .await
                        {
                            Ok(state) => SelectorOutcome::ServerModelPickerRefreshed {
                                state,
                                provider_id: refreshed_provider,
                            },
                            // The picker keeps the list it opened with, and the
                            // person is told that is what it is: a cached list
                            // that could not be renewed is not a list that is
                            // right (03-12).
                            Err(error) => SelectorOutcome::Settled {
                                state: None,
                                remember_selection: false,
                                close_modal: false,
                                message: i18n::t(
                                    &lang,
                                    "model-picker-refresh-error",
                                    &[("msg", &refresh_title), ("error", &error)],
                                )
                                .to_string(),
                            },
                        }
                    });
                    return message;
                }
                let lang = self.lang.clone();
                let announced = provider_id.clone();
                self.spawn_selector(async move {
                    // Two round trips, and the second one only when the first
                    // failed: refreshing the provider's list is the direct
                    // question, reading the cached state is the fallback. Both
                    // refusals are worth naming — the second alone reads as
                    // "the server is gone" when what happened is "the provider
                    // refused and then the state did too".
                    let result =
                        match Self::refresh_server_backend_models(&server_url, &provider_id).await {
                            Ok(state) => Ok(state),
                            Err(refused) => {
                                Self::fetch_server_backend_state_async(&server_url)
                                    .await
                                    .map_err(|read| (refused, read))
                            }
                        };
                    match result {
                        Ok(state) => SelectorOutcome::ServerModelPicker { state, provider_id },
                        Err((refused, read)) => SelectorOutcome::Settled {
                            state: None,
                            remember_selection: false,
                            close_modal: false,
                            message: i18n::t(
                                &lang,
                                "model-picker-server-read-error",
                                &[("error", &read), ("error2", &refused)],
                            )
                            .to_string(),
                        },
                    }
                });
                i18n::t(
                    &self.lang,
                    "model-picker-server-fetching",
                    &[("provider", &announced)],
                )
                .to_string()
            }
            _ => {
                let base_dir = Self::client_config_path_for_write()
                    .ok()
                    .and_then(|path| path.parent().map(|dir| dir.to_path_buf()));
                match Self::model_picker_provider_config_for(
                    &self.session_connection_snapshot(),
                    base_dir.as_deref(),
                ) {
                    Some(provider_config) => {
                        let title =
                            i18n::t_simple(&self.lang, "model-picker-direct-title").to_string();
                        let base_url = provider_config.base_url.clone();
                        let current = provider_config.model_name.clone();
                        let lang = self.lang.clone();
                        let announced = base_url.clone();
                        self.spawn_selector(async move {
                            match fetch_openai_compat_model_listing(&provider_config).await {
                                Ok(listing) => {
                                    let models = Self::models_with_declared_variants(
                                        &base_url,
                                        listing.models.clone(),
                                        &load_direct_provider_catalog_shared(
                                            std::env::current_dir().ok().as_deref(),
                                        ),
                                    );
                                    SelectorOutcome::DirectModelPicker {
                                        title,
                                        subtitle: base_url.clone(),
                                        models,
                                        current,
                                        endpoint: base_url,
                                        listing,
                                    }
                                }
                                Err(error) => SelectorOutcome::Settled {
                                    state: None,
                                    remember_selection: false,
                                    close_modal: false,
                                    message: i18n::t(
                                        &lang,
                                        "model-picker-fetch-models-error",
                                        &[("error", &error)],
                                    )
                                    .to_string(),
                                },
                            }
                        });
                        i18n::t(
                            &self.lang,
                            "model-picker-direct-fetching",
                            &[("url", &announced)],
                        )
                        .to_string()
                    }
                    None => i18n::t(
                        &self.lang,
                        "model-picker-configure-provider-first",
                        &[(
                            "error",
                            &i18n::t_simple(&self.lang, "llm-config-hint-detail").to_string(),
                        )],
                    )
                    .to_string(),
                }
            }
        }
    }

    pub(super) fn move_model_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        // In the effort step the same two arrows walk the ladder.
        if let Some(step) = modal.effort.as_mut() {
            if step.options.is_empty() {
                return true;
            }
            let len = step.options.len() as isize;
            step.selected = (step.selected as isize + delta).clamp(0, len - 1) as usize;
            return true;
        }
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        let next = (current + delta).clamp(0, len - 1) as usize;
        modal.selected = next;
        true
    }

    /// Ctrl+Backspace in the model picker's filter. It used to claim the key
    /// and delete nothing.
    pub(super) fn update_model_picker_filter_word(&mut self, _backspace: bool) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.effort.is_some() {
            return true;
        }
        if edit_filter(&mut modal.filter, FilterEdit::DeleteWord) {
            Self::refilter_model_picker(modal);
            show_first_match(&mut modal.selected, &mut modal.scroll);
        }
        true
    }

    pub(super) async fn confirm_model_picker(&mut self) -> bool {
        let Some(AppModal::ModelPicker(_)) = self.modal.as_ref() else {
            return false;
        };
        // Second step (lote 191, decision 7): the model is already the
        // session's, so this Enter is about its effort and closes the selector.
        if matches!(
            self.modal.as_ref(),
            Some(AppModal::ModelPicker(modal)) if modal.effort.is_some()
        ) {
            return self.apply_model_picker_effort();
        }
        // Borrowed by a `/models` row: the choice fills that row and comes
        // back, instead of switching the session's active model.
        let task_row = matches!(
            self.modal.as_ref(),
            Some(AppModal::ModelPicker(modal)) if modal.target == PickerTarget::TaskRow
        );
        if task_row {
            let Some(model) = self.current_model_picker_model() else {
                self.push_system_message(i18n::t_simple(
                    &self.lang,
                    "model-picker-no-matching-models",
                ));
                return true;
            };
            let Some(row) = self.task_picker_row else {
                return false;
            };
            let provider = self
                .task_picker_provider
                .clone()
                .filter(|provider| provider != "(heredado)");
            return self.finish_task_row(row, provider.as_deref(), Some(&model));
        }
        let Some(model) = self.current_model_picker_model() else {
            self.push_system_message(i18n::t_simple(
                &self.lang,
                "model-picker-no-matching-models",
            ));
            return true;
        };

        let message = self.set_model_for_current_connection(&model);

        // Opencode-style follow-up: right after picking a model, ask for that
        // model's reasoning effort instead of leaving it as a separate `/effort`.
        //
        // This used to be server-mode only, on the grounds that a direct
        // `[connection]` is "one static endpoint pointed at one model". That is
        // not true: the direct provider catalog lists many models and resolves
        // effort through the per-model `model_reasoning_efforts` map, falling
        // back to the flat field only when unset. So switching models in direct
        // mode silently carried the previous model's effort — and an effort the
        // new model rejects is not cosmetic (DeepSeek 400s on an explicit
        // "none"; MiniMax cannot disable thinking at all).
        //
        // In server mode this waited for the server's own active model to become
        // the chosen one. `/model` no longer moves it — it writes the SESSION's
        // pair — so the wait only ever ended when the two happened to agree, and
        // every other switch landed back on the chat with no effort prompt
        // (2026-12-03). The pair is written and persisted above, so there is
        // nothing to wait for; a refused change never reaches here with the model
        // in place, and is skipped below.
        let (provider_id, active_model) = self.active_provider_and_model();
        if active_model != model {
            // A refused change is not a model: its own error says why, and
            // there is no ladder to ask about. The selector closes as it did.
            self.push_system_message(message);
            self.close_modal();
            return true;
        }
        // Encargo 270 (4): an applied change is not said per step. The flow
        // says ONE line when its last modal closes, with the pair and effort
        // actually in force; this step's own line is held back.
        self.picker_flow_changed = true;

        // Since lote 191 (decision 7) the ladder is the picker's own second
        // page: the model is marked, its effort is chosen with the same keys,
        // and no selector closes so another can open.
        let ladder = self.effort_ladder_for(&provider_id, &model);
        // One row is «Default» and nothing else — MiniMax, or any model nobody
        // describes. A page holding a single «Auto» asks nothing, so the
        // selector closes instead of teaching a key that changes nothing.
        if ladder.options.len() < 2 {
            self.close_modal();
            return true;
        }
        if let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() {
            modal.effort = Some(ModelPickerEffortStep {
                provider_id,
                model,
                subtitle: ladder.subtitle,
                options: ladder.options,
                selected: ladder.selected,
            });
            modal.scroll = 0;
        }
        true
    }

    /// Enter (or a click) in the picker's effort step: the level becomes the
    /// pair's and the selector closes.
    ///
    /// The level is written by the same function `/effort` uses, so a level
    /// chosen here reads and reports exactly like one chosen by the order.
    /// Encargo 270 (4): the level is applied BEFORE the selector closes,
    /// because the flow's closing line reads the effort in force and must
    /// see the new one; the setter's own words are kept only when the level
    /// did not take, so a save failure is not swallowed by that line.
    fn apply_model_picker_effort(&mut self) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_ref() else {
            return false;
        };
        let Some(step) = modal.effort.as_ref() else {
            return false;
        };
        let Some(option) = step.options.get(step.selected) else {
            return false;
        };
        let value = option.value.clone();
        let message = self.set_reasoning_effort_for_current_connection(value.as_deref());
        if !self.effort_took(value.as_deref()) {
            self.push_system_message(message);
        }
        self.close_modal();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A provider can be added with no model, and one that has just been added
    /// has no list to show yet. The selector says that in the words the task
    /// asked for — «sin modelos todavía: refresca» / «No models yet: refresh» —
    /// and does not open an empty modal with nothing to pick.
    #[test]
    fn an_empty_model_list_says_so_and_asks_for_a_refresh() {
        assert_eq!(
            i18n::t_simple(&i18n::lang_es(), "model-picker-no-models"),
            "sin modelos todavía: refresca"
        );
        assert_eq!(
            i18n::t_simple(&i18n::lang_en(), "model-picker-no-models"),
            "No models yet: refresh"
        );

        let mut app = App::default();
        app.lang = i18n::lang_es();
        let message = app.open_model_picker_modal("Modelos", "http://x:8081/v1", Vec::new(), None);
        assert_eq!(message, "sin modelos todavía: refresca");
        assert!(
            app.modal.is_none(),
            "an empty list opens no picker: there is nothing to pick"
        );
    }

    /// `/model` is how the first model of a provider is picked, so the direct
    /// branch cannot need one to build the request: it reads the endpoint and
    /// the credential from the connection and asks `/models`, which names no
    /// model at all.
    #[test]
    fn the_model_picker_can_ask_a_provider_that_has_no_model_yet() {
        let connection = BlazerClientTomlConnection {
            mode: Some("direct".into()),
            provider: Some("fresh".into()),
            base_url: Some("http://192.168.1.50:8081/v1".into()),
            ..Default::default()
        };

        let config = App::model_picker_provider_config_for(&connection, None)
            .expect("a connection with an endpoint has models to ask for");
        assert_eq!(config.base_url, "http://192.168.1.50:8081/v1");
        assert_eq!(
            config.model_name, None,
            "no model is named, and certainly not an empty one"
        );

        // With a model it resolves to that model, as `/model` always did.
        let named = BlazerClientTomlConnection {
            model: Some("qwen3.6-35b".into()),
            ..connection
        };
        let config = App::model_picker_provider_config_for(&named, None)
            .expect("the same endpoint, now with a model");
        assert_eq!(config.model_name.as_deref(), Some("qwen3.6-35b"));
    }

    /// Lote 163: `/model` on a provider somebody switched off does not open a
    /// list of its models. Picking one would only set up a turn that is
    /// refused, so the answer is the sentence that says what is off and how to
    /// bring it back — not a picker full of choices that cannot be used.
    #[test]
    fn the_model_list_of_a_switched_off_provider_is_not_offered() {
        use crate::tui::test_env::{HomeGuard, ProvidersFileGuard};

        let _home = HomeGuard::new();
        let _providers = ProvidersFileGuard::with(
            r#"{"providers": [
                {"id": "lapsed", "baseUrl": "http://127.0.0.1:9/v1",
                 "models": ["m1"], "defaultModel": "m1", "enabled": false}
            ]}"#,
        );

        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("lapsed".into());
        app.connection_snapshot.base_url = Some("http://127.0.0.1:9/v1".into());
        app.connection_snapshot.model = Some("m1".into());
        let session = app.active_session_mut().expect("a default App has a session");
        session.provider_id = Some("lapsed".into());
        session.model = Some("m1".into());

        let announced = app.open_model_picker();

        assert!(
            app.modal.is_none(),
            "no picker for a provider that is off: {announced}"
        );
        assert!(
            announced.contains("Proveedor desactivado")
                && announced.contains("Provider disabled")
                && announced.contains("lapsed"),
            "the one bilingual sentence, naming the provider: {announced}"
        );
    }

    fn chatgpt_server_state() -> ServerBackendStateView {        serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local",
            "activeModel": "inkling-2-mini",
            "providers": [
                {
                    "id": "local",
                    "label": "Local",
                    "provider": "openai",
                    "baseUrl": "http://local",
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"]
                },
                {
                    "id": "chatgpt",
                    "label": "ChatGPT (suscripción)",
                    "provider": "openai",
                    "baseUrl": "https://chatgpt.com/backend-api/codex",
                    "activeModel": "gpt-6.2-sol",
                    "models": ["gpt-6.1-terra", "gpt-6.2-sol"]
                }
            ]
        }))
        .unwrap()
    }

    /// Lote 239: a card made on the web is picked here by the same name.
    #[test]
    fn a_card_of_the_server_shows_the_name_it_was_given() {
        let mut app = server_app_with_known_models();
        let card = "inkling-2-mini+breve".to_string();
        let state = app.server_backend_state.as_mut().unwrap();
        state.providers[0].models.push(card.clone());
        state.providers[0].model_variants = serde_json::from_value(serde_json::json!({
            "inkling-2-mini+breve": { "model": "inkling-2-mini", "label": "Inkling breve" }
        }))
        .unwrap();

        assert_eq!(
            app.catalog_model_labels(&[card.clone()]),
            vec![Some("Inkling breve".to_string())]
        );
        app.connection_snapshot.mode = Some("direct".into());
        assert_eq!(
            app.catalog_model_labels(&[card]),
            vec![None],
            "a server out of use names nothing"
        );
    }

    fn server_app_with_known_models() -> App {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:1".into());
        app.server_backend_state = Some(chatgpt_server_state());
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .expect("the session takes the pair");
        app
    }

    /// An app in server mode that knows nothing yet: the cold branch, where the
    /// picker has to ask before it can open.
    fn server_app_without_known_models() -> App {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        // Refuses the connection at once: both round trips fail without a
        // network, which is what this test is about.
        app.connection_snapshot.server_url = Some("http://127.0.0.1:1".into());
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .expect("the session takes the pair");
        app
    }

    fn system_notices(app: &App) -> String {
        app.active_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .filter(|message| matches!(message.role, MessageRole::System))
                    .map(|message| message.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    /// Drain what the selector asked until it has answered (or time is up).
    async fn settle_selectors(app: &mut App) {
        for _ in 0..300 {
            if app.poll_selector_inbox() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// The list opens at once with what was cached, and the refresh behind it
    /// can fail — until now that was swallowed: the picker said "lista
    /// cacheada" and nothing said the refresh had not happened (03-12). The
    /// claves `model-picker-refresh-error` and `model-picker-server-read-error`
    /// had been in the `.ftl` without a single use since `ba0aef61`.
    #[tokio::test]
    async fn a_refresh_that_fails_says_the_list_is_the_one_it_had() {
        let mut app = server_app_with_known_models();
        app.open_model_picker();
        settle_selectors(&mut app).await;

        // The picker stays open with the list it opened with, and the filter
        // (none yet) is still its own business.
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker must not close because a refresh failed");
        };
        assert!(
            modal.subtitle.contains("lista cacheada"),
            "the subtitle still says what the list is: {}",
            modal.subtitle
        );
        let title = modal.title.clone();
        let notices = system_notices(&app);
        assert!(
            notices.contains("No se pudieron refrescar modelos ahora mismo"),
            "the failed refresh is said out loud: {notices}"
        );
        assert!(
            notices.contains(&title),
            "and it names the same list the picker shows ({title}): {notices}"
        );
    }

    /// The cold branch: no cached list, so the picker asks — and when both the
    /// refresh and the fallback read fail, the sentence names both. Only the
    /// second one used to be shown, which read as "the server is gone".
    #[tokio::test]
    async fn a_server_that_cannot_be_read_names_both_refusals() {
        let mut app = server_app_without_known_models();
        let announced = app.open_model_picker();
        assert!(
            announced.contains("Consultando los modelos"),
            "the cold branch says it is asking: {announced}"
        );
        settle_selectors(&mut app).await;

        assert!(
            app.modal.is_none(),
            "there is no list to open, so no picker"
        );
        let notices = system_notices(&app);
        assert!(
            notices.contains("No se pudieron leer los modelos del server"),
            "the read that failed is named: {notices}"
        );
        assert!(
            notices.contains("refresh también falló"),
            "and so is the refresh before it: {notices}"
        );
    }

    /// 03-12: `/model` se quedaba en «Consultando los modelos de chatgpt en el
    /// servidor…» y el selector no aparecía hasta que el servidor terminaba de
    /// preguntarle al proveedor. Con la lista que ya se conoce, el selector se
    /// abre al momento y el refresco va detrás.
    ///
    /// Lo que se afirma es **el orden**, no el reloj (lote 136). Un tope de
    /// 500 ms medía el trabajo local —la búsqueda de etiquetas en el catálogo:
    /// 12–20 ms con la caché caliente, 275 ms si la caché compartida del
    /// proceso se había vaciado— y encima lo que la máquina tardara en devolver
    /// el hilo: con dos copias de la suite a la vez llegó a 1,09 s sin que la
    /// red tuviera nada que ver. Un reloj ahí mide la máquina, no la promesa.
    ///
    /// La promesa es que el refresco no se espera: si se esperara, su resultado
    /// ya estaría en la bandeja de los selectores al volver de
    /// `open_model_picker`, porque para que la otra tarea avanzara esta habría
    /// tenido que ceder el turno (el runtime de esta prueba es de un solo hilo).
    #[tokio::test]
    async fn the_model_picker_opens_at_once_with_the_list_it_already_has() {
        let mut app = server_app_with_known_models();
        let message = app.open_model_picker();
        let (models, subtitle) = match app.modal.as_ref() {
            Some(AppModal::ModelPicker(modal)) => {
                (modal.all_models.clone(), modal.subtitle.clone())
            }
            _ => panic!("the picker is open with what was cached: {message}"),
        };
        assert_eq!(
            models,
            vec!["gpt-6.1-terra".to_string(), "gpt-6.2-sol".to_string()]
        );
        assert!(
            subtitle.contains("lista cacheada"),
            "and says the list is the one it had: {subtitle}"
        );
        assert!(
            !app.poll_selector_inbox(),
            "the picker opened before the refresh: nothing from the server can have landed yet"
        );
    }

    /// El refresco que llega detrás no puede llevarse el selector: el filtro que
    /// la persona está escribiendo y el modelo que tenía bajo el cursor siguen
    /// donde estaban, y la lista nueva aparece.
    #[tokio::test]
    async fn a_refresh_that_lands_behind_keeps_the_open_picker_and_its_filter() {
        let mut app = server_app_with_known_models();
        app.open_model_picker();
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_mut() else {
            panic!("the picker is open");
        };
        modal.filter = "terra".to_string();
        App::refilter_model_picker(modal);

        let mut refreshed = chatgpt_server_state();
        if let Some(provider) = refreshed
            .providers
            .iter_mut()
            .find(|provider| provider.id == "chatgpt")
        {
            provider.models = vec![
                "gpt-6.1-terra".to_string(),
                "gpt-6.2-sol".to_string(),
                "gpt-6.3-luna".to_string(),
            ];
        }
        app.settle_selector_outcome(SelectorOutcome::ServerModelPickerRefreshed {
            state: refreshed,
            provider_id: "chatgpt".to_string(),
        });

        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("the refresh must not close the picker");
        };
        assert_eq!(modal.filter, "terra", "the filter survives the refresh");
        assert!(
            modal.all_models.contains(&"gpt-6.3-luna".to_string()),
            "the new list lands: {:?}",
            modal.all_models
        );
        assert_eq!(
            modal
                .filtered_indices
                .get(modal.selected)
                .and_then(|index| modal.all_models.get(*index))
                .map(String::as_str),
            Some("gpt-6.1-terra"),
            "and the cursor stays on what was being looked at"
        );
    }

    /// No endpoint anywhere is still the actionable answer, not a panic.
    #[test]
    fn without_an_endpoint_the_model_picker_still_says_to_configure_one() {
        let connection = BlazerClientTomlConnection {
            mode: Some("direct".into()),
            provider: Some("fresh".into()),
            ..Default::default()
        };
        assert!(App::model_picker_provider_config_for(&connection, None).is_none());
    }

    /// Right after picking a model the TUI asks for that model's reasoning
    /// effort. In server mode that question used to wait until the SERVER's
    /// active model became the chosen one — and `/model` no longer moves it, so
    /// the wait ended only when the two happened to agree. Every other switch
    /// landed back on the chat with no effort prompt (2026-12-03).
    #[tokio::test]
    async fn picking_a_model_on_the_server_asks_for_its_effort() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        // The server stays on `server-model`; the session is what moves.
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "server-model",
                "providers": [{
                    "id": "local",
                    "label": "Local",
                    "provider": "openai",
                    "baseUrl": "http://local",
                    "activeModel": "server-model",
                    "models": ["server-model", "inkling-2-mini"],
                    "modelEffortValues": {"inkling-2-mini": ["low", "max"]}
                }]
            }))
            .unwrap(),
        );
        app.set_focused_session_pair(Some("local".into()), Some("server-model".into()))
            .unwrap();
        app.open_model_picker_modal(
            "Modelos",
            "local",
            vec!["server-model".into(), "inkling-2-mini".into()],
            Some("inkling-2-mini".into()),
        );

        assert!(app.confirm_model_picker().await);

        assert_eq!(
            app.session_model_pair().0.as_deref(),
            Some("inkling-2-mini"),
            "the session moved and the server did not"
        );
        // The ladder is the picker's own second step (lote 191): the model is
        // applied and the person chooses its effort without the selector
        // closing and another one opening.
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker stays open for its effort step");
        };
        let step = modal
            .effort
            .as_ref()
            .expect("choosing a model shows its ladder next");
        let values: Vec<Option<&str>> = step.options.iter().map(|o| o.value.as_deref()).collect();
        assert_eq!(values, vec![None, Some("low"), Some("max")]);
        assert_eq!(step.model, "inkling-2-mini");
    }

    /// The effort prompt follows the model in server mode too, on the
    /// subscription that the maintainer saw it fail on (audit of 03-12).
    ///
    /// 22-09 (223b1dff) `/model` still moved the server's active model, so the
    /// gate — «the server confirmed the switch» — was true one line later and
    /// the effort picker opened. Since 8492a4fb (15-11) `/model` writes the
    /// SESSION's pair instead and never touches the server's, so the wait only
    /// ended when the two happened to agree.
    #[tokio::test]
    async fn picking_a_chatgpt_model_in_server_mode_asks_for_the_effort_next() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "chatgpt",
                "activeProviderLabel": "ChatGPT (suscripción)",
                "activeModel": "gpt-6-luna",
                "providers": [{
                    "id": "chatgpt",
                    "label": "ChatGPT (suscripción)",
                    "provider": "chatgpt",
                    "baseUrl": "https://chatgpt.com/backend-api/codex/responses",
                    "activeModel": "gpt-6-luna",
                    "models": ["gpt-6-luna", "gpt-6.2-sol"]
                }]
            }))
            .unwrap(),
        );
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6-luna".into()))
            .expect("the session's pair");
        app.open_model_picker_modal(
            "Modelos",
            "chatgpt",
            vec!["gpt-6-luna".into(), "gpt-6.2-sol".into()],
            Some("gpt-6-luna".into()),
        );
        assert!(
            app.move_model_picker_selection(1),
            "the second model is the one being picked"
        );

        app.confirm_model_picker().await;

        assert!(
            matches!(
                app.modal.as_ref(),
                Some(AppModal::ModelPicker(modal)) if modal.effort.is_some()
            ),
            "picking a model must ask for its effort next, not drop the person back in the chat"
        );
    }

    /// The effort step keeps the keyboard the picker already had: ↑↓ walk the
    /// ladder, Enter applies the level and closes, Esc steps back to the model
    /// list with the model still applied (lote 191).
    #[tokio::test]
    async fn the_effort_step_applies_the_level_and_esc_goes_back_to_the_models() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "server-model",
                "providers": [{
                    "id": "local",
                    "label": "Local",
                    "provider": "openai",
                    "baseUrl": "http://local",
                    "activeModel": "server-model",
                    "models": ["server-model", "inkling-2-mini"],
                    "modelEffortValues": {"inkling-2-mini": ["low", "max"]}
                }]
            }))
            .unwrap(),
        );
        app.set_focused_session_pair(Some("local".into()), Some("server-model".into()))
            .unwrap();
        app.open_model_picker_modal(
            "Modelos",
            "local",
            vec!["server-model".into(), "inkling-2-mini".into()],
            Some("inkling-2-mini".into()),
        );
        app.confirm_model_picker().await;

        // Esc drops the step and leaves the picker open, on the models again.
        app.close_modal_from_the_key();
        assert!(
            matches!(app.modal.as_ref(), Some(AppModal::ModelPicker(modal)) if modal.effort.is_none()),
            "Esc steps back to the list instead of closing the picker"
        );

        // Enter on the model applies it again (same model, no new notice) and
        // the step comes back; then the level is what closes it.
        app.confirm_model_picker().await;
        assert!(
            matches!(app.modal.as_ref(), Some(AppModal::ModelPicker(modal)) if modal.effort.is_some()),
            "the ladder is back"
        );
        assert!(
            app.move_model_picker_selection(2),
            "the arrows walk the ladder"
        );
        let enter = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Enter);
        assert!(app.handle_modal_enter(enter).await);

        assert!(app.modal.is_none(), "choosing the level closes the picker");
        assert_eq!(
            app.connection_snapshot.reasoning_effort.as_deref(),
            Some("max"),
            "and the level is the one written for the pair"
        );
    }

    /// A llama-server serves one id and keeps the LoRA switched off, so the
    /// live list can never name the variant. The picker still offers it,
    /// because the endpoint's own entry declares it.
    #[test]
    fn a_direct_picker_offers_the_variants_the_entry_declares() {
        let entry: blazer_common::llm::DirectProviderCatalogEntry = serde_json::from_value(
            serde_json::json!({
                "id": "local",
                "baseUrl": "http://model-box:8081/v1",
                "models": ["qwen4-35b-a3b"],
                "modelVariants": {
                    "qwen4-35b-a3b+lora": {
                        "model": "qwen4-35b-a3b",
                        "label": "Qwen4 + LoRA Blazer",
                        "body": { "lora": [{ "id": 0, "scale": 1.0 }] }
                    }
                }
            }),
        )
        .unwrap();

        // The endpoint answers with its own id; the trailing `/v1` and the
        // slash a person may write are not part of the match.
        let offered = App::models_with_declared_variants(
            "http://model-box:8081",
            vec!["qwen4-35b-a3b".into()],
            std::slice::from_ref(&entry),
        );
        assert_eq!(
            offered,
            vec!["qwen4-35b-a3b".to_string(), "qwen4-35b-a3b+lora".to_string()]
        );

        // An endpoint nothing declares keeps exactly the list it served.
        let untouched = App::models_with_declared_variants(
            "http://somewhere-else:1234",
            vec!["m".into()],
            std::slice::from_ref(&entry),
        );
        assert_eq!(untouched, vec!["m".to_string()]);
    }

    // ------------------------------------------------------------------
    // What the provider declares about its own models (lote 190)
    // ------------------------------------------------------------------

    /// The model this lot is about: served by OpenRouter, described by
    /// OpenRouter's own `/models`, and unknown to the baked catalogue.
    const EMBER: &str = "meta/muse-ember-1.1:free";

    /// OpenRouter's answer, shortened: what the endpoint says it takes and what
    /// its models can do, next to a model with nothing declared at all.
    const OPENROUTER_MODELS: &str = r#"{
        "data": [
            {
                "id": "meta/muse-ember-1.1:free",
                "context_length": 262144,
                "architecture": {
                    "input_modalities": ["text", "image", "audio", "video"],
                    "output_modalities": ["text"]
                },
                "supported_parameters": ["tools", "reasoning", "reasoning_effort"]
            },
            { "id": "texto/plano-1", "context_length": 4096 }
        ]
    }"#;

    /// One stand-in provider on a local port: `/v1/models` answers with
    /// `models`, `/v1/chat/completions` records the body it was sent and
    /// answers one token. No real service is dialed — the assignment forbids
    /// it, and nothing here needs one.
    struct FakeProvider {
        url: String,
        bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    }

    impl FakeProvider {
        fn start(models: &'static str) -> Self {
            use std::io::Write;

            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
            let url = format!("http://{}", listener.local_addr().unwrap());
            let bodies: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
                std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = std::sync::Arc::clone(&bodies);
            std::thread::spawn(move || {
                while let Ok((mut stream, _)) = listener.accept() {
                    let Some((path, body)) = read_request(&mut stream) else {
                        continue;
                    };
                    let (content_type, answer) = if path.ends_with("/models") {
                        ("application/json", models.to_string())
                    } else if path.ends_with("/chat/completions") {
                        if let Ok(body) = serde_json::from_str::<serde_json::Value>(&body) {
                            recorded.lock().unwrap().push(body);
                        }
                        (
                            "text/event-stream",
                            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"vale\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                                .to_string(),
                        )
                    } else {
                        ("application/json", "{}".to_string())
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                        answer.len()
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
            Self { url, bodies }
        }

        /// Every completion body it was sent, in order.
        fn completion_bodies(&self) -> Vec<serde_json::Value> {
            self.bodies.lock().unwrap().clone()
        }
    }

    fn read_request(stream: &mut std::net::TcpStream) -> Option<(String, String)> {
        use std::io::Read;

        let mut buffer = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
        let mut lines = head.lines();
        let path = lines
            .next()?
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_string();
        let mut content_length = 0usize;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = buffer[header_end..].to_vec();
        while body.len() < content_length {
            let read = stream.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read]);
        }
        Some((path, String::from_utf8_lossy(&body).to_string()))
    }

    /// A `client.toml` of this test's own, so the refresh writes into a temp file
    /// and a `[connection]` can be read back the way a restart would read it.
    struct ConfigFile {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        _guard: crate::tui::config_paths::test_override::Guard,
    }

    impl ConfigFile {
        fn with_ember_connection(endpoint: &str) -> Self {
            let dir = tempfile::TempDir::new().expect("temp dir");
            let path = dir.path().join("blazer-client.toml");
            std::fs::write(
                &path,
                format!(
                    "[connection]\nmode = \"direct\"\nprovider = \"openrouter\"\nbase_url = \"{endpoint}/v1\"\nmodel = \"{EMBER}\"\napi_key = \"clave-de-prueba\"\n"
                ),
            )
            .expect("write client.toml");
            let guard = crate::tui::config_paths::test_override::override_client_config_path(
                path.clone(),
            );
            Self {
                _dir: dir,
                path,
                _guard: guard,
            }
        }

        fn connection(&self) -> BlazerClientTomlConnection {
            App::connection_snapshot_at(&self.path)
        }

        /// What the file says the model takes, read as the file says it: the
        /// store the next start reads, without going through the struct that
        /// this lot adds the field to.
        fn stored_input_modalities(&self, model: &str) -> Option<Vec<String>> {
            let text = std::fs::read_to_string(&self.path).ok()?;
            let parsed: toml::Value = toml::from_str(&text).ok()?;
            parsed
                .get("connection")?
                .get("model_input_modalities")?
                .get(model)?
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|value| value.as_str().map(str::to_string))
                        .collect()
                })
        }
    }

    /// The catalogue really knows nothing about `EMBER`: without this the test
    /// would pass on the baked values and prove nothing.
    fn catalogue_describes(model: &str) -> bool {
        blazer_common::llm::load_direct_provider_catalog_shared(None)
            .iter()
            .any(|entry| {
                entry.models.iter().any(|known| known == model)
                    || entry.model_input_modalities.contains_key(model)
                    || entry.model_tool_call.contains_key(model)
            })
    }

    /// The rows a frame painted, one string per terminal row: the buffer is a
    /// flat list of cells, and a substring of it is not a row.
    fn painted_rows(
        terminal: &ratatui::Terminal<ratatui::backend::TestBackend>,
        width: usize,
    ) -> Vec<String> {
        let cells: Vec<String> = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol().to_string())
            .collect();
        cells.chunks(width).map(|row| row.concat()).collect()
    }

    /// The selector is where a person decides what to put a model through, so it
    /// has to say what the model can do: an endpoint that declares audio, video
    /// and tools used to look exactly like one that declares nothing, and the
    /// row said only the id (lote 190).
    ///
    /// Painted from the same two sources the turn reads — the catalogue and what
    /// the provider declared — so the row cannot promise a video the request
    /// will drop.
    #[test]
    fn the_selector_paints_what_the_model_takes_and_can_do() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.startup_complete = true;
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("openrouter".into());
        app.connection_snapshot.base_url = Some("http://127.0.0.1:9/v1".into());
        app.connection_snapshot.model = Some(EMBER.into());
        // What the refresh wrote down: the endpoint's own words.
        app.connection_snapshot.model_input_modalities.insert(
            EMBER.into(),
            ["text", "image", "audio", "video"].map(String::from).to_vec(),
        );
        app.connection_snapshot
            .model_tool_call
            .insert(EMBER.into(), true);
        app.connection_snapshot
            .model_reasoning_support
            .insert(EMBER.into(), true);

        app.open_model_picker_modal(
            "Modelos",
            "http://127.0.0.1:9/v1",
            vec![EMBER.to_string(), "texto/plano-1".to_string()],
            Some(EMBER.to_string()),
        );

        let backend = ratatui::backend::TestBackend::new(200, 30);
        let mut terminal = ratatui::Terminal::new(backend).expect("a terminal");
        terminal
            .draw(|frame| crate::tui::render::ui(frame, &mut app))
            .expect("a frame");
        let rows = painted_rows(&terminal, 200);
        let screen = rows.join("\n");

        // The picker splits the id at its namespace, so the row is found by the
        // model's own name beside the namespace — the top bar names the model
        // too, without one.
        let row = rows
            .iter()
            .find(|line| line.contains("muse-ember-1.1:free") && line.contains("meta"))
            .unwrap_or_else(|| panic!("the model is not on screen:\n{screen}"));
        for word in ["Visión", "Audio", "Vídeo", "Herramientas", "Razonamiento"] {
            assert!(
                row.contains(word),
                "the row does not say «{word}»: {row:?}\n{screen}"
            );
        }
        // And a model nobody describes says nothing rather than «nothing». The
        // id is split at its namespace here too (`plano-1  texto`).
        let plain = rows
            .iter()
            .find(|line| line.contains("plano-1"))
            .unwrap_or_else(|| panic!("the second model is not on screen:\n{screen}"));
        assert!(
            !plain.contains("Vídeo") && !plain.contains("Herramientas"),
            "a model with no declaration promises nothing: {plain:?}"
        );
    }

    /// A terminal is not always 200 columns wide. At 120 the row still names the
    /// two things this lot is about — a video and a recording are what a model
    /// either takes or drops — and the reader of a clipped row is a rendering
    /// limit, not a missing fact.
    #[test]
    fn the_selector_says_audio_and_video_at_a_usual_width() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.startup_complete = true;
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("openrouter".into());
        app.connection_snapshot.base_url = Some("http://127.0.0.1:9/v1".into());
        app.connection_snapshot.model = Some(EMBER.into());
        app.connection_snapshot.model_input_modalities.insert(
            EMBER.into(),
            ["text", "image", "audio", "video"].map(String::from).to_vec(),
        );
        app.open_model_picker_modal(
            "Modelos",
            "http://127.0.0.1:9/v1",
            vec![EMBER.to_string()],
            Some(EMBER.to_string()),
        );

        let backend = ratatui::backend::TestBackend::new(120, 30);
        let mut terminal = ratatui::Terminal::new(backend).expect("a terminal");
        terminal
            .draw(|frame| crate::tui::render::ui(frame, &mut app))
            .expect("a frame");
        let rows = painted_rows(&terminal, 120);
        let row = rows
            .iter()
            .find(|line| line.contains("muse-ember-1.1:free") && line.contains("meta"))
            .unwrap_or_else(|| panic!("the model is not on screen:\n{}", rows.join("\n")));
        for word in ["Audio", "Vídeo"] {
            assert!(row.contains(word), "the row does not say «{word}»: {row:?}");
        }
    }

    /// What the refresh does to a provider's answer, without the process-wide
    /// `CODEX_LLM_*` ladder other tests move: the endpoint asked, the answer
    /// fetched, the outcome settled on the App (which writes it down).
    ///
    /// The one thing this skips is `active_provider_config_snapshot`, the
    /// resolution `refresh_declared_models` uses to find the endpoint — it
    /// reads those variables first, so it is not reproducible under a suite
    /// that writes them from other tests.
    async fn refresh_ember(app: &mut App, endpoint: &str) -> blazer_common::llm::ModelListing {
        let connection = app.connection_snapshot.clone();
        let fetch_config = blazer_common::llm::ProviderConfig {
            base_url: connection.base_url.clone().expect("the endpoint"),
            api_key: connection.api_key.clone(),
            ..Default::default()
        };
        let listing = blazer_common::llm::fetch_openai_compat_model_listing(&fetch_config)
            .await
            .expect("the stand-in answers /models");
        app.settle_selector_outcome(SelectorOutcome::DirectDeclaredModels {
            endpoint: endpoint.to_string(),
            listing: listing.clone(),
        });
        listing
    }

    /// The provider config this connection builds for the model, resolved
    /// without going through the environment (`resolved_direct_provider_config_for`
    /// is pure over its two arguments).
    fn config_for(
        connection: &BlazerClientTomlConnection,
    ) -> blazer_common::llm::ProviderConfig {
        let llm = ResolvedLlmConfig {
            endpoint: connection.base_url.clone().unwrap_or_default(),
            model: connection.model.clone().unwrap_or_default(),
            api_key: connection.api_key.clone(),
            reasoning_effort: None,
            preserve_reasoning: None,
        };
        App::resolved_direct_provider_config_for(connection, &llm)
    }

    /// Ember's case, 08-12: OpenRouter's `/models` says the model takes video,
    /// audio and images, and carries tools and reasoning — and the baked
    /// catalogue has never heard of it. The server has read that answer since
    /// `7efd91bd`; the direct TUI kept describing the model with the catalogue
    /// alone, so `video_supported` stayed `false` and a `.mp4` read with
    /// `read_file` reached the model as «the current model does not accept
    /// video» — a note instead of the file.
    ///
    /// This drives the refresh the TUI runs when it lands on a provider, then
    /// rebuilds the connection from the file the refresh wrote: what the next
    /// start (or the very next turn, for the connection this process adopts)
    /// sees.
    #[tokio::test]
    async fn the_direct_refresh_writes_down_what_the_provider_declares() {
        assert!(
            !catalogue_describes(EMBER),
            "the catalogue describes {EMBER}: this test would prove nothing"
        );
        let provider = FakeProvider::start(OPENROUTER_MODELS);
        let config_file = ConfigFile::with_ember_connection(&provider.url);

        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.connection_snapshot = config_file.connection();
        let endpoint = app.connection_snapshot.base_url.clone().expect("the endpoint");
        refresh_ember(&mut app, &endpoint).await;

        // The round trip wrote the windows down; then the facts it carried.
        let connection = config_file.connection();
        assert!(
            connection.model_context_sizes.contains_key(EMBER),
            "the refresh must still write the windows the endpoint declared"
        );
        assert_eq!(
            config_file.stored_input_modalities(EMBER),
            Some(["text", "image", "audio", "video"].map(String::from).to_vec()),
            "and what it declares the model takes"
        );
        assert!(
            app.connection_snapshot
                .model_input_modalities
                .contains_key(EMBER),
            "and this process already runs on it, without a restart"
        );

        let config = config_for(&connection);
        assert!(
            config.video_supported,
            "the endpoint says video: the video must travel, not become a note"
        );
        assert!(config.audio_supported, "and audio");
        assert!(config.vision_supported, "and images");
    }

    /// The same answer, all the way to the wire: a `.mp4` read with `read_file`
    /// goes out as a `video_url` part. Before the refresh — or for a model
    /// nothing describes — the request carries the note instead, which is what
    /// the person saw. Both halves are here so the pair cannot drift.
    #[tokio::test]
    async fn a_video_read_with_read_file_travels_as_video_url() {
        let provider = FakeProvider::start(OPENROUTER_MODELS);
        let config_file = ConfigFile::with_ember_connection(&provider.url);
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.connection_snapshot = config_file.connection();
        let endpoint = app.connection_snapshot.base_url.clone().expect("the endpoint");

        // The tool's own answer, lifted into an attachment exactly as the agent
        // loop does it.
        let dir = tempfile::TempDir::new().expect("temp dir");
        let clip = dir.path().join("clip.mp4");
        std::fs::write(&clip, b"ftyp").expect("write the clip");
        let read = blazer_core::tools::file::read_file(&serde_json::json!({
            "path": clip.display().to_string()
        }))
        .await
        .expect("read_file reads the clip");
        let (_, attachments) = blazer_core::agent::extract_tool_result_images(&read);
        assert_eq!(attachments.len(), 1, "read_file hands over the clip: {read}");

        let send = |config: blazer_common::llm::ProviderConfig| {
            let client = blazer_common::llm::create_provider(config);
            client.stream_completion(
                blazer_common::llm::ChatInput {
                    messages: vec![blazer_common::llm::ChatMessage::with_images(
                        "user",
                        "mira este vídeo",
                        attachments.clone(),
                    )],
                    ..Default::default()
                },
                tokio_util::sync::CancellationToken::new(),
            )
        };
        let next_body = |after: usize| {
            let provider = &provider;
            async move {
                let mut bodies = provider.completion_bodies();
                for _ in 0..300 {
                    if bodies.len() > after {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    bodies = provider.completion_bodies();
                }
                bodies
                    .get(after)
                    .cloned()
                    .unwrap_or_else(|| panic!("request {} never reached the endpoint", after + 1))
            }
        };

        // Nothing has been refreshed yet: the catalogue does not know the model
        // either, so the file cannot travel and the turn says why.
        let before = config_for(&config_file.connection());
        let _stream = send(before);
        let body = next_body(0).await;
        assert!(
            body.to_string().contains("does not accept video"),
            "with nobody describing the model the file is dropped, and said: {body}"
        );

        // Now the refresh the TUI runs on landing on a provider, out of the
        // connection this process adopts.
        refresh_ember(&mut app, &endpoint).await;
        let connection = app.connection_snapshot.clone();
        let after = config_for(&connection);
        let _stream = send(after);
        let body = next_body(1).await;
        let parts = body["messages"][0]["content"]
            .as_array()
            .unwrap_or_else(|| panic!("the turn carries media parts: {body}"));
        assert!(
            parts.iter().any(|part| part["type"] == "video_url"),
            "the clip travels as video_url: {body}"
        );
        assert!(
            !body.to_string().contains("does not accept video"),
            "and never as the note that drops the file: {body}"
        );
    }
}

/// Lote 195: each selector offers the models of its own kind.
#[cfg(test)]
mod reparto_por_tipo_tests {
    use super::*;

    /// A model that talks, one that paints, one that listens and one nobody
    /// describes. The chat picker offers the talker and the mystery model; the
    /// second one is marked «unknown type» instead of being hidden, because a
    /// model newer than every table probably chats.
    #[test]
    fn the_chat_picker_offers_chat_and_the_unknown_ones_and_says_the_count() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        let models = vec![
            "talker".to_string(),
            "painter".to_string(),
            "whisper".to_string(),
            "mystery".to_string(),
        ];
        app.open_model_picker_modal_of_kind(
            blazer_common::llm::ModelKind::Chat,
            None,
            "Modelos",
            "",
            models.clone(),
            None,
        );
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_mut() else {
            panic!("the picker did not open");
        };
        // The catalogue cannot describe these ids, so their kinds are stated
        // here: the same table `model_kinds_for` fills.
        modal.model_kinds = vec![
            Some(blazer_common::llm::ModelKind::Chat),
            Some(blazer_common::llm::ModelKind::Image),
            Some(blazer_common::llm::ModelKind::Transcription),
            None,
        ];
        App::refilter_model_picker(modal);

        assert_eq!(
            modal.filtered_indices,
            vec![0, 3],
            "chat and the unknown model, never the painter or the ear"
        );
        assert_eq!(modal.hidden_by_kind(), 2);
    }

    /// The painter is the image selector's business and nobody else's; the
    /// model nobody describes is offered by no selector but chat's.
    #[test]
    fn an_image_picker_offers_only_image_models() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.open_model_picker_modal_of_kind(
            blazer_common::llm::ModelKind::Image,
            None,
            "Pintar",
            "",
            vec!["talker".into(), "painter".into(), "mystery".into()],
            None,
        );
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_mut() else {
            panic!("the picker did not open");
        };
        modal.model_kinds = vec![
            Some(blazer_common::llm::ModelKind::Chat),
            Some(blazer_common::llm::ModelKind::Image),
            None,
        ];
        App::refilter_model_picker(modal);

        assert_eq!(modal.filtered_indices, vec![1]);
    }

    /// Ctrl+A is the way out: the whole list, and the count goes away with it.
    #[test]
    fn ctrl_a_offers_every_kind_and_going_back_hides_them_again() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.open_model_picker_modal_of_kind(
            blazer_common::llm::ModelKind::Chat,
            None,
            "Modelos",
            "",
            vec!["talker".into(), "painter".into(), "whisper".into()],
            None,
        );
        if let Some(AppModal::ModelPicker(modal)) = app.modal.as_mut() {
            modal.model_kinds = vec![
                Some(blazer_common::llm::ModelKind::Chat),
                Some(blazer_common::llm::ModelKind::Image),
                Some(blazer_common::llm::ModelKind::Transcription),
            ];
            App::refilter_model_picker(modal);
        }

        assert!(app.toggle_model_picker_kinds());
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker closed");
        };
        assert_eq!(modal.filtered_indices, vec![0, 1, 2]);
        assert_eq!(modal.hidden_by_kind(), 0, "nothing is hidden now");

        assert!(app.toggle_model_picker_kinds());
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker closed");
        };
        assert_eq!(modal.filtered_indices, vec![0]);
        assert_eq!(modal.hidden_by_kind(), 2);
    }

    /// The type a row shows, when `show_all` has to explain why it is there and
    /// when nobody describes a model (both languages).
    #[test]
    fn the_unknown_type_and_every_kind_have_a_word_in_both_languages() {
        for lang in [i18n::lang_es(), i18n::lang_en()] {
            for key in [
                "model-picker-kind-unknown",
                "model-kind-chat",
                "model-kind-image",
                "model-kind-video",
                "model-kind-speech",
                "model-kind-embedding",
                "model-kind-transcription",
                "model-picker-hidden-by-kind",
            ] {
                let count = "2".to_string();
                let said = i18n::t(&lang, key, &[("count", &count)]).to_string();
                assert!(
                    !said.starts_with("{missing") && !said.is_empty(),
                    "{key} in {lang:?}: {said}"
                );
            }
        }
    }

    /// The picker seed: the current model is highlighted only when the list
    /// this selector offers holds it. A chat picker whose session model is an
    /// image generator starts at the top instead of pointing at a hidden row.
    #[test]
    fn the_highlight_lands_on_the_current_model_only_when_it_is_offered() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.open_model_picker_modal_of_kind(
            blazer_common::llm::ModelKind::Chat,
            None,
            "Modelos",
            "",
            vec!["talker".into(), "painter".into()],
            Some("painter".into()),
        );
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_mut() else {
            panic!("the picker did not open");
        };
        modal.model_kinds = vec![
            Some(blazer_common::llm::ModelKind::Chat),
            Some(blazer_common::llm::ModelKind::Image),
        ];
        App::refilter_model_picker(modal);
        assert_eq!(modal.filtered_indices, vec![0], "only the talker");
        assert_eq!(modal.selected, 0, "a hidden model is not highlighted");
    }
}
