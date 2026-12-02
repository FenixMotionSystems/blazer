//! The MCP servers this TUI runs itself, from `~/.blazer/mcp.json`. The agent
//! lives in the TUI in both connection modes, so these are its servers in both;
//! `/mcp` in server mode also administers the server's own.

use super::*;
use crate::tui::i18n;
use crate::tui::toast::ToastKind;
use blazer_mcp::{McpConfig, McpConnectionManager, McpEvent, McpServerStatus};

impl App {
    /// The shared manager, started on first use. Connecting happens behind the
    /// scenes: a session never waits for a server, however slow or broken.
    pub(super) fn ensure_local_mcp(&mut self) -> Option<Arc<McpConnectionManager>> {
        if self.local_mcp.is_none() {
            let config = match McpConfig::load_default() {
                Ok(config) => config,
                Err(error) => {
                    tracing::debug!(%error, "no local MCP config");
                    return None;
                }
            };
            if config.mcp_servers.is_empty() {
                return None;
            }
            self.start_local_mcp(config.mcp_servers);
        }
        self.local_mcp.clone()
    }

    fn start_local_mcp(
        &mut self,
        servers: std::collections::HashMap<String, blazer_mcp::McpServerConfig>,
    ) {
        let manager = Arc::new(McpConnectionManager::new(servers));
        // Subscribed before connecting, so a first failure is heard too.
        self.local_mcp_events = Some(manager.subscribe());
        let connecting = manager.clone();
        tokio::spawn(async move {
            let _ = connecting.connect_all().await;
        });
        self.local_mcp = Some(manager);
    }

    /// Turns what happened to the servers into toasts. True if there was any.
    pub(super) fn drain_local_mcp_events(&mut self) -> bool {
        let Some(events) = self.local_mcp_events.as_mut() else {
            return false;
        };
        let mut pending = Vec::new();
        loop {
            match events.try_recv() {
                Ok(event) => pending.push(event),
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            }
        }
        let any = !pending.is_empty();
        for event in pending {
            self.raise_mcp_toast(event);
        }
        any
    }

    fn raise_mcp_toast(&mut self, event: McpEvent) {
        let (kind, server, message) = match event {
            McpEvent::Lost { server, error } => (
                ToastKind::Warning,
                server,
                format!(
                    "{}\n{}",
                    i18n::t_simple(&self.lang, "mcp-toast-lost"),
                    truncate_inline(&error, 120)
                ),
            ),
            McpEvent::Recovered { server, .. } => (
                ToastKind::Success,
                server,
                i18n::t_simple(&self.lang, "mcp-toast-recovered").into_owned(),
            ),
            McpEvent::Dead { server, error } => (
                ToastKind::Error,
                server,
                format!(
                    "{}\n{}",
                    i18n::t_simple(&self.lang, "mcp-toast-dead"),
                    truncate_inline(&error, 120)
                ),
            ),
        };
        self.toasts.push(kind, format!("MCP · {server}"), message);
    }

    pub(super) fn format_local_mcp_status(&self) -> String {
        let lang = &self.lang;
        let Some(manager) = &self.local_mcp else {
            let path = McpConfig::default_path().display().to_string();
            return i18n::t(lang, "mcp-local-none", &[("path", &path)]).into_owned();
        };
        let mut statuses: Vec<(String, McpServerStatus)> =
            manager.all_statuses().into_iter().collect();
        statuses.sort_by(|a, b| a.0.cmp(&b.0));
        let mut lines = vec![i18n::t_simple(lang, "mcp-local-header").into_owned()];
        for (name, status) in statuses {
            lines.push(format!("• {name} — {}", status.display()));
        }
        lines.join("\n")
    }

    /// True when this machine runs a server of that name.
    pub(super) fn is_local_mcp(&self, name: &str) -> bool {
        self.local_mcp
            .as_ref()
            .is_some_and(|manager| manager.server_status(name).is_some())
    }

    /// Runs connect, disconnect or restart on a local server.
    pub(super) async fn local_mcp_action(&mut self, action: &str, name: &str) -> String {
        let lang = self.lang.clone();
        let Some(manager) = self.local_mcp.clone() else {
            return self.format_local_mcp_status();
        };
        let outcome = match action {
            "connect" => manager.connect(name).await,
            "disconnect" => {
                manager.disconnect(name).await;
                Ok(())
            }
            _ => manager.restart(name).await,
        };
        match outcome {
            Ok(()) => {
                let status = manager
                    .server_status(name)
                    .map(|status| status.display())
                    .unwrap_or_default();
                format!("{name} — {status}")
            }
            Err(error) => i18n::t(
                &lang,
                "mcp-local-action-error",
                &[("name", &name), ("error", &error.to_string())],
            )
            .into_owned(),
        }
    }

    /// `/mcp login <name>` for one of this TUI's own servers.
    ///
    /// The browser comes back to a port of this machine, which is the address
    /// only a program running here can offer. Waiting for the person is not
    /// this turn: the listener is left running behind it and the code is
    /// exchanged when it arrives, so a login nobody finishes costs nothing.
    pub(super) async fn local_mcp_login(&mut self, name: &str) -> String {
        let lang = self.lang.clone();
        let Some(manager) = self.local_mcp.clone() else {
            return self.format_local_mcp_status();
        };
        let loopback = match blazer_mcp::oauth::loopback().await {
            Ok(loopback) => loopback,
            Err(error) => {
                return i18n::t(
                    &lang,
                    "mcp-login-error",
                    &[("name", &name), ("error", &error.to_string())],
                )
                .into_owned()
            }
        };
        let start = match manager.start_login(name, &loopback.redirect_uri).await {
            Ok(start) => start,
            Err(error) => {
                return i18n::t(
                    &lang,
                    "mcp-login-error",
                    &[("name", &name), ("error", &error.to_string())],
                )
                .into_owned()
            }
        };
        // Opening it is the fast path; the address is in the answer too, for a
        // machine where that does not work.
        let _ = super::platform::open_external(&start.auth_url);

        let finishing = manager.clone();
        let minted = start.state.clone();
        let waiting = loopback.listener;
        tokio::spawn(async move {
            match blazer_mcp::oauth::wait_for_callback(waiting, blazer_mcp::oauth::CALLBACK_TIMEOUT)
                .await
            {
                Ok((code, state)) if state == minted => {
                    if let Err(error) = finishing.finish_login(&code, &state).await {
                        tracing::warn!(%error, "the MCP login did not finish");
                    }
                }
                // A callback for another login (two at once, or a stale tab):
                // its own listener is still waiting for the real one.
                Ok((_, other)) => {
                    tracing::warn!(state = %other, "a callback named another login")
                }
                Err(error) => tracing::warn!(%error, "no answer came back for the MCP login"),
            }
        });

        i18n::t(
            &lang,
            "mcp-login-local-started",
            &[("name", &name), ("url", &start.auth_url)],
        )
        .into_owned()
    }

    /// Re-reads `mcp.json`. Servers that did not change keep running.
    pub(super) async fn reload_local_mcp(&mut self) -> String {
        let configs = match McpConfig::load_default() {
            Ok(config) => config.mcp_servers,
            Err(error) if McpConfig::default_path().exists() => {
                return i18n::t(
                    &self.lang,
                    "mcp-reload-error",
                    &[("error", &error.to_string())],
                )
                .into_owned();
            }
            Err(_) => Default::default(),
        };
        match self.local_mcp.clone() {
            Some(manager) => manager.reconfigure(configs).await,
            None if !configs.is_empty() => self.start_local_mcp(configs),
            None => {}
        }
        self.format_local_mcp_status()
    }

    /// `/mcp` without a server to talk to.
    pub(super) async fn handle_local_mcp_command(&mut self, parts: &[&str]) -> String {
        let path = McpConfig::default_path().display().to_string();
        match parts.get(1).copied() {
            None | Some("status") => format!(
                "{}\n{}",
                self.format_local_mcp_status(),
                i18n::t_simple(&self.lang, "mcp-local-footer")
            ),
            Some("reload") => self.reload_local_mcp().await,
            Some("file") | Some("config") => {
                i18n::t(&self.lang, "mcp-config-path-info", &[("path", &path)]).into_owned()
            }
            Some(action @ ("connect" | "disconnect" | "restart")) => match parts.get(2).copied() {
                Some(name) => self.local_mcp_action(action, name).await,
                None => i18n::t_simple(&self.lang, "mcp-local-footer").into_owned(),
            },
            Some("login") => match parts.get(2).copied() {
                Some(name) => self.local_mcp_login(name).await,
                None => i18n::t_simple(&self.lang, "mcp-usage-login").into_owned(),
            },
            _ => i18n::t(&self.lang, "mcp-local-edit-file", &[("path", &path)]).into_owned(),
        }
    }
}
