//! `/toolmode` — see and force native or text tool calling for the session's
//! model.
//!
//! Direct mode resolves it from `[connection] tool_mode` (manual), the direct
//! provider catalog (per-model override or the model's `tool_call` flag), or
//! the API format when the provider is unknown. Server mode resolves it on the
//! server, per model, and `POST /api/backend/set-model-tool-mode` changes it
//! without a restart.

use super::*;
use blazer_common::llm::ToolMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolModeCommand {
    Status,
    Set(ToolMode),
}

/// Parse `/toolmode [native|text|auto]`. `auto` hands the decision back to the
/// catalog; no argument asks for the current state.
pub(super) fn parse_tool_mode_command(args: &[&str]) -> Result<ToolModeCommand, ()> {
    let Some(raw) = args.first().map(|value| value.trim().to_ascii_lowercase()) else {
        return Ok(ToolModeCommand::Status);
    };
    match raw.as_str() {
        "native" | "nativo" => Ok(ToolModeCommand::Set(ToolMode::Native)),
        "text" | "texto" => Ok(ToolModeCommand::Set(ToolMode::Text)),
        "auto" => Ok(ToolModeCommand::Set(ToolMode::Auto)),
        _ => Err(()),
    }
}

fn mode_key(mode: ToolMode) -> &'static str {
    match mode {
        ToolMode::Native => "toolmode-native",
        ToolMode::Text => "toolmode-text",
        ToolMode::Auto => "toolmode-auto",
    }
}

fn mode_str(mode: ToolMode) -> &'static str {
    match mode {
        ToolMode::Native => "native",
        ToolMode::Text => "text",
        ToolMode::Auto => "auto",
    }
}

impl App {
    /// The mode this model will use and where the answer came from, without the
    /// sentence around it. `None` when there is no model to talk about.
    fn toolmode_resolution(&self) -> Option<(String, ToolMode, String)> {
        let lang = &self.lang;
        let model = self.active_model_name()?;
        let (mode, why) = if self.resolved_connection_mode_snapshot() == "server" {
            let state = self.server_backend_state.as_ref();
            let provider_id = self
                .session_model_pair()
                .1
                .or_else(|| state.map(|state| state.active_provider_id.clone()));
            let same_model = state
                .and_then(|state| state.active_model.as_deref())
                .map(str::trim)
                == Some(model.trim())
                && provider_id.as_deref()
                    == state.map(|state| state.active_provider_id.as_str());
            let cached = self.cached_server_tool_mode(provider_id.as_deref(), &model);
            let mode = if same_model {
                Self::server_tool_mode(state, &model)
            } else {
                cached.unwrap_or(ToolMode::Text)
            };
            let why = if same_model {
                i18n::t(
                    lang,
                    "toolmode-why-server",
                    &[(
                        "mode",
                        &state
                            .and_then(|state| state.active_tool_mode.as_deref())
                            .unwrap_or("—"),
                    )],
                )
                .to_string()
            } else if cached.is_some() {
                i18n::t(
                    lang,
                    "toolmode-why-server-metadata",
                    &[("provider", &provider_id.as_deref().unwrap_or("—"))],
                )
                .to_string()
            } else {
                i18n::t_simple(lang, "toolmode-why-server-other").to_string()
            };
            (mode, why)
        } else {
            self.direct_toolmode_reason(&model)
        };
        Some((model, mode, why))
    }

    /// One line: which mode this model will use and where the answer came
    /// from. `None` model means there is nothing to describe.
    pub(super) fn toolmode_status(&self) -> String {
        let lang = &self.lang;
        let Some((model, mode, why)) = self.toolmode_resolution() else {
            return i18n::t_simple(lang, "toolmode-no-model").to_string();
        };
        let mode = i18n::t_simple(lang, mode_key(mode)).to_string();
        i18n::t(
            lang,
            "toolmode-status",
            &[("model", &model), ("mode", &mode), ("why", &why)],
        )
        .to_string()
    }

    /// The mode in force, without the sentence around it — what the `/toolmode`
    /// selector marks as the current one.
    pub(super) fn current_tool_mode(&self) -> Option<ToolMode> {
        self.toolmode_resolution().map(|(_, mode, _)| mode)
    }

    fn direct_toolmode_reason(&self, model: &str) -> (ToolMode, String) {
        use blazer_common::llm::ToolMode;
        let lang = &self.lang;

        if let Some(raw) = self
            .connection_snapshot
            .tool_mode
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let forced = match raw.to_ascii_lowercase().as_str() {
                "native" => ToolMode::Native,
                "text" => ToolMode::Text,
                _ => ToolMode::Auto,
            };
            if forced != ToolMode::Auto {
                return (
                    forced,
                    i18n::t(lang, "toolmode-why-manual", &[("value", &raw)]).to_string(),
                );
            }
        }

        let provider = self.current_client_direct_provider_id_snapshot();
        let cwd = std::env::current_dir().ok();
        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref());
        let wanted = provider
            .as_deref()
            .map(blazer_common::models_dev::normalize_provider_id);
        let entry = wanted
            .as_deref()
            .and_then(|wanted| catalog.iter().find(|entry| entry.id == wanted));

        let Some(entry) = entry else {
            let format = self.resolved_api_format_snapshot();
            let mode = if format == "responses" {
                ToolMode::Native
            } else {
                ToolMode::Text
            };
            return (
                mode,
                i18n::t(lang, "toolmode-why-api-format", &[("format", &format)]).to_string(),
            );
        };

        if let Some(forced) = entry.model_tool_modes.get(model) {
            return (
                *forced,
                i18n::t_simple(lang, "toolmode-why-catalog-model").to_string(),
            );
        }

        let flag = blazer_common::llm::model_tool_call_flag(entry, model, &catalog);
        let mode = blazer_common::llm::resolve_tool_mode(
            Some(entry),
            Some(ToolMode::Auto),
            flag,
            model,
        );
        let key = if flag == Some(true) {
            "toolmode-why-catalog-yes"
        } else {
            "toolmode-why-catalog-no"
        };
        (mode, i18n::t_simple(lang, key).to_string())
    }

    /// Whether the catalogue flags this model for native tool calls.
    ///
    /// It is the one fact that says the prose protocol will get nothing out of
    /// it: a model trained on native calls narrates instead of writing a
    /// `<tool_call>` block, and the turn ends having done nothing (measured
    /// against the Mistral API on 2026-12-06, lote 117: DeepSeek V4.1 Flash
    /// and GLM 5.3 Flash, four prompt shapes, no call in text mode). Unknown
    /// provider or model answers `false`: no warning beats a wrong one.
    fn catalogue_flags_native_tools(&self, model: &str) -> bool {
        // The session's pair first, the connection's own second: a session
        // pinned to `custom` says nothing about which catalogue entry to read,
        // and a `None` from there must not be the end of the lookup.
        let provider = self
            .current_client_direct_provider_id_snapshot()
            .or_else(|| Self::current_client_direct_provider_id_for(&self.connection_snapshot));
        let Some(provider) = provider else {
            return false;
        };
        let cwd = std::env::current_dir().ok();
        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref());
        let wanted = blazer_common::models_dev::normalize_provider_id(&provider);
        let Some(entry) = catalog.iter().find(|entry| entry.id == wanted) else {
            return false;
        };
        blazer_common::llm::model_tool_call_flag(entry, model, &catalog) == Some(true)
    }

    /// `/toolmode [native|text|auto]`. Direct writes `[connection] tool_mode`;
    /// server posts the per-model setting and re-reads the state.
    pub(super) async fn toolmode_command(&mut self, args: &[&str]) {
        let command = match parse_tool_mode_command(args) {
            Ok(command) => command,
            Err(()) => {
                let message = i18n::t_simple(&self.lang, "toolmode-usage").to_string();
                self.push_system_message(message);
                return;
            }
        };
        let ToolModeCommand::Set(mode) = command else {
            // The line says where the mode comes from; the selector offers the
            // three it could be, with the one in force marked.
            let message = self.toolmode_status();
            self.push_system_message(message);
            self.open_toolmode_picker();
            return;
        };

        let Some(model) = self.active_model_name() else {
            let message = i18n::t_simple(&self.lang, "toolmode-no-model").to_string();
            self.push_system_message(message);
            return;
        };

        // Asked before the write below: `update_client_connection` re-reads the
        // connection it just saved, and the provider this question is about
        // lives in that snapshot.
        //
        // Forcing the prose protocol on a model the catalogue flags for native
        // calls is the dead end of lote 117: the model answers in prose and
        // nothing runs. Say so where the choice is made, instead of letting the
        // next turn look like a refusal.
        let text_into_native_tools =
            mode == ToolMode::Text && self.catalogue_flags_native_tools(&model);

        let result = if self.resolved_connection_mode_snapshot() == "server" {
            let Some(state) = self.server_backend_state.as_ref() else {
                let message = i18n::t_simple(&self.lang, "toolmode-no-model").to_string();
                self.push_system_message(message);
                return;
            };
            let provider_id = state.active_provider_id.clone();
            let target = state
                .active_model
                .clone()
                .unwrap_or_else(|| model.clone());
            self.set_server_model_tool_mode(&provider_id, &target, Some(mode_str(mode)))
                .await
        } else {
            self.update_client_connection(|connection| {
                connection.tool_mode = Some(mode_str(mode).to_string());
            })
            .map(|_| ())
        };

        match result {
            Ok(()) => {
                let mode_label = i18n::t_simple(&self.lang, mode_key(mode)).to_string();
                let key = if text_into_native_tools {
                    "toolmode-set-no-native-tools"
                } else {
                    "toolmode-set"
                };
                let mut message = i18n::t(
                    &self.lang,
                    key,
                    &[("model", &model), ("mode", &mode_label)],
                )
                .to_string();
                message.push_str(&super::commands::next_turn_note(
                    &self.lang,
                    self.is_agent_busy(),
                ));
                self.push_system_message(message);
            }
            Err(error) => {
                let message = i18n::t(&self.lang, "toolmode-error", &[("error", &error)]).to_string();
                self.push_system_message(message);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::lang_es;

    #[test]
    fn the_argument_is_strict() {
        assert_eq!(
            parse_tool_mode_command(&[]),
            Ok(ToolModeCommand::Status)
        );
        assert_eq!(
            parse_tool_mode_command(&["native"]),
            Ok(ToolModeCommand::Set(ToolMode::Native))
        );
        assert_eq!(
            parse_tool_mode_command(&["texto"]),
            Ok(ToolModeCommand::Set(ToolMode::Text))
        );
        assert_eq!(
            parse_tool_mode_command(&["auto"]),
            Ok(ToolModeCommand::Set(ToolMode::Auto))
        );
        assert_eq!(parse_tool_mode_command(&["nativo-o-nada"]), Err(()));
    }

    #[test]
    fn the_status_says_the_mode_and_why() {
        let mut app = App::default();
        app.lang = lang_es();
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("openai_compat".into());
        app.connection_snapshot.model = Some("k3".into());
        app.connection_snapshot.tool_mode = Some("native".into());

        let text = app.toolmode_status();
        assert!(text.contains("k3"), "{text}");
        assert!(text.contains("nativo"), "{text}");
        assert!(text.contains("mano"), "the reason must be said: {text}");
    }
}
