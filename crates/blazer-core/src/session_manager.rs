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
    /// (provider_id, model, context_window) this agent was built with — to
    /// detect when a new request needs a rebuild.
    pub built_with: (String, String, usize),
    /// Messages sent mid-turn that may still be edited or withdrawn; the
    /// agent built for this turn reads the same box.
    pub injection_box: Arc<crate::injection_box::InjectionBox>,
}

/// Decide whether a live session agent must be rebuilt because the requested
/// (provider, model, context_window) differs from the one it was built with.
/// Pure — unit-tested.
pub fn should_rebuild_agent(current: (&str, &str, usize), requested: (&str, &str, usize)) -> bool {
    current != requested
}

/// Whether this handle belongs to a turn that is still running.
///
/// The handle is removed once a turn's event loop reaches a terminal state, so
/// a handle that is still registered and not cancelled means work is in flight.
/// A message arriving for such a session is a steer, not a second conversation:
/// starting another agent would leave two of them appending to the same
/// transcript and streaming to the same socket.
///
/// Deliberately server-side. The web makes the same call from `isGenerating`,
/// but that resets on a reload, a second tab or a dropped socket while the
/// agent keeps running — so it cannot be the thing the invariant rests on.
pub fn is_agent_live(handle: &AgentHandle) -> bool {
    !handle.cancel.is_cancelled() && !handle.injection_tx.is_closed()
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

    /// Register `handle`, returning the one it displaced, if any.
    ///
    /// Displacing a handle drops its `host_tx`, and an agent still streaming on
    /// the other end reads that closed channel as "no host left". Handing the
    /// old handle back keeps that consequence in the caller's hands instead of
    /// letting a re-registration quietly disturb its own live generation.
    pub async fn insert(&self, handle: AgentHandle) -> Option<Arc<AgentHandle>> {
        let id = handle.session_id.clone();
        self.sessions.lock().await.insert(id, Arc::new(handle))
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

    /// Cancel one session's in-flight generation, if any is running. Used by
    /// session deletion so an orphaned agent loop doesn't keep streaming
    /// updates (and re-inserting a client-side "ghost" entry) for a session
    /// whose directory was just removed. Returns whether a handle was found.
    pub async fn cancel(&self, session_id: &str) -> bool {
        if let Some(handle) = self.get(session_id).await {
            handle.cancel.cancel();
            true
        } else {
            false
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
    use super::{should_rebuild_agent, AgentHandle, SessionManager};
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    fn test_handle(session_id: &str) -> AgentHandle {
        let (injection_tx, _rx) = mpsc::unbounded_channel();
        AgentHandle {
            injection_tx,
            cancel: CancellationToken::new(),
            session_id: session_id.to_string(),
            host_tx: None,
            client_executes_tools: false,
            forward_tool_tx: None,
            built_with: (String::new(), String::new(), 0),
            injection_box: Default::default(),
        }
    }

    /// Like `test_handle`, but hands back the injection receiver so the caller
    /// decides when the agent "goes away" — `test_handle` drops it immediately,
    /// which closes the channel.
    fn live_handle(session_id: &str) -> (AgentHandle, mpsc::UnboundedReceiver<String>) {
        let (injection_tx, rx) = mpsc::unbounded_channel();
        (
            AgentHandle {
                injection_tx,
                cancel: CancellationToken::new(),
                session_id: session_id.to_string(),
                host_tx: None,
                client_executes_tools: false,
                forward_tool_tx: None,
                built_with: (String::new(), String::new(), 0),
                injection_box: Default::default(),
            },
            rx,
        )
    }

    // Regression: a turn arriving for a session that already had a running agent
    // built a SECOND agent instead of steering the first, leaving both appending
    // to the same transcript and streaming to the same socket. The web avoids it
    // client-side via `isGenerating`, but that resets on a reload or a second
    // tab while the agent keeps running, so the decision has to be made here.
    #[test]
    fn a_running_turn_is_recognised_so_a_message_steers_instead_of_forking() {
        let (handle, _rx) = live_handle("sess-live");
        assert!(super::is_agent_live(&handle));

        // Stopped by the user: the next message legitimately starts a new turn.
        let (cancelled, _rx2) = live_handle("sess-cancelled");
        cancelled.cancel.cancel();
        assert!(!super::is_agent_live(&cancelled));

        // Finished on its own — the receiver is gone, so there is nobody to
        // steer and injecting would silently swallow the user's message.
        let (finished, rx3) = live_handle("sess-finished");
        drop(rx3);
        assert!(!super::is_agent_live(&finished));
    }

    // Regression: deleting a session mid-generation left its agent loop
    // orphaned (still streaming updates for a directory that no longer
    // exists), which resurrected a client-side "ghost" entry via
    // setChatSessionMetadata's upsert. Deletion must cancel first.
    #[tokio::test]
    async fn cancel_stops_the_matching_session_and_reports_found() {
        let manager = SessionManager::new();
        let handle = test_handle("sess-a");
        let token = handle.cancel.clone();
        manager.insert(handle).await;

        assert!(!token.is_cancelled());
        let found = manager.cancel("sess-a").await;
        assert!(found, "cancel() must report finding the live session");
        assert!(
            token.is_cancelled(),
            "the session's own token must be cancelled"
        );
    }

    #[tokio::test]
    async fn cancel_on_unknown_session_reports_not_found_without_panicking() {
        let manager = SessionManager::new();
        let found = manager.cancel("does-not-exist").await;
        assert!(!found);
    }

    #[test]
    fn rebuild_when_provider_changes() {
        assert!(should_rebuild_agent(
            ("local", "qwen3.6-35b", 100_000),
            ("xiaomi-token-plan-ams", "qwen3.6-35b", 100_000)
        ));
    }

    #[test]
    fn rebuild_when_model_changes() {
        assert!(should_rebuild_agent(
            ("xiaomi", "mimo-v2.5", 100_000),
            ("xiaomi", "mimo-v2.5-pro", 100_000)
        ));
    }

    #[test]
    fn no_rebuild_when_same() {
        assert!(!should_rebuild_agent(
            ("xiaomi", "mimo-v2.5", 100_000),
            ("xiaomi", "mimo-v2.5", 100_000)
        ));
    }

    #[test]
    fn rebuild_when_context_window_changes() {
        assert!(should_rebuild_agent(
            ("xiaomi", "mimo-v2.5", 1_000_000),
            ("xiaomi", "mimo-v2.5", 16_000)
        ));
    }

    #[test]
    fn no_rebuild_when_context_window_same() {
        assert!(!should_rebuild_agent(
            ("xiaomi", "mimo-v2.5", 16_000),
            ("xiaomi", "mimo-v2.5", 16_000)
        ));
    }
}
