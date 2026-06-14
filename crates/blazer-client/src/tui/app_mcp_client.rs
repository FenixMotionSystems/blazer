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
        parts: &[&str],
    ) -> std::result::Result<(Vec<String>, BTreeMap<String, String>), String> {
        let mut args = Vec::new();
        let mut env = BTreeMap::new();
        let mut idx = 0usize;
        while idx < parts.len() {
            let current = parts[idx];
            if current == "--env" {
                let Some(next) = parts.get(idx + 1) else {
                    return Err("Falta KEY=VALUE después de --env".to_string());
                };
                let (key, value) = next
                    .split_once('=')
                    .ok_or_else(|| "Las variables de entorno deben usar KEY=VALUE".to_string())?;
                if key.trim().is_empty() {
                    return Err("La clave de entorno no puede estar vacía".to_string());
                }
                env.insert(key.trim().to_string(), value.to_string());
                idx += 2;
                continue;
            }
            if let Some(raw) = current.strip_prefix("--env=") {
                let (key, value) = raw
                    .split_once('=')
                    .ok_or_else(|| "Las variables de entorno deben usar KEY=VALUE".to_string())?;
                if key.trim().is_empty() {
                    return Err("La clave de entorno no puede estar vacía".to_string());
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

    pub(super) fn summarize_name_list(names: &[String]) -> String {
        if names.is_empty() {
            return "—".to_string();
        }
        let preview = names.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        if names.len() > 4 {
            format!("{} (+{} más)", preview, names.len() - 4)
        } else {
            preview
        }
    }

    pub(super) fn format_mcp_overview(overview: ServerMcpOverviewView) -> String {
        if !overview.enabled {
            return match overview.config_path {
                Some(path) => format!(
                    "Este server no tiene MCP configurado todavía.\nConfig MCP: {}\n\nAbre /mcp o /mcp add para usar el picker.\nTambién puedes usar /mcp registry, /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> o /mcp add sse <name> <url>.\nDespués puedes aplicar cambios con /mcp reload.",
                    path
                ),
                None => "Este server no tiene MCP configurado.".to_string(),
            };
        }
        if overview.servers.is_empty() {
            return "MCP activo, pero no hay servidores configurados.".to_string();
        }

        let mut lines = vec!["MCP del server:".to_string()];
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
                        Self::summarize_name_list(&server.resources)
                    ));
                }
                if !server.prompts.is_empty() {
                    lines.push(format!(
                        "  prompts: {}",
                        Self::summarize_name_list(&server.prompts)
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
        lines.push(
            "\nUsa /mcp para abrir el hub, /mcp registry para plantillas, /mcp add|remove|reload|file, /mcp connect|disconnect|restart <server>, /mcp resources [server] o /mcp prompts [server]."
                .to_string(),
        );
        lines.join("\n")
    }

    pub(super) fn format_mcp_action(action: &str, response: ServerMcpActionView) -> String {
        if !response.enabled && response.message.is_none() {
            return "Este server no tiene MCP configurado.".to_string();
        }
        let server = response.server;
        let mut lines = vec![format!(
            "MCP {}: {}\nEstado: {}\nTools: {} · Resources: {} · Prompts: {}",
            action,
            server.name,
            server.display,
            server.tool_count,
            server.resource_count,
            server.prompt_count
        )];
        if let Some(path) = response.config_path {
            lines.push(format!("config: {}", path));
        }
        if let Some(message) = response.message {
            lines.push(message);
        }
        lines.join("\n")
    }

    pub(super) fn format_mcp_remove(response: ServerMcpRemoveView) -> String {
        let state = if response.enabled {
            "activo"
        } else {
            "sin manager activo"
        };
        if response.ok {
            format!(
                "MCP eliminado: {}\nconfig: {}\nestado MCP: {}",
                response.removed, response.config_path, state
            )
        } else {
            format!(
                "No se pudo eliminar el MCP '{}'.\nconfig: {}",
                response.removed, response.config_path
            )
        }
    }

    pub(super) fn format_mcp_resources(response: ServerMcpResourcesView) -> String {
        if !response.enabled {
            return "Este server no tiene MCP configurado.".to_string();
        }
        if response.resources.is_empty() {
            return "No hay resources MCP disponibles.".to_string();
        }

        let mut lines = vec![format!(
            "MCP resources disponibles: {}",
            response.resources.len()
        )];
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

    pub(super) fn format_mcp_prompts(response: ServerMcpPromptsView) -> String {
        if !response.enabled {
            return "Este server no tiene MCP configurado.".to_string();
        }
        if response.prompts.is_empty() {
            return "No hay prompts MCP disponibles.".to_string();
        }

        let mut lines = vec![format!(
            "MCP prompts disponibles: {}",
            response.prompts.len()
        )];
        for prompt in response.prompts {
            let args = if prompt.arguments.is_empty() {
                "sin argumentos".to_string()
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
        if Self::resolved_connection_mode() != "server" {
            return "MCP solo está disponible en modo server. Usa /server <url> primero."
                .to_string();
        }

        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let server_url = Self::resolved_server_url();

        match parts.get(1).copied() {
            None => self.open_mcp_action_picker(false),
            Some("status") => match Self::fetch_server_mcp_overview(&server_url).await {
                Ok(overview) => Self::format_mcp_overview(overview),
                Err(error) => format!("No se pudo leer MCP del server: {}", error),
            },
            Some("help") => "Sintaxis MCP:\n\
                /mcp\n\
                /mcp registry\n\
                /mcp file\n\
                /mcp reload\n\
                /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n\
                /mcp add http <name> <url>\n\
                /mcp add sse <name> <url>\n\
                /mcp remove <name>\n\
                /mcp connect <server>\n\
                /mcp disconnect <server>\n\
                /mcp restart <server>\n\
                /mcp resources [server]\n\
                /mcp prompts [server]"
                .to_string(),
            Some("file") | Some("config") => match Self::fetch_server_mcp_config_path(&server_url).await
            {
                Ok(view) => format!(
                    "Config MCP del server: {}\n\nSintaxis rápida:\n/mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]\n/mcp add http <name> <url>\n/mcp add sse <name> <url>\n/mcp remove <name>\n/mcp reload",
                    view.config_path
                ),
                Err(error) => format!("No se pudo resolver la ruta de config MCP: {}", error),
            },
            Some("registry") => self.open_mcp_registry_picker().await,
            Some("reload") => match Self::reload_server_mcp_overview(&server_url).await {
                Ok(overview) => Self::format_mcp_overview(overview),
                Err(error) => format!("No se pudo recargar la config MCP: {}", error),
            },
            Some("add") if parts.get(2).is_none() => self.open_mcp_action_picker(true),
            Some("add") => match parts.get(2).copied() {
                Some("stdio") => match (parts.get(3).copied(), parts.get(4).copied()) {
                    (Some(name), Some(command))
                        if !name.trim().is_empty() && !command.trim().is_empty() =>
                    {
                        match Self::parse_mcp_stdio_args(&parts[5..]) {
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
                                    Ok(response) => Self::format_mcp_action("guardado", response),
                                    Err(error) => {
                                        format!("No se pudo guardar el MCP '{}': {}", name, error)
                                    }
                                }
                            }
                            Err(error) => error,
                        }
                    }
                    _ => "Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...]"
                        .to_string(),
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
                                Ok(response) => Self::format_mcp_action("guardado", response),
                                Err(error) => {
                                    format!("No se pudo guardar el MCP '{}': {}", name, error)
                                }
                            }
                        }
                        _ => format!("Usa /mcp add {} <name> <url>", server_type),
                    }
                }
                _ => "Usa /mcp add stdio <name> <command> [args...] [--env KEY=VALUE ...], /mcp add http <name> <url> o /mcp add sse <name> <url>".to_string(),
            },
            Some("remove") => match parts.get(2).copied() {
                Some(name) if !name.trim().is_empty() => {
                    match Self::remove_server_mcp_config(&server_url, name).await {
                        Ok(response) => Self::format_mcp_remove(response),
                        Err(error) => format!("No se pudo eliminar el MCP '{}': {}", name, error),
                    }
                }
                _ => "Usa /mcp remove <name>".to_string(),
            },
            Some("connect") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::post_server_mcp_action(&server_url, "connect", server_name).await {
                        Ok(response) => Self::format_mcp_action("connect", response),
                        Err(error) => format!("No se pudo conectar el MCP '{}': {}", server_name, error),
                    }
                }
                _ => "Usa /mcp connect <server>".to_string(),
            },
            Some("disconnect") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => match Self::post_server_mcp_action(
                    &server_url,
                    "disconnect",
                    server_name,
                )
                .await
                {
                    Ok(response) => Self::format_mcp_action("disconnect", response),
                    Err(error) => {
                        format!("No se pudo desconectar el MCP '{}': {}", server_name, error)
                    }
                },
                _ => "Usa /mcp disconnect <server>".to_string(),
            },
            Some("restart") => match parts.get(2).copied() {
                Some(server_name) if !server_name.trim().is_empty() => {
                    match Self::post_server_mcp_action(&server_url, "restart", server_name).await {
                        Ok(response) => Self::format_mcp_action("restart", response),
                        Err(error) => format!("No se pudo reiniciar el MCP '{}': {}", server_name, error),
                    }
                }
                _ => "Usa /mcp restart <server>".to_string(),
            },
            Some("resources") => {
                match Self::fetch_server_mcp_resources(&server_url, parts.get(2).copied()).await {
                    Ok(resources) => Self::format_mcp_resources(resources),
                    Err(error) => format!("No se pudieron leer los resources MCP: {}", error),
                }
            }
            Some("prompts") => {
                match Self::fetch_server_mcp_prompts(&server_url, parts.get(2).copied()).await {
                    Ok(prompts) => Self::format_mcp_prompts(prompts),
                    Err(error) => format!("No se pudieron leer los prompts MCP: {}", error),
                }
            }
            Some(other) => format!(
                "Subcomando MCP '{}' inválido. Opciones: /mcp, /mcp registry, /mcp file, /mcp reload, /mcp add ..., /mcp remove <name>, /mcp connect <server>, /mcp disconnect <server>, /mcp restart <server>, /mcp resources [server], /mcp prompts [server]",
                other
            ),
        }
    }
}
