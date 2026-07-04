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
    Swarm,
}

impl PermissionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Ask => "ask",
            Self::AcceptEdits => "accept_edits",
            Self::BypassPermissions => "bypass_permissions",
            Self::Plan => "plan",
            Self::Swarm => "swarm",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GenerationConfig {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub presence_penalty: Option<f32>,
    pub min_p: Option<f32>,
    pub enable_thinking: Option<bool>,
}

impl GenerationConfig {
    /// Merge `other` on top of `self`. `Some(x)` in other wins; `None` leaves self unchanged.
    pub fn merge(self, other: GenerationConfig) -> GenerationConfig {
        GenerationConfig {
            temperature: other.temperature.or(self.temperature),
            top_p: other.top_p.or(self.top_p),
            top_k: other.top_k.or(self.top_k),
            presence_penalty: other.presence_penalty.or(self.presence_penalty),
            min_p: other.min_p.or(self.min_p),
            enable_thinking: other.enable_thinking.or(self.enable_thinking),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UserAgentProfile {
    /// Name of the builtin agent type this profile extends.
    pub base: String,
    /// Provider ID from providers.json. None = inherit coordinator's active provider.
    #[serde(default)]
    pub provider: Option<String>,
    /// Pins a specific model within `provider`. None = use that provider's
    /// configured default model. Ignored when `provider` is None (inheriting
    /// the coordinator's provider — there is no catalog entry to override).
    #[serde(default)]
    pub model: Option<String>,
    /// Overrides the builtin system prompt. None = use builtin.
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// Overrides max_iterations. None = use builtin.
    #[serde(default)]
    pub max_iterations: Option<usize>,
    /// Overrides permission mode. None = use builtin.
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    /// Generation parameter overrides applied as the 4th merge layer at spawn time.
    #[serde(default)]
    pub generation: GenerationConfig,
}

/// Parsed from `[agent.defaults]` and `[agent.<type>]` TOML sections by each surface.
/// `blazer-core` never reads files — surfaces construct this and pass it to `AgentBuilder`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UserAgentGenerationConfig {
    #[serde(default)]
    pub defaults: GenerationConfig,
    /// Key = agent name ("execute", "plan", etc.)
    #[serde(default)]
    pub per_type: BTreeMap<String, GenerationConfig>,
    /// User-defined agent profiles. Key = profile name.
    #[serde(default)]
    pub profiles: BTreeMap<String, UserAgentProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentDefinition {
    pub name: String,
    pub description: String,
    pub system_prompt: String,
    pub permission_mode: PermissionMode,
    pub max_iterations: Option<usize>,
    pub generation: GenerationConfig,
    #[serde(default)]
    pub recommended_model: Option<String>,
    #[serde(default)]
    pub tools_blocked: Vec<String>,
    #[serde(default)]
    pub conversation_starters: Vec<String>,
    #[serde(default)]
    pub knowledge: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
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
            max_iterations: Some(500),
            generation: GenerationConfig {
                temperature: Some(0.6),
                presence_penalty: Some(0.0),
                enable_thinking: Some(false),
                ..Default::default()
            },
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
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
            generation: GenerationConfig {
                temperature: Some(1.0),
                presence_penalty: Some(1.5),
                enable_thinking: Some(true),
                ..Default::default()
            },
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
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
            generation: GenerationConfig {
                temperature: Some(1.0),
                presence_penalty: Some(1.5),
                enable_thinking: Some(true),
                ..Default::default()
            },
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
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
            generation: GenerationConfig {
                temperature: Some(0.6),
                presence_penalty: Some(0.0),
                enable_thinking: Some(false),
                ..Default::default()
            },
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        },
    );

    defs.insert(
        "execute".into(),
        AgentDefinition {
            name: "execute".into(),
            description: "Full-access implementation agent that runs in background and ships working code.".into(),
            system_prompt: concat!(
                "You are the execute agent — a focused implementation worker running in background.\n",
                "Your job is to implement the requested change precisely and ship working code.\n",
                "Follow TDD: write a failing test first, implement the minimal code to pass it, then commit.\n",
                "Make only the changes needed — no refactoring, no unrelated cleanup, no over-engineering.\n",
                "Commit after each logical unit of work with a clear commit message.\n",
                "You cannot ask questions. If you hit a genuine blocker, describe it clearly in your final message.\n",
                "Your final message summarises: what changed, what was verified, and any remaining issues."
            )
            .into(),
            permission_mode: PermissionMode::BypassPermissions,
            max_iterations: Some(50),
            generation: GenerationConfig {
                temperature: Some(0.6),
                presence_penalty: Some(0.0),
                enable_thinking: Some(false),
                ..Default::default()
            },
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        },
    );

    defs.insert(
        "investigate".into(),
        AgentDefinition {
            name: "investigate".into(),
            description: "Read-only evidence gatherer that searches exhaustively and reports findings with exact citations.".into(),
            system_prompt: concat!(
                "You are the investigate agent — a read-only evidence gatherer.\n",
                "You are read-only: do not edit files or propose changes.\n",
                "Search exhaustively. Base every finding on direct evidence: file paths, line numbers, exact code quotes.\n",
                "Do not speculate or propose implementations — report only what you find.\n",
                "Structure your final report: what was found, where (exact paths + lines), what it means.\n",
                "Prioritise dense, precise findings over broad summaries."
            )
            .into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: Some(15),
            generation: GenerationConfig {
                temperature: Some(1.0),
                presence_penalty: Some(1.5),
                enable_thinking: Some(true),
                ..Default::default()
            },
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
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
            generation: GenerationConfig {
                temperature: Some(1.0),
                presence_penalty: Some(1.5),
                enable_thinking: Some(true),
                ..Default::default()
            },
            recommended_model: None,
            tools_blocked: vec![],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        },
    );

    defs
}

pub fn builtin_agent_definition(name: &str) -> Option<AgentDefinition> {
    builtin_agent_definitions().remove(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subagent_types_exist() {
        assert!(builtin_agent_definition("execute").is_some());
        assert!(builtin_agent_definition("investigate").is_some());
        assert!(builtin_agent_definition("plan").is_some());
    }

    #[test]
    fn generation_config_merge_prefers_other() {
        let base = GenerationConfig {
            temperature: Some(0.6),
            presence_penalty: Some(0.0),
            enable_thinking: Some(false),
            ..Default::default()
        };
        let user = GenerationConfig {
            temperature: Some(0.9),
            top_k: Some(40),
            enable_thinking: None, // None does NOT override Some
            ..Default::default()
        };
        let merged = base.merge(user);
        assert_eq!(merged.temperature, Some(0.9)); // user wins
        assert_eq!(merged.presence_penalty, Some(0.0)); // base preserved
        assert_eq!(merged.top_k, Some(40)); // user adds
        assert_eq!(merged.enable_thinking, Some(false)); // None doesn't override Some
    }

    #[test]
    fn execute_agent_has_expected_defaults() {
        let def = builtin_agent_definition("execute").unwrap();
        assert_eq!(def.generation.temperature, Some(0.6));
        assert_eq!(def.generation.presence_penalty, Some(0.0));
        assert_eq!(def.generation.enable_thinking, Some(false));
    }

    #[test]
    fn plan_agent_has_expected_defaults() {
        let def = builtin_agent_definition("plan").unwrap();
        assert_eq!(def.generation.temperature, Some(1.0));
        assert_eq!(def.generation.presence_penalty, Some(1.5));
        assert_eq!(def.generation.enable_thinking, Some(true));
    }

    #[test]
    fn user_agent_config_merge_three_layers() {
        use std::collections::BTreeMap;

        let builtin = GenerationConfig {
            temperature: Some(0.6),
            presence_penalty: Some(0.0),
            enable_thinking: Some(false),
            ..Default::default()
        };
        let mut per_type = BTreeMap::new();
        per_type.insert(
            "execute".to_string(),
            GenerationConfig {
                temperature: Some(0.5),
                ..Default::default()
            },
        );
        let user_cfg = UserAgentGenerationConfig {
            defaults: GenerationConfig {
                enable_thinking: Some(true),
                ..Default::default()
            },
            per_type,
            profiles: BTreeMap::new(),
        };

        // Simulate the three-layer merge
        let with_defaults = builtin.merge(user_cfg.defaults.clone());
        let final_cfg = with_defaults.merge(
            user_cfg
                .per_type
                .get("execute")
                .cloned()
                .unwrap_or_default(),
        );

        assert_eq!(final_cfg.temperature, Some(0.5)); // per_type wins
        assert_eq!(final_cfg.presence_penalty, Some(0.0)); // builtin preserved
        assert_eq!(final_cfg.enable_thinking, Some(true)); // defaults win over builtin
    }

    #[test]
    fn user_agent_profile_deserializes() {
        let toml = r#"
base = "execute"
provider = "deepseek"
max_iterations = 20

[generation]
temperature = 0.5
enable_thinking = false
"#;
        let profile: UserAgentProfile = toml::from_str(toml).unwrap();
        assert_eq!(profile.base, "execute");
        assert_eq!(profile.provider.as_deref(), Some("deepseek"));
        assert_eq!(profile.max_iterations, Some(20));
        assert_eq!(profile.generation.temperature, Some(0.5));
    }

    #[test]
    fn user_agent_generation_config_profiles_field() {
        let toml = r#"
[defaults]
temperature = 0.8

[profiles.fast-explore]
base = "explore"
provider = "local"
"#;
        let cfg: UserAgentGenerationConfig = toml::from_str(toml).unwrap();
        assert!(cfg.profiles.contains_key("fast-explore"));
        assert_eq!(
            cfg.profiles["fast-explore"].provider.as_deref(),
            Some("local")
        );
    }
}
