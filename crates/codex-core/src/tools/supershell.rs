use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

// =============================================================================
// ExecEntry — tracks each command sent to the shell
// =============================================================================

#[derive(Clone, Debug)]
pub struct ExecEntry {
    pub number: usize,
    pub line: usize,   // 0-indexed line in log where this execution starts
    pub command: String,
    pub timestamp: DateTime<Utc>,
}

// =============================================================================
// SuperShellEvent — broadcast to TUI / ScalePad
// =============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperShellEvent {
    StdinBlocking {
        shell_id: String,
        prompt_hint: String,
    },
    Exited {
        shell_id: String,
        exit_code: i32,
    },
}

// =============================================================================
// SuperShellHandle — cloneable registry entry
// =============================================================================

/// Cloneable handle stored in the registry. All shared state is Arc-wrapped.
#[derive(Clone)]
pub struct SuperShellHandle {
    pub id: String,
    pub name: Option<String>,
    pub log_path: PathBuf,
    pub started_at: DateTime<Utc>,
    /// Ordered list of commands sent to this shell
    pub exec_index: Arc<Mutex<Vec<ExecEntry>>>,
    /// Set when blocking detector fires; cleared when SuperShellWrite is called
    pub waiting_for_input: Arc<AtomicBool>,
    /// Write end of the PTY master
    #[allow(dead_code)]
    pub(crate) stdin_writer: Arc<Mutex<Box<dyn Write + Send>>>,
    /// Keep PTY master alive — prevents slave EOF
    pub(crate) _master: Arc<Mutex<Box<dyn portable_pty::MasterPty + Send>>>,
}

// =============================================================================
// SuperShellRegistry — global singleton
// =============================================================================

pub struct SuperShellRegistry {
    shells: Mutex<HashMap<String, SuperShellHandle>>,
    /// Broadcast channel — TUI and ScalePad subscribe to receive SuperShellEvents
    event_tx: tokio::sync::broadcast::Sender<SuperShellEvent>,
}

impl SuperShellRegistry {
    pub fn new() -> Self {
        let (event_tx, _) = tokio::sync::broadcast::channel(64);
        Self {
            shells: Mutex::new(HashMap::new()),
            event_tx,
        }
    }

    pub fn insert(&self, handle: SuperShellHandle) {
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(handle.id.clone(), handle);
    }

    pub fn get(&self, id: &str) -> Option<SuperShellHandle> {
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    pub fn remove(&self, id: &str) {
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    pub fn list(&self) -> Vec<SuperShellHandle> {
        self.shells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Subscribe to shell lifecycle events (StdinBlocking, Exited).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<SuperShellEvent> {
        self.event_tx.subscribe()
    }

    pub(crate) fn broadcast(&self, event: SuperShellEvent) {
        let _ = self.event_tx.send(event);
    }
}

static GLOBAL_SHELL_REGISTRY: OnceLock<SuperShellRegistry> = OnceLock::new();

pub fn global_shell_registry() -> &'static SuperShellRegistry {
    GLOBAL_SHELL_REGISTRY.get_or_init(SuperShellRegistry::new)
}

// Tests at bottom of file (added in Step 2)
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_empty_state() {
        let reg = SuperShellRegistry::new();
        assert!(reg.get("nonexistent").is_none());
        assert_eq!(reg.list().len(), 0);
    }

    #[test]
    fn exec_entry_index_tracks_commands() {
        let index: Arc<Mutex<Vec<ExecEntry>>> = Arc::new(Mutex::new(Vec::new()));
        let entry = ExecEntry {
            number: 1,
            line: 0,
            command: "ls -la".to_string(),
            timestamp: chrono::Utc::now(),
        };
        index.lock().unwrap().push(entry.clone());
        let locked = index.lock().unwrap();
        assert_eq!(locked.len(), 1);
        assert_eq!(locked[0].command, "ls -la");
    }

    #[test]
    fn supershell_event_serializes() {
        let ev = SuperShellEvent::StdinBlocking {
            shell_id: "abc".into(),
            prompt_hint: "[sudo] password: ".into(),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("stdin_blocking"), "json: {json}");
    }
}
