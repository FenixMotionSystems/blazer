//! The MCP servers this TUI runs itself: `~/.blazer/mcp.json` and whatever the
//! project it was started in brings (`.mcp.json`, `.blazer/mcp.json`), which is
//! that project's and nobody else's (lote 4 of the 01-12 design, task 4). The
//! agent lives in the TUI in both connection modes, so these are its servers in
//! both; `/mcp` in server mode also administers the server's own.

use super::*;
use crate::tui::i18n;
use crate::tui::toast::ToastKind;
use blazer_mcp::{McpConfig, McpConnectionManager, McpEvent, McpLimits, McpOrigin, McpServerStatus};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The project this TUI is working in, if it is in one: the folder with a
/// `.git` or a `.blazer/config.toml` at it or above.
pub(super) fn current_project_root() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    blazer_core::find_project_root(Some(&cwd))
}

/// The MCP servers this machine offers for a project: the global file plus what
/// that project brings, each with where it came from.
pub(super) fn local_mcp_servers(
    project_root: Option<&Path>,
) -> (
    HashMap<String, blazer_mcp::McpServerConfig>,
    HashMap<String, McpOrigin>,
) {
    let (config, origins) = McpConfig::load_cascade_with_origins(project_root);
    (config.mcp_servers, origins)
}

impl App {
    /// The shared manager, started on first use. Connecting happens behind the
    /// scenes: a session never waits for a server, however slow or broken.
    pub(super) fn ensure_local_mcp(&mut self) -> Option<Arc<McpConnectionManager>> {
        if self.local_mcp.is_none() {
            let (servers, origins) = local_mcp_servers(current_project_root().as_deref());
            // Lote 49b: a `connectors.json` from before the MCP switch has no
            // `mcp` map, and the servers the cascade has right now — this
            // machine's and the project's — were working until the upgrade, so
            // they stay on. This runs with an empty cascade too: a fresh
            // install gets its empty map, and what it adds tomorrow is born off.
            if let Some(path) = blazer_common::connectors::ConnectorsConfig::home_path() {
                let names: Vec<String> = servers.keys().cloned().collect();
                let _ = blazer_common::connectors::ConnectorsConfig::load_migrating_mcp_switches(
                    &path, &names,
                );
            }
            if servers.is_empty() {
                return None;
            }
            self.start_local_mcp(servers, origins);
        }
        self.local_mcp.clone()
    }

    fn start_local_mcp(
        &mut self,
        servers: HashMap<String, blazer_mcp::McpServerConfig>,
        origins: HashMap<String, McpOrigin>,
    ) {
        let manager = Arc::new(McpConnectionManager::with_limits_and_origins(
            servers,
            origins,
            McpLimits::default(),
        ));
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

    /// Re-reads the cascade (`mcp.json` and the project's, lote 4 task 4).
    /// Servers that did not change keep running.
    pub(super) async fn reload_local_mcp(&mut self) -> String {
        // A broken `mcp.json` is worth saying out loud: the cascade skips a
        // file it cannot read with a log line, and a person asking for a
        // reload deserves the reason.
        if McpConfig::default_path().exists() {
            if let Err(error) = McpConfig::load_default() {
                return i18n::t(
                    &self.lang,
                    "mcp-reload-error",
                    &[("error", &error.to_string())],
                )
                .into_owned();
            }
        }
        let (configs, origins) = local_mcp_servers(current_project_root().as_deref());
        match self.local_mcp.clone() {
            Some(manager) => {
                manager.set_origins(origins);
                manager.reconfigure(configs).await;
            }
            None if !configs.is_empty() => self.start_local_mcp(configs, origins),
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

#[cfg(test)]
mod project_scope_tests {
    use super::*;

    fn project_with(server: &str) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join(".mcp.json"),
            format!(r#"{{"mcpServers":{{"{server}":{{"command":"true"}}}}}}"#),
        )
        .unwrap();
        dir
    }

    // Design of 01-12, lote 4 task 4: a repo's `.mcp.json` adds its servers to
    // the person working in that repo, and to nobody else.
    #[test]
    fn a_projects_mcp_json_adds_its_server_only_in_that_project() {
        let mine = project_with("kicad");
        let other = project_with("correo");

        let (here, origins) = local_mcp_servers(Some(mine.path()));
        assert!(here.contains_key("kicad"), "{:?}", here.keys());
        assert!(
            !here.contains_key("correo"),
            "another project's server is not here"
        );
        assert_eq!(origins.get("kicad"), Some(&McpOrigin::Project));

        let (there, _) = local_mcp_servers(Some(other.path()));
        assert!(there.contains_key("correo"));
        assert!(!there.contains_key("kicad"));

        // No project, no project servers: the machine's file is all there is.
        let (nowhere, _) = local_mcp_servers(None);
        assert!(!nowhere.contains_key("kicad"));
        assert!(!nowhere.contains_key("correo"));
    }
}
