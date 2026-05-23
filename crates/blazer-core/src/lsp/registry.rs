use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::lsp::{client::LspClient, Language};

// =============================================================================
// Global singleton registry
// =============================================================================

static REGISTRY: OnceLock<Mutex<LspRegistry>> = OnceLock::new();

pub fn global_registry() -> &'static Mutex<LspRegistry> {
    REGISTRY.get_or_init(|| Mutex::new(LspRegistry::new(5)))
}

/// Return an LspClient for `(workspace_root, language)`, spawning if needed.
/// Returns None if the LSP binary is not in PATH.
pub fn get_or_spawn(workspace_root: &Path, lang: &Language) -> Option<Arc<LspClient>> {
    let mut reg = global_registry().lock().unwrap();
    reg.get_or_spawn_inner(workspace_root, lang)
}

// =============================================================================
// LspRegistry — LRU VecDeque of active servers
// =============================================================================

pub struct RegistryEntry {
    pub key: (PathBuf, Language),
    pub client: Arc<LspClient>,
}

pub struct LspRegistry {
    pub servers: VecDeque<RegistryEntry>,
    pub max_servers: usize,
}

impl LspRegistry {
    fn new(max_servers: usize) -> Self {
        Self {
            servers: VecDeque::new(),
            max_servers,
        }
    }

    fn get_or_spawn_inner(
        &mut self,
        workspace_root: &Path,
        lang: &Language,
    ) -> Option<Arc<LspClient>> {
        let key = (workspace_root.to_path_buf(), lang.clone());

        // Check cache first — no PATH lookup needed on hit
        if let Some(pos) = self.servers.iter().position(|e| e.key == key) {
            let entry = self.servers.remove(pos).unwrap();
            let client = Arc::clone(&entry.client);
            self.servers.push_back(entry);
            return Some(client);
        }

        // Only check PATH availability on a cache miss
        let (binary, args) = lang.server_command()?;

        // Evict LRU if at capacity
        self.evict_if_needed();

        // Spawn new server
        match LspClient::spawn(binary, args, workspace_root) {
            Ok(client) => {
                self.servers.push_back(RegistryEntry {
                    key,
                    client: Arc::clone(&client),
                });
                Some(client)
            }
            Err(e) => {
                tracing::warn!(binary, ?e, "failed to spawn LSP server");
                None
            }
        }
    }

    pub fn evict_if_needed(&mut self) {
        while self.servers.len() >= self.max_servers {
            if let Some(evicted) = self.servers.pop_front() {
                tracing::debug!(lang = evicted.key.1.as_str(), "evicting LSP server (LRU)");
                evicted.client.shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_oldest_when_at_capacity() {
        // Test the LRU logic by directly manipulating the VecDeque
        // without spawning real LSP processes.
        let mut servers: VecDeque<(PathBuf, Language)> = VecDeque::new();
        let max = 2;

        servers.push_back((PathBuf::from("/ws"), Language::Rust));
        servers.push_back((PathBuf::from("/ws"), Language::TypeScript));
        assert_eq!(servers.len(), 2);

        // Simulate eviction: pop front when at capacity
        while servers.len() >= max {
            servers.pop_front();
        }
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].1, Language::TypeScript);
    }

    #[test]
    fn registry_entry_key_equality() {
        let key1 = (PathBuf::from("/ws"), Language::Rust);
        let key2 = (PathBuf::from("/ws"), Language::Rust);
        let key3 = (PathBuf::from("/ws"), Language::TypeScript);
        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
    }
}
