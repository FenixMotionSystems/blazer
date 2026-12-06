//! The connectors the server owns, seen from this machine.
//!
//! A TUI in server mode runs its own tools, but the connectors that live on the
//! server — a Docker with its own keys, the mail, the bot — have nothing here to
//! reach them: their address and their credentials are on the server. AGENTS.md
//! allows exactly that one exception, and this is its client half:
//!
//! - `GET /api/mcp/tools` is the list the server publishes, read when the agent
//!   is built so `tool_search` and the turn's notice can name them;
//! - `POST /api/tools/execute` with `mcp_call` is the call, and the server
//!   refuses any name that is not one of its own.
//!
//! The same type is what a headless agent with `connection: server` gets, so the
//! two cannot disagree about which connectors the server has.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use blazer_core::agent::{McpServerSnapshot, McpServerState, McpToolExecutor};
use blazer_core::tools::McpToolEntry;

/// How long the list may take before a turn stops waiting for it. A LAN answers
/// in single-digit milliseconds; a black-holed address must not cost the turn.
pub(crate) const LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// What the server says about one of its connectors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectorState {
    /// Connected and answering.
    Up,
    /// Connecting, or coming back on its own.
    #[default]
    Waiting,
    /// It gave up; someone has to restart it on the server.
    Down,
}

/// One connector of the server's, as it publishes it.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConnector {
    pub name: String,
    #[serde(default)]
    pub state: ConnectorState,
    /// Its handshake's guide, when it wrote one.
    #[serde(default)]
    pub instructions: Option<String>,
    /// The last call this connector failed on the server, as `tool: reason`:
    /// what `/extras` shows beside its state (decided 03-12).
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub tools: Vec<McpToolEntry>,
}

#[derive(serde::Deserialize)]
struct CatalogAnswer {
    #[serde(default)]
    servers: Vec<ServerConnector>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CallRequest<'a> {
    tool_name: &'a str,
    args: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct CallAnswer {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    output: String,
    #[serde(default)]
    error: Option<String>,
    /// The connector of the server that answered 401, when that is why the call
    /// failed. Its login happens in the web — the token lives there and the
    /// browser comes back to the server's own callback — so this is how a TUI
    /// says where instead of showing a bare status (lote 119).
    #[serde(default, rename = "signInRequired")]
    sign_in_required: Option<String>,
}

/// The server's connectors and the call that reaches them. Shared by every turn
/// of the session: the list is refreshed where it is read, never copied.
pub struct ServerMcpCatalog {
    base_url: String,
    token: Option<String>,
    client: reqwest::Client,
    connectors: Mutex<Vec<ServerConnector>>,
    /// Connectors of the server that answered "sign in" and nobody has signed
    /// in since. The screen reads them: the login is the web's, and this is
    /// what the person has to be told here.
    sign_ins: Mutex<Vec<String>>,
}

impl ServerMcpCatalog {
    pub fn new(base_url: impl Into<String>, token: Option<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: token.filter(|token| !token.trim().is_empty()),
            // Shared, not minted here: this catalogue is rebuilt whenever the
            // address or the credential changes, and a fresh client each time
            // is another TLS connector and another read of the CA store.
            client: blazer_common::llm::shared_http_client(),
            connectors: Mutex::new(Vec::new()),
            sign_ins: Mutex::new(Vec::new()),
        }
    }

    /// The connectors of the server that are waiting for a sign-in right now.
    ///
    /// Not a queue to be drained: the screen keeps the line up for as long as
    /// the connector is waiting, and a call that works takes the name off the
    /// list, so the line goes away by itself when the person has signed in from
    /// the web (lote 119).
    pub fn sign_ins(&self) -> Vec<String> {
        let mut waiting = self
            .sign_ins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        waiting.sort();
        waiting
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<ServerConnector>> {
        self.connectors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The list as it is known right now: what the last refresh read.
    pub fn connectors(&self) -> Vec<ServerConnector> {
        self.lock().clone()
    }

    /// Re-reads `GET /api/mcp/tools`. A failure keeps the list it had: a blip
    /// must not make the session's connectors disappear mid-turn, and the next
    /// turn asks again. Returns how many the server published.
    pub async fn refresh(&self) -> Result<usize, String> {
        let url = format!("{}/api/mcp/tools", self.base_url);
        let mut request = self.client.get(&url);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let response = tokio::time::timeout(LIST_TIMEOUT, request.send())
            .await
            .map_err(|_| {
                format!(
                    "{url} did not answer in {} s",
                    LIST_TIMEOUT.as_secs()
                )
            })?
            .map_err(|error| format!("{url}: {error}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| format!("{url}: {error}"))?;
        if !status.is_success() {
            return Err(format!("{url} answered HTTP {}", status.as_u16()));
        }
        let answer: CatalogAnswer =
            serde_json::from_str(&body).map_err(|error| format!("{url}: {error}"))?;
        let count = answer.servers.len();
        *self.lock() = answer.servers;
        Ok(count)
    }
}

#[async_trait]
impl McpToolExecutor for ServerMcpCatalog {
    async fn call_mcp_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> anyhow::Result<String> {
        if !self.knows_mcp_server(server_name) {
            return Err(anyhow::anyhow!(
                "Unknown MCP server '{server_name}': the server published no connector with that name."
            ));
        }
        let url = format!("{}/api/tools/execute", self.base_url);
        let mut request = self.client.post(&url).json(&CallRequest {
            tool_name: "mcp_call",
            args: serde_json::json!({
                "server_name": server_name,
                "tool_name": tool_name,
                "arguments": arguments,
            }),
        });
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let response = request
            .send()
            .await
            .map_err(|error| anyhow::anyhow!("Failed to reach the server at {url}: {error}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| anyhow::anyhow!("{url} answered HTTP {}: {error}", status.as_u16()))?;
        let answer: CallAnswer = serde_json::from_str(&body).map_err(|error| {
            anyhow::anyhow!(
                "The server returned an invalid answer (HTTP {}): {error}",
                status.as_u16()
            )
        })?;
        if !answer.success {
            // A connector of the server's that answered 401 is not this call's
            // failure: the token lives on the server and the browser that
            // finishes the login comes back to the server's own callback. So
            // the TUI says who is waiting, and that the login is the web's.
            if let Some(server) = answer.sign_in_required {
                let mut waiting = self
                    .sign_ins
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !waiting.iter().any(|name| name == &server) {
                    waiting.push(server.clone());
                }
                return Err(anyhow::anyhow!(
                    "Connector '{server}' of the server needs you to sign in: the login is done in the web, in Settings → MCP, with its login button. It works again on the next call."
                ));
            }
            return Err(anyhow::anyhow!(
                "{}",
                answer.error.unwrap_or_else(|| format!(
                    "The server refused the call with HTTP {}",
                    status.as_u16()
                ))
            ));
        }
        // It answers again: whatever login this was, it happened.
        self.sign_ins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|name| name != server_name);
        Ok(answer.output)
    }

    fn live_mcp_tools(&self) -> Option<Vec<McpToolEntry>> {
        Some(
            self.connectors()
                .into_iter()
                .flat_map(|connector| connector.tools)
                .collect(),
        )
    }

    fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
        let guides: Vec<(String, String)> = self
            .connectors()
            .into_iter()
            .filter_map(|connector| {
                let guide = connector.instructions?;
                let guide = guide.trim().to_string();
                (!guide.is_empty()).then_some((connector.name, guide))
            })
            .collect();
        (!guides.is_empty()).then_some(guides)
    }

    fn knows_mcp_server(&self, name: &str) -> bool {
        self.lock().iter().any(|connector| connector.name == name)
    }

    fn mcp_servers(&self) -> Option<Vec<McpServerSnapshot>> {
        Some(
            self.connectors()
                .into_iter()
                .map(|connector| McpServerSnapshot {
                    name: connector.name,
                    state: match connector.state {
                        ConnectorState::Up => McpServerState::Up {
                            tools: connector.tools.len(),
                        },
                        ConnectorState::Waiting => McpServerState::Waiting,
                        ConnectorState::Down => McpServerState::Down,
                    },
                    instructions: connector.instructions,
                    last_error: connector.last_error,
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A server that answers each path with its own canned body and keeps the
    /// path and body of every request. Nothing real is called.
    async fn fake_server(
        answers: Vec<(&'static str, &'static str)>,
    ) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let log = Arc::clone(&log);
                let answers = answers.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head_end, content_len) = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            break (pos + 4, len);
                        }
                    };
                    while buf.len() < head_end + content_len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                    log.lock().unwrap().push((path.clone(), body));
                    let payload = answers
                        .iter()
                        .find(|(wanted, _)| *wanted == path)
                        .map(|(_, body)| *body)
                        .unwrap_or("{}");
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    const ONE_CONNECTOR: &str = r#"{
        "enabled": true,
        "servers": [{
            "name": "correo",
            "state": "up",
            "instructions": "Read the inbox; ask before sending.",
            "tools": [{
                "serverName": "correo",
                "toolName": "mail_read",
                "description": "Reads the inbox",
                "inputSchema": {"type": "object"},
                "annotations": {"readOnly": true, "alwaysAsk": true}
            }]
        }]
    }"#;

    #[tokio::test]
    async fn the_list_the_server_publishes_is_what_the_model_sees() {
        let (base, seen) = fake_server(vec![("/api/mcp/tools", ONE_CONNECTOR)]).await;
        let catalog = ServerMcpCatalog::new(&base, Some("a-token".into()));

        assert_eq!(catalog.refresh().await.unwrap(), 1);

        let tools = catalog.live_mcp_tools().expect("a published list");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].server_name, "correo");
        assert_eq!(tools[0].tool_name, "mail_read");
        // The card's `always_ask` travelled with the tool: the permission rules
        // of the 42 lot are the same for a connector that lives on the server.
        assert!(tools[0].annotations.always_ask);
        assert_eq!(
            catalog.live_mcp_instructions(),
            Some(vec![(
                "correo".to_string(),
                "Read the inbox; ask before sending.".to_string()
            )])
        );
        assert!(catalog.knows_mcp_server("correo"));
        assert!(!catalog.knows_mcp_server("kicad"));
        assert_eq!(
            seen.lock().unwrap().first().map(|(path, _)| path.as_str()),
            Some("/api/mcp/tools")
        );
    }

    #[tokio::test]
    async fn a_call_is_asked_of_the_server_and_its_answer_comes_back() {
        let (base, seen) = fake_server(vec![
            ("/api/mcp/tools", ONE_CONNECTOR),
            ("/api/tools/execute", r#"{"success":true,"output":"un correo"}"#),
        ])
        .await;
        let catalog = ServerMcpCatalog::new(&base, None);
        catalog.refresh().await.unwrap();

        let answer = catalog
            .call_mcp_tool("correo", "mail_read", serde_json::json!({"folder": "inbox"}))
            .await
            .unwrap();

        assert_eq!(answer, "un correo");
        let asked = seen.lock().unwrap().clone();
        let (path, body) = asked.last().expect("one request");
        assert_eq!(path, "/api/tools/execute");
        let sent: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(sent["toolName"], "mcp_call");
        assert_eq!(sent["args"]["server_name"], "correo");
        assert_eq!(sent["args"]["tool_name"], "mail_read");
        // The arguments reach the connector untouched: the server does not
        // reinterpret them, it hands them over.
        assert_eq!(sent["args"]["arguments"]["folder"], "inbox");
    }

    /// A connector of the server's that answers 401 is not a call that failed:
    /// the token lives there, the browser comes back to that server's own
    /// callback, and the login is finished in the web. What this machine can do
    /// is say who is waiting and where — and stop saying it once the connector
    /// answers again.
    #[tokio::test]
    async fn a_connector_of_the_server_that_asks_for_a_login_says_so_and_where() {
        let (base, _seen) = fake_server(vec![
            ("/api/mcp/tools", ONE_CONNECTOR),
            (
                "/api/tools/execute",
                r#"{"success":false,"output":"","error":"Connector 'correo' needs you to sign in","signInRequired":"correo"}"#,
            ),
        ])
        .await;
        let catalog = ServerMcpCatalog::new(&base, None);
        catalog.refresh().await.unwrap();

        let error = catalog
            .call_mcp_tool("correo", "mail_read", serde_json::json!({}))
            .await
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("Settings → MCP"),
            "the answer does not say where the login is done: {error}"
        );
        assert!(error.contains("correo"), "{error}");
        assert_eq!(
            catalog.sign_ins(),
            vec!["correo".to_string()],
            "the connector waiting for a person never reached the screen"
        );
        // Still one name, however many calls this connector fails: the screen
        // holds a set, not a queue of news.
        assert_eq!(catalog.sign_ins(), vec!["correo".to_string()]);

        // The login happened in the web: the next call works and the line goes.
        let (base, _seen) = fake_server(vec![
            ("/api/mcp/tools", ONE_CONNECTOR),
            ("/api/tools/execute", r#"{"success":true,"output":"un correo"}"#),
        ])
        .await;
        let working = ServerMcpCatalog::new(&base, None);
        working.refresh().await.unwrap();
        working
            .call_mcp_tool("correo", "mail_read", serde_json::json!({}))
            .await
            .unwrap();
        assert!(
            working.sign_ins().is_empty(),
            "a connector that answers again is still announced as waiting"
        );
    }

    /// A server that has no connectors the first time it is asked and the mail
    /// afterwards — what switching one on in the web looks like from here.
    async fn fake_server_that_publishes_later() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let asked = Arc::new(Mutex::new(0usize));
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let asked = Arc::clone(&asked);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head_end, content_len) = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            break (pos + 4, len);
                        }
                    };
                    while buf.len() < head_end + content_len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let payload = {
                        let mut count = asked.lock().unwrap();
                        *count += 1;
                        if *count == 1 {
                            r#"{"enabled": true, "servers": []}"#.to_string()
                        } else {
                            ONE_CONNECTOR.to_string()
                        }
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn a_connector_switched_on_in_the_web_is_news_in_the_next_notice() {
        use blazer_core::hooks::AgentHook;

        let base = fake_server_that_publishes_later().await;
        let catalog = Arc::new(ServerMcpCatalog::new(&base, None));
        catalog.refresh().await.unwrap();
        let hook = blazer_mcp::McpDetectionHook::new(catalog.clone());

        // The conversation starts with nothing on the server's side.
        let first = hook.pre_turn(None).unwrap().unwrap_or_default();
        assert!(!first.contains("correo"), "{first}");

        // `catalog.refresh()` is what a turn does before building its agent: the
        // connector was switched on in the web meanwhile.
        catalog.refresh().await.unwrap();
        let next = hook.pre_turn(None).unwrap().expect("a change is news");
        assert!(next.contains("`correo`"), "{next}");
        assert!(
            next.contains("Read the inbox; ask before sending."),
            "its guide travels with the notice: {next}"
        );

        // And the model can find it: `tool_search` reads the same list.
        let mut executor = blazer_core::ToolExecutor::new();
        executor.set_mcp_live(Some(catalog.clone()));
        let found = executor
            .execute(
                blazer_core::ToolType::ToolSearch,
                serde_json::json!({"query": "mail"}),
            )
            .await
            .unwrap()
            .output;
        assert!(found.contains("mail_read"), "{found}");
    }

    #[tokio::test]
    async fn a_name_the_server_never_published_is_refused_here() {
        let (base, seen) = fake_server(vec![(
            "/api/tools/execute",
            r#"{"success":true,"output":"nunca"}"#,
        )])
        .await;
        let catalog = ServerMcpCatalog::new(&base, None);

        let error = catalog
            .call_mcp_tool("nadie", "nada", serde_json::json!({}))
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("nadie"), "{error}");
        assert!(
            seen.lock().unwrap().is_empty(),
            "nothing was sent for a name the server does not have"
        );
    }
}
