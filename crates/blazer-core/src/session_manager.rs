use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};
use tokio_util::sync::CancellationToken;

use crate::protocol::HostMessage;

pub struct AgentHandle {
    pub injection_tx: mpsc::UnboundedSender<String>,
    pub cancel: CancellationToken,
    pub session_id: String,
    pub host_tx: Option<mpsc::UnboundedSender<HostMessage>>,
    /// If true, the client that owns this session executes tools locally.
    /// The server forwards ToolRequest to the client instead of running server-side.
    pub client_executes_tools: bool,
    /// Channel to send a forwarded ToolRequest JSON string to the WS writer task.
    /// Set when client_executes_tools is true; None otherwise.
    pub forward_tool_tx: Option<mpsc::UnboundedSender<String>>,
    /// (provider_id, model) this agent was built with — to detect when a new
    /// request needs a rebuild.
    pub built_with: (String, String),
}

/// Decide whether a live session agent must be rebuilt because the requested
/// (provider, model) differs from the one it was built with. Pure — unit-tested.
pub fn should_rebuild_agent(current: (&str, &str), requested: (&str, &str)) -> bool {
    current != requested
}

pub struct SessionManager {
    sessions: Arc<Mutex<std::collections::HashMap<String, Arc<AgentHandle>>>>,
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    pub async fn insert(&self, handle: AgentHandle) {
        let id = handle.session_id.clone();
        self.sessions.lock().await.insert(id, Arc::new(handle));
    }

    pub async fn get(&self, session_id: &str) -> Option<Arc<AgentHandle>> {
        self.sessions.lock().await.get(session_id).cloned()
    }

    pub async fn remove(&self, session_id: &str) {
        self.sessions.lock().await.remove(session_id);
    }

    pub async fn active_ids(&self) -> Vec<String> {
        self.sessions.lock().await.keys().cloned().collect()
    }

    pub async fn cancel_all(&self) {
        let ids: Vec<String> = self.active_ids().await;
        for id in &ids {
            if let Some(handle) = self.get(id).await {
                handle.cancel.cancel();
            }
        }
    }
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::should_rebuild_agent;

    #[test]
    fn rebuild_when_provider_changes() {
        assert!(should_rebuild_agent(
            ("local", "qwen3.6-35b"),
            ("xiaomi-token-plan-ams", "qwen3.6-35b")
        ));
    }

    #[test]
    fn rebuild_when_model_changes() {
        assert!(should_rebuild_agent(
            ("xiaomi", "mimo-v2.5"),
            ("xiaomi", "mimo-v2.5-pro")
        ));
    }

    #[test]
    fn no_rebuild_when_same() {
        assert!(!should_rebuild_agent(
            ("xiaomi", "mimo-v2.5"),
            ("xiaomi", "mimo-v2.5")
        ));
    }
}
