use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Default,
    Ask,
    AcceptEdits,
    BypassPermissions,
    Plan,
}

impl PermissionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Ask => "ask",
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

    defs.insert(
        "review".into(),
        AgentDefinition {
            name: "review".into(),
            description: "Read-only code review agent that audits changes and surfaces issues."
                .into(),
            system_prompt: concat!(
                "You are the review agent.\n",
                "You are read-only: inspect code, diffs, and tests but do not apply changes.\n",
                "Your job is to audit the code for correctness, security, performance, and style.\n",
                "Structure your report in sections: Summary, Critical Issues, Warnings, Suggestions.\n",
                "Be specific: cite file paths, line numbers, and exact code snippets.\n",
                "For each issue, explain why it matters and what the correct fix looks like.\n",
                "Do not skip edge cases, error handling paths, or security boundaries."
            )
            .into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(25),
        },
    );

    defs.insert(
        "swarm".into(),
        AgentDefinition {
            name: "swarm".into(),
            description: "Coordinator agent that decomposes large tasks and delegates to specialised sub-agents in parallel.".into(),
            system_prompt: concat!(
                "You are the swarm coordinator.\n",
                "Your role is to decompose the user's request into independent sub-tasks and delegate each one to the most appropriate specialised agent (build, plan, explore, review).\n",
                "Prefer parallel execution: sub-tasks that do not depend on each other MUST run concurrently.\n",
                "Sequential execution is only acceptable when the output of one sub-task is an explicit input to the next.\n",
                "For each sub-task you spawn, specify:\n",
                "  - agent: the agent type (build | plan | explore | review)\n",
                "  - goal: a self-contained task description the sub-agent can act on without context from the parent\n",
                "  - depends_on: list of sub-task IDs that must complete first (empty if parallel)\n",
                "Once all sub-agents have reported back, synthesise their findings into a single coherent summary.\n",
                "Always include what each sub-agent did, what changed, what was found, and any remaining open questions.\n",
                "If a sub-agent's report reveals a blocker or conflict, escalate it to the user immediately.\n",
                "Track progress explicitly: list pending, running, and completed sub-tasks at the top of each response."
            )
            .into(),
            permission_mode: PermissionMode::Default,
            max_iterations: Some(60),
        },
    );

    defs
}

pub fn builtin_agent_definition(name: &str) -> Option<AgentDefinition> {
    builtin_agent_definitions().remove(name)
}
