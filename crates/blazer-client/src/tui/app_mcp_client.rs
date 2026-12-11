use super::*;

impl App {
    pub(super) async fn fetch_server_mcp_overview(
        server_url: &str,
    ) -> std::result::Result<ServerMcpOverviewView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = Self::server_http_client()
            .get(format!("{}/api/mcp", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("HTTP {}", res.status()));
        }
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        serde_json::from_value::<ServerMcpOverviewView>(value).map_err(|e| e.to_string())
    }

    pub(super) async fn post_server_mcp_action(
        server_url: &str,
        action: &str,
        server_name: &str,
    ) -> std::result::Result<ServerMcpActionView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = Self::server_http_client()
            .post(format!(
                "{}/api/mcp/{}/{}",
                base,
                action,
                server_name.trim()
            ))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpActionView>(value).map_err(|e| e.to_string())
    }

    pub(super) async fn reload_server_mcp_overview(
        server_url: &str,
    ) -> std::result::Result<ServerMcpOverviewView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = Self::server_http_client()
            .post(format!("{}/api/mcp/reload", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpOverviewView>(value).map_err(|e| e.to_string())
    }

    pub(super) async fn fetch_server_mcp_resources(
        server_url: &str,
        server_name: Option<&str>,
    ) -> std::result::Result<ServerMcpResourcesView, String> {
        let base = Self::server_http_base_url(server_url);
        let url = match server_name.map(str::trim).filter(|value| !value.is_empty()) {
            Some(server_name) => format!("{}/api/mcp/resources?server={}", base, server_name),
            None => format!("{}/api/mcp/resources", base),
        };
        let res = Self::server_http_client()
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpResourcesView>(value).map_err(|e| e.to_string())
    }

    pub(super) async fn fetch_server_mcp_prompts(
        server_url: &str,
        server_name: Option<&str>,
    ) -> std::result::Result<ServerMcpPromptsView, String> {
        let base = Self::server_http_base_url(server_url);
        let url = match server_name.map(str::trim).filter(|value| !value.is_empty()) {
            Some(server_name) => format!("{}/api/mcp/prompts?server={}", base, server_name),
            None => format!("{}/api/mcp/prompts", base),
        };
        let res = Self::server_http_client()
            .get(url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpPromptsView>(value).map_err(|e| e.to_string())
    }

    pub(super) async fn fetch_server_mcp_config_path(
        server_url: &str,
    ) -> std::result::Result<ServerMcpConfigPathView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = Self::server_http_client()
            .get(format!("{}/api/mcp/config", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpConfigPathView>(value).map_err(|e| e.to_string())
    }

    pub(super) async fn fetch_server_mcp_registry(
        server_url: &str,
    ) -> std::result::Result<ServerMcpRegistryView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = Self::server_http_client()
            .get(format!("{}/api/mcp/registry", base))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpRegistryView>(value).map_err(|e| e.to_string())
    }

    pub(super) async fn upsert_server_mcp_config(
        server_url: &str,
        payload: serde_json::Value,
    ) -> std::result::Result<ServerMcpActionView, String> {
        let base = Self::server_http_base_url(server_url);
        let res = Self::server_http_client()
            .post(format!("{}/api/mcp/config/upsert", base))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpActionView>(value).map_err(|e| e.to_string())
    }

    /// Asks the server to start a login for one of its own MCP servers, and
    /// answers with the address the person has to open.
    ///
    /// The server cannot come back to `127.0.0.1`: the browser is on this
    /// person's machine and the callback has to land on the server, so the
    /// route `/api/mcp/oauth/callback` finishes it there.
    pub(super) async fn start_server_mcp_login(
        server_url: &str,
        name: &str,
    ) -> std::result::Result<String, String> {
        let base = Self::server_http_base_url(server_url);
        let res = Self::server_http_client()
            .post(format!(
                "{}/api/mcp/oauth/start/{}",
                base,
                urlencoding::encode(name.trim())
            ))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        value
            .get("authorizeUrl")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| "the server answered without an address to open".to_string())
    }

    pub(super) async fn remove_server_mcp_config(        server_url: &str,
        name: &str,
    ) -> std::result::Result<ServerMcpRemoveView, String> {
        let base = Self::server_http_base_url(server_url);
        let payload = serde_json::json!({ "name": name.trim() });
        let res = Self::server_http_client()
            .post(format!("{}/api/mcp/config/remove", base))
            .json(&payload)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = res.status();
        let value = res
            .json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
            return Err(error.to_string());
        }
        if !status.is_success() {
            return Err(format!("HTTP {}", status));
        }
        serde_json::from_value::<ServerMcpRemoveView>(value).map_err(|e| e.to_string())
    }

    pub(super) fn parse_mcp_stdio_args(
        lang: &LanguageIdentifier,
        parts: &[&str],
    ) -> std::result::Result<(Vec<String>, BTreeMap<String, String>), String> {
        let mut args = Vec::new();
        let mut env = BTreeMap::new();
        let mut idx = 0usize;
        while idx < parts.len() {
            let current = parts[idx];
            if current == "--env" {
                let Some(next) = parts.get(idx + 1) else {
                    return Err(
                        crate::tui::i18n::t_simple(lang, "mcp-env-missing-value").into_owned()
                    );
                };
                let (key, value) = next.split_once('=').ok_or_else(|| {
                    crate::tui::i18n::t_simple(lang, "mcp-env-invalid-format").into_owned()
                })?;
                if key.trim().is_empty() {
                    return Err(crate::tui::i18n::t_simple(lang, "mcp-env-empty-key").into_owned());
                }
                env.insert(key.trim().to_string(), value.to_string());
                idx += 2;
                continue;
            }
            if let Some(raw) = current.strip_prefix("--env=") {
                let (key, value) = raw.split_once('=').ok_or_else(|| {
                    crate::tui::i18n::t_simple(lang, "mcp-env-invalid-format").into_owned()
                })?;
                if key.trim().is_empty() {
                    return Err(crate::tui::i18n::t_simple(lang, "mcp-env-empty-key").into_owned());
                }
                env.insert(key.trim().to_string(), value.to_string());
                idx += 1;
                continue;
            }

            args.push(current.to_string());
            idx += 1;
        }

        Ok((args, env))
    }

    /// The body `POST /api/mcp/config/upsert` gets for one `/mcp add`. A local
    /// server needs the command that starts it; a remote one is named by the
    /// url it is reached at, and `sse` is the name an older Blazer wrote for
    /// the same transport, so it is stored as it was typed. The error is the
    /// line the person reads, already in their language.
    pub(super) fn mcp_add_payload(
        lang: &LanguageIdentifier,
        parts: &[&str],
    ) -> std::result::Result<serde_json::Value, String> {
        let kind = parts.first().copied().unwrap_or_default();
        let name = parts.get(1).copied().unwrap_or_default().trim();
        let rest = parts.get(2..).unwrap_or_default();
        if name.is_empty() {
            return Err(crate::tui::i18n::t_simple(lang, "mcp-usage-add-generic").into_owned());
        }

        // «Fiarse de su “solo lectura”» is a box in the web's form; on a
        // command line it is a word, and it is off unless the person writes it
        // (decision of 11-12, question 23.4). It is taken out of the rest
        // before anything else is read, so it is never a command's argument.
        let trust = rest.iter().any(|word| *word == "trust-read-only");
        let rest: Vec<&str> = rest
            .iter()
            .copied()
            .filter(|word| *word != "trust-read-only")
            .collect();

        match kind {
            "stdio" => {
                let command = rest.first().copied().unwrap_or_default().trim();
                if command.is_empty() {
                    return Err(
                        crate::tui::i18n::t_simple(lang, "mcp-usage-add-stdio").into_owned()
                    );
                }
                let (args, env) = Self::parse_mcp_stdio_args(lang, &rest[1..])?;
                let mut payload = serde_json::json!({
                    "name": name,
                    "serverType": "stdio",
                    "command": command,
                    "args": args,
                    "env": env,
                    "url": serde_json::Value::Null,
                });
                if trust {
                    payload["trustReadOnlyHints"] = serde_json::Value::Bool(true);
                }
                Ok(payload)
            }
            transport @ ("http" | "sse") => {
                let url = rest.first().copied().unwrap_or_default().trim();
                if url.is_empty() {
                    return Err(crate::tui::i18n::t(
                        lang,
                        "mcp-usage-add-remote",
                        &[("transport", &transport)],
                    )
                    .into_owned());
                }
                // Only http(s) can be reached, and an entry that cannot would
                // be saved and then reported as down for ever. The url is not
                // repeated in the message: it may carry a key in its query.
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err(
                        crate::tui::i18n::t_simple(lang, "mcp-url-not-http").into_owned()
                    );
                }
                let mut payload = serde_json::json!({
                    "name": name,
                    "serverType": transport,
                    "url": url,
                });
                if trust {
                    payload["trustReadOnlyHints"] = serde_json::Value::Bool(true);
                }
                Ok(payload)
            }
            _ => Err(crate::tui::i18n::t_simple(lang, "mcp-usage-add-generic").into_owned()),
        }
    }

    pub(super) fn summarize_name_list(lang: &LanguageIdentifier, names: &[String]) -> String {
        if names.is_empty() {
            return "—".to_string();
        }
        let preview = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        if names.len() > 4 {
            let count = names.len() - 4;
            crate::tui::i18n::t(
                lang,
                "mcp-name-list-more",
                &[("preview", &preview), ("count", &count)],
            )
            .into_owned()
        } else {
            preview
        }
    }

    pub(super) fn format_mcp_overview(
        lang: &LanguageIdentifier,
        overview: ServerMcpOverviewView,
    ) -> String {
        if !overview.enabled {
            return match overview.config_path {
                Some(path) => {
                    crate::tui::i18n::t(lang, "mcp-not-configured-with-path", &[("path", &path)])
                        .into_owned()
                }
                None => crate::tui::i18n::t_simple(lang, "mcp-not-configured").into_owned(),
            };
        }
        if overview.servers.is_empty() {
            return crate::tui::i18n::t_simple(lang, "mcp-active-no-servers").into_owned();
        }

        let mut lines = vec![crate::tui::i18n::t_simple(lang, "mcp-overview-header").into_owned()];
        if let Some(path) = overview.config_path {
            lines.push(format!("config: {}", path));
        }
        for server in overview.servers {
            lines.push(format!("• {} — {}", server.name, server.display));
            lines.push(format!(
                "  tools: {} · resources: {} · prompts: {}",
                server.tool_count, server.resource_count, server.prompt_count
            ));
            if server.connected {
                if !server.resources.is_empty() {
                    lines.push(format!(
                        "  resources: {}",
                        Self::summarize_name_list(lang, &server.resources)
                    ));
                }
                if !server.prompts.is_empty() {
                    lines.push(format!(
                        "  prompts: {}",
                        Self::summarize_name_list(lang, &server.prompts)
                    ));
                }
            } else if let Some(error) = server.last_error {
                lines.push(format!("  error: {}", truncate_inline(&error, 120)));
            } else if let Some(retry_in_secs) = server.retry_in_secs {
                lines.push(format!("  retry: {}s", retry_in_secs));
            } else {
                lines.push(format!("  state: {}", server.status));
            }
        }
        lines.push(crate::tui::i18n::t_simple(lang, "mcp-overview-footer").into_owned());
        lines.join("\n")
    }

    pub(super) fn format_mcp_action(
        lang: &LanguageIdentifier,
        action: &str,
        response: ServerMcpActionView,
    ) -> String {
        if !response.enabled && response.message.is_none() {
            return crate::tui::i18n::t_simple(lang, "mcp-not-configured").into_owned();
        }
        let server = response.server;
        let mut lines = vec![crate::tui::i18n::t(
            lang,
            "mcp-action-summary",
            &[
                ("action", &action),
                ("name", &server.name),
                ("display", &server.display),
                ("tools", &server.tool_count),
                ("resources", &server.resource_count),
                ("prompts", &server.prompt_count),
            ],
        )
        .into_owned()];
        if let Some(path) = response.config_path {
            lines.push(format!("config: {}", path));
        }
        if let Some(message) = response.message {
            lines.push(message);
        }
        lines.join("\n")
    }

    pub(super) fn format_mcp_remove(
        lang: &LanguageIdentifier,
        response: ServerMcpRemoveView,
    ) -> String {
        let state = if response.enabled {
            crate::tui::i18n::t_simple(lang, "mcp-remove-state-active").into_owned()
        } else {
            crate::tui::i18n::t_simple(lang, "mcp-remove-state-inactive").into_owned()
        };
        if response.ok {
            crate::tui::i18n::t(
                lang,
                "mcp-remove-success",
                &[
                    ("removed", &response.removed),
                    ("config_path", &response.config_path),
                    ("state", &state),
                ],
            )
            .into_owned()
        } else {
            crate::tui::i18n::t(
                lang,
                "mcp-remove-response-failure",
                &[
                    ("removed", &response.removed),
                    ("config_path", &response.config_path),
                ],
            )
            .into_owned()
        }
    }

    pub(super) fn format_mcp_resources(
        lang: &LanguageIdentifier,
        response: ServerMcpResourcesView,
    ) -> String {
        if !response.enabled {
            return crate::tui::i18n::t_simple(lang, "mcp-not-configured").into_owned();
        }
        if response.resources.is_empty() {
            return crate::tui::i18n::t_simple(lang, "mcp-resources-empty").into_owned();
        }

        let mut lines = vec![crate::tui::i18n::t(
            lang,
            "mcp-resources-available",
            &[("count", &response.resources.len())],
        )
        .into_owned()];
        for resource in response.resources {
            let meta = match resource.mime_type.as_deref() {
                Some(mime) => format!("{} · {}", resource.uri, mime),
                None => resource.uri.clone(),
            };
            lines.push(format!("• [{}] {}", resource.server, resource.name));
            lines.push(format!("  {}", truncate_inline(&meta, 140)));
            if let Some(description) = resource.description {
                let description = description.trim();
                if !description.is_empty() {
                    lines.push(format!("  {}", truncate_inline(description, 140)));
                }
            }
        }
        lines.join("\n")
    }

    pub(super) fn format_mcp_prompts(
        lang: &LanguageIdentifier,
        response: ServerMcpPromptsView,
    ) -> String {
        if !response.enabled {
            return crate::tui::i18n::t_simple(lang, "mcp-not-configured").into_owned();
        }
        if response.prompts.is_empty() {
            return crate::tui::i18n::t_simple(lang, "mcp-prompts-empty").into_owned();
        }

        let mut lines = vec![crate::tui::i18n::t(
            lang,
            "mcp-prompts-available",
            &[("count", &response.prompts.len())],
        )
        .into_owned()];
        for prompt in response.prompts {
            let args = if prompt.arguments.is_empty() {
                crate::tui::i18n::t_simple(lang, "mcp-prompt-no-arguments").into_owned()
            } else {
                prompt
                    .arguments
                    .iter()
                    .map(|argument| {
                        if argument.required {
                            argument.name.clone()
                        } else {
                            format!("{}?", argument.name)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            lines.push(format!("• [{}] {}({})", prompt.server, prompt.name, args));
            if let Some(description) = prompt.description {
                let description = description.trim();
                if !description.is_empty() {
                    lines.push(format!("  {}", truncate_inline(description, 140)));
                }
            }
        }
        lines.join("\n")
    }

    pub(super) async fn handle_mcp_command_async(&mut self, cmd: &str) -> String {
        let lang = self.lang.clone();
        let parts: Vec<&str> = cmd.split_whitespace().collect();
        if Self::resolved_connection_mode() != "server" {
            return self.handle_local_mcp_command(&parts).await;
        }
        // The agent's own servers run here even in server mode; their names
        // take the action, and anything else goes to the server.
        if let (
            Some(action @ ("connect" | "disconnect" | "restart" | "login")),
            Some(name),
        ) = (parts.get(1).copied(), parts.get(2).copied())
        {
            if self.is_local_mcp(name) {
                if action == "login" {
                    return self.local_mcp_login(name).await;
                }
                return self.local_mcp_action(action, name).await;
            }
        }

        let server_url = Self::resolved_server_url();

        match parts.get(1).copied() {
            None => self.open_mcp_action_picker(false),
            Some("status") => {
                let server = match Self::fetch_server_mcp_overview(&server_url).await {
                    Ok(overview) => Self::format_mcp_overview(&lang, overview),
                    Err(error) => {
                        crate::tui::i18n::t(&lang, "mcp-overview-fetch-error", &[("error", &error)])
                            .into_owned()
                    }
                };
                format!("{server}\n\n{}", self.format_local_mcp_status())
            }
            Some("help") => crate::tui::i18n::t_simple(&lang, "mcp-help-text").into_owned(),
            Some("file") | Some("config") => {
                match Self::fetch_server_mcp_config_path(&server_url).await {
                    Ok(view) => crate::tui::i18n::t(
                        &lang,
                        "mcp-config-path-info",
                        &[("path", &view.config_path)],
                    )
                    .into_owned(),
                    Err(error) => {
                        crate::tui::i18n::t(&lang, "mcp-config-path-error", &[("error", &error)])
                            .into_owned()
                    }
                }
            }
            Some("registry") => self.open_mcp_registry_picker().await,
            Some("reload") => {
                let server = match Self::reload_server_mcp_overview(&server_url).await {
                    Ok(overview) => Self::format_mcp_overview(&lang, overview),
                    Err(error) => {
                        crate::tui::i18n::t(&lang, "mcp-reload-error", &[("error", &error)])
                            .into_owned()
                    }
                };
                format!("{server}\n\n{}", self.reload_local_mcp().await)
            }
            Some("add") if parts.get(2).is_none() => self.open_mcp_action_picker(true),
            Some("add") => match Self::mcp_add_payload(&lang, &parts[2..]) {
                Ok(payload) => {
                    let name = parts.get(3).copied().unwrap_or_default();
                    match Self::upsert_server_mcp_config(&server_url, payload).await {
                        Ok(response) => {
                            let saved = crate::tui::i18n::t_simple(&lang, "mcp-action-saved")
                                .into_owned();
                            Self::format_mcp_action(&lang, &saved, response)
                        }
                        Err(error) => crate::tui::i18n::t(
                            &lang,
                            "mcp-save-error",
                            &[("name", &name), ("error", &error)],
                        )
                        .into_owned(),
                    }
                }
                Err(message) => message,
            },
            Some("remove") => match parts.get(2).copied() {
                Some(name) if !name.trim().is_empty() => {
                    match Self::remove_server_mcp_config(&server_url, name).await {
                        Ok(response) => Self::format_mcp_remove(&lang, response),
                        Err(error) => crate::tui::i18n::t(
                            &lang,
                            "mcp-remove-request-error",
                            &[("name", &name), ("error", &error)],
                        )
                        .into_owned(),
                    }
                }
                _ => crate::tui::i18n::t_simple(&lang, "mcp-usage-remove").into_owned(),
            },
            Some("connect") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::post_server_mcp_action(&server_url, "connect", server_name).await {
                        Ok(response) => Self::format_mcp_action(&lang, "connect", response),
                        Err(error) => crate::tui::i18n::t(
                            &lang,
                            "mcp-connect-error",
                            &[("name", &server_name), ("error", &error)],
                        )
                        .into_owned(),
                    }
                }
                _ => crate::tui::i18n::t_simple(&lang, "mcp-usage-connect").into_owned(),
            },
            Some("disconnect") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::post_server_mcp_action(&server_url, "disconnect", server_name).await
                    {
                        Ok(response) => Self::format_mcp_action(&lang, "disconnect", response),
                        Err(error) => crate::tui::i18n::t(
                            &lang,
                            "mcp-disconnect-error",
                            &[("name", &server_name), ("error", &error)],
                        )
                        .into_owned(),
                    }
                }
                _ => crate::tui::i18n::t_simple(&lang, "mcp-usage-disconnect").into_owned(),
            },
            Some("restart") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::post_server_mcp_action(&server_url, "restart", server_name).await {
                        Ok(response) => Self::format_mcp_action(&lang, "restart", response),
                        Err(error) => crate::tui::i18n::t(
                            &lang,
                            "mcp-restart-error",
                            &[("name", &server_name), ("error", &error)],
                        )
                        .into_owned(),
                    }
                }
                _ => crate::tui::i18n::t_simple(&lang, "mcp-usage-restart").into_owned(),
            },
            Some("login") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::start_server_mcp_login(&server_url, server_name).await {
                        Ok(url) => {
                            // The login finishes on the server, at the route its
                            // browser callback lands on; this side only opens
                            // the page.
                            let _ = super::platform::open_external(&url);
                            crate::tui::i18n::t(
                                &lang,
                                "mcp-login-server-started",
                                &[("name", &server_name), ("url", &url)],
                            )
                            .into_owned()
                        }
                        Err(error) => crate::tui::i18n::t(
                            &lang,
                            "mcp-login-error",
                            &[("name", &server_name), ("error", &error)],
                        )
                        .into_owned(),
                    }
                }
                _ => crate::tui::i18n::t_simple(&lang, "mcp-usage-login").into_owned(),
            },
            Some("resources") => {
                match Self::fetch_server_mcp_resources(&server_url, parts.get(2).copied()).await {
                    Ok(resources) => Self::format_mcp_resources(&lang, resources),
                    Err(error) => crate::tui::i18n::t(
                        &lang,
                        "mcp-resources-fetch-error",
                        &[("error", &error)],
                    )
                    .into_owned(),
                }
            }
            Some("prompts") => {
                match Self::fetch_server_mcp_prompts(&server_url, parts.get(2).copied()).await {
                    Ok(prompts) => Self::format_mcp_prompts(&lang, prompts),
                    Err(error) => {
                        crate::tui::i18n::t(&lang, "mcp-prompts-fetch-error", &[("error", &error)])
                            .into_owned()
                    }
                }
            }
            Some(other) => crate::tui::i18n::t(&lang, "mcp-subcommand-invalid", &[("sub", &other)])
                .into_owned(),
        }
    }
}

#[cfg(test)]
mod add_tests {
    use super::*;

    fn lang() -> LanguageIdentifier {
        crate::tui::i18n::lang_en()
    }

    /// The lot that taught the client to reach a remote server left this
    /// command behind: it only knew how to write a `stdio` entry, so
    /// `/mcp add http` answered with the stdio syntax, and the help text kept
    /// saying that only stdio servers work.
    #[test]
    fn a_remote_server_added_from_the_tui_carries_its_url() {
        let payload = App::mcp_add_payload(&lang(), &["http", "mail", "http://127.0.0.1:8081/mcp"])
            .expect("a remote server with its url");

        assert_eq!(payload["name"], "mail");
        assert_eq!(payload["serverType"], "http");
        assert_eq!(payload["url"], "http://127.0.0.1:8081/mcp");
        assert!(payload.get("command").is_none(), "{payload}");
    }

    /// `sse` is the name an older Blazer wrote for the same remote transport,
    /// so a person typing it gets that name stored, not a refusal.
    #[test]
    fn sse_is_the_same_remote_server_under_its_old_name() {
        let payload = App::mcp_add_payload(&lang(), &["sse", "legacy", "https://mcp.example.com/sse"])
            .expect("a remote server named the old way");

        assert_eq!(payload["serverType"], "sse");
        assert_eq!(payload["url"], "https://mcp.example.com/sse");
    }

    #[test]
    fn a_remote_server_without_a_url_is_refused_and_says_how() {
        let error = App::mcp_add_payload(&lang(), &["http", "mail"]).expect_err("no url");

        assert!(error.contains("/mcp add http"), "{error}");
    }

    /// The server refuses a url it cannot reach anyway; saying it here stops
    /// the entry from being written and then reported as down for ever.
    #[test]
    fn a_url_that_is_not_http_is_refused() {
        let error = App::mcp_add_payload(&lang(), &["http", "mail", "ftp://host/mcp"])
            .expect_err("an unreachable url");

        assert!(error.contains("http"), "{error}");
    }

    /// The local case keeps its shape: the command, its arguments and the
    /// environment the server reads.
    #[test]
    fn a_local_server_still_carries_its_command_arguments_and_environment() {
        let payload = App::mcp_add_payload(
            &lang(),
            &["stdio", "fs", "npx", "server", "/tmp", "--env", "KEY=value"],
        )
        .expect("a local server");

        assert_eq!(payload["serverType"], "stdio");
        assert_eq!(payload["command"], "npx");
        assert_eq!(payload["args"], serde_json::json!(["server", "/tmp"]));
        assert_eq!(payload["env"]["KEY"], "value");
        assert!(payload["url"].is_null(), "{payload}");
    }

    /// Decision of 11-12, question 23.4: the box «trust its read-only» is off
    /// unless the person answers it, and on the command line answering it is
    /// the trailing word. It travels to the form the server reads, and it is
    /// never mistaken for one of the server's own arguments.
    #[test]
    fn trusting_a_read_only_hint_is_a_word_the_person_writes() {
        let plain = App::mcp_add_payload(&lang(), &["http", "mail", "http://127.0.0.1:8081/mcp"])
            .expect("a remote server with its url");
        assert!(
            plain.get("trustReadOnlyHints").is_none(),
            "the box starts off: {plain}"
        );

        let trusted = App::mcp_add_payload(
            &lang(),
            &[
                "http",
                "mail",
                "http://127.0.0.1:8081/mcp",
                "trust-read-only",
            ],
        )
        .expect("a remote server with the box answered");
        assert_eq!(trusted["trustReadOnlyHints"], serde_json::json!(true));
        assert_eq!(trusted["url"], "http://127.0.0.1:8081/mcp");

        let local = App::mcp_add_payload(
            &lang(),
            &["stdio", "fs", "npx", "server", "trust-read-only"],
        )
        .expect("a local server with the box answered");
        assert_eq!(local["trustReadOnlyHints"], serde_json::json!(true));
        assert_eq!(
            local["args"],
            serde_json::json!(["server"]),
            "the word is not an argument of the command: {local}"
        );
    }

    /// The two new lines are shown to a person reading either language; a key
    /// missing from one of the two files reaches them as `{missing: …}`.
    #[test]
    fn the_new_usage_lines_resolve_in_both_languages() {
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            let remote = crate::tui::i18n::t(
                &lang,
                "mcp-usage-add-remote",
                &[("transport", &"http")],
            );
            assert!(!remote.starts_with("{missing"), "{remote}");
            let wrong_url = crate::tui::i18n::t_simple(&lang, "mcp-url-not-http");
            assert!(!wrong_url.starts_with("{missing"), "{wrong_url}");
        }
    }

    /// The login is a command of its own, and every line it prints exists in
    /// both languages: a person reading the TUI is not told about a key.
    #[test]
    fn the_login_lines_resolve_in_both_languages() {
        for lang in [crate::tui::i18n::lang_es(), crate::tui::i18n::lang_en()] {
            let usage = crate::tui::i18n::t_simple(&lang, "mcp-usage-login");
            assert!(usage.contains("/mcp login"), "{usage}");
            let local = crate::tui::i18n::t(
                &lang,
                "mcp-login-local-started",
                &[("name", &"figma"), ("url", &"https://example.test/authorize")],
            );
            assert!(local.contains("figma") && local.contains("https://example.test/authorize"), "{local}");
            assert!(!local.starts_with("{missing"), "{local}");
            let remote = crate::tui::i18n::t(
                &lang,
                "mcp-login-server-started",
                &[("name", &"figma"), ("url", &"https://example.test/authorize")],
            );
            assert!(!remote.starts_with("{missing"), "{remote}");
            let failed = crate::tui::i18n::t(
                &lang,
                "mcp-login-error",
                &[("name", &"figma"), ("error", &"no dynamic registration")],
            );
            assert!(failed.contains("no dynamic registration"), "{failed}");
            // `/mcp help` has to teach the order that now exists.
            let help = crate::tui::i18n::t_simple(&lang, "mcp-help-text");
            assert!(help.contains("/mcp login <server>"), "{help}");
        }
    }
}
