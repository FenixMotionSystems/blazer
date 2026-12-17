//! What a selector asked the server for, settled on the UI thread.
//!
//! Choosing a provider in `/provider`, listing its models, adding or removing
//! one, all of it used to run inside `block_in_place` + `block_on` on the
//! thread that draws the screen: pressing Enter froze the whole TUI until the
//! server answered, which on the deploy machine was a couple of seconds (reported 30-11).
//! Same shape as the hand-over (`/take`), fixed in lote 1.
//!
//! The request now runs on the runtime and leaves a [`SelectorOutcome`] here.
//! `poll_selector_inbox` drains it once a frame and only then touches `self`,
//! because the side effects (the cached backend state, the picker, the
//! transcript) need `&mut App`.

use super::*;

/// One finished selector round trip: the answer, and what to do with it.
pub(super) enum SelectorOutcome {
    /// The app learned something worth keeping: the state to cache and the
    /// sentence to say, both already built (the request knew the language).
    Settled {
        state: Option<ServerBackendStateView>,
        /// Remember the server's selection in `client.toml`, as the picker
        /// always did when it wrote one.
        remember_selection: bool,
        close_modal: bool,
        message: String,
    },
    /// `/generacion`: a model added by its fal id. The sentence is shown in the
    /// modal it was typed in (or in the transcript when that modal is gone),
    /// because that is where the person is looking.
    GenerationModelImported { outcome: Result<String, String> },
    /// `/models` against the server: open the picker with this provider's
    /// models.
    ServerModelPicker {
        state: ServerBackendStateView,
        provider_id: String,
    },
    /// The list the picker was already showing, refreshed behind it: the state
    /// is kept, and an open picker for that provider gets the new models
    /// without losing the filter or the cursor. The picker was opened with what
    /// was cached, so this is the second half of that answer (03-12).
    ServerModelPickerRefreshed {
        /// The provider's list, as the server has it now. A refresh that FAILED
        /// does not arrive here: it settles as a `Settled` that says so while
        /// the picker keeps the list it opened with.
        state: ServerBackendStateView,
        provider_id: String,
    },
    /// `/models` against a direct endpoint: open the picker with its models,
    /// and write down the context sizes and per-model facts the endpoint
    /// declared on the way.
    DirectModelPicker {
        title: String,
        subtitle: String,
        models: Vec<String>,
        current: Option<String>,
        /// The endpoint that answered, to check the person is still on it.
        endpoint: String,
        listing: blazer_common::llm::ModelListing,
    },
    /// A provider's own answer, with no modal to open: the background refresh
    /// that runs when the TUI lands on a provider. It writes the windows and
    /// the per-model facts down and says nothing (lote 190).
    DirectDeclaredModels {
        endpoint: String,
        listing: blazer_common::llm::ModelListing,
    },
    /// A background round trip with nothing to report: no sentence, no modal,
    /// no state. It exists so a fire-and-forget task stays on this channel
    /// without inventing a message nobody asked for.
    Nothing,
}

impl App {
    /// Run one selector round trip on the runtime and leave its outcome in the
    /// inbox. Without a runtime (a unit test calling a picker directly) there
    /// is nothing to run it on: the caller has already told the person it is
    /// working, and the answer simply never arrives, which is exactly what a
    /// test that does not drive the loop wants.
    pub(super) fn spawn_selector<F>(&self, task: F)
    where
        F: std::future::Future<Output = SelectorOutcome> + Send + 'static,
    {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let inbox = std::sync::Arc::clone(&self.selector_inbox);
        handle.spawn(async move {
            let outcome = task.await;
            if let Ok(mut queue) = inbox.lock() {
                queue.push(outcome);
            }
        });
    }

    /// Drain everything a selector finished since the last frame. Returns
    /// whether anything was applied, so the caller redraws only then.
    pub(super) fn poll_selector_inbox(&mut self) -> bool {
        let finished = match self.selector_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for outcome in finished {
            self.settle_selector_outcome(outcome);
        }
        true
    }

    pub(super) fn settle_selector_outcome(&mut self, outcome: SelectorOutcome) {
        match outcome {
            SelectorOutcome::Settled {
                state,
                remember_selection,
                close_modal,
                message,
            } => {
                if let Some(state) = state {
                    self.update_server_backend_cache(state.clone());
                    if remember_selection {
                        let _ = self.remember_server_backend_selection(
                            &state.active_provider_id,
                            state.active_model.as_deref(),
                        );
                    }
                }
                if close_modal {
                    self.close_modal();
                }
                self.push_system_message(message);
            }
            SelectorOutcome::GenerationModelImported { outcome } => {
                if !matches!(self.modal, Some(AppModal::GenerationTiers(_))) {
                    // The modal was closed while fal was answering: the model
                    // was still added (or still was not), so say it where the
                    // person can see it.
                    self.push_system_message(match outcome {
                        Ok(message) | Err(message) => message,
                    });
                    return;
                }
                let Some(AppModal::GenerationTiers(modal)) = self.modal.as_mut() else {
                    return;
                };
                modal.importing = false;
                match outcome {
                    Ok(message) => {
                        modal.import = None;
                        modal.error = None;
                        modal.note = Some(message);
                    }
                    Err(message) => modal.error = Some(message),
                }
            }
            SelectorOutcome::ServerModelPicker { state, provider_id } => {
                self.update_server_backend_cache(state.clone());
                let Some(provider) = state
                    .providers
                    .iter()
                    .find(|provider| provider.id == provider_id)
                else {
                    self.push_system_message(i18n::t_simple(
                        &self.lang,
                        "model-picker-active-provider-not-found",
                    ));
                    return;
                };
                let kind = provider_kind_label(&provider.provider).to_string();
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
                // The session's own model, else the provider's: the list marks
                // what the next turn will send, not the server's default.
                let current = self.session_model_pair().0.or_else(|| {
                    self.server_backend_state
                        .as_ref()
                        .and_then(|state| state.active_model.clone())
                });
                let message = self.open_model_picker_modal_of_kind(
                    blazer_common::llm::ModelKind::Chat,
                    Some(provider_id.as_str()),
                    title,
                    subtitle,
                    provider.models.clone(),
                    current,
                );
                self.push_system_message(message);
            }
            SelectorOutcome::ServerModelPickerRefreshed { state, provider_id } => {
                self.update_server_backend_cache(state.clone());
                let models = state
                    .providers
                    .iter()
                    .find(|provider| provider.id == provider_id)
                    .map(|provider| provider.models.clone())
                    .unwrap_or_default();
                if models.is_empty() {
                    return;
                }
                // The kinds come with the list: a refresh that added a model
                // nobody describes must mark it in the same turn the row
                // appears, and a table of the old length would read the new
                // rows as unknown (lote 195).
                let kinds = self.model_kinds_for(Some(provider_id.as_str()), &models);
                let labels = self.catalog_model_labels(&models);
                let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
                    return;
                };
                // The same models with another name are news too.
                if modal.all_models == models && modal.model_labels == labels {
                    return;
                }
                // What was under the cursor, by value: the list may have moved
                // under it, and a filter that no longer matches anything must
                // not leave the selection pointing at nothing.
                let under_cursor = modal
                    .filtered_indices
                    .get(modal.selected)
                    .and_then(|index| modal.all_models.get(*index))
                    .cloned();
                modal.all_models = models.clone();
                modal.model_labels = labels;
                modal.model_kinds = kinds;
                Self::refilter_model_picker(modal);
                if let Some(model) = under_cursor {
                    if let Some(position) = modal
                        .filtered_indices
                        .iter()
                        .position(|index| modal.all_models.get(*index) == Some(&model))
                    {
                        modal.selected = position;
                    }
                }
                super::list_filter::show_first_match(&mut modal.selected, &mut modal.scroll);
            }
            SelectorOutcome::DirectModelPicker {
                title,
                subtitle,
                models,
                current,
                endpoint,
                listing,
            } => {
                self.record_declared_listing(&endpoint, &listing);
                let message = self.open_model_picker_modal(title, subtitle, models, current);
                self.push_system_message(message);
            }
            SelectorOutcome::DirectDeclaredModels { endpoint, listing } => {
                self.record_declared_listing(&endpoint, &listing);
            }
            SelectorOutcome::Nothing => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local model",
            "activeModel": "inkling-2-mini",
            "providers": [
                {
                    "id": "local", "label": "Local model", "provider": "custom",
                    "baseUrl": "http://server:8181",
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini", "inkling-2-large"],
                    "contextSize": 350000, "configured": true,
                },
                {
                    "id": "opencode-go", "label": "OpenCode Go", "provider": "openai",
                    "baseUrl": "https://opencode.ai",
                    "activeModel": "deepseek-v4.1-flash",
                    "models": ["deepseek-v4.1-flash"],
                    "contextSize": 1048576, "configured": true,
                }
            ],
        }))
        .expect("the server's answer parses")
    }

    /// The server's answer for a provider added with no model: `activeModel`
    /// null and an empty list. The server does not make it the active one, so
    /// this is only reachable by picking it — which the picker offers.
    fn state_with_a_model_less_provider() -> ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local model",
            "activeModel": "inkling-2-mini",
            "providers": [
                {
                    "id": "local", "label": "Local model", "provider": "custom",
                    "baseUrl": "http://server:8181",
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"],
                    "contextSize": 350000, "configured": true,
                },
                {
                    "id": "fresh", "label": "Fresh", "provider": "openai_compat",
                    "baseUrl": "http://192.168.1.50:8081/v1",
                    "activeModel": null,
                    "models": [],
                    "contextSize": null, "configured": true,
                }
            ],
        }))
        .expect("a provider with no model parses")
    }

    fn session_on(app: &mut App, provider: &str, model: &str) {
        app.active_session_mut().unwrap().provider_id = Some(provider.into());
        app.active_session_mut().unwrap().model = Some(model.into());
    }

    fn last_message(app: &App) -> String {
        app.active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default()
    }

    /// The write ran on the runtime; the UI thread applies it, once, when it
    /// drains the inbox.
    #[test]
    fn a_finished_server_write_is_applied_on_the_ui_thread() {
        let mut app = App::default();
        app.open_provider_picker();
        app.selector_inbox.lock().unwrap().push(SelectorOutcome::Settled {
            state: Some(state()),
            remember_selection: false,
            close_modal: true,
            message: "guardado en el servidor".into(),
        });

        assert!(app.poll_selector_inbox(), "the answer is drained");
        assert_eq!(last_message(&app), "guardado en el servidor");
        assert!(
            matches!(app.modal, None),
            "the picker closes once the answer is in"
        );
        assert_eq!(
            app.server_backend_state
                .as_ref()
                .map(|state| state.active_model.clone()),
            Some(Some("inkling-2-mini".into())),
            "the cached backend state is what the header reads next"
        );
        assert!(!app.poll_selector_inbox(), "an empty inbox changes nothing");
    }

    /// `/models` on the server: the list arrives later and opens the picker
    /// with the session's model highlighted, not the server's default.
    #[test]
    fn the_models_answer_opens_the_picker_on_the_sessions_model() {
        let mut app = App::default();
        session_on(&mut app, "opencode-go", "deepseek-v4.1-flash");
        app.selector_inbox
            .lock()
            .unwrap()
            .push(SelectorOutcome::ServerModelPicker {
                state: state(),
                provider_id: "opencode-go".into(),
            });

        assert!(app.poll_selector_inbox());
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("/models must have opened with the server's answer");
        };
        assert_eq!(modal.all_models, vec!["deepseek-v4.1-flash".to_string()]);
        assert_eq!(
            modal.all_models.get(modal.selected).map(String::as_str),
            Some("deepseek-v4.1-flash"),
            "the session's model is the highlighted row"
        );
    }

    /// A provider added with no model has nothing to list. `/model` on it must
    /// say so and point at the refresh instead of opening an empty picker —
    /// and it must not crash on the empty list while getting there.
    #[test]
    fn the_models_answer_for_a_provider_with_no_models_asks_for_a_refresh() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.selector_inbox
            .lock()
            .unwrap()
            .push(SelectorOutcome::ServerModelPicker {
                state: state_with_a_model_less_provider(),
                provider_id: "fresh".into(),
            });

        assert!(app.poll_selector_inbox());
        assert!(
            app.modal.is_none(),
            "an empty model list opens no picker"
        );
        assert_eq!(last_message(&app), "sin modelos todavía: refresca");
    }

    /// [ACTIVO] is the provider the session is on. It used to be the server's
    /// default, so a session live on another provider saw the wrong row marked
    /// (reported 30-11, session on opencode-go while the server ran the box).
    #[test]
    fn the_provider_list_marks_the_sessions_provider_not_the_servers_default() {
        let mut app = App::default();
        app.connection_snapshot = crate::tui::models::BlazerClientTomlConnection {
            mode: Some("server".into()),
            server_url: Some("http://server:8181".into()),
            ..Default::default()
        };
        app.update_server_backend_cache(state());
        session_on(&mut app, "opencode-go", "deepseek-v4.1-flash");

        app.open_provider_picker();
        let Some(AppModal::ProviderPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker opens from the cached state");
        };
        let marked: Vec<(&str, bool)> = modal
            .entries
            .iter()
            .filter(|entry| entry.provider_id != "chatgpt")
            .map(|entry| (entry.provider_id.as_str(), entry.current))
            .collect();
        assert!(
            marked.contains(&("opencode-go", true)),
            "the session's provider carries [ACTIVO]: {marked:?}"
        );
        assert!(
            marked.contains(&("local", false)),
            "the server's default does not: {marked:?}"
        );
    }

    /// The whole point of lote 1's pattern, applied to the selectors: Enter on
    /// a picker must never wait for the server on the thread that draws.
    #[test]
    fn no_selector_action_waits_on_the_server() {
        let picker = include_str!("app_provider_picker.rs");
        let models = include_str!("app_model_picker.rs");
        let commands = include_str!("commands.rs");

        let body_of = |source: &'static str, start: &str, end: &str| -> &'static str {
            let from = source
                .find(start)
                .unwrap_or_else(|| panic!("{start} is in the file"));
            let rest = &source[from..];
            let to = rest
                .find(end)
                .unwrap_or_else(|| panic!("{end} follows {start}"));
            &rest[..to]
        };

        for (name, body) in [
            (
                "confirm_api_key_step",
                body_of(picker, "pub(super) async fn confirm_api_key_step", "pub(super) fn open_provider_custom_modal"),
            ),
            (
                "provider_custom_save",
                body_of(picker, "pub(super) fn provider_custom_save", "pub(super) async fn update_server_backend_api_key"),
            ),
            (
                "disconnect_provider_from_picker",
                body_of(picker, "async fn disconnect_provider_from_picker", "pub(super) fn open_provider_picker"),
            ),
            (
                "open_model_picker",
                body_of(models, "pub(super) fn open_model_picker", "pub(super) fn move_model_picker_selection"),
            ),
        ] {
            assert!(
                !body.contains("block_on") && !body.contains("block_in_place"),
                "{name} still waits on the server with the UI thread blocked"
            );
            assert!(
                body.contains("spawn_selector"),
                "{name} must leave its round trip to `spawn_selector`"
            );
        }

        // The functions those arms call are the ones that used to hold the
        // keyboard: they must be `async` so the loop can await them off the UI
        // thread, and nothing in them may block.
        let backend = include_str!("app_server_backend.rs");
        for (file, name) in [
            (backend, "select_server_backend"),
            (backend, "refresh_server_backend_models"),
            (picker, "update_server_backend_api_key"),
            (picker, "remove_server_provider"),
            (picker, "add_server_provider"),
        ] {
            assert!(
                file.contains(&format!("pub(super) async fn {name}")),
                "{name} still blocks the UI thread"
            );
        }

        // And the command arms that write through them hand the round trip to
        // the inbox instead of waiting for it.
        for (name, marker, before, after) in [
            ("/provider models", r#"("server", Some("models"))"#, 0, 3000),
            ("/provider api-key", "provider-api-key-saving-server", 3400, 0),
            ("/provider add", "provider-adding-on-server", 2400, 0),
        ] {
            let from = commands.find(marker).expect("the arm is in the file");
            let window = &commands[from.saturating_sub(before)..(from + after).min(commands.len())];
            assert!(
                !window.contains("block_in_place") && !window.contains("block_on"),
                "{name} still waits for the server on the UI thread"
            );
            assert!(
                window.contains("spawn_selector"),
                "{name} must leave its round trip to `spawn_selector`"
            );
        }
    }
}
