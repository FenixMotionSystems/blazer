use super::*;
use super::app_selector_inbox::SelectorOutcome;

/// A settings change made mid-generation cannot retarget the call in flight —
/// say so instead of leaving the person guessing when it lands. Quiet when the
/// agent is idle: then it lands now.
pub(super) fn next_turn_note(lang: &unic_langid::LanguageIdentifier, busy: bool) -> String {
    if busy {
        crate::tui::i18n::t_simple(lang, "cmd-next-turn").to_string()
    } else {
        String::new()
    }
}

/// What model and provider the settings currently say. Used to tell a real
/// provider change from `/provider models` and the other read-only forms, so
/// only the changes get the «next turn» note.
pub(super) fn provider_model_identity(app: &App) -> (String, Option<String>, Option<String>) {
    let mode = app.resolved_connection_mode_snapshot();
    if mode == "server" {
        let (model, provider) = app.session_model_pair();
        if let Some(state) = app.server_backend_state.as_ref() {
            (
                mode,
                provider.or_else(|| Some(state.active_provider_id.clone())),
                model.or_else(|| state.active_model.clone()),
            )
        } else {
            (mode, provider, model)
        }
    } else {
        let (model, provider) = app.session_model_pair();
        (
            mode,
            provider.or_else(|| app.connection_snapshot.provider.clone()),
            model.or_else(|| app.connection_snapshot.model.clone()),
        )
    }
}

/// `next_turn_note`, translated: the same sentence the rest of the commands
/// use, but Fluent-owned so the whole `/server` answer lives in one language.
fn server_busy_note(lang: &unic_langid::LanguageIdentifier, busy: bool) -> String {
    if busy {
        crate::tui::i18n::t_simple(lang, "cmd-server-next-turn").to_string()
    } else {
        String::new()
    }
}

/// The chat message that a successful `/server on` leaves behind: the address
/// it landed on, and what the server says it is using.
fn server_connected_message(
    lang: &unic_langid::LanguageIdentifier,
    url: &str,
    provider: Option<&str>,
    model: Option<&str>,
    busy_note: &str,
) -> String {
    let mut text = crate::tui::i18n::t(lang, "cmd-server-connected", &[("url", &url.trim())]).to_string();
    if let Some(provider) = provider {
        text.push('\n');
        text.push_str(&crate::tui::i18n::t(lang, "cmd-server-provider", &[("provider", &provider)]));
    }
    if let Some(model) = model {
        text.push('\n');
        text.push_str(&crate::tui::i18n::t(lang, "cmd-server-model", &[("model", &model)]));
    }
    text.push_str(busy_note);
    text
}

/// What `/server on` answers when the address does not answer.
///
/// `saved` says what happened to the address: `true` when it was kept for a
/// later `/server on` (the mode is still direct), `false` when nothing was
/// written because a working server mode was already in place.
fn server_connect_failed_message(
    lang: &unic_langid::LanguageIdentifier,
    url: &str,
    error: &str,
    saved: bool,
) -> String {
    let advice = if saved {
        crate::tui::i18n::t_simple(lang, "cmd-server-failed-saved")
    } else {
        crate::tui::i18n::t_simple(lang, "cmd-server-failed-kept")
    };
    format!(
        "{}\n{}",
        crate::tui::i18n::t(
            lang,
            "cmd-server-connect-failed",
            &[("url", &url.trim()), ("error", &error)]
        ),
        advice
    )
}

/// The body of `/server`: what the TUI is connected to, and the three orders
/// that change it. The technical block (`ws:`, the config file) lives in
/// `/status`, where somebody looking for it will be.
fn server_status_message(
    lang: &unic_langid::LanguageIdentifier,
    mode: &str,
    saved_url: Option<&str>,
    backend: Option<(&str, Option<&str>)>,
) -> String {
    use crate::tui::i18n::{t, t_simple};

    let mut lines = Vec::new();
    if mode == "server" {
        let url = saved_url.unwrap_or("—");
        lines.push(
            t(lang, "cmd-server-connection-server", &[("url", &url.trim())]).to_string(),
        );
        if let Some((provider, model)) = backend {
            lines.push(t(lang, "cmd-server-provider", &[("provider", &provider)]).to_string());
            if let Some(model) = model {
                lines.push(t(lang, "cmd-server-model", &[("model", &model)]).to_string());
            }
        }
    } else {
        lines.push(t_simple(lang, "cmd-server-connection-direct").to_string());
        match saved_url {
            Some(url) => lines.push(t(lang, "cmd-server-saved-unused", &[("url", &url.trim())]).to_string()),
            None => lines.push(t_simple(lang, "cmd-server-saved-none").to_string()),
        }
    }
    lines.push(String::new());
    if saved_url.is_some() {
        lines.push(t_simple(lang, "cmd-server-hint-on").to_string());
    } else {
        lines.push(t_simple(lang, "cmd-server-hint-first").to_string());
    }
    lines.push(t_simple(lang, "cmd-server-hint-url").to_string());
    lines.push(t_simple(lang, "cmd-server-hint-direct").to_string());
    lines.join("\n")
}

impl App {
    /// Connect to `url` — but only after the server answers.
    ///
    /// A mode saved as "server" that points at an address nobody answers fails
    /// on the NEXT message, far from the command that caused it, and the error
    /// then reads like a provider problem. So the address is probed first and
    /// nothing is switched unless it answers.
    ///
    /// On failure nothing is lost: from server mode the previous configuration
    /// is left exactly as it was (a typo must not cost a working connection);
    /// from direct mode the address is remembered, with the mode still direct,
    /// so `/server on` works once the server is up. Saving "server" pointing at
    /// a dead address would be worse than not saving: it turns a clear "I
    /// cannot reach this" into a silent failure at the next send.
    fn connect_to_server(&mut self, url: &str) -> String {
        let lang = self.lang.clone();
        let url = url.trim().to_string();
        match Self::probe_server_connection(&url) {
            Ok(state) => {
                let saved = self.update_client_connection(|connection| {
                    connection.mode = Some("server".into());
                    connection.server_url = Some(url.clone());
                });
                match saved {
                    Ok(_) => {
                        let provider = Self::server_provider_display_name(&state);
                        let model = state.active_model.clone();
                        self.update_server_backend_cache(state);
                        // How the server's pieces are, read now that we know
                        // this address answers (design 07-12, step 2). `/status`
                        // prints them; the read itself runs off this thread.
                        self.warm_server_pieces();
                        // Picks up the saved preferred provider/model and keeps
                        // the header's backend line current, as before.
                        let _ = self.refresh_server_backend_state();
                        server_connected_message(
                            &lang,
                            &url,
                            Some(&provider),
                            model.as_deref(),
                            &server_busy_note(&lang, self.is_agent_busy()),
                        )
                    }
                    Err(error) => crate::tui::i18n::t(
                        &lang,
                        "cmd-server-save-error",
                        &[("error", &error)],
                    )
                    .to_string(),
                }
            }
            Err(error) => {
                let was_server = self.resolved_connection_mode_snapshot() == "server";
                if !was_server {
                    let _ = self.update_client_connection(|connection| {
                        connection.mode = Some("direct".into());
                        connection.server_url = Some(url.clone());
                    });
                }
                server_connect_failed_message(&lang, &url, &error, !was_server)
            }
        }
    }

    /// One `/server` order, without printing it: the caller pushes the message
    /// into the transcript.
    fn server_command(&mut self, args: &[&str]) -> String {
        let saved_url = self
            .connection_snapshot
            .server_url
            .clone()
            .filter(|url| !url.trim().is_empty());
        match args.first().copied().map(str::trim) {
            None => {
                let backend = self.server_backend_state.as_ref().map(|state| {
                    let provider = Self::server_provider_display_name(state);
                    let model = state.active_model.clone();
                    (provider, model)
                });
                server_status_message(
                    &self.lang,
                    &self.resolved_connection_mode_snapshot(),
                    saved_url.as_deref(),
                    backend
                        .as_ref()
                        .map(|(provider, model)| (provider.as_str(), model.as_deref())),
                )
            }
            // `on` is the name shown; `connect` (and `enable`) are aliases, and
            // `server` itself keeps working because it always did.
            Some("on") | Some("enable") | Some("connect") | Some("server") => match saved_url {
                Some(url) => self.connect_to_server(&url),
                None => crate::tui::i18n::t_simple(&self.lang, "cmd-server-no-url").to_string(),
            },
            // `access` is the Cloudflare Access service token: the id as an
            // argument, the secret in the masked field it opens.
            Some("access") => self.server_access_command(&args[1..]),
            Some("direct") | Some("off") | Some("disable") => {
                match self.update_client_connection(|connection| {
                    connection.mode = Some("direct".into());
                }) {
                    Ok(_) => {
                        self.clear_server_backend_cache();
                        // The status of a running turn belongs to the turn:
                        // writing Ready/Error over it made the UI think the
                        // generation had ended — the reason this command used
                        // to be queued. The switch lands on the next turn
                        // instead (the agent is rebuilt per turn).
                        if !self.is_agent_busy() {
                            self.status = if self.llm_from_env_snapshot().is_ok() {
                                AppStatus::Ready
                            } else {
                                AppStatus::Error(
                                    "Crea blazer-client.toml, ~/.blazer/client.toml o blazer-server.toml"
                                        .to_string(),
                                )
                            };
                        }
                        let mut text = crate::tui::i18n::t_simple(
                            &self.lang,
                            "cmd-server-direct-on",
                        )
                        .to_string();
                        if let Some(url) = saved_url.as_deref() {
                            text.push_str(&crate::tui::i18n::t(
                                &self.lang,
                                "cmd-server-direct-saved",
                                &[("url", &url.trim())],
                            ));
                        }
                        text.push_str(&server_busy_note(&self.lang, self.is_agent_busy()));
                        text
                    }
                    Err(error) => crate::tui::i18n::t(
                        &self.lang,
                        "cmd-server-direct-error",
                        &[("error", &error)],
                    )
                    .to_string(),
                }
            }
            Some(url) => self.connect_to_server(url),
        }
    }
}

impl App {
    pub(crate) fn handle_command(&mut self, cmd: &str) {
        // A family spelling is the same order as its row: `/model effort high`
        // is `/effort high`. Normalised here, so every caller reaches the same
        // handler — the composer, the queue and the pickers alike.
        let normalized = match crate::tui::command_families::normalize_command_line(cmd) {
            crate::tui::command_families::CommandLine::Row(line) => line,
            crate::tui::command_families::CommandLine::UnknownSubcommand { family, word } => {
                let text = crate::tui::command_families::family_help_text(
                    &self.lang,
                    family,
                    Some(&word),
                );
                self.push_system_message(text);
                self.save_history();
                return;
            }
            crate::tui::command_families::CommandLine::Passthrough(line) => line,
        };
        let cmd = normalized.as_str();
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let command = parts.first().copied().unwrap_or("");
        let Some(spec) = crate::tui::utils::resolve_command_spec(command) else {
            tracing::warn!(
                target: "blazer::commands",
                command,
                "slash command did not resolve to a row"
            );
            self.push_system_message(format!(
                "{command} is not a known command — please report it."
            ));
            self.save_history();
            return;
        };

        match spec.handler {
            CommandHandler::Async(AsyncCommand::Compact) => {
                // Queueing `/compact` from here is the safety net for callers
                // that bypass `execute_or_queue_command`; its real handler is
                // the async one.
                self.command_queue().push(
                    QueuedCommand::SlashCommand(cmd.to_string()),
                    CommandPriority::High,
                );
            }
            CommandHandler::Async(_) => {
                // Reached only when something calls the sync dispatcher
                // directly. Queue it so the async dispatcher runs it.
                self.command_queue().push(
                    QueuedCommand::SlashCommand(cmd.to_string()),
                    CommandPriority::Normal,
                );
            }
            CommandHandler::Sync(handler) => match handler {
            SyncCommand::Clear => {
                if let Some(s) = self.active_session_mut() {
                    s.messages.clear();
                    s.streaming_response = None;
                }
                self.last_response_tokens_used = 0;
                let m = crate::tr!(self, "cmd-buffer-cleared").to_string();
                self.push_system_message(m);
            }
            SyncCommand::New => {
                let m = crate::tr!(self, "cmd-new-session-ready").to_string();
                self.start_new_session(Some(m.as_str()));
            }
            SyncCommand::FamilyHelp => {
                // A family typed on its own: what it holds, and nothing else.
                // It is answered here, so it never becomes a message for the
                // model (the failure this grouping exists to prevent).
                let message = crate::tui::command_families::family_of(command)
                    .map(|family| {
                        crate::tui::command_families::family_help_text(&self.lang, family, None)
                    })
                    .unwrap_or_default();
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            SyncCommand::Mode => {
                let msg = match parts
                    .get(1)
                    .map(|m| (*m, super::session_mode::canonical_mode(m)))
                {
                    Some((_, Some(new_mode))) => {
                        self.set_active_session_mode(new_mode);
                        let desc = match new_mode {
                            "chat" => crate::tr!(self, "cmd-mode-desc-chat").to_string(),
                            "ask" => crate::tr!(self, "cmd-mode-desc-ask").to_string(),
                            "edit" => crate::tr!(self, "cmd-mode-desc-edit").to_string(),
                            "auto" => crate::tr!(self, "cmd-mode-desc-auto").to_string(),
                            "yolo" => crate::tr!(self, "cmd-mode-desc-yolo").to_string(),
                            "plan" => crate::tr!(self, "cmd-mode-desc-plan").to_string(),
                            _ => String::new(),
                        };
                        let mode_name = self.display_mode_name().to_string();
                        crate::tr!(self, "cmd-mode-activated", mode = mode_name, desc = desc)
                            .to_string()
                    }
                    Some((other, None)) => {
                        let modes = crate::tui::session_mode::PICKER_MODES.join(", ");
                        crate::tr!(self, "cmd-mode-invalid", mode = other, modes = modes)
                            .to_string()
                    }
                    None => {
                        self.open_mode_picker();
                        String::new()
                    }
                };
                self.push_system_message(msg);
            }
            SyncCommand::Model => {
                // The setter adds the next-turn note only when the model or
                // provider really changed; opening the picker changed nothing.
                let msg = match parts.get(1) {
                    Some(model) if !model.trim().is_empty() => {
                        self.set_model_for_current_connection(model.trim())
                    }
                    _ => self.open_model_picker(),
                };
                self.push_system_message(msg);
            }
            SyncCommand::Effort => {
                let msg = match parts.get(1).copied() {
                    Some(value) if !value.trim().is_empty() => {
                        self.set_reasoning_effort_for_current_connection(Some(value))
                    }
                    _ => self.open_effort_picker(),
                };
                self.push_system_message(msg);
            }
            SyncCommand::Search => {
                let msg =
                    self.search_providers_command(parts.get(1).copied(), parts.get(2).copied());
                self.push_system_message(msg);
            }
            SyncCommand::Provider => {
                // In direct mode the provider is a property of the session,
                // not of the installation: `/provider <id>` must not rewrite
                // `client.toml`. Subcommands (`models`, `api-key`, ...) keep
                // their process-level meaning and fall through.
                if self.resolved_connection_mode_snapshot() != "server" {
                    if let [_, provider] = parts.as_slice() {
                        const RESERVED: &[&str] = &[
                            "models", "routes", "oracle", "endpoint", "base-url", "api-key",
                            "api-key-env", "remote", "local", "add", "remove", "list", "clear",
                            "none", "disable",
                        ];
                        let provider = provider.trim();
                        if !provider.is_empty() && !RESERVED.contains(&provider) {
                            match self.set_direct_session_provider(provider) {
                                Ok(msg) => {
                                    if self.defer_provider_notice {
                                        // The picker flow says ONE line when
                                        // its last modal closes (encargo 270,
                                        // 4); this step's own line is held.
                                        self.picker_flow_changed = true;
                                    } else {
                                        self.push_system_message(msg);
                                    }
                                }
                                Err(error) => self.push_system_message(error),
                            }
                            return;
                        }
                    }
                }
                // Snapshot-backed: which arm even runs (server vs direct)
                // must match THIS process's own connection.
                let identity_before = provider_model_identity(self);
                let connection_mode = self.resolved_connection_mode_snapshot();
                // Set when the plain `/provider <id>` switch applied, so the
                // picker flow can hold its notice back (encargo 270, 4).
                let mut provider_applied = false;
                let mut msg = match (connection_mode.as_str(), parts.get(1).copied()) {
                    ("server", None) => self.open_provider_picker(),
                    ("server", Some("models")) => {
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
                        let Some(provider_id) = active_provider_id else {
                            return self.push_system_message(
                                crate::tr!(self, "provider-server-no-active").to_string(),
                            );
                        };
                        // Off the UI thread: `/provider models` used to wait
                        // for the server with the keyboard blocked.
                        let lang = self.lang.clone();
                        let announced = provider_id.clone();
                        self.spawn_selector(async move {
                            let result =
                                match Self::refresh_server_backend_models(&server_url, &provider_id)
                                    .await
                                {
                                    Ok(state) => Ok(state),
                                    Err(_) => {
                                        Self::fetch_server_backend_state_async(&server_url).await
                                    }
                                };
                            let state = result.as_ref().ok().cloned();
                            let message = match result {
                                Ok(state) => {
                                    match state
                                        .providers
                                        .iter()
                                        .find(|provider| provider.id == provider_id)
                                    {
                                        Some(provider) => {
                                            let preview = provider
                                                .models
                                                .iter()
                                                .take(30)
                                                .map(|model| format!("  - {}", model))
                                                .collect::<Vec<_>>()
                                                .join("\n");
                                            let suffix = if provider.models.len() > 30 {
                                                let count = provider.models.len() - 30;
                                                i18n::t(
                                                    &lang,
                                                    "provider-models-more-suffix",
                                                    &[("count", &count)],
                                                )
                                                .to_string()
                                            } else {
                                                String::new()
                                            };
                                            let kind = provider_kind_label(&provider.provider);
                                            i18n::t(
                                                &lang,
                                                "provider-models-server-header",
                                                &[
                                                    ("provider", &kind),
                                                    ("url", &provider.base_url),
                                                    ("preview", &preview),
                                                    ("suffix", &suffix),
                                                ],
                                            )
                                            .to_string()
                                        }
                                        None => i18n::t_simple(
                                            &lang,
                                            "model-picker-active-provider-not-found",
                                        )
                                        .to_string(),
                                    }
                                }
                                Err(error) => i18n::t(
                                    &lang,
                                    "provider-server-models-failed",
                                    &[("error", &error)],
                                )
                                .to_string(),
                            };
                            SelectorOutcome::Settled {
                                state,
                                remember_selection: false,
                                close_modal: false,
                                message,
                            }
                        });
                        crate::tr!(self, "provider-models-fetching", provider = announced)
                            .to_string()
                    }
                    ("server", Some("routes")) => {
                        // A2 parity: show the server's full workload routing
                        // (agent/title/vision/oracle/ocr/fim/embeddings) — the
                        // TUI used to discard all of it on deserialize.
                        let server_url = self.resolved_server_url_snapshot();
                        match Self::fetch_server_backend_state(&server_url) {
                            Ok(state) => {
                                self.update_server_backend_cache(state.clone());
                                match state.routes {
                                    Some(routes) => {
                                        let fmt =
                                            |name: &str,
                                             route: &Option<ServerBackendRouteView>|
                                             -> String {
                                                match route {
                                                    Some(r) => {
                                                        let model = r
                                                            .model
                                                            .as_deref()
                                                            .filter(|m| !m.trim().is_empty())
                                                            .map(|m| format!(" ({m})"))
                                                            .unwrap_or_default();
                                                        let pinned =
                                                            if r.configured_provider_id.is_some() {
                                                                ""
                                                            } else {
                                                                " · fallback=agent"
                                                            };
                                                        format!(
                                                            "  {name:<11} → {}{model}{pinned}",
                                                            r.provider_id
                                                        )
                                                    }
                                                    None => {
                                                        let none =
                                                            tr!(self, "route-not-configured");
                                                        format!("  {name:<11} → {none}")
                                                    }
                                                }
                                            };
                                        let header = tr!(self, "server-routes-header").into_owned();
                                        [
                                            header,
                                            fmt("agent", &routes.agent),
                                            fmt("title", &routes.title),
                                            fmt("vision", &routes.vision),
                                            fmt("oracle", &routes.oracle),
                                            fmt("ocr", &routes.ocr),
                                            fmt("fim", &routes.fim),
                                            fmt("embeddings", &routes.embeddings),
                                        ]
                                        .join("\n")
                                    }
                                    None => tr!(self, "server-routes-unavailable").into_owned(),
                                }
                            }
                            Err(error) => {
                                crate::tr!(self, "provider-server-state-failed", error = error).to_string()
                            }
                        }
                    }
                    ("server", Some("oracle")) => {
                        let server_url = self.resolved_server_url_snapshot();
                        let oracle_id = parts.get(2).copied();
                        let current = self
                            .server_backend_state
                            .as_ref()
                            .and_then(|s| s.configured_oracle_provider_id.clone());
                        let available = self
                            .server_backend_state
                            .as_ref()
                            .map(|s| {
                                s.providers
                                    .iter()
                                    .map(|p| format!("  • {} ({})", p.label, p.id))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            })
                            .unwrap_or_default();
                        match oracle_id {
                            None => {
                                let status = match current {
                                    Some(ref id) => crate::tr!(self, "provider-oracle-active", id = id).to_string(),
                                    None => {
                                        crate::tr!(self, "provider-oracle-none").to_string()
                                    }
                                };
                                if available.is_empty() {
                                    status
                                } else {
                                    crate::tr!(
                                        self,
                                        "provider-oracle-help",
                                        status = status,
                                        available = available
                                    )
                                    .to_string()
                                }
                            }
                            Some("clear") | Some("none") | Some("disable") => {
                                match Self::update_server_backend_routes(&server_url, None) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated);
                                        crate::tr!(self, "provider-oracle-disabled").to_string()
                                    }
                                    Err(error) => {
                                        crate::tr!(self, "provider-oracle-disable-failed", error = error).to_string()
                                    }
                                }
                            }
                            Some(id) if !id.trim().is_empty() => {
                                match Self::update_server_backend_routes(
                                    &server_url,
                                    Some(id.trim()),
                                ) {
                                    Ok(updated) => {
                                        self.update_server_backend_cache(updated.clone());
                                        let configured = updated
                                            .configured_oracle_provider_id
                                            .as_deref()
                                            .unwrap_or(id.trim());
                                        crate::tr!(self, "provider-oracle-set", id = configured).to_string()
                                    }
                                    Err(error) => {
                                        crate::tr!(self, "provider-oracle-set-failed", error = error).to_string()
                                    }
                                }
                            }
                            _ => {
                                crate::tr!(self, "provider-oracle-usage").to_string()
                            }
                        }
                    }
                    ("server", Some("api-key")) => {
                        let api_key = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if api_key.trim().is_empty() {
                            crate::tr!(self, "provider-api-key-usage-server").to_string()
                        } else {
                            let server_url = self.resolved_server_url_snapshot();
                            let provider_id = self
                                .server_backend_state
                                .as_ref()
                                .map(|state| state.active_provider_id.clone())
                                .or_else(|| {
                                    self.refresh_server_backend_state()
                                        .ok()
                                        .map(|state| state.active_provider_id)
                                });
                            match provider_id {
                                Some(provider_id) => {
                                    let key = if matches!(
                                        api_key.trim().to_lowercase().as_str(),
                                        "clear" | "none" | "remove"
                                    ) {
                                        ""
                                    } else {
                                        api_key.trim()
                                    };
                                    let lang = self.lang.clone();
                                    let target = provider_id.clone();
                                    let key = key.to_string();
                                    self.spawn_selector(async move {
                                        let (state, message) = match Self::update_server_backend_api_key(
                                            &server_url,
                                            &target,
                                            &key,
                                        )
                                        .await
                                        {
                                            Ok(()) => {
                                                let state = Self::fetch_server_backend_state_async(
                                                    &server_url,
                                                )
                                                .await
                                                .ok();
                                                let message = if key.is_empty() {
                                                    i18n::t(
                                                        &lang,
                                                        "provider-api-key-removed",
                                                        &[("provider", &target)],
                                                    )
                                                    .to_string()
                                                } else {
                                                    i18n::t(
                                                        &lang,
                                                        "provider-api-key-updated",
                                                        &[("provider", &target)],
                                                    )
                                                    .to_string()
                                                };
                                                (state, message)
                                            }
                                            Err(error) => (
                                                None,
                                                i18n::t(
                                                    &lang,
                                                    "provider-api-key-update-failed",
                                                    &[("error", &error)],
                                                )
                                                .to_string(),
                                            ),
                                        };
                                        SelectorOutcome::Settled {
                                            state,
                                            remember_selection: false,
                                            close_modal: false,
                                            message,
                                        }
                                    });
                                    crate::tr!(
                                        self,
                                        "provider-api-key-saving-server",
                                        provider = provider_id
                                    )
                                    .to_string()
                                }
                                None => crate::tr!(self, "provider-server-no-active").to_string(),
                            }
                        }
                    }
                    ("server", Some("disconnect" | "remove")) => {
                        let server_url = self.resolved_server_url_snapshot();
                        let provider_id = parts
                            .get(2)
                            .map(|value| value.trim().to_string())
                            .filter(|value| !value.is_empty())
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
                        match provider_id {
                            Some(provider_id) => {
                                let lang = self.lang.clone();
                                let announced = provider_id.clone();
                                self.spawn_selector(async move {
                                    let (state, message) =
                                        match Self::remove_server_provider(&server_url, &provider_id)
                                            .await
                                        {
                                            Ok(updated) => (
                                                Some(updated),
                                                i18n::t(
                                                    &lang,
                                                    "provider-disconnected",
                                                    &[("label", &provider_id)],
                                                )
                                                .to_string(),
                                            ),
                                            Err(error) => (
                                                None,
                                                i18n::t(
                                                    &lang,
                                                    "provider-disconnect-failed",
                                                    &[
                                                        ("provider", &provider_id),
                                                        ("error", &error),
                                                    ],
                                                )
                                                .to_string(),
                                            ),
                                        };
                                    SelectorOutcome::Settled {
                                        state,
                                        remember_selection: false,
                                        close_modal: false,
                                        message,
                                    }
                                });
                                crate::tr!(
                                    self,
                                    "provider-removing-on-server",
                                    label = announced
                                )
                                .to_string()
                            }
                            None => crate::tr!(self, "provider-disconnect-no-provider").to_string(),
                        }
                    }
                    ("server", Some("add" | "custom")) => {
                        let provider_id = parts.get(2).map(|value| value.trim()).unwrap_or("");
                        let base_url = parts.get(3).map(|value| value.trim()).unwrap_or("");
                        let model = parts.get(4).map(|value| value.trim()).unwrap_or("");
                        if provider_id.is_empty() || base_url.is_empty() || model.is_empty() {
                            crate::tr!(self, "provider-add-usage").to_string()
                        } else {
                            let mut label_parts = Vec::new();
                            let mut api_key: Option<String> = None;
                            let mut api_key_env: Option<String> = None;
                            let mut provider_kind = "openai_compat".to_string();
                            let mut i = 5usize;
                            while i < parts.len() {
                                match parts[i] {
                                    "--api-key" => {
                                        if let Some(value) = parts.get(i + 1) {
                                            api_key = Some((*value).to_string());
                                            i += 2;
                                        } else {
                                            label_parts.push(parts[i]);
                                            i += 1;
                                        }
                                    }
                                    "--api-key-env" => {
                                        if let Some(value) = parts.get(i + 1) {
                                            api_key_env = Some((*value).to_string());
                                            i += 2;
                                        } else {
                                            label_parts.push(parts[i]);
                                            i += 1;
                                        }
                                    }
                                    "--provider" | "--format" => {
                                        if let Some(value) = parts.get(i + 1) {
                                            provider_kind = (*value).to_string();
                                            i += 2;
                                        } else {
                                            label_parts.push(parts[i]);
                                            i += 1;
                                        }
                                    }
                                    value => {
                                        label_parts.push(value);
                                        i += 1;
                                    }
                                }
                            }

                            let label = if label_parts.is_empty() {
                                provider_id.to_string()
                            } else {
                                label_parts.join(" ")
                            };
                            let step = ApiKeyStep {
                                provider_id: provider_id.to_string(),
                                label,
                                api_key_env,
                                provider_kind: Some(provider_kind),
                                base_url: Some(base_url.trim_end_matches('/').to_string()),
                                model_name: Some(model.to_string()),
                                source: ProviderPickerSource::ServerAddable,
                                input: String::new(),
                                cursor: 0,
                                show_key: false,
                            };
                            let server_url = self.resolved_server_url_snapshot();
                            let lang = self.lang.clone();
                            let key = api_key.clone().unwrap_or_default();
                            let added_id = provider_id.to_string();
                            let added_url = base_url.to_string();
                            let added_model = model.to_string();
                            let announced = provider_id.to_string();
                            self.spawn_selector(async move {
                                match Self::add_server_provider(&server_url, &step, &key).await {
                                    Ok(()) => {
                                        let state = Self::fetch_server_backend_state_async(
                                            &server_url,
                                        )
                                        .await
                                        .ok();
                                        SelectorOutcome::Settled {
                                            state,
                                            remember_selection: true,
                                            close_modal: false,
                                            message: i18n::t(
                                                &lang,
                                                "provider-add-server-success",
                                                &[
                                                    ("provider", &added_id),
                                                    ("url", &added_url),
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
                                        message: i18n::t(
                                            &lang,
                                            "provider-add-error-server",
                                            &[("error", &error)],
                                        )
                                        .to_string(),
                                    },
                                }
                            });
                            crate::tr!(self, "provider-adding-on-server", provider = announced)
                                .to_string()
                        }
                    }
                    ("server", Some(provider_id)) if !provider_id.trim().is_empty() => {
                        // Changing the provider changes THIS session, not the
                        // server's active one. Pick the provider's own current
                        // model when the session is moving to a different one.
                        let provider = provider_id.trim().to_string();
                        let model = if self.session_model_pair().1.as_deref() == Some(&provider) {
                            self.session_model_pair().0
                        } else {
                            let from_state = |state: &ServerBackendStateView| {
                                state
                                    .providers
                                    .iter()
                                    .find(|entry| entry.id == provider)
                                    .and_then(|entry| {
                                        entry
                                            .active_model
                                            .clone()
                                            .or_else(|| entry.models.first().cloned())
                                    })
                            };
                            self.server_backend_state
                                .as_ref()
                                .and_then(from_state)
                                .or_else(|| {
                                    self.refresh_server_backend_state()
                                        .ok()
                                        .as_ref()
                                        .and_then(from_state)
                                })
                        };
                        match self.set_focused_session_pair(Some(provider.clone()), model) {
                            Ok(()) => {
                                self.persist_focused_session_pair();
                                provider_applied = true;
                                let (model, _) = self.session_model_pair();
                                crate::tr!(
                                    self,
                                    "provider-active-session",
                                    provider = provider,
                                    model = model.unwrap_or_else(|| "—".into())
                                )
                                .to_string()
                            }
                            Err(error) => error,
                        }
                    }
                    (_, None) => self.open_provider_picker(),
                    (_, Some("models")) => match self.active_provider_config_snapshot() {
                        Ok(provider_config) => {
                            // Off the UI thread: the fetch used to block the
                            // whole screen. The answer lands in the session
                            // that asked, through `poll_models_inbox`.
                            let Some(session_id) = self.active_session_id.clone() else {
                                return;
                            };
                            let inbox = self.models_inbox.clone();
                            let lang = self.lang.clone();
                            let base_url = provider_config.base_url.clone();
                            let display_url = base_url.clone();
                            let known = self.connection_snapshot.model_context_sizes.clone();
                            tokio::spawn(async move {
                                // The whole answer, not just the ids: this is
                                // one of the three places the direct TUI
                                // refreshes a provider's models, and the facts
                                // it declares are written down here too.
                                let listing =
                                    blazer_common::llm::fetch_openai_compat_model_listing(
                                        &provider_config,
                                    )
                                    .await;
                                let result = match &listing {
                                    Ok(listing) => {
                                        App::store_declared_listing(&base_url, listing, &known);
                                        Ok(listing.models.clone())
                                    }
                                    Err(error) => Err(error.to_string()),
                                };
                                let message =
                                    super::app_provider_picker::provider_models_message(
                                        &lang, &base_url, result,
                                    );
                                if let Ok(mut queue) = inbox.lock() {
                                    queue.push(super::app_provider_picker::ModelsOutcome {
                                        session_id,
                                        message,
                                    });
                                }
                            });
                            crate::tr!(
                                self,
                                "provider-models-fetching",
                                provider = display_url
                            )
                            .to_string()
                        }
                        Err(error) => {
                            crate::tr!(self, "provider-not-configured-error", error = error).to_string()
                        }
                    },
                    (_, Some("endpoint")) | (_, Some("base-url")) => {
                        let endpoint = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if endpoint.trim().is_empty() {
                            crate::tr!(self, "provider-endpoint-usage").to_string()
                        } else {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.base_url = Some(endpoint.trim().to_string());
                            }) {
                                Ok(path) => {
                                    crate::tr!(
                                        self,
                                        "provider-endpoint-saved",
                                        path = path,
                                        url = endpoint.trim()
                                    )
                                    .to_string()
                                }
                                Err(error) => {
                                    crate::tr!(self, "provider-endpoint-failed", error = error).to_string()
                                }
                            }
                        }
                    }
                    (_, Some("api-key")) => {
                        let api_key = parts.iter().skip(2).copied().collect::<Vec<_>>().join(" ");
                        if api_key.trim().is_empty() {
                            crate::tr!(self, "provider-api-key-usage-direct").to_string()
                        } else {
                            // Snapshot-backed: the provider/namespace this key
                            // gets filed under is THIS process's own.
                            let connection = self.connection_snapshot.clone();
                            if let Some(provider_id) = connection
                                        .provider
                                        .clone()
                                        .filter(|value| !value.trim().is_empty())
                                    {
                                        let auth_namespace = connection
                                            .auth_namespace
                                            .clone()
                                            .unwrap_or_else(|| "tui".into());
                                        let result = if matches!(
                                            api_key.trim().to_lowercase().as_str(),
                                            "clear" | "none" | "remove"
                                        ) {
                                            remove_provider_credential(
                                                &auth_namespace,
                                                &provider_id,
                                            )
                                        } else {
                                            self.store_key_for_service(
                                                &provider_id,
                                                api_key.trim(),
                                            )
                                        };

                                        match result {
                                            Ok(auth_path) => {
                                                match self.update_client_connection(|connection| {
                                                    connection.mode = Some("direct".into());
                                                    connection.api_key = None;
                                                    connection.api_key_env = None;
                                                }) {
                                                    Ok(config_path) => {
                                                        if matches!(
                                                            api_key.trim().to_lowercase().as_str(),
                                                            "clear" | "none" | "remove"
                                                        ) {
                                                            crate::tr!(
                                                                self,
                                                                "provider-key-cleared",
                                                                path = auth_path.display(),
                                                                provider = provider_id,
                                                                config = config_path
                                                            )
                                                            .to_string()
                                                        } else {
                                                            crate::tr!(
                                                                self,
                                                                "provider-key-saved",
                                                                path = auth_path.display(),
                                                                namespace = auth_namespace,
                                                                provider = provider_id,
                                                                config = config_path
                                                            )
                                                            .to_string()
                                                        }
                                                    }
                                                    Err(error) => {
                                                        let path = auth_path.display().to_string();
                                                        crate::tr!(
                                                            self,
                                                            "provider-api-key-save-config-error",
                                                            path = path,
                                                            error = error
                                                        )
                                                        .to_string()
                                                    }
                                                }
                                            }
                                            Err(error) => {
                                                crate::tr!(self, "provider-key-save-failed", error = error).to_string()
                                            }
                                        }
                                    } else {
                                        crate::tr!(self, "provider-key-no-provider").to_string()
                                    }
                            }
                        }
                    (_, Some("api-key-env")) => match parts.get(2) {
                        Some(var_name) if !var_name.trim().is_empty() => {
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.api_key = None;
                                connection.api_key_env = Some(var_name.trim().to_string());
                            }) {
                                Ok(path) => crate::tr!(
                                    self,
                                    "provider-key-env-saved",
                                    var = var_name.trim(),
                                    path = path
                                )
                                .to_string(),
                                Err(error) => {
                                    crate::tr!(self, "provider-key-env-failed", error = error).to_string()
                                }
                            }
                        }
                        _ => crate::tr!(self, "provider-key-env-usage").to_string(),
                    },
                    (_, Some("remote")) => match (parts.get(2), parts.get(3)) {
                        (Some(provider), Some(api_key))
                            if !provider.trim().is_empty() && !api_key.trim().is_empty() =>
                        {
                            let provider_trimmed = provider.trim().to_string();
                            let catalog = std::env::current_dir().ok().and_then(|cwd| {
                                resolve_direct_provider(Some(&cwd), &provider_trimmed)
                            });
                            let auth_namespace = self
                                .connection_snapshot
                                .auth_namespace
                                .clone()
                                .unwrap_or_else(|| "tui".into());
                            match self.store_key_for_service(&provider_trimmed, api_key.trim()) {
                                Ok(auth_path) => match self.update_client_connection(|connection| {
                                    connection.mode = Some("direct".into());
                                    connection.provider = Some(provider_trimmed.clone());
                                    connection.api_key = None;
                                    connection.api_key_env = None;
                                    if let Some(entry) = catalog {
                                        connection.base_url = Some(entry.base_url);
                                        if connection
                                            .model
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|value| !value.is_empty())
                                            .is_none()
                                        {
                                            connection.model = entry.default_model;
                                            connection.model_name = None;
                                        }
                                    }
                                }) {
                                    Ok(config_path) => crate::tr!(
                                        self,
                                        "provider-remote-saved",
                                        provider = provider.trim(),
                                        config = config_path,
                                        path = auth_path.display(),
                                        namespace = auth_namespace,
                                        id = provider_trimmed
                                    )
                                    .to_string(),
                                    Err(error) => {
                                        let path = auth_path.display().to_string();
                                        crate::tr!(
                                            self,
                                            "provider-api-key-save-config-error",
                                            path = path,
                                            error = error
                                        )
                                        .to_string()
                                    }
                                },
                                Err(error) => {
                                    crate::tr!(self, "provider-remote-failed", error = error).to_string()
                                }
                            }
                        }
                        _ => crate::tr!(self, "provider-remote-usage").to_string(),
                    },
                    (_, Some("local")) => match parts.get(2) {
                        Some(provider) if !provider.trim().is_empty() => {
                            let provider_trimmed = provider.trim().to_string();
                            let catalog = std::env::current_dir().ok().and_then(|cwd| {
                                resolve_direct_provider(Some(&cwd), &provider_trimmed)
                            });
                            match self.update_client_connection(|connection| {
                                connection.mode = Some("direct".into());
                                connection.provider = Some(provider_trimmed.clone());
                                connection.api_key = None;
                                if let Some(entry) = catalog {
                                    connection.base_url = Some(entry.base_url);
                                    if connection
                                        .model
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|value| !value.is_empty())
                                        .is_none()
                                    {
                                        connection.model = entry.default_model;
                                        connection.model_name = None;
                                    }
                                }
                            }) {
                                Ok(path) => crate::tr!(
                                    self,
                                    "provider-local-saved",
                                    provider = provider.trim(),
                                    path = path
                                )
                                .to_string(),
                                Err(error) => {
                                    crate::tr!(self, "provider-local-failed", error = error).to_string()
                                }
                            }
                        }
                        _ => crate::tr!(self, "provider-local-usage").to_string(),
                    },
                    (_, Some(provider_name)) => {
                        let provider_trimmed = provider_name.trim().to_string();
                        let catalog = std::env::current_dir()
                            .ok()
                            .and_then(|cwd| resolve_direct_provider(Some(&cwd), &provider_trimmed));
                        // The ChatGPT subscription is not in the models.dev
                        // catalogue and never will be: it is an account, not a
                        // provider you can point a base URL at. Without this
                        // arm the switch would keep the PREVIOUS provider's
                        // base_url, model and api_key_env, and the first
                        // request would carry OpenCode's model to OpenAI's
                        // backend on a Kimi environment variable.
                        let is_chatgpt = provider_trimmed == "chatgpt";
                        // A name nobody knows is a typo or a subcommand that
                        // does not exist in direct mode (`/provider add`).
                        // Saving it left the TUI on a provider called «add»,
                        // with no window for its model (17-11). `custom` is the
                        // old flexible endpoint and stays allowed.
                        if catalog.is_none() && !is_chatgpt && provider_trimmed != "custom" {
                            crate::tr!(self, "provider-unknown-direct", provider = provider_trimmed)
                                .to_string()
                        } else {
                        match self.update_client_connection(|connection| {
                            let previous_provider = connection.provider.clone();
                            connection.mode = Some("direct".into());
                            connection.provider = Some(provider_trimmed.clone());
                            if is_chatgpt {
                                // One endpoint per sign-in path (lote 86). The
                                // provider config overwrites this again from
                                // the credential, but the file must not keep
                                // pointing at the path this machine abandoned.
                                connection.base_url = Some(match Self::chatgpt_sign_in() {
                                    blazer_common::chatgpt_oauth::SignInMethod::Official => {
                                        blazer_common::chatgpt_oauth::OFFICIAL_RESPONSES_ENDPOINT
                                    }
                                    blazer_common::chatgpt_oauth::SignInMethod::Codex => {
                                        blazer_common::chatgpt_oauth::SUBSCRIPTION_ENDPOINT
                                    }
                                }
                                .to_string());
                                connection.api_format = Some("responses".into());
                                // The credential is an OAuth token from the
                                // store, resolved per request. Any key or env
                                // var left here belongs to another provider.
                                connection.api_key = None;
                                connection.api_key_env = None;
                                let model_is_openai = connection
                                    .model_name
                                    .as_deref()
                                    .or(connection.model.as_deref())
                                    .is_some_and(|model| model.starts_with("gpt-"));
                                if !model_is_openai {
                                    connection.model = Some(
                                        blazer_common::chatgpt_oauth::DEFAULT_SUBSCRIPTION_MODEL
                                            .to_string(),
                                    );
                                    connection.model_name = None;
                                }
                            } else if let Some(entry) = catalog {
                                switch_connection_to_catalog_provider(
                                    connection,
                                    previous_provider.as_deref(),
                                    entry,
                                );
                            }
                        }) {
                            Ok(path) => {
                                // Ask the new provider what its models hold,
                                // now, while the user is here and expecting a
                                // moment's work. Leaving it until they happen
                                // to open `/model` means the context reads as
                                // unknown in between, and "abre el selector una
                                // vez" is not something anyone should have to
                                // know.
                                self.refresh_declared_models();
                                crate::tr!(
                                    self,
                                    "provider-active-direct",
                                    provider = provider_name.trim(),
                                    path = path
                                )
                                .to_string()
                            }
                            Err(error) => crate::tr!(self, "provider-save-failed", error = error).to_string(),
                        }
                        }
                    }
                };
                if self.is_agent_busy()
                    && provider_model_identity(self) != identity_before
                {
                    msg.push_str(&next_turn_note(&self.lang, true));
                }
                // The shared door, so an order that only opened a picker
                // leaves nothing behind: `/provider` alone pushed a «System»
                // row with no text (03-12).
                if self.defer_provider_notice && provider_applied {
                    // The provider picker drove this switch: its notice is
                    // held back for the flow's single closing line
                    // (encargo 270, 4). A refusal is never held back.
                    self.picker_flow_changed = true;
                } else {
                    self.push_system_message(msg);
                }
            }
            SyncCommand::Apiformat => {
                let msg = match parts.get(1).copied() {
                    Some(fmt) if matches!(fmt.to_lowercase().as_str(), "openai" | "anthropic" | "responses") => {
                        let fmt_lower = fmt.to_lowercase();
                        match self.update_client_connection(|connection| {
                            connection.api_format = Some(fmt_lower.clone());
                        }) {
                            Ok(path) => crate::tr!(
                                self,
                                "apiformat-saved",
                                format = fmt_lower,
                                path = path
                            )
                            .to_string(),
                            Err(error) => {
                                crate::tr!(self, "apiformat-save-failed", error = error).to_string()
                            }
                        }
                    }
                    Some(other) => {
                        crate::tr!(self, "apiformat-unknown", format = other).to_string()
                    }
                    None => {
                        // The values are a closed list: show them instead of
                        // pretending a status line is an answer.
                        self.open_api_format_picker();
                        String::new()
                    }
                };
                self.push_system_message(msg);
            }
            SyncCommand::Server => {
                // `/server on` switches to server mode with the address already
                // saved, instead of making the user type it again. The full
                // story is in `server_command`.
                let msg = self.server_command(&parts[1..]);
                self.push_system_message(msg);
            }
            SyncCommand::Usage => {
                let message = self.usage_report();
                self.push_system_message(message);
            }
            SyncCommand::Status => {
                // `notify` is the one thing `/status` changes rather than
                // shows: the notices' switch (decision 6.4, lote 219).
                match parts.get(1).copied() {
                    Some("notify") => {
                        let msg = self.status_command(&parts[2..]);
                        if !msg.trim().is_empty() {
                            self.push_system_message(msg);
                        }
                    }
                    _ => self.open_status_modal(),
                }
            }
            SyncCommand::Recap => {
                self.start_recap();
            }
            SyncCommand::Review => {
                self.start_review();
            }
            SyncCommand::Key => {
                self.start_key_entry(&parts[1..]);
            }
            SyncCommand::Probe => {
                self.start_probe(&parts[1..]);
            }
            SyncCommand::Todo => {
                let message = self.todo_command(&parts[1..]);
                self.push_system_message(message);
            }
            SyncCommand::Skill => {
                let message = self.skill_command(&parts[1..]);
                self.push_system_message(message);
            }
            SyncCommand::Permissions => {
                let args = parts[1..].join(" ");
                if args.trim().is_empty() {
                    // The rules in place; picking one changes its list.
                    self.open_permission_picker();
                } else {
                    let m = self.permissions_command(&args);
                    self.push_system_message(m);
                }
            }
            SyncCommand::Extras => {
                let args = parts[1..].join(" ");
                if args.trim().is_empty() {
                    // Which connector, with its state — and the on/off after it.
                    self.open_extras_picker();
                } else {
                    let m = self.extras_command(&args);
                    self.push_system_message(m);
                }
            }
            SyncCommand::Cost => match parts.get(1).copied() {
                // The export stays a one-line answer; everything else is the
                // screen.
                Some("csv") => {
                    let message = self.spend_command(&parts[1..]);
                    self.push_system_message(message);
                }
                Some("session") | Some("conversation") => {
                    self.open_cost_modal(super::app_cost_modal::CostView::Conversation)
                }
                Some("accounts") => self.open_cost_modal(super::app_cost_modal::CostView::Accounts),
                // `/cost` already opens on the month, and `spend_command_with`
                // answers both spellings; the dispatcher refused them as if
                // they did not exist, so `/cost month` was unreachable (123).
                Some("month") | Some("mes") => {
                    self.open_cost_modal(super::app_cost_modal::CostView::Models)
                }
                Some(other) => {
                    let message = crate::tr!(self, "cmd-cost-unknown-arg", arg = other).to_string();
                    self.push_system_message(message);
                }
                None => self.open_cost_modal(super::app_cost_modal::CostView::Models),
            },
            SyncCommand::Tools => {
                self.open_tools_modal();
            }
            SyncCommand::Coauthor => {
                // `/coauthor` (also `/tools coauthor`) says the state and takes
                // `on`/`off`; the panel is `/tools`.
                let current = self.active_session().map(|s| s.coauthor).unwrap_or(true);
                let wanted = match parts.get(1).map(|word| word.to_lowercase()) {
                    Some(word) if matches!(word.as_str(), "on" | "si" | "sí" | "true") => Some(true),
                    Some(word) if matches!(word.as_str(), "off" | "no" | "false") => Some(false),
                    Some(_) => None,
                    None => Some(!current),
                };
                match wanted {
                    Some(on) => {
                        let sessions_dir = self.session_store_dir();
                        let message = self.set_coauthor_in(&sessions_dir, on);
                        self.push_system_message(message);
                    }
                    None => {
                        let key = if current {
                            "coauthor-status-on"
                        } else {
                            "coauthor-status-off"
                        };
                        let message = crate::tui::i18n::t_simple(&self.lang, key).to_string();
                        self.push_system_message(message);
                    }
                }
            }
            SyncCommand::Thinking => {
                let key = if let Some(s) = self.active_session_mut() {
                    s.show_thinking = !s.show_thinking;
                    Some(if s.show_thinking {
                        "cmd-thinking-on"
                    } else {
                        "cmd-thinking-off"
                    })
                } else {
                    None
                };
                if let Some(key) = key {
                    let message = crate::tui::i18n::t_simple(&self.lang, key).to_string();
                    self.push_system_message(message);
                }
            }
            SyncCommand::Attach => {
                let path_arg = parts.get(1).copied();
                match attach_image(path_arg) {
                    Ok(path) => self.attach_image_at_cursor(path),
                    Err(e) => self.push_system_message(e),
                }
            }
            SyncCommand::Sessions => {
                let message = self.open_session_picker();
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            SyncCommand::Rewind => {
                if let Err(error) = self.open_rewind_picker() {
                    self.push_system_message(error);
                }
            }
            SyncCommand::Models => {
                self.open_task_models_modal();
            }
            SyncCommand::Generation => match parts.get(1).copied() {
                // `/gen key` files the fal key (the one generation needs);
                // `/gen key openrouter` another service's.
                Some("key") => {
                    let service = parts.get(2).copied().unwrap_or("fal");
                    self.start_key_entry(&[service]);
                }
                _ => self.open_generation_tiers_modal(),
            },
            SyncCommand::Agents => match (parts.get(1).copied(), parts.get(2).copied()) {
                (Some("new"), _) => {
                    self.open_agents_list();
                    self.open_agent_new_from_list();
                }
                (Some("delete"), Some(name)) => {
                    self.confirm_agent_delete(name);
                }
                _ => self.open_agents_list(),
            },
            SyncCommand::Fork => {
                let message = self.fork_session_command(&parts[1..]);
                self.push_system_message(message);
            }
            SyncCommand::Btw => {
                // A refusal is a line in the conversation that stays; opening
                // the margin is a toast, because the margin's transcript is the
                // conversation and not a place for the app's notes.
                if let Some(message) = self.btw_command(&parts[1..]) {
                    self.push_system_message(message);
                }
            }
            SyncCommand::Ask => match parse_ask_command(cmd) {
                Ok((profile, question)) => {
                    let message = build_ask_message(&profile, &question);
                    let priority = if self.is_agent_busy() {
                        CommandPriority::Normal
                    } else {
                        CommandPriority::High
                    };
                    self.command_queue()
                        .push(QueuedCommand::UserMessage(message), priority);
                }
                // The parser's own hint is not shown: like `/goal`, the
                // screen takes its wording from the catalogue.
                Err(_) => {
                    let message = crate::tr!(self, "ask-usage").to_string();
                    self.push_system_message(message);
                }
            },
            SyncCommand::Goal if parts.len() == 1 => {
                let m = self.goal_status_command(false);
                self.push_system_message(m);
            }
            SyncCommand::Goal
                if parts.len() == 2 && matches!(parts[1], "clear" | "stop" | "off" | "cancel") =>
            {
                let m = self.goal_status_command(true);
                self.push_system_message(m);
            }
            SyncCommand::Goal => match parse_goal_command(cmd) {
                Ok(objective) => {
                    if self.active_goal_objective.is_some() {
                        let message = crate::tr!(self, "goal-replacing").to_string();
                        self.push_system_message(message);
                    }
                    let message = build_goal_activation_message(&objective);
                    let priority = if self.is_agent_busy() {
                        CommandPriority::Normal
                    } else {
                        CommandPriority::High
                    };
                    self.command_queue()
                        .push(QueuedCommand::UserMessage(message), priority);
                }
                Err(_) => {
                    let message = crate::tr!(self, "goal-usage").to_string();
                    self.push_system_message(message);
                }
            },
            // `/computer-use` and `/browser` are the same two switches the
            // `/tools` panel flips, and they are the SESSION's: the order
            // opens the door for the conversation in front, and it is
            // forgotten when that conversation closes (lote 110).
            SyncCommand::ComputerUse => {
                let dir = self.session_store_dir();
                let on = !self.session_tools_setting().computer_use;
                let message = self.toggle_tool_switch_in(&dir, "computer-use", on);
                self.push_system_message(message);
            }
            SyncCommand::Browser => {
                // `/tools browser choose` is the selector the decision of
                // 11-12 asked for (27.1): the person picks one of the browsers
                // detection found and Blazer remembers it. A bare `/browser`
                // keeps flipping this session's door.
                let parts: Vec<&str> = cmd.split_whitespace().collect();
                if let Some(index) = parts.iter().position(|part| *part == "choose") {
                    let wanted = parts.get(index + 1).copied();
                    let message = self.browser_selector_message(wanted);
                    self.push_system_message(message);
                } else {
                    let dir = self.session_store_dir();
                    let on = !self.session_tools_setting().browser;
                    let message = self.toggle_tool_switch_in(&dir, "browser", on);
                    self.push_system_message(message);
                }
            }
            SyncCommand::Script => {
                let dir = self.session_store_dir();
                let on = !self.session_tools_setting().run_script;
                let message = self.toggle_tool_switch_in(&dir, "script", on);
                self.push_system_message(message);
            }
            // The master skills switch. OFF is not a filter: `build_skills_prompt`
            // is never called, so the index never reaches the system prompt and
            // the agent has no idea skills exist. The messages say exactly that.
            SyncCommand::Sk => {
                use crate::tui::utils::{parse_skills_command, SkillsCommand};
                let msg = match parse_skills_command(cmd) {
                    SkillsCommand::Status => {
                        if Self::skills_enabled() {
                            crate::tr!(self, "cmd-skills-status-on").to_string()
                        } else {
                            crate::tr!(self, "cmd-skills-status-off").to_string()
                        }
                    }
                    SkillsCommand::Set(enabled) => match Self::set_skills_enabled(enabled) {
                        Ok(path) => {
                            let key = if enabled {
                                "cmd-skills-on"
                            } else {
                                "cmd-skills-off"
                            };
                            i18n::t(&self.lang, key, &[("path", &path)]).to_string()
                        }
                        Err(error) => {
                            crate::tr!(self, "cmd-skills-save-failed", error = error).to_string()
                        }
                    },
                    SkillsCommand::Invalid => crate::tr!(self, "cmd-skills-usage").to_string(),
                };
                self.push_system_message(msg);
            }
            SyncCommand::Exa => {
                use crate::tui::utils::{mask_secret, parse_exa_command, ExaCommand};
                let namespace = self
                    .connection_snapshot
                    .auth_namespace
                    .clone()
                    .unwrap_or_else(|| "tui".to_string());
                match parse_exa_command(cmd) {
                    ExaCommand::Set(key) => {
                        match self.store_key_for_service(
                            blazer_common::EXA_PROVIDER_ID,
                            key.trim(),
                        ) {
                            Ok(_) => {
                                let mask = mask_secret(&key);
                                let m =
                                    crate::tr!(self, "cmd-exa-key-saved", mask = mask).to_string();
                                self.push_system_message(m);
                            }
                            Err(e) => {
                                let m = crate::tr!(self, "cmd-exa-key-save-failed", error = e)
                                    .to_string();
                                self.push_system_message(m);
                            }
                        }
                    }
                    ExaCommand::Clear => {
                        match blazer_common::remove_provider_credential(
                            &namespace,
                            blazer_common::EXA_PROVIDER_ID,
                        ) {
                            Ok(_) => {
                                let m = crate::tr!(self, "cmd-exa-key-deleted").to_string();
                                self.push_system_message(m);
                            }
                            Err(e) => {
                                let m = crate::tr!(self, "cmd-exa-key-clear-failed", error = e)
                                    .to_string();
                                self.push_system_message(m);
                            }
                        }
                    }
                    ExaCommand::Status => {
                        let namespaces =
                            blazer_common::auth_lookup_namespaces(Some(namespace.as_str()));
                        let configured = blazer_common::resolve_provider_api_key(
                            &namespaces,
                            blazer_common::EXA_PROVIDER_ID,
                        )
                        .is_some()
                            || std::env::var("EXA_API_KEY")
                                .ok()
                                .filter(|v| !v.trim().is_empty())
                                .is_some();
                        let state = if configured {
                            crate::tr!(self, "exa-configured").to_string()
                        } else {
                            crate::tr!(self, "exa-not-configured").to_string()
                        };
                        let message =
                            crate::tr!(self, "exa-status", state = state).to_string();
                        self.push_system_message(message);
                    }
                }
            }
            SyncCommand::Help => {
                self.open_help_modal();
            }
            SyncCommand::Dictation => {
                // `/dictation`, and the words that change the ear or the key.
                // Everything it does lands in the transcript, where an answer
                // about paths and devices can be read at length.
                self.handle_dictation_command(&parts[1..]);
            }
            SyncCommand::Theme => {
                let msg = match parts.get(1).copied() {
                    Some(name) if !name.trim().is_empty() => self.set_active_theme(name.trim()),
                    // P13 — no args opens the picker modal (live preview);
                    // the plain text listing stays available via the modal's filter.
                    _ => self.open_theme_picker(),
                };
                self.push_system_message(msg);
            }
            SyncCommand::Deck => {
                let msg = self.deck_command(&parts[1..]);
                self.push_system_message(msg);
            }
            // Easter egg: replay the startup Matrix rain for a couple of
            // seconds. Registered in COMMANDS (with /mx alias) so it never
            // leaks to the LLM as a plain user message.
            SyncCommand::Matrix => {
                if self.startup_complete {
                    self.matrix_started = Some(Instant::now());
                }
            }
            SyncCommand::Lang => match parts.get(1).copied() {
                Some("en") => {
                    self.lang = i18n::lang_en();
                    i18n::speak(&self.lang);
                    let m = crate::tr!(self, "cmd-lang-changed-en").to_string();
                    self.push_system_message(m);
                }
                Some("es") => {
                    self.lang = i18n::lang_es();
                    i18n::speak(&self.lang);
                    let m = crate::tr!(self, "cmd-lang-changed-es").to_string();
                    self.push_system_message(m);
                }
                Some(other) => {
                    let m = crate::tr!(self, "cmd-lang-unknown", arg = other).to_string();
                    self.push_system_message(m);
                }
                None => {
                    let current = if self.lang == i18n::lang_en() {
                        "en"
                    } else {
                        "es"
                    };
                    let m = crate::tr!(self, "cmd-lang-current", lang = current).to_string();
                    self.push_system_message(m);
                }
            },
            SyncCommand::Remote => {
                let args: Vec<&str> = parts[1..].to_vec();
                let message = self.remote_command(&args);
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            SyncCommand::Take => {
                let args: Vec<&str> = parts[1..].to_vec();
                let message = self.take_command(&args);
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            SyncCommand::Peers => {
                let args: Vec<&str> = parts[1..].to_vec();
                let message = self.peers_command(&args);
                if !message.trim().is_empty() {
                    self.push_system_message(message);
                }
            }
            },
        }
        self.save_history();
    }

    /// The one write behind Ctrl+R in the session picker: the title goes into
    /// `session_id`'s transcript with `title_locked`, so the auto-namer never
    /// overwrites it, and every panel showing that session learns the new
    /// title. It is keyed by the id the session lives under on disk, never by
    /// the panel key, which `/new` keeps on the conversation before (11-11).
    pub(super) fn rename_session_in(
        &mut self,
        sessions_dir: &Path,
        session_id: &str,
        new_title: &str,
    ) -> Result<String, String> {
        let mut store = blazer_core::SessionStore::new_in_dir(sessions_dir, session_id)
            .map_err(|e| i18n::t(&self.lang, "cmd-rename-open-failed", &[("error", &e)]).into_owned())?;
        store
            .append_locked_title(new_title)
            .map_err(|e| {
                i18n::t(&self.lang, "cmd-rename-save-failed", &[("error", &e)]).into_owned()
            })?;
        for state in self.sessions.values_mut() {
            if let Some(session) = state.session.as_mut() {
                if session.id == session_id {
                    session.title = Some(new_title.to_string());
                }
            }
        }
        Ok(i18n::t(&self.lang, "cmd-rename-set", &[("title", &new_title)]).into_owned())
    }
}

/// Point the connection at a catalogue provider.
///
/// Changing provider takes the new one's settings and drops the old one's:
/// its inline key, its key variable, its wire format and a model it does not
/// serve. Keeping them was the bug the ChatGPT arm above already warns about,
/// and it bit again on 2026-10-02: after OpenCode, PrimaLabs inherited
/// `api_key_env = "OPENCODE_API_KEY"` and `api_format = "responses"`.
/// Re-selecting the same provider keeps what is there.
pub(super) fn switch_connection_to_catalog_provider(
    connection: &mut super::models::BlazerClientTomlConnection,
    previous_provider: Option<&str>,
    entry: blazer_common::llm::DirectProviderCatalogEntry,
) {
    let changed = previous_provider.map(str::trim) != Some(entry.id.trim());
    let blank = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .is_none()
    };
    connection.base_url = Some(entry.base_url.clone());
    if changed {
        connection.api_key = None;
        connection.api_key_env = entry.api_key_env.clone();
        connection.api_format = None;
        let served = connection.model.as_deref().is_some_and(|model| {
            entry.models.iter().any(|m| m == model) || entry.default_model.as_deref() == Some(model)
        });
        if !served {
            connection.model = entry.default_model.clone();
            connection.model_name = None;
        }
        return;
    }
    if blank(&connection.api_key) && blank(&connection.api_key_env) {
        connection.api_key_env = entry.api_key_env.clone();
    }
    if blank(&connection.model) {
        connection.model = entry.default_model.clone();
        connection.model_name = None;
    }
}

#[cfg(test)]
mod server_command_tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    /// Direct mode with an address saved: what it is connected to, and the
    /// three orders. The technical block (`ws:`, `file:`) is not here any more
    /// — it lives in `/status`.
    #[test]
    fn the_status_in_direct_mode_says_what_is_saved_and_offers_the_three_orders() {
        let text = server_status_message(
            &lang_es(),
            "direct",
            Some("http://server:8181"),
            None,
        );
        assert!(text.starts_with("Conexión: directo"), "{text}");
        assert!(
            text.contains("Servidor guardado: http://server:8181 (sin usar ahora)"),
            "{text}"
        );
        assert!(
            text.contains("/server on            conectar a ese servidor"),
            "{text}"
        );
        assert!(text.contains("/server <dirección>"), "{text}");
        assert!(text.contains("/server direct"), "{text}");
        assert!(!text.contains("ws:"), "the ws URL belongs to /status: {text}");
        assert!(
            !text.contains("file:"),
            "the config path belongs to /status: {text}"
        );
    }

    /// Nothing saved yet: offering `/server on` would be an order that cannot
    /// work, so the first address is what the block asks for.
    #[test]
    fn with_no_saved_address_the_block_asks_for_one() {
        let text = server_status_message(&lang_es(), "direct", None, None);
        assert!(text.contains("Servidor guardado: —"), "{text}");
        assert!(!text.contains("/server on"), "{text}");
        assert!(text.contains("/server <dirección>   conectar con un servidor la primera vez"), "{text}");
        assert!(text.contains("/server direct"), "{text}");
    }

    /// Server mode names the address, and says provider and model when the
    /// server has told us.
    #[test]
    fn the_status_in_server_mode_names_the_server_and_what_it_runs() {
        let text = server_status_message(
            &lang_es(),
            "server",
            Some("http://server:8181"),
            Some(("OpenAI", Some("gpt-5.2"))),
        );
        assert!(
            text.starts_with("Conexión: server · http://server:8181"),
            "{text}"
        );
        assert!(text.contains("Proveedor: OpenAI"), "{text}");
        assert!(text.contains("Modelo: gpt-5.2"), "{text}");
        assert!(text.contains("/server on"), "{text}");
    }

    /// The complaint of 12-11: a server that does not answer used to print
    /// "No se pudo leer el backend ahora mismo: Cargando estado del servidor",
    /// the wording of a background refresh, not of a failure.
    #[test]
    fn a_dead_server_says_it_cannot_connect() {
        let err = "tcp connect error: Connection refused";
        let text = server_connect_failed_message(
            &lang_es(),
            "http://server:8181",
            err,
            true,
        );
        assert!(
            text.starts_with("No puedo conectar con http://server:8181: tcp connect error"),
            "{text}"
        );
        assert!(
            text.contains("La dirección queda guardada, pero sigues en directo"),
            "it says what happened to the address and where the mode stands: {text}"
        );
        assert!(!text.contains("Cargando estado del servidor"), "{text}");

        // From server mode nothing is written, and it says so.
        let kept = server_connect_failed_message(&lang_es(), "http://x:1", err, false);
        assert!(kept.contains("No he cambiado nada"), "{kept}");
    }

    /// The whole point of the probe: `/server on` against an address nobody is
    /// listening on must come back as a failure, quickly, instead of switching.
    #[tokio::test(flavor = "multi_thread")]
    async fn probing_a_server_that_is_not_there_fails() {
        let error = App::probe_server_connection("http://127.0.0.1:1")
            .expect_err("nothing listens on port 1");
        assert!(!error.is_empty());
        let text = server_connect_failed_message(&lang_es(), "http://127.0.0.1:1", &error, true);
        assert!(text.contains("No puedo conectar con http://127.0.0.1:1"), "{text}");
    }

    /// Every key the command prints resolves in both languages: a missing one
    /// shows up as `{missing: …}` in the chat.
    #[test]
    fn every_server_text_exists_in_both_languages() {
        for lang in [lang_es(), lang_en()] {
            for key in [
                "cmd-server-connection-direct",
                "cmd-server-saved-none",
                "cmd-server-hint-on",
                "cmd-server-hint-url",
                "cmd-server-hint-direct",
                "cmd-server-hint-first",
                "cmd-server-no-url",
                "cmd-server-failed-saved",
                "cmd-server-failed-kept",
                "cmd-server-direct-on",
                "cmd-server-direct-error",
                "cmd-server-save-error",
                "cmd-server-next-turn",
            ] {
                let text = crate::tui::i18n::t_simple(&lang, key);
                assert!(
                    !text.starts_with("{missing"),
                    "{key} is missing for {lang:?}: {text}"
                );
            }
            for (key, args) in [
                ("cmd-server-connection-server", vec![("url", "http://h:1")]),
                ("cmd-server-saved-unused", vec![("url", "http://h:1")]),
                ("cmd-server-provider", vec![("provider", "OpenAI")]),
                ("cmd-server-model", vec![("model", "m")]),
                ("cmd-server-connected", vec![("url", "http://h:1")]),
                (
                    "cmd-server-connect-failed",
                    vec![("url", "http://h:1"), ("error", "boom")],
                ),
                ("cmd-server-direct-saved", vec![("url", "http://h:1")]),
            ] {
                let borrowed: Vec<(&str, &dyn std::fmt::Display)> = args
                    .iter()
                    .map(|(name, value)| (*name, value as &dyn std::fmt::Display))
                    .collect();
                let text = crate::tui::i18n::t(&lang, key, &borrowed);
                assert!(
                    !text.starts_with("{missing"),
                    "{key} is missing for {lang:?}: {text}"
                );
            }
        }
    }

    /// The token rule from encargo 23 still holds on the success message: it
    /// carries the address the person typed, never a WS URL with a credential.
    #[test]
    fn the_connected_message_carries_no_token() {
        let text = server_connected_message(
            &lang_es(),
            "http://h:8181",
            Some("OpenAI"),
            Some("gpt-5.2"),
            "",
        );
        assert!(text.starts_with("Conectado a http://h:8181"), "{text}");
        assert!(text.contains("Proveedor: OpenAI"), "{text}");
        assert!(!text.contains("token="), "{text}");
    }
}

#[cfg(test)]
mod provider_switch_tests {
    use super::switch_connection_to_catalog_provider;
    use crate::tui::models::BlazerClientTomlConnection;
    use blazer_common::llm::DirectProviderCatalogEntry;

    fn primalabs() -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: "primalabs".into(),
            base_url: "https://api.primalabs.ai/v1".into(),
            default_model: Some("primalabs-ai/MiMo-V2.6-Pro".into()),
            models: vec!["primalabs-ai/MiMo-V2.6-Pro".into()],
            ..Default::default()
        }
    }

    #[test]
    fn switching_provider_drops_the_old_ones_key_format_and_model() {
        let mut connection = BlazerClientTomlConnection {
            provider: Some("opencode-go".into()),
            api_key_env: Some("OPENCODE_API_KEY".into()),
            api_format: Some("responses".into()),
            model: Some("glm-5.3".into()),
            ..Default::default()
        };
        switch_connection_to_catalog_provider(&mut connection, Some("opencode-go"), primalabs());
        assert_eq!(
            connection.base_url.as_deref(),
            Some("https://api.primalabs.ai/v1")
        );
        assert_eq!(connection.api_key_env, None);
        assert_eq!(connection.api_format, None);
        assert_eq!(
            connection.model.as_deref(),
            Some("primalabs-ai/MiMo-V2.6-Pro")
        );
    }

    #[test]
    fn reselecting_the_same_provider_keeps_what_is_there() {
        let mut connection = BlazerClientTomlConnection {
            provider: Some("primalabs".into()),
            api_format: Some("responses".into()),
            model: Some("primalabs-ai/DeepSeek-V4-Flash-0731".into()),
            ..Default::default()
        };
        switch_connection_to_catalog_provider(&mut connection, Some("primalabs"), primalabs());
        assert_eq!(connection.api_format.as_deref(), Some("responses"));
        assert_eq!(
            connection.model.as_deref(),
            Some("primalabs-ai/DeepSeek-V4-Flash-0731")
        );
    }
}

#[cfg(test)]
mod family_dispatch_tests {
    use super::*;
    use crate::tui::i18n::lang_es;

    fn last_message(app: &App) -> String {
        app.active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default()
    }

    fn user_messages(app: &App) -> usize {
        app.active_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .filter(|message| matches!(message.role, MessageRole::User))
                    .count()
            })
            .unwrap_or(0)
    }

    fn system_messages(app: &App) -> Vec<String> {
        app.active_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .filter(|message| matches!(message.role, MessageRole::System))
                    .map(|message| message.content.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `/remote take` does not exist any more (decided 03-12: «quítalo ya»).
    /// The family answers the line it answers for any word it does not know,
    /// it does not take anything, and it does not name a spelling that is
    /// gone: `/take` is the only way.
    #[test]
    fn the_remote_family_does_not_take_sessions() {
        let mut app = App::default();
        app.lang = lang_es();
        app.handle_command("/remote take");

        let said = system_messages(&app);
        assert_eq!(said.len(), 1, "one answer, the usage line: {said:?}");
        assert!(
            said[0].starts_with("Uso: /remote"),
            "the family lists its subcommands: {}",
            said[0]
        );
        assert!(
            !said[0].contains("take"),
            "`take` is not one of them: {}",
            said[0]
        );
        assert!(app.pending_take.is_none(), "nothing is asked for");
        assert!(
            !app.sessions.values().any(|session| session.read_only),
            "nothing was taken"
        );
        assert_eq!(user_messages(&app), 0, "nothing reaches the model");
    }

    /// Taking a session over is one order, `/take`, and it answers on its own.
    /// The `/conv` family that used to spell it `/conv take` is gone (03-12):
    /// the line it used to answer is not an order any more, so it goes to the
    /// model like any other text.
    #[test]
    fn taking_a_session_is_one_order_and_the_family_spelling_is_gone() {
        let mut app = App::default();
        app.lang = lang_es();
        app.handle_command("/take");
        assert!(
            !system_messages(&app).is_empty(),
            "the order answers where it always did"
        );
        assert!(
            !crate::tui::command_families::is_known_command("/conv take"),
            "the family spelling answers nothing"
        );
    }

    /// `/status recap` and `/recap` are one order written two ways.
    #[test]
    fn a_family_spelling_does_the_same_as_its_shortcut() {
        let mut by_shortcut = App::default();
        by_shortcut.lang = lang_es();
        by_shortcut.handle_command("/recap");
        let mut by_family = App::default();
        by_family.lang = lang_es();
        by_family.handle_command("/status recap");

        assert!(!last_message(&by_shortcut).trim().is_empty());
        assert_eq!(last_message(&by_shortcut), last_message(&by_family));
    }

    /// The spelling that carries its own argument: `/skills on` is `/sk on`.
    #[test]
    fn a_subcommand_arg_reaches_the_row() {
        let mut app = App::default();
        app.lang = lang_es();
        app.handle_command("/skills pending");
        let by_family = last_message(&app);

        let mut shortcut = App::default();
        shortcut.lang = lang_es();
        shortcut.handle_command("/skill");

        assert_eq!(by_family, last_message(&shortcut));
        assert!(!by_family.trim().is_empty(), "the person gets an answer");
    }

    /// A family alone never reaches the model: it answers with what it holds.
    #[test]
    fn a_bare_family_lists_its_subcommands_and_is_not_a_message() {
        let mut app = App::default();
        app.lang = lang_es();
        app.handle_command("/skills");

        let answer = last_message(&app);
        assert!(answer.contains("/skills on"), "{answer}");
        assert!(answer.contains("/skills pending"), "{answer}");
        assert_eq!(user_messages(&app), 0, "nothing was sent as a user message");
    }

    /// A word the family does not know is answered by the family, with the
    /// list — also not a message for the model.
    #[test]
    fn an_unknown_subcommand_answers_with_the_list() {
        let mut app = App::default();
        app.lang = lang_es();
        app.handle_command("/skills inventado");

        let answer = last_message(&app);
        assert!(answer.contains("inventado"), "{answer}");
        assert!(answer.contains("/skills on"), "{answer}");
        assert_eq!(user_messages(&app), 0);
    }

    /// While the agent works, `/compact undo` must wait for the turn like
    /// `/compact`: the queue keeps the row's spelling, not the family's.
    #[test]
    fn a_family_spelling_is_routed_and_queued_as_its_row() {
        let mut app = App::default();
        app.lang = lang_es();
        app.status = AppStatus::Generating;

        app.execute_or_queue_command("/compact undo".to_string());
        assert!(
            matches!(
                app.command_queue().peek(),
                Some(QueuedCommand::SlashCommand(cmd)) if cmd == "/compact undo"
            ),
            "the queue holds the row spelling"
        );

        // A family that answers on the screen runs at once, even mid-turn.
        app.execute_or_queue_command("/skills".to_string());
        assert!(last_message(&app).contains("/skills on"));
    }
}

#[cfg(test)]
mod next_turn_tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    #[test]
    fn the_note_is_silent_when_idle_and_translated_when_busy() {
        assert!(next_turn_note(&lang_es(), false).is_empty());
        assert!(next_turn_note(&lang_es(), true).contains("siguiente turno"));
        assert!(next_turn_note(&lang_en(), true).contains("next turn"));
    }

    #[test]
    fn a_mid_turn_model_change_does_not_move_the_header() {
        let mut app = App::default();
        app.turn_model_label = Some("modelo-viejo".into());
        app.status = AppStatus::Generating;
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("proveedor".into());
        app.connection_snapshot.model = Some("modelo-nuevo".into());

        assert_eq!(
            app.active_model_provider_label(),
            "modelo-viejo",
            "the header must describe the turn in flight"
        );
    }

    /// `/model` with no argument only opens the selector. It used to get the
    /// next-turn note anyway, which was a lie: nothing had changed yet.
    #[test]
    fn opening_the_model_picker_mid_turn_does_not_announce_a_change() {
        let mut app = App::default();
        app.lang = lang_es();
        app.status = AppStatus::Generating;
        app.handle_command("/model");

        let text = app
            .active_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .map(|message| message.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        assert!(!text.contains("siguiente turno"), "{text}");
    }

    #[test]
    fn the_identity_sees_a_real_provider_change() {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("uno".into());
        app.connection_snapshot.model = Some("m1".into());
        let before = provider_model_identity(&app);
        app.connection_snapshot.provider = Some("dos".into());
        assert_ne!(provider_model_identity(&app), before);
    }
}

#[cfg(test)]
mod argument_error_tests {
    use super::*;

    fn last_system_message(app: &App) -> String {
        app.active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default()
    }

    #[test]
    fn an_unknown_cost_argument_is_an_error_not_the_models_screen() {
        let mut app = App::default();
        app.handle_command("/cost inventado");
        assert!(app.modal.is_none(), "no screen for an unknown argument");
        let text = last_system_message(&app);
        assert!(text.contains("inventado"), "{text}");
        assert!(text.contains("/cost"), "{text}");
    }

    /// `/cost month` and `/cost mes` are the spellings `spend_command_with`
    /// answers with the month report, and the screen already opens on the
    /// month. The dispatcher refused both as if they did not exist (lote 123,
    /// point 3), so the spelling was unreachable from the prompt.
    #[test]
    fn cost_month_is_a_spelling_that_opens_the_screen() {
        for spelling in ["/cost month", "/cost mes"] {
            let mut app = App::default();
            app.handle_command(spelling);
            assert!(
                matches!(app.modal, Some(crate::tui::modals::AppModal::Cost(_))),
                "{spelling} must open the spending screen, not answer an error"
            );
        }
    }

    #[test]
    fn an_unknown_language_is_an_error_with_the_options() {
        let mut app = App::default();
        app.handle_command("/lang fr");
        let text = last_system_message(&app);
        assert!(text.contains("fr"), "{text}");
        assert!(text.contains("es") && text.contains("en"), "{text}");
    }

    #[test]
    fn an_invalid_mode_is_an_error_that_lists_the_real_modes() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let before = app.active_session().unwrap().mode.clone();
        app.handle_command("/mode imposible");
        let text = last_system_message(&app);
        assert!(text.contains("imposible"), "{text}");
        for mode in crate::tui::session_mode::PICKER_MODES {
            assert!(text.contains(mode), "mode {mode} is missing: {text}");
        }
        assert!(
            text.contains("auto"),
            "auto was the one the model forgot: {text}"
        );
        assert_eq!(app.active_session().unwrap().mode, before);
    }

    #[test]
    fn thinking_says_which_state_it_left() {
        let mut app = App::default();
        app.handle_command("/thinking");
        let first = last_system_message(&app);
        assert!(!first.trim().is_empty(), "changing it must say something");
        app.handle_command("/thinking");
        let second = last_system_message(&app);
        assert!(!second.trim().is_empty());
        assert_ne!(first, second, "the two states must not read the same");
    }

    /// Review of lot 66 (B1): `/effort on` is the same word the picker offers
    /// for «Activado», and the order used to refuse it as unknown.
    #[test]
    fn effort_on_is_accepted_by_the_order() {
        let dir = tempfile::TempDir::new().unwrap();
        let _path = crate::tui::config_paths::test_override::override_client_config_path(
            dir.path().join("blazer-client.toml"),
        );
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();

        app.execute_or_queue_command("/effort on".to_string());

        let text = last_system_message(&app);
        assert!(
            !text.contains("desconocido"),
            "the order takes the word: {text}"
        );
        assert_eq!(
            app.connection_snapshot.reasoning_effort.as_deref(),
            Some("on"),
            "{text}"
        );
    }
}

#[cfg(test)]
mod localized_command_texts {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    fn last_message(app: &App) -> String {
        app.active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default()
    }

    #[test]
    fn search_speaks_the_ui_language_in_direct_mode() {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());

        app.lang = lang_es();
        let spanish = app.search_providers_command(None, None);
        app.lang = lang_en();
        let english = app.search_providers_command(None, None);

        assert!(spanish.contains("modo directo"), "{spanish}");
        assert!(english.contains("direct mode"), "{english}");
        assert_ne!(spanish, english);
    }

    /// 17-11: `/provider add` in direct mode fell into the catch-all and saved
    /// «add» as the active provider. Nothing knew that provider, so the TUI
    /// lost the model's window and showed DeepSeek at 8.2k. A name the catalog
    /// does not have changes nothing and says so.
    #[test]
    fn an_unknown_provider_in_direct_mode_is_refused_and_nothing_is_saved() {
        let home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.lang = lang_es();

        app.handle_command("/provider add");

        let message = last_message(&app);
        assert!(message.contains("No existe el proveedor «add»"), "{message}");
        let saved = std::fs::read_to_string(home.path().join(".blazer").join("client.toml"))
            .unwrap_or_default();
        assert!(!saved.contains("\"add\""), "nothing is written: {saved}");

        app.lang = lang_en();
        app.handle_command("/provider no-existe x");
        let message = last_message(&app);
        assert!(message.contains("There is no provider «no-existe»"), "{message}");
    }

    /// 17-11: `/provider opencode-go` typed in direct mode said «no va»,
    /// while picking it in the modal worked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn provider_by_name_in_direct_mode_switches_the_session() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.lang = lang_es();

        app.handle_command("/provider opencode-go");

        let message = last_message(&app);
        assert_eq!(
            app.session_model_pair().1.as_deref(),
            Some("opencode-go"),
            "the session runs on it now; the TUI said: {message}"
        );
    }

    #[test]
    fn provider_usage_and_apiformat_errors_are_translated() {
        let mut app = App::default();
        app.lang = lang_es();
        app.handle_command("/provider api-key-env");
        let spanish = last_message(&app);
        app.handle_command("/apiformat nada");
        let spanish_format = last_message(&app);
        assert!(spanish.contains("Usa /provider api-key-env"), "{spanish}");
        assert!(spanish_format.contains("desconocido"), "{spanish_format}");

        app.lang = lang_en();
        app.handle_command("/provider api-key-env");
        let english = last_message(&app);
        app.handle_command("/apiformat nada");
        let english_format = last_message(&app);
        assert!(english.contains("Use /provider api-key-env"), "{english}");
        assert!(english_format.contains("Unknown format"), "{english_format}");
    }

    #[test]
    fn goal_and_exa_answer_in_the_ui_language() {
        let mut app = App::default();
        app.lang = lang_en();
        app.active_goal_objective = Some("algo".into());
        app.handle_command("/goal otra cosa");
        assert!(
            last_message(&app).contains("Replacing the previous"),
            "{}",
            last_message(&app)
        );
        app.handle_command("/exa");
        let exa = last_message(&app);
        assert!(exa.contains("Exa:"), "{exa}");
        assert!(exa.contains("Usage: /exa"), "{exa}");

        app.lang = lang_es();
        app.handle_command("/exa");
        let exa_es = last_message(&app);
        assert!(exa_es.contains("Uso: /exa"), "{exa_es}");
    }

    #[test]
    fn the_remaining_fixed_texts_exist_in_both_languages() {
        for key in [
            "cmd-computer-use-enabled",
            "cmd-computer-use-disabled",
            "agent-deleted",
            "agent-delete-failed",
            "agent-delete-not-found",
        ] {
            let es = crate::tui::i18n::t_simple(&lang_es(), key).to_string();
            let en = crate::tui::i18n::t_simple(&lang_en(), key).to_string();
            assert!(!es.starts_with("{missing"), "{key} missing in es");
            assert!(!en.starts_with("{missing"), "{key} missing in en");
            assert_ne!(es, en, "{key} is not translated");
        }
    }
}

#[cfg(test)]
mod blank_notice_command_tests {
    use super::*;
    use crate::tui::i18n::lang_es;

    /// 03-12: right after «Generación cancelada por el usuario» a «System» row
    /// with nothing in it appeared. `/provider` with no argument only opens the
    /// picker — no text to say — and it pushed that empty answer as a notice
    /// anyway. `/mode` had the same shape and an `if` of its own instead of the
    /// shared door.
    #[test]
    fn an_order_that_only_opens_a_picker_leaves_no_blank_system_row() {
        let _home = crate::tui::test_env::HomeGuard::new();
        for order in ["/provider", "/mode"] {
            let mut app = App::default();
            app.lang = lang_es();
            app.connection_snapshot.mode = Some("direct".into());
            app.connection_snapshot.provider = Some("custom".into());
            app.connection_snapshot.model = Some("modelo".into());

            app.handle_command(order);

            let blank = app
                .active_session()
                .expect("the app starts with a session")
                .messages
                .iter()
                .filter(|message| matches!(message.role, MessageRole::System))
                .filter(|message| message.content.trim().is_empty())
                .count();
            assert_eq!(
                blank, 0,
                "{order} left a blank notice in the transcript"
            );
            assert!(
                app.modal.is_some() || app.mode_menu_selected.is_some(),
                "{order}: the picker is the answer; the row is not"
            );
        }
    }
}
