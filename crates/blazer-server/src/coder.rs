use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use blazer_core::protocol::HostMessage;

use blazer_common::{
    build_system_prompt_with_workspace, llm::create_provider, llm::ProviderConfig,
    PromptExecutionMode, PromptWorkload,
};
use blazer_core::{AgentBuilder, WorkspaceChangeHook};

use crate::host_capabilities::{
    build_host_capabilities_manifest, build_host_capabilities_prompt_hint,
};
use crate::AppState;
use crate::{github, mcp_config};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoderJob {
    pub id: String,
    pub session_id: String,
    pub repo: String,
    pub base_branch: String,
    pub agent_branch: String,
    pub status: CoderJobStatus,
    pub created_at: DateTime<Utc>,
    #[serde(skip)]
    pub progress_tx: Option<broadcast::Sender<String>>,
    /// Cancels the running agent loop (hard stop — leaves the worktree on disk).
    #[serde(skip)]
    pub cancel: Option<CancellationToken>,
    /// Injects a clarification as a user turn at the next iteration boundary,
    /// WITHOUT interrupting the agent.
    #[serde(skip)]
    pub injection_tx: Option<mpsc::UnboundedSender<String>>,
    /// Host control channel: delivers Cancel and answers to AskUserQuestion
    /// (UserInputResponse) to the running agent.
    #[serde(skip)]
    pub host_tx: Option<mpsc::UnboundedSender<HostMessage>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoderJobStatus {
    Cloning,
    Running,
    Done { pr_url: Option<String> },
    Error { message: String },
    Cancelled,
}

pub struct CoderManager {
    pub jobs: RwLock<std::collections::HashMap<String, CoderJob>>,
}

impl CoderManager {
    pub fn new() -> Self {
        Self {
            jobs: RwLock::new(std::collections::HashMap::new()),
        }
    }
}

pub async fn launch_coder_job(
    state: Arc<AppState>,
    session_id: String,
    repo: String,
    base_branch: String,
    prompt: String,
    token: String,
    provider_override: Option<ProviderConfig>,
) -> Result<(String, broadcast::Receiver<String>)> {
    let job_id = uuid::Uuid::new_v4().to_string();
    let agent_branch = format!("blazer-auto-{}", job_id.chars().take(8).collect::<String>());
    let (progress_tx, progress_rx) = broadcast::channel::<String>(512);

    // Interactive control handles (Stop / clarify / answer-question). The job
    // keeps the senders; the receivers are moved into the agent loop.
    let cancel = CancellationToken::new();
    let (injection_tx, injection_rx) = mpsc::unbounded_channel::<String>();
    let (host_tx, host_rx) = mpsc::unbounded_channel::<HostMessage>();

    let job = CoderJob {
        id: job_id.clone(),
        session_id: session_id.clone(),
        repo: repo.clone(),
        base_branch: base_branch.clone(),
        agent_branch: agent_branch.clone(),
        status: CoderJobStatus::Cloning,
        created_at: Utc::now(),
        progress_tx: Some(progress_tx.clone()),
        cancel: Some(cancel.clone()),
        injection_tx: Some(injection_tx),
        host_tx: Some(host_tx),
    };

    state
        .coder_manager
        .jobs
        .write()
        .await
        .insert(job_id.clone(), job);

    let state_c = Arc::clone(&state);
    let job_id_c = job_id.clone();
    let session_id_c = session_id;
    let repo_c = repo;
    let base_branch_c = base_branch;
    let agent_branch_c = agent_branch;
    let prompt_c = prompt;
    let token_c = token;
    let tx_c = progress_tx.clone();

    tokio::spawn(async move {
        if let Err(e) = run_coder_job_pipeline(
            state_c.clone(),
            session_id_c,
            job_id_c.clone(),
            repo_c,
            base_branch_c,
            agent_branch_c,
            prompt_c,
            token_c,
            provider_override,
            tx_c.clone(),
            cancel,
            injection_rx,
            host_rx,
        )
        .await
        {
            warn!("Coder job {} failed: {}", job_id_c, e);
            let mut w = state_c.coder_manager.jobs.write().await;
            if let Some(j) = w.get_mut(&job_id_c) {
                j.status = CoderJobStatus::Error {
                    message: e.to_string(),
                };
            }
            // Signal completion to any subscriber
            let _ = tx_c.send(format!("[ERROR] {}", e));
        }
    });

    Ok((job_id, progress_rx))
}

async fn run_coder_job_pipeline(
    state: Arc<AppState>,
    session_id: String,
    job_id: String,
    repo: String,
    base_branch: String,
    agent_branch: String,
    prompt: String,
    token: String,
    provider_override: Option<ProviderConfig>,
    progress_tx: broadcast::Sender<String>,
    cancel: CancellationToken,
    injection_rx: mpsc::UnboundedReceiver<String>,
    host_rx: mpsc::UnboundedReceiver<HostMessage>,
) -> Result<()> {
    info!("Starting Coder Job: {} -> {}", repo, agent_branch);

    let storage_root = PathBuf::from(&state.config.storage.worktrees_dir);
    let repo_dir = storage_root.join("coder").join(&job_id);

    // 1. Clone repository.
    //
    // Inject the GitHub token via GIT_CONFIG_* env (an http.extraHeader auth
    // header) with a TOKEN-FREE URL, instead of embedding it in the clone URL.
    // Embedding it (https://<token>@github.com/…) leaks the token via
    // `ps`/`/proc/<pid>/cmdline` to other host users and persists it in the
    // worktree's .git/config. /proc/<pid>/environ is owner-readable only.
    let clean_url = format!("https://github.com/{}.git", repo);
    let Some(repo_dir_str) = repo_dir.to_str() else {
        anyhow::bail!("worktree path is not valid UTF-8: {}", repo_dir.display());
    };
    let (git_cfg_key, git_cfg_val) = git_auth_config(&token);
    let clone_status = Command::new("git")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", &git_cfg_key)
        .env("GIT_CONFIG_VALUE_0", &git_cfg_val)
        .args([
            "clone",
            "--depth",
            "1",
            "-b",
            &base_branch,
            &clean_url,
            repo_dir_str,
        ])
        .status()?;

    if !clone_status.success() {
        anyhow::bail!("Failed to clone repository. Check branch name or permissions.");
    }

    // 2. Create the working branch
    let checkout_status = Command::new("git")
        .current_dir(&repo_dir)
        .args(["checkout", "-b", &agent_branch])
        .status()?;

    if !checkout_status.success() {
        anyhow::bail!("Failed to create agent branch");
    }

    // Mark as running
    {
        let mut w = state.coder_manager.jobs.write().await;
        if let Some(j) = w.get_mut(&job_id) {
            j.status = CoderJobStatus::Running;
        }
    }

    let provider = if let Some(cfg) = provider_override {
        create_provider(cfg)
    } else {
        let backend_routes = state.backend.route_handles().await?;
        Arc::clone(&backend_routes.agent.client)
    };
    // Still need backend_routes for vision — fetch separately if override was used
    let backend_routes = state.backend.route_handles().await?;

    let surface = blazer_common::ClientSurface::Web;
    let workload = PromptWorkload::Autonomous;

    let profile = blazer_common::PromptProfile {
        assistant_name: state.config.agent.assistant_name.clone(),
        surface,
        workload,
        execution_mode: PromptExecutionMode::Server,
        additional_instructions: state.config.agent.system_prompt.clone(),
    };
    let system_prompt = build_system_prompt_with_workspace(&profile, Some(repo_dir.as_path()));

    let mut host_capabilities_manifest = build_host_capabilities_manifest(
        &state.config,
        &backend_routes,
        surface,
        workload,
        Some(&session_id),
        // Autonomous coder operates on a local repo worktree, not the runner sidecar.
        None,
        None,
        None,
        None,
        &[],
    );
    // The autonomous coder clones into a JOB-scoped dir (storage/coder/<job_id>),
    // not the session's standard repo worktree (storage/.../sessions/<sid>/repo).
    // The manifest defaults `repoDir` to the latter, so workspace_exec landed its
    // git_lab cwd on an empty/non-existent path AND the bubblewrap jail bind-mounts
    // `repoDir` only if it exists — meaning the agent's sandbox never saw the cloned
    // code ("repo not accessible through standard paths"). Point repoDir at the
    // ACTUAL clone path so both the cwd and the bind-mount resolve to the repo.
    if let Some(ws) = host_capabilities_manifest
        .get_mut("workspace")
        .and_then(|w| w.as_object_mut())
    {
        ws.insert(
            "repoDir".to_string(),
            serde_json::Value::String(repo_dir.display().to_string()),
        );
    }
    let host_capabilities_prompt_hint =
        build_host_capabilities_prompt_hint(&host_capabilities_manifest);
    let host_manifest_str = serde_json::to_string_pretty(&host_capabilities_manifest)
        .unwrap_or_else(|_| "{}".to_string());

    let session_store_dir = crate::sessions_dir_for_surface(&state.config, Some(surface));

    let (agent_tx, mut agent_rx) = mpsc::channel(64);

    let mut builder = AgentBuilder::new()
        .main_provider(provider)
        .context_window_tokens(backend_routes.agent.config.context_size_for_active_model() as usize)
        .session_store_dir(session_store_dir.clone())
        .workspace_dir(repo_dir.clone())
        .tool_runtime_hint(host_capabilities_prompt_hint)
        .host_capabilities_manifest(host_manifest_str)
        .system_prompt(system_prompt)
        // Interactive controls: Stop (cancel token + host Cancel), clarifications
        // (injection channel, non-interrupting), and the agent asking the user
        // (ask tool + host UserInputResponse).
        .cancel_token(cancel.clone())
        .injection_receiver(injection_rx)
        .host_message_receiver(host_rx)
        .with_ask_user_tool_enabled(true)
        .use_builtin_agent("build")
        .session_id(session_id.clone())
        .exa_api_key(state.backend.resolve_exa_api_key(&state.config.tools))
        .with_hook(Arc::new(WorkspaceChangeHook::new(
            session_store_dir,
            session_id.clone(),
        )));
    if backend_routes
        .vision
        .config
        .vision_supported_for_active_model()
    {
        builder = builder.image_analysis_runtime(blazer_core::tools::image::ImageAnalysisRuntime {
            provider: Arc::clone(&backend_routes.vision.client),
            provider_label: backend_routes
                .vision
                .config
                .display_name(&backend_routes.vision.id),
            model_name: backend_routes.vision.config.model_name.clone(),
        });
    }

    if let Some(mgr) = state.mcp_manager.read().await.clone() {
        builder = builder.mcp_executor(mgr.clone());
        builder = builder.with_hook(Arc::new(blazer_mcp::McpDetectionHook::new(mgr)));
    }

    let repo_dir_clone = repo_dir.clone();
    let repo_c2 = repo.clone();
    let agent_branch_c2 = agent_branch.clone();
    let prompt_c2 = prompt.clone();

    tokio::spawn(async move {
        match builder.build(agent_tx) {
            Ok(mut agent) => {
                let context = format!("[Autonomous task on {} branch {}]\n{}\n\nUse your bash tools to edit code in {} and finish by pushing.", repo_c2, agent_branch_c2, prompt_c2, repo_dir_clone.display());
                if let Err(e) = agent.run_autonomous_loop(context).await {
                    warn!("Agent loop failed: {}", e);
                }
            }
            Err(e) => warn!("Failed to build agent: {}", e),
        }
    });

    // Drain agent events and broadcast progress, waiting for completion.
    //
    // ResponseChunk/ThinkingChunk arrive ONE TOKEN at a time. Emitting each token
    // as its own progress event made the web Agent log render every word in its own
    // bubble. Buffer text and thinking separately and flush a *whole* message at
    // each boundary: a tool call, a switch between thinking↔answer, or completion.
    let mut text_buf = String::new();
    let mut think_buf = String::new();
    let flush_text = |buf: &mut String, tx: &broadcast::Sender<String>| {
        let t = buf.trim();
        if !t.is_empty() {
            let _ = tx.send(t.to_string());
        }
        buf.clear();
    };
    let flush_think = |buf: &mut String, tx: &broadcast::Sender<String>| {
        let t = buf.trim();
        if !t.is_empty() {
            let _ = tx.send(format!("<think>{}</think>", t));
        }
        buf.clear();
    };
    while let Some(msg) = agent_rx.recv().await {
        match &msg {
            blazer_core::AgentMessage::ResponseChunk(text) => {
                // Switching from thinking to answer: close the thinking block.
                flush_think(&mut think_buf, &progress_tx);
                text_buf.push_str(text);
            }
            blazer_core::AgentMessage::ThinkingChunk(text) => {
                // Switching from answer to thinking: close the answer block.
                flush_text(&mut text_buf, &progress_tx);
                think_buf.push_str(text);
            }
            blazer_core::AgentMessage::ToolRequest { tool_name, .. } => {
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
                let _ = progress_tx.send(format!("[tool:{}]", tool_name));
            }
            blazer_core::AgentMessage::AskUserQuestion {
                question, options, ..
            } => {
                // The agent is now BLOCKED awaiting an answer (delivered as a
                // UserInputResponse via host_tx). Surface the question to the web so
                // the user can reply in the input box.
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
                let mut q = question.clone();
                if !options.is_empty() {
                    q.push_str("\n\nOpciones: ");
                    q.push_str(&options.join(" · "));
                }
                let _ = progress_tx.send(format!("[ask:{}]", q));
            }
            blazer_core::AgentMessage::ResponseComplete { .. } => {
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
                break;
            }
            blazer_core::AgentMessage::Error { message } => {
                anyhow::bail!("Agent error: {}", message);
            }
            _ => {}
        }
    }

    // Hard stop: the user pressed Stop. Leave the worktree on disk exactly as the
    // agent left it (changes preserved for a later resume/redirect) — do NOT
    // commit, push, or open a PR. Mirrors the TUI: stop in place, work is on "its
    // disk".
    if cancel.is_cancelled() {
        {
            let mut w = state.coder_manager.jobs.write().await;
            if let Some(j) = w.get_mut(&job_id) {
                j.status = CoderJobStatus::Cancelled;
            }
        }
        let _ = progress_tx.send(
            "[stopped] Parado. Tus cambios quedan en el worktree del server, listos para retomar o redirigir.".to_string(),
        );
        info!(
            "Coder job {} stopped by user; worktree left at {}",
            job_id,
            repo_dir.display()
        );
        return Ok(());
    }

    // Git commit and push
    Command::new("git")
        .current_dir(&repo_dir)
        .args(["add", "."])
        .status()?;

    // A4: if the agent made no file changes, `git commit` exits non-zero
    // ("nothing to commit") — but .status() doesn't fail on non-zero, so the old
    // code pushed an empty branch and reported a "completed" PR/compare URL with
    // no diff. Detect a clean staged tree and stop with a clear message instead.
    let staged_clean = Command::new("git")
        .current_dir(&repo_dir)
        .args(["diff", "--cached", "--quiet"])
        .status()?
        .success();
    if staged_clean {
        anyhow::bail!("The agent made no file changes — nothing to commit or push.");
    }

    let commit_status = Command::new("git")
        .current_dir(&repo_dir)
        .args(["commit", "-m", &format!("blazer: completed job {}", job_id)])
        .status()?;
    if !commit_status.success() {
        anyhow::bail!("git commit failed (no changes staged or commit error).");
    }

    // Push with the same env-injected auth (origin is the token-free URL, so the
    // header must be supplied again here).
    let (git_cfg_key, git_cfg_val) = git_auth_config(&token);
    let push_status = Command::new("git")
        .current_dir(&repo_dir)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", &git_cfg_key)
        .env("GIT_CONFIG_VALUE_0", &git_cfg_val)
        .args(["push", "-u", "origin", &agent_branch])
        .status()?;

    if !push_status.success() {
        anyhow::bail!("Failed to push branch to origin.");
    }

    // Create real Pull Request
    let pr_title = format!("blazer: completed job {}", job_id);
    let pr_body = format!(
        "Autonomous coding job results for session `{}`.\n\nPrompt: `{}`",
        session_id, prompt
    );

    let pr_url = github::create_pull_request(
        &token,
        &repo,
        &pr_title,
        &pr_body,
        &agent_branch,
        &base_branch,
    )
    .await
    .unwrap_or_else(|e| {
        warn!(
            "Failed to create real PR: {}. Falling back to compare URL.",
            e
        );
        format!(
            "https://github.com/{}/compare/{}...{}",
            repo, base_branch, agent_branch
        )
    });

    {
        let mut w = state.coder_manager.jobs.write().await;
        if let Some(j) = w.get_mut(&job_id) {
            j.status = CoderJobStatus::Done {
                pr_url: Some(pr_url),
            };
        }
    }
    Ok(())
}

/// Build the `(key, value)` for a single `GIT_CONFIG_*` entry that injects a
/// GitHub token as an `http.extraHeader` Authorization header, scoped to
/// github.com. Passed via env (GIT_CONFIG_COUNT/KEY_0/VALUE_0) so the token
/// never appears in argv or in the worktree's persisted .git/config.
///
/// Uses HTTP **Basic** auth (`x-access-token:<token>`), NOT Bearer. GitHub's git
/// smart-HTTP endpoint rejects `Authorization: Bearer` (that's for the REST API),
/// so a Bearer header silently failed auth → git fell back to prompting for a
/// username and clones/pushes of PRIVATE repos died with "could not read
/// Username". Public repos worked because they need no auth. Basic with
/// x-access-token is the form GitHub git accepts for OAuth/app tokens.
fn git_auth_config(token: &str) -> (String, String) {
    use base64::Engine as _;
    let basic = base64::engine::general_purpose::STANDARD
        .encode(format!("x-access-token:{token}"));
    (
        "http.https://github.com/.extraHeader".to_string(),
        format!("Authorization: Basic {basic}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_auth_config_scopes_header_to_github_and_carries_token() {
        use base64::Engine as _;
        let (key, value) = git_auth_config("ghp_secret123");
        assert_eq!(key, "http.https://github.com/.extraHeader");
        // GitHub git smart-HTTP wants Basic (x-access-token:<token>), not Bearer.
        let expected = base64::engine::general_purpose::STANDARD
            .encode("x-access-token:ghp_secret123");
        assert_eq!(value, format!("Authorization: Basic {expected}"));
        assert!(value.starts_with("Authorization: Basic "));
        // The token must NOT be a URL-embedded credential form, and must not
        // leak verbatim (it's base64'd inside the Basic blob).
        assert!(!value.contains("@github.com"));
        assert!(!value.contains("ghp_secret123"));
    }
}
