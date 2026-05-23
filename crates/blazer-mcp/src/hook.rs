use crate::connection_manager::{McpConnectionManager, McpServerStatus};
use blazer_core::hooks::{
    AgentHook, HookPostModelTurnResult, HookPreToolUseResult, HookToolContext,
};
use std::sync::Arc;

/// Detects available MCP servers and tools to inject them as a system reminder.
pub struct McpDetectionHook {
    pub manager: Arc<McpConnectionManager>,
}

impl McpDetectionHook {
    pub fn new(manager: Arc<McpConnectionManager>) -> Self {
        Self { manager }
    }
}

impl AgentHook for McpDetectionHook {
    fn name(&self) -> &str {
        "mcp_detection"
    }

    fn pre_turn(
        &self,
        _workspace_path: Option<&std::path::Path>,
    ) -> anyhow::Result<Option<String>> {
        let statuses = self.manager.all_statuses();
        let mut connected = statuses
            .iter()
            .filter(|(_, s)| matches!(s, McpServerStatus::Connected { .. }))
            .filter_map(|(name, status)| match status {
                McpServerStatus::Connected { tool_count } => Some((name.as_str(), *tool_count)),
                _ => None,
            })
            .collect::<Vec<_>>();

        if connected.is_empty() {
            return Ok(None);
        }

        connected.sort_by(|left, right| left.0.cmp(right.0));

        let server_list = connected
            .iter()
            .map(|(name, tool_count)| format!("`{}` ({} tools)", name, tool_count))
            .collect::<Vec<_>>()
            .join(", ");

        Ok(Some(format!(
            "## MCP\nConnected MCP servers: {}.\nOnly server names are injected here to save tokens. Do not invent MCP tools or schemas. If MCP-specific details are needed, inspect them explicitly before calling `McpCall`.",
            server_list
        )))
    }

    fn pre_tool_use(&self, _context: HookToolContext) -> anyhow::Result<HookPreToolUseResult> {
        Ok(HookPreToolUseResult {
            system_reminder: None,
            blocked: None,
        })
    }

    fn post_tool_use(&self, _tool_name: &str, _success: bool, _result: &str) -> anyhow::Result<()> {
        Ok(())
    }

    fn post_model_turn(&self, _session_id: &str) -> anyhow::Result<HookPostModelTurnResult> {
        Ok(HookPostModelTurnResult {
            system_reminder: None,
            force_new_turn: false,
        })
    }
}
