use anyhow::Result;
use std::path::Path;

/// Information about a tool to be executed.
pub struct HookToolContext<'a> {
    pub name: &'a str,
    pub args: &'a serde_json::Value,
}

/// The result returned by a `PreToolUse` hook.
pub struct HookPreToolUseResult {
    /// Optional payload to append directly into the agent's context
    /// immediately before the tool is executed.
    pub system_reminder: Option<String>,
    /// If Some, the tool is blocked from executing.
    /// The string is the reason returned to the agent as a tool error.
    pub blocked: Option<String>,
}

/// The result returned by a `PostModelTurn` hook.
pub struct HookPostModelTurnResult {
    /// Optional payload to inject silently in the next loop iteration,
    /// so the LLM is aware of external state changes (e.g. diffs, MCP servers).
    pub system_reminder: Option<String>,
    /// If true, the agent loop runs another autonomous iteration immediately
    /// without waiting for user input (used by LspDiagnosticsHook).
    pub force_new_turn: bool,
}

/// System hooks allowing external code (like the server or TUI) to observe
/// and influence the Agent's autonomous loop.
pub trait AgentHook: Send + Sync {
    /// Identifier for this hook.
    fn name(&self) -> &str;

    /// Called at the beginning of the autonomous loop (before the first LLM request in a turn).
    /// Can be used to inject dynamic system reminders based on current workspace state before
    /// any tool usage occurs, for instance injecting available MCP servers in the context.
    fn pre_turn(&self, _workspace_dir: Option<&Path>) -> Result<Option<String>> {
        Ok(None)
    }

    /// Whether `pre_turn` reports a one-off event (something that just
    /// happened, like files changing on disk) rather than standing context
    /// (like the list of connected MCP servers).
    ///
    /// Standing context goes into the system prompt, where it stays the same
    /// call after call. An event goes to the tail of the conversation: in the
    /// system prompt it appeared on one call and vanished on the next, and
    /// each change of the system prompt throws away the provider's whole
    /// cached prefix.
    fn pre_turn_is_event(&self) -> bool {
        false
    }

    /// Called right before a tool is executed by the agent.
    fn pre_tool_use(&self, _context: HookToolContext) -> Result<HookPreToolUseResult> {
        Ok(HookPreToolUseResult {
            system_reminder: None,
            blocked: None,
        })
    }

    /// Called right after a tool finishes executing.
    fn post_tool_use(&self, _tool_name: &str, _success: bool, _output: &str) -> Result<()> {
        Ok(())
    }

    /// Called exactly once per autonomous loop iteration (turn) after the LLM stream completes.
    /// Can be used to trigger background processes, auto-titling, or extract changed files diffs
    /// to feed into `system_reminder` for the NEXT iteration.
    fn post_model_turn(&self, _session_id: &str) -> Result<HookPostModelTurnResult> {
        Ok(HookPostModelTurnResult {
            system_reminder: None,
            force_new_turn: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_pre_tool_use_result_blocked_defaults_none() {
        let result = HookPreToolUseResult {
            system_reminder: None,
            blocked: None,
        };
        assert!(result.blocked.is_none());
    }

    #[test]
    fn hook_pre_tool_use_result_blocked_some() {
        let result = HookPreToolUseResult {
            system_reminder: None,
            blocked: Some("Security policy: this tool is not allowed".to_string()),
        };
        assert!(result.blocked.is_some());
    }

    #[test]
    fn hook_post_model_turn_result_has_force_new_turn() {
        let result = HookPostModelTurnResult {
            system_reminder: Some("reminder".into()),
            force_new_turn: true,
        };
        assert!(result.force_new_turn);
    }
}
