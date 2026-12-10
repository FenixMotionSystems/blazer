use super::list_filter::{edit_filter, show_first_match, FilterEdit};
use super::*;
use super::app_selector_inbox::SelectorOutcome;

use blazer_common::llm::{
    fetch_openai_compat_models_with_context, load_direct_provider_catalog_shared,
};

impl App {
    /// Human labels for a served model list, in the same order.
    ///
    /// Looked up across every catalog entry rather than a single provider:
    /// the picker is handed a list of ids with no provider attached, and an id
    /// like `k2p7` is unambiguous anyway. Anything the catalog does not carry
    /// stays `None` and shows as its id, which is the honest fallback.
    pub(super) fn catalog_model_labels(models: &[String]) -> Vec<Option<String>> {
        let cwd = std::env::current_dir().ok();
        let catalog = load_direct_provider_catalog_shared(cwd.as_deref());
        models
            .iter()
            .map(|model| {
                let model = model.trim();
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
        Some(self.open_model_picker_modal(
            title,
            subtitle,
            provider.models.clone(),
            current,
        ))
    }

    /// Write down the context sizes an endpoint declared, filling gaps only.
    ///
    /// A value the user set with `/context` is their decision and outranks
    /// this; only models we know nothing about get one.
    pub(super) fn record_declared_contexts(
        &self,
        contexts: &std::collections::BTreeMap<String, u32>,
    ) {
        if contexts.is_empty() {
            return;
        }
        // Snapshot-backed: "already declared for THIS process's model" — a
        // sibling TUI's writes to the same map must not be read as if they
        // were this process's own.
        let known = &self.connection_snapshot.model_context_sizes;
        for (model, window) in contexts {
            if known.contains_key(model) {
                continue;
            }
            let _ = Self::set_direct_model_context(model, Some(*window));
        }
    }

    /// Ask the active provider what contexts its models have, and write them
    /// down.
    ///
    /// Called when switching TO a provider, not only when browsing its models:
    /// otherwise the context stays unknown until the user happens to open the
    /// picker, and "abre `/model` una vez" is not something anybody should
    /// have to know. Best-effort — a provider that cannot be reached, or one
    /// that declares nothing, simply leaves the gap it already had.
    pub(super) fn refresh_declared_contexts(&mut self) {
        let Ok(config) = self.active_provider_config_snapshot() else {
            return;
        };
        // Fire and forget on the runtime: `/provider <id>` in direct mode waits
        // for this today, and the answer only fills gaps in a map.
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let known = self.connection_snapshot.model_context_sizes.clone();
        handle.spawn(async move {
            if let Ok((_, contexts)) = fetch_openai_compat_models_with_context(&config).await {
                for (model, window) in contexts {
                    if known.contains_key(&model) {
                        continue;
                    }
                    let _ = App::set_direct_model_context(&model, Some(window));
                }
            }
        });
    }

    pub(super) fn open_model_picker_modal(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        models: Vec<String>,
        current_model: Option<String>,
    ) -> String {
        if models.is_empty() {
            return i18n::t_simple(&self.lang, "model-picker-no-models").into();
        }

        let selected = current_model
            .as_ref()
            .and_then(|current| models.iter().position(|model| model == current))
            .unwrap_or(0);

        let model_labels = Self::catalog_model_labels(&models);
        self.modal = Some(AppModal::ModelPicker(ModelPickerModal {
            title: title.into(),
            subtitle: subtitle.into(),
            all_models: models.clone(),
            model_labels,
            filtered_indices: (0..models.len()).collect(),
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
            target: super::modals::PickerTarget::Active,
        }));
        self.modal_scroll = 0;
        // Nothing for the chat: the picker's own border already says how to
        // use it, and «Selector de modelos abierto…» on every `/model` was
        // noise in the conversation (lote 70). The choice says its outcome.
        String::new()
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
                            match fetch_openai_compat_models_with_context(&provider_config).await {
                                Ok((models, contexts)) => {
                                    let models = Self::models_with_declared_variants(
                                        &base_url,
                                        models,
                                        &load_direct_provider_catalog_shared(
                                            std::env::current_dir().ok().as_deref(),
                                        ),
                                    );
                                    SelectorOutcome::DirectModelPicker {
                                        title,
                                        subtitle: base_url,
                                        models,
                                        current,
                                        contexts,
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

        self.close_modal();
        let message = self.set_model_for_current_connection(&model);
        self.push_system_message(message);

        // Opencode-style follow-up: right after picking a model, prompt for that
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
        if active_model == model {
            let hint = self.open_effort_picker_for(&provider_id, &model);
            self.push_system_message(hint);
        }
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
        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("choosing a model must ask for its effort next");
        };
        let values: Vec<Option<&str>> = modal.options.iter().map(|o| o.value.as_deref()).collect();
        assert_eq!(values, vec![None, Some("low"), Some("max")]);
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
            matches!(app.modal.as_ref(), Some(AppModal::EffortPicker(_))),
            "picking a model must ask for its effort next, not drop the person back in the chat"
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
}
