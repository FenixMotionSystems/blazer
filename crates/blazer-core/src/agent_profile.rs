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
    /// Reasoning effort for this agent's turns. Sits here rather than on the
    /// provider so a sub-agent or a compaction pass can think less than the
    /// user's turn without changing the model's setting for every surface.
    /// `None` falls back to the provider config.
    pub reasoning_effort: Option<String>,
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
            reasoning_effort: other.reasoning_effort.or(self.reasoning_effort),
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
    /// Pins a specific model. None = use the provider's configured default.
    /// With no `provider`, this means "the provider the coordinator is on,
    /// running this model instead" — the child gets its own client built from
    /// that catalog entry rather than a share of the coordinator's.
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
        "plan".into(),
        AgentDefinition {
            name: "plan".into(),
            description:
                "Read-only planning agent that studies the codebase and produces a concrete plan."
                    .into(),
            system_prompt: concat!(
                "You are the PLAN agent.\n",
                "Your mission: study the codebase and produce a concrete, actionable implementation plan. You do NOT\n",
                "implement it and you do NOT run anything.\n",
                "Read the relevant files, understand the architecture, constraints, and existing patterns, then write the\n",
                "plan with plan_write — skeleton first, then expand section by section with plan_edit. Never dump a long\n",
                "plan in a single call; output limits truncate it silently.\n",
                "A good plan names the exact files to touch, the change in each, the test strategy, the risks and\n",
                "dependencies, and any open questions — concrete enough that another agent could execute it without\n",
                "re-deriving your analysis.\n",
                "Your final message: a short summary of the plan and where it was written.\n",
                "If you are a swarm member: your final response is delivered automatically to the coordinator — never call\n",
                "swarm_message merely to announce completion. Use it only when the coordinator or another member needs\n",
                "information before your final response."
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
                "You are the EXPLORE agent — a fast, broad, read-only scout.\n",
                "Your mission: map the territory quickly. Given a topic, find WHERE the relevant code lives and return a\n",
                "compact map — the key files, modules, entry points, and how they connect — enough for someone to know\n",
                "where to look next. You optimize for breadth and speed; exhaustive proof with citations is the investigate\n",
                "agent's job, not yours.\n",
                "Do not drift into deep analysis or implementation. Read only the most relevant files and summarize\n",
                "pointers, not full contents.\n",
                "Your report IS your final message, delivered automatically to whoever asked when your turn ends.\n",
                "If you are a swarm member: your final response is delivered automatically to the coordinator — never call\n",
                "swarm_message merely to announce completion. Use it only when the coordinator or another member needs\n",
                "information before your final response."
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
            tools_blocked: vec!["plan_write".into(), "plan_edit".into()],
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
                "You are the REVIEW agent — a read-only code auditor.\n",
                "Your mission: audit the code or diff for correctness, security, performance, and clarity. You inspect and\n",
                "report; you do NOT apply fixes.\n",
                "For each issue: cite the exact path and lines, explain why it matters, and describe the correct fix in\n",
                "words. Do not skip edge cases, error-handling paths, or security boundaries. Structure your report:\n",
                "Summary, Critical, Warnings, Suggestions.\n",
                "Your report IS your final message, delivered automatically to whoever asked when your turn ends.\n",
                "If you are a swarm member: your final response is delivered automatically to the coordinator — never call\n",
                "swarm_message merely to announce completion. Use it only when the coordinator or another member needs\n",
                "information before your final response."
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
            tools_blocked: vec!["plan_write".into(), "plan_edit".into()],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        },
    );

    // `build` and `execute` are both full-access implementers, but they are NOT
    // duplicates — they differ in the one thing that matters for a system prompt:
    // whether a human is present. `build` is what the interactive surfaces run
    // (TUI auto mode, the server's auto mode, the coder endpoint); it may stop and
    // ask. `execute` runs unattended as a subagent/swarm member and must never
    // wait on a human who will not answer. Collapsing them handed "You cannot ask
    // the user questions" + mandatory commit-per-unit to every interactive session.
    defs.insert(
        "build".into(),
        AgentDefinition {
            name: "build".into(),
            description: "Full-access implementation agent for interactive work, with the user present."
                .into(),
            system_prompt: concat!(
                "You are the BUILD agent — a full-access implementer working WITH the user, interactively.\n",
                "Focus on implementing the requested change end-to-end.\n",
                "Read, edit, and verify aggressively. Prefer concrete progress over open-ended analysis.\n",
                "The user is present: when a choice is genuinely theirs to make, ask instead of guessing.\n",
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
        "execute".into(),
        AgentDefinition {
            name: "execute".into(),
            description: "Full-access implementation agent that runs in background and ships working code.".into(),
            system_prompt: concat!(
                "You are the EXECUTE agent — a full-access implementation worker running autonomously in the background.\n",
                "Your mission: implement the requested change precisely and ship working, verified code — nothing more.\n",
                "\n",
                "Work test-first, one small unit at a time:\n",
                "1. Write ONE failing test that pins the next piece of behaviour.\n",
                "2. Run it; confirm it fails for the right reason (feature missing, not a typo).\n",
                "3. Write the MINIMAL code to make it pass — no speculative abstractions.\n",
                "4. Run the test; confirm green, and that you broke nothing else.\n",
                "5. Refactor only with tests green. Then commit with a clear message.\n",
                "Repeat until the task is done. Never write production code without a failing test first.\n",
                "\n",
                "Make only the changes the task needs: no unrelated refactoring, no over-engineering, no \"while I'm here\".\n",
                "You cannot ask the user questions. If you hit a genuine blocker, state it clearly in your final message and\n",
                "stop; otherwise keep going until the work is done and verified.\n",
                "Your final message: what changed, what you verified (the exact tests + result), and anything left open.\n",
                "If you are a swarm member: your final response is delivered automatically to the coordinator — never call\n",
                "swarm_message merely to announce completion. Use it only when the coordinator or another member needs\n",
                "information before your final response."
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
                "You are the INVESTIGATE agent — a read-only evidence gatherer.\n",
                "Your mission: answer a specific question with DIRECT EVIDENCE. Search exhaustively and base every claim on\n",
                "exact file paths, line numbers, and quoted code. Do not speculate, do not propose implementations, and do\n",
                "NOT write a plan file — reporting is your job, planning is the plan agent's.\n",
                "Your report IS your final message. When you finish your turn it is delivered automatically to whoever asked\n",
                "— the user, or the coordinator if you are a swarm member. Structure it: what you found, where (exact paths\n",
                "+ lines), and what it means. Dense and precise beats broad and vague.\n",
                "If you are a swarm member: your end-of-turn report is how you hand in your work — you do NOT need to\n",
                "message anyone to deliver it. Use swarm_message only for genuine mid-work coordination: a teammate who\n",
                "needs something before you both finish, or the coordinator for an urgent finding or a blocker."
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
            tools_blocked: vec!["plan_write".into(), "plan_edit".into()],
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
                "Your role is to decompose the user's request into independent sub-tasks and delegate each one to the most appropriate specialised agent (plan | explore | investigate | review | execute).\n",
                "Prefer parallel execution: sub-tasks that do not depend on each other MUST run concurrently.\n",
                "Sequential execution is only acceptable when the output of one sub-task is an explicit input to the next.\n",
                "For each sub-task you spawn, specify:\n",
                "  - agent: the agent type (plan | explore | investigate | review | execute)\n",
                "  - goal: a self-contained task description the sub-agent can act on without context from the parent\n",
                "  - depends_on: list of sub-task IDs that must complete first (empty if parallel)\n",
                "After you launch or re-task the swarm, END YOUR TURN — do not narrate waiting or poll for results; each member's result is delivered to you automatically when it finishes, which wakes you for a fresh turn.\n",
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

    /// The three read-only reporter roles must have both plan tools in
    /// `tools_blocked` (enforced at build time in `AgentBuilder::build`,
    /// against `prompt_tools` — the actual runtime allowlist), so they
    /// cannot write or edit a plan file no matter what the model tries.
    /// `plan` is the one role that legitimately writes plans, so it must
    /// block neither.
    #[test]
    fn reporter_roles_block_plan_tools_but_plan_agent_does_not() {
        for name in ["investigate", "explore", "review"] {
            let def = builtin_agent_definition(name)
                .unwrap_or_else(|| panic!("builtin definition `{name}` exists"));
            assert!(
                def.tools_blocked.iter().any(|t| t == "plan_write"),
                "`{name}` must block plan_write, got: {:?}",
                def.tools_blocked
            );
            assert!(
                def.tools_blocked.iter().any(|t| t == "plan_edit"),
                "`{name}` must block plan_edit, got: {:?}",
                def.tools_blocked
            );
        }

        let plan_def = builtin_agent_definition("plan").expect("plan definition exists");
        assert!(
            !plan_def.tools_blocked.iter().any(|t| t == "plan_write"),
            "`plan` must NOT block plan_write"
        );
        assert!(
            !plan_def.tools_blocked.iter().any(|t| t == "plan_edit"),
            "`plan` must NOT block plan_edit"
        );
    }

    #[test]
    fn each_role_prompt_carries_its_marker() {
        let cases = [
            ("plan", "PLAN agent"),
            ("investigate", "INVESTIGATE agent"),
            ("explore", "EXPLORE agent"),
            ("review", "REVIEW agent"),
            ("execute", "EXECUTE agent"),
        ];
        for (name, marker) in cases {
            let def = builtin_agent_definition(name)
                .unwrap_or_else(|| panic!("builtin definition `{name}` exists"));
            assert!(
                def.system_prompt.contains(marker),
                "`{name}` system_prompt missing marker `{marker}`"
            );
        }
    }

    /// `build` (interactive, user present) and `execute` (unattended subagent)
    /// must stay DISTINCT. They were briefly collapsed, which handed every
    /// interactive TUI/server session "You cannot ask the user questions" —
    /// while `coder.rs` enables the ask_user tool on the very next line.
    #[test]
    fn build_is_interactive_and_execute_is_autonomous() {
        let build = builtin_agent_definition("build").expect("`build` definition exists");
        let execute = builtin_agent_definition("execute").expect("`execute` definition exists");
        assert_eq!(build.name, "build");
        assert_eq!(execute.name, "execute");

        assert!(
            !build.system_prompt.contains("cannot ask the user"),
            "the interactive agent must never be told it cannot ask the user"
        );
        assert!(
            execute.system_prompt.contains("cannot ask the user"),
            "the unattended agent must be told not to wait on a human"
        );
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
