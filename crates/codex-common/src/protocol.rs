use serde::{Deserialize, Serialize};
use uuid::Uuid;
use crate::tools::ToolType;

/// Messages sent from client to server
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
    
    // Chat
    SendMessage {
        content: String,
        mentions: Vec<String>, // @file mentions
    },
    
    // Tool execution results (client executes tools locally)
    ToolResult {
        id: String,
        result: ToolExecutionResult,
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

/// Messages sent from server to client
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
    
    // Streaming response
    TokenChunk {
        content: String,
    },
    ThinkingChunk {
        content: String,
    },
    
    // Server requests client to execute a tool
    RequestToolExecution {
        id: String,
        tool: ToolType,
        args: serde_json::Value,
        requires_approval: bool,
    },
    
    // Tool progress updates
    ToolProgress {
        id: String,
        percent: u8,
        message: String,
    },
    
    // Generation complete
    MessageComplete {
        tokens_used: usize,
        duration_ms: u64,
        tokens_per_sec: f32,
    },
    
    // Mode changed
    ModeChanged {
        mode: String,
    },
    
    // Errors
    Error {
        message: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub mode: String,
    pub workspace: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub message_count: usize,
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
    pub tool: ToolType,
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
            mode,
            workspace,
            created_at: now,
            updated_at: now,
            message_count: 0,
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
