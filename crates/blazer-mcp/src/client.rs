//! One MCP client connected to one server: handshake, discovery and calls.

use crate::protocol::*;
use crate::transport::{
    HttpTransport, McpTransport, PermanentConnectError, StdioTransport,
};
use crate::types::McpServerConfig;
use crate::{KNOWN_PROTOCOL_VERSIONS, PROTOCOL_VERSION};
use anyhow::{anyhow, Result};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::warn;

/// How many pages a paged listing may ask for before stopping.
pub(crate) const LIST_PAGE_LIMIT: usize = 64;

trait Page: DeserializeOwned {
    type Entry;
    fn unpack(self) -> (Vec<Self::Entry>, Option<String>);
}

impl Page for ListToolsResult {
    type Entry = McpTool;
    fn unpack(self) -> (Vec<McpTool>, Option<String>) {
        (self.tools, self.next_cursor)
    }
}

impl Page for ListResourcesResult {
    type Entry = McpResource;
    fn unpack(self) -> (Vec<McpResource>, Option<String>) {
        (self.resources, self.next_cursor)
    }
}

impl Page for ListPromptsResult {
    type Entry = McpPrompt;
    fn unpack(self) -> (Vec<McpPrompt>, Option<String>) {
        (self.prompts, self.next_cursor)
    }
}

/// A client whose handshake has finished.
pub struct McpClient {
    /// Tools named by the connector's card in `always_ask`.
    pub always_ask: Vec<String>,
    /// Tools the card marks as `untrusted_output`, or `None` when no card
    /// vouches for the server's answers.
    pub untrusted_output: Option<Vec<String>>,
    /// The validated connector card, if the server carries one.
    pub card: Option<crate::card::ConnectorCard>,
    /// Tools discovered from the server.
    pub tools: Vec<McpTool>,
    /// Resources the server publishes.
    pub resources: Vec<McpResource>,
    /// Prompt templates the server offers.
    pub prompts: Vec<McpPrompt>,
    /// Prose the server sent with the handshake.
    pub instructions: Option<String>,
    pub server_info: Option<ServerInfo>,
    pub capabilities: ServerCapabilities,
    pub server_name: String,
    transport: Arc<dyn McpTransport>,
    next_id: AtomicU64,
}

impl McpClient {
    fn from_transport(server_name: impl Into<String>, transport: Arc<dyn McpTransport>) -> Self {
        Self {
            server_name: server_name.into(),
            server_info: None,
            capabilities: ServerCapabilities::default(),
            tools: Vec::new(),
            resources: Vec::new(),
            prompts: Vec::new(),
            instructions: None,
            always_ask: Vec::new(),
            untrusted_output: None,
            card: None,
            transport,
            next_id: AtomicU64::new(1),
        }
    }

    /// Start a local server and finish the handshake with it.
    pub async fn connect_stdio(config: &McpServerConfig) -> Result<Self> {
        let transport: Arc<dyn McpTransport> = Arc::new(StdioTransport::spawn(config).await?);
        let output = Arc::clone(&transport);
        let client = Self::from_transport(&config.name, transport);
        client.initialize().await.map_err(|error| match output.stderr_tail() {
            Some(tail) => anyhow!("{error}\nServer output:\n{tail}"),
            None => error,
        })
    }

    /// Connect to a remote server over Streamable HTTP and finish the
    /// handshake with it.
    pub async fn connect_http(config: &McpServerConfig) -> Result<Self> {
        if let Some(variable) = &config.bearer_token_env {
            if std::env::var(variable).is_err() {
                return Err(anyhow::Error::new(PermanentConnectError(format!(
                    "MCP server '{}' reads its key from {}, and that variable is not set",
                    config.name, variable
                ))));
            }
        }
        let transport: Arc<dyn McpTransport> = Arc::new(HttpTransport::new(config)?);
        let client = Self::from_transport(&config.name, transport);
        client.initialize().await.map_err(|error| {
            anyhow!("MCP server '{}' over HTTP: {}", config.name, error)
        })
    }

    async fn initialize(mut self) -> Result<Self> {
        let params = InitializeParams {
            protocol_version: PROTOCOL_VERSION.to_owned(),
            capabilities: ClientCapabilities {
                roots: Some(RootsCapability { list_changed: false }),
                sampling: None,
            },
            client_info: ClientInfo {
                name: "blazer".to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
        };
        let result: InitializeResult = self
            .call("initialize", Some(serde_json::to_value(&params)?))
            .await
            .map_err(|error| {
                anyhow!("MCP server '{}' initialize failed: {}", self.server_name, error)
            })?;
        if !KNOWN_PROTOCOL_VERSIONS.contains(&result.protocol_version.as_str()) {
            return Err(anyhow!(
                "MCP server '{}' speaks protocol version {}, which Blazer does not know (it speaks {})",
                self.server_name,
                result.protocol_version,
                PROTOCOL_VERSION
            ));
        }
        self.transport
            .note_protocol_version(&result.protocol_version)
            .await;
        let ready = JsonRpcRequest::notification("notifications/initialized", None);
        self.transport.send(&ready).await?;

        self.server_info = Some(result.server_info);
        self.instructions = result.instructions;
        self.capabilities = result.capabilities.clone();

        if self.capabilities.tools.is_some() {
            match self.list_tools().await {
                Ok(tools) => self.tools = tools,
                Err(error) => warn!(server = %self.server_name, %error, "Failed to list tools"),
            }
        }
        if self.capabilities.resources.is_some() {
            match self.list_resources().await {
                Ok(resources) => self.resources = resources,
                Err(error) => {
                    warn!(server = %self.server_name, %error, "Failed to list resources")
                }
            }
        }
        if self.capabilities.prompts.is_some() {
            match self.list_prompts().await {
                Ok(prompts) => self.prompts = prompts,
                Err(error) => warn!(server = %self.server_name, %error, "Failed to list prompts"),
            }
        }

        let mut card = crate::card::connector_card(result.meta.as_ref());
        if let Some(card) = card.as_mut() {
            if !self.tools.is_empty() {
                let names: Vec<&str> = self.tools.iter().map(|t| t.name.as_str()).collect();
                card.retain_known_tools(&names);
            }
            for warning in &card.warnings {
                warn!(server = %self.server_name, "{warning}");
            }
        }
        self.always_ask = card
            .as_ref()
            .map(|card| card.always_ask.clone())
            .unwrap_or_default();
        self.untrusted_output = card.as_ref().and_then(|card| card.untrusted_output.clone());
        self.card = card;
        Ok(self)
    }

    /// Any answer to `ping`, even an error, means the server is alive.
    pub async fn answers_ping(&self, limit: Duration) -> bool {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let ping = JsonRpcRequest::new(id, "ping", None);
        matches!(tokio::time::timeout(limit, self.transport.request(&ping)).await, Ok(Ok(_)))
    }

    pub async fn list_tools(&self) -> Result<Vec<McpTool>> {
        self.collect_pages::<ListToolsResult>("tools/list").await
    }

    pub async fn list_resources(&self) -> Result<Vec<McpResource>> {
        self.collect_pages::<ListResourcesResult>("resources/list").await
    }

    pub async fn list_prompts(&self) -> Result<Vec<McpPrompt>> {
        self.collect_pages::<ListPromptsResult>("prompts/list").await
    }

    async fn collect_pages<P: Page>(&self, method: &str) -> Result<Vec<P::Entry>> {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        let mut cursor: Option<String> = None;
        for _ in 0..LIST_PAGE_LIMIT {
            let params = cursor
                .take()
                .map(|c| serde_json::to_value(ListParams { cursor: c }))
                .transpose()?;
            let page: P = self.call(method, params).await?;
            let (mut batch, next) = page.unpack();
            entries.append(&mut batch);
            match next.filter(|c| !c.is_empty()) {
                Some(next) if seen.insert(next.clone()) => cursor = Some(next),
                _ => break,
            }
        }
        Ok(entries)
    }

    pub async fn call_tool(&self, name: &str, arguments: Option<Value>) -> Result<CallToolResult> {
        let params = CallToolParams {
            name: name.to_owned(),
            arguments,
        };
        self.call("tools/call", Some(serde_json::to_value(&params)?))
            .await
            .map_err(|error| {
                anyhow!(
                    "MCP server '{}': tool '{}' call failed: {}",
                    self.server_name,
                    name,
                    error
                )
            })
    }

    pub(crate) async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<T> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let request = JsonRpcRequest::new(id, method, params);
        let response = self.transport.request(&request).await?;
        if let Some(error) = response.error {
            return Err(anyhow!(
                "MCP error {} from '{}': {}",
                error.code,
                method,
                error.message
            ));
        }
        let value = response
            .result
            .ok_or_else(|| anyhow!("No result in MCP response for '{}'", method))?;
        Ok(serde_json::from_value(value)?)
    }

    pub fn transport(&self) -> Arc<dyn McpTransport> {
        Arc::clone(&self.transport)
    }

    #[cfg(test)]
    pub fn new_for_test(server_name: impl Into<String>, transport: Arc<dyn McpTransport>) -> Self {
        Self::from_transport(server_name, transport)
    }
}
