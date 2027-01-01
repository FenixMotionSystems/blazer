//! Wire types for JSON-RPC 2.0 and the MCP 2025-06-18 revision.
//!
//! Only what Blazer reads is modelled; fields a server adds are ignored by
//! serde instead of making a response unreadable.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A JSON-RPC 2.0 request or notification. A notification has no `id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// The method this message names.
    pub method: String,
    /// Absent on notifications.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    /// Arguments of the method, when it takes any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl JsonRpcRequest {
    pub fn new(id: impl Into<Value>, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_owned(),
            method: method.into(),
            id: Some(id.into()),
            params,
        }
    }

    pub fn notification(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_owned(),
            method: method.into(),
            id: None,
            params,
        }
    }

    pub(crate) fn numeric_id(&self) -> Option<u64> {
        self.id.as_ref().and_then(Value::as_u64)
    }
}

/// A JSON-RPC 2.0 response: either a result or an error, never both.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcResponse {
    /// Version of the protocol envelope.
    pub jsonrpc: String,
    /// Id of the request being answered.
    #[serde(default)]
    pub id: Option<Value>,
    /// What the call produced, when it succeeded.
    #[serde(default)]
    pub result: Option<Value>,
    /// Why it failed, when it did.
    #[serde(default)]
    pub error: Option<JsonRpcError>,
}

/// The error object of a failed JSON-RPC call.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcError {
    /// Numeric JSON-RPC error code.
    pub code: i64,
    /// Human-readable explanation.
    pub message: String,
    /// Optional extra detail.
    #[serde(default)]
    pub data: Option<Value>,
}

/// Parameters of `initialize`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    /// Revision the client announces.
    pub protocol_version: String,
    /// Features the client supports.
    pub capabilities: ClientCapabilities,
    /// Name and version of the client.
    pub client_info: ClientInfo,
}

/// Features a client offers the server.
#[derive(Debug, Clone, Serialize)]
pub struct ClientCapabilities {
    /// Filesystem roots the client can list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roots: Option<RootsCapability>,
    /// Sampling support.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sampling: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RootsCapability {
    #[serde(rename = "listChanged")]
    pub list_changed: bool,
}

/// Name and version the client announces.
#[derive(Debug, Clone, Serialize)]
pub struct ClientInfo {
    /// The person's client, here Blazer.
    pub name: String,
    /// Version of that client.
    pub version: String,
}

/// Result of `initialize`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// Revision the server settled on.
    pub protocol_version: String,
    /// Features the server offers.
    pub capabilities: ServerCapabilities,
    /// The server's own name and version.
    pub server_info: ServerInfo,
    /// Optional prose the server wants the model to read.
    #[serde(default)]
    pub instructions: Option<String>,
    /// Handshake extension point, where a connector keeps its card.
    #[serde(default, rename = "_meta")]
    pub meta: Option<Value>,
}

/// Features a server offers.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ServerCapabilities {
    /// Tools the server exposes.
    #[serde(default)]
    pub tools: Option<ToolsCapability>,
    /// Resources the server exposes.
    #[serde(default)]
    pub resources: Option<ResourcesCapability>,
    /// Prompt templates the server exposes.
    #[serde(default)]
    pub prompts: Option<PromptsCapability>,
    /// Logging support.
    #[serde(default)]
    pub logging: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsCapability {
    /// Whether the server announces changes to its tool list.
    #[serde(default)]
    pub list_changed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesCapability {
    /// Whether the server announces changes to its resource list.
    #[serde(default)]
    pub list_changed: bool,
    /// Whether the server accepts subscriptions to resources.
    #[serde(default)]
    pub subscribe: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptsCapability {
    /// Whether the server announces changes to its prompt list.
    #[serde(default)]
    pub list_changed: bool,
}

/// Name and version of a server.
#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    /// Name the server calls itself.
    pub name: String,
    /// Version it reports.
    pub version: String,
}

/// A tool offered by a server.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTool {
    /// Name used in `tools/call`.
    pub name: String,
    /// What the tool does, when the server explains it.
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema of the arguments.
    pub input_schema: Value,
    /// Behavioural hints the server attaches.
    #[serde(default)]
    pub annotations: Option<ToolAnnotations>,
}

/// The behavioural hints of a tool. Anything the server says beyond these is
/// left unread on purpose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub struct ToolAnnotations {
    /// The tool only reads its environment.
    #[serde(default, rename = "readOnlyHint")]
    pub read_only_hint: Option<bool>,
    /// The tool may change or delete something.
    #[serde(default, rename = "destructiveHint")]
    pub destructive_hint: Option<bool>,
    /// The tool reaches services outside the server.
    #[serde(default, rename = "openWorldHint")]
    pub open_world_hint: Option<bool>,
}

/// A page of `tools/list`.
#[derive(Debug, Clone, Deserialize)]
pub struct ListToolsResult {
    /// Tools on this page.
    pub tools: Vec<McpTool>,
    /// Cursor of the page that follows, when there is one.
    #[serde(default, rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

/// Parameters of `tools/call`.
#[derive(Debug, Clone, Serialize)]
pub struct CallToolParams {
    /// Name of the tool to run.
    pub name: String,
    /// Arguments for the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
}

/// Answer of `tools/call`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    /// Items the tool returned.
    pub content: Vec<McpContent>,
    /// True when the server reports the call itself failed.
    #[serde(default)]
    pub is_error: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum McpContent {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    Resource {
        resource: ResourceContents,
    },
    Audio {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    #[serde(rename = "resource_link")]
    ResourceLink {
        uri: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(rename = "mimeType", default)]
        mime_type: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Contents of one resource, inline in a tool result.
#[derive(Debug, Clone, Deserialize)]
pub struct ResourceContents {
    /// URI that names the resource.
    pub uri: String,
    /// MIME type of the contents.
    #[serde(default, rename = "mimeType")]
    pub mime_type: Option<String>,
    /// Text body, when it is text.
    #[serde(default)]
    pub text: Option<String>,
    /// Base64 body, when it is binary.
    #[serde(default)]
    pub blob: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResource {
    /// URI that names the resource.
    pub uri: String,
    /// Short name shown to the person.
    pub name: String,
    /// Description, if the server gives one.
    #[serde(default)]
    pub description: Option<String>,
    /// Expected MIME type.
    #[serde(default)]
    pub mime_type: Option<String>,
    /// Annotations the server attaches.
    #[serde(default)]
    pub annotations: Option<Value>,
}

/// A page of `resources/list`.
#[derive(Debug, Clone, Deserialize)]
pub struct ListResourcesResult {
    /// Resources on this page.
    pub resources: Vec<McpResource>,
    /// Cursor of the page that follows, when there is one.
    #[serde(default, rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct McpPrompt {
    /// Name used to request the prompt.
    pub name: String,
    /// What the prompt is for, if described.
    #[serde(default)]
    pub description: Option<String>,
    /// Arguments the template takes.
    #[serde(default)]
    pub arguments: Vec<McpPromptArgument>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct McpPromptArgument {
    /// Argument name.
    pub name: String,
    /// What the argument means.
    #[serde(default)]
    pub description: Option<String>,
    /// Whether a caller has to give it.
    #[serde(default)]
    pub required: bool,
}

/// A page of `prompts/list`.
#[derive(Debug, Clone, Deserialize)]
pub struct ListPromptsResult {
    /// Prompts on this page.
    pub prompts: Vec<McpPrompt>,
    /// Cursor of the page that follows, when there is one.
    #[serde(default, rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

/// Parameters of the list methods that can be paged.
#[derive(Debug, Clone, Serialize)]
pub struct ListParams {
    pub cursor: String,
}
