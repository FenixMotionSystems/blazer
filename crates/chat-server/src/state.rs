use crate::config::Config;
use crate::session_store::SessionStore;
use blazer_common::llm::LlmProvider;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{broadcast, RwLock};
use tokio_util::sync::CancellationToken;

// =============================================================================
// WebSocket Events (server → client via WS)
// =============================================================================

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
    TokenChunk {
        session_id: String,
        content: String,
    },
    ThinkingChunk {
        session_id: String,
        content: String,
    },
    MessageComplete {
        session_id: String,
        message_id: String,
        tokens_used: usize,
        duration_ms: u64,
        tokens_per_sec: f32,
    },
    Error {
        message: String,
    },
    DispatchStatus {
        task_id: String,
        status: String,
        detail: Option<String>,
    },
    Pong,
}

// =============================================================================
// Dispatch Task (remote blazer work)
// =============================================================================

#[derive(Clone, Debug, Serialize)]
pub struct DispatchTask {
    pub task_id: String,
    pub status: DispatchStatus,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub description: String,
    pub branch: Option<String>,
    pub pr_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchStatus {
    Queued,
    Running,
    Completed,
    Failed { error: String },
}

// =============================================================================
// App State (shared across all handlers)
// =============================================================================

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub llm: Arc<dyn LlmProvider>,
    pub sessions: Arc<SessionStore>,
    /// Per-session broadcast channels for streaming to WS clients.
    pub session_channels: Arc<RwLock<HashMap<String, broadcast::Sender<WsEvent>>>>,
    /// Active generation tasks — cancellable via StopGeneration.
    pub active_generations: Arc<RwLock<HashMap<String, CancellationToken>>>,
    /// Remote dispatch task statuses.
    pub dispatch_tasks: Arc<RwLock<HashMap<String, DispatchTask>>>,
}

impl AppState {
    /// Get or create a broadcast channel for a session.
    pub async fn session_sender(&self, session_id: &str) -> broadcast::Sender<WsEvent> {
        let channels = self.session_channels.read().await;
        if let Some(tx) = channels.get(session_id) {
            return tx.clone();
        }
        drop(channels);

        let mut channels = self.session_channels.write().await;
        let (tx, _rx) = broadcast::channel(256);
        channels.insert(session_id.to_string(), tx.clone());
        tx
    }
}
