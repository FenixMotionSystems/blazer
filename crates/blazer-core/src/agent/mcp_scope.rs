//! One agent's slice of the MCP connectors: the `mcp` field of its profile.
//!
//! Design of 01-12, lote 4, task 5. A profile that names `mcp: ["kicad"]` sees
//! that connector and no other. The slice is an executor of its own so every
//! question gets the same answer — the prompt's guides, `tool_search`, the
//! turn's notice and a call — instead of each of them filtering its own way.
//!
//! A name outside the slice is refused here, not in the manager: the manager
//! serves every agent in the process, and its list is everybody's.

use std::sync::Arc;

use async_trait::async_trait;

use super::McpToolExecutor;
use crate::tools::search::McpToolEntry;

/// The connectors one profile names, in front of the executor that has them.
pub struct ScopedMcpExecutor {
    inner: Arc<dyn McpToolExecutor>,
    /// The names the profile lists, as written there.
    allowed: Vec<String>,
}

impl ScopedMcpExecutor {
    pub fn new(inner: Arc<dyn McpToolExecutor>, allowed: Vec<String>) -> Self {
        Self {
            inner,
            allowed: allowed
                .into_iter()
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect(),
        }
    }

    /// The names this agent may use, for a message that says which ones it has.
    pub fn allowed(&self) -> &[String] {
        &self.allowed
    }

    fn allows(&self, name: &str) -> bool {
        self.allowed.iter().any(|allowed| allowed == name)
    }
}

#[async_trait]
impl McpToolExecutor for ScopedMcpExecutor {
    async fn call_mcp_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> anyhow::Result<String> {
        if !self.allows(server_name) {
            return Err(anyhow::anyhow!(
                "MCP connector '{server_name}' is not one this agent's profile names. It may use {}.",
                self.allowed.join(", ")
            ));
        }
        self.inner
            .call_mcp_tool(server_name, tool_name, arguments)
            .await
    }

    fn live_mcp_tools(&self) -> Option<Vec<McpToolEntry>> {
        let tools = self.inner.live_mcp_tools()?;
        Some(
            tools
                .into_iter()
                .filter(|entry| self.allows(&entry.server_name))
                .collect(),
        )
    }

    fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
        let guides = self.inner.live_mcp_instructions()?;
        let scoped: Vec<(String, String)> = guides
            .into_iter()
            .filter(|(name, _)| self.allows(name))
            .collect();
        (!scoped.is_empty()).then_some(scoped)
    }

    fn foreground_limit(&self) -> Option<std::time::Duration> {
        self.inner.foreground_limit()
    }

    /// A name outside the slice is not this agent's, whichever side runs it:
    /// the composite must not hand it to the other estate either.
    fn knows_mcp_server(&self, name: &str) -> bool {
        self.allows(name) && self.inner.knows_mcp_server(name)
    }

    fn mcp_servers(&self) -> Option<Vec<super::McpServerSnapshot>> {
        let servers = self.inner.mcp_servers()?;
        Some(
            servers
                .into_iter()
                .filter(|server| self.allows(&server.name))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{McpServerSnapshot, McpServerState};
    use std::sync::Mutex;

    struct FakeEstate {
        servers: Vec<(String, Vec<String>, Option<String>)>,
        calls: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl McpToolExecutor for FakeEstate {
        async fn call_mcp_tool(
            &self,
            server_name: &str,
            tool_name: &str,
            _arguments: serde_json::Value,
        ) -> anyhow::Result<String> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("{server_name}/{tool_name}"));
            Ok(format!("{server_name} answered"))
        }

        fn live_mcp_tools(&self) -> Option<Vec<McpToolEntry>> {
            Some(
                self.servers
                    .iter()
                    .flat_map(|(name, tools, _)| {
                        tools.iter().map(move |tool| McpToolEntry {
                            server_name: name.clone(),
                            tool_name: tool.clone(),
                            description: format!("{tool} of {name}"),
                            input_schema: serde_json::json!({"type": "object"}),
                            annotations: Default::default(),
                        })
                    })
                    .collect(),
            )
        }

        fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
            let guides: Vec<(String, String)> = self
                .servers
                .iter()
                .filter_map(|(name, _, guide)| {
                    guide.clone().map(|guide| (name.clone(), guide))
                })
                .collect();
            (!guides.is_empty()).then_some(guides)
        }

        fn knows_mcp_server(&self, name: &str) -> bool {
            self.servers.iter().any(|(server, _, _)| server == name)
        }

        fn mcp_servers(&self) -> Option<Vec<McpServerSnapshot>> {
            Some(
                self.servers
                    .iter()
                    .map(|(name, tools, guide)| McpServerSnapshot {
                        name: name.clone(),
                        state: McpServerState::Up {
                            tools: tools.len(),
                        },
                        instructions: guide.clone(),
                        last_error: None,
                    })
                    .collect(),
            )
        }
    }

    fn estate() -> Arc<FakeEstate> {
        Arc::new(FakeEstate {
            servers: vec![
                (
                    "kicad".to_string(),
                    vec!["open_board".to_string()],
                    Some("Mira primero la versión.".to_string()),
                ),
                (
                    "correo".to_string(),
                    vec!["mail_read".to_string()],
                    Some("Busca la cuenta primero.".to_string()),
                ),
            ],
            calls: Mutex::new(Vec::new()),
        })
    }

    // Design of 01-12, lote 4 task 5: a profile that names `kicad` sees that
    // connector and no other, whichever way it is asked.
    #[tokio::test]
    async fn a_profile_sees_and_calls_only_the_connectors_it_names() {
        let inner = estate();
        let scoped = ScopedMcpExecutor::new(inner.clone(), vec!["kicad".to_string()]);

        let tools = scoped.live_mcp_tools().expect("a list");
        assert_eq!(tools.len(), 1, "{tools:?}");
        assert_eq!(tools[0].server_name, "kicad");

        let guides = scoped.live_mcp_instructions().expect("a guide");
        assert_eq!(guides.len(), 1);
        assert_eq!(guides[0].0, "kicad");

        let servers = scoped.mcp_servers().expect("the notice's list");
        assert_eq!(
            servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["kicad"]
        );

        assert!(scoped.knows_mcp_server("kicad"));
        assert!(
            !scoped.knows_mcp_server("correo"),
            "the other estate must not be handed a name this profile did not name"
        );

        let answer = scoped
            .call_mcp_tool("kicad", "open_board", serde_json::json!({}))
            .await
            .expect("its own connector answers");
        assert!(answer.contains("kicad"), "{answer}");
        let refused = scoped
            .call_mcp_tool("correo", "mail_read", serde_json::json!({}))
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("profile"), "{refused}");
        assert!(refused.contains("correo"), "{refused}");
        assert!(refused.contains("kicad"), "it says what it may use: {refused}");
        assert_eq!(
            inner.calls.lock().unwrap().as_slice(),
            ["kicad/open_board"],
            "the refused call never reached the estate"
        );
    }

    /// A profile that names nothing is not the same as one that names
    /// everything: the builder only wraps when the list is non-empty, and this
    /// type refuses everything it is handed otherwise — never a silent pass.
    #[tokio::test]
    async fn an_empty_list_allows_nothing() {
        let scoped = ScopedMcpExecutor::new(estate(), Vec::new());
        assert!(scoped.live_mcp_tools().unwrap().is_empty());
        assert!(scoped
            .call_mcp_tool("kicad", "open_board", serde_json::json!({}))
            .await
            .is_err());
    }
}
