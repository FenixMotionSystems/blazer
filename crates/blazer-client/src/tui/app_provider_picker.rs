use super::list_filter::{edit_filter, show_first_match, FilterEdit};
use super::*;
use super::app_selector_inbox::SelectorOutcome;

use super::text_utils::prev_char_boundary;
use blazer_common::llm::load_direct_provider_catalog;
use blazer_common::{auth_lookup_namespaces, resolve_provider_api_key, store_provider_api_key};
use regex::RegexBuilder;
use unicode_normalization::UnicodeNormalization;

/// Lowercase a provider-search string and take the accents off, so a query
/// typed without them still finds the provider that has them.
///
/// Unicode normalisation, not a table of accented letters: decomposing and
/// dropping the combining marks folds everything the table would have had to
/// enumerate, including the ones nobody thought of — `ç` was the last one
/// standing, and a table is a list of the mistakes somebody has already made.
/// It also makes NFC and NFD spellings of the same word fold to the same
/// thing, which a table never could.
///
/// `ñ` is folded to `n` here, as it always was: this is a search box, so
/// someone typing "manana" has to find "mañana".
///
/// Everything that is not a letter or a digit goes: the haystack is a URL and a
/// model name glued together, and a query that keeps its punctuation would not
/// match across the glue.
fn fold_provider_search_text(value: &str) -> String {
    value
        .nfd()
        .filter(|ch| !unicode_normalization::char::is_combining_mark(*ch))
        .flat_map(char::to_lowercase)
        .filter(|ch| ch.is_alphanumeric())
        .collect()
}

fn provider_entry_search_text(entry: &ProviderPickerEntry) -> String {
    let mut text = format!(
        "{} {} {} {} {} {}",
        entry.label,
        entry.detail,
        entry.provider_id,
        entry.provider_kind.as_deref().unwrap_or_default(),
        entry.base_url.as_deref().unwrap_or_default(),
        entry.model_name.as_deref().unwrap_or_default(),
    );
    if entry.source == ProviderPickerSource::ChatGptAccount
        || entry.provider_id.eq_ignore_ascii_case("chatgpt")
    {
        // Keep the account row discoverable even when a locale or server uses
        // "Chat GPT", "OpenAI", or "subscription" instead of one exact label.
        text.push_str(" chat gpt openai subscription suscripcion sus cuenta account");
    }
    text
}

fn provider_filter_fragment_is_plain(fragment: &str) -> bool {
    !fragment.chars().any(|ch| {
        matches!(
            ch,
            '\\' | '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
        )
    })
}

impl App {
    fn server_response_error(status: reqwest::StatusCode, body: &str) -> String {
        let lang = i18n::resolve_lang();
        let body = body.trim();
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
            if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
                let status_code = status.as_u16();
                return i18n::t(
                    &lang,
                    "provider-http-error-with-body",
                    &[("status", &status_code), ("body", &error.to_string())],
                )
                .to_string();
            }
            if let Some(message) = value.get("message").and_then(|v| v.as_str()) {
                let status_code = status.as_u16();
                return i18n::t(
                    &lang,
                    "provider-http-error-with-body",
                    &[("status", &status_code), ("body", &message.to_string())],
                )
                .to_string();
            }
        }

        let status_code = status.as_u16();
        if body.is_empty() {
            i18n::t(&lang, "provider-http-error", &[("status", &status_code)]).to_string()
        } else {
            let preview: String = body.chars().take(240).collect();
            i18n::t(
                &lang,
                "provider-http-error-with-body",
                &[("status", &status_code), ("body", &preview)],
            )
            .to_string()
        }
    }

    pub(super) fn open_provider_picker_modal(
        &mut self,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        entries: Vec<ProviderPickerEntry>,
    ) -> String {
        if entries.is_empty() {
            return i18n::t_simple(&self.lang, "provider-picker-no-providers").into();
        }

        let selected = entries.iter().position(|entry| entry.current).unwrap_or(0);
        self.modal = Some(AppModal::ProviderPicker(ProviderPickerModal {
            title: title.into(),
            subtitle: subtitle.into(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: String::new(),
            regex_error: None,
            selected,
            scroll: 0,
            api_key_step: None,
            target: super::modals::PickerTarget::Active,
        }));
        self.modal_scroll = 0;
        String::new()
    }

    pub(super) fn refilter_provider_picker(modal: &mut ProviderPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.entries.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| {
                    let regex = RegexBuilder::new(fragment).case_insensitive(true).build()?;
                    let folded_regex = if provider_filter_fragment_is_plain(fragment) {
                        let folded = fold_provider_search_text(fragment);
                        if folded.is_empty() {
                            None
                        } else {
                            Some(RegexBuilder::new(&folded).case_insensitive(true).build()?)
                        }
                    } else {
                        None
                    };
                    Ok((regex, folded_regex))
                })
                .collect::<std::result::Result<Vec<_>, regex::Error>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            let haystack = provider_entry_search_text(entry);
                            let folded_haystack = fold_provider_search_text(&haystack);
                            regexes.iter().all(|(regex, folded_regex)| {
                                regex.is_match(&haystack)
                                    || folded_regex
                                        .as_ref()
                                        .is_some_and(|regex| regex.is_match(&folded_haystack))
                            })
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    pub(super) fn update_provider_picker_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        if let Some(ref mut step) = modal.api_key_step {
            if let Some(ch) = push {
                step.input.insert(step.cursor, ch);
                step.cursor += ch.len_utf8();
            } else if backspace && step.cursor > 0 {
                let new_cur = prev_char_boundary(&step.input, step.cursor);
                step.input.remove(new_cur);
                step.cursor = new_cur;
            }
            return true;
        }

        if let Some(edit) = FilterEdit::from_keys(push, backspace) {
            if edit_filter(&mut modal.filter, edit) {
                Self::refilter_provider_picker(modal);
                show_first_match(&mut modal.selected, &mut modal.scroll);
            }
        }
        true
    }

    /// Text pasted while the provider picker is open: the API-key field when it
    /// is up, otherwise the filter.
    pub(super) fn provider_picker_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        if let Some(step) = modal.api_key_step.as_mut() {
            step.input.insert_str(step.cursor, &text);
            step.cursor += text.len();
            return true;
        }
        modal.filter.push_str(&text);
        Self::refilter_provider_picker(modal);
        show_first_match(&mut modal.selected, &mut modal.scroll);
        true
    }

    pub(super) fn toggle_api_key_visibility(&mut self) -> bool {
        match self.modal.as_mut() {
            Some(AppModal::ProviderPicker(modal)) => {
                let Some(ref mut step) = modal.api_key_step else {
                    return false;
                };
                step.show_key = !step.show_key;
                true
            }
            Some(AppModal::ProviderCustom(modal)) => {
                modal.show_key = !modal.show_key;
                true
            }
            _ => false,
        }
    }

    pub(super) fn move_provider_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        modal.selected = (current + delta).clamp(0, len - 1) as usize;
        true
    }

    pub(super) fn current_provider_picker_entry(&self) -> Option<ProviderPickerEntry> {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let idx = *modal.filtered_indices.get(modal.selected)?;
        modal.entries.get(idx).cloned()
    }

    pub(super) async fn confirm_provider_picker(&mut self) -> bool {
        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_ref() {
            if modal.api_key_step.is_some() {
                return self.confirm_api_key_step().await;
            }
            // Borrowed by a `/models` row: the name goes back into that row
            // (via its model list), never into the active provider.
            if modal.target == PickerTarget::TaskRow {
                let Some(entry) = self.current_provider_picker_entry() else {
                    return false;
                };
                let provider = entry.provider_id.clone();
                return self.apply_task_row_provider(&provider);
            }
        }

        let Some(entry) = self.current_provider_picker_entry() else {
            return false;
        };

        if entry.source == ProviderPickerSource::Custom {
            self.open_provider_custom_modal();
            return true;
        }

        if entry.source == ProviderPickerSource::ServerAddable {
            return self.begin_provider_picker_api_key_edit();
        }

        // An account links before it can be selected. `requires_api_key` cannot
        // express this — it asks whether an env var is declared, and an account
        // has none — so this entry gets its own arm rather than falling through
        // to `/provider chatgpt` with nothing to authenticate with.
        if entry.source == ProviderPickerSource::ChatGptAccount {
            // Only direct mode may read the local store to answer "is it
            // linked?". In server mode the account lives on the server, in its
            // own namespace, and this machine's copy says nothing about it —
            // so an account linked here in direct mode and then switched to
            // server would otherwise select a provider the server has never
            // heard of. In server mode the entry means one thing only: start
            // the device login. Once that succeeds the server registers the
            // provider and it arrives as an ordinary row.
            if self.resolved_connection_mode_snapshot() == "server" {
                self.open_chatgpt_modal();
                return true;
            }
            if !Self::chatgpt_account_linked() {
                self.open_chatgpt_modal();
                // Direct mode links in place and returns. Selecting is right
                // only when an account exists now that did not a moment ago.
                if !Self::chatgpt_account_linked() {
                    return true;
                }
            }
            self.close_modal();
            self.handle_command("/provider chatgpt");
            self.open_model_picker_after_provider("chatgpt");
            return true;
        }

        if entry.requires_api_key() && !entry.api_key_configured {
            return self.begin_provider_picker_api_key_edit();
        }

        self.close_modal();
        self.handle_command(&format!("/provider {}", entry.provider_id));
        self.open_model_picker_after_provider(&entry.provider_id);
        true
    }

    /// After a provider is chosen, its model: the flow is provider → model →
    /// effort, and this used to stop at the provider. The list only opened
    /// with a second `/model`, so the effort question — asked once a model is
    /// picked — never came at all.
    fn open_model_picker_after_provider(&mut self, provider_id: &str) {
        if self.session_model_pair().1.as_deref() != Some(provider_id) {
            // The switch was refused: a list of another provider's models
            // would be a lie about what the next turn will send.
            return;
        }
        let message = match self.server_backend_state.clone() {
            Some(state) => self
                .open_server_model_picker_from_state(&state, provider_id)
                .unwrap_or_else(|| self.open_model_picker()),
            None => self.open_model_picker(),
        };
        self.push_system_message(message);
    }

    pub(super) fn begin_provider_picker_api_key_edit(&mut self) -> bool {
        let Some(entry) = self.current_provider_picker_entry() else {
            return false;
        };
        if entry.source == ProviderPickerSource::Custom {
            self.open_provider_custom_modal();
            return true;
        }
        // No API-key step for this one: there is no key to ask for.
        if entry.source == ProviderPickerSource::ChatGptAccount {
            self.open_chatgpt_modal();
            return true;
        }
        if let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() {
            modal.api_key_step = Some(ApiKeyStep {
                provider_id: entry.provider_id,
                label: entry.label,
                api_key_env: entry.api_key_env,
                provider_kind: entry.provider_kind,
                base_url: entry.base_url,
                model_name: entry.model_name,
                source: entry.source,
                input: String::new(),
                cursor: 0,
                show_key: false,
            });
        }
        true
    }

    pub(super) async fn disconnect_current_provider_picker_entry(&mut self) -> bool {
        let Some(entry) = self.current_provider_picker_entry() else {
            return false;
        };
        if matches!(
            entry.source,
            ProviderPickerSource::ServerAddable | ProviderPickerSource::Custom
        ) {
            return false;
        }
        self.disconnect_provider_from_picker(&entry).await
    }

    async fn disconnect_provider_from_picker(&mut self, entry: &ProviderPickerEntry) -> bool {
        let provider_id = entry.provider_id.clone();
        let label = entry.label.clone();
        let source = entry.source;

        self.close_modal();

        let msg = match source {
            ProviderPickerSource::Server => {
                // Off the UI thread: this used to POST while the keyboard was
                // blocked, so a slow server froze the picker.
                let server_url = self.resolved_server_url_snapshot();
                let lang = self.lang.clone();
                let removing = provider_id.clone();
                let row_label = label.clone();
                self.spawn_selector(async move {
                    let message = match Self::remove_server_provider(&server_url, &removing).await {
                        Ok(updated) => SelectorOutcome::Settled {
                            state: Some(updated),
                            remember_selection: false,
                            close_modal: false,
                            message: i18n::t(
                                &lang,
                                "provider-disconnected-from-server",
                                &[("label", &row_label)],
                            )
                            .to_string(),
                        },
                        Err(error) => SelectorOutcome::Settled {
                            state: None,
                            remember_selection: false,
                            close_modal: false,
                            message: i18n::t(
                                &lang,
                                "provider-disconnect-error",
                                &[("label", &row_label), ("error", &error)],
                            )
                            .to_string(),
                        },
                    };
                    message
                });
                i18n::t(
                    &self.lang,
                    "provider-removing-on-server",
                    &[("label", &label)],
                )
                .to_string()
            }
            ProviderPickerSource::Direct => {
                let auth_namespace = self
                    .connection_snapshot
                    .auth_namespace
                    .clone()
                    .unwrap_or_else(|| "tui".into());
                let _ = blazer_common::remove_provider_credential(&auth_namespace, &provider_id);
                if let Some(path) = blazer_common::llm::writable_providers_path() {
                    match blazer_common::providers_store::remove_at(&path, &provider_id) {
                        Ok(true) => {
                            // Snapshot-backed "current" marker: this decides
                            // whether the picker must also clear the active
                            // provider — must be THIS process's own current
                            // provider, not whatever the file says now.
                            let is_current = self.connection_snapshot.provider.as_deref()
                                == Some(provider_id.as_str());
                            if is_current {
                                let _ = self.update_client_connection(|connection| {
                                    connection.provider = None;
                                    connection.api_key = None;
                                    connection.api_key_env = None;
                                });
                            }
                            i18n::t(&self.lang, "provider-disconnected", &[("label", &label)])
                                .to_string()
                        }
                        Ok(false) => {
                            i18n::t(&self.lang, "provider-not-configured", &[("label", &label)])
                                .to_string()
                        }
                        Err(error) => i18n::t(
                            &self.lang,
                            "provider-disconnect-error",
                            &[("label", &label), ("error", &error)],
                        )
                        .to_string(),
                    }
                } else {
                    i18n::t_simple(&self.lang, "provider-path-error").to_string()
                }
            }
            ProviderPickerSource::ServerAddable => {
                i18n::t_simple(&self.lang, "provider-not-configured-yet").to_string()
            }
            // Never reaches these: picking it opens the link flow, which
            // returns before any key handling.
            ProviderPickerSource::ChatGptAccount => String::new(),
            // A provider borrowed by a `/models` row is a name, not a
            // connection: its hints offer no Del, so nothing gets here.
            ProviderPickerSource::TaskRow => String::new(),
            ProviderPickerSource::Custom => {
                i18n::t_simple(&self.lang, "provider-custom-hint").to_string()
            }
        };

        self.push_system_message(msg);
        true
    }

    pub(super) async fn confirm_api_key_step(&mut self) -> bool {
        let step = match self.modal.as_mut() {
            Some(AppModal::ProviderPicker(modal)) => modal.api_key_step.take(),
            _ => None,
        };
        let Some(step) = step else {
            return false;
        };

        let provider_id = step.provider_id.clone();
        let api_key = step.input.trim().to_string();

        // An empty key used to swallow the Enter here and return with no
        // message: the key looked broken, and a provider that serves
        // anonymous requests (opencode, kilo, ovhcloud — the three of 64
        // measured on 2026-09-11) was unreachable through this modal even
        // though `/provider <id>` typed by hand switched to it fine. The two
        // paths now agree: skipping the key selects the provider, and whether
        // it actually needed one is settled by the first request, not guessed
        // at here. See `looks_like_missing_credentials`.
        if api_key.is_empty() {
            if step.source == ProviderPickerSource::ServerAddable {
                // The server's add-provider flow writes a provider record
                // rather than switching this client; it has its own
                // validation, so let it through unchanged.
            } else if step.source == ProviderPickerSource::Direct {
                self.close_modal();
                self.handle_command(&format!("/provider {}", provider_id));
                self.push_system_message(
                    i18n::t(
                        &self.lang,
                        "provider-selected-without-key",
                        &[("provider", &provider_id)],
                    )
                    .to_string(),
                );
                return true;
            } else {
                // Server mode: the server holds the credential, and clearing
                // it from here would silently unconfigure a working backend.
                self.close_modal();
                self.push_system_message(
                    i18n::t_simple(&self.lang, "provider-api-key-required-server").to_string(),
                );
                return true;
            }
        }

        let msg = match step.source {
            ProviderPickerSource::Server => {
                // Two round trips (the key, then the switch), both off the UI
                // thread: this is the Enter that used to freeze the TUI for a
                // couple of seconds on the deploy machine (30-11).
                let server_url = self.resolved_server_url_snapshot();
                let lang = self.lang.clone();
                let target = provider_id.clone();
                let key = api_key.clone();
                self.spawn_selector(async move {
                    let outcome = match Self::update_server_backend_api_key(
                        &server_url,
                        &target,
                        &key,
                    )
                    .await
                    {
                        Ok(()) => match Self::select_server_backend(&server_url, &target, None).await
                        {
                            Ok(updated) => {
                                let display_name = Self::server_provider_display_name(&updated);
                                let model = updated
                                    .active_model
                                    .clone()
                                    .unwrap_or_else(|| "—".into());
                                SelectorOutcome::Settled {
                                    state: Some(updated),
                                    remember_selection: true,
                                    close_modal: true,
                                    message: i18n::t(
                                        &lang,
                                        "provider-api-key-saved-server-with-model",
                                        &[("provider", &display_name), ("model", &model)],
                                    )
                                    .to_string(),
                                }
                            }
                            Err(error) => SelectorOutcome::Settled {
                                state: None,
                                remember_selection: false,
                                close_modal: true,
                                message: i18n::t(
                                    &lang,
                                    "provider-api-key-saved-but-select-error",
                                    &[("error", &error)],
                                )
                                .to_string(),
                            },
                        },
                        Err(error) => SelectorOutcome::Settled {
                            state: None,
                            remember_selection: false,
                            close_modal: true,
                            message: i18n::t(
                                &lang,
                                "provider-api-key-save-error-server",
                                &[("error", &error)],
                            )
                            .to_string(),
                        },
                    };
                    outcome
                });
                i18n::t(
                    &self.lang,
                    "provider-api-key-saving-server",
                    &[("provider", &provider_id)],
                )
                .to_string()
            }
            ProviderPickerSource::Direct => {
                let auth_namespace = self
                    .connection_snapshot
                    .auth_namespace
                    .clone()
                    .unwrap_or_else(|| "tui".into());
                match store_provider_api_key(&auth_namespace, &provider_id, &api_key) {
                    Ok(_) => {
                        self.close_modal();
                        self.handle_command(&format!("/provider {}", provider_id));
                        i18n::t(
                            &self.lang,
                            "provider-api-key-saved-direct",
                            &[("provider", &provider_id)],
                        )
                        .to_string()
                    }
                    Err(error) => {
                        self.close_modal();
                        i18n::t(
                            &self.lang,
                            "provider-api-key-save-error-direct",
                            &[("error", &error)],
                        )
                        .to_string()
                    }
                }
            }
            ProviderPickerSource::ServerAddable => {
                let server_url = self.resolved_server_url_snapshot();
                let lang = self.lang.clone();
                let key = api_key.clone();
                let target = provider_id.clone();
                self.spawn_selector(async move {
                    match Self::add_server_provider(&server_url, &step, &key).await {
                        Ok(()) => {
                            let state =
                                Self::fetch_server_backend_state_async(&server_url).await.ok();
                            SelectorOutcome::Settled {
                                state,
                                remember_selection: true,
                                close_modal: true,
                                message: i18n::t(
                                    &lang,
                                    "provider-added-server",
                                    &[("provider", &target)],
                                )
                                .to_string(),
                            }
                        }
                        Err(error) => SelectorOutcome::Settled {
                            state: None,
                            remember_selection: false,
                            close_modal: true,
                            message: i18n::t(&lang, "provider-add-error-server", &[("error", &error)])
                                .to_string(),
                        },
                    }
                });
                i18n::t(&self.lang, "provider-adding-on-server", &[("provider", &provider_id)])
                    .to_string()
            }
            // Never reaches these: picking it opens the link flow, which
            // returns before any key handling.
            ProviderPickerSource::ChatGptAccount => String::new(),
            // Same as above: a `/models` row borrows the list, it never
            // reaches the key step.
            ProviderPickerSource::TaskRow => String::new(),
            ProviderPickerSource::Custom => {
                self.close_modal();
                i18n::t_simple(&self.lang, "provider-custom-hint-from-selector").to_string()
            }
        };

        self.push_system_message(msg);
        true
    }

    pub(super) fn open_provider_custom_modal(&mut self) {
        let direct = self.resolved_connection_mode_snapshot() != "server";
        self.modal = Some(AppModal::ProviderCustom(ProviderCustomModal::with_env(
            direct,
        )));
        self.modal_scroll = 0;
    }

    pub(super) fn provider_custom_cycle_field(&mut self, reverse: bool) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        if reverse {
            modal.focus_prev();
        } else {
            modal.focus_next();
        }
        true
    }

    pub(super) fn provider_custom_cycle_option(&mut self, delta: isize) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.cycle_option(delta)
    }

    pub(super) fn provider_custom_type_char(&mut self, c: char) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.type_char(c);
        modal.error = None;
        true
    }

    pub(super) fn provider_custom_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.paste_text(text);
        modal.error = None;
        true
    }

    pub(super) fn provider_custom_backspace(&mut self) -> bool {
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.backspace();
        modal.error = None;
        true
    }

    pub(super) fn provider_custom_save(&mut self) -> bool {
        let direct = self.resolved_connection_mode_snapshot() != "server";
        let auth_namespace = self
            .connection_snapshot
            .auth_namespace
            .clone()
            .unwrap_or_else(|| "tui".into());
        let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() else {
            return false;
        };

        let provider_id = modal.id.trim().to_string();
        let label = modal.label.trim().to_string();
        let base_url = modal.base_url.trim().trim_end_matches('/').to_string();
        let model = modal.model.trim().to_string();
        let provider_kind = modal.format.provider_kind().to_string();
        let auth = modal.auth;
        let api_key = modal.api_key.trim().to_string();
        let api_key_env = modal.api_key_env.trim().to_string();

        if provider_id.is_empty() {
            modal.error = Some(
                i18n::t_simple(&self.lang, "provider-custom-validation-id-required").to_string(),
            );
            return true;
        }
        if !provider_id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            modal.error = Some(
                i18n::t_simple(&self.lang, "provider-custom-validation-id-format").to_string(),
            );
            return true;
        }
        if base_url.is_empty() {
            modal.error = Some(
                i18n::t_simple(&self.lang, "provider-custom-validation-base-url-required")
                    .to_string(),
            );
            return true;
        }
        if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
            modal.error = Some(
                i18n::t_simple(&self.lang, "provider-custom-validation-base-url-format")
                    .to_string(),
            );
            return true;
        }
        if auth == ProviderCustomAuth::Inline && api_key.is_empty() {
            modal.error = Some(
                i18n::t_simple(&self.lang, "provider-custom-validation-inline-key-required")
                    .to_string(),
            );
            return true;
        }
        if auth == ProviderCustomAuth::Env && api_key_env.is_empty() {
            modal.error = Some(
                i18n::t_simple(&self.lang, "provider-custom-validation-env-required").to_string(),
            );
            return true;
        }

        // The model field is optional: an empty one means "save the provider,
        // pick its model later". The plan below carries `None` for it — never
        // `Some("")`, which used to reach `client.toml` as an empty model.
        let save = custom_provider_save(
            &provider_id,
            &label,
            &base_url,
            &model,
            &provider_kind,
            (auth == ProviderCustomAuth::Env).then_some(api_key_env.as_str()),
        );

        // Direct mode: no server to send it to. The provider goes to the local
        // providers.json, its key to the credential store, and it becomes the
        // active provider — the same three things picking a catalogue entry
        // and typing its key does.
        if direct {
            let mut entry = save.entry.clone();
            // A re-save replaces the whole entry. Keep the provider's image
            // ceiling (which this form does not expose) instead of silently
            // dropping it back to the default.
            if let Some(path) = blazer_common::llm::writable_providers_path() {
                if let Some(existing) = blazer_common::providers_store::load_at(&path)
                    .into_iter()
                    .find(|existing| existing.id == entry.id)
                {
                    entry.max_request_image_bytes = existing.max_request_image_bytes;
                }
            }
            let saved = blazer_common::llm::writable_providers_path()
                .ok_or_else(|| {
                    i18n::t_simple(&self.lang, "provider-custom-error-no-home").to_string()
                })
                .and_then(|path| {
                    blazer_common::providers_store::upsert_at(&path, entry)
                        .map_err(|e| e.to_string())
                })
                .and_then(|()| {
                    if auth == ProviderCustomAuth::Inline {
                        store_provider_api_key(&auth_namespace, &provider_id, &api_key)
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    } else {
                        Ok(())
                    }
                });
            // What the form just said wins over anything the connection still
            // carries — including from an earlier definition of this same id,
            // which `/provider` (same provider → keep) would leave in place.
            // 2026-10-02: PrimaLabs re-saved as OpenAI-compatible kept
            // api_format=responses and OPENCODE_API_KEY and answered 400.
            let saved = saved.and_then(|()| {
                let env = (auth == ProviderCustomAuth::Env).then(|| api_key_env.clone());
                // Cleared, not blanked: a provider saved without a model must
                // not leave the previous endpoint's model in `client.toml`.
                let model = save.model.clone();
                self.update_client_connection(|connection| {
                    connection.api_format = None;
                    connection.api_key = None;
                    connection.api_key_env = env;
                    connection.model = model;
                    connection.model_name = None;
                })
                .map(|_| ())
            });
            match saved {
                Ok(()) => {
                    self.close_modal();
                    self.handle_command(&format!("/provider {provider_id}"));
                    let key = if save.model.is_some() {
                        "provider-custom-added-activated"
                    } else {
                        "provider-custom-added-no-model"
                    };
                    self.push_system_message(i18n::t(
                        &self.lang,
                        key,
                        &[
                            ("id", &provider_id),
                            ("url", &base_url),
                            ("model", &save.model.clone().unwrap_or_default()),
                        ],
                    ));
                }
                Err(error) => {
                    if let Some(AppModal::ProviderCustom(modal)) = self.modal.as_mut() {
                        modal.error = Some(error);
                    }
                }
            }
            return true;
        }

        let step = custom_provider_api_key_step(
            &provider_id,
            label,
            base_url.clone(),
            provider_kind,
            &save,
            (auth == ProviderCustomAuth::Env).then_some(api_key_env),
        );
        let api_key_for_request = if auth == ProviderCustomAuth::Inline {
            api_key.as_str()
        } else {
            ""
        };
        let server_url = self.resolved_server_url_snapshot();
        let lang = self.lang.clone();
        let key = api_key_for_request.to_string();
        let added_id = provider_id.clone();
        let added_base = base_url.clone();
        let added_model = save.model.clone().unwrap_or_default();
        // "Added and activated" is false without a model: the server keeps the
        // model-less provider out of its active slot on purpose.
        let added_key = if save.model.is_some() {
            "provider-custom-added-activated"
        } else {
            "provider-custom-added-no-model"
        };
        self.spawn_selector(async move {
            match Self::add_server_provider(&server_url, &step, &key).await {
                Ok(()) => {
                    let state = Self::fetch_server_backend_state_async(&server_url).await.ok();
                    SelectorOutcome::Settled {
                        state,
                        remember_selection: true,
                        close_modal: true,
                        message: i18n::t(
                            &lang,
                            added_key,
                            &[
                                ("id", &added_id),
                                ("url", &added_base),
                                ("model", &added_model),
                            ],
                        )
                        .to_string(),
                    }
                }
                Err(error) => SelectorOutcome::Settled {
                    state: None,
                    remember_selection: false,
                    close_modal: false,
                    message: i18n::t(&lang, "provider-custom-save-error", &[("error", &error)])
                        .to_string(),
                },
            }
        });
        true
    }

    pub(super) async fn update_server_backend_api_key(
        server_url: &str,
        provider_id: &str,
        api_key: &str,
    ) -> std::result::Result<(), String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let api_key = api_key.trim().to_string();
        let payload = serde_json::json!({
            "providerId": provider_id,
            "apiKey": api_key,
            "apiKeyEnv": if api_key.is_empty() { Some("") } else { None },
        });
        let res = Self::server_http_client()
            .post(format!("{}/api/backend/update", base))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let text = res.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(Self::server_response_error(status, &text));
        }
        let value = serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        Ok(())
    }

    pub(super) async fn remove_server_provider(
        server_url: &str,
        provider_id: &str,
    ) -> std::result::Result<ServerBackendStateView, String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = provider_id.trim().to_string();
        let payload = serde_json::json!({
            "id": provider_id,
        });
        let res = Self::server_http_client()
            .post(format!("{}/api/backend/remove-provider", base))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let text = res.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(Self::server_response_error(status, &text));
        }
        let value = serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        serde_json::from_value(value).map_err(|e| e.to_string())
    }

    pub(super) async fn add_server_provider(
        server_url: &str,
        step: &ApiKeyStep,
        api_key: &str,
    ) -> std::result::Result<(), String> {
        let base = Self::server_http_base_url(server_url);
        let provider_id = step.provider_id.trim().to_string();
        let api_key = api_key.trim().to_string();
        let label = step.label.trim().to_string();
        let provider_kind = step
            .provider_kind
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_string();
        let base_url = step.base_url.as_deref().unwrap_or("").trim().to_string();
        let model_name = step.model_name.as_deref().unwrap_or("").trim().to_string();
        let api_key_env = step.api_key_env.as_deref().unwrap_or("").trim().to_string();
        let mut payload = serde_json::Map::new();
        payload.insert("id".into(), serde_json::Value::String(provider_id));
        if !label.is_empty() {
            payload.insert("label".into(), serde_json::Value::String(label));
        }
        if !provider_kind.is_empty() {
            payload.insert("provider".into(), serde_json::Value::String(provider_kind));
        }
        if !base_url.is_empty() {
            payload.insert("baseUrl".into(), serde_json::Value::String(base_url));
        }
        if !model_name.is_empty() {
            payload.insert("modelName".into(), serde_json::Value::String(model_name));
        }
        if !api_key.is_empty() {
            payload.insert("apiKey".into(), serde_json::Value::String(api_key));
        }
        if !api_key_env.is_empty() {
            payload.insert("apiKeyEnv".into(), serde_json::Value::String(api_key_env));
        }
        let res = Self::server_http_client()
            .post(format!("{}/api/backend/add-provider", base))
            .json(&serde_json::Value::Object(payload))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let text = res.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(Self::server_response_error(status, &text));
        }
        let value = serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        Ok(())
    }

    pub(super) fn open_provider_picker(&mut self) -> String {
        match self.resolved_connection_mode_snapshot().as_str() {
            "server" => {
                let server_url = self.resolved_server_url_snapshot();
                // Ask with what this process already knows when the server is
                // not answering: choosing a provider must not depend on a
                // round trip, least of all at the first send.
                let state = self
                    .refresh_server_backend_state()
                    .or_else(|error| self.server_backend_state.clone().ok_or(error));
                match state {
                    Ok(state) => {
                        // [ACTIVO] is the provider THIS session is on, not the
                        // server's default: after a session picked another one
                        // the list marked the server's, and Enter on the row
                        // already switched the session (reported 30-11 with a
                        // session live on opencode-go and the server on the box).
                        let active = self
                            .session_model_pair()
                            .1
                            .unwrap_or_else(|| state.active_provider_id.clone());
                        let ocr_id = state.configured_ocr_provider_id.clone();
                        let is_hidden_ocr =
                            |id: &str| ocr_id.as_deref() == Some(id) && id != active.as_str();
                        let configured_ids: std::collections::HashSet<String> = state
                            .providers
                            .iter()
                            .filter(|provider| {
                                (provider.configured || provider.id == active)
                                    && !is_hidden_ocr(&provider.id)
                                    && (provider.chat_selectable || provider.id == active)
                            })
                            .map(|provider| provider.id.clone())
                            .collect();

                        let no_model_text =
                            i18n::t_simple(&self.lang, "provider-no-model").to_string();
                        let mut entries: Vec<ProviderPickerEntry> = state
                            .providers
                            .iter()
                            .filter(|provider| {
                                (provider.configured || provider.id == active)
                                    && !is_hidden_ocr(&provider.id)
                                    && (provider.chat_selectable || provider.id == active)
                            })
                            .map(|provider| ProviderPickerEntry {
                                label: provider.label.clone(),
                                detail: format!(
                                    "{} · {}",
                                    provider
                                        .active_model
                                        .clone()
                                        .unwrap_or_else(|| no_model_text.clone()),
                                    provider.base_url
                                ),
                                provider_id: provider.id.clone(),
                                current: provider.id == active,
                                source: ProviderPickerSource::Server,
                                api_key_configured: provider.api_key_configured,
                                api_key_env: provider.api_key_env.clone(),
                                provider_kind: Some(provider.provider.clone()),
                                base_url: Some(provider.base_url.clone()),
                                model_name: provider.active_model.clone(),
                                configured: provider.configured,
                            })
                            .collect();

                        // Sits with the other providers rather than behind a
                        // command of its own: adding an account is adding a
                        // provider, and the only thing that differs is how it
                        // proves who it is.
                        //
                        // Only while there is nothing to select. Since the
                        // server registers `chatgpt` on a successful link, the
                        // real provider arrives in `state.providers` above and
                        // pushing this too would put TWO rows with the same id
                        // in the list — one that selects it and one that
                        // re-runs a device login for an account already linked.
                        if should_offer_chatgpt_link(&state.providers) {
                            entries.push(ProviderPickerEntry {
                                label: i18n::t_simple(&self.lang, "provider-chatgpt-label")
                                    .to_string(),
                                detail: i18n::t_simple(&self.lang, "provider-chatgpt-detail-link")
                                    .to_string(),
                                provider_id: "chatgpt".into(),
                                current: false,
                                source: ProviderPickerSource::ChatGptAccount,
                                api_key_configured: false,
                                api_key_env: None,
                                provider_kind: None,
                                base_url: None,
                                model_name: None,
                                configured: false,
                            });
                        }

                        entries.push(ProviderPickerEntry {
                            label: i18n::t_simple(&self.lang, "provider-custom").to_string(),
                            detail: i18n::t_simple(&self.lang, "provider-custom-description")
                                .to_string(),
                            provider_id: "custom".into(),
                            current: false,
                            source: ProviderPickerSource::Custom,
                            api_key_configured: true,
                            api_key_env: None,
                            provider_kind: None,
                            base_url: None,
                            model_name: None,
                            configured: false,
                        });

                        for provider in &state.providers {
                            if configured_ids.contains(&provider.id) || is_hidden_ocr(&provider.id)
                            {
                                continue;
                            }
                            entries.push(ProviderPickerEntry {
                                label: provider.label.clone(),
                                detail: provider.base_url.clone(),
                                provider_id: provider.id.clone(),
                                current: false,
                                source: ProviderPickerSource::ServerAddable,
                                api_key_configured: provider.api_key_configured,
                                api_key_env: provider.api_key_env.clone(),
                                provider_kind: Some(provider.provider.clone()),
                                base_url: Some(provider.base_url.clone()),
                                model_name: provider.active_model.clone(),
                                configured: false,
                            });
                        }

                        self.open_provider_picker_modal(
                            i18n::t_simple(&self.lang, "provider-picker-title"),
                            i18n::t(
                                &self.lang,
                                "provider-server-subtitle",
                                &[("url", &server_url)],
                            ),
                            entries,
                        )
                    }
                    Err(error) => i18n::t(
                        &self.lang,
                        "provider-server-backend-read-error",
                        &[("error", &error)],
                    )
                    .to_string(),
                }
            }
            _ => {
                let cwd = std::env::current_dir().ok();
                // Snapshot-backed: the "current" marker must point at THIS
                // process's own provider, not whatever a sibling TUI wrote.
                let current_provider = self.connection_snapshot.provider.clone();
                let auth_namespaces = auth_lookup_namespaces(Some("tui"));
                let configured_ids = blazer_common::llm::writable_providers_path()
                    .map(|path| {
                        blazer_common::providers_store::load_at(&path)
                            .into_iter()
                            .map(|entry| entry.id)
                            .collect::<std::collections::HashSet<_>>()
                    })
                    .unwrap_or_default();
                let no_default_model =
                    i18n::t_simple(&self.lang, "provider-no-default-model").to_string();
                // First, above the catalogue: an account is the one entry here
                // that cannot be described by a base URL and a key, so it would
                // never appear otherwise. Until 2026-09-11 it was pushed only
                // in the server branch, which made the direct-mode redirect
                // flow — the better of the two, and the one this machine can
                // actually run — unreachable from the UI.
                let chatgpt_linked = Self::chatgpt_account_linked();
                let mut entries = vec![ProviderPickerEntry {
                    label: i18n::t_simple(&self.lang, "provider-chatgpt-label").to_string(),
                    detail: if chatgpt_linked {
                        i18n::t_simple(&self.lang, "provider-chatgpt-detail-linked").to_string()
                    } else {
                        i18n::t_simple(&self.lang, "provider-chatgpt-detail-link-browser")
                            .to_string()
                    },
                    provider_id: "chatgpt".into(),
                    current: current_provider.as_deref() == Some("chatgpt"),
                    source: ProviderPickerSource::ChatGptAccount,
                    api_key_configured: chatgpt_linked,
                    api_key_env: None,
                    provider_kind: None,
                    base_url: None,
                    model_name: None,
                    configured: chatgpt_linked,
                }];
                entries.extend(
                    load_direct_provider_catalog(cwd.as_deref())
                        .into_iter()
                        .map(|entry| {
                            let api_key_configured = if let Some(ref k) = entry.api_key {
                                !k.trim().is_empty()
                            } else if let Some(ref env_var) = entry.api_key_env {
                                std::env::var(env_var)
                                    .map(|v| !v.trim().is_empty())
                                    .unwrap_or(false)
                                    || resolve_provider_api_key(&auth_namespaces, &entry.id)
                                        .is_some()
                            } else {
                                true
                            };
                            let configured = configured_ids.contains(&entry.id);
                            ProviderPickerEntry {
                                label: entry.label.clone().unwrap_or_else(|| entry.id.clone()),
                                detail: format!(
                                    "{} · {}",
                                    entry.base_url,
                                    entry
                                        .default_model
                                        .clone()
                                        .unwrap_or_else(|| no_default_model.clone())
                                ),
                                current: current_provider.as_deref() == Some(entry.id.as_str()),
                                api_key_env: entry.api_key_env.clone(),
                                provider_kind: entry.provider.clone(),
                                base_url: Some(entry.base_url.clone()),
                                model_name: entry.default_model.clone(),
                                provider_id: entry.id,
                                source: ProviderPickerSource::Direct,
                                api_key_configured,
                                configured,
                            }
                        }),
                );
                // A provider that is not in the catalogue (PrimaLabs, a local
                // llama.cpp, any OpenAI-compatible endpoint). Until 2026-10-02
                // this only existed in server mode.
                entries.push(ProviderPickerEntry {
                    label: i18n::t_simple(&self.lang, "provider-custom").to_string(),
                    detail: i18n::t_simple(&self.lang, "provider-custom-description").to_string(),
                    provider_id: "custom".into(),
                    current: false,
                    source: ProviderPickerSource::Custom,
                    api_key_configured: true,
                    api_key_env: None,
                    provider_kind: None,
                    base_url: None,
                    model_name: None,
                    configured: false,
                });
                self.open_provider_picker_modal(
                    i18n::t_simple(&self.lang, "provider-picker-title"),
                    i18n::t_simple(&self.lang, "provider-picker-subtitle-direct"),
                    entries,
                )
            }
        }
    }

    /// Ctrl+Backspace in the provider picker. It used to only claim the key
    /// (returning true) and delete nothing, so the API-key field ignored it.
    pub(super) fn update_provider_picker_filter_word(&mut self, _backspace: bool) -> bool {
        let Some(AppModal::ProviderPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if let Some(step) = modal.api_key_step.as_mut() {
            let start = super::text_utils::previous_word_boundary(&step.input, step.cursor);
            step.input.replace_range(start..step.cursor, "");
            step.cursor = start;
            return true;
        }
        // The search box: this used to do nothing here.
        if edit_filter(&mut modal.filter, FilterEdit::DeleteWord) {
            Self::refilter_provider_picker(modal);
            show_first_match(&mut modal.selected, &mut modal.scroll);
        }
        true
    }
}

/// What the custom-provider form decided, before anything is written.
///
/// `model` is the form's field reduced to what a save can carry: `None` when
/// it was left blank, which is allowed — the provider is saved anyway and its
/// model is picked later (`/provider` lists it; `/model` then asks the
/// endpoint). Never `Some("")`: an empty model reached `client.toml` as a model
/// literally named "".
pub(super) struct CustomProviderSave {
    /// The `providers.json` entry, for direct mode.
    pub entry: blazer_common::llm::DirectProviderCatalogEntry,
    /// The model the save carries, if the form named one.
    pub model: Option<String>,
}

/// The one reading of the custom form both modes agree on.
pub(super) fn custom_provider_save(
    id: &str,
    label: &str,
    base_url: &str,
    model: &str,
    provider_kind: &str,
    api_key_env: Option<&str>,
) -> CustomProviderSave {
    let model = model
        .trim()
        .to_string();
    let model = (!model.is_empty()).then_some(model);
    CustomProviderSave {
        entry: direct_custom_provider_entry(
            id,
            label,
            base_url,
            model.as_deref(),
            provider_kind,
            api_key_env,
        ),
        model,
    }
}

/// The step the server-mode save walks: `model_name` is `None` when the form
/// left the model blank, so `add-provider` goes out without a `modelName` and
/// the server asks the provider for its own list (`needs_manual_model` when it
/// has no `/models` endpoint).
pub(super) fn custom_provider_api_key_step(
    provider_id: &str,
    label: String,
    base_url: String,
    provider_kind: String,
    save: &CustomProviderSave,
    api_key_env: Option<String>,
) -> ApiKeyStep {
    ApiKeyStep {
        provider_id: provider_id.to_string(),
        label: if label.is_empty() {
            provider_id.to_string()
        } else {
            label
        },
        api_key_env,
        provider_kind: Some(provider_kind),
        base_url: Some(base_url),
        model_name: save.model.clone(),
        source: ProviderPickerSource::ServerAddable,
        input: String::new(),
        cursor: 0,
        show_key: false,
    }
}

/// The local entry a custom provider becomes in direct mode. The key never
/// goes in here: `providers.json` is plain config, the key goes to the
/// credential store (or stays in the named env var).
///
/// `model: None` is a provider saved empty: no default model and no list, so
/// nothing is invented for it and its `/models` list is what fills it later.
pub(super) fn direct_custom_provider_entry(
    id: &str,
    label: &str,
    base_url: &str,
    model: Option<&str>,
    provider_kind: &str,
    api_key_env: Option<&str>,
) -> blazer_common::llm::DirectProviderCatalogEntry {
    blazer_common::llm::DirectProviderCatalogEntry {
        id: id.to_string(),
        label: (!label.is_empty()).then(|| label.to_string()),
        base_url: base_url.to_string(),
        default_model: model.map(str::to_string),
        models: model.map(|model| vec![model.to_string()]).unwrap_or_default(),
        api_key_env: api_key_env.map(str::to_string),
        provider: Some(provider_kind.to_string()),
        source: Some(
            if base_url.contains("localhost") || base_url.contains("127.0.0.1") {
                "local"
            } else {
                "cloud"
            }
            .to_string(),
        ),
        ..Default::default()
    }
}

/// Whether the server-mode picker should offer "link a ChatGPT account".
///
/// Only while the server has no `chatgpt` provider. Since a successful link
/// registers one, offering it afterwards would put two rows carrying the same
/// id in the list: one that selects the provider and one that starts a device
/// login for an account already linked.
///
/// Pure so it can be pinned without a live server — the regression it guards
/// against is invisible until an account is actually linked, which is exactly
/// the state a test can reach and a developer usually cannot.
pub(super) fn should_offer_chatgpt_link(providers: &[ServerBackendProviderView]) -> bool {
    !providers.iter().any(|provider| provider.id == "chatgpt")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Built through serde rather than as a literal: this is the shape the
    /// server actually sends, and going through the deserializer exercises the
    /// `#[serde(default)]` fields instead of hand-picking values for them.
    fn provider(id: &str) -> ServerBackendProviderView {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "label": id,
            "provider": "openai_compat",
            "baseUrl": "http://localhost:8081",
            "activeModel": null,
            "models": [],
            "contextSize": null,
        }))
        .expect("the fixture matches the wire shape")
    }

    /// Direct mode had no way to add a provider of your own: the custom
    /// modal only existed in the server branch and only knew how to POST to
    /// the server (2026-10-02, adding PrimaLabs). The entry it writes locally
    /// carries no key — that goes to the credential store.
    #[test]
    fn a_custom_provider_in_direct_mode_is_a_local_entry_without_its_key() {
        let entry = direct_custom_provider_entry(
            "primalabs",
            "PrimaLabs",
            "https://api.primalabs.ai/v1",
            Some("primalabs-ai/MiMo-V2.6-Pro-RL"),
            "openai_compat",
            None,
        );
        assert_eq!(entry.id, "primalabs");
        assert_eq!(entry.label.as_deref(), Some("PrimaLabs"));
        assert_eq!(
            entry.default_model.as_deref(),
            Some("primalabs-ai/MiMo-V2.6-Pro-RL")
        );
        assert_eq!(
            entry.models,
            vec!["primalabs-ai/MiMo-V2.6-Pro-RL".to_string()]
        );
        assert_eq!(entry.provider.as_deref(), Some("openai_compat"));
        assert_eq!(entry.source.as_deref(), Some("cloud"));
        assert!(
            entry.api_key.is_none(),
            "the key never lands in providers.json"
        );

        let local = direct_custom_provider_entry(
            "llama",
            "",
            "http://localhost:8080/v1",
            Some("q"),
            "openai_compat",
            Some("LLAMA_KEY"),
        );
        assert_eq!(local.source.as_deref(), Some("local"));
        assert_eq!(local.label, None);
        assert_eq!(local.api_key_env.as_deref(), Some("LLAMA_KEY"));
    }

    /// 2026-12: a provider had to come with a model. The endpoint is
    /// knowable before its `/models` list is, so the form now saves a provider
    /// with no model and the model is picked later. The save carries `None` for
    /// it — never `Some("")`, which reached `client.toml` as an empty model.
    #[test]
    fn the_custom_form_saves_a_provider_with_no_model_and_carries_none() {
        let save = custom_provider_save(
            "fresh",
            "Fresh",
            "http://192.168.1.50:8081/v1",
            "",
            "openai_compat",
            None,
        );

        assert_eq!(save.model, None, "no model, not an empty model");
        assert_eq!(save.entry.id, "fresh");
        assert_eq!(save.entry.base_url, "http://192.168.1.50:8081/v1");
        assert_eq!(save.entry.default_model, None, "nothing to default to");
        assert!(
            save.entry.models.is_empty(),
            "an empty form must not write a list holding one empty id: {:?}",
            save.entry.models
        );

        // The same form with a model keeps behaving as it did.
        let named = custom_provider_save(
            "fresh",
            "Fresh",
            "http://192.168.1.50:8081/v1",
            "  qwen3.6-35b ",
            "openai_compat",
            None,
        );
        assert_eq!(named.model.as_deref(), Some("qwen3.6-35b"));
        assert_eq!(named.entry.default_model.as_deref(), Some("qwen3.6-35b"));
        assert_eq!(named.entry.models, vec!["qwen3.6-35b".to_string()]);
    }

    /// Server mode: `add_server_provider` drops an empty `modelName`, so the
    /// step is what has to carry `None` — that is what makes the server ask
    /// the provider for its list.
    #[test]
    fn the_server_save_sends_no_model_name_when_the_form_left_it_empty() {
        let save = custom_provider_save(
            "fresh",
            "Fresh",
            "http://192.168.1.50:8081/v1",
            "",
            "openai_compat",
            None,
        );
        let step = custom_provider_api_key_step(
            "fresh",
            "Fresh".into(),
            "http://192.168.1.50:8081/v1".into(),
            "openai_compat".into(),
            &save,
            None,
        );
        assert_eq!(step.model_name, None);
        assert_eq!(
            step.base_url.as_deref(),
            Some("http://192.168.1.50:8081/v1")
        );
        assert!(matches!(
            step.source,
            ProviderPickerSource::ServerAddable
        ));
    }

    /// The form used to refuse this save with
    /// `provider-custom-validation-model-required`. It is allowed now, and it
    /// must not come back as a validation error on the field.
    #[test]
    fn saving_the_custom_form_with_no_model_is_not_a_validation_error() {
        let mut app = App::default();
        app.connection_snapshot = crate::tui::models::BlazerClientTomlConnection {
            mode: Some("server".into()),
            server_url: Some("http://server:8181".into()),
            ..Default::default()
        };
        let mut modal = ProviderCustomModal::with_env(false);
        modal.id = "fresh".into();
        modal.base_url = "http://192.168.1.50:8081/v1".into();
        app.modal = Some(AppModal::ProviderCustom(modal));

        assert!(app.provider_custom_save());
        let Some(AppModal::ProviderCustom(modal)) = app.modal.as_ref() else {
            panic!("the form stays open until the server answers");
        };
        assert_eq!(
            modal.error, None,
            "an empty model is allowed, not a validation error"
        );
    }

    /// A provider added with no model has to be reachable from the picker —
    /// that is where its model is chosen later. The server keeps it configured
    /// and chat-selectable, so the only thing this pins is that the row is
    /// there and says it has no model yet.
    #[test]
    fn a_provider_with_no_models_is_listed_so_one_can_be_picked_later() {
        let mut app = App::default();
        app.connection_snapshot = crate::tui::models::BlazerClientTomlConnection {
            mode: Some("server".into()),
            server_url: Some("http://server:8181".into()),
            ..Default::default()
        };
        app.update_server_backend_cache(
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
            .expect("a provider with no model parses"),
        );

        app.open_provider_picker();
        let modal = picker(&app);
        let fresh = modal
            .entries
            .iter()
            .find(|entry| entry.provider_id == "fresh")
            .expect("a configured provider with no model is still offered");
        assert!(!fresh.current);
        assert_eq!(fresh.model_name, None);
        assert!(
            fresh.detail.starts_with(
                &i18n::t_simple(&app.lang, "provider-no-model").to_string()
            ),
            "the row says it has no model yet: {}",
            fresh.detail
        );
    }

    fn chatgpt_entry() -> ProviderPickerEntry {
        ProviderPickerEntry {
            label: "ChatGPT (suscripción)".into(),
            detail: "Vincula tu cuenta — sin clave de API".into(),
            provider_id: "chatgpt".into(),
            current: false,
            source: ProviderPickerSource::ChatGptAccount,
            api_key_configured: false,
            api_key_env: None,
            provider_kind: None,
            base_url: None,
            model_name: None,
            configured: false,
        }
    }

    fn refilter_for(query: &str) -> ProviderPickerModal {
        refilter_entries(
            vec![
                chatgpt_entry(),
                ProviderPickerEntry {
                    label: "OpenAI API".into(),
                    detail: "openai.com · gpt-4.1".into(),
                    provider_id: "openai".into(),
                    current: false,
                    source: ProviderPickerSource::Direct,
                    api_key_configured: true,
                    api_key_env: None,
                    provider_kind: Some("openai".into()),
                    base_url: Some("https://api.openai.com/v1".into()),
                    model_name: Some("gpt-4.1".into()),
                    configured: true,
                },
            ],
            query,
        )
    }

    fn refilter_entries(entries: Vec<ProviderPickerEntry>, query: &str) -> ProviderPickerModal {
        let mut modal = ProviderPickerModal {
            title: String::new(),
            subtitle: String::new(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: query.into(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            api_key_step: None,
            target: PickerTarget::Active,
        };
        App::refilter_provider_picker(&mut modal);
        modal
    }

    /// 2026-10-03: finding a MiMo Token Plan (Amsterdam) meant going
    /// through several places, because searching "xiaomi" or "mimo" did not show
    /// it. Runs the real search over the real catalogue.
    #[test]
    fn the_real_catalogue_finds_the_xiaomi_token_plan_by_brand_and_by_model() {
        let catalog = blazer_common::llm::load_direct_provider_catalog(None);
        let entries: Vec<ProviderPickerEntry> = catalog
            .into_iter()
            .map(|entry| ProviderPickerEntry {
                label: entry.label.clone().unwrap_or_else(|| entry.id.clone()),
                detail: format!(
                    "{} · {}",
                    entry.base_url,
                    entry.default_model.clone().unwrap_or_default()
                ),
                current: false,
                api_key_env: entry.api_key_env.clone(),
                provider_kind: entry.provider.clone(),
                base_url: Some(entry.base_url.clone()),
                model_name: entry.default_model.clone(),
                provider_id: entry.id,
                source: ProviderPickerSource::Direct,
                api_key_configured: false,
                configured: false,
            })
            .collect();
        assert!(
            entries
                .iter()
                .any(|e| e.provider_id == "xiaomi-token-plan-ams"),
            "the catalogue itself has to list the provider: {:?}",
            entries
                .iter()
                .map(|e| e.provider_id.as_str())
                .filter(|id| id.contains("xiaomi"))
                .collect::<Vec<_>>()
        );
        for query in ["xiaomi", "mimo", "token plan", "ams", "token"] {
            let modal = refilter_entries(entries.clone(), query);
            let ids: Vec<&str> = modal
                .filtered_indices
                .iter()
                .map(|&i| modal.entries[i].provider_id.as_str())
                .collect();
            assert!(
                ids.contains(&"xiaomi-token-plan-ams"),
                "'{query}' did not find it among {ids:?}"
            );
        }
    }

    fn deep_picker(filter: &str) -> App {
        let mut entries: Vec<ProviderPickerEntry> = (0..60)
            .map(|i| ProviderPickerEntry {
                label: format!("Filler {i}"),
                detail: "x".into(),
                provider_id: format!("filler-{i}"),
                current: false,
                source: ProviderPickerSource::Direct,
                api_key_configured: true,
                api_key_env: None,
                provider_kind: None,
                base_url: None,
                model_name: None,
                configured: false,
            })
            .collect();
        for region in ["ams", "cn", "sgp"] {
            entries.push(ProviderPickerEntry {
                label: format!("Xiaomi Token Plan ({region})"),
                detail: "mimo-v2-pro".into(),
                provider_id: format!("xiaomi-token-plan-{region}"),
                current: region == "ams",
                source: ProviderPickerSource::Direct,
                api_key_configured: false,
                api_key_env: None,
                provider_kind: None,
                base_url: Some(format!("https://token-plan-{region}.xiaomimimo.com/v1")),
                model_name: Some("mimo-v2-pro".into()),
                configured: false,
            });
        }
        let mut app = App::default();
        // The user opened the picker on the active provider, near the bottom of a
        // long list, and had scrolled down to it.
        app.modal = Some(AppModal::ProviderPicker(ProviderPickerModal {
            title: String::new(),
            subtitle: String::new(),
            filtered_indices: (0..entries.len()).collect(),
            entries,
            filter: filter.into(),
            regex_error: None,
            selected: 62,
            scroll: 55,
            api_key_step: None,
            target: crate::tui::modals::PickerTarget::Active,
        }));
        app
    }

    fn picker(app: &App) -> &ProviderPickerModal {
        match app.modal.as_ref() {
            Some(AppModal::ProviderPicker(modal)) => modal,
            _ => panic!("no provider picker open"),
        }
    }

    /// 2026-10-03: typing "xiaomi" showed only Singapore; "mimo" showed
    /// China and Singapore but not Europe. The filter found all three — the list
    /// kept the scroll offset of the long list it came from and started partway
    /// down the short one.
    #[test]
    fn typing_a_filter_shows_every_match_from_the_top() {
        let mut app = deep_picker("");
        for ch in "xiaomi".chars() {
            app.update_provider_picker_filter(Some(ch), false);
        }
        let modal = picker(&app);
        assert_eq!(modal.filtered_indices.len(), 3);
        assert_eq!(
            (modal.selected, modal.scroll),
            (0, 0),
            "first match highlighted, list at the top"
        );
    }

    #[test]
    fn the_search_box_deletes_a_word_with_ctrl_backspace() {
        let mut app = deep_picker("xiaomi ams");
        app.update_provider_picker_filter_word(true);
        let modal = picker(&app);
        assert_eq!(modal.filter, "xiaomi ");
        assert_eq!(
            modal.filtered_indices.len(),
            3,
            "the wider search is applied at once"
        );
        assert_eq!((modal.selected, modal.scroll), (0, 0));
    }

    /// The accent fold used to be a hand-written table of accented vowels, so
    /// anything the author had not typed yet stayed accented: `ç` never became
    /// `c` and "Français" could not be found by "francais". A table is a list of
    /// the mistakes somebody has already made.
    #[test]
    fn the_search_fold_covers_more_than_the_vowels() {
        assert_eq!(fold_provider_search_text("Suscripción"), "suscripcion");
        assert_eq!(fold_provider_search_text("Français"), "francais");
        assert_eq!(fold_provider_search_text("über"), "uber");
        assert_eq!(fold_provider_search_text("MÜNCHEN"), "munchen");
        // ñ keeps folding to n. The picker has always done that, and someone
        // typing "manana" expects to find "mañana"; it is a search box, not a
        // spell checker.
        assert_eq!(fold_provider_search_text("mañana"), "manana");
    }

    /// NFC and NFD are the same word in two byte sequences, and which one a
    /// config file or a model happens to emit is not something a search should
    /// depend on.
    #[test]
    fn the_search_fold_does_not_care_how_the_accents_were_encoded() {
        let nfc = "Français";
        let nfd = "Franc\u{301}ais";
        assert_ne!(nfc, nfd, "the two spellings really are different bytes");
        assert_eq!(
            fold_provider_search_text(nfc),
            fold_provider_search_text(nfd)
        );
        assert_eq!(fold_provider_search_text("Suscripción"), "suscripcion");
    }

    /// End to end, on a provider whose OWN name carries the accent. The ChatGPT
    /// row was already findable by "suscripcion" only because its search text
    /// carries a hard-coded alias next to the label.
    #[test]
    fn an_accent_in_the_providers_own_name_is_searchable() {
        let entries = || {
            vec![ProviderPickerEntry {
                label: "Français IA".into(),
                detail: "exemple.fr · grand-v2".into(),
                provider_id: "frax".into(),
                current: false,
                source: ProviderPickerSource::Direct,
                api_key_configured: true,
                api_key_env: None,
                provider_kind: Some("openai_compat".into()),
                base_url: Some("https://api.exemple.fr/v1".into()),
                model_name: Some("grand-v2".into()),
                configured: true,
            }]
        };
        for query in ["francais", "Français", "franc"] {
            let modal = refilter_entries(entries(), query);
            assert_eq!(modal.filtered_indices, vec![0], "query: {query}");
        }
    }

    #[test]
    fn chatgpt_subscription_is_searchable_by_compact_or_split_name() {
        for query in ["chatgpt", "chat gpt"] {
            let modal = refilter_for(query);
            assert_eq!(modal.filtered_indices, vec![0], "query: {query}");
        }
    }

    #[test]
    fn subscription_search_is_accent_insensitive_and_keeps_short_alias() {
        for query in ["sus", "suscripcion"] {
            let modal = refilter_for(query);
            assert_eq!(modal.filtered_indices, vec![0], "query: {query}");
        }
    }

    #[test]
    fn provider_search_still_supports_regex_and_reports_invalid_patterns() {
        assert_eq!(refilter_for("gpt-4\\.1").filtered_indices, vec![1]);
        let modal = refilter_for("[");
        assert!(modal.filtered_indices.is_empty());
        assert!(modal.regex_error.is_some());
    }

    #[test]
    fn the_link_entry_is_offered_while_no_account_is_registered() {
        assert!(should_offer_chatgpt_link(&[provider("opencode-go")]));
    }

    #[test]
    fn the_link_entry_disappears_once_the_server_registered_the_account() {
        // Otherwise the list holds two rows with id "chatgpt": the real
        // provider, and a device login for an account that is already linked.
        assert!(!should_offer_chatgpt_link(&[
            provider("opencode-go"),
            provider("chatgpt"),
        ]));
    }

    #[test]
    fn an_empty_server_still_offers_the_link() {
        assert!(should_offer_chatgpt_link(&[]));
    }
}

/// Result of the background `/provider models` fetch in direct mode. It
/// carries the session it was asked from, so switching panels before the
/// network answers does not deliver the list to the wrong one.
pub(super) struct ModelsOutcome {
    pub session_id: String,
    pub message: String,
}

/// The text a finished direct-mode `/provider models` leaves in the chat.
pub(super) fn provider_models_message(
    lang: &unic_langid::LanguageIdentifier,
    base_url: &str,
    result: Result<Vec<String>, String>,
) -> String {
    match result {
        Ok(models) => {
            let preview = models
                .iter()
                .take(20)
                .map(|model| format!("  - {model}"))
                .collect::<Vec<_>>()
                .join("\n");
            let suffix = if models.len() > 20 {
                let count = models.len() - 20;
                crate::tui::i18n::t(
                    lang,
                    "provider-models-more-suffix",
                    &[("count", &count)],
                )
                .to_string()
            } else {
                String::new()
            };
            crate::tui::i18n::t(
                lang,
                "provider-models-direct-header",
                &[
                    ("url", &base_url.to_string()),
                    ("preview", &preview),
                    ("suffix", &suffix),
                ],
            )
            .to_string()
        }
        Err(error) => crate::tui::i18n::t(
            lang,
            "provider-models-direct-failed",
            &[("error", &error)],
        )
        .to_string(),
    }
}

impl App {
    /// Drain the background `/provider models` results, one per requesting
    /// session. Called once per frame, like the probe and recap inboxes.
    pub(super) fn poll_models_inbox(&mut self) -> bool {
        let finished = match self.models_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for outcome in finished {
            if let Some(session) = self.sessions.get_mut(&outcome.session_id) {
                session.messages.push(ChatMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: MessageRole::System,
                    content: outcome.message,
                    thinking: None,
                    tools: vec![],
                    attachments: vec![],
                    kind: None,
                    timestamp: chrono::Utc::now(),
                });
            }
        }
        true
    }
}

#[cfg(test)]
mod models_inbox_tests {
    use super::*;

    #[test]
    fn the_finished_fetch_is_a_normal_models_message() {
        let text = provider_models_message(
            &crate::tui::i18n::lang_es(),
            "http://localhost:8081",
            Ok(vec!["m1".into(), "m2".into()]),
        );
        assert!(text.contains("m1") && text.contains("m2"), "{text}");
        assert!(text.contains("/model"), "{text}");
    }

    #[test]
    fn the_result_lands_in_the_session_that_asked() {
        let mut app = App::default();
        let session_id = app.active_session_id.clone().unwrap();
        app.models_inbox
            .lock()
            .unwrap()
            .push(ModelsOutcome {
                session_id: session_id.clone(),
                message: "lista lista".into(),
            });
        assert!(app.poll_models_inbox());
        let messages = &app.sessions.get(&session_id).unwrap().messages;
        assert_eq!(
            messages.last().map(|message| message.content.as_str()),
            Some("lista lista")
        );
        assert!(!app.poll_models_inbox(), "an empty inbox changes nothing");
    }

    /// Choosing a provider is half the job: the flow the task asked for is
    /// provider → its models → that model's effort. It used to stop at the
    /// provider — the list only opened with a second `/model` — so the effort
    /// question never came.
    #[tokio::test]
    async fn choosing_a_provider_asks_for_its_model_next() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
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
                        "id": "opencode-go",
                        "label": "OpenCode Go",
                        "provider": "opencode",
                        "baseUrl": "http://opencode",
                        "activeModel": "deepseek-v4-flash",
                        "models": ["deepseek-v4-flash", "kimi-k3"]
                    }
                ]
            }))
            .unwrap(),
        );
        app.set_focused_session_pair(Some("local".into()), Some("inkling-2-mini".into()))
            .unwrap();
        let entry = |id: &str, label: &str, current: bool| ProviderPickerEntry {
            label: label.into(),
            detail: id.into(),
            provider_id: id.into(),
            current,
            source: ProviderPickerSource::Server,
            api_key_configured: true,
            api_key_env: None,
            provider_kind: None,
            base_url: Some(format!("http://{id}")),
            model_name: None,
            configured: true,
        };
        app.open_provider_picker_modal(
            "Proveedores",
            "server",
            vec![
                entry("local", "Local", true),
                entry("opencode-go", "OpenCode Go", false),
            ],
        );
        assert!(app.move_provider_picker_selection(1));

        assert!(app.confirm_provider_picker().await);

        assert_eq!(
            app.session_model_pair().1.as_deref(),
            Some("opencode-go"),
            "the session moved to the chosen provider"
        );
        let Some(AppModal::ModelPicker(modal)) = app.modal.as_ref() else {
            panic!("choosing a provider must ask for its model next");
        };
        assert_eq!(
            modal.all_models,
            vec!["deepseek-v4-flash".to_string(), "kimi-k3".to_string()],
            "the list of the provider that was chosen"
        );
    }
}
