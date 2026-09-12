use super::*;

impl App {
    pub(super) fn current_prompt_profile(connection_mode: &str) -> PromptProfile {
        // TUI always executes tools locally regardless of connection mode.
        // "server" mode only proxies the LLM call — it does not move tool execution server-side.
        let server_extras = (connection_mode == "server").then(|| {
            "LLM relay: your provider API calls are proxied through a Blazer server. \
This is transparent to you — all tools still run locally in the TUI.\n\
Server extras available on top of local capabilities:\n\
- Shared memory: memory files are synced with the web UI and other connected clients.\n\
- Shadow-git: sessions are tracked in a git-backed store on the server for cross-device access.\n\
These extras are additive. Prefer local tools for all file and workspace operations."
                .to_string()
        });
        PromptProfile {
            assistant_name: "Blazer".into(),
            surface: ClientSurface::Tui,
            workload: PromptWorkload::Coding,
            execution_mode: PromptExecutionMode::Direct,
            additional_instructions: server_extras,
        }
    }

    pub(super) fn client_config_path_for_write() -> std::result::Result<std::path::PathBuf, String>
    {
        if let Some(path) = find_client_config_path() {
            return Ok(path);
        }
        let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
        Ok(cwd.join("blazer-client.toml"))
    }

    /// `[ui].claude_code_skills_enabled` from blazer-client.toml (default
    /// true). Gates the read-only Claude Code skills/memory import for the
    /// in-process agent; a missing/unparseable config keeps the default.
    pub(super) fn claude_code_skills_enabled() -> bool {
        find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .and_then(|config| config.ui)
            .and_then(|ui| ui.claude_code_skills_enabled)
            .unwrap_or(true)
    }

    /// `[ui].skills_enabled` resolution. Split out from the reader below so
    /// the "absent means on" rule is testable without a real config file on
    /// disk (the reader itself depends on cwd/env via `find_client_config_path`).
    pub(super) fn skills_enabled_in(config: &BlazerClientToml) -> bool {
        config
            .ui
            .as_ref()
            .and_then(|ui| ui.skills_enabled)
            .unwrap_or(true)
    }

    /// `[ui].skills_enabled` from blazer-client.toml (default true).
    ///
    /// Read fresh on every call, and the caller (`handle_submit_kind`) builds
    /// a new `AgentBuilder` per turn — so `/skills on|off` lands on the NEXT
    /// turn with no restart. A missing/unparseable config keeps the default,
    /// which must be `true`: failing to read a preference file must not
    /// silently strip the agent of its skills.
    pub(super) fn skills_enabled() -> bool {
        find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .map(|config| Self::skills_enabled_in(&config))
            .unwrap_or(true)
    }

    /// Persist the skills switch to the client config (`[ui] skills_enabled`).
    /// Same shape as `persist_theme` in app_theme.rs — the one existing bit of
    /// prior art for a command mutating `[ui]` — except the error is returned
    /// rather than only logged: `/skills off` that failed to write would come
    /// back on at the next restart, and the user must be told.
    /// Returns the config path written, the way `update_client_connection`
    /// does — the user needs to know WHICH file now holds the switch.
    pub(super) fn set_skills_enabled(enabled: bool) -> std::result::Result<String, String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        config
            .ui
            .get_or_insert_with(Default::default)
            .skills_enabled = Some(enabled);
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    pub(super) fn load_client_toml_for_write(
    ) -> std::result::Result<(std::path::PathBuf, BlazerClientToml), String> {
        let path = Self::client_config_path_for_write()?;
        let config = if path.exists() {
            let content = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            toml::from_str::<BlazerClientToml>(&content).map_err(|e| e.to_string())?
        } else {
            let current = Self::llm_from_env().ok();
            BlazerClientToml {
                connection: Some(BlazerClientTomlConnection {
                    mode: Some("direct".into()),
                    provider: Some("custom".into()),
                    auth_namespace: Some("tui".into()),
                    server_url: Some("http://localhost:8080".into()),
                    server_provider: None,
                    server_model: None,
                    base_url: current.as_ref().map(|cfg| cfg.endpoint.clone()),
                    model: current.as_ref().map(|cfg| cfg.model.clone()),
                    model_name: None,
                    api_key: None,
                    api_key_env: None,
                    api_format: None,
                    // Absent, not "auto": leaving it out is what lets the
                    // resolution ladder run. Writing a value here would freeze
                    // whatever today's default is into every new config file.
                    tool_mode: None,
                    reasoning_effort: current
                        .as_ref()
                        .and_then(|cfg| cfg.reasoning_effort.clone()),
                    sync_slug: None,
                    model_context_sizes: BTreeMap::new(),
                    model_output_tokens: BTreeMap::new(),
                    preserve_reasoning: current
                        .as_ref()
                        .and_then(|cfg| cfg.preserve_reasoning),
                }),
                workspace: None,
                ui: None,
                workloads: None,
            }
        };
        Ok((path, config))
    }

    pub(super) fn save_client_toml(
        path: &std::path::Path,
        config: &BlazerClientToml,
    ) -> std::result::Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let rendered = toml::to_string_pretty(config).map_err(|e| e.to_string())?;
        // Atomic write: a crash mid-write must not truncate the client config
        // (server URL / providers / token) and leave the user unable to connect.
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, rendered).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// Set (Some) or clear (None) the per-model context in client.toml (direct mode).
    pub(super) fn set_direct_model_context(model: &str, ctx: Option<u32>) -> Result<(), String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let mut conn = config.connection.take().unwrap_or_default();
        match ctx {
            Some(v) => {
                conn.model_context_sizes.insert(model.to_string(), v);
            }
            None => {
                conn.model_context_sizes.remove(model);
            }
        }
        config.connection = Some(conn);
        Self::save_client_toml(&path, &config)
    }

    /// Set (Some) or clear (None) the per-model max output tokens in client.toml
    /// (direct mode). Mirrors `set_direct_model_context`.
    pub(super) fn set_direct_model_output_tokens(
        model: &str,
        output_tokens: Option<u32>,
    ) -> Result<(), String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let mut conn = config.connection.take().unwrap_or_default();
        match output_tokens {
            Some(v) => {
                conn.model_output_tokens.insert(model.to_string(), v);
            }
            None => {
                conn.model_output_tokens.remove(model);
            }
        }
        config.connection = Some(conn);
        Self::save_client_toml(&path, &config)
    }

    pub(super) fn apply_connection_runtime_overrides(connection: &BlazerClientTomlConnection) {
        if let Some(endpoint) = connection
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            std::env::set_var("CODEX_LLM_ENDPOINT", endpoint);
        }
        if let Some(model) = connection
            .model
            .as_deref()
            .or(connection.model_name.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            std::env::set_var("CODEX_LLM_MODEL", model);
        }
        match connection
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(api_key) => std::env::set_var("CODEX_LLM_API_KEY", api_key),
            None => std::env::remove_var("CODEX_LLM_API_KEY"),
        }
    }

    pub(super) fn update_client_connection<F>(
        &mut self,
        mutator: F,
    ) -> std::result::Result<String, String>
    where
        F: FnOnce(&mut BlazerClientTomlConnection),
    {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let connection = config
            .connection
            .get_or_insert_with(|| BlazerClientTomlConnection {
                mode: Some("direct".into()),
                provider: Some("openai_compat".into()),
                server_url: Some("http://localhost:8080".into()),
                ..BlazerClientTomlConnection::default()
            });
        mutator(connection);
        Self::apply_connection_runtime_overrides(connection);
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    pub(super) fn add_welcome_message(&mut self) {
        let connection_mode = Self::resolved_connection_mode();
        let (llm_info, status) = match connection_mode.as_str() {
            "server" => {
                let server_url = Self::resolved_server_url();
                match self.refresh_server_backend_state() {
                    Ok(state) => {
                        let active_model = state.active_model.clone().unwrap_or_else(|| "—".into());
                        (
                            format!("[server  {}  {}]", server_url, active_model),
                            AppStatus::Ready,
                        )
                    }
                    Err(error) => {
                        self.clear_server_backend_cache();
                        (
                            format!("[server  {}  sin backend: {}]", server_url, error),
                            AppStatus::Error(
                                i18n::t(&self.lang, "server-connect-failed", &[("error", &error)])
                                    .to_string(),
                            ),
                        )
                    }
                }
            }
            "offline" => ("[offline]".into(), AppStatus::Ready),
            _ => match Self::llm_from_env() {
                Ok(cfg) => (
                    format!("[{}  {}]", cfg.model, cfg.endpoint),
                    AppStatus::Ready,
                ),
                Err(err) => (
                    format!(
                        "[{}]",
                        i18n::t(&self.lang, "llm-not-configured-short", &[("error", &err)])
                    ),
                    AppStatus::Error(i18n::t_simple(&self.lang, "create-config-hint").to_string()),
                ),
            },
        };
        let ready_msg = i18n::t(&self.lang, "client-ready", &[("hint", &llm_info)]);
        let welcome_hint = i18n::t_simple(&self.lang, "welcome-hint");
        if let Some(s) = self.active_session_mut() {
            s.messages.push(ChatMessage {
                id: "welcome".into(),
                role: MessageRole::System,
                content: format!("{}\n\n{}", ready_msg, welcome_hint),
                thinking: None,
                tools: vec![],
                attachments: vec![],

                kind: None,
                timestamp: chrono::Local::now().into(),
            });
        }
        self.status = status;
    }
}

#[cfg(test)]
mod skills_switch_tests {
    use super::*;

    fn toml_config(text: &str) -> BlazerClientToml {
        toml::from_str(text).expect("client toml parses")
    }

    #[test]
    fn absent_means_skills_are_on() {
        assert!(App::skills_enabled_in(&toml_config("")));
        assert!(App::skills_enabled_in(&toml_config(
            "[ui]\nlang = \"es\"\n"
        )));
    }

    #[test]
    fn an_explicit_false_turns_them_off() {
        assert!(!App::skills_enabled_in(&toml_config(
            "[ui]\nskills_enabled = false\n"
        )));
        assert!(App::skills_enabled_in(&toml_config(
            "[ui]\nskills_enabled = true\n"
        )));
    }

    #[test]
    fn the_two_skills_switches_are_independent() {
        // Isolating ~/.claude must not read as "no skills at all".
        let config = toml_config("[ui]\nclaude_code_skills_enabled = false\n");
        assert!(App::skills_enabled_in(&config));
    }

    #[test]
    fn a_round_trip_through_toml_keeps_unknown_ui_keys() {
        // The writer re-serialises the whole file; `extra` is what keeps a key
        // this build does not know about (mouse, max_scroll_lines, ...).
        let mut config = toml_config("[ui]\nmouse = true\nlang = \"es\"\n");
        config
            .ui
            .get_or_insert_with(Default::default)
            .skills_enabled = Some(false);
        let rendered = toml::to_string_pretty(&config).unwrap();
        let reparsed = toml_config(&rendered);
        let ui = reparsed.ui.expect("[ui] survives the round trip");
        assert_eq!(ui.skills_enabled, Some(false));
        assert_eq!(ui.lang.as_deref(), Some("es"));
        assert!(ui.extra.contains_key("mouse"), "unknown keys must survive");
    }
}
