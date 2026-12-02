use crate::connection_manager::{McpConnectionManager, McpServerStatus};
use blazer_core::hooks::{
    AgentHook, HookPostModelTurnResult, HookPreToolUseResult, HookToolContext,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// A server's state as far as the agent cares.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Availability {
    Up {
        tools: usize,
    },
    /// Connecting or recovering: may come back without anyone doing anything.
    Waiting,
    /// Will not come back on its own.
    Down,
}

impl From<&McpServerStatus> for Availability {
    fn from(status: &McpServerStatus) -> Self {
        match status {
            McpServerStatus::Connected { tool_count } => Self::Up { tools: *tool_count },
            McpServerStatus::Connecting | McpServerStatus::Failed { .. } => Self::Waiting,
            McpServerStatus::Disconnected { .. } | McpServerStatus::Dead { .. } => Self::Down,
        }
    }
}

/// Tells the agent which MCP servers it has, and only when that changes. Servers
/// come and go during a session, and the system prompt must not change with them
/// or the provider's cached prefix is lost, so this travels as an event.
pub struct McpDetectionHook {
    pub manager: Arc<McpConnectionManager>,
    /// `None` until the first notice: the prompt of a conversation that is
    /// starting carries the instructions, so the first notice must not repeat
    /// them.
    last_told: Mutex<Option<BTreeMap<String, Availability>>>,
    /// Told as up, then told as not. Its return is news.
    lost: Mutex<std::collections::BTreeSet<String>>,
}

impl McpDetectionHook {
    pub fn new(manager: Arc<McpConnectionManager>) -> Self {
        Self {
            manager,
            last_told: Mutex::new(None),
            lost: Mutex::new(std::collections::BTreeSet::new()),
        }
    }

    fn report_if_changed(&self) -> Option<String> {
        let now: BTreeMap<String, Availability> = self
            .manager
            .all_statuses()
            .iter()
            .map(|(name, status)| (name.clone(), status.into()))
            .collect();
        let mut last_told = self
            .last_told
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last_told.as_ref() == Some(&now) {
            return None;
        }
        // The first notice goes out beside the prompt that already carries
        // every guide; only what appears after it is news the prompt missed.
        let first_notice = last_told.is_none();
        let previous = last_told.replace(now.clone()).unwrap_or_default();
        drop(last_told);

        let mut lines = vec!["## MCP".to_string()];
        let list = |wanted: fn(&Availability) -> Option<String>| {
            now.iter()
                .filter_map(|(name, state)| wanted(state).map(|note| format!("`{name}`{note}")))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let up = list(|state| match state {
            Availability::Up { tools } => Some(format!(" ({tools} tools)")),
            _ => None,
        });
        if !up.is_empty() {
            lines.push(format!("Available: {up}."));
        }
        let waiting = list(|state| matches!(state, Availability::Waiting).then(String::new));
        if !waiting.is_empty() {
            lines.push(format!(
                "Not ready, may come back on its own: {waiting}. Its tools fail until then."
            ));
        }
        let down = list(|state| matches!(state, Availability::Down).then(String::new));
        if !down.is_empty() {
            lines.push(format!(
                "Down: {down}. Tell the user if you need it; they can restart it with /mcp."
            ));
        }
        // Only one that was lost: a first connection is not a return.
        let mut lost = self
            .lost
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut back = Vec::new();
        for (name, state) in &now {
            let was_up = matches!(previous.get(name), Some(Availability::Up { .. }));
            match state {
                Availability::Up { .. } => {
                    if lost.remove(name) {
                        back.push(format!("`{name}`"));
                    }
                }
                _ if was_up => {
                    lost.insert(name.clone());
                }
                _ => {}
            }
        }
        if !back.is_empty() {
            lines.push(format!("Back up: {}.", back.join(", ")));
        }
        // A server this conversation did not start with: its `instructions`
        // arrive here, because the prompt it was built with does not change.
        let appeared: Vec<(String, String)> = if first_notice {
            Vec::new()
        } else {
            now.iter()
                .filter(|(name, state)| {
                    matches!(state, Availability::Up { .. })
                        && !matches!(previous.get(*name), Some(Availability::Up { .. }))
                })
                .filter_map(|(name, _)| {
                    let client = self.manager.client(name)?;
                    let guide = client.instructions.clone()?;
                    Some((name.clone(), guide))
                })
                .collect()
        };
        if !appeared.is_empty() {
            lines.push(blazer_core::tools::system_prompt::build_mcp_instructions_block(&appeared));
        }
        lines.push(
            "`tool_search` lists each server's tools and arguments; call them with `mcp_call`. Do not invent tools."
                .to_string(),
        );
        Some(lines.join("\n"))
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
        Ok(self.report_if_changed())
    }

    fn pre_turn_is_event(&self) -> bool {
        true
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
