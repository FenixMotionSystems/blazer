use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::sync::mpsc;

use crate::protocol::{HostMessage, AgentMessage};
use crate::tools::{ToolExecutor, ToolExecution, ToolStatus};

/// Core agent that manages conversation state and tool execution
pub struct Agent {
    state: AgentState,
    tool_executor: ToolExecutor,
    event_tx: mpsc::Sender<AgentMessage>,
}

/// Current state of the agent
#[derive(Debug, Clone, PartialEq)]
pub enum AgentState {
    Idle,
    Processing,
    AwaitingToolApproval { tool_id: String },
    ExecutingTool { tool_id: String },
    Error { message: String },
}

/// Configuration for agent behavior
#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub max_iterations: usize,
    pub tool_timeout_seconds: u64,
    pub auto_approve_read_only: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_iterations: 50,
            tool_timeout_seconds: 30,
            auto_approve_read_only: true,
        }
    }
}

/// Events that can occur during agent execution
#[derive(Debug, Clone)]
pub enum AgentEvent {
    StateChanged(AgentState),
    ToolExecutionStarted(ToolExecution),
    ToolExecutionCompleted { tool_id: String, result: ToolResult },
    ToolApprovalRequested { tool_id: String, tool_name: String },
    MessageGenerated(String),
    Error(String),
}

/// Result of a tool execution
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

impl Agent {
    pub fn new(
        config: AgentConfig,
        event_tx: mpsc::Sender<AgentMessage>,
    ) -> Self {
        Self {
            state: AgentState::Idle,
            tool_executor: ToolExecutor::new(config.tool_timeout_seconds),
            event_tx,
        }
    }

    pub fn state(&self) -> &AgentState {
        &self.state
    }

    /// Process a message from the host
    pub async fn process_message(&mut self, message: HostMessage) -> anyhow::Result<()> {
        match message {
            HostMessage::UserInput { content, context } => {
                self.set_state(AgentState::Processing).await?;
                
                // TODO: Send to LLM and process response
                // For now, just echo back
                let response = format!("Received: {}", content);
                self.event_tx.send(AgentMessage::ResponseChunk(response)).await?;
                
                self.set_state(AgentState::Idle).await?;
            }
            HostMessage::ApproveTool { tool_id } => {
                self.tool_executor.approve_tool(&tool_id).await?;
            }
            HostMessage::RejectTool { tool_id } => {
                self.tool_executor.reject_tool(&tool_id).await?;
            }
            HostMessage::Cancel => {
                self.tool_executor.cancel_all().await?;
                self.set_state(AgentState::Idle).await?;
            }
            HostMessage::Configure { config } => {
                // Update configuration
            }
        }
        
        Ok(())
    }

    async fn set_state(&mut self, new_state: AgentState) -> anyhow::Result<()> {
        self.state = new_state.clone();
        self.event_tx.send(AgentMessage::StateChanged { state: format!("{:?}", new_state) }).await?;
        Ok(())
    }
}

/// Builder for creating agents with custom configuration
pub struct AgentBuilder {
    config: AgentConfig,
}

impl AgentBuilder {
    pub fn new() -> Self {
        Self {
            config: AgentConfig::default(),
        }
    }

    pub fn with_max_iterations(mut self, max: usize) -> Self {
        self.config.max_iterations = max;
        self
    }

    pub fn with_tool_timeout(mut self, seconds: u64) -> Self {
        self.config.tool_timeout_seconds = seconds;
        self
    }

    pub fn with_auto_approve_read_only(mut self, auto_approve: bool) -> Self {
        self.config.auto_approve_read_only = auto_approve;
        self
    }

    pub fn build(self, event_tx: mpsc::Sender<AgentMessage>) -> Agent {
        Agent::new(self.config, event_tx)
    }
}

impl Default for AgentBuilder {
    fn default() -> Self {
        Self::new()
    }
}
