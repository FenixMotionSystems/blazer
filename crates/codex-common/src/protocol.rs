use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::prompting::{ClientSurface, PromptWorkload};

/// Messages sent from client (web UI / TUI) to server
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    // Session management
    CreateSession {
        name: String,
        mode: String,
    },
    LoadSession {
        id: String,
    },
    ListSessions,
    UpdateSessionMetadata {
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        preview: Option<String>,
    },
    DeleteSession {
        id: String,
    },

    // Chat — web UI sends { "type": "message", "content": "...", "session_id": "...", "attachments": [] }
    Message {
        content: String,
        session_id: Option<String>,
        #[serde(default)]
        attachments: Vec<String>,
        #[serde(default)]
        surface: Option<ClientSurface>,
        #[serde(default)]
        workload: Option<PromptWorkload>,
    },

    // Commands (/mode, /clear, etc)
    Command {
        cmd: String,
        args: Vec<String>,
    },

    // Control
    StopGeneration,
    ApproveToolExecution {
        id: String,
    },
    RejectToolExecution {
        id: String,
    },

    // Heartbeat
    Ping,
}

/// Messages sent from server to client (web UI / TUI)
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    // Connection
    Connected {
        server_version: String,
    },
    Pong,

    // Session
    SessionCreated {
        session: Session,
    },
    SessionLoaded {
        session: Session,
        messages: Vec<ChatMessage>,
    },
    SessionList {
        sessions: Vec<Session>,
    },
    SessionUpdated {
        session: Session,
    },
    SessionDeleted {
        id: String,
    },

    // Streaming response — { "type": "chunk", "content": "..." }
    Chunk {
        content: String,
    },

    // Thinking / reasoning — { "type": "thinking", "content": "..." }
    Thinking {
        content: String,
    },

    // Server notifies about tool being executed — { "type": "tool_request", "id": "...", "name": "ReadFile", "args": {...}, "requires_approval": true }
    ToolRequest {
        id: String,
        name: String,
        args: serde_json::Value,
        requires_approval: bool,
    },

    // Tool execution result — { "type": "tool_result", "id": "...", "output": "..." }
    ToolResult {
        id: String,
        output: String,
    },

    // Tool progress update
    ToolProgress {
        id: String,
        percent: u8,
        message: String,
    },

    // Generation complete — { "type": "done", "tokens_used": 123, "duration_ms": 456, "tokens_per_sec": 7.8 }
    Done {
        tokens_used: usize,
        duration_ms: u64,
        tokens_per_sec: f32,
    },

    // Mode changed
    ModeChanged {
        mode: String,
    },

    // Error — { "type": "error", "message": "..." }
    Error {
        message: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub preview: Option<String>,
    pub mode: String,
    pub workspace: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub message_count: usize,
    #[serde(default)]
    pub ephemeral: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: MessageRole,
    pub content: String,
    pub thinking: Option<String>,
    pub tools: Vec<ToolExecution>,
    pub timestamp: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecution {
    pub id: String,
    pub tool_name: String,
    pub args: serde_json::Value,
    pub status: ToolStatus,
    pub result: Option<ToolExecutionResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    AwaitingApproval,
    Running { percent: u8, elapsed_ms: u64 },
    Success { duration_ms: u64 },
    Error { message: String },
    Rejected,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
    pub metadata: ToolMetadata,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolMetadata {
    pub duration_ms: u64,
    pub bytes_read: Option<usize>,
    pub bytes_written: Option<usize>,
    pub files_affected: Vec<String>,
}

impl Session {
    pub fn new(name: String, mode: String, workspace: String) -> Self {
        let now = chrono::Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            name,
            preview: None,
            mode,
            workspace,
            created_at: now,
            updated_at: now,
            message_count: 0,
            ephemeral: false,
        }
    }
}

impl ChatMessage {
    pub fn new_user(content: String) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            role: MessageRole::User,
            content,
            thinking: None,
            tools: Vec::new(),
            timestamp: chrono::Utc::now(),
        }
    }

    pub fn new_assistant(content: String) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            role: MessageRole::Assistant,
            content,
            thinking: None,
            tools: Vec::new(),
            timestamp: chrono::Utc::now(),
        }
    }
}
