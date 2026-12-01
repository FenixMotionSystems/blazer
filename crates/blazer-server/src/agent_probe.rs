//! The trial run of a draft agent: «Probar» in the panel, and `test_agent` for
//! the designer.
//!
//! Until DA3 the «Probar» tab posted the form to `/api/backend/complete` with
//! `[PREVIEW MODE - tools are disabled, describe what you would do instead of
//! executing]` glued to the instructions: another prompt, no tools, no
//! knowledge, the active model, and nothing at all if it failed (P16). What the
//! person saw there was not the agent they were building.
//!
//! Here the draft becomes the same agent a save would write, and the turn is
//! composed the way a chat with that agent is: Blazer's prompt for a web chat,
//! the agent's instructions, the project's knowledge manifest, the same tool
//! list with the same blocked names. The one difference is deliberate: a call
//! that would leave Blazer — mail, GitHub, storage, contacts, the paid image and
//! video generation — is answered instead of made (answer 3 of the design's §5).

use std::sync::Arc;

use blazer_common::{ClientSurface, PromptExecutionMode, PromptWorkload};
use blazer_core::agent::draft::Draft;
use blazer_core::agent_profile::{AgentDefinition, PermissionMode};
use blazer_core::protocol::AgentMessage;

use crate::backend::{BackendProviderHandle, BackendRouteHandles};

/// Steps a trial may take when the agent does not ask for fewer. A trial is one
/// message and an answer: twelve tool calls is already a long one.
pub const PROBE_DEFAULT_STEPS: usize = 12;

/// The ceiling, whatever the agent says. An agent saved with 200 steps would
/// otherwise turn one click on «Probar» into a 200-call bill.
pub const PROBE_MAX_STEPS: usize = 20;

/// How long a trial may take before it is cancelled. Long enough for a slow
/// local model over a document; short enough that the panel is not a spinner
/// forever.
const PROBE_TIMEOUT_SECS: u64 = 240;

/// The agent a draft describes, in the shape a saved agent file has.
///
/// Names differ on purpose: the draft calls the instructions `instructions` and
/// the file calls them `system_prompt`, because the file is read by the agent
/// loop and the draft by a model. This is the only place that translates.
pub fn definition_from_draft(draft: &Draft) -> AgentDefinition {
    AgentDefinition {
        name: draft
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("Agent without a name")
            .to_string(),
        description: draft.description.clone().unwrap_or_default(),
        system_prompt: draft.instructions.clone().unwrap_or_default(),
        // Not the agent's own mode: see `run_probe`. A trial has nobody to
        // approve a call, and what could leave Blazer is simulated anyway.
        permission_mode: PermissionMode::Default,
        max_iterations: draft.max_steps.filter(|steps| *steps > 0),
        generation: Default::default(),
        recommended_model: draft.recommended_model.clone(),
        tools_blocked: draft.tools_blocked.clone(),
        conversation_starters: draft.conversation_starters.clone(),
        knowledge: Vec::new(),
        mcp: Vec::new(),
    }
}

/// The system prompt a trial sends: the same composition a chat with the saved
/// agent gets, from the same function (`agentes::compose_agent_system_prompt`).
pub fn probe_system_prompt(
    base: &str,
    draft: &Draft,
    project_root: Option<&std::path::Path>,
) -> String {
    crate::agentes::compose_agent_system_prompt(
        base.to_string(),
        Some(&definition_from_draft(draft)),
        project_root,
    )
}

/// The step budget of one trial: the agent's own when it asks for fewer, never
/// more than [`PROBE_MAX_STEPS`].
pub fn probe_steps(definition: &AgentDefinition) -> usize {
    match definition.max_iterations {
        Some(steps) if steps > 0 => steps.min(PROBE_MAX_STEPS),
        _ => PROBE_DEFAULT_STEPS,
    }
}

/// What one trial did, for the panel and for the designer.
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReport {
    pub answer: String,
    /// The tools the agent called, in order and repeats included: two searches
    /// and one read is what the person should see it spent.
    pub tools: Vec<String>,
    pub model: String,
    pub tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Model calls the turn made before it answered.
    pub steps: u32,
}

impl ProbeReport {
    /// The same report as the designer reads it: what the agent said, what it
    /// used, what it cost, and the promise that nothing left Blazer.
    pub fn as_tool_text(&self) -> String {
        let tools = if self.tools.is_empty() {
            "none".to_string()
        } else {
            self.tools.join(", ")
        };
        format!(
            "The agent answered:\n\n{}\n\nModel: {}. Tools it called: {tools}. This trial cost \
             {} tokens ({} in, {} out). Nothing left Blazer: any call that would have — mail, \
             GitHub, storage, contacts, a paid image or video — was answered instead of made.",
            self.answer.trim(),
            self.model,
            self.tokens,
            self.input_tokens,
            self.output_tokens,
        )
    }
}

/// Everything a probe needs to reach the live server: the state it reads and
/// the project the agent belongs to. Built where the state is (the route, the
/// designer's turn) and carried by the desk, so `test_agent` does not have to
/// re-read the world to answer.
pub struct ProbeSite {
    pub state: Arc<crate::AppState>,
    pub project_slug: Option<String>,
}

impl ProbeSite {
    /// The provider the agent would talk to, and the routes around it.
    ///
    /// The agent's recommended model when that name resolves — `provider/model`,
    /// or a bare model the configured providers list — else the active one,
    /// which is what a chat falls back to as well.
    async fn provider(
        &self,
        recommended: Option<&str>,
    ) -> anyhow::Result<(BackendProviderHandle, BackendRouteHandles)> {
        let routes = self.state.backend.route_handles().await?;
        let Some(name) = recommended.map(str::trim).filter(|name| !name.is_empty()) else {
            return Ok((routes.agent.clone(), routes));
        };
        let (pid, model) = match name.split_once('/') {
            Some((provider, rest)) if !rest.is_empty() => (provider, Some(rest)),
            _ => (name, None),
        };
        let resolved = match self.state.backend.provider_handle_for(pid, model).await {
            Ok(handle) => Ok(handle),
            Err(_) => self.state.backend.provider_handle_for_model(name).await,
        };
        match resolved {
            Ok(handle) => Ok((handle, routes)),
            Err(error) => {
                tracing::warn!(
                    %error,
                    model = %name,
                    "trial run: the agent's model does not resolve; using the active one"
                );
                Ok((routes.agent.clone(), routes))
            }
        }
    }
}

/// Run the draft agent once, for real, and report what it did.
pub async fn run_probe(
    site: &ProbeSite,
    designer_session_id: &str,
    draft: &Draft,
    message: &str,
) -> anyhow::Result<ProbeReport> {
    let definition = definition_from_draft(draft);
    let sessions_dir =
        crate::sessions_dir_for_surface(&site.state.config, Some(ClientSurface::Web));
    let project_root = crate::project_root_for_slug(
        &crate::agentes::projects_root(&site.state),
        site.project_slug.as_deref(),
    );

    // The trial is its own ephemeral session, under the designer session it
    // belongs to: it goes away with that session, it never enters the session
    // index, and two trials of the same draft cannot read each other's history.
    let probe_id = format!("probe-{}", uuid::Uuid::new_v4());
    let store_dir = blazer_core::session_state_dir(&sessions_dir, designer_session_id).join("probe");
    std::fs::create_dir_all(&store_dir)?;
    let worktrees_root = std::path::PathBuf::from(&site.state.config.storage.worktrees_dir);
    let probe_workspace = crate::files::session_workspace_dir(&worktrees_root, &probe_id);
    let _ = crate::files::ensure_session_workspace(
        &worktrees_root,
        &probe_id,
        site.project_slug.as_deref(),
    )
    .await;

    let (active_backend, routes) = site.provider(definition.recommended_model.as_deref()).await?;
    let provider = Arc::clone(&active_backend.client);

    // The prompt: a web chat's own, then the agent's words, then the project's
    // documents — the same three pieces a chat turn composes, by the same
    // function (see `agentes::compose_agent_system_prompt`).
    let (base_prompt, memory_prompt) = crate::prompt_for(
        &site.state.config,
        ClientSurface::Web,
        PromptWorkload::Chat,
        PromptExecutionMode::Server,
        Some(&probe_workspace),
        false,
    );
    let base_prompt = crate::append_runtime_context(base_prompt, None);
    let system_prompt = probe_system_prompt(&base_prompt, draft, project_root.as_deref());

    // The tools: the web chat's own list, with the agent's blocked names on top,
    // so the trial calls exactly what a chat with this agent could call.
    let manifest = crate::host_capabilities::build_host_capabilities_manifest(
        &site.state.config,
        &routes,
        ClientSurface::Web,
        PromptWorkload::Chat,
        Some(&probe_id),
        site.project_slug.as_deref(),
        None,
        None,
        None,
        None,
        &definition.tools_blocked,
        false,
        None,
    );
    let hint = crate::host_capabilities::build_host_capabilities_prompt_hint(&manifest);
    let manifest_str = serde_json::to_string_pretty(&manifest)?;

    let cancel = tokio_util::sync::CancellationToken::new();
    let mut builder = blazer_core::agent::AgentBuilder::new()
        .main_provider(provider)
        .context_window_tokens(active_backend.config.context_size_for_active_model() as usize)
        .output_reserve_tokens(
            active_backend
                .config
                .max_output_tokens_for_active_model()
                .unwrap_or(blazer_common::llm::DEFAULT_MAX_OUTPUT_TOKENS) as usize,
        )
        .session_store_dir(store_dir)
        .workspace_root(crate::files::workspace_root_dir(&worktrees_root))
        .workspace_dir(probe_workspace)
        .plans_scope(blazer_core::PlansScope::Session)
        .tool_runtime_hint(hint)
        .host_capabilities_manifest(manifest_str)
        .system_prompt(system_prompt)
        .session_id(probe_id.clone())
        // Nobody is on the other side of a trial: a call that asks the person a
        // question would wait for an answer nobody can give.
        .with_ask_user_tool_enabled(false)
        .search_keys(
            site.state.backend.resolve_search_keys(
                &site.state.config.tools,
                &*site.state.search_tiers.read().await,
            ),
        )
        // A trial is not a place to approve things: the person pressed «Probar»,
        // and what could leave Blazer is simulated anyway.
        .permission_mode(PermissionMode::BypassPermissions)
        .probe_mode(true)
        .cancel_token(cancel.clone())
        .max_iterations(probe_steps(&definition))
        .skills_enabled(false)
        .user_generation(site.state.config.agent.generation.clone())
        .provider_catalog(
            site.state
                .config
                .normalized_provider_configs()
                .iter()
                .map(|(pid, llm_cfg)| (pid.clone(), llm_cfg.to_provider_config_for(pid)))
                .collect(),
        )
        .model_name(
            active_backend
                .config
                .model_name
                .clone()
                .unwrap_or_else(|| definition.name.clone()),
        )
        .provider_id(active_backend.id.clone())
        .tool_mode(active_backend.config.tool_mode_for_active_model());
    if let Some(memory_prompt) = memory_prompt {
        builder = builder.memory_prompt(memory_prompt);
    }
    if let Some(slug) = site.project_slug.as_deref() {
        builder = builder.project_slug(slug.to_string());
        if let Some(engine) = crate::agentes::rag_engine_for(&site.state).await {
            builder = builder.knowledge_search(Arc::new(
                crate::knowledge_search_impl::ServerKnowledgeSearch::new(
                    engine,
                    crate::agentes::projects_root(&site.state),
                ),
            ));
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<AgentMessage>(64);
    let mut agent = builder.build(tx)?;
    let asked = message.trim().to_string();
    let run = tokio::spawn(async move {
        agent
            .run_autonomous_loop_with_display(asked.clone(), asked)
            .await
    });

    let mut report = ProbeReport {
        model: active_backend
            .config
            .model_name
            .clone()
            .unwrap_or_else(|| active_backend.id.clone()),
        ..Default::default()
    };
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(PROBE_TIMEOUT_SECS));
    tokio::pin!(deadline);
    let mut timed_out = false;
    loop {
        tokio::select! {
            incoming = rx.recv() => match incoming {
                Some(AgentMessage::ResponseChunk(chunk)) => report.answer.push_str(&chunk),
                Some(AgentMessage::ToolRequest { tool_name, .. }) => report.tools.push(tool_name),
                Some(AgentMessage::ResponseComplete {
                    tokens_used,
                    turn_input_tokens,
                    turn_output_tokens,
                    ..
                }) => {
                    report.tokens = tokens_used as u64;
                    report.input_tokens = turn_input_tokens;
                    report.output_tokens = turn_output_tokens;
                    report.steps += 1;
                }
                Some(_) => {}
                None => break,
            },
            _ = &mut deadline => {
                timed_out = true;
                cancel.cancel();
                break;
            }
        }
    }
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), run).await;
    if timed_out {
        anyhow::bail!(
            "the trial ran past {PROBE_TIMEOUT_SECS} s and was stopped. It had said: {}",
            if report.answer.trim().is_empty() {
                "(nothing yet)".to_string()
            } else {
                report.answer.trim().to_string()
            }
        );
    }
    match result {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => return Err(error),
        Ok(Err(join)) => return Err(anyhow::anyhow!("the trial's turn failed: {join}")),
        Err(_) => anyhow::bail!("the trial's turn did not stop after it answered"),
    }
    if report.answer.trim().is_empty() {
        report.answer = "(the agent answered with nothing)".to_string();
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "You are Blazer. Answer in the person's language.";

    fn tempdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blazer-probe-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn draft() -> Draft {
        Draft {
            name: Some("Traductor".into()),
            description: Some("Traduce textos largos al inglés.".into()),
            instructions: Some("You are the editor of a small travel magazine.".into()),
            recommended_model: Some("local/inkling".into()),
            tools_blocked: vec!["mail_write".into()],
            conversation_starters: vec!["Traduce esto".into()],
            max_steps: Some(3),
            manual_changes: Vec::new(),
        }
    }

    /// DA3, task 1: the trial is worth nothing unless it is the same agent. The
    /// chat's side goes through the disk — the draft is saved as «Guardar»
    /// would save it, and read back the way a chat turn reads it — and the
    /// probe's side goes through the draft. Same prompt, character for
    /// character, including the project's knowledge manifest.
    #[test]
    fn the_probe_is_given_the_same_prompt_a_chat_with_that_agent_gets() {
        let project = tempdir("prompt");
        let knowledge = project.join(".blazer").join("knowledge");
        std::fs::create_dir_all(&knowledge).unwrap();
        std::fs::write(knowledge.join("tarifas-2026.md"), "# Tarifas\n\nPrecios.\n").unwrap();

        let saved = definition_from_draft(&draft());
        crate::agentes::save_project_agent_by_slug(&project, "traductor", &saved).unwrap();
        let as_a_chat_reads_it =
            crate::agentes::load_project_agent_by_slug(&project, Some("traductor"))
                .expect("the saved agent");
        let chat = crate::agentes::compose_agent_system_prompt(
            BASE.to_string(),
            Some(&as_a_chat_reads_it),
            Some(&project),
        );
        let probe = probe_system_prompt(BASE, &draft(), Some(&project));

        assert_eq!(chat, probe, "the trial must read the prompt of the real chat");
        assert!(
            probe.contains("You are the editor of a small travel magazine."),
            "the agent's own words are in the trial's prompt: {probe}"
        );
        // The manifest names a document by its stem — that is what
        // `knowledge_read` takes — so this is the name the designer is told to
        // write into the instructions.
        assert!(
            probe.contains("tarifas-2026"),
            "the project's documents are in the trial's prompt too: {probe}"
        );
        // The control: the same function with no agent is a different prompt,
        // so the equality above is not two empty strings agreeing.
        assert_ne!(
            chat,
            crate::agentes::compose_agent_system_prompt(BASE.to_string(), None, Some(&project))
        );
    }

    /// The draft is not the file: this is the one place that maps one onto the
    /// other, and the fields that do not line up by name line up here.
    #[test]
    fn the_draft_becomes_the_agent_a_save_would_write() {
        let definition = definition_from_draft(&draft());
        assert_eq!(definition.name, "Traductor");
        assert_eq!(definition.description, "Traduce textos largos al inglés.");
        assert_eq!(
            definition.system_prompt,
            "You are the editor of a small travel magazine."
        );
        assert_eq!(definition.recommended_model.as_deref(), Some("local/inkling"));
        assert_eq!(definition.tools_blocked, vec!["mail_write".to_string()]);
        assert_eq!(
            definition.conversation_starters,
            vec!["Traduce esto".to_string()]
        );
        assert_eq!(definition.max_iterations, Some(3));

        // An empty draft still makes an agent worth running: the trial answers
        // with Blazer's prompt and says so, instead of refusing.
        let empty = definition_from_draft(&Draft::default());
        assert!(
            !empty.name.trim().is_empty(),
            "a trial needs a name to paint"
        );
        assert!(empty.system_prompt.trim().is_empty());
        assert!(empty.tools_blocked.is_empty());
    }

    /// A trial spends tokens and runs tools for real, so it has a ceiling: the
    /// agent's own steps when it has fewer, and never more than the trial cap.
    #[test]
    fn a_probe_runs_on_the_agents_steps_or_the_trial_cap() {
        let with_steps = |steps: Option<usize>| AgentDefinition {
            name: "Traductor".into(),
            description: String::new(),
            system_prompt: String::new(),
            permission_mode: Default::default(),
            max_iterations: steps,
            generation: Default::default(),
            recommended_model: None,
            tools_blocked: Vec::new(),
            conversation_starters: Vec::new(),
            knowledge: Vec::new(),
            mcp: Vec::new(),
        };
        assert_eq!(probe_steps(&with_steps(Some(3))), 3);
        assert_eq!(probe_steps(&with_steps(Some(200))), PROBE_MAX_STEPS);
        assert_eq!(probe_steps(&with_steps(Some(0))), PROBE_DEFAULT_STEPS);
        assert_eq!(probe_steps(&with_steps(None)), PROBE_DEFAULT_STEPS);
    }
}
