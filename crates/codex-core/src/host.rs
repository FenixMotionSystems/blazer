//! Host trait for agent-frontend communication
//!
//! The agent core is renderer-agnostic. Each frontend (TUI, Tauri, VS Code)
//! implements this trait to receive events and provide responses.

use crate::diff::DiffResult;
use crate::tools::{ToolType, ToolExecutionResult};
use std::path::PathBuf;
use serde::{Serialize, Deserialize};

/// Events emitted by the agent to the host
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AgentEvent {
    /// Thinking process update (can be shown collapsed)
    Thinking(String),

    /// Response text chunk (streaming)
    ResponseChunk(String),

    /// Tool execution requested
    ToolRequested {
        id: String,
        tool: ToolType,
        args: serde_json::Value,
        /// If true, host should show approval UI
        needs_approval: bool,
    },

    /// Tool started executing
    ToolStarted { id: String },

    /// Tool completed
    ToolCompleted {
        id: String,
        result: ToolExecutionResult,
    },

    /// Diff proposed for a file (host decides how to render)
    DiffProposed {
        file_path: PathBuf,
        diff: DiffResult,
        /// Callback ID for accept/reject
        proposal_id: String,
    },

    /// Agent finished processing
    Complete,

    /// Error occurred
    Error(String),
}

/// Commands from host to agent
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HostCommand {
    /// User sent a message
    UserMessage {
        content: String,
        /// Files explicitly mentioned (@file)
        mentions: Vec<PathBuf>,
    },

    /// User approved/rejected a tool
    ToolApproval {
        id: String,
        approved: bool,
    },

    /// User accepted/rejected a diff proposal
    DiffDecision {
        proposal_id: String,
        accepted: bool,
    },

    /// Context update from editor
    ContextUpdate {
        file_path: PathBuf,
        content: String,
        cursor_line: Option<usize>,
        selection: Option<(usize, usize)>,
    },

    /// Cancel current operation
    Cancel,
}
