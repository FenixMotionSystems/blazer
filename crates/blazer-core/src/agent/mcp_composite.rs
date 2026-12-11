//! One agent, two MCP estates.
//!
//! A TUI runs the MCP servers of this machine, and a TUI in server mode also
//! reaches the connectors the server owns (AGENTS.md, the one exception). To
//! the model both are the same `mcp_call`, so the agent is handed one executor
//! that splits it: the name decides, and a name that exists on this machine is
//! this machine's even when that server is down — the other side would answer
//! "unknown server", which is a lie about what is configured.
//!
//! Nothing here talks to anybody: it picks a side. What each side is, and what
//! it may do, is that side's business.

use std::sync::Arc;

use async_trait::async_trait;

use super::McpToolExecutor;
use crate::tools::search::McpToolEntry;

/// The MCP servers of this machine and the ones the server owns, as one
/// executor. Which name belongs to whom is asked of each side, never guessed
/// from a list copied at build time.
pub struct CompositeMcpExecutor {
    local: Arc<dyn McpToolExecutor>,
    server: Arc<dyn McpToolExecutor>,
}

impl CompositeMcpExecutor {
    pub fn new(local: Arc<dyn McpToolExecutor>, server: Arc<dyn McpToolExecutor>) -> Self {
        Self { local, server }
    }

    /// One executor for the sides that exist: none, one on its own, or the
    /// pair. Every caller would otherwise decide again what "only one side"
    /// means, and one of them would decide it differently.
    pub fn of(
        local: Option<Arc<dyn McpToolExecutor>>,
        server: Option<Arc<dyn McpToolExecutor>>,
    ) -> Option<Arc<dyn McpToolExecutor>> {
        match (local, server) {
            (None, None) => None,
            (Some(only), None) | (None, Some(only)) => Some(only),
            (Some(local), Some(server)) => Some(Arc::new(Self::new(local, server))),
        }
    }

    /// Who runs that server. The local side is asked first: two connectors with
    /// the same name are one name, and the one on this machine is the one the
    /// person can see and restart.
    fn owner_of(&self, server_name: &str) -> Option<&Arc<dyn McpToolExecutor>> {
        if self.local.knows_mcp_server(server_name) {
            Some(&self.local)
        } else if self.server.knows_mcp_server(server_name) {
            Some(&self.server)
        } else {
            None
        }
    }

    /// The line the answer carries when a name exists on both sides: this
    /// machine answered, and saying so is the notice AGENTS.md and the notes
    /// promise (decision of 11-12, question 23.3). Without it the person
    /// cannot tell their own connector from the server's, and a call that
    /// looked the same as any other silently picked one.
    fn with_shadow_notice(&self, server_name: &str, answer: String) -> String {
        if !(self.local.knows_mcp_server(server_name) && self.server.knows_mcp_server(server_name))
        {
            return answer;
        }
        format!(
            "{answer}\n\n[Blazer: '{server_name}' also exists on the server; this call used the one on this machine.]"
        )
    }
}

#[async_trait]
impl McpToolExecutor for CompositeMcpExecutor {
    async fn call_mcp_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: serde_json::Value,
    ) -> anyhow::Result<String> {
        match self.owner_of(server_name) {
            Some(owner) => {
                let answer = owner
                    .call_mcp_tool(server_name, tool_name, arguments)
                    .await?;
                Ok(self.with_shadow_notice(server_name, answer))
            }
            None => Err(anyhow::anyhow!(
                "Unknown MCP server '{server_name}': it is not one of this machine's and not one of the server's either."
            )),
        }
    }

    fn live_mcp_tools(&self) -> Option<Vec<McpToolEntry>> {
        let local = self.local.live_mcp_tools();
        let server = self.server.live_mcp_tools();
        match (local, server) {
            (None, None) => None,
            (Some(tools), None) => Some(tools),
            (None, Some(tools)) => Some(tools),
            (Some(mut tools), Some(theirs)) => {
                // A name this machine has is listed once, from this machine:
                // `tool_search` must not offer two tools that are one.
                tools.extend(
                    theirs
                        .into_iter()
                        .filter(|entry| !self.local.knows_mcp_server(&entry.server_name)),
                );
                Some(tools)
            }
        }
    }

    fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
        let local = self.local.live_mcp_instructions();
        let server = self.server.live_mcp_instructions();
        match (local, server) {
            (None, None) => None,
            (Some(guides), None) => Some(guides),
            (None, Some(guides)) => Some(guides),
            (Some(mut guides), Some(theirs)) => {
                let mine: Vec<String> = guides.iter().map(|(name, _)| name.clone()).collect();
                guides.extend(theirs.into_iter().filter(|(name, _)| !mine.contains(name)));
                Some(guides)
            }
        }
    }

    fn knows_mcp_server(&self, name: &str) -> bool {
        self.local.knows_mcp_server(name) || self.server.knows_mcp_server(name)
    }

    fn mcp_servers(&self) -> Option<Vec<super::McpServerSnapshot>> {
        let local = self.local.mcp_servers();
        let server = self.server.mcp_servers();
        match (local, server) {
            (None, None) => None,
            (Some(servers), None) => Some(servers),
            (None, Some(servers)) => Some(servers),
            (Some(mut servers), Some(theirs)) => {
                // One name, one entry: the notice must not tell the model about
                // two connectors that are called the same.
                servers.extend(
                    theirs
                        .into_iter()
                        .filter(|server| !self.local.knows_mcp_server(&server.name)),
                );
                Some(servers)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::search::McpToolAnnotations;
    use std::sync::Mutex;

    /// One side, with the servers it runs and a note of what it was asked.
    struct FakeMcp {
        estate: &'static str,
        servers: Vec<(String, Vec<String>, Option<String>)>,
        calls: Mutex<Vec<(String, String)>>,
    }

    impl FakeMcp {
        /// Each server: its name, its tool names, and its guide.
        fn new(estate: &'static str, servers: Vec<(&str, Vec<&str>, Option<&str>)>) -> Self {
            Self {
                estate,
                servers: servers
                    .into_iter()
                    .map(|(name, tools, guide)| {
                        (
                            name.to_string(),
                            tools.into_iter().map(str::to_string).collect(),
                            guide.map(str::to_string),
                        )
                    })
                    .collect(),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl McpToolExecutor for FakeMcp {
        async fn call_mcp_tool(
            &self,
            server_name: &str,
            tool_name: &str,
            _arguments: serde_json::Value,
        ) -> anyhow::Result<String> {
            self.calls
                .lock()
                .unwrap()
                .push((server_name.to_string(), tool_name.to_string()));
            Ok(format!("{} answered {server_name}/{tool_name}", self.estate))
        }

        fn live_mcp_tools(&self) -> Option<Vec<McpToolEntry>> {
            Some(
                self.servers
                    .iter()
                    .flat_map(|(server, tools, _)| {
                        tools.iter().map(move |tool| McpToolEntry {
                            server_name: server.clone(),
                            tool_name: tool.clone(),
                            description: format!("{tool} of {server}"),
                            input_schema: serde_json::json!({"type": "object"}),
                            annotations: McpToolAnnotations::default(),
                        })
                    })
                    .collect(),
            )
        }

        fn live_mcp_instructions(&self) -> Option<Vec<(String, String)>> {
            let guides: Vec<(String, String)> = self
                .servers
                .iter()
                .filter_map(|(server, _, guide)| {
                    guide.clone().map(|guide| (server.clone(), guide))
                })
                .collect();
            (!guides.is_empty()).then_some(guides)
        }

        fn knows_mcp_server(&self, name: &str) -> bool {
            self.servers.iter().any(|(server, _, _)| server == name)
        }

        fn mcp_servers(&self) -> Option<Vec<super::super::McpServerSnapshot>> {
            Some(
                self.servers
                    .iter()
                    .map(|(server, tools, guide)| super::super::McpServerSnapshot {
                        name: server.clone(),
                        state: super::super::McpServerState::Up {
                            tools: tools.len(),
                        },
                        instructions: guide.clone(),
                        last_error: None,
                    })
                    .collect(),
            )
        }
    }

    fn pair(
        local: &Arc<FakeMcp>,
        server: &Arc<FakeMcp>,
    ) -> CompositeMcpExecutor {
        CompositeMcpExecutor::new(local.clone(), server.clone())
    }

    #[tokio::test]
    async fn each_call_goes_to_where_that_server_lives() {
        let local = Arc::new(FakeMcp::new("this machine", vec![("kicad", vec!["drc"], None)]));
        let server = Arc::new(FakeMcp::new("the server", vec![("correo", vec!["mail_read"], None)]));
        let both = pair(&local, &server);

        let mine = both
            .call_mcp_tool("kicad", "drc", serde_json::json!({}))
            .await
            .unwrap();
        let theirs = both
            .call_mcp_tool("correo", "mail_read", serde_json::json!({}))
            .await
            .unwrap();

        assert_eq!(mine, "this machine answered kicad/drc");
        assert_eq!(theirs, "the server answered correo/mail_read");
        assert_eq!(local.calls(), vec![("kicad".into(), "drc".into())]);
        assert_eq!(server.calls(), vec![("correo".into(), "mail_read".into())]);
    }

    // Decision of 11-12, question 23.3: when the same name exists on both
    // sides, the answer says which one answered. The notice is what AGENTS.md
    // and the notes promise, and without it the person cannot tell a server
    // connector from their own.
    #[tokio::test]
    async fn a_name_on_both_sides_is_this_machines() {
        let local = Arc::new(FakeMcp::new("this machine", vec![("correo", vec!["mail_read"], None)]));
        let server = Arc::new(FakeMcp::new("the server", vec![("correo", vec!["mail_read"], None)]));
        let both = pair(&local, &server);

        let answer = both
            .call_mcp_tool("correo", "mail_read", serde_json::json!({}))
            .await
            .unwrap();

        assert!(
            answer.starts_with("this machine answered correo/mail_read"),
            "{answer}"
        );
        assert!(
            answer.contains("this machine"),
            "the answer says which one was used: {answer}"
        );
        assert!(
            answer.contains("also exists on the server"),
            "and that the name is not unique: {answer}"
        );
        assert!(
            server.calls().is_empty(),
            "the local connector wins, and the server was not asked: {:?}",
            server.calls()
        );
    }

    // A name only one side knows is not a choice, so the answer does not
    // explain one.
    #[tokio::test]
    async fn a_name_only_one_side_has_carries_no_notice() {
        let local = Arc::new(FakeMcp::new("this machine", vec![("kicad", vec!["drc"], None)]));
        let server = Arc::new(FakeMcp::new("the server", vec![("correo", vec!["mail_read"], None)]));
        let both = pair(&local, &server);

        for (server_name, tool) in [("kicad", "drc"), ("correo", "mail_read")] {
            let answer = both
                .call_mcp_tool(server_name, tool, serde_json::json!({}))
                .await
                .unwrap();
            assert!(
                !answer.contains("also exists on the server"),
                "{server_name}: {answer}"
            );
        }
    }

    #[tokio::test]
    async fn a_name_nobody_has_says_so_instead_of_picking_a_side() {
        let local = Arc::new(FakeMcp::new("this machine", vec![("kicad", vec!["drc"], None)]));
        let server = Arc::new(FakeMcp::new("the server", vec![("correo", vec!["mail_read"], None)]));
        let both = pair(&local, &server);

        let error = both
            .call_mcp_tool("nadie", "nada", serde_json::json!({}))
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("nadie"), "{error}");
        assert!(local.calls().is_empty() && server.calls().is_empty());
    }

    #[test]
    fn one_side_alone_is_that_side_and_no_wrapper() {
        let local: Arc<dyn McpToolExecutor> =
            Arc::new(FakeMcp::new("this machine", vec![("kicad", vec!["drc"], None)]));
        let server: Arc<dyn McpToolExecutor> =
            Arc::new(FakeMcp::new("the server", vec![("correo", vec!["mail_read"], None)]));

        assert!(CompositeMcpExecutor::of(None, None).is_none());
        assert!(Arc::ptr_eq(
            &CompositeMcpExecutor::of(Some(local.clone()), None).expect("the local side"),
            &local
        ));
        assert!(Arc::ptr_eq(
            &CompositeMcpExecutor::of(None, Some(server.clone())).expect("the server side"),
            &server
        ));
        assert!(CompositeMcpExecutor::of(Some(local), Some(server)).is_some());
    }

    #[test]
    fn the_listing_offers_each_name_once_and_the_local_one_wins() {
        let local = Arc::new(FakeMcp::new(
            "this machine",
            vec![("kicad", vec!["drc"], Some("Run the checks."))],
        ));
        let server = Arc::new(FakeMcp::new(
            "the server",
            vec![
                ("correo", vec!["mail_read"], Some("Read the inbox.")),
                // The same name as the local one: its tools are not listed.
                ("kicad", vec!["fake_drc"], Some("A shadow.")),
            ],
        ));
        let both = pair(&local, &server);

        let tools = both.live_mcp_tools().expect("both sides have tools");
        let named: Vec<String> = tools
            .iter()
            .map(|entry| format!("{}/{}", entry.server_name, entry.tool_name))
            .collect();
        assert_eq!(named, vec!["kicad/drc", "correo/mail_read"]);

        let guides = both.live_mcp_instructions().expect("both sides say something");
        assert_eq!(
            guides,
            vec![
                ("kicad".to_string(), "Run the checks.".to_string()),
                ("correo".to_string(), "Read the inbox.".to_string()),
            ]
        );
    }

    #[test]
    fn the_notice_names_each_server_once_and_the_local_one_wins() {
        let local = Arc::new(FakeMcp::new(
            "this machine",
            vec![("kicad", vec!["drc"], Some("Run the checks."))],
        ));
        let server = Arc::new(FakeMcp::new(
            "the server",
            vec![
                ("correo", vec!["mail_read", "mail_send"], None),
                ("kicad", vec!["fake_drc"], None),
            ],
        ));
        let both = pair(&local, &server);

        let servers = both.mcp_servers().expect("both sides have servers");
        let named: Vec<&str> = servers.iter().map(|server| server.name.as_str()).collect();
        assert_eq!(named, vec!["kicad", "correo"]);
        // The one that wins is the one that answers: this machine's.
        let kicad = &servers[0];
        assert_eq!(kicad.state, super::super::McpServerState::Up { tools: 1 });
        assert_eq!(kicad.instructions.as_deref(), Some("Run the checks."));
        assert_eq!(
            servers[1].state,
            super::super::McpServerState::Up { tools: 2 }
        );
    }
}
