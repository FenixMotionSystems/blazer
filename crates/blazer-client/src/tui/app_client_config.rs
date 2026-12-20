use super::*;

impl App {
    /// The profile every agent this TUI builds starts from.
    ///
    /// Server mode adds nothing to it. The TUI executes its own tools in both
    /// modes; the relay only forwards the model call, so describing it to the
    /// model cost a paragraph on every turn (and the model read it as part of
    /// its identity — B1, 2026-11-30). What the relay does is the server's
    /// business, and the model loses nothing by not being told.
    pub(super) fn current_prompt_profile() -> PromptProfile {
        PromptProfile {
            assistant_name: "Blazer".into(),
            surface: ClientSurface::Tui,
            workload: PromptWorkload::Coding,
            execution_mode: PromptExecutionMode::Direct,
            additional_instructions: None,
            personalization: Self::personalization(),
        }
    }

    /// `[person]` of the `client.toml` in force: the person's own instructions,
    /// who they are and the tone they chose (lote 156).
    ///
    /// Read fresh on every call, like `skills_enabled()`, because the whole
    /// agent is rebuilt per turn — an edit lands on the next turn with no
    /// restart. A file that is missing, unreadable or has no `[person]` is
    /// «nothing written», which is the prompt this lote found.
    pub(super) fn personalization() -> Option<Personalization> {
        super::config_paths::personalization_in_force()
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

    /// `[ui].compaction_expanded` resolution. Split out from the reader below
    /// so the "absent means folded" rule is testable without a real config
    /// file on disk.
    pub(super) fn compaction_expanded_in(config: &BlazerClientToml) -> bool {
        config
            .ui
            .as_ref()
            .and_then(|ui| ui.compaction_expanded)
            .unwrap_or(false)
    }

    /// `[ui].compaction_expanded` from blazer-client.toml (default false: a
    /// compaction marker is born folded, lote 257). Read fresh on every call,
    /// like `skills_enabled()`: the marker a compaction appends is folded or
    /// not by what the file says at that moment, with no restart.
    pub(super) fn compaction_expanded() -> bool {
        find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .map(|config| Self::compaction_expanded_in(&config))
            .unwrap_or(false)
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

    /// `[sandbox].pass_env` from a parsed config, sorted and without
    /// repeats — the jail treats the list as a set, and a hand-edited file
    /// may well have both. Split out from the reader below so the shape is
    /// testable without a real config file on disk.
    pub(super) fn sandbox_pass_env_in(config: &BlazerClientToml) -> Vec<String> {
        let mut names: Vec<String> = config
            .sandbox
            .as_ref()
            .and_then(|sandbox| sandbox.pass_env.clone())
            .unwrap_or_default();
        names.retain(|name| blazer_common::sandbox::valid_env_name(name));
        names.sort();
        names.dedup();
        names
    }

    /// `[sandbox].writable_paths` from a parsed config: the places the `auto`
    /// jail mounts read-write, absolute and never a key store (lote 226).
    /// Split out from the reader below so the rule is testable without a real
    /// file on disk.
    pub(super) fn sandbox_writable_paths_in(config: &BlazerClientToml) -> Vec<std::path::PathBuf> {
        let mut paths: Vec<std::path::PathBuf> = config
            .sandbox
            .as_ref()
            .and_then(|sandbox| sandbox.writable_paths.clone())
            .unwrap_or_default()
            .iter()
            .filter_map(|raw| blazer_common::sandbox::valid_jail_writable_path(raw))
            .collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// `[sandbox] writable_paths` from blazer-client.toml, read fresh on every
    /// call like `sandbox_pass_env`: the agent is rebuilt per turn, so a line
    /// the person just wrote lands on the very next one.
    pub(super) fn sandbox_writable_paths() -> Vec<std::path::PathBuf> {
        find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .map(|config| Self::sandbox_writable_paths_in(&config))
            .unwrap_or_default()
    }

    /// `[sandbox] pass_env` from blazer-client.toml, read fresh on every call
    /// like `skills_enabled()`: the agent is rebuilt per turn, so the file the
    /// «Siempre» answer just wrote lands on the very next one.
    pub(super) fn sandbox_pass_env() -> Vec<String> {
        find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .map(|config| Self::sandbox_pass_env_in(&config))
            .unwrap_or_default()
    }

    /// Add one name to `[sandbox] pass_env` — the «Siempre» answer on an
    /// `env_request` card. Duplicates are collapsed, so answering «Siempre»
    /// twice about the same variable writes it once. Returns the config path
    /// written, like `set_skills_enabled`: a promise that failed to save would
    /// be broken on the next run, and the person must be told.
    pub(super) fn set_sandbox_pass_env(name: &str) -> std::result::Result<String, String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let mut names = Self::sandbox_pass_env_in(&config);
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
        config
            .sandbox
            .get_or_insert_with(Default::default)
            .pass_env = Some(names);
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    /// `[remote] all` from a parsed config. Split out from the reader below so
    /// "absent means off" is testable without a real file on disk.
    pub(super) fn remote_all_in(config: &BlazerClientToml) -> bool {
        config
            .remote
            .as_ref()
            .map(|remote| remote.all)
            .unwrap_or(false)
    }

    /// `[remote] all` as it stands on disk: whether every session this client
    /// opens is offered for remote control.
    pub(super) fn remote_all_enabled() -> bool {
        find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .map(|config| Self::remote_all_in(&config))
            .unwrap_or(false)
    }

    /// Persist the `/remote all` switch (`[remote] all`). Returns the file
    /// written, like `set_skills_enabled`: a switch that failed to save would
    /// come back off at the next restart, and the person must be told.
    pub(super) fn set_remote_all(enabled: bool) -> std::result::Result<String, String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        config.remote.get_or_insert_with(Default::default).all = enabled;
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    /// `[browser] id` as it stands on disk: the browser the selector
    /// remembered, when it remembered one (decision of 11-12, 27.1). The id a
    /// browser was saved under is normalized the way detection spells it, so a
    /// hand-written `Google-Chrome` still means Chrome.
    pub(super) fn browser_choice() -> Option<String> {
        find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<BlazerClientToml>(&content).ok())
            .and_then(|config| config.browser)
            .and_then(|browser| browser.id)
            .map(|id| blazer_core::tools::browser::normalize_browser_id(&id))
            .filter(|id| !id.is_empty())
    }

    /// Remember which browser the agent drives (`[browser] id`), or forget it
    /// with `None`. Returns the file written: a choice that failed to save
    /// would come back as "nobody chose" and the next open would ask again.
    pub(super) fn set_browser_choice(id: Option<&str>) -> std::result::Result<String, String> {
        let (path, mut config) = Self::load_client_toml_for_write()?;
        let browser = config.browser.get_or_insert_with(Default::default);
        browser.id = id
            .map(|id| blazer_core::tools::browser::normalize_browser_id(id))
            .filter(|id| !id.is_empty());
        Self::save_client_toml(&path, &config)?;
        Ok(path.display().to_string())
    }

    pub(super) fn load_client_toml_for_write(
    ) -> std::result::Result<(std::path::PathBuf, BlazerClientToml), String> {
        let path = Self::client_config_path_for_write()?;
        Self::load_client_toml_at(&path)
    }

    /// Same as `load_client_toml_for_write`, but against a path handed in
    /// directly instead of one resolved via `find_client_config_path` (a cwd
    /// walk). Split out so both `App::default()`'s startup snapshot and the
    /// omen-alpha tests can point it at an explicit temp file — changing the
    /// process's cwd for a test would race every other test in this binary,
    /// which run in parallel.
    pub(super) fn load_client_toml_at(
        path: &std::path::Path,
    ) -> std::result::Result<(std::path::PathBuf, BlazerClientToml), String> {
        let config = if path.exists() {
            let content = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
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
                    // A brand-new file has no choice behind that effort yet, so
                    // there is no pair to record: it speaks for the model the
                    // connection itself names, which is the one it was resolved
                    // from.
                    reasoning_effort_provider: None,
                    reasoning_effort_model: None,
                    sync_slug: None,
                    access_client_id: None,
                    model_context_sizes: BTreeMap::new(),
                    model_output_tokens: BTreeMap::new(),
                    model_tokenizers: BTreeMap::new(),
                    // Nothing has been asked about this provider yet: the
                    // refresh fills these in the first time it lands.
                    model_input_modalities: BTreeMap::new(),
                    model_output_modalities: BTreeMap::new(),
                    model_tool_call: BTreeMap::new(),
                    model_reasoning_support: BTreeMap::new(),
                    preserve_reasoning: current.as_ref().and_then(|cfg| cfg.preserve_reasoning),
                }),
                workspace: None,
                ui: None,
                workloads: None,
                remote: None,
                // A brand-new file says nothing about peers from other
                // machines: the registry starts asking, and only a person
                // writes the table.
                peers: None,
                // Absent: nobody has chosen a browser yet, and the first run
                // with several installed is what asks.
                browser: None,
                deck: None,
                agent_limits: None,
                // A brand-new file says nothing about the automatic recap: it
                // is off, and it is not written here for anyone to turn on by
                // accident.
                recap: None,
                // Absent, not `desktop = true`: a config written by this
                // version must not pin the switch that a newer one reads.
                notify: None,
                // Absent: a new file must not freeze today's sign-in default
                // into every installation. The resolution reads it when it is
                // there and the credential when it is not.
                chatgpt: None,
                // Absent: the default ear is the local one under
                // `$BLAZER_HOME/dictation/`, and the default key is Ctrl+Space.
                // A new file has nothing to freeze.
                dictation: None,
                // Absent: a person who has not written their instructions gets
                // the prompt every installation had before lote 156.
                person: None,
                // Absent: a brand-new file has granted the jail nothing —
                // every door starts shut (lote 223).
                sandbox: None,
            }
        };
        Ok((path.to_path_buf(), config))
    }

    /// The `[connection]` this process should start with — read once, at
    /// `App::default()`. Falls back to the same defaults
    /// `load_client_toml_at` writes for a first-time user when the file has
    /// none, so a fresh App and a fresh on-disk config agree.
    pub(super) fn connection_snapshot_at(path: &std::path::Path) -> BlazerClientTomlConnection {
        load_dotenv_for_path(path.parent());
        Self::load_client_toml_at(path)
            .ok()
            .and_then(|(_, config)| config.connection)
            .unwrap_or_default()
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
        let path = Self::client_config_path_for_write()?;
        self.update_client_connection_at(&path, mutator)
    }

    /// `update_client_connection`, against a path handed in directly instead
    /// of the real `find_client_config_path` lookup — the seam the
    /// omen-alpha tests use to point two `App`s at the same temp
    /// `blazer-client.toml` without touching the real cwd or `~/.blazer`.
    ///
    /// Every picker/command that changes mode, provider or model goes
    /// through `update_client_connection`, which forwards here — so this is
    /// the ONE place that both writes the file and refreshes
    /// `self.connection_snapshot`. That refresh is why a change made through
    /// THIS process's own UI is visible on its very next send even though
    /// sends stopped re-reading the file (see `connection_snapshot`'s doc on
    /// `App`).
    pub(super) fn update_client_connection_at<F>(
        &mut self,
        path: &std::path::Path,
        mutator: F,
    ) -> std::result::Result<String, String>
    where
        F: FnOnce(&mut BlazerClientTomlConnection),
    {
        let (_, mut config) = Self::load_client_toml_at(path)?;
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
        self.connection_snapshot = connection.clone();
        // The service token in the config may have just changed (or gone).
        Self::configure_access_from(connection);
        Self::save_client_toml(path, &config)?;
        Ok(path.display().to_string())
    }

    pub(super) fn add_welcome_message(&mut self) {
        // Snapshot-backed: this greets the user with THIS process's own
        // connection, not whatever a sibling TUI last wrote to the file.
        //
        // The badge names the pair the turn will be sent with, from
        // `active_turn_model_pair` — the same answer the header and `/status`
        // give. It used to take the DIRECT branch's `llm_from_env_snapshot`
        // whenever the local `[connection]` still sat on direct, which printed
        // the old provider's model and endpoint in a TUI already pointed at the
        // server (30-11: "[deepseek-v4.1-flash https://opencode.ai/...]" above
        // "Conectado a http://server:8181 · Modelo: inkling-2-mini").
        let connection_mode = self.resolved_connection_mode_snapshot();
        let (llm_info, status) = match connection_mode.as_str() {
            "server" => {
                let server_url = self.resolved_server_url_snapshot();
                // Kicks the background read; the message does not wait for it
                // and never clears a cache it already had.
                let refresh_error = self.refresh_server_backend_state().err();
                match self.active_turn_model_pair().0 {
                    Some(model) => (
                        format!("[server  {}  {}]", server_url, model),
                        AppStatus::Ready,
                    ),
                    None => {
                        let error = refresh_error.unwrap_or_else(|| "—".into());
                        (
                            format!(
                                "[server  {}  {}]",
                                server_url,
                                i18n::t(&self.lang, "client-server-no-backend", &[("error", &error)])
                            ),
                            AppStatus::Error(
                                i18n::t(&self.lang, "server-connect-failed", &[("error", &error)])
                                    .to_string(),
                            ),
                        )
                    }
                }
            }
            "offline" => (
                format!("[{}]", i18n::t_simple(&self.lang, "client-offline-badge")),
                AppStatus::Ready,
            ),
            _ => match self.llm_from_env_snapshot() {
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
        self.note_the_old_providers_name();
    }

    /// The provider catalogue can be pointed by a variable inherited from the
    /// tool this grew out of. It still works, and the Blazer name wins when both
    /// are set, but a person who set the old one is one rename away from a file
    /// nobody else reads: said once, as a card over the chat, not as a system
    /// message — this is news about the process, not part of the conversation.
    fn note_the_old_providers_name(&mut self) {
        if self.providers_alias_said {
            return;
        }
        let Some(name) = blazer_common::llm::old_providers_file_in_use() else {
            return;
        };
        self.providers_alias_said = true;
        let body = i18n::t(&self.lang, "providers-alias-body", &[("name", &name)]).to_string();
        let title = i18n::t_simple(&self.lang, "providers-alias-title").to_string();
        self.toasts
            .push(crate::tui::toast::ToastKind::Warning, title, body);
    }
}

#[cfg(test)]
mod providers_alias_notice_tests {
    use super::*;

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        // The shared lock: the variable this module takes away is the one every
        // catalogue read in this binary honours.
        crate::tui::test_env::providers_file_lock()
    }

    fn with_alias<T>(run: impl FnOnce() -> T) -> T {
        let _lock = lock();
        let previous_blazer = std::env::var_os("BLAZER_PROVIDERS_FILE");
        let previous_codex = std::env::var_os("CODEX_PROVIDERS_FILE");
        std::env::remove_var("BLAZER_PROVIDERS_FILE");
        std::env::set_var("CODEX_PROVIDERS_FILE", "/tmp/desde-otra-herramienta.json");
        let value = run();
        match previous_blazer {
            Some(value) => std::env::set_var("BLAZER_PROVIDERS_FILE", value),
            None => std::env::remove_var("BLAZER_PROVIDERS_FILE"),
        }
        match previous_codex {
            Some(value) => std::env::set_var("CODEX_PROVIDERS_FILE", value),
            None => std::env::remove_var("CODEX_PROVIDERS_FILE"),
        }
        value
    }

    /// The other tool's variable still points the catalogue, so the session
    /// says so — once, in the language on screen, and it names the Blazer one.
    /// The log alone is where a TUI's person never looks (124, point 9).
    #[test]
    fn a_session_says_when_the_catalogue_comes_from_the_old_name() {
        with_alias(|| {
            let mut app = App::default();
            app.lang = crate::tui::i18n::lang_es();
            app.add_welcome_message();
            let said: Vec<String> = app.toasts.iter().map(|t| t.body.clone()).collect();
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(
                said[0].contains("CODEX_PROVIDERS_FILE")
                    && said[0].contains("BLAZER_PROVIDERS_FILE"),
                "{}",
                said[0]
            );
        });
    }

    /// One notice per process: `/new` opens another session and must not say
    /// it again.
    #[test]
    fn the_notice_is_said_once_per_process() {
        with_alias(|| {
            let mut app = App::default();
            app.add_welcome_message();
            let after_first = app.toasts.iter().count();
            app.start_new_session(None);
            assert_eq!(app.toasts.iter().count(), after_first, "said once");
        });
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

/// Lote 260: `[ui] compaction_expanded` — absent means the marker is born
/// folded (lote 257's behavior), true starts it unfolded.
#[cfg(test)]
mod compaction_expanded_tests {
    use super::*;

    fn toml_config(text: &str) -> BlazerClientToml {
        toml::from_str(text).expect("client toml parses")
    }

    #[test]
    fn absent_means_folded() {
        assert!(!App::compaction_expanded_in(&toml_config("")));
        assert!(!App::compaction_expanded_in(&toml_config(
            "[ui]\nlang = \"es\"\n"
        )));
        assert!(!App::compaction_expanded_in(&toml_config(
            "[ui]\ncompaction_expanded = false\n"
        )));
    }

    #[test]
    fn an_explicit_true_starts_the_marker_unfolded() {
        assert!(App::compaction_expanded_in(&toml_config(
            "[ui]\ncompaction_expanded = true\n"
        )));
    }

    #[test]
    fn a_round_trip_keeps_the_key() {
        let mut config = toml_config("[ui]\nlang = \"es\"\n");
        config
            .ui
            .get_or_insert_with(Default::default)
            .compaction_expanded = Some(true);
        let rendered = toml::to_string_pretty(&config).unwrap();
        let reparsed = toml_config(&rendered);
        assert_eq!(
            reparsed
                .ui
                .and_then(|ui| ui.compaction_expanded),
            Some(true),
            "the key survives a save: {rendered}"
        );
    }
}

/// Lote 30: `[agent_limits]` is read by the agent host, not by this process,
/// but the writer re-serialises the whole file. A table this struct does not
/// carry would be dropped the next time somebody changes a setting, and the
/// daemon would start again with no ceilings at all.
#[cfg(test)]
mod agent_limits_tests {
    use super::*;

    #[test]
    fn a_round_trip_keeps_the_agent_limits_table() {
        let config: BlazerClientToml =
            toml::from_str("[agent_limits]\nlocal = 1\nmistral = 2\n").expect("client toml");
        let rendered = toml::to_string_pretty(&config).unwrap();
        assert!(
            rendered.contains("[agent_limits]"),
            "the TUI must not drop the table when it saves: {rendered}"
        );
        let reparsed: BlazerClientToml = toml::from_str(&rendered).unwrap();
        let limits = reparsed.agent_limits.expect("the table survives");
        assert_eq!(limits.get("local"), Some(&1));
        assert_eq!(limits.get("mistral"), Some(&2));
    }
}

#[cfg(test)]
mod sandbox_writable_paths_tests {
    use super::*;

    /// Lote 226 — `[sandbox] writable_paths` is the person's list of places
    /// the `auto` cage may write; the shared lock of `cargo-safe` is the case
    /// it exists for. The rule is one: absolute, never `~` or `/`, never a key.
    #[test]
    fn only_absolute_paths_and_never_a_key_store() {
        let config: BlazerClientToml = toml::from_str(
            r#"
            [sandbox]
            writable_paths = [
              "/home/ana/proyectos/blazer/worktrees/.cargo.lock",
              "/home/ana/proyectos/blazer/worktrees",
              "/home/ana/proyectos/blazer/worktrees",
              "~",
              "~/proyectos",
              "/",
              "relativo/ruta",
              "/home/ana/.ssh",
              "/home/ana/.blazer/auth.json",
              "/home/ana/certs/servidor.pem",
            ]
            "#,
        )
        .expect("a valid client config");

        let paths = App::sandbox_writable_paths_in(&config);
        assert_eq!(
            paths,
            vec![
                std::path::PathBuf::from("/home/ana/proyectos/blazer/worktrees"),
                std::path::PathBuf::from(
                    "/home/ana/proyectos/blazer/worktrees/.cargo.lock"
                ),
            ],
            "the two real places are kept once each, and nothing else: {paths:?}"
        );
    }

    /// A file with no `[sandbox]` table is the config every install had before
    /// this lot: no places opened, and no complaint.
    #[test]
    fn a_config_without_the_table_opens_nothing() {
        let config: BlazerClientToml = toml::from_str("").expect("an empty config");
        assert!(App::sandbox_writable_paths_in(&config).is_empty());
    }
}

/// "Omen alpha": two TUI processes in the same project shared one
/// `blazer-client.toml`. Before `connection_snapshot`, every send re-read the
/// file (`current_client_connection` -> `load_client_toml_for_write`), so
/// process B switching mode/provider silently retargeted process A's NEXT
/// send too. These tests point at a `tempfile::TempDir`, never the real cwd
/// or `~/.blazer`: changing the process cwd would race every other test in
/// this binary, which run in parallel.
#[cfg(test)]
mod omen_alpha_tests {
    use super::*;
    fn write_connection_toml(path: &std::path::Path, body: &str) {
        std::fs::write(path, format!("[connection]\n{body}")).expect("write temp client.toml");
    }

    /// `update_client_connection_at` sets `CODEX_LLM_*` as PROCESS env vars
    /// (`apply_connection_runtime_overrides`) — harmless between two real TUI
    /// processes, each with its own environment, but every test below runs
    /// in the SAME process, and `cargo test` runs tests in parallel threads
    /// by default. Without serializing the tests that call
    /// `update_client_connection_at`, one test's env-var write can land
    /// mid-assertion in another, unrelated to anything the omen-alpha fix
    /// itself gets wrong. Each such test holds this for its full body.
    ///
    /// The lock is `tui::test_env`'s because the cancellation tests resolve a
    /// direct connection through the same variables, and two locks would not
    /// mutual-exclude.
    fn env_llm_test_lock() -> std::sync::MutexGuard<'static, ()> {
        crate::tui::test_env::env_llm_lock()
    }

    /// Two `App`s that both started on the same file, one in server mode on
    /// a local model, the other about to switch to direct/OpenAI — exactly
    /// the omen-alpha scenario. B's switch must not reach A.
    #[test]
    fn a_sibling_processs_mode_switch_does_not_reach_this_processs_next_send() {
        let _guard = env_llm_test_lock();
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-client.toml");
        write_connection_toml(
            &path,
            "mode = \"server\"\nserver_url = \"http://localhost:9000\"\nserver_model = \"omen alpha\"\n",
        );

        // Both processes start from the same file, as `App::new()` would.
        let mut app_a = App::default();
        app_a.connection_snapshot = App::connection_snapshot_at(&path);
        let mut app_b = App::default();
        app_b.connection_snapshot = App::connection_snapshot_at(&path);

        assert_eq!(app_a.resolved_connection_mode_snapshot(), "server");
        assert_eq!(app_b.resolved_connection_mode_snapshot(), "server");

        // Process B switches to direct/OpenAI and writes the shared file —
        // the same code path `update_client_connection` (and so every
        // mode/provider/model picker) uses.
        app_b
            .update_client_connection_at(&path, |connection| {
                connection.mode = Some("direct".into());
                connection.provider = Some("openai".into());
                connection.base_url = Some("https://api.openai.com/v1".into());
                connection.model = Some("gpt-5".into());
            })
            .expect("B writes its own mode switch");

        // The file now says direct/OpenAI...
        let (_, on_disk) = App::load_client_toml_at(&path).unwrap();
        assert_eq!(
            on_disk.connection.as_ref().and_then(|c| c.mode.clone()),
            Some("direct".into())
        );

        // ...but A's next send must still resolve against A's OWN snapshot:
        // still server mode, still its own server_model, unaware of B.
        assert_eq!(app_a.resolved_connection_mode_snapshot(), "server");
        assert_eq!(
            app_a.connection_snapshot.server_model.as_deref(),
            Some("omen alpha")
        );
        assert_ne!(
            app_a.connection_snapshot.provider.as_deref(),
            Some("openai")
        );
    }

    /// A change made IN A, through the same picker code path, must be
    /// visible on A's own very next send (not just eventually, after a
    /// restart) — and still land on disk for a TUI opened later.
    #[test]
    fn a_change_made_in_this_process_is_immediate_and_still_persists() {
        let _guard = env_llm_test_lock();
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-client.toml");
        write_connection_toml(&path, "mode = \"server\"\n");

        let mut app_a = App::default();
        app_a.connection_snapshot = App::connection_snapshot_at(&path);
        assert_eq!(app_a.resolved_connection_mode_snapshot(), "server");

        app_a
            .update_client_connection_at(&path, |connection| {
                connection.mode = Some("direct".into());
                connection.provider = Some("custom".into());
                connection.base_url = Some("http://localhost:11434/v1".into());
                connection.model = Some("llama3".into());
            })
            .expect("A writes its own mode switch");

        // Immediate, in-process — no re-read of the file needed.
        assert_eq!(app_a.resolved_connection_mode_snapshot(), "direct");

        // And durable — a TUI opened later in this project sees it too.
        let (_, on_disk) = App::load_client_toml_at(&path).unwrap();
        assert_eq!(
            on_disk.connection.as_ref().and_then(|c| c.mode.clone()),
            Some("direct".into())
        );
    }

    /// A freshly created instance's starting point is whatever the file
    /// says — the snapshot is a cache of the file at startup, not a
    /// hardcoded default.
    #[test]
    fn a_fresh_instance_starts_from_whatever_the_file_says() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-client.toml");
        write_connection_toml(
            &path,
            "mode = \"server\"\nserver_url = \"http://server:8181\"\nserver_model = \"mimo-v2.5\"\n",
        );

        let snapshot = App::connection_snapshot_at(&path);
        assert_eq!(snapshot.mode.as_deref(), Some("server"));
        assert_eq!(
            snapshot.server_url.as_deref(),
            Some("http://server:8181")
        );
        assert_eq!(snapshot.server_model.as_deref(), Some("mimo-v2.5"));
    }

    /// No file at all (first run in a fresh project): the snapshot still
    /// resolves to a sane default ("direct"), matching what
    /// `load_client_toml_at` would write for a first-time user.
    #[test]
    fn a_fresh_instance_with_no_file_yet_defaults_to_direct() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-client.toml");
        assert!(!path.exists());

        let mut app = App::default();
        app.connection_snapshot = App::connection_snapshot_at(&path);
        assert_eq!(app.resolved_connection_mode_snapshot(), "direct");
    }

    /// The display half of the omen-alpha fix: `active_model_provider_label`
    /// is exactly what `header_context_text` (the status bar / header) shows.
    /// If it read the file live, A's header would say "gpt-5" the instant B
    /// switched providers even though A still sends to its own llama3 — the
    /// UI would lie about where messages actually go. It must keep showing
    /// A's own model after B's write, same as the routing itself already did.
    /// `update_client_connection_at` also calls `apply_connection_runtime_overrides`,
    /// which sets `CODEX_LLM_ENDPOINT`/`_MODEL`/`_API_KEY` as PROCESS env vars —
    /// step 1 of `llm_from_env`'s priority ladder, ahead of the file/snapshot.
    /// Between two real TUI processes that is harmless (each OS process has
    /// its own environment); inside this one test BINARY, where "process A"
    /// and "process B" are two `App`s sharing the same env, "B"'s write would
    /// otherwise leak into "A"'s env-var read. Clearing them isolates the
    /// scenario this test is actually about — file/snapshot resolution — the
    /// same way the real omen-alpha bug never involved shared env vars.
    fn clear_env_llm_overrides() {
        std::env::remove_var("CODEX_LLM_ENDPOINT");
        std::env::remove_var("CODEX_LLM_MODEL");
        std::env::remove_var("CODEX_LLM_API_KEY");
    }

    #[test]
    fn the_status_bars_displayed_model_is_this_processs_own_after_a_sibling_rewrites_the_file() {
        let _guard = env_llm_test_lock();
        clear_env_llm_overrides();
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("blazer-client.toml");
        write_connection_toml(
            &path,
            "mode = \"direct\"\nprovider = \"custom\"\nbase_url = \"http://localhost:11434/v1\"\nmodel = \"llama3\"\n",
        );

        let mut app_a = App::default();
        app_a.connection_snapshot = App::connection_snapshot_at(&path);
        assert_eq!(app_a.active_model_provider_label(), "llama3");

        // Sibling process B opens on the same file, then switches to a
        // different direct provider/model — through the same code path the
        // provider/model pickers use.
        let mut app_b = App::default();
        app_b.connection_snapshot = App::connection_snapshot_at(&path);
        app_b
            .update_client_connection_at(&path, |connection| {
                connection.provider = Some("openai".into());
                connection.base_url = Some("https://api.openai.com/v1".into());
                connection.model = Some("gpt-5".into());
            })
            .expect("B writes its own provider switch");
        // See `clear_env_llm_overrides` doc: undo the env-var side effect of
        // B's write, which real separate OS processes would never share.
        clear_env_llm_overrides();

        // A's header must still say llama3 — its own model, not B's.
        assert_eq!(app_a.active_model_provider_label(), "llama3");
    }
}

#[cfg(test)]
mod prompt_profile_tests {
    use super::*;

    /// Lote 156: `[person]` of the file in force is the block the next turn
    /// carries, read through the same function the turn calls, and a file
    /// without it is the prompt this lote found.
    #[test]
    fn the_person_in_the_file_is_the_block_the_turn_carries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[ui]\ntheme = \"default\"\n").unwrap();
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());

        assert!(
            App::personalization().is_none(),
            "a file with no [person] is nothing written"
        );
        let plain = blazer_common::build_system_prompt_with_workspace(
            &App::current_prompt_profile(),
            None,
        );
        assert!(!plain.contains("The person's instructions"), "{plain}");

        std::fs::write(
            &path,
            "[person]\ninstructions = \"Always answer in Spanish.\"\nnickname = \"Alex\"\n",
        )
        .unwrap();
        let profile = App::current_prompt_profile();
        assert!(profile.personalization.is_some(), "the file was not read");
        let prompt = blazer_common::build_system_prompt_with_workspace(&profile, None);
        assert!(
            prompt.contains("Always answer in Spanish."),
            "the person's words never reached the turn:\n{prompt}"
        );
        assert!(prompt.contains("- They go by Alex"), "{prompt}");

        // An empty table is the same as no table at all.
        std::fs::write(&path, "[person]\ninstructions = \"  \"\n").unwrap();
        assert!(App::personalization().is_none());
    }

    /// Server mode only relays the LLM call; every tool still runs in the TUI,
    /// so the prompt must be the same one as in direct mode. It used to grow a
    /// paragraph about the relay on every turn, and the model read it as part
    /// of its identity.
    #[test]
    fn the_prompt_carries_no_relay_paragraph() {
        let prompt =
            blazer_common::build_system_prompt_with_workspace(&App::current_prompt_profile(), None);
        assert!(
            !prompt.contains("LLM relay"),
            "the model must not be told about the relay:\n{prompt}"
        );
        assert!(
            !prompt.contains("Additional host instructions"),
            "the TUI's base prompt has no host extras:\n{prompt}"
        );
    }
}

/// Lote 116: how the person's model counts tokens, when the provider will not
/// say. One path per model, `tokenizer.json` as Hugging Face writes it; absent
/// means the estimate, exactly as before this key existed.
#[cfg(test)]
mod model_tokenizer_config_tests {
    use super::*;

    #[test]
    fn a_tokenizer_belongs_to_the_model_it_is_written_under() {
        let config: BlazerClientToml = toml::from_str(
            "[connection]\nmode = \"direct\"\nmodel = \"qwen4-35b\"\n\
             [connection.model_tokenizers]\n\
             \"qwen4-35b\" = \"/models/qwen4/tokenizer.json\"\n",
        )
        .expect("client toml parses");
        let connection = config.connection.expect("a connection");

        assert_eq!(
            connection.tokenizer_path("qwen4-35b").as_deref(),
            Some(std::path::Path::new("/models/qwen4/tokenizer.json"))
        );
        assert_eq!(
            connection.tokenizer_path("another-model"),
            None,
            "a tokenizer is for the model it was written for, never for every model"
        );
    }

    #[test]
    fn no_tokenizers_at_all_is_not_an_error() {
        let config: BlazerClientToml =
            toml::from_str("[connection]\nmode = \"direct\"\n").expect("client toml parses");
        let connection = config.connection.expect("a connection");
        assert!(connection.model_tokenizers.is_empty());
        assert_eq!(connection.tokenizer_path("qwen4-35b"), None);
    }

    #[test]
    fn an_empty_path_is_the_same_as_no_path() {
        let config: BlazerClientToml = toml::from_str(
            "[connection]\nmodel = \"qwen4-35b\"\n\
             [connection.model_tokenizers]\n\"qwen4-35b\" = \"   \"\n",
        )
        .expect("client toml parses");
        assert_eq!(
            config.connection.expect("a connection").tokenizer_path("qwen4-35b"),
            None
        );
    }
}
