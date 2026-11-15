use super::list_filter::{edit_filter, show_first_match, FilterEdit};
use super::*;

use blazer_common::llm::{fetch_openai_compat_models_with_context, load_direct_provider_catalog};

impl App {
    /// Human labels for a served model list, in the same order.
    ///
    /// Looked up across every catalog entry rather than a single provider:
    /// the picker is handed a list of ids with no provider attached, and an id
    /// like `k2p7` is unambiguous anyway. Anything the catalog does not carry
    /// stays `None` and shows as its id, which is the honest fallback.
    pub(super) fn catalog_model_labels(models: &[String]) -> Vec<Option<String>> {
        let cwd = std::env::current_dir().ok();
        let catalog = load_direct_provider_catalog(cwd.as_deref());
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
                        .filter(|label| !label.eq_ignore_ascii_case(model))
                })
            })
            .collect()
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
        let fetched = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current()
                .block_on(fetch_openai_compat_models_with_context(&config))
        });
        if let Ok((_, contexts)) = fetched {
            self.record_declared_contexts(&contexts);
        }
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
        i18n::t_simple(&self.lang, "model-picker-opened-hint").into()
    }

    pub(super) fn open_model_picker(&mut self) -> String {
        match self.resolved_connection_mode_snapshot().as_str() {
            "server" => {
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

                match active_provider_id {
                    Some(provider_id) => {
                        let refreshed =
                            Self::refresh_server_backend_models(&server_url, &provider_id);
                        let state = match refreshed {
                            Ok(state) => {
                                self.update_server_backend_cache(state.clone());
                                state
                            }
                            Err(refresh_error) => match self.refresh_server_backend_state() {
                                Ok(state) => {
                                    let picker_msg = if let Some(provider) = state
                                        .providers
                                        .iter()
                                        .find(|provider| provider.id == state.active_provider_id)
                                    {
                                        let kind =
                                            provider_kind_label(&provider.provider).to_string();
                                        let title = i18n::t(
                                            &self.lang,
                                            "model-picker-server-models-title",
                                            &[("provider", &kind)],
                                        )
                                        .to_string();
                                        let subtitle = i18n::t(
                                            &self.lang,
                                            "model-picker-server-subtitle-cached",
                                            &[("url", &server_url), ("provider", &kind)],
                                        )
                                        .to_string();
                                        self.open_model_picker_modal(
                                            title,
                                            subtitle,
                                            provider.models.clone(),
                                            state.active_model.clone(),
                                        )
                                    } else {
                                        i18n::t_simple(
                                            &self.lang,
                                            "model-picker-active-provider-not-found",
                                        )
                                        .to_string()
                                    };
                                    return i18n::t(
                                        &self.lang,
                                        "model-picker-refresh-error",
                                        &[("msg", &picker_msg), ("error", &refresh_error)],
                                    )
                                    .to_string();
                                }
                                Err(snapshot_error) => {
                                    return i18n::t(
                                        &self.lang,
                                        "model-picker-server-read-error",
                                        &[("error", &snapshot_error), ("error2", &refresh_error)],
                                    )
                                    .to_string()
                                }
                            },
                        };

                        if let Some(provider) = state
                            .providers
                            .iter()
                            .find(|provider| provider.id == state.active_provider_id)
                        {
                            let kind = provider_kind_label(&provider.provider).to_string();
                            self.open_model_picker_modal(
                                i18n::t(
                                    &self.lang,
                                    "model-picker-server-models-title",
                                    &[("provider", &kind)],
                                )
                                .to_string(),
                                i18n::t(
                                    &self.lang,
                                    "model-picker-server-subtitle",
                                    &[("url", &server_url), ("provider", &kind)],
                                )
                                .to_string(),
                                provider.models.clone(),
                                state.active_model.clone(),
                            )
                        } else {
                            i18n::t_simple(&self.lang, "model-picker-active-provider-not-found")
                                .to_string()
                        }
                    }
                    None => {
                        i18n::t_simple(&self.lang, "model-picker-no-active-provider").to_string()
                    }
                }
            }
            _ => match self.active_provider_config_snapshot() {
                Ok(provider_config) => {
                    // `block_in_place` panics without a runtime; that is a
                    // test calling the picker, not production, and a panic is
                    // a worse answer than the same error the fetch would give.
                    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                        return i18n::t(
                            &self.lang,
                            "model-picker-fetch-models-error",
                            &[("error", &"no async runtime")],
                        )
                        .to_string();
                    };
                    match tokio::task::block_in_place(|| {
                        runtime.block_on(fetch_openai_compat_models_with_context(&provider_config))
                    }) {
                        Ok((models, contexts)) => {
                            self.record_declared_contexts(&contexts);
                            self.open_model_picker_modal(
                                i18n::t_simple(&self.lang, "model-picker-direct-title").to_string(),
                                provider_config.base_url.clone(),
                                models,
                                provider_config.model_name.clone(),
                            )
                        }
                        Err(error) => i18n::t(
                            &self.lang,
                            "model-picker-fetch-models-error",
                            &[("error", &error)],
                        )
                        .to_string(),
                    }
                }
                Err(error) => i18n::t(
                    &self.lang,
                    "model-picker-configure-provider-first",
                    &[("error", &error)],
                )
                .to_string(),
            },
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
        // Server mode still waits for the backend to confirm the switch, because
        // there the effort is resolved server-side per (provider, model); direct
        // mode resolves locally and has nothing to wait for.
        let ready = if self.resolved_connection_mode_snapshot() == "server" {
            self.server_backend_state
                .as_ref()
                .and_then(|state| state.active_model.as_deref())
                .is_some_and(|active| active == model)
        } else {
            true
        };
        if ready {
            let hint = self.open_effort_picker();
            self.push_system_message(hint);
        }
        true
    }
}
