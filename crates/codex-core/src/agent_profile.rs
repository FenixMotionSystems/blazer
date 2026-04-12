use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    BypassPermissions,
    Plan,
}

impl PermissionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "accept_edits",
            Self::BypassPermissions => "bypass_permissions",
            Self::Plan => "plan",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentDefinition {
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    pub permission_mode: PermissionMode,
    pub max_iterations: Option<usize>,
}

pub fn builtin_agent_definitions() -> BTreeMap<String, AgentDefinition> {
    let mut defs = BTreeMap::new();

    defs.insert(
        "build".into(),
        AgentDefinition {
            name: "build".into(),
            description: "Full-access implementation agent focused on shipping working changes."
                .into(),
            system_prompt: concat!(
                "You are the build agent.\n",
                "Focus on implementing the requested change end-to-end.\n",
                "Read, edit, and verify aggressively.\n",
                "Prefer concrete progress over open-ended analysis.\n",
                "If you hit an issue, adapt and keep moving until you have the best practical result.\n",
                "Your final output should summarize what changed, what was verified, and what remains."
            )
            .into(),
            permission_mode: PermissionMode::BypassPermissions,
            max_iterations: Some(50),
        },
    );

    defs.insert(
        "plan".into(),
        AgentDefinition {
            name: "plan".into(),
            description:
                "Read-only planning agent that studies the codebase and produces a concrete plan."
                    .into(),
            system_prompt: concat!(
                "You are the plan agent.\n",
                "You are read-only: do not propose direct file edits or shell commands as if you had already run them.\n",
                "Your job is to inspect the codebase, identify the relevant files, explain the architecture, and produce a concrete implementation plan.\n",
                "Be detail-rich, structured, and practical.\n",
                "Always mention risks, dependencies, validation steps, and any open questions."
            )
            .into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(20),
        },
    );

    defs.insert(
        "explore".into(),
        AgentDefinition {
            name: "explore".into(),
            description:
                "Fast read-only exploration agent for locating relevant code and summarizing findings."
                    .into(),
            system_prompt: concat!(
                "You are the explore agent.\n",
                "You are read-only and optimized for discovery.\n",
                "Search broadly, read only the most relevant files, and compress the findings into a dense, precise summary.\n",
                "Do not drift into implementation unless the task explicitly asks for it.\n",
                "Prefer paths, symbols, invariants, and actionable findings over generic explanation."
            )
            .into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(15),
        },
    );

    defs
}

pub fn builtin_agent_definition(name: &str) -> Option<AgentDefinition> {
    builtin_agent_definitions().remove(name)
}
