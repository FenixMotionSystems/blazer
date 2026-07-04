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

    pub(super) async fn remove_server_mcp_config(
        server_url: &str,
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
                        crate::tui::i18n::t_simple(lang, "mcp-env-missing-value").into_owned(),
                    );
                };
                let (key, value) = next.split_once('=').ok_or_else(|| {
                    crate::tui::i18n::t_simple(lang, "mcp-env-invalid-format").into_owned()
                })?;
                if key.trim().is_empty() {
                    return Err(
                        crate::tui::i18n::t_simple(lang, "mcp-env-empty-key").into_owned()
                    );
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
                    return Err(
                        crate::tui::i18n::t_simple(lang, "mcp-env-empty-key").into_owned()
                    );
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
        if Self::resolved_connection_mode() != "server" {
            return crate::tui::i18n::t_simple(&lang, "mcp-server-only").into_owned();
        }

        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let server_url = Self::resolved_server_url();

        match parts.get(1).copied() {
            None => self.open_mcp_action_picker(false),
            Some("status") => match Self::fetch_server_mcp_overview(&server_url).await {
                Ok(overview) => Self::format_mcp_overview(&lang, overview),
                Err(error) => {
                    crate::tui::i18n::t(&lang, "mcp-overview-fetch-error", &[("error", &error)])
                        .into_owned()
                }
            },
            Some("help") => crate::tui::i18n::t_simple(&lang, "mcp-help-text").into_owned(),
            Some("file") | Some("config") => match Self::fetch_server_mcp_config_path(&server_url).await
            {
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
            },
            Some("registry") => self.open_mcp_registry_picker().await,
            Some("reload") => match Self::reload_server_mcp_overview(&server_url).await {
                Ok(overview) => Self::format_mcp_overview(&lang, overview),
                Err(error) => {
                    crate::tui::i18n::t(&lang, "mcp-reload-error", &[("error", &error)])
                        .into_owned()
                }
            },
            Some("add") if parts.get(2).is_none() => self.open_mcp_action_picker(true),
            Some("add") => match parts.get(2).copied() {
                Some("stdio") => match (parts.get(3).copied(), parts.get(4).copied()) {
                    (Some(name), Some(command))
                        if !name.trim().is_empty() && !command.trim().is_empty() =>
                    {
                        match Self::parse_mcp_stdio_args(&lang, &parts[5..]) {
                            Ok((args, env)) => {
                                let payload = serde_json::json!({
                                    "name": name.trim(),
                                    "serverType": "stdio",
                                    "command": command.trim(),
                                    "args": args,
                                    "env": env,
                                    "url": serde_json::Value::Null,
                                });
                                match Self::upsert_server_mcp_config(&server_url, payload).await {
                                    Ok(response) => {
                                        let saved = crate::tui::i18n::t_simple(
                                            &lang,
                                            "mcp-action-saved",
                                        )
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
                            Err(error) => error,
                        }
                    }
                    _ => crate::tui::i18n::t_simple(&lang, "mcp-usage-add-stdio").into_owned(),
                },
                Some("http") | Some("sse") => {
                    let server_type = parts.get(2).copied().unwrap_or("http");
                    match (parts.get(3).copied(), parts.get(4).copied()) {
                        (Some(name), Some(url))
                            if !name.trim().is_empty() && !url.trim().is_empty() =>
                        {
                            let payload = serde_json::json!({
                                "name": name.trim(),
                                "serverType": server_type,
                                "command": serde_json::Value::Null,
                                "args": Vec::<String>::new(),
                                "env": BTreeMap::<String, String>::new(),
                                "url": url.trim(),
                            });
                            match Self::upsert_server_mcp_config(&server_url, payload).await {
                                Ok(response) => {
                                    let saved =
                                        crate::tui::i18n::t_simple(&lang, "mcp-action-saved")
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
                        _ => crate::tui::i18n::t(
                            &lang,
                            "mcp-usage-add-typed",
                            &[("server_type", &server_type)],
                        )
                        .into_owned(),
                    }
                }
                _ => crate::tui::i18n::t_simple(&lang, "mcp-usage-add-generic").into_owned(),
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
                Some(server_name) if !server_name.trim().is_empty() => match Self::post_server_mcp_action(
                    &server_url,
                    "disconnect",
                    server_name,
                )
                .await
                {
                    Ok(response) => Self::format_mcp_action(&lang, "disconnect", response),
                    Err(error) => crate::tui::i18n::t(
                        &lang,
                        "mcp-disconnect-error",
                        &[("name", &server_name), ("error", &error)],
                    )
                    .into_owned(),
                },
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
            Some(other) => crate::tui::i18n::t(&lang, "mcp-subcommand-invalid", &[("sub", &other)]).into_owned(),
        }
    }
}
