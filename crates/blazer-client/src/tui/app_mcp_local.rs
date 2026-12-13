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
            // A connector that wants a sign-in is not news that scrolls away:
            // it waits on the line above the input, and that line is the
            // notice. A toast on top would be the same news twice.
            McpEvent::AuthRequired { server } => {
                if !self.mcp_sign_ins.iter().any(|waiting| waiting == &server) {
                    self.mcp_sign_ins.push(server);
                }
                return;
            }
            McpEvent::Authenticated { server } => {
                self.mcp_sign_ins.retain(|waiting| waiting != &server);
                (
                    ToastKind::Success,
                    server,
                    i18n::t_simple(&self.lang, "mcp-toast-recovered").into_owned(),
                )
            }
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

    /// What the line above the input says: the first connector waiting for a
    /// sign-in, by name, and what the person can do about it.
    ///
    /// This machine's connectors come first, because those are the ones a bare
    /// Enter can act on. A connector of the server's is waiting for a browser on
    /// the server: the line says so and names the web, and Enter is not its key
    /// (lote 119).
    pub(super) fn mcp_sign_in_notice(&self) -> Option<String> {
        if let Some(name) = self.mcp_sign_ins.first() {
            return Some(
                i18n::t(&self.lang, "mcp-sign-in-notice", &[("name", name)]).into_owned(),
            );
        }
        let name = self.mcp_server_sign_ins.first()?;
        Some(i18n::t(&self.lang, "mcp-sign-in-notice-web", &[("name", name)]).into_owned())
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
            // `/mcp disconnect` is the switch off, remembered: the next start
            // does not bring it back (decision of 11-12, question 24.1).
            "disconnect" => manager
                .disconnect(name)
                .await
                .map_err(anyhow::Error::msg),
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

        // The browser is open, so the notice above the input has done its job:
        // the login finishes on its own when it comes back, and the manager
        // says so with an `Authenticated` event. A login that could not start
        // keeps its name on the list, so Enter is still the way to try again.
        self.mcp_sign_ins.retain(|waiting| waiting != &name);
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

#[cfg(test)]
mod sign_in_tests {
    use super::*;

    /// A connector that answered 401 waits on the line above the input, with
    /// the sentence the person reads, until the login comes back. It is the
    /// manager's `AuthRequired` and `Authenticated` that move it, and nothing
    /// else: the TUI never guesses that a server wants a sign-in.
    #[test]
    fn a_connector_that_wants_a_sign_in_waits_on_the_line_and_leaves_when_it_is_in() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.raise_mcp_toast(McpEvent::AuthRequired {
            server: "linear".to_string(),
        });
        assert_eq!(app.mcp_sign_ins, vec!["linear".to_string()]);
        assert_eq!(
            app.mcp_sign_in_notice().as_deref(),
            Some("El conector linear pide iniciar sesión. Pulsa Enter para abrir el navegador.")
        );

        app.lang = i18n::lang_en();
        assert_eq!(
            app.mcp_sign_in_notice().as_deref(),
            Some("Connector linear needs you to sign in. Press Enter to open your browser.")
        );

        app.raise_mcp_toast(McpEvent::Authenticated {
            server: "linear".to_string(),
        });
        assert!(
            app.mcp_sign_ins.is_empty(),
            "the notice outlived the login: {:?}",
            app.mcp_sign_ins
        );
        assert!(app.mcp_sign_in_notice().is_none());
    }

    /// The same server saying it twice is one line, not two: a recovery loop
    /// that hits a 401 every attempt must not stack notices.
    #[test]
    fn the_same_connector_asking_again_waits_once() {
        let mut app = App::default();
        for _ in 0..3 {
            app.raise_mcp_toast(McpEvent::AuthRequired {
                server: "linear".to_string(),
            });
        }
        assert_eq!(app.mcp_sign_ins, vec!["linear".to_string()]);
    }

    /// Two connectors waiting: the line names the first, and a login for one
    /// leaves the other waiting.
    #[test]
    fn two_connectors_waiting_are_two_and_one_leaves_the_other() {
        let mut app = App::default();
        app.raise_mcp_toast(McpEvent::AuthRequired {
            server: "linear".to_string(),
        });
        app.raise_mcp_toast(McpEvent::AuthRequired {
            server: "cloudflare".to_string(),
        });
        assert_eq!(
            app.mcp_sign_ins,
            vec!["linear".to_string(), "cloudflare".to_string()]
        );
        assert!(
            app.mcp_sign_in_notice()
                .is_some_and(|notice| notice.contains("linear")),
            "the line does not name the first connector waiting"
        );
        app.raise_mcp_toast(McpEvent::Authenticated {
            server: "linear".to_string(),
        });
        assert_eq!(app.mcp_sign_ins, vec!["cloudflare".to_string()]);
    }
}

#[cfg(test)]
mod sign_in_enter_tests {
    use super::*;

    /// Enter has two jobs on that line: with the box empty it opens the
    /// browser, and with text in it the text is a message. Nobody loses a
    /// question because a connector asked for a login.
    #[tokio::test]
    async fn a_bare_enter_is_the_notice_and_typed_text_is_still_a_message() {
        let mut app = App::default();
        app.mcp_sign_ins = vec!["linear".to_string()];

        {
            let session = app.active_session_mut().expect("a session");
            session.input = "una pregunta".into();
            session.input_cursor = session.input.len();
        }
        app.handle_submit().await;
        assert_eq!(
            app.mcp_sign_ins,
            vec!["linear".to_string()],
            "typing a message was taken as a login"
        );
        let queued = app.command_queue().drain().iter().any(|command| match command {
            blazer_core::command_queue::QueuedCommand::UserMessage(text)
            | blazer_core::command_queue::QueuedCommand::UserTurn { text, .. } => {
                text.contains("una pregunta")
            }
            _ => false,
        });
        let in_the_chat = app
            .active_session()
            .expect("a session")
            .messages
            .iter()
            .any(|message| message.content.contains("una pregunta"));
        assert!(queued || in_the_chat, "the typed text went nowhere");

        // A bare Enter is the notice's key. There is no manager here, so the
        // login cannot start and what the person gets is the state of this
        // machine's MCP — but a turn is not started, which is the point.
        let before = app
            .active_session()
            .expect("a session")
            .messages
            .len();
        app.handle_submit().await;
        let messages = &app.active_session().expect("a session").messages;
        assert_eq!(
            messages.len(),
            before + 1,
            "a bare Enter did not answer the notice"
        );
        assert!(
            messages
                .last()
                .is_some_and(|message| message.content.contains("MCP")),
            "the answer is not about the connector: {:?}",
            messages.last().map(|message| &message.content)
        );
    }

    /// A connector of the server's is waiting for a browser **there**: Enter is
    /// not its key, because nothing this machine can open would finish that
    /// login. What the person gets instead is nothing — the line says where it
    /// is done, and a turn is not started by an empty box.
    #[tokio::test]
    async fn a_bare_enter_does_not_chase_a_connector_of_the_server() {
        let mut app = App::default();
        app.mcp_server_sign_ins = vec!["cloudflare".to_string()];

        let before = app
            .active_session()
            .expect("a session")
            .messages
            .len();
        app.handle_submit().await;

        assert_eq!(
            app.mcp_server_sign_ins,
            vec!["cloudflare".to_string()],
            "the connector waiting on the server was treated as a local login"
        );
        assert!(
            app.mcp_sign_ins.is_empty(),
            "a server connector was put on this machine's list: {:?}",
            app.mcp_sign_ins
        );
        let messages = &app.active_session().expect("a session").messages;
        assert_eq!(
            messages.len(),
            before,
            "an empty box with a server connector waiting started a turn: {:?}",
            messages.last().map(|message| &message.content)
        );
    }
}

#[cfg(test)]
mod near_miss_tests {
    use super::*;

    /// Lote 222, punto 8: a near miss of an order answers with the suggestion
    /// and sends nothing; the SAME line submitted again goes to the model as
    /// typed. Queued while the agent is busy — the observable "it went out"
    /// without a provider.
    #[tokio::test]
    async fn a_near_miss_suggests_once_and_a_second_enter_sends_the_line() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.active_session_mut().unwrap().is_agent_running = true;

        // First Enter: the suggestion, nothing sent, the line stays to be
        // edited or insisted on.
        {
            let session = app.active_session_mut().unwrap();
            session.input = "/mdoe auto".into();
            session.input_cursor = session.input.len();
        }
        app.handle_submit().await;
        let session = app.active_session().unwrap();
        assert!(
            session
                .messages
                .iter()
                .any(|message| message.content.contains("¿Querías `/mode`?")),
            "the suggestion is the answer: {:?}",
            session
                .messages
                .iter()
                .map(|message| message.content.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(session.input, "/mdoe auto", "the line stays in the composer");
        assert!(
            app.command_queue().drain().is_empty(),
            "nothing went to the model on the first Enter"
        );

        // Second Enter, same line: it is a turn now, as typed.
        app.handle_submit().await;
        let sent = app
            .command_queue()
            .drain()
            .iter()
            .any(|command| match command {
                blazer_core::command_queue::QueuedCommand::UserMessage(text)
                | blazer_core::command_queue::QueuedCommand::UserTurn { text, .. } => {
                    text == "/mdoe auto"
                }
                _ => false,
            });
        assert!(sent, "the second Enter sends the line as is");
        assert_eq!(
            app.active_session().unwrap().input,
            "",
            "and the composer is empty, like any sent turn"
        );
    }

    /// A different line between the two Enters starts over: the near miss
    /// suggests again instead of going out unasked.
    #[tokio::test]
    async fn anything_else_between_the_two_enters_forgets_the_near_miss() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.active_session_mut().unwrap().is_agent_running = true;

        {
            let session = app.active_session_mut().unwrap();
            session.input = "/mdoe auto".into();
            session.input_cursor = session.input.len();
        }
        app.handle_submit().await;
        assert!(
            app.command_queue().drain().is_empty(),
            "the first Enter answers, it does not send"
        );

        // A plain message in between: it queues (a real turn), and the next
        // `/mdoe` is a fresh near miss, not an insisted one.
        {
            let session = app.active_session_mut().unwrap();
            session.input = "hola".into();
            session.input_cursor = session.input.len();
        }
        app.handle_submit().await;
        let _ = app.command_queue().drain();
        {
            let session = app.active_session_mut().unwrap();
            session.input = "/mdoe auto".into();
            session.input_cursor = session.input.len();
        }
        app.handle_submit().await;
        assert!(
            app.command_queue().drain().is_empty(),
            "a near miss typed again after another message suggests again — it must not go out unasked"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "/mdoe auto",
            "the line is back in the composer, waiting"
        );
    }
}
