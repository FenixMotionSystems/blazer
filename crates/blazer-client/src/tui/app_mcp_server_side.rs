//! The connectors that live on the server, as a TUI in server mode sees them.
//!
//! The agent loop runs here, so `mcp_call` is decided here — but a connector
//! whose keys and address are on the server has nothing on this machine to
//! reach. AGENTS.md allows that one exception; this is where the list it
//! publishes is read and kept for the turn.

use super::*;
use crate::server_mcp::ServerMcpCatalog;

impl App {
    /// The server's connectors, as it published them just now. `None` in direct
    /// mode, when no address is configured, or when the server has none to
    /// publish — and then the agent keeps only this machine's manager, exactly
    /// as before.
    ///
    /// Read at every turn on purpose: the list is what `tool_search` offers and
    /// what the turn's notice names, and a connector switched on in the web has
    /// to be usable in the next turn without restarting anything. A server that
    /// does not answer leaves the empty list of this turn and is tried again.
    pub(super) async fn ensure_server_mcp(&mut self) -> Option<Arc<ServerMcpCatalog>> {
        // Only a TUI connected to the server uses its connectors, and nothing
        // else. `resolved_server_url_snapshot` falls back to
        // `http://localhost:8080`, so asking it in direct mode would be asking
        // whatever happens to listen there — the person's own server, which is
        // not this session's.
        if self.resolved_connection_mode_snapshot() != "server" {
            return None;
        }
        let server_url = self.resolved_server_url_snapshot();
        if server_url.trim().is_empty() {
            return None;
        }
        let base = Self::server_http_base_url(&server_url);
        let token = self.server_api_token_snapshot();
        let key = (base.clone(), token.clone());
        if self.server_mcp_key.as_ref() != Some(&key) {
            // A different address or credential is a different server: nothing
            // the old one published may stand.
            self.server_mcp = Some(Arc::new(ServerMcpCatalog::new(base, token)));
            self.server_mcp_key = Some(key);
        }
        let catalog = self.server_mcp.clone()?;
        if let Err(error) = catalog.refresh().await {
            tracing::debug!(%error, "the server's connectors were not read");
            return None;
        }
        (!catalog.connectors().is_empty()).then_some(catalog)
    }

    /// What the server's connectors say they need, turned into the line above
    /// the input. True when the line changed and the screen has to be redrawn.
    ///
    /// The login a server connector needs is not this machine's: the token lives
    /// on the server and the browser comes back to the server's own callback, so
    /// what a TUI in server mode can do is say who is waiting and where it is
    /// done. That is the whole of it — no browser is opened from here — and the
    /// line goes away when the connector answers again, which is what a login
    /// done in the web looks like from here (lote 119).
    pub(super) fn drain_server_mcp_sign_ins(&mut self) -> bool {
        let Some(catalog) = self.server_mcp.clone() else {
            return false;
        };
        self.sync_server_mcp_sign_ins(catalog.sign_ins())
    }

    /// The line follows the server's answer instead of remembering it: a set,
    /// not a queue, so a connector that works again stops being named without
    /// anybody pressing anything.
    fn sync_server_mcp_sign_ins(&mut self, waiting: Vec<String>) -> bool {
        if waiting == self.mcp_server_sign_ins {
            return false;
        }
        self.mcp_server_sign_ins = waiting;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A server that publishes one connector, and says how often it was asked.
    async fn fake_server(asked: Arc<Mutex<usize>>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = r#"{"enabled": true, "servers": [{"name": "correo", "state": "up", "tools": []}]}"#;
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let asked = Arc::clone(&asked);
                tokio::spawn(async move {
                    *asked.lock().unwrap() += 1;
                    let mut buf = [0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    /// A direct-mode session has no server: it must not ask one for its
    /// connectors, and must not adopt whatever answers at that address.
    #[tokio::test]
    async fn a_direct_tui_does_not_ask_a_server_for_its_connectors() {
        let asked = Arc::new(Mutex::new(0usize));
        let base = fake_server(Arc::clone(&asked)).await;

        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".to_string());
        app.connection_snapshot.server_url = Some(base);

        assert!(app.ensure_server_mcp().await.is_none());
        assert_eq!(
            *asked.lock().unwrap(),
            0,
            "a direct-mode session sent a request to a server it is not using"
        );
    }

    /// The line above the input names a connector of the server's for as long as
    /// that connector is waiting, and stops naming it the moment it answers
    /// again — which is what a login finished in the web looks like from here
    /// (lote 119).
    #[test]
    fn the_line_of_a_server_connector_follows_the_server_and_not_a_memory() {
        let mut app = App::default();

        assert!(
            app.sync_server_mcp_sign_ins(vec!["cloudflare".to_string()]),
            "a connector waiting for a person did not reach the line"
        );
        assert_eq!(app.mcp_server_sign_ins, vec!["cloudflare".to_string()]);
        assert!(!app.sync_server_mcp_sign_ins(vec!["cloudflare".to_string()]));

        assert!(
            app.sync_server_mcp_sign_ins(Vec::new()),
            "the connector answers again and the line stayed up"
        );
        assert!(
            app.mcp_server_sign_ins.is_empty(),
            "a connector that works again is still named: {:?}",
            app.mcp_server_sign_ins
        );
    }
}
