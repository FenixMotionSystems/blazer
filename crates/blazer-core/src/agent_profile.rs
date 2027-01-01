use blazer_common::tx;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The mode a conversation starts in, in every surface (decided 11-12-2026):
/// `auto`, on the TUI, the web, the coder and the headless agents alike.
///
/// Nothing is inherited: a conversation that has just started is `auto` even
/// when the tab it was opened in — or the conversation it was started from —
/// was running in `yolo`. A conversation that is reopened keeps the mode saved
/// with it, which is what `session_mode::persist_session_mode` writes.
pub const DEFAULT_SESSION_MODE: &str = "auto";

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
    /// Asks nothing. Only the hard guardrails (refused outright) and the
    /// always-ask tools (money, skills) still stop a call. User-chosen only:
    /// `switch_mode` cannot enter it.
    Yolo,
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
            Self::Yolo => "yolo",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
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
    /// What the person calls this profile (`name` in the TOML). The section key
    /// is the id the agent must pass as `profile`; this is the label, and the
    /// TUI's profile editor has always written it. Carried so the listing the
    /// agent reads can say it instead of leaving a bare identifier.
    #[serde(default)]
    pub name: Option<String>,
    /// What the profile is FOR, in the person's own words (`description`). The
    /// editor writes it; the listing prefers it over the base type's generic
    /// description, because "Oracle on deepseek" says more than "execute".
    #[serde(default)]
    pub description: Option<String>,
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

/// The precedence layer which supplied one resolved child-runtime value.
///
/// These values are persisted beside a swarm member's launch spec. They are
/// intentionally configuration names rather than file paths: a resumed member
/// must be reconstructible without leaking where a secret-bearing provider
/// config lived on the spawning host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeValueSource {
    #[default]
    ProviderDefault,
    ParentTurn,
    Builtin,
    AgentDefaults,
    AgentBase,
    NamedProfile,
    SpawnOverride,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GenerationRuntimeProvenance {
    pub temperature: RuntimeValueSource,
    pub top_p: RuntimeValueSource,
    pub top_k: RuntimeValueSource,
    pub presence_penalty: RuntimeValueSource,
    pub min_p: RuntimeValueSource,
    pub enable_thinking: RuntimeValueSource,
    pub reasoning_effort: RuntimeValueSource,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentRuntimeProvenance {
    pub provider_id: RuntimeValueSource,
    pub model: RuntimeValueSource,
    pub generation: GenerationRuntimeProvenance,
    pub system_prompt: RuntimeValueSource,
    pub max_iterations: RuntimeValueSource,
    pub permission_mode: RuntimeValueSource,
    pub tools_blocked: RuntimeValueSource,
    pub tool_mode: RuntimeValueSource,
    pub context_window_tokens: RuntimeValueSource,
    pub output_reserve_tokens: RuntimeValueSource,
}

/// Per-model metadata which is safe to carry through runtime resolution.
/// Provider credentials and arbitrary provider headers never enter this type.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelRuntimeDefaults {
    #[serde(default)]
    pub generation: GenerationConfig,
    #[serde(default)]
    pub tool_mode: Option<blazer_common::llm::ToolMode>,
    #[serde(default)]
    pub context_window_tokens: Option<usize>,
    #[serde(default)]
    pub output_reserve_tokens: Option<usize>,
}

/// Secret-free defaults for one configured provider.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderRuntimeDefaults {
    pub provider_id: String,
    pub default_model: String,
    #[serde(default)]
    pub generation: GenerationConfig,
    #[serde(default)]
    pub tool_mode: blazer_common::llm::ToolMode,
    #[serde(default)]
    pub context_window_tokens: usize,
    #[serde(default)]
    pub output_reserve_tokens: usize,
    #[serde(default)]
    pub models: BTreeMap<String, ModelRuntimeDefaults>,
}

/// The parent turn plus the secret-free provider/model catalog visible to it.
/// Optional fields are genuine turn overrides; the named provider's defaults
/// are the bottom layer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ParentAgentRuntime {
    pub default_provider_id: String,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderRuntimeDefaults>,
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub generation: GenerationConfig,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub max_iterations: Option<usize>,
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub tools_blocked: Option<Vec<String>>,
    #[serde(default)]
    pub tool_mode: Option<blazer_common::llm::ToolMode>,
    #[serde(default)]
    pub context_window_tokens: Option<usize>,
    #[serde(default)]
    pub output_reserve_tokens: Option<usize>,
}

/// Overrides attached to this one spawn call. The current tool schemas do not
/// expose all of these yet, but keeping one complete type makes the final
/// precedence layer explicit and testable instead of growing parallel ad-hoc
/// arguments in each spawn path.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentRuntimeOverride {
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub generation: GenerationConfig,
    #[serde(default)]
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub max_iterations: Option<usize>,
    #[serde(default)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub tools_blocked: Option<Vec<String>>,
    #[serde(default)]
    pub tool_mode: Option<blazer_common::llm::ToolMode>,
    #[serde(default)]
    pub context_window_tokens: Option<usize>,
    #[serde(default)]
    pub output_reserve_tokens: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolvedAgentRuntime {
    pub provider_id: String,
    pub model: String,
    pub generation: GenerationConfig,
    pub system_prompt: String,
    /// The step ceiling this agent runs under. `None` = no ceiling (decision of
    /// 10-12): nobody asked for one, neither the profile, the agent type nor
    /// the spawn call that created it.
    pub max_iterations: Option<usize>,
    pub permission_mode: PermissionMode,
    pub tools_blocked: Vec<String>,
    pub tool_mode: blazer_common::llm::ToolMode,
    pub context_window_tokens: usize,
    pub output_reserve_tokens: usize,
    pub provenance: AgentRuntimeProvenance,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn merge_generation_with_source(
    target: &mut GenerationConfig,
    provenance: &mut GenerationRuntimeProvenance,
    incoming: &GenerationConfig,
    source: RuntimeValueSource,
) {
    macro_rules! replace {
        ($field:ident) => {
            if incoming.$field.is_some() {
                target.$field = incoming.$field.clone();
                provenance.$field = source;
            }
        };
    }
    replace!(temperature);
    replace!(top_p);
    replace!(top_k);
    replace!(presence_penalty);
    replace!(min_p);
    replace!(enable_thinking);
    replace!(reasoning_effort);
}

/// Resolve the complete runtime for a child agent without constructing a
/// provider client or reading process-global configuration.
///
/// Precedence is deliberately centralized here:
/// provider/model defaults → parent turn → builtin → `[agent.defaults]` →
/// `[agent.<base>]` → named profile → explicit spawn override.
///
/// Two protocol-safety exceptions are intentional:
///
/// * changing provider without naming a model selects that provider's default
///   model instead of carrying an unrelated model across providers;
/// * tool mode and token budgets follow the final provider/model, not the
///   parent turn, unless the child really kept the parent's provider/model.
pub fn resolve_agent_runtime(
    parent: &ParentAgentRuntime,
    builtin: &AgentDefinition,
    user_config: Option<&UserAgentGenerationConfig>,
    profile: Option<(&str, &UserAgentProfile)>,
    per_spawn_override: Option<&AgentRuntimeOverride>,
) -> Result<ResolvedAgentRuntime, String> {
    let default_provider_id = non_empty(Some(parent.default_provider_id.as_str()))
        .ok_or_else(|| "child runtime has no default provider id".to_string())?;

    let mut provider_id = default_provider_id.to_string();
    let mut provider_source = RuntimeValueSource::ProviderDefault;
    if let Some(value) = non_empty(parent.provider_id.as_deref()) {
        provider_id = value.to_string();
        provider_source = RuntimeValueSource::ParentTurn;
    }
    if let Some((_, profile)) = profile {
        if let Some(value) = non_empty(profile.provider.as_deref()) {
            provider_id = value.to_string();
            provider_source = RuntimeValueSource::NamedProfile;
        }
    }
    if let Some(value) =
        per_spawn_override.and_then(|overrides| non_empty(overrides.provider_id.as_deref()))
    {
        provider_id = value.to_string();
        provider_source = RuntimeValueSource::SpawnOverride;
    }

    let provider = parent.providers.get(&provider_id).ok_or_else(|| {
        let available = parent
            .providers
            .keys()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if available.is_empty() {
            tx!(
                "the provider '{provider_id}' is not available in this runtime",
                "el proveedor '{provider_id}' no está disponible en este runtime"
            )
        } else {
            tx!(
                "the provider '{provider_id}' is not available in this runtime; available: {available}",
                "el proveedor '{provider_id}' no está disponible en este runtime; disponibles: {available}"
            )
        }
    })?;
    let parent_provider_id =
        non_empty(parent.provider_id.as_deref()).unwrap_or(default_provider_id);
    let provider_changed = provider_id != parent_provider_id;

    let mut model = provider.default_model.clone();
    let mut model_source = RuntimeValueSource::ProviderDefault;
    if !provider_changed {
        if let Some(value) = non_empty(parent.model.as_deref()) {
            model = value.to_string();
            model_source = RuntimeValueSource::ParentTurn;
        }
    }
    if let Some(value) = non_empty(builtin.recommended_model.as_deref()) {
        model = value.to_string();
        model_source = RuntimeValueSource::Builtin;
    }
    if let Some((_, profile)) = profile {
        if let Some(value) = non_empty(profile.model.as_deref()) {
            model = value.to_string();
            model_source = RuntimeValueSource::NamedProfile;
        }
    }
    if let Some(value) =
        per_spawn_override.and_then(|overrides| non_empty(overrides.model.as_deref()))
    {
        model = value.to_string();
        model_source = RuntimeValueSource::SpawnOverride;
    }
    if model.trim().is_empty() {
        return Err(format!("provider '{provider_id}' has no default model"));
    }

    let model_defaults = provider.models.get(&model);
    let mut generation = provider.generation.clone();
    let mut generation_source = GenerationRuntimeProvenance::default();
    if let Some(model_defaults) = model_defaults {
        merge_generation_with_source(
            &mut generation,
            &mut generation_source,
            &model_defaults.generation,
            RuntimeValueSource::ProviderDefault,
        );
    }
    merge_generation_with_source(
        &mut generation,
        &mut generation_source,
        &parent.generation,
        RuntimeValueSource::ParentTurn,
    );
    merge_generation_with_source(
        &mut generation,
        &mut generation_source,
        &builtin.generation,
        RuntimeValueSource::Builtin,
    );
    if let Some(config) = user_config {
        merge_generation_with_source(
            &mut generation,
            &mut generation_source,
            &config.defaults,
            RuntimeValueSource::AgentDefaults,
        );
        if let Some(base) = config.per_type.get(&builtin.name) {
            merge_generation_with_source(
                &mut generation,
                &mut generation_source,
                base,
                RuntimeValueSource::AgentBase,
            );
        }
    }
    if let Some((_, profile)) = profile {
        merge_generation_with_source(
            &mut generation,
            &mut generation_source,
            &profile.generation,
            RuntimeValueSource::NamedProfile,
        );
    }
    if let Some(overrides) = per_spawn_override {
        merge_generation_with_source(
            &mut generation,
            &mut generation_source,
            &overrides.generation,
            RuntimeValueSource::SpawnOverride,
        );
    }

    // The child's prompt is its TYPE's, never the parent turn's. The parent
    // turn's text is the coordinator's own: the app instructions its surface
    // added and, in the TUI, the list of slash commands the person can type.
    // Inheriting that into a child would spend ~1k tokens per request on
    // orders it has no composer to run — so the builtin role below always
    // replaces it, and a type without a role gets no parent text either.
    let mut system_prompt = parent.system_prompt.clone().unwrap_or_default();
    let mut system_prompt_source = if parent.system_prompt.is_some() {
        RuntimeValueSource::ParentTurn
    } else {
        RuntimeValueSource::ProviderDefault
    };
    if !builtin.system_prompt.trim().is_empty() {
        system_prompt = builtin.system_prompt.clone();
        system_prompt_source = RuntimeValueSource::Builtin;
    }

    // A child starts where its parent is: no ceiling unless the parent turn
    // has one, and then only the profile, the agent type or the spawn call can
    // lower or raise it (decision of 10-12: nobody typing a number means no
    // number).
    let mut max_iterations = parent.max_iterations;
    let mut max_iterations_source = if parent.max_iterations.is_some() {
        RuntimeValueSource::ParentTurn
    } else {
        RuntimeValueSource::ProviderDefault
    };
    if let Some(value) = builtin.max_iterations {
        max_iterations = Some(value);
        max_iterations_source = RuntimeValueSource::Builtin;
    }

    let mut permission_mode = builtin.permission_mode.clone();
    let mut permission_source = RuntimeValueSource::Builtin;

    let mut tools_blocked = builtin.tools_blocked.clone();
    let mut tools_source = RuntimeValueSource::Builtin;

    if let Some((profile_name, profile)) = profile {
        if let Some(value) = non_empty(profile.system_prompt.as_deref()) {
            system_prompt = value.to_string();
            system_prompt_source = RuntimeValueSource::NamedProfile;
        }
        if let Some(value) = profile.max_iterations.filter(|value| *value > 0) {
            max_iterations = Some(value);
            max_iterations_source = RuntimeValueSource::NamedProfile;
        }
        if let Some(value) = profile.permission_mode.as_ref() {
            if matches!(builtin.permission_mode, PermissionMode::Plan)
                && !matches!(value, PermissionMode::Plan)
            {
                return Err(format!(
                    "profile '{profile_name}' cannot widen read-only agent '{}' to '{}'",
                    builtin.name,
                    value.as_str()
                ));
            }
            permission_mode = value.clone();
            permission_source = RuntimeValueSource::NamedProfile;
        }
    }

    if let Some(overrides) = per_spawn_override {
        if let Some(value) = non_empty(overrides.system_prompt.as_deref()) {
            system_prompt = value.to_string();
            system_prompt_source = RuntimeValueSource::SpawnOverride;
        }
        if let Some(value) = overrides.max_iterations.filter(|value| *value > 0) {
            max_iterations = Some(value);
            max_iterations_source = RuntimeValueSource::SpawnOverride;
        }
        if let Some(value) = overrides.permission_mode.as_ref() {
            if matches!(builtin.permission_mode, PermissionMode::Plan)
                && !matches!(value, PermissionMode::Plan)
            {
                return Err(format!(
                    "spawn override cannot widen read-only agent '{}' to '{}'",
                    builtin.name,
                    value.as_str()
                ));
            }
            permission_mode = value.clone();
            permission_source = RuntimeValueSource::SpawnOverride;
        }
        if let Some(value) = overrides.tools_blocked.as_ref() {
            tools_blocked = value.clone();
            tools_source = RuntimeValueSource::SpawnOverride;
        }
    }

    let same_parent_model =
        !provider_changed && non_empty(parent.model.as_deref()).is_some_and(|value| value == model);
    let mut tool_mode = model_defaults
        .and_then(|defaults| defaults.tool_mode)
        .unwrap_or(provider.tool_mode);
    let mut tool_mode_source = RuntimeValueSource::ProviderDefault;
    let mut context_window_tokens = model_defaults
        .and_then(|defaults| defaults.context_window_tokens)
        .unwrap_or(provider.context_window_tokens);
    let mut context_source = RuntimeValueSource::ProviderDefault;
    let mut output_reserve_tokens = model_defaults
        .and_then(|defaults| defaults.output_reserve_tokens)
        .unwrap_or(provider.output_reserve_tokens);
    let mut output_source = RuntimeValueSource::ProviderDefault;
    if same_parent_model {
        if let Some(value) = parent.tool_mode {
            tool_mode = value;
            tool_mode_source = RuntimeValueSource::ParentTurn;
        }
        if let Some(value) = parent.context_window_tokens.filter(|value| *value > 0) {
            context_window_tokens = value;
            context_source = RuntimeValueSource::ParentTurn;
        }
        if let Some(value) = parent.output_reserve_tokens.filter(|value| *value > 0) {
            output_reserve_tokens = value;
            output_source = RuntimeValueSource::ParentTurn;
        }
    }
    if let Some(overrides) = per_spawn_override {
        if let Some(value) = overrides.tool_mode {
            tool_mode = value;
            tool_mode_source = RuntimeValueSource::SpawnOverride;
        }
        if let Some(value) = overrides.context_window_tokens.filter(|value| *value > 0) {
            context_window_tokens = value;
            context_source = RuntimeValueSource::SpawnOverride;
        }
        if let Some(value) = overrides.output_reserve_tokens.filter(|value| *value > 0) {
            output_reserve_tokens = value;
            output_source = RuntimeValueSource::SpawnOverride;
        }
    }

    Ok(ResolvedAgentRuntime {
        provider_id,
        model,
        generation,
        system_prompt,
        max_iterations,
        permission_mode,
        tools_blocked,
        tool_mode,
        context_window_tokens,
        output_reserve_tokens,
        provenance: AgentRuntimeProvenance {
            provider_id: provider_source,
            model: model_source,
            generation: generation_source,
            system_prompt: system_prompt_source,
            max_iterations: max_iterations_source,
            permission_mode: permission_source,
            tools_blocked: tools_source,
            tool_mode: tool_mode_source,
            context_window_tokens: context_source,
            output_reserve_tokens: output_source,
        },
    })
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

    // No built-in type carries a step ceiling (decision of 10-12). The numbers
    // that used to live here — plan 20, explore 15, review 25, execute 50,
    // build 500 — ended a turn whenever the outer loop could not refill the
    // batch, which is a stop by count nobody typed. A ceiling belongs to the
    // person (`max_steps`, «Máx. pasos» in the agent's file).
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
            max_iterations: None,
            generation: GenerationConfig::default(),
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
            max_iterations: None,
            generation: GenerationConfig::default(),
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
            max_iterations: None,
            generation: GenerationConfig::default(),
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
            max_iterations: None,
            generation: GenerationConfig::default(),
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
            max_iterations: None,
            generation: GenerationConfig::default(),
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
            max_iterations: None,
            generation: GenerationConfig::default(),
            recommended_model: None,
            tools_blocked: vec!["plan_write".into(), "plan_edit".into()],
            conversation_starters: vec![],
            knowledge: vec![],
            mcp: vec![],
        },
    );

    // Deep Research (web, per-turn toggle) — a methodology switch, not a model
    // switch: same loop discipline on any model. Read-only (Plan), long budget,
    // plan tools ALLOWED (the plan IS the research plan; `propose_plan` is the
    // gate that puts it in front of the user). NOT `investigate`: that def is
    // codebase-oriented, 15 iterations, and blocks the plan tools this loop
    // depends on.
    defs.insert(
        "research".into(),
        AgentDefinition {
            name: "research".into(),
            description: "Deep Research methodology: plans, searches, reads and writes a cited report — plan first, user approves, evidence-grounded loop.".into(),
            system_prompt: include_str!("../../../prompts/modes/deep_research.md").into(),
            permission_mode: PermissionMode::Plan,
            max_iterations: None,
            generation: GenerationConfig::default(),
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
            max_iterations: None,
            generation: GenerationConfig::default(),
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
        assert!(builtin_agent_definition("research").is_some());
    }

    /// No built-in agent carries a step ceiling any more (decision of 10-12).
    ///
    /// The profiles shipped with numbers of their own — plan 20, explore 15,
    /// review 25, execute 50, build 500 — and those numbers ended a turn
    /// whenever the outer loop could not refill the batch. A ceiling is the
    /// person's (`max_steps`, «Máx. pasos» in the agent's file) or nobody's.
    #[test]
    fn no_builtin_agent_declares_a_step_ceiling() {
        for name in [
            "plan",
            "explore",
            "review",
            "build",
            "execute",
            "investigate",
            "research",
            "swarm",
        ] {
            let def = builtin_agent_definition(name).expect("the builtin exists");
            assert_eq!(
                def.max_iterations, None,
                "`{name}` must not cap steps by default"
            );
        }
    }

    /// The Deep Research agent (spec §B4): read-only plan mode, long budget,
    /// deterministic temperature, thinking on — and the plan tools OPEN, since
    /// plan_write/plan_edit ARE the research plan. The approval gate is a tool
    /// of its own, `propose_plan`; see the test below.
    #[test]
    fn research_definition_has_sane_budgets_and_plan_tools_unblocked() {
        let def = builtin_agent_definition("research").expect("research definition exists");
        assert_eq!(def.permission_mode, PermissionMode::Plan);
        // No step ceiling of its own: the budget that used to be sixty calls
        // was a stop by count nobody asked for (decision of 10-12).
        assert_eq!(def.max_iterations, None);
        assert!(
            !def.tools_blocked.iter().any(|t| t == "plan_write"),
            "`research` must NOT block plan_write"
        );
        assert!(
            !def.tools_blocked.iter().any(|t| t == "plan_edit"),
            "`research` must NOT block plan_edit"
        );
        assert!(
            def.system_prompt.contains("RESEARCH agent"),
            "the methodology prompt must be embedded: {}",
            def.system_prompt
        );
        assert!(
            def.system_prompt.contains("{max_tool_calls}"),
            "the budget placeholder must survive for run-time substitution"
        );
    }

    /// The approval gate is `propose_plan`, not `ask_user`.
    ///
    /// `ask_user` means "ask the human something", so a model handed it to
    /// present a plan writes the plan's own sub-questions as questions for the
    /// human and then narrates an approval nobody gave. It stays in the roster
    /// — a genuinely ambiguous request still deserves a clarification — but the
    /// prompt must never call it the gate.
    #[test]
    fn the_research_prompt_gates_on_propose_plan_and_keeps_ask_user_for_clarifications() {
        let def = builtin_agent_definition("research").expect("research definition exists");
        assert!(
            !def.tools_blocked.iter().any(|t| t == "propose_plan"),
            "`research` must NOT block propose_plan — it is this run's own gate"
        );
        assert!(
            def.system_prompt.contains("propose_plan"),
            "the methodology prompt must send the model to the gate tool"
        );
        assert!(
            def.system_prompt.contains("ask_user"),
            "ask_user stays available for a genuine clarification"
        );
        assert!(
            !def.system_prompt.contains("ask_user to put the plan"),
            "ask_user must no longer be presented as the approval gate"
        );
        assert!(
            def.system_prompt.contains("never approves"),
            "the prompt must say plainly that ask_user approves nothing"
        );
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

    /// A role is not a model. The built-in roles used to carry Qwen's local
    /// sampling (temperature 0.6/1.0, presence_penalty 0.0/1.5) and a thinking
    /// switch, and every request sent them to whatever model was in use.
    /// `build` — the agent behind auto and yolo — sent `enable_thinking:
    /// false`, and PrimaLabs' MiMo honoured it: a whole yolo session of a
    /// reasoning model that never reasoned and kept re-running the same
    /// command (2026-10-07/08; measured: MiMo reasons on every request without
    /// that key, and stops with it). Sampling is per model (agreed
    /// 2026-09-27, `diseno/2026-09-27-datos-de-modelo-fuera-de-models-dev.md`
    /// §3) and thinking is the person's `/effort`, so a role sets neither.
    #[test]
    fn no_builtin_role_imposes_sampling_or_thinking() {
        for (name, def) in builtin_agent_definitions() {
            let g = &def.generation;
            assert_eq!(g.temperature, None, "{name} sets a temperature");
            assert_eq!(g.top_p, None, "{name} sets top_p");
            assert_eq!(g.top_k, None, "{name} sets top_k");
            assert_eq!(g.presence_penalty, None, "{name} sets presence_penalty");
            assert_eq!(g.min_p, None, "{name} sets min_p");
            assert_eq!(g.enable_thinking, None, "{name} switches thinking");
            assert_eq!(g.reasoning_effort, None, "{name} sets an effort");
        }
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

    fn runtime_fixture() -> ParentAgentRuntime {
        let mut providers = BTreeMap::new();
        providers.insert(
            "openai".into(),
            ProviderRuntimeDefaults {
                provider_id: "openai".into(),
                default_model: "gpt-5.6-sol".into(),
                generation: GenerationConfig {
                    temperature: Some(0.7),
                    top_p: Some(0.95),
                    reasoning_effort: Some("xhigh".into()),
                    ..Default::default()
                },
                tool_mode: blazer_common::llm::ToolMode::Native,
                context_window_tokens: 400_000,
                output_reserve_tokens: 128_000,
                models: BTreeMap::from([(
                    "gpt-5.6-luna".into(),
                    ModelRuntimeDefaults {
                        context_window_tokens: Some(400_000),
                        output_reserve_tokens: Some(128_000),
                        ..Default::default()
                    },
                )]),
            },
        );
        providers.insert(
            "openrouter".into(),
            ProviderRuntimeDefaults {
                provider_id: "openrouter".into(),
                default_model: "deepseek/deepseek-v3.2".into(),
                generation: GenerationConfig {
                    temperature: Some(0.4),
                    ..Default::default()
                },
                tool_mode: blazer_common::llm::ToolMode::Text,
                context_window_tokens: 164_000,
                output_reserve_tokens: 32_000,
                models: BTreeMap::new(),
            },
        );
        providers.insert(
            "anthropic".into(),
            ProviderRuntimeDefaults {
                provider_id: "anthropic".into(),
                default_model: "claude-opus-4-1".into(),
                generation: GenerationConfig::default(),
                tool_mode: blazer_common::llm::ToolMode::Native,
                context_window_tokens: 200_000,
                output_reserve_tokens: 32_000,
                models: BTreeMap::new(),
            },
        );
        providers.insert(
            "local".into(),
            ProviderRuntimeDefaults {
                provider_id: "local".into(),
                default_model: "qwen3-coder".into(),
                generation: GenerationConfig::default(),
                tool_mode: blazer_common::llm::ToolMode::Text,
                context_window_tokens: 131_072,
                output_reserve_tokens: 16_384,
                models: BTreeMap::new(),
            },
        );
        ParentAgentRuntime {
            default_provider_id: "openai".into(),
            providers,
            provider_id: Some("openai".into()),
            model: Some("gpt-5.6-sol".into()),
            generation: GenerationConfig {
                reasoning_effort: Some("high".into()),
                ..Default::default()
            },
            system_prompt: Some("parent prompt".into()),
            max_iterations: Some(500),
            permission_mode: Some(PermissionMode::BypassPermissions),
            tools_blocked: Some(Vec::new()),
            tool_mode: Some(blazer_common::llm::ToolMode::Native),
            context_window_tokens: Some(400_000),
            output_reserve_tokens: Some(128_000),
        }
    }

    fn execute_definition() -> AgentDefinition {
        let mut definition = builtin_agent_definition("execute").unwrap();
        definition.generation.reasoning_effort = None;
        definition
    }

    #[test]
    fn resolved_runtime_sol_parent_to_luna_low_and_max() {
        let parent = runtime_fixture();
        let builtin = execute_definition();
        for effort in ["low", "max"] {
            let profile = UserAgentProfile {
                base: "execute".into(),
                model: Some("gpt-5.6-luna".into()),
                generation: GenerationConfig {
                    reasoning_effort: Some(effort.into()),
                    ..Default::default()
                },
                ..Default::default()
            };
            let resolved =
                resolve_agent_runtime(&parent, &builtin, None, Some(("luna", &profile)), None)
                    .unwrap();
            assert_eq!(resolved.provider_id, "openai");
            assert_eq!(resolved.model, "gpt-5.6-luna");
            assert_eq!(
                resolved.generation.reasoning_effort.as_deref(),
                Some(effort)
            );
            assert_eq!(
                resolved.provenance.generation.reasoning_effort,
                RuntimeValueSource::NamedProfile
            );
        }
    }

    #[test]
    fn a_profile_on_another_provider_resolves_and_an_unknown_one_fails_in_spanish() {
        let mut parent = runtime_fixture();
        parent.providers.insert(
            "deepseek".into(),
            ProviderRuntimeDefaults {
                provider_id: "deepseek".into(),
                default_model: "deepseek-v4".into(),
                tool_mode: blazer_common::llm::ToolMode::Text,
                context_window_tokens: 131_072,
                output_reserve_tokens: 8_192,
                ..Default::default()
            },
        );
        let profile = UserAgentProfile {
            base: "execute".into(),
            provider: Some("deepseek".into()),
            model: Some("deepseek-v4".into()),
            ..Default::default()
        };
        let resolved = resolve_agent_runtime(
            &parent,
            &execute_definition(),
            None,
            Some(("deepseek", &profile)),
            None,
        )
        .expect("a profile on another runtime provider must resolve");
        assert_eq!(resolved.provider_id, "deepseek");
        assert_eq!(resolved.model, "deepseek-v4");

        let missing = UserAgentProfile {
            base: "execute".into(),
            provider: Some("gone".into()),
            ..Default::default()
        };
        let error = resolve_agent_runtime(
            &parent,
            &execute_definition(),
            None,
            Some(("gone", &missing)),
            None,
        )
        .expect_err("a provider this runtime lacks must fail before launch");
        assert!(error.contains("no está disponible"), "{error}");
        assert!(error.contains("deepseek"), "{error}");

        let english = blazer_common::lang::with_spanish(false, || {
            resolve_agent_runtime(
                &parent,
                &execute_definition(),
                None,
                Some(("gone", &missing)),
                None,
            )
        })
        .expect_err("a provider this runtime lacks must fail before launch");
        assert!(
            english.contains("the provider 'gone' is not available in this runtime"),
            "{english}"
        );
        assert!(english.contains("available:") && english.contains("deepseek"), "{english}");
    }

    #[test]
    fn resolved_runtime_routes_explicit_providers_and_thinking_fields() {
        let parent = runtime_fixture();
        let builtin = execute_definition();
        let cases = [
            (
                "openrouter",
                "deepseek/deepseek-v3.2",
                Some("max"),
                Some("max"),
                None,
            ),
            (
                "anthropic",
                "claude-opus-4-1",
                Some("high"),
                Some("high"),
                Some(true),
            ),
            ("local", "qwen3-coder", None, Some("high"), Some(true)),
        ];
        for (provider, model, profile_effort, resolved_effort, thinking) in cases {
            let profile = UserAgentProfile {
                base: "execute".into(),
                provider: Some(provider.into()),
                model: Some(model.into()),
                generation: GenerationConfig {
                    reasoning_effort: profile_effort.map(str::to_string),
                    enable_thinking: thinking,
                    ..Default::default()
                },
                ..Default::default()
            };
            let resolved =
                resolve_agent_runtime(&parent, &builtin, None, Some((provider, &profile)), None)
                    .unwrap();
            assert_eq!(resolved.provider_id, provider);
            assert_eq!(resolved.model, model);
            assert_eq!(
                resolved.generation.reasoning_effort.as_deref(),
                resolved_effort
            );
            // No built-in role switches thinking any more: only what the
            // profile itself said reaches the request.
            assert_eq!(resolved.generation.enable_thinking, thinking);
        }
    }

    #[test]
    fn resolved_runtime_applies_every_precedence_layer_and_tracks_sources() {
        let mut parent = runtime_fixture();
        parent
            .providers
            .get_mut("openai")
            .unwrap()
            .generation
            .temperature = Some(0.1);
        parent.generation.temperature = Some(0.2);
        let mut builtin = execute_definition();
        builtin.generation.temperature = Some(0.3);
        let user = UserAgentGenerationConfig {
            defaults: GenerationConfig {
                temperature: Some(0.4),
                top_p: Some(0.41),
                ..Default::default()
            },
            per_type: BTreeMap::from([(
                "execute".into(),
                GenerationConfig {
                    temperature: Some(0.5),
                    top_k: Some(50),
                    ..Default::default()
                },
            )]),
            profiles: BTreeMap::new(),
        };
        let profile = UserAgentProfile {
            base: "execute".into(),
            model: Some("gpt-5.6-luna".into()),
            system_prompt: Some("profile prompt".into()),
            max_iterations: Some(30),
            generation: GenerationConfig {
                temperature: Some(0.6),
                min_p: Some(0.06),
                ..Default::default()
            },
            ..Default::default()
        };
        let spawn = AgentRuntimeOverride {
            generation: GenerationConfig {
                temperature: Some(0.7),
                presence_penalty: Some(0.07),
                ..Default::default()
            },
            system_prompt: Some("spawn prompt".into()),
            max_iterations: Some(7),
            ..Default::default()
        };
        let resolved = resolve_agent_runtime(
            &parent,
            &builtin,
            Some(&user),
            Some(("luna", &profile)),
            Some(&spawn),
        )
        .unwrap();
        assert_eq!(resolved.generation.temperature, Some(0.7));
        assert_eq!(resolved.generation.top_p, Some(0.41));
        assert_eq!(resolved.generation.top_k, Some(50));
        assert_eq!(resolved.generation.min_p, Some(0.06));
        assert_eq!(resolved.generation.presence_penalty, Some(0.07));
        assert_eq!(resolved.system_prompt, "spawn prompt");
        assert_eq!(resolved.max_iterations, Some(7));
        assert_eq!(
            resolved.provenance.provider_id,
            RuntimeValueSource::ParentTurn
        );
        assert_eq!(resolved.provenance.model, RuntimeValueSource::NamedProfile);
        assert_eq!(
            resolved.provenance.generation.temperature,
            RuntimeValueSource::SpawnOverride
        );
        assert_eq!(
            resolved.provenance.generation.top_p,
            RuntimeValueSource::AgentDefaults
        );
        assert_eq!(
            resolved.provenance.generation.top_k,
            RuntimeValueSource::AgentBase
        );
        assert_eq!(
            resolved.provenance.generation.min_p,
            RuntimeValueSource::NamedProfile
        );
        assert_eq!(
            resolved.provenance.generation.reasoning_effort,
            RuntimeValueSource::ParentTurn
        );
        // Nothing in any layer sets it, so it is left to the provider/model.
        assert_eq!(
            resolved.provenance.generation.enable_thinking,
            RuntimeValueSource::ProviderDefault
        );
        assert_eq!(
            resolved.provenance.system_prompt,
            RuntimeValueSource::SpawnOverride
        );
        assert_eq!(
            resolved.provenance.max_iterations,
            RuntimeValueSource::SpawnOverride
        );
        assert_eq!(
            resolved.provenance.permission_mode,
            RuntimeValueSource::Builtin
        );
        assert_eq!(
            resolved.provenance.tools_blocked,
            RuntimeValueSource::Builtin
        );
        assert_eq!(
            resolved.provenance.context_window_tokens,
            RuntimeValueSource::ProviderDefault
        );
    }

    /// The TUI's agent carries a turn prompt of its own — the list of slash
    /// commands the person can type is the biggest part of it — and it is the
    /// parent turn every child is resolved against. A subagent has no composer,
    /// so a list of orders it cannot run is pure cost on every child request:
    /// the child speaks with its agent type's role prompt instead.
    #[test]
    fn a_child_runtime_gets_its_own_role_prompt_and_not_the_parents_turn_prompt() {
        let mut parent = runtime_fixture();
        parent.system_prompt = Some(
            "TUI BASE\n\nCommands the person can type in the TUI:\n- /help — this list\n- /mode — switch mode"
                .to_string(),
        );

        let resolved =
            resolve_agent_runtime(&parent, &execute_definition(), None, None, None).unwrap();

        assert!(
            resolved.system_prompt.contains("EXECUTE agent"),
            "the child speaks with the role of its own type: {:?}",
            resolved.system_prompt
        );
        assert!(
            !resolved.system_prompt.contains("Commands the person can type"),
            "the coordinator's turn prompt must not ride along into a child: {:?}",
            resolved.system_prompt
        );
    }
}
