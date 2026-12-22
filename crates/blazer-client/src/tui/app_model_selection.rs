use super::list_filter::{edit_filter, show_first_match, FilterEdit};
use super::*;

/// What an effort selector draws for one `(provider, model)` pair: its rows,
/// the row it starts on, and the line that names the pair.
///
/// One answer for two places — the standalone `/effort` selector and the model
/// picker's second step (lote 191, decision 7) — so the step can never offer a
/// ladder the order would not.
pub(super) struct EffortLadder {
    pub(super) options: Vec<EffortPickerOption>,
    pub(super) selected: usize,
    pub(super) subtitle: String,
}

impl App {
    pub(super) fn refilter_model_picker(modal: &mut ModelPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;
        // The kind comes first: a selector offers its own models and, in chat,
        // the ones nobody describes (lote 195). The text filter then narrows
        // what is offered; it can never bring back a kind this selector does
        // not serve.
        let offered = modal.offered_indices();

        if filter.is_empty() {
            modal.filtered_indices = offered;
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = offered
                        .into_iter()
                        .filter(|idx| {
                            // Either spelling finds it: people type `k2p7` as
                            // often as they type "Kimi".
                            let label = modal
                                .model_labels
                                .get(*idx)
                                .and_then(Option::as_ref)
                                .map(String::as_str)
                                .unwrap_or("");
                            let model = &modal.all_models[*idx];
                            regexes
                                .iter()
                                .all(|regex| regex.is_match(model) || regex.is_match(label))
                        })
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

    /// Ctrl+A in the model picker: offer every kind, or go back to the ones
    /// this selector serves. The way out when the resolved kind is wrong — a
    /// provider that declares nothing, a model newer than every table.
    pub(super) fn toggle_model_picker_kinds(&mut self) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        modal.show_all = !modal.show_all;
        Self::refilter_model_picker(modal);
        show_first_match(&mut modal.selected, &mut modal.scroll);
        true
    }

    pub(super) fn update_model_picker_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        // The effort step draws no filter box, so a letter typed on it is not
        // filtering the models behind the person's back (lote 191, decision 7).
        if modal.effort.is_some() {
            return true;
        }

        if let Some(edit) = FilterEdit::from_keys(push, backspace) {
            if edit_filter(&mut modal.filter, edit) {
                Self::refilter_model_picker(modal);
                show_first_match(&mut modal.selected, &mut modal.scroll);
            }
        }
        true
    }

    /// Text pasted while the model picker is open: the filter, as one line.
    pub(super) fn model_picker_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.effort.is_some() {
            return true;
        }
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        modal.filter.push_str(&text);
        Self::refilter_model_picker(modal);
        show_first_match(&mut modal.selected, &mut modal.scroll);
        true
    }

    pub(super) fn current_model_picker_model(&self) -> Option<String> {
        let Some(AppModal::ModelPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let model_idx = *modal.filtered_indices.get(modal.selected)?;
        modal.all_models.get(model_idx).cloned()
    }

    pub(super) fn normalize_reasoning_effort_arg(
        value: &str,
        lang: &unic_langid::LanguageIdentifier,
    ) -> std::result::Result<Option<String>, String> {
        let normalized = value.trim().to_lowercase();
        if normalized.is_empty()
            || matches!(normalized.as_str(), "auto" | "default" | "clear" | "off")
        {
            return Ok(None);
        }

        if matches!(
            normalized.as_str(),
            "minimal" | "low" | "medium" | "high" | "max" | "none" | "on" | "xhigh"
        ) {
            return Ok(Some(normalized));
        }

        Err(i18n::t(lang, "effort-unknown-value", &[("value", &value)]).to_string())
    }

    pub(super) fn current_reasoning_effort_status(&mut self) -> String {
        match self.resolved_connection_mode_snapshot().as_str() {
            "server" => match self.refresh_server_backend_state() {
                Ok(state) => {
                    // What this TUI actually sends wins: the effort it chose for
                    // this pair rides every request. Only when it has none does
                    // the server's own per-model value answer — that is the level
                    // the relay would apply. Reporting the server's value while
                    // sending another was the shape of the old bug.
                    let current = self
                        .scoped_effort_for_active_pair()
                        .or_else(|| {
                            state
                                .providers
                                .iter()
                                .find(|provider| provider.id == state.active_provider_id)
                                .and_then(|provider| provider.reasoning_effort_for_active_model())
                        })
                        .unwrap_or_else(|| "auto".into());
                    let model = state.active_model.clone().unwrap_or_default();
                    i18n::t(
                        &self.lang,
                        "effort-status-server",
                        &[
                            ("effort", &current),
                            ("provider", &Self::server_provider_display_name(&state)),
                            ("model", &model),
                        ],
                    )
                    .to_string()
                }
                Err(error) => i18n::t(&self.lang, "effort-status-read-failed", &[("error", &error)])
                    .to_string(),
            },
            _ => {
                let current = self
                    .scoped_effort_for_active_pair()
                    .unwrap_or_else(|| "auto".into());
                i18n::t(&self.lang, "effort-status-direct", &[("effort", &current)]).to_string()
            }
        }
    }

    /// The effort the model will actually use, as a label ("auto" when unset).
    /// Read from the snapshot/state, not disk, so a mid-turn comparison is
    /// about this process's own settings.
    fn current_reasoning_effort_value(&self) -> String {
        self.scoped_effort_for_active_pair()
            .unwrap_or_else(|| "auto".into())
    }

    /// The ONE line a provider → model → effort picker flow says when it ends
    /// (encargo 270, 4): the pair and the effort ACTUALLY in force, not what
    /// the modals had highlighted — so a cancel midway says what is really
    /// set. The context warning rides with it when the new model's window is
    /// undeclared, as it did on the model's own line.
    pub(super) fn session_config_summary(&self) -> String {
        let (provider, model) = self.active_provider_and_model();
        let effort = self.effort_display_label(&self.current_reasoning_effort_value());
        let mut line = i18n::t(
            &self.lang,
            "session-config-current",
            &[
                ("provider", &provider),
                ("model", &model),
                ("effort", &effort),
            ],
        )
        .to_string();
        // A change made while the agent works lands on the next turn; the
        // per-step lines said so and the single line must too.
        if self.is_agent_busy() {
            line.push_str(&super::commands::next_turn_note(&self.lang, true));
        }
        if !self.context_is_declared() && !model.is_empty() {
            line = i18n::t(
                &self.lang,
                "model-context-unknown",
                &[("msg", &line), ("model", &model)],
            )
            .to_string();
        }
        line
    }

    /// Whether the effort a picker rung asked for is the one in force now —
    /// false when the save failed, so the setter's error still gets shown
    /// next to the flow's closing line instead of being swallowed by it
    /// (encargo 270, 4).
    pub(super) fn effort_took(&self, asked: Option<&str>) -> bool {
        let Some(asked) = asked else {
            // The «Default» rung sets nothing; there is nothing to fail.
            return true;
        };
        let Ok(wanted) = Self::normalize_reasoning_effort_arg(asked, &self.lang) else {
            return false;
        };
        let wanted = wanted.as_deref().unwrap_or("auto");
        self.current_reasoning_effort_value() == wanted
    }

    /// The effort this client sends for the pair in force, if it sends one.
    ///
    /// "This client's own" is the effort that speaks for that pair: a flat
    /// value written next to another provider's model no longer rides the
    /// request, so reporting it would name a level nothing sends.
    fn scoped_effort_for_active_pair(&self) -> Option<String> {
        let (provider, model) = self.active_provider_and_model();
        let provider = provider.trim();
        Self::connection_effort_for_pair(
            &self.connection_snapshot,
            (!provider.is_empty()).then_some(provider),
            &model,
        )
    }

    /// Resolves (provider_id, model) for reasoning-effort capability lookups
    /// (`valid_efforts_for_provider`), covering both connection modes. Empty
    /// strings when unknown fall back to the generic OpenAI-compatible entry.
    ///
    /// The pair is the one the SESSION is on, not the one the server happens to
    /// have active: `/model` writes the session's pair (`set_focused_session_pair`)
    /// and leaves the server's alone, so reading the server's state named the
    /// previous model — the header of the effort picker said `inkling-2-mini`
    /// right after `gpt-6.2-sol` was chosen (2026-12-03) — and offered that
    /// other model's ladder. `provider_model_identity` is the same resolution
    /// `/status` and the relay request use, so the three cannot disagree.
    pub(super) fn active_provider_and_model(&self) -> (String, String) {
        let (_, provider, model) = super::commands::provider_model_identity(self);
        (provider.unwrap_or_default(), model.unwrap_or_default())
    }

    pub(super) fn set_reasoning_effort_for_current_connection(
        &mut self,
        value: Option<&str>,
    ) -> String {
        let Some(value) = value else {
            return self.current_reasoning_effort_status();
        };

        let effort = match Self::normalize_reasoning_effort_arg(value, &self.lang) {
            Ok(effort) => effort,
            Err(error) => return error,
        };

        let label = effort.as_deref().unwrap_or("auto");
        // The confirmation reads like the row the person chose: the picker's
        // word («Muy alto»), not the wire's (`xhigh`) (review of lot 66, B8).
        let shown = effort
            .as_deref()
            .map(|value| self.effort_display_label(value))
            .unwrap_or_else(|| label.to_string());
        let effort_before = self.current_reasoning_effort_value();
        let next_turn = if self.is_agent_busy() && effort_before != label {
            super::commands::next_turn_note(&self.lang, true)
        } else {
            String::new()
        };

        // The pair this level is being chosen for, read once: the ladder check
        // and the record both need it, and both must be about the same model.
        let (pair_provider, pair_model) = self.active_provider_and_model();

        // Warn if the chosen effort isn't valid for the current provider/model.
        //
        // The ladder is read the same way the picker reads it
        // (`effort_values_for`): what the server announced for this model
        // first, then the catalogue. The heuristic table alone said `xhigh`
        // "may not be supported" on a model whose models.dev entry
        // lists it explicitly — a warning that is wrong is worse than none,
        // because the next real one gets ignored too. And reading only the
        // catalogue made the note contradict the picker: on 2026-11-30 the
        // server's llama.cpp announced `minimal`, the picker offered it, and
        // `/effort minimal` was answered with the table's
        // "low | medium | high | max".
        let provider_warning = if let Some(effort_str) = effort.as_deref() {
            let (valid, provider_name): (Vec<String>, String) =
                match self.effort_values_for(&pair_provider, &pair_model) {
                    Some(values) => (values, pair_model.clone()),
                    None => {
                        let (valid, name) = valid_efforts_for_provider(&pair_provider, &pair_model);
                        (
                            valid.iter().map(|value| value.to_string()).collect(),
                            name.to_string(),
                        )
                    }
                };
            if !valid.iter().any(|value| value == effort_str) {
                let valid_joined = valid.join(" | ");
                Some(format!(
                    "  {}",
                    tr!(
                        self,
                        "effort-not-valid",
                        effort = effort_str,
                        provider = &provider_name,
                        valid = valid_joined
                    )
                ))
            } else {
                None
            }
        } else {
            None
        };

        match self.resolved_connection_mode_snapshot().as_str() {
            // Server mode: the effort is saved on THIS connection and sent
            // with every request the relay forwards for that model. It used to
            // be pushed into the server's model config, which changed the web's
            // and every sub-agent's effort because the model is shared there.
            //
            // The pair is recorded with it. The flat value is one per
            // connection, so without saying WHICH model it is for it would
            // either follow every model (the old behaviour, and the bug: `high`
            // chosen for deepseek also ran `gpt-6.2-sol`) or apply to none.
            "server" => match self.update_client_connection(|connection| {
                connection.reasoning_effort = effort.clone();
                connection.reasoning_effort_provider = Some(pair_provider.trim().to_string())
                    .filter(|provider| !provider.is_empty());
                connection.reasoning_effort_model = Some(pair_model.trim().to_string())
                    .filter(|model| !model.is_empty());
                if !pair_provider.trim().is_empty() {
                    connection.server_provider = Some(pair_provider.trim().to_string());
                }
                if !pair_model.trim().is_empty() {
                    connection.server_model = Some(pair_model.trim().to_string());
                }
            }) {
                Ok(path) => {
                    let base = i18n::t(
                        &self.lang,
                        "effort-set-server",
                        &[("effort", &shown), ("path", &path)],
                    )
                    .to_string();
                    let mut message = if let Some(warn) = provider_warning {
                        format!("{}{}", base, warn)
                    } else {
                        base
                    };
                    message.push_str(&next_turn);
                    message
                }
                Err(error) => {
                    i18n::t(&self.lang, "effort-save-failed", &[("error", &error)]).to_string()
                }
            },
            _ => match self.update_client_connection(|connection| {
                connection.mode = Some("direct".into());
                connection.reasoning_effort = effort.clone();
                // Same rule as the server arm: the level belongs to this model.
                // The session's pair, not the file's, because a session may be
                // on another model and `/effort` answers about the one on
                // screen — moving `provider`/`model` instead would move the
                // process default with it, which `/model` deliberately does not
                // do.
                connection.reasoning_effort_provider = Some(pair_provider.trim().to_string())
                    .filter(|provider| !provider.is_empty());
                connection.reasoning_effort_model = Some(pair_model.trim().to_string())
                    .filter(|model| !model.is_empty());
            }) {
                Ok(path) => {
                    let base =
                        i18n::t(&self.lang, "effort-set-direct", &[("effort", &shown), ("path", &path)])
                            .to_string();
                    let mut message = if let Some(warn) = provider_warning {
                        format!("{}{}", base, warn)
                    } else {
                        base
                    };
                    message.push_str(&next_turn);
                    message
                }
                Err(error) => {
                    i18n::t(&self.lang, "effort-save-failed", &[("error", &error)]).to_string()
                }
            },
        }
    }

    pub(super) fn set_model_for_current_connection(&mut self, model: &str) -> String {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return tr!(self, "model-usage").into_owned();
        }

        let identity_before = super::commands::provider_model_identity(self);
        let mut msg = match self.resolved_connection_mode_snapshot().as_str() {
            "server" => {
                // The model is a property of the session. `/model` no longer
                // calls `select`, which moved the whole server's active model
                // and every other session with it.
                //
                // The provider is the model's own when another one serves it:
                // keeping the previous provider gave the new model the old
                // endpoint's window and sent it where it does not exist.
                let provider_id = self
                    .serving_provider_for_model(trimmed)
                    .or_else(|| self.session_model_pair().1)
                    .or_else(|| {
                        self.server_backend_state
                            .as_ref()
                            .map(|state| state.active_provider_id.clone())
                    })
                    .or_else(|| {
                        self.refresh_server_backend_state()
                            .ok()
                            .map(|state| state.active_provider_id)
                    });
                let Some(provider_id) = provider_id else {
                    return tr!(self, "model-no-active-provider").into_owned();
                };
                match self.set_focused_session_pair(Some(provider_id), Some(trimmed.to_string())) {
                    Ok(()) => {
                        self.persist_focused_session_pair();
                        tr!(self, "model-active-session", model = trimmed).to_string()
                    }
                    Err(error) => return error,
                }
            }
            _ => match self.set_focused_session_pair(None, Some(trimmed.to_string())) {
                Ok(()) => {
                    self.persist_focused_session_pair();
                    tr!(self, "model-active-session", model = trimmed).to_string()
                }
                // A refused change is not a change: do not append the
                // context/next-turn notes to the refusal notice.
                Err(error) => return error,
            },
        };

        // A model set while the agent works lands on the next turn; choosing
        // the same one again is not a change and must not claim one.
        if self.is_agent_busy()
            && super::commands::provider_model_identity(self) != identity_before
        {
            msg.push_str(&super::commands::next_turn_note(&self.lang, true));
        }

        self.invalidate_max_context_cache();
        if !self.context_is_declared() {
            let model_name = self.active_model_name().unwrap_or_default();
            return tr!(self, "model-context-unknown", msg = msg, model = model_name).into_owned();
        }
        msg
    }

    /// The full effort vocabulary, unfiltered. "Default" (value `None`) isn't
    /// part of the wire vocabulary — it's a sentinel meaning "use the
    /// provider/model's own default" — so it's always kept regardless of
    /// capability filtering.
    ///
    /// `value` is the rung as the API spells it (`none`, `low`, `on`…): that is
    /// what goes on the wire, and a translated value would be rejected. The
    /// `label` is the person's word for it, and it is the same word the web's
    /// selector paints for the same rung — one model, one ladder, named one way
    /// on both surfaces (lote 66: the TUI said `none`/`low` where the web said
    /// «Desactivado»/«Bajo», and the TUI had no `on` rung at all, so a
    /// thinking on/off endpoint could not be turned back on from here).
    fn all_effort_picker_options(lang: &unic_langid::LanguageIdentifier) -> Vec<EffortPickerOption> {
        let detail = |key: &str| i18n::t_simple(lang, key).to_string();
        let rung = |value: &str, label_key: &str, detail_key: &str| EffortPickerOption {
            label: i18n::t_simple(lang, label_key).to_string(),
            value: Some(value.into()),
            detail: detail(detail_key),
        };
        vec![
            EffortPickerOption {
                label: i18n::t_simple(lang, "effort-option-default").to_string(),
                value: None,
                detail: detail("effort-detail-default"),
            },
            rung("none", "effort-label-none", "effort-detail-none"),
            rung("on", "effort-label-on", "effort-detail-on"),
            rung("minimal", "effort-label-minimal", "effort-detail-minimal"),
            rung("low", "effort-label-low", "effort-detail-low"),
            rung("medium", "effort-label-medium", "effort-detail-medium"),
            rung("high", "effort-label-high", "effort-detail-high"),
            rung("xhigh", "effort-label-xhigh", "effort-detail-xhigh"),
            rung("max", "effort-label-max", "effort-detail-max"),
        ]
    }

    /// The picker's word for a stored effort value, so a confirmation reads
    /// like the row the person chose («Muy alto») and not like the wire
    /// (`xhigh`). A value the picker has no row for is shown as it is.
    pub(super) fn effort_display_label(&self, value: &str) -> String {
        Self::all_effort_picker_options(&self.lang)
            .into_iter()
            .find(|option| option.value.as_deref() == Some(value))
            .map(|option| option.label)
            .unwrap_or_else(|| value.to_string())
    }

    /// Keeps "Default" plus only the options the given provider/model
    /// combination actually supports (`valid_efforts_for_provider`), instead
    /// of showing all 7 levels for every provider regardless of what the
    /// upstream API accepts.
    /// The reasoning ladder models.dev publishes for this exact model.
    ///
    /// Preferred over `valid_efforts_for_provider`, which is a hand-written
    /// table of substring guesses ("contains deepseek", "contains kimi"). The
    /// catalogue states the answer per model, and the difference is not
    /// academic: OpenCode Zen accepts `max` on `muse-spark-1.3` and rejects it
    /// on `muse-spark-1.3-contributor-free` with
    /// `reasoning_effort 'max' is not supported ... Supported values:
    /// [minimal, low, medium, high, xhigh]`. No name-matching rule could have
    /// told those two apart.
    pub(super) fn catalog_effort_values(provider_id: &str, model: &str) -> Option<Vec<String>> {
        blazer_common::llm::catalog_effort_ladder(provider_id, model)
    }

    fn filter_effort_options_for_provider(
        options: Vec<EffortPickerOption>,
        provider_id: &str,
        model: &str,
    ) -> Vec<EffortPickerOption> {
        // The catalogue is a fact; the table below is a heuristic. Facts first.
        if let Some(values) = Self::catalog_effort_values(provider_id, model) {
            return Self::filter_effort_options_to_values(options, &values);
        }
        let (valid, _provider_name) = valid_efforts_for_provider(provider_id, model);
        options
            .into_iter()
            .filter(|opt| match opt.value.as_deref() {
                None => true,
                Some(value) => valid.contains(&value),
            })
            .collect()
    }

    /// Keep «Default» plus only the values `values` lists.
    fn filter_effort_options_to_values(
        options: Vec<EffortPickerOption>,
        values: &[String],
    ) -> Vec<EffortPickerOption> {
        options
            .into_iter()
            .filter(|opt| match opt.value.as_deref() {
                None => true,
                Some(value) => values.iter().any(|allowed| allowed == value),
            })
            .collect()
    }

    /// Which reasoning-effort values the model takes, as far as this process can
    /// tell. In server mode the server answers first: it is the only side that
    /// knows the models it alone carries, and asking the local catalogue made
    /// those settle for the generic levels. A server that says nothing (an older
    /// build, or a model nobody describes) leaves the catalogue in charge.
    pub(super) fn effort_values_for(&self, provider_id: &str, model: &str) -> Option<Vec<String>> {
        if self.resolved_connection_mode_snapshot() == "server" {
            if let Some(values) = self.server_backend_state.as_ref().and_then(|state| {
                state
                    .providers
                    .iter()
                    .find(|provider| provider.id == provider_id)
                    .and_then(|provider| provider.effort_values_for_model(model))
            }) {
                return Some(values);
            }
        }
        Self::catalog_effort_values(provider_id, model)
    }

    pub(super) fn open_effort_picker(&mut self) -> String {
        let (provider_id, model) = self.active_provider_and_model();
        self.open_effort_picker_for(&provider_id, &model)
    }

    /// The effort selector for ONE `(provider, model)` pair: the one the
    /// session is on, or the one `/model` has just chosen. Everything it shows
    /// comes from that pair — the header, the ladder, the row under the cursor
    /// — so a stale `App`-wide answer cannot leak into it.
    ///
    /// `selected` starts on the effort in force, not on «Default»: the picker
    /// is opened right after choosing a model, and Enter must keep the effort
    /// instead of turning it off. Esc still leaves everything as it was.
    pub(super) fn effort_ladder_for(&self, provider_id: &str, model: &str) -> EffortLadder {
        let in_force = self.effort_in_force_for(provider_id, model);
        let mut options = match self.effort_values_for(provider_id, model) {
            Some(values) => Self::filter_effort_options_to_values(
                Self::all_effort_picker_options(&self.lang),
                &values,
            ),
            // Nobody described this model: the hand-written table is the last
            // resort, exactly as before.
            None => Self::filter_effort_options_for_provider(
                Self::all_effort_picker_options(&self.lang),
                provider_id,
                model,
            ),
        };
        // «Default» said «usa el valor del provider/modelo», which answers
        // nothing. When the configuration names the effort this exact model
        // runs, the row says which one it is.
        if let Some(configured) = self.model_configured_effort(provider_id, model) {
            for option in options.iter_mut().filter(|option| option.value.is_none()) {
                option.detail = i18n::t(
                    &self.lang,
                    "effort-detail-default-model",
                    &[("effort", &configured)],
                )
                .to_string();
            }
        }
        let selected = in_force
            .as_deref()
            .and_then(|effort| {
                options
                    .iter()
                    .position(|option| option.value.as_deref() == Some(effort))
            })
            .unwrap_or(0);
        let label = self.effort_picker_provider_label(provider_id);
        let in_force_label = in_force.clone().unwrap_or_else(|| "auto".to_string());
        // The subtitle names the effort the way the rows below it do.
        let in_force_shown = in_force
            .as_deref()
            .map(|value| self.effort_display_label(value))
            .unwrap_or_else(|| in_force_label.clone());
        let subtitle = i18n::t(
            &self.lang,
            "effort-picker-pair",
            &[
                ("provider", &label),
                ("model", &model),
                ("effort", &in_force_shown),
            ],
        )
        .to_string();

        EffortLadder {
            options,
            selected,
            subtitle,
        }
    }

    /// `/effort`'s own selector, opened on the pair the session is on.
    pub(super) fn open_effort_picker_for(&mut self, provider_id: &str, model: &str) -> String {
        let ladder = self.effort_ladder_for(provider_id, model);
        self.modal = Some(AppModal::EffortPicker(EffortPickerModal {
            title: i18n::t_simple(&self.lang, "effort-picker-title").to_string(),
            subtitle: ladder.subtitle,
            filtered_indices: (0..ladder.options.len()).collect(),
            options: ladder.options,
            filter: String::new(),
            selected: ladder.selected,
            kind: EffortPickerKind::Effort,
        }));
        self.modal_scroll = 0;
        // Nothing for the chat: the legend is on the selector's border, and an
        // announcement per opening filled the conversation (lote 70).
        String::new()
    }

    /// The effort that would ride the next request for this pair: this
    /// client's own when the pair is the one the session is on (it travels in
    /// every request, in both modes), else whatever the configuration names for
    /// that exact model.
    fn effort_in_force_for(&self, provider_id: &str, model: &str) -> Option<String> {
        let (active_provider, active_model) = self.active_provider_and_model();
        if active_provider == provider_id && active_model == model {
            let current = self.current_reasoning_effort_value();
            if current != "auto" {
                return Some(current);
            }
        }
        self.model_configured_effort(provider_id, model)
    }

    /// The effort the configuration names for this model, when it names one:
    /// the server's per-model map in server mode (`model_reasoning_efforts`),
    /// and nothing in direct mode, where `[connection]` carries a single flat
    /// value for the endpoint rather than one per model.
    fn model_configured_effort(&self, provider_id: &str, model: &str) -> Option<String> {
        let state = self.server_backend_state.as_ref()?;
        let provider = state
            .providers
            .iter()
            .find(|provider| provider.id == provider_id)?;
        crate::tui::models::lookup_model_value(&provider.model_reasoning_efforts, model)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    }

    /// The provider's human name for the picker's header: the label the
    /// server lists it under («ChatGPT (suscripción)», «PrimaLabs»), else the
    /// id, never the wire kind — «OpenAI-compatible» names no provider and
    /// reads as if the model had moved to another one.
    fn effort_picker_provider_label(&self, provider_id: &str) -> String {
        let label = self
            .server_backend_state
            .as_ref()
            .and_then(|state| {
                state
                    .providers
                    .iter()
                    .find(|provider| provider.id == provider_id)
                    .map(|provider| provider.label.clone())
            })
            .or_else(|| {
                let cwd = std::env::current_dir().ok();
                blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref())
                    .iter()
                    .find(|entry| entry.id == provider_id)
                    .and_then(|entry| entry.label.clone())
            })
            .map(|label| label.trim().to_string())
            .filter(|label| !label.is_empty());
        match label {
            Some(label) if label != provider_id => format!("{label} ({provider_id})"),
            Some(label) => label,
            None if provider_id.is_empty() => {
                i18n::t_simple(&self.lang, "effort-picker-no-provider").to_string()
            }
            None => provider_id.to_string(),
        }
    }

    /// Text pasted while the effort picker is open: the filter, as one line.
    pub(super) fn effort_picker_paste_text(&mut self, text: &str) -> bool {
        let Some(AppModal::EffortPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        let text = crate::tui::paste::paste_line(text);
        if text.is_empty() {
            return false;
        }
        modal.filter.push_str(&text);
        modal.selected = 0;
        // The same re-filter the last typed character runs, with no edit: the
        // filter is already what the paste left there.
        self.update_effort_picker_filter(None, false)
    }

    pub(super) fn update_effort_picker_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(AppModal::EffortPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        if let Some(edit) = FilterEdit::from_keys(push, backspace) {
            if edit_filter(&mut modal.filter, edit) {
                // This list has no scroll offset of its own, only a highlight.
                modal.selected = 0;
            }
        }

        let fragments: Vec<String> = modal
            .filter
            .split_whitespace()
            .map(|fragment| fragment.to_lowercase())
            .collect();
        if fragments.is_empty() {
            modal.filtered_indices = (0..modal.options.len()).collect();
        } else {
            modal.filtered_indices = modal
                .options
                .iter()
                .enumerate()
                .filter(|(_, option)| {
                    let haystack = format!(
                        "{} {} {}",
                        option.label,
                        option.value.as_deref().unwrap_or("default"),
                        option.detail
                    )
                    .to_lowercase();
                    fragments.iter().all(|fragment| haystack.contains(fragment))
                })
                .map(|(idx, _)| idx)
                .collect();
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
        }
        true
    }

    pub(super) fn move_effort_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::EffortPicker(modal)) = self.modal.as_mut() else {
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

    /// Enter in the borrowed selector. `/effort` keeps its own handler; the
    /// orders that borrow the widget dispatch from `confirm_choice_picker`.
    pub(super) fn confirm_effort_picker(&mut self) -> bool {
        match self.modal.as_ref() {
            Some(AppModal::EffortPicker(_)) => self.confirm_choice_picker(),
            _ => false,
        }
    }

    /// `/effort`'s own answer: set the reasoning effort of the active model.
    pub(super) fn confirm_effort_choice(&mut self) -> bool {
        let Some(AppModal::EffortPicker(modal)) = self.modal.as_ref() else {
            return false;
        };
        let Some(&option_idx) = modal.filtered_indices.get(modal.selected) else {
            let msg = tr!(self, "effort-none-match-filter").into_owned();
            self.push_system_message(msg);
            return true;
        };
        let value = modal.options[option_idx].value.clone();
        self.close_modal();
        let message = self.set_reasoning_effort_for_current_connection(value.as_deref());
        self.push_system_message(message);
        true
    }

    pub(super) fn apply_mode_selection(&mut self, idx: usize) {
        if let Some(&new_mode) = super::session_mode::PICKER_MODES.get(idx) {
            self.set_active_session_mode(new_mode);
            let msg = tr!(self, "mode-changed-to", mode = self.display_mode_name()).into_owned();
            self.push_system_message(msg);
        }
        self.mode_menu_selected = None;
    }

    pub(super) fn open_mode_picker(&mut self) {
        let modes = super::session_mode::PICKER_MODES;
        let selected = modes
            .iter()
            .position(|mode| *mode == self.display_mode_name())
            .or_else(|| modes.iter().position(|mode| *mode == "chat"))
            .unwrap_or(0);
        self.mode_menu_selected = Some(selected);
    }
}

#[cfg(test)]
mod effort_picker_filter_tests {
    use super::*;

    // Regression: showing the full 7-option list let users pick a level the
    // provider rejects (a live 400) or silently ignores. DeepSeek only supports
    // {none, high, max} — low/medium collapse upstream.
    //
    // MiniMax exposes no reasoning knob at all: the m2 line is thinking-only, so
    // it cannot be turned off and has no tiers to choose between. It used to be
    // listed as supporting exactly "none", which was backwards — that advertised
    // the one setting the model cannot honour. Only "Default" survives now.
    // The picker used to hand out options in the order they were typed — `none`
    // below `high`, `max` above `xhigh` — so the ladder read as noise in the
    // modal. Weakest to strongest, always: Default, none, on, minimal, low,
    // medium, high, xhigh, max — the same order the web's selector uses.
    #[test]
    fn all_effort_picker_options_run_from_lax_to_strong() {
        let values: Vec<Option<String>> = App::all_effort_picker_options(&crate::tui::i18n::lang_es())
            .iter()
            .map(|opt| opt.value.clone())
            .collect();
        assert_eq!(
            values,
            vec![
                None,
                Some("none".into()),
                Some("on".into()),
                Some("minimal".into()),
                Some("low".into()),
                Some("medium".into()),
                Some("high".into()),
                Some("xhigh".into()),
                Some("max".into()),
            ]
        );
    }

    /// One rung, one word, on both surfaces: these are the labels the web's
    /// selector paints for the same values (`reasoningEffort*` in
    /// `web/src/lib/i18n.ts`), in both languages. The value stays the API's
    /// word — that is what goes on the wire.
    #[test]
    fn every_rung_is_named_the_same_way_the_web_names_it() {
        let labels = |lang| {
            App::all_effort_picker_options(&lang)
                .into_iter()
                .filter_map(|option| option.value.map(|value| (value, option.label)))
                .collect::<std::collections::BTreeMap<String, String>>()
        };

        let es = labels(crate::tui::i18n::lang_es());
        assert_eq!(es["none"], "Desactivado");
        assert_eq!(es["on"], "Activado");
        assert_eq!(es["minimal"], "Mínimo");
        assert_eq!(es["low"], "Bajo");
        assert_eq!(es["medium"], "Medio");
        assert_eq!(es["high"], "Alto");
        assert_eq!(es["xhigh"], "Muy alto");
        assert_eq!(es["max"], "Máximo");
        assert_eq!(
            App::all_effort_picker_options(&crate::tui::i18n::lang_es())[0].label,
            "Auto",
            "the sentinel is the web's word too"
        );

        let en = labels(crate::tui::i18n::lang_en());
        assert_eq!(en["none"], "Off");
        assert_eq!(en["on"], "On");
        assert_eq!(en["minimal"], "Minimal");
        assert_eq!(en["low"], "Low");
        assert_eq!(en["medium"], "Medium");
        assert_eq!(en["high"], "High");
        assert_eq!(en["xhigh"], "Extra high");
        assert_eq!(en["max"], "Max");
    }

    // Filtering drops rungs the model can't honour but must never reshuffle:
    // what survives keeps the ladder's relative order, not the capability
    // table's.
    #[test]
    fn filtering_preserves_the_ladder_order() {
        let all = App::all_effort_picker_options(&crate::tui::i18n::lang_es());

        // abliteration-ai's entry lists the full ladder; every rung survives.
        let full = App::filter_effort_options_for_provider(
            all.clone(),
            "abliteration-ai",
            "abliterated-model",
        );
        let full_values: Vec<Option<String>> = full.iter().map(|o| o.value.clone()).collect();
        assert_eq!(
            full_values,
            vec![
                None,
                Some("none".into()),
                Some("minimal".into()),
                Some("low".into()),
                Some("medium".into()),
                Some("high".into()),
                Some("xhigh".into()),
                Some("max".into()),
            ]
        );

        // deepseek-v4-flash accepts only {none, high, max}: the rungs drop out
        // but none stays above high, high above max.
        let deepseek =
            App::filter_effort_options_for_provider(all, "opencode-go", "deepseek-v4-flash");
        let deepseek_values: Vec<Option<String>> =
            deepseek.iter().map(|o| o.value.clone()).collect();
        assert_eq!(
            deepseek_values,
            vec![
                None,
                Some("none".into()),
                Some("high".into()),
                Some("max".into())
            ]
        );
    }

    #[test]
    fn filters_options_down_to_what_the_provider_actually_supports() {
        let all = App::all_effort_picker_options(&crate::tui::i18n::lang_es());

        let minimax = App::filter_effort_options_for_provider(all.clone(), "minimax", "minimax-m2");
        let minimax_values: Vec<Option<String>> = minimax.iter().map(|o| o.value.clone()).collect();
        assert_eq!(minimax_values, vec![None]);

        let deepseek = App::filter_effort_options_for_provider(
            all.clone(),
            "opencode-go",
            "deepseek-v4-flash",
        );
        let deepseek_values: Vec<Option<String>> =
            deepseek.iter().map(|o| o.value.clone()).collect();
        // Filtering preserves the source list's order, not the capability
        // table's: none above high, high above max.
        assert_eq!(
            deepseek_values,
            vec![
                None,
                Some("none".into()),
                Some("high".into()),
                Some("max".into())
            ]
        );

        // Anthropic's table entry doesn't list "minimal" (an OpenAI-only
        // concept), so it's excluded even though Anthropic supports the rest.
        let anthropic = App::filter_effort_options_for_provider(all, "anthropic", "claude");
        let anthropic_values: Vec<Option<String>> =
            anthropic.iter().map(|o| o.value.clone()).collect();
        assert_eq!(
            anthropic_values,
            vec![
                None,
                Some("none".into()),
                Some("low".into()),
                Some("medium".into()),
                Some("high".into()),
                Some("xhigh".into()),
                Some("max".into()),
            ]
        );
    }

    // In server mode the ladder is the server's: it is the only side that knows
    // the models it alone carries, and asking the local catalogue turned them
    // into the generic levels.
    #[test]
    fn the_picker_asks_the_server_which_values_the_model_takes() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "primalabs",
                "activeProviderLabel": "PrimaLabs",
                "activeModel": "mimo-v3",
                "providers": [{
                    "id": "primalabs",
                    "label": "PrimaLabs",
                    "provider": "primalabs",
                    "baseUrl": "http://local",
                    "activeModel": "mimo-v3",
                    "models": ["mimo-v3"],
                    "modelEffortValues": {"mimo-v3": ["low", "max"]}
                }]
            }))
            .unwrap(),
        );

        app.open_effort_picker();

        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker opens in server mode");
        };
        let values: Vec<Option<&str>> = modal.options.iter().map(|o| o.value.as_deref()).collect();
        assert_eq!(
            values,
            vec![None, Some("low"), Some("max")],
            "only what the server says the model takes, plus «Default»"
        );
    }

    /// 2026-11-30: choosing `minimal` on the server's llama.cpp — an endpoint
    /// that announces `minimal` among its levels — answered «podría no ser
    /// válido … recomendados: low | medium | high | max». The note read the
    /// hand-written table while the picker read the server's ladder, so the two
    /// contradicted each other. Both now read the same source.
    #[test]
    fn the_effort_note_uses_the_ladder_the_server_announces() {
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [{
                    "id": "local",
                    "label": "Local",
                    "provider": "openai",
                    "baseUrl": "http://local",
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"],
                    "modelEffortValues": {
                        "inkling-2-mini": ["minimal", "low", "medium", "high", "max"]
                    }
                }]
            }))
            .unwrap(),
        );

        let message = app.set_reasoning_effort_for_current_connection(Some("minimal"));
        assert!(
            !message.contains("podría no ser válido"),
            "an announced level must not be doubted: {message}"
        );
    }

    /// The other half: a level the endpoint did NOT announce still gets the
    /// note, and the note lists what it did announce — not the table's words.
    #[test]
    fn the_effort_note_names_the_levels_the_server_announced() {
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [{
                    "id": "local",
                    "label": "Local",
                    "provider": "openai",
                    "baseUrl": "http://local",
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"],
                    "modelEffortValues": {
                        "inkling-2-mini": ["minimal", "low", "medium", "high"]
                    }
                }]
            }))
            .unwrap(),
        );

        let message = app.set_reasoning_effort_for_current_connection(Some("xhigh"));
        assert!(message.contains("podría no ser válido"), "{message}");
        assert!(
            message.contains("minimal | low | medium | high"),
            "the announced ladder, not the table's: {message}"
        );
        assert!(
            !message.contains("max"),
            "a level the endpoint did not announce is not recommended: {message}"
        );
    }

    // The same server, heard about a model it says nothing about: the local
    // catalogue keeps deciding, exactly as before this field existed.
    #[test]
    fn a_model_the_server_says_nothing_about_keeps_the_local_catalogue() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "opencode-go",
                "activeProviderLabel": "OpenCode Go",
                "activeModel": "deepseek-v4-flash",
                "providers": [{
                    "id": "opencode-go",
                    "label": "OpenCode Go",
                    "provider": "opencode",
                    "baseUrl": "http://local",
                    "activeModel": "deepseek-v4-flash",
                    "models": ["deepseek-v4-flash"]
                }]
            }))
            .unwrap(),
        );

        app.open_effort_picker();

        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker opens in server mode");
        };
        let values: Vec<Option<&str>> = modal.options.iter().map(|o| o.value.as_deref()).collect();
        assert_eq!(
            values,
            vec![None, Some("none"), Some("high"), Some("max")],
            "deepseek-v4-flash's own ladder, from the catalogue this machine has"
        );
    }

    /// 2026-12-03, seen live: after choosing `gpt-6.2-sol` on «ChatGPT
    /// (suscripción)», the effort picker said «provider: OpenAI-compatible ·
    /// modelo: inkling-2-mini» — the pair of the server's own last turn, not the
    /// one this session is on — and offered the generic ladder instead of the
    /// levels that model takes. `/model` writes the session's pair, so the
    /// picker has to read the session's pair.
    #[test]
    fn the_effort_picker_reads_the_pair_the_session_is_on() {
        let mut app = chatgpt_session_app();
        app.open_effort_picker();

        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker opens");
        };
        assert!(
            modal.subtitle.contains("gpt-6.2-sol"),
            "the header must name the model that was just chosen: {}",
            modal.subtitle
        );
        assert!(
            !modal.subtitle.contains("inkling-2-mini"),
            "and never the previous one: {}",
            modal.subtitle
        );
        assert!(
            modal.subtitle.contains("ChatGPT"),
            "the provider goes by its label: {}",
            modal.subtitle
        );
        let values: Vec<Option<&str>> = modal.options.iter().map(|o| o.value.as_deref()).collect();
        assert_eq!(
            values,
            vec![
                None,
                Some("low"),
                Some("medium"),
                Some("high"),
                Some("xhigh"),
                Some("max")
            ],
            "the ladder of the model the session is on, not the generic one"
        );
    }

    /// The picker opens with the effort in force already highlighted, so Enter
    /// keeps it and one key changes it. Before, it always started on
    /// «Default», which quietly meant «go back to what the model does».
    #[test]
    fn the_effort_picker_marks_the_effort_in_force() {
        let mut app = chatgpt_session_app();
        app.connection_snapshot.reasoning_effort = Some("xhigh".into());
        app.open_effort_picker();

        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker opens");
        };
        let highlighted = modal
            .filtered_indices
            .get(modal.selected)
            .and_then(|index| modal.options.get(*index))
            .and_then(|option| option.value.clone());
        assert_eq!(
            highlighted.as_deref(),
            Some("xhigh"),
            "the effort this session already sends is the one under the cursor"
        );

        // And with nothing set, «Default» is what is under the cursor.
        let mut fresh = chatgpt_session_app();
        fresh.connection_snapshot.reasoning_effort = None;
        fresh.open_effort_picker();
        let Some(AppModal::EffortPicker(modal)) = fresh.modal.as_ref() else {
            panic!("the picker opens");
        };
        let highlighted = modal
            .filtered_indices
            .get(modal.selected)
            .and_then(|index| modal.options.get(*index))
            .and_then(|option| option.value.clone());
        assert_eq!(highlighted, None, "no effort set means «Default»");
    }

    /// «Default» used to say «usa el valor del provider/modelo», which answers
    /// nothing. When the configuration names the effort this exact model runs,
    /// the row says it.
    #[test]
    fn the_default_row_names_the_effort_this_model_would_use() {
        let mut app = chatgpt_session_app();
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
                        "id": "chatgpt",
                        "label": "ChatGPT (suscripción)",
                        "provider": "openai",
                        "baseUrl": "https://chatgpt.com/backend-api/codex",
                        "activeModel": "gpt-6.2-sol",
                        "models": ["gpt-6.2-sol"],
                        "modelEffortValues": {
                            "gpt-6.2-sol": ["low", "medium", "high", "xhigh", "max"]
                        },
                        "modelReasoningEfforts": {"gpt-6.2-sol": "medium"}
                    }
                ]
            }))
            .unwrap(),
        );
        app.open_effort_picker();

        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker opens");
        };
        let default_row = modal
            .options
            .iter()
            .find(|option| option.value.is_none())
            .expect("there is always a «Default» row");
        assert!(
            default_row.detail.contains("medium"),
            "the row says which effort the model would use: {}",
            default_row.detail
        );
    }

    /// A TUI in server mode whose session is on `chatgpt` / `gpt-6.2-sol`, while
/// the server's own state still names the previous pair (`local` /
/// `inkling-2-mini`) — the situation the 2026-12-03 report describes.
fn chatgpt_session_app() -> App {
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
                    "models": ["inkling-2-mini"],
                    "modelEffortValues": {
                        "inkling-2-mini": ["minimal", "low", "medium", "high"]
                    }
                },
                {
                    "id": "chatgpt",
                    "label": "ChatGPT (suscripción)",
                    "provider": "openai",
                    "baseUrl": "https://chatgpt.com/backend-api/codex",
                    "activeModel": "gpt-6.2-sol",
                    "models": ["gpt-6.2-sol"],
                    "modelEffortValues": {
                        "gpt-6.2-sol": ["low", "medium", "high", "xhigh", "max"]
                    }
                }
            ]
        }))
        .unwrap(),
    );
    app.active_session_mut().expect("a session").provider_id = Some("chatgpt".into());
    app.active_session_mut().expect("a session").model = Some("gpt-6.2-sol".into());
    app
    }

    /// Review of lot 66 (B1): this branch put «Activado» (`on`) in the picker
    /// and in the error message that lists the possible values, but not in
    /// `normalize_reasoning_effort_arg`. Choosing the row the picker offered
    /// answered «Effort 'on' desconocido. Valores posibles: … on …».
    #[test]
    fn choosing_on_in_the_picker_turns_reasoning_on() {
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [{
                    "id": "local",
                    "label": "Local",
                    "provider": "openai",
                    "baseUrl": "http://local",
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"],
                    "modelEffortValues": {"inkling-2-mini": ["none", "on"]}
                }]
            }))
            .unwrap(),
        );

        app.open_effort_picker();
        let Some(AppModal::EffortPicker(modal)) = app.modal.as_mut() else {
            panic!("the picker opens in server mode");
        };
        let row = modal
            .options
            .iter()
            .position(|option| option.value.as_deref() == Some("on"))
            .expect("the server announced `on` and the picker offers it");
        modal.filtered_indices = vec![row];
        modal.selected = 0;
        app.confirm_effort_choice();

        let text = app
            .active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default();
        assert!(
            !text.contains("desconocido"),
            "a word the picker offers cannot be unknown: {text}"
        );
        assert!(
            app.connection_snapshot.reasoning_effort.as_deref() == Some("on"),
            "the choice is saved on this connection: {text}"
        );
    }

    /// Review of lot 66 (B8): the picker paints «Muy alto» for `xhigh`, and
    /// the line that confirms the choice said the raw `xhigh`. One set of
    /// words on both sides of the same choice.
    #[test]
    fn the_confirmation_uses_the_pickers_word() {
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();

        let message = app.set_reasoning_effort_for_current_connection(Some("xhigh"));

        assert!(
            message.contains("razonamiento: Muy alto"),
            "the same word the picker paints: {message}"
        );
        assert!(
            !message.contains("razonamiento: xhigh"),
            "the confirmation is not the wire's word: {message}"
        );
    }

    /// And the picker's own subtitle, which names the effort in force.
    #[test]
    fn the_picker_subtitle_uses_the_pickers_word() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.connection_snapshot.reasoning_effort = Some("xhigh".into());

        app.open_effort_picker();

        let Some(AppModal::EffortPicker(modal)) = app.modal.as_ref() else {
            panic!("the picker opens in direct mode");
        };
        assert!(
            modal.subtitle.contains("Muy alto"),
            "the subtitle and the rows speak the same words: {}",
            modal.subtitle
        );
    }
}

/// El esfuerzo es de este cliente y viaja en cada petición: en modo servidor
/// el relay lo reenvía y NO se toca la configuración del modelo en el servidor
/// (que es compartida con la web y con los subagentes).
#[cfg(test)]
mod effort_rides_each_request_tests {
    use super::*;

    fn server_mode_app(dir: &std::path::Path) -> App {
        let path = dir.join("blazer-client.toml");
        std::fs::write(
            &path,
            "[connection]\nmode = \"server\"\nserver_url = \"http://localhost:9000\"\nserver_model = \"gpt-5\"\n",
        )
        .unwrap();
        let mut app = App::default();
        app.connection_snapshot = App::connection_snapshot_at(&path);
        app
    }

    /// Servidor: el esfuerzo sale en el cuerpo de la petición al relay.
    #[test]
    fn the_relayed_turn_carries_this_clients_effort() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut app = server_mode_app(dir.path());
        assert_eq!(app.resolved_connection_mode_snapshot(), "server");
        app.connection_snapshot.reasoning_effort = Some("  high  ".into());

        let relay = app
            .llm_for_server_relay()
            .expect("the relay target resolves");
        assert_eq!(
            relay.reasoning_effort.as_deref(),
            Some("high"),
            "the effort must ride the request, trimmed"
        );
    }

    /// Sin esfuerzo elegido no se manda nada: el modelo del servidor conserva
    /// su valor, que es como se comportaba antes.
    #[test]
    fn without_a_chosen_effort_nothing_is_sent() {
        let dir = tempfile::TempDir::new().unwrap();
        let app = server_mode_app(dir.path());
        assert_eq!(app.llm_for_server_relay().unwrap().reasoning_effort, None);

        let mut blank = server_mode_app(dir.path());
        blank.connection_snapshot.reasoning_effort = Some("   ".into());
        assert_eq!(blank.llm_for_server_relay().unwrap().reasoning_effort, None);
    }

    /// El config que el turno de verdad usa, no solo el `ResolvedLlmConfig`
    /// que lo nombra.
    ///
    /// `llm_for_server_relay` lleva el esfuerzo desde el 29-11, pero el turno
    /// no lo leía: construía su proveedor con `relay_client_for` y ahí el campo
    /// se quedaba en `None`. El relay no recibía `reasoning_effort`, no pedía
    /// `summary: "auto"` al proveedor de la suscripción y **no llegaba ningún
    /// resumen de razonamiento a la pantalla** — el 3-12 nadie veía pensar a
    /// `gpt-6.2-sol` con esfuerzo `high`.
    #[test]
    fn the_relay_config_the_turn_uses_carries_the_effort() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut app = server_mode_app(dir.path());
        app.connection_snapshot.reasoning_effort = Some("  high  ".into());

        let llm = app
            .llm_for_server_relay()
            .expect("the relay target resolves");
        let config = App::relay_turn_provider_config(&llm, Some("chatgpt"), "sess-1", None)
            .expect("the relay client resolves");
        assert_eq!(
            config.reasoning_effort.as_deref(),
            Some("high"),
            "the request to the relay must carry the effort, or the provider is never \
             asked for a reasoning summary"
        );

        // Sin esfuerzo elegido no se manda nada: el modelo del servidor
        // conserva su valor, como antes de la función existir.
        let quiet = server_mode_app(dir.path());
        let llm = quiet
            .llm_for_server_relay()
            .expect("the relay target resolves");
        let config = App::relay_turn_provider_config(&llm, Some("chatgpt"), "sess-1", None)
            .expect("the relay client resolves");
        assert_eq!(config.reasoning_effort, None);
    }

    /// El valor que la TUI dice tener es el suyo, no el del servidor: leer el
    /// del servidor enseñaba un número que esta TUI no estaba mandando.
    ///
    /// Y es el que ese modelo manda: un esfuerzo llano dice de QUÉ modelo es
    /// (el del fichero, `server_model`, o el que grabó `/effort`). Para otro
    /// modelo la respuesta es «auto», porque no se manda ninguno — antes la
    /// pantalla nombraba un nivel que no viajaba.
    #[test]
    fn the_reported_effort_is_this_clients_own_in_server_mode() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut app = server_mode_app(dir.path());
        assert_eq!(app.current_reasoning_effort_value(), "auto");

        app.set_focused_session_pair(None, Some("gpt-5".into()))
            .unwrap();
        app.connection_snapshot.reasoning_effort = Some("max".into());
        assert_eq!(
            app.current_reasoning_effort_value(),
            "max",
            "el modelo que el fichero nombra manda este esfuerzo"
        );

        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .unwrap();
        assert_eq!(
            app.current_reasoning_effort_value(),
            "auto",
            "y otro modelo no lo hereda: no se le manda"
        );
    }

    /// El esfuerzo llano va con la pareja junto a la que se escribió, no con
    /// cualquier turno.
    ///
    /// La conexión del 03-12 tenía `reasoning_effort = "high"` al lado de
    /// `provider = "opencode-go"` / `model = "deepseek-v4.1-flash"`, y sus
    /// sesiones corrían en `chatgpt` / `gpt-6.2-sol`: el turno de ChatGPT
    /// heredaba el `high` de deepseek. Codex corre sol a `low`.
    #[test]
    fn the_effort_rides_the_pair_it_names_and_no_other() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut app = server_mode_app(dir.path());
        app.connection_snapshot.provider = Some("opencode-go".into());
        app.connection_snapshot.model = Some("deepseek-v4.1-flash".into());
        app.connection_snapshot.server_provider = Some("local".into());
        app.connection_snapshot.server_model = Some("inkling-2-mini".into());
        app.connection_snapshot.reasoning_effort = Some("high".into());

        // La pareja para la que se escribió lo conserva: deepseek sigue igual.
        app.set_focused_session_pair(
            Some("opencode-go".into()),
            Some("deepseek-v4.1-flash".into()),
        )
        .unwrap();
        let relay = app
            .llm_for_server_relay()
            .expect("the relay target resolves");
        assert_eq!(
            relay.reasoning_effort.as_deref(),
            Some("high"),
            "deepseek ya mandaba high con su esfuerzo puesto, y lo sigue mandando"
        );

        // Un turno de ChatGPT no lo hereda.
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .unwrap();
        let relay = app
            .llm_for_server_relay()
            .expect("the relay target resolves");
        assert_eq!(
            relay.reasoning_effort, None,
            "un turno de ChatGPT no puede heredar el esfuerzo de otro proveedor"
        );
    }

    /// `/effort` en modo servidor nombra el modelo para el que se elige: sin
    /// eso, el valor no se podría atribuir y dejaría de aplicarse.
    #[test]
    fn setting_the_effort_in_server_mode_names_the_model_it_is_for() {
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        let mut app = server_mode_app(dir.path());
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .unwrap();

        app.set_reasoning_effort_for_current_connection(Some("high"));

        assert_eq!(
            app.connection_snapshot.server_model.as_deref(),
            Some("gpt-6.2-sol"),
            "the level is for this model, and the file has to say which one"
        );
        let relay = app
            .llm_for_server_relay()
            .expect("the relay target resolves");
        assert_eq!(
            relay.reasoning_effort.as_deref(),
            Some("high"),
            "the level just chosen still rides the request"
        );

        // Y al modelo siguiente no le toca.
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6-luna".into()))
            .unwrap();
        let relay = app
            .llm_for_server_relay()
            .expect("the relay target resolves");
        assert_eq!(
            relay.reasoning_effort, None,
            "the next model keeps its own level"
        );
    }

    /// `/effort` ya no reconfigura el modelo del servidor: esa llamada pisaba
    /// el esfuerzo de la web y de todos los subagentes.
    #[test]
    fn setting_the_effort_never_pushes_it_into_the_servers_model_config() {
        let source = include_str!("app_model_selection.rs");
        // Built at runtime so this assertion's own words are not the match.
        let setter = ["update_server_backend", "reasoning_effort"].concat();
        let route = ["/api/backend/set-model", "-reasoning-effort"].concat();
        assert!(
            !source.contains(&setter),
            "/effort must save the value on this connection, not on the server's model"
        );
        assert!(
            !source.contains(&route),
            "the TUI must not PUT the effort into the server's per-model setting"
        );
    }
}
