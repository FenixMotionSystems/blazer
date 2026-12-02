//! The MCP servers a project brings with it.
//!
//! Lote 4 of the 01-12 connectors design, task 4. The server's `mcp.json` is
//! the server's, and every session sees it. A repository may also carry its own
//! `.mcp.json` (the cross-tool standard: Claude Code, Codex, Kimi) or
//! `.blazer/mcp.json`: those are that project's, and a chat working anywhere
//! else must not see them, because they run that project's commands.
//!
//! One manager per project, built the first time a session works there. A
//! project that brings nothing costs nothing: no manager, no process.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use blazer_mcp::{McpConnectionManager, McpLimits};
use tokio::sync::RwLock;

#[derive(Default)]
pub(crate) struct ProjectMcpManagers {
    by_root: RwLock<HashMap<PathBuf, Arc<McpConnectionManager>>>,
}

impl ProjectMcpManagers {
    /// What this project adds to the server's own set, as a manager of its own.
    /// `None` when the project adds nothing.
    pub(crate) async fn for_project(&self, root: &Path) -> Option<Arc<McpConnectionManager>> {
        if let Some(known) = self.by_root.read().await.get(root).cloned() {
            return Some(known);
        }
        let (config, origins) = blazer_mcp::McpConfig::load_project_only(root);
        if config.mcp_servers.is_empty() {
            return None;
        }
        let manager = Arc::new(McpConnectionManager::with_limits_and_origins(
            config.mcp_servers,
            origins,
            McpLimits::default(),
        ));
        // Connecting happens behind the scenes: a turn never waits for a
        // project's server, however slow or broken it is.
        let connecting = manager.clone();
        tokio::spawn(async move {
            let _ = connecting.connect_all().await;
        });
        self.by_root
            .write()
            .await
            .insert(root.to_path_buf(), manager.clone());
        Some(manager)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_with(server: &str) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(
            dir.path().join(".mcp.json"),
            format!(r#"{{"mcpServers":{{"{server}":{{"command":"true"}}}}}}"#),
        )
        .unwrap();
        dir
    }

    // Design of 01-12, lote 4 task 4: a repo's `.mcp.json` adds its server to
    // the sessions of that project, and to no other.
    #[tokio::test]
    async fn a_projects_mcp_json_adds_its_server_only_in_that_project() {
        let managers = ProjectMcpManagers::default();
        let mine = project_with("kicad");
        let other = project_with("correo");

        let here = managers
            .for_project(mine.path())
            .await
            .expect("the project brings a server");
        assert_eq!(here.server_names(), vec!["kicad"]);
        assert_eq!(
            here.origin_of("kicad"),
            blazer_mcp::McpOrigin::Project,
            "the single list says a project brought it"
        );

        let there = managers.for_project(other.path()).await.unwrap();
        assert_eq!(there.server_names(), vec!["correo"]);

        // One manager per project: the second look is the same one, not a
        // second copy of the process.
        let again = managers.for_project(mine.path()).await.unwrap();
        assert!(Arc::ptr_eq(&here, &again));

        // A project with no file of its own brings nothing and costs nothing.
        let empty = tempfile::TempDir::new().unwrap();
        assert!(managers.for_project(empty.path()).await.is_none());
    }
}
