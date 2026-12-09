use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

use blazer_core::protocol::HostMessage;

use blazer_common::{
    build_system_prompt_with_workspace, llm::create_provider, llm::ProviderConfig, remote_sign,
    remote_sign::Coauthor, PromptExecutionMode, PromptWorkload,
};
use blazer_core::{AgentBuilder, WorkspaceChangeHook};

use crate::host_capabilities::{
    build_host_capabilities_manifest, build_host_capabilities_prompt_hint,
};
use crate::AppState;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoderJob {
    pub id: String,
    pub session_id: String,
    /// Project scope shared with the Coder job's memory and runner workspace.
    #[serde(default)]
    pub project_slug: Option<String>,
    pub repo: String,
    pub base_branch: String,
    pub agent_branch: String,
    #[serde(default)]
    pub task: String,
    pub status: CoderJobStatus,
    pub created_at: DateTime<Utc>,
    /// The question the agent is blocked on, while it waits for an answer.
    ///
    /// Kept in the job, not in the tab: the progress feed that carries the
    /// `[ask:…]` line only reaches the connection that launched the job, and
    /// the transcript keeps the question but not "still waiting". A reloaded
    /// tab (or another one) offered a clarification, which the agent reads as
    /// a nudge — so it kept waiting for an answer that never came
    /// (2026-11-30, capture 21). Cleared when the answer is delivered and
    /// whenever the job stops running.
    #[serde(default)]
    pub pending_question: Option<String>,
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
    Error {
        message: String,
        /// Key of a message the server worded (the transcript on disk, the
        /// web's `i18n.ts` has the words). Absent for a real error string from
        /// the provider or the agent, which is a diagnostic, not copy.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    Cancelled,
}

/// Key of "the server restarted under this job". The words live in the web's
/// `i18n.ts` (`serverCoderServerRestarted`); the sentence in the status is the
/// fallback for a client that does not know the key.
pub const CODER_SERVER_RESTARTED: &str = "coder_server_restarted";

/// Key of "the person pressed Stop". The words live in the web's `i18n.ts`
/// (`serverCoderStopped`).
pub const CODER_STOPPED: &str = "coder_stopped";

pub struct CoderManager {
    pub jobs: RwLock<HashMap<String, CoderJob>>,
    store_path: PathBuf,
}

impl CoderManager {
    pub fn new(store_path: PathBuf) -> Self {
        let mut jobs = HashMap::new();
        let mut reconciled_stale_jobs = false;
        let legacy_path = legacy_store_path(&store_path);
        let (loaded_text, loaded_from_legacy) = std::fs::read_to_string(&store_path)
            .map(|text| (Some(text), false))
            .unwrap_or_else(|_| {
                legacy_path
                    .as_ref()
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .map(|text| (Some(text), true))
                    .unwrap_or((None, false))
            });
        if let Some(text) = loaded_text {
            match serde_json::from_str::<Vec<CoderJob>>(&text) {
                Ok(loaded) => {
                    for mut job in loaded {
                        if matches!(
                            job.status,
                            CoderJobStatus::Cloning | CoderJobStatus::Running
                        ) {
                            job.status = CoderJobStatus::Error {
                                message: "Server restarted while this coder job was running; the transcript was preserved, but the process is no longer attached.".to_string(),
                                code: Some(CODER_SERVER_RESTARTED.to_string()),
                            };
                            // Nobody is waiting on an answer any more: the
                            // process that asked is gone with the restart.
                            job.pending_question = None;
                            reconciled_stale_jobs = true;
                        }
                        job.progress_tx = None;
                        job.cancel = None;
                        job.injection_tx = None;
                        job.host_tx = None;
                        jobs.insert(job.id.clone(), job);
                    }
                }
                Err(e) => warn!(
                    "failed to parse coder jobs store {}: {e}",
                    store_path.display()
                ),
            }
        }
        if reconciled_stale_jobs || loaded_from_legacy {
            persist_jobs_snapshot_blocking(&store_path, jobs.values().cloned());
        }
        Self {
            jobs: RwLock::new(jobs),
            store_path,
        }
    }

    pub async fn persist_snapshot(&self) -> Result<()> {
        let mut list: Vec<_> = self.jobs.read().await.values().cloned().collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        if let Some(parent) = self.store_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = self.store_path.with_extension("json.tmp");
        tokio::fs::write(&tmp, serde_json::to_vec_pretty(&list)?).await?;
        tokio::fs::rename(&tmp, &self.store_path).await?;
        Ok(())
    }

    /// The agent asked something and is blocked on the answer: keep the
    /// question in the job, so every tab — including one that reloads the page
    /// — can say what the turn is waiting for. `None` when the answer is
    /// delivered or the job stops running.
    ///
    /// Kept in memory, not written to the store: a job that is waiting for an
    /// answer does not outlive a server restart (see [`CoderManager::new`],
    /// which reconciles it to `Error` and forgets the question along with the
    /// process that asked it).
    pub async fn set_pending_question(&self, job_id: &str, question: Option<String>) {
        if let Some(job) = self.jobs.write().await.get_mut(job_id) {
            job.pending_question = question;
        }
    }

    /// Delete a job by id. Returns Ok(true) if deleted, Ok(false) if not found.
    /// Refuses to delete jobs that are currently Running or Cloning (must be cancelled first).
    pub async fn delete_job(&self, id: &str) -> Result<bool> {
        let mut jobs = self.jobs.write().await;
        let job = match jobs.get(id) {
            Some(j) => j,
            None => return Ok(false),
        };
        if matches!(
            job.status,
            CoderJobStatus::Running | CoderJobStatus::Cloning
        ) {
            anyhow::bail!(
                "Cannot delete a job that is currently running or cloning. Cancel it first."
            );
        }
        jobs.remove(id);
        drop(jobs);
        self.persist_snapshot().await?;
        Ok(true)
    }
}

fn legacy_store_path(store_path: &std::path::Path) -> Option<PathBuf> {
    if store_path.file_name().and_then(|name| name.to_str()) != Some("index.json") {
        return None;
    }
    store_path
        .parent()
        .and_then(|dir| dir.parent())
        .map(|root| root.join("coder_jobs.json"))
}

fn persist_jobs_snapshot_blocking(
    store_path: &std::path::Path,
    jobs: impl IntoIterator<Item = CoderJob>,
) {
    let mut list: Vec<_> = jobs.into_iter().collect();
    list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    if let Some(parent) = store_path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            warn!(
                "failed to create coder jobs store dir {}: {e}",
                parent.display()
            );
            return;
        }
    }
    let tmp = store_path.with_extension("json.tmp");
    let result = serde_json::to_vec_pretty(&list)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            std::fs::write(&tmp, bytes)?;
            std::fs::rename(&tmp, store_path)?;
            Ok(())
        });
    if let Err(e) = result {
        warn!(
            "failed to persist reconciled coder jobs store {}: {e}",
            store_path.display()
        );
    }
}

/// The job's error, naming the provider it ran on.
fn agent_error_text(provider_label: &str, message: &str) -> String {
    format!("Agent error (provider: {provider_label}): {message}")
}

/// Who signs a coder job's commits.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Signature {
    /// Blazer authors; the person, when known, is the co-author.
    Blazer(Option<Coauthor>),
    /// The person authors, with no Blazer mark.
    Person(Coauthor),
}

/// Who a coder job's commits credit, once the person's switch is applied.
///
/// The switch (decided 2026-11-29) is Blazer's mark, as `/tools coauthor` is in
/// the TUI: ON — the default — Blazer authors with the person as co-author;
/// OFF, the commits are the person's own. With no account connected there is
/// nobody else to author them, so Blazer signs alone either way.
fn signature_for(enabled: bool, person: Option<Coauthor>) -> Signature {
    match (enabled, person) {
        (false, Some(person)) => Signature::Person(person),
        (_, person) => Signature::Blazer(person),
    }
}

/// The one `/exec` that prepares a coder job's clone inside the jail: the
/// commit signature, GitHub auth for `git push`, the agent's branch, and
/// `GH_TOKEN` for `gh`.
///
/// The signature is the same preparation the web chat's clone gets (see
/// `blazer_common::remote_sign`), because a coder job commits through `bash`
/// and the git tool alike.
fn in_jail_setup_command(
    repo_dir: &str,
    branch: &str,
    extra_header: &str,
    token: &str,
    signature: &Signature,
) -> String {
    let sq = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let signing = match signature {
        Signature::Blazer(coauthor) => remote_sign::setup_script(repo_dir, coauthor.as_ref()),
        Signature::Person(person) => remote_sign::setup_script_as_person(repo_dir, person),
    };
    format!(
        "cd {repo} \
         && {signing} \
         && git config http.https://github.com/.extraHeader {hdr} \
         && git checkout -b {branch} \
         && printf 'export GH_TOKEN=%s\\n' {tok} >> \"$HOME/.bash_profile\"",
        repo = sq(repo_dir),
        signing = signing,
        hdr = sq(extra_header),
        branch = sq(branch),
        tok = sq(token),
    )
}

pub async fn launch_coder_job(
    state: Arc<AppState>,
    session_id: String,
    repo: String,
    base_branch: String,
    task: String,
    prompt: String,
    token: String,
    // The project the form chose, if any (DA5). A blank or malformed slug is
    // ignored: the session's own scope is what the job had before.
    project: Option<String>,
    // The provider the form chose, with the id it chose it by: the ledger
    // groups by that id, and `ProviderConfig` alone does not carry it.
    provider_override: Option<(String, ProviderConfig)>,
    // The account that asked for the job: its spend lands on its own page of
    // the ledger, exactly like a chat turn's.
    account: Option<String>,
) -> Result<(String, broadcast::Receiver<String>)> {
    let job_id = uuid::Uuid::new_v4().to_string();
    let session_project = crate::runner::project_scope_for_session(&state.config, &session_id);
    let project_slug = coder_job_project(project.as_deref(), session_project);
    let agent_branch = format!("blazer-auto-{}", job_id.chars().take(8).collect::<String>());
    let (progress_tx, progress_rx) = broadcast::channel::<String>(512);

    // Who the commits credit: the account that clones the repo, which is also
    // the one whose token the job gets. No account, no co-author — Blazer then
    // signs alone instead of crediting a stranger. And the person's own switch
    // comes first: with `/tools coauthor`'s web twin off, the commits carry no
    // trailer at all, whatever account the repo was cloned with.
    let signing_on = *state.coauthor.read().await;
    let connected = {
        let mut github = state.github.write().await;
        github
            .coauthor_for_repo(&format!("https://github.com/{repo}.git"))
            .await
    };
    let coauthor = signature_for(signing_on, connected);

    // Interactive control handles (Stop / clarify / answer-question). The job
    // keeps the senders; the receivers are moved into the agent loop.
    let cancel = CancellationToken::new();
    let (injection_tx, injection_rx) = mpsc::unbounded_channel::<String>();
    let (host_tx, host_rx) = mpsc::unbounded_channel::<HostMessage>();

    let job = CoderJob {
        id: job_id.clone(),
        session_id: session_id.clone(),
        project_slug: project_slug.clone(),
        repo: repo.clone(),
        base_branch: base_branch.clone(),
        agent_branch: agent_branch.clone(),
        task,
        status: CoderJobStatus::Cloning,
        created_at: Utc::now(),
        pending_question: None,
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
    if let Err(e) = state.coder_manager.persist_snapshot().await {
        warn!("failed to persist coder job {} at launch: {e}", job_id);
    }

    let state_c = Arc::clone(&state);
    let job_id_c = job_id.clone();
    let session_id_c = session_id;
    let project_slug_c = project_slug;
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
            project_slug_c,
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
            coauthor,
            account,
        )
        .await
        {
            warn!("Coder job {} failed: {}", job_id_c, e);
            let mut w = state_c.coder_manager.jobs.write().await;
            if let Some(j) = w.get_mut(&job_id_c) {
                j.status = CoderJobStatus::Error {
                    message: e.to_string(),
                    code: None,
                };
                j.pending_question = None;
                // Drop the job's own sender so the broadcast channel actually
                // closes once this scope ends — the WS forwarder only flips the
                // UI out of "running" (CoderJobDone) on RecvError::Closed, and a
                // sender kept alive in the job forever prevented that.
                j.progress_tx = None;
            }
            drop(w);
            if let Err(err) = state_c.coder_manager.persist_snapshot().await {
                warn!(
                    "failed to persist coder job {} error state: {err}",
                    job_id_c
                );
            }
            // Signal completion to any subscriber
            let _ = tx_c.send(format!("[ERROR] {}", e));
        }
    });

    Ok((job_id, progress_rx))
}

/// Which provider a job runs on, as the ledger and the session metadata name
/// it: the id the spend is grouped by, the model, and the context window the
/// compaction ladder budgets against.
///
/// The pipeline read all three off the server's ACTIVE provider even when the
/// form sent the job to another one: the spend landed on the wrong page, the
/// model named was not the one answering, and the compaction ladder budgeted
/// against a window this conversation did not have (2026-11-30, §4.2).
struct JobProvider {
    id: String,
    model: Option<String>,
    context_window_tokens: usize,
}

impl JobProvider {
    /// The provider the form chose — with the id it chose it by — or the
    /// server's active one when the form chose none.
    ///
    /// A chosen provider that never declared a window falls back to the active
    /// one's: it is the only number there is, and zero would budget nothing.
    fn resolve(
        chosen: Option<(String, ProviderConfig)>,
        active_id: &str,
        active_model: Option<String>,
        active_context_window_tokens: usize,
    ) -> Self {
        match chosen {
            Some((id, config)) => Self {
                id,
                model: config.model_name,
                context_window_tokens: config
                    .context_window_tokens
                    .unwrap_or(active_context_window_tokens),
            },
            None => Self {
                id: active_id.to_string(),
                model: active_model,
                context_window_tokens: active_context_window_tokens,
            },
        }
    }

    /// The tool-calling mode of the pair this job runs, resolved from THAT
    /// provider's own entry.
    ///
    /// A job may name a provider and a model the server is not running, and the
    /// active model's answer is not its answer: the mode decides whether the
    /// turn speaks the native API or the text protocol, so reading it from
    /// somewhere else sent the wrong one (lote 160).
    fn tool_mode(
        &self,
        providers: &std::collections::BTreeMap<String, crate::config::LlmConfig>,
    ) -> blazer_common::llm::ToolMode {
        providers
            .get(&self.id)
            .map(|config| config.tool_mode_for_model(self.model.as_deref().unwrap_or_default()))
            // A provider this server has no entry for has declared nothing,
            // which is exactly what `tool_mode_for_model` answers for a pair
            // nothing declared anything about.
            .unwrap_or_default()
    }
}

impl CoderManager {
    /// The clone and the jail are ready: the job runs now.
    ///
    /// Returns whether the job is running, i.e. whether the pipeline may go on.
    /// A job the person stopped while it was cloning stays stopped: it used to
    /// be painted `Running` over `Cancelled` here, and the tab "resumed" a job
    /// nobody wanted (2026-11-30, §4.1 step 6).
    pub async fn mark_running(&self, job_id: &str) -> bool {
        let mut jobs = self.jobs.write().await;
        match jobs.get_mut(job_id) {
            Some(job) if !matches!(job.status, CoderJobStatus::Cancelled) => {
                job.status = CoderJobStatus::Running;
                true
            }
            _ => false,
        }
    }
}

/// The project scope of a job: the one the form chose when it is a real slug,
/// otherwise the launch session's own (DA5). Pure so the choice is testable
/// without a runner or a session index.
fn coder_job_project(requested: Option<&str>, session_project: Option<String>) -> Option<String> {
    requested
        .map(str::trim)
        .filter(|slug| crate::sync::is_safe_slug(slug))
        .map(str::to_string)
        .or(session_project)
}

/// Every provider this server is configured with, as `AgentBuilder`'s catalog.
/// The chat's builder hands its agent exactly this map (main.rs), and a
/// sub-agent whose profile pins a provider other than the parent's resolves
/// from it. A coder job's builder got none: the child either silently ran on
/// the parent's provider or failed to find its own (2026-11-30, §4.2).
///
/// A provider switched off is not in it (lote 163): a profile pinned to it
/// finds nothing, which is what makes the turn say so instead of dialling a
/// service the person turned off.
fn provider_catalog(config: &crate::config::Config) -> HashMap<String, ProviderConfig> {
    config.agent_provider_catalog().into_iter().collect()
}

async fn run_coder_job_pipeline(
    state: Arc<AppState>,
    session_id: String,
    project_slug: Option<String>,
    job_id: String,
    repo: String,
    base_branch: String,
    agent_branch: String,
    prompt: String,
    token: String,
    // The provider the form chose, with the id it chose it by: the ledger
    // groups by that id, and `ProviderConfig` alone does not carry it.
    provider_override: Option<(String, ProviderConfig)>,
    progress_tx: broadcast::Sender<String>,
    cancel: CancellationToken,
    injection_rx: mpsc::UnboundedReceiver<String>,
    host_rx: mpsc::UnboundedReceiver<HostMessage>,
    coauthor: Signature,
    // The account that asked for the job, for the ledger lines it will write.
    account: Option<String>,
) -> Result<()> {
    info!("Starting Coder Job: {} -> {}", repo, agent_branch);

    // 1. Provision a job-scoped runner workspace and clone the repo INTO its
    // bubblewrap jail. The coder no longer clones onto the server host — every
    // shell command the agent runs is jailed (manifest runner block + the
    // bash/git→runner routing). The repo lives on the shared volume, so the
    // server's file tools still read/write it directly.
    let base_url = crate::runner::runner_base_url()
        .context("BLAZER_RUNNER_URL not set — the autonomous coder requires the runner sidecar")?;
    let clean_url = format!("https://github.com/{}.git", repo);
    let repo_name = repo
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("repo")
        .trim_end_matches(".git")
        .to_string();

    let ws_id = crate::runner::create_workspace_with_profile_in_scope(
        &base_url,
        &job_id,
        "repo_analysis",
        project_slug.as_deref(),
    )
    .await
    .context("failed to create the runner workspace")?;

    // Clone the base branch (auth injected in-jail, transient — see clone.rs).
    // The commit signature is prepared below, with the branch, so this clone
    // takes no coauthor: the setup step is the one place that names it.
    crate::runner::clone_repo_into_workspace(
        &base_url,
        &ws_id,
        &clean_url,
        Some(&token),
        Some(&base_branch),
        None,
    )
    .await
    .context("Failed to clone repository. Check branch name or permissions.")?;

    // The repo on the SHARED volume (same path in server + runner).
    let repo_dir = PathBuf::from(format!("/workspaces/{ws_id}/repo/{repo_name}"));

    // 2. Set up the commit signature, auth and the agent's working branch
    // INSIDE the jail (one /exec):
    //   - the repo's identity and the co-author hook (Blazer is the author, the
    //     person who launched the job the co-author — GitHub lists only authors
    //     under Contributors),
    //   - git `extraHeader` (Basic) in the repo config so `git push` authenticates,
    //   - the agent branch (cut from the cloned base branch),
    //   - GH_TOKEN exported in the jail's login profile so the agent's `gh pr
    //     create` is authenticated.
    // NOTE: we deliberately do NOT use `gh auth login --with-token` — it validates
    // the token and REQUIRES the `read:org` scope, which our `repo read:user`
    // device-flow token lacks (that was the "failed to set up auth/branch" error).
    // `GH_TOKEN` in the environment is used by gh directly with no scope check. The
    // jail runs `bash -lc` (login shell, $HOME=scratch), so ~/.bash_profile is
    // sourced by every later command the agent runs. The token lives in the jail
    // (accepted with the gh-in-image choice) — the workspace is isolated/ephemeral.
    let (_hdr_key, hdr_val) = git_auth_config(&token);
    let setup_cmd = in_jail_setup_command(
        &repo_dir.to_string_lossy(),
        &agent_branch,
        &hdr_val,
        &token,
        &coauthor,
    );
    // No cwd: the command cds to an absolute repo path of its own.
    crate::runner::exec_in_workspace(&base_url, &ws_id, "git_lab", &setup_cmd, None)
        .await
        .context("failed to set up auth/branch in the runner workspace")?;

    // Mark as running — unless the person stopped it while it was cloning,
    // in which case the job is over and no model turn is started for it.
    if !state.coder_manager.mark_running(&job_id).await {
        end_job_as_stopped(&state, &job_id, &progress_tx).await;
        return Ok(());
    }
    if let Err(e) = state.coder_manager.persist_snapshot().await {
        warn!("failed to persist coder job {} running state: {e}", job_id);
    }

    // Which provider and model run the job, named in its error: a bare
    // "HTTP 401 Missing API key" (2026-11-02) left no way to tell which one.
    let (provider, provider_label) = if let Some((_, cfg)) = &provider_override {
        let label = format!(
            "{} · {}",
            cfg.base_url,
            cfg.model_name.as_deref().unwrap_or("default model")
        );
        (create_provider(cfg.clone()), label)
    } else {
        let backend_routes = state.backend.route_handles().await?;
        let label = format!("server default «{}»", backend_routes.agent.id);
        // A coder job is a conversation: it gets a llama-server slot like any
        // other, through the manager's scheduler, so its cache survives between
        // turns of the job. No slots declared → the same client, untouched.
        let client = match state
            .backend
            .slot_scheduler(&backend_routes.agent.id, &backend_routes.agent.config)
            .await
        {
            Some(scheduler) => crate::slots::pinned_provider(
                Arc::clone(&backend_routes.agent.client),
                scheduler,
                &backend_routes.agent.config.base_url,
                backend_routes.agent.config.resolved_api_key(),
            )
            .map(|pinned| pinned as Arc<dyn blazer_common::llm::LlmProvider>)
            .unwrap_or_else(|| Arc::clone(&backend_routes.agent.client)),
            None => Arc::clone(&backend_routes.agent.client),
        };
        (client, label)
    };
    // Still need backend_routes for vision — fetch separately if override was used
    let backend_routes = state.backend.route_handles().await?;
    // The provider, model and window this job books: the chosen one when the
    // form chose, the active one otherwise.
    let job_provider = JobProvider::resolve(
        provider_override,
        &backend_routes.agent.id,
        backend_routes.agent.config.model_name.clone(),
        backend_routes.agent.config.context_size_for_active_model() as usize,
    );
    // Which protocol the job's calls speak: the chosen (provider, model) pair's
    // own answer, not the server's active model's. The pair the form picked can
    // be one this server is not running, and a native model sent a text turn —
    // or the other way round — loses its tools entirely.
    let job_tool_mode = job_provider.tool_mode(&state.backend.providers_snapshot().await);

    let surface = blazer_common::ClientSurface::Web;
    let workload = PromptWorkload::Autonomous;

    let profile = job_prompt_profile(&state.config, surface, workload);
    let system_prompt = build_system_prompt_with_workspace(&profile, Some(repo_dir.as_path()));

    let mut host_capabilities_manifest = build_host_capabilities_manifest(
        &state.config,
        &backend_routes,
        surface,
        workload,
        Some(&session_id),
        // The project the form chose (DA5), so the manifest names its knowledge
        // and the file tools keep the job inside that scope. `None` leaves the
        // session lookup as the only source, as before.
        project_slug.as_deref(),
        // Runner-backed: the agent's shell runs in the sidecar's bwrap jail, and
        // the workspace paths resolve to the shared volume (set by the manifest).
        Some((base_url.as_str(), ws_id.as_str())),
        None,
        None,
        None,
        &[],
        false,
        None,
    );
    // The manifest sets repoDir to `/workspaces/<id>/repo` (the parent); the repo
    // was cloned into `repo/<name>`. Point repoDir at the ACTUAL repo so the agent
    // works in it.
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
        // A coder job is an agent like any other, so the user's skills switch
        // governs it too. Left unset it defaulted to `true`, which made the
        // settings copy ("the agent does not know skills exist") untrue for
        // this one surface.
        .skills_enabled(*state.skills_enabled.read().await)
        .main_provider(provider)
        .context_window_tokens(job_provider.context_window_tokens)
        .session_store_dir(session_store_dir.clone())
        .workspace_dir(repo_dir.clone())
        // A coder job's plans belong to the job, never to a shared pile.
        .plans_scope(blazer_core::PlansScope::Session)
        .tool_runtime_hint(host_capabilities_prompt_hint)
        .host_capabilities_manifest(host_manifest_str)
        .system_prompt(system_prompt)
        .tool_mode(job_tool_mode)
        // Interactive controls: Stop (cancel token + host Cancel), clarifications
        // (injection channel, non-interrupting), and the agent asking the user
        // (ask tool + host UserInputResponse).
        .cancel_token(cancel.clone())
        .injection_receiver(injection_rx)
        .host_message_receiver(host_rx)
        .with_ask_user_tool_enabled(true)
        .use_builtin_agent("build")
        .session_id(session_id.clone())
        .account(account.clone())
        .search_keys(
            state
                .backend
                .resolve_search_keys(&state.config.tools, &*state.search_tiers.read().await),
        )
        // Every configured provider, like the chat's builder: a sub-agent whose
        // profile pins another one has to find it here, or it silently ran on
        // the parent's provider (2026-11-30, §4.2).
        .provider_catalog(provider_catalog(&state.config))
        .with_hook(Arc::new(WorkspaceChangeHook::new(
            session_store_dir,
            session_id.clone(),
        )));
    if let Some(slug) = project_slug {
        // DA5: a job inside a project searches that project's documents (and
        // its notes) with the same server-side knowledge search the web chat
        // uses. Without a project there is nothing to search, so the tool is
        // not advertised and costs no turn.
        if slug != "default" {
            if let Some(engine) = crate::agentes::rag_engine_for(&state).await {
                builder = builder.knowledge_search(Arc::new(
                    crate::knowledge_search_impl::ServerKnowledgeSearch::new(
                        engine,
                        crate::agentes::projects_root(&state),
                    ),
                ));
            }
        }
        builder = builder.project_slug(slug);
    }
    // Without a durable mailbox a sub-agent that finishes after the parent's
    // turn has closed has nowhere to leave its result: it was shown in the
    // log and never read by the model.
    builder =
        builder.durable_event_root_opt(coder_durable_root(&state.config, &session_id).as_deref());
    // Name the provider and model for the ledger and session metadata, exactly
    // as the interactive web agent does (main.rs). Without these a coder job's
    // calls land in the ledger as "unknown"/"unknown", unpriced and
    // ungroupable (2026-10-21 cost modal).
    if let Some(mn) = job_provider.model.clone() {
        builder = builder.model_name(mn);
    }
    builder = builder.provider_id(job_provider.id.clone());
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
        builder =
            builder.with_hook(Arc::new(blazer_mcp::McpDetectionHook::already_told(mgr)));
    }

    let repo_dir_clone = repo_dir.clone();
    let repo_c2 = repo.clone();
    let agent_branch_c2 = agent_branch.clone();
    let prompt_c2 = prompt.clone();

    // P4: a coder job is an agent like any other, so in `auto` its High-risk
    // actions are judged by the decision model behind the `decision` route.
    // No route configured means no injection at all.
    if let Some(reviewer) =
        crate::decision_handlers::DecisionReviewer::for_backend(&state.backend).await
    {
        builder = builder.action_reviewer(reviewer);
    }

    // The pipeline must not finish while the agent can still be woken by a
    // child, so the agent task says when it is truly done — and says so when
    // it never got started, so the job can end in error instead of "done".
    let (agent_done_tx, mut agent_done_rx) = tokio::sync::oneshot::channel::<AgentReport>();
    tokio::spawn(async move {
        let report = match builder.build(agent_tx) {
            Ok(mut agent) => {
                // The task itself, and where the clone is. Which tools it has,
                // what the shell is and where commands start is the tool
                // block's business (`host_capabilities`): naming them here by
                // hand is how this text kept promising a `workspace_exec` the
                // coder had been given `bash` instead of, and burning a turn on
                // the difference (lote 166).
                let context = format!(
                    "[Autonomous task on {} branch {}]\n{}\n\n\
                     The repo is already cloned at {repo} and you are on branch {branch}. \
                     When done, FINISH by: commit your changes, push the branch, and open a \
                     pull request with a clear title and a body saying what you changed and \
                     how you verified it. Auth for git and gh is already set up.",
                    repo_c2,
                    agent_branch_c2,
                    prompt_c2,
                    repo = repo_dir_clone.display(),
                    branch = agent_branch_c2
                );
                match agent.run_autonomous_loop(context).await {
                    Ok(()) => match agent.serve_wakes_until_settled().await {
                        // Sub-agents still working (or results waiting) after
                        // the first turn: wake this agent for each, instead of
                        // leaving their reports unread until someone types.
                        Ok(()) => AgentReport::Finished,
                        Err(e) => AgentReport::Failed(format!("Agent wake loop failed: {e}")),
                    },
                    Err(e) => AgentReport::Failed(format!("Agent loop failed: {e}")),
                }
            }
            Err(e) => AgentReport::Failed(format!("Failed to build agent: {e}")),
        };
        let _ = agent_done_tx.send(report);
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
    let mut agent_done = false;
    let mut agent_report: Option<AgentReport> = None;
    loop {
        let msg = if agent_done {
            // Everything the agent sent before finishing is already queued.
            match agent_rx.try_recv() {
                Ok(msg) => msg,
                Err(_) => break,
            }
        } else {
            tokio::select! {
                msg = agent_rx.recv() => match msg {
                    Some(msg) => msg,
                    None => break,
                },
                report = &mut agent_done_rx => {
                    // `Err` means the task died without reporting (a panic);
                    // the job keeps the old "done, no PR" ending for now.
                    agent_report = report.ok();
                    agent_done = true;
                    continue;
                }
            }
        };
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
                note_question(
                    &state.coder_manager,
                    &job_id,
                    question,
                    options,
                    &progress_tx,
                )
                .await;
            }
            // One per turn. It used to end the loop, which was right while a
            // job was a single turn; now a woken parent runs more turns, and
            // the loop ends when the agent task reports it is done.
            blazer_core::AgentMessage::ResponseComplete { .. } => {
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
            }
            blazer_core::AgentMessage::Error { message } => {
                anyhow::bail!("{}", agent_error_text(&provider_label, &message));
            }
            // Design point 7 (2026-09-28): the coder used to drop these into
            // `_ => {}` entirely — a job that hit the compaction ladder just
            // went quiet for however long the summary/prune took, with
            // nothing in the job log to say why. Forward both into the same
            // bracket-tagged progress feed `[tool:...]`/`[ask:...]` already
            // use, so `CoderView` can show a live "compactando…" line and,
            // once it finishes, a marker with the rung and the before/after
            // token counts.
            blazer_core::AgentMessage::Compacting => {
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
                let _ = progress_tx.send("[compacting]".to_string());
            }
            blazer_core::AgentMessage::Compacted {
                tokens_before,
                tokens_after,
                report,
                ..
            } => {
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
                let rung = report
                    .as_ref()
                    .map(|r| match r.rung {
                        blazer_core::CompactionLevel::Auto => "auto",
                        blazer_core::CompactionLevel::Micro => "micro",
                        blazer_core::CompactionLevel::Emergency => "emergency",
                    })
                    .unwrap_or("auto");
                let _ = progress_tx.send(format!(
                    "[compacted:{}:{}:{}]",
                    rung, tokens_before, tokens_after
                ));
            }
            _ => {}
        }
    }

    flush_think(&mut think_buf, &progress_tx);
    flush_text(&mut text_buf, &progress_tx);

    // Hard stop: the user pressed Stop. Leave the worktree on disk exactly as the
    // agent left it (changes preserved for a later resume/redirect) — do NOT
    // commit, push, or open a PR. Mirrors the TUI: stop in place, work is on "its
    // disk".
    if cancel.is_cancelled() {
        end_job_as_stopped(&state, &job_id, &progress_tx).await;
        info!(
            "Coder job {} stopped by user; runner workspace {} left intact",
            job_id, ws_id
        );
        return Ok(());
    }

    // The agent never got built, or its loop fell over. Nothing was proposed
    // because nothing ran: the job ends in `Error` with the reason instead of
    // going on to look for a PR the agent could not have opened
    // (2026-11-30, §4.1 step 7).
    if let Some(AgentReport::Failed(message)) = agent_report {
        warn!("Coder job {} failed: {message}", job_id);
        record_agent_failure(&state.coder_manager, &job_id, &message).await;
        if let Err(e) = state.coder_manager.persist_snapshot().await {
            warn!("failed to persist coder job {} error state: {e}", job_id);
        }
        let _ = progress_tx.send(format!("[ERROR] {message}"));
        return Ok(());
    }

    // The AGENT owns git now: inside the jail it commits, pushes, and opens the PR
    // itself with `gh pr create` (a richer, agent-authored PR than a templated one).
    // The pipeline no longer runs git — that double-handling is exactly what produced
    // the misleading "[ERROR] git commit failed (no changes staged)" on jobs that
    // actually succeeded (the agent had already committed). Just detect the PR the
    // agent opened (if any) and report it.
    let sq = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let pr_url = crate::runner::exec_in_workspace(
        &base_url,
        &ws_id,
        "git_lab",
        &format!(
            "cd {} && gh pr view --json url --jq .url 2>/dev/null || true",
            sq(&repo_dir.to_string_lossy())
        ),
        None,
    )
    .await
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| s.starts_with("http"));

    // When no PR was found, tell the two very different cases apart: the agent
    // genuinely had nothing to propose (no commits ahead of base) vs. it made
    // real commits but never got as far as opening a PR (auth/push/`gh` failure).
    // Both used to produce the exact same generic message, which read as
    // misleading on jobs that had actually done real work.
    let commits_ahead: Option<usize> = if pr_url.is_none() {
        crate::runner::exec_in_workspace(
            &base_url,
            &ws_id,
            "git_lab",
            &format!(
                "cd {} && git rev-list --count {}..HEAD 2>/dev/null || true",
                sq(&repo_dir.to_string_lossy()),
                sq(&base_branch)
            ),
            None,
        )
        .await
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
    } else {
        None
    };

    {
        let mut w = state.coder_manager.jobs.write().await;
        if let Some(j) = w.get_mut(&job_id) {
            j.status = CoderJobStatus::Done {
                pr_url: pr_url.clone(),
            };
            j.progress_tx = None;
            j.pending_question = None;
        }
    }
    if let Err(e) = state.coder_manager.persist_snapshot().await {
        warn!("failed to persist coder job {} done state: {e}", job_id);
    }
    if let Some(url) = &pr_url {
        let _ = progress_tx.send(format!("[pr] {url}"));
    } else {
        let _ = progress_tx.send(no_pr_message(commits_ahead));
    }
    Ok(())
}

/// What the agent task reports back when it stops.
///
/// It used to report nothing (a bare `()`), so a build failure or a loop that
/// fell over lived only in the log: the pipeline went on to look for a PR and
/// ended the job as `Done { pr_url: None }`, which reads as a job that worked
/// (2026-11-30, §4.1 step 7).
#[derive(Debug)]
enum AgentReport {
    /// The loop reached its end and its sub-agents settled.
    Finished,
    /// The agent never got built, or its loop/wake loop failed, with the reason.
    Failed(String),
}

/// The job's terminal state when the agent task reports a failure: `Error`
/// with the reason, the feed released, and nothing left to wait on.
///
/// Returns whether there was a job to record it on.
async fn record_agent_failure(manager: &CoderManager, job_id: &str, message: &str) -> bool {
    let mut jobs = manager.jobs.write().await;
    match jobs.get_mut(job_id) {
        Some(job) => {
            job.status = CoderJobStatus::Error {
                message: message.to_string(),
                // The agent's own failure: a diagnostic, not copy the server
                // worded, so it is shown as it came.
                code: None,
            };
            // A job that failed is not waiting for an answer any more.
            job.pending_question = None;
            // Let the broadcast channel close: the WS forwarder only flips the
            // tab out of "running" on RecvError::Closed.
            job.progress_tx = None;
            true
        }
        None => false,
    }
}

/// The person pressed Stop: the job is over, and its worktree stays on disk
/// exactly as the agent left it (no commit, no push, no PR) — ready for a later
/// resume or redirect, like the TUI's stop in place.
///
/// Used both when the loop notices the cancel and when the stop arrives before
/// the loop ever starts.
async fn end_job_as_stopped(
    state: &AppState,
    job_id: &str,
    progress_tx: &broadcast::Sender<String>,
) {
    {
        let mut w = state.coder_manager.jobs.write().await;
        if let Some(j) = w.get_mut(job_id) {
            j.status = CoderJobStatus::Cancelled;
            j.progress_tx = None;
            // A job that is no longer running waits for nothing.
            j.pending_question = None;
        }
    }
    if let Err(e) = state.coder_manager.persist_snapshot().await {
        warn!("failed to persist coder job {job_id} cancelled state: {e}");
    }
    let _ = progress_tx.send(stopped_progress_line());
}

/// The progress line that says the job stopped, as data with its key: the words
/// for it live in the web's `i18n.ts`, and the sentence beside the key is the
/// fallback for a client that does not know it.
fn stopped_progress_line() -> String {
    let payload = serde_json::json!({
        "code": CODER_STOPPED,
        "message": "Parado. Tus cambios quedan en el workspace del runner, listos para retomar o redirigir.",
    });
    format!("[stopped:{payload}]")
}

/// What the pipeline does when the agent stops to ask.
///
/// Two things, and they are one thing: the question goes out on the progress
/// feed as `[ask:…]` (the tab that launched the job paints it as a question and
/// flips its input to "answer"), and it stays in the job, because the feed only
/// reaches that one connection. A tab that reloads asks `GET /api/coder/jobs`
/// and finds the question there, so its answer is an answer — before this, it
/// arrived as a clarification and the agent kept waiting forever
/// (2026-11-30, capture 21).
async fn note_question(
    manager: &CoderManager,
    job_id: &str,
    question: &str,
    options: &[String],
    progress_tx: &broadcast::Sender<String>,
) -> String {
    // The question travels as data, not as a sentence with a label: the feed
    // line carries `{"question", "options"}` and the web words the list in the
    // reader's language ("Opciones:", "Options:"). The label was Spanish-only
    // and reached the English UI as Spanish (2026-12-01).
    let payload = serde_json::json!({ "question": question, "options": options });
    let _ = progress_tx.send(format!("[ask:{payload}]"));
    // What the job is waiting on is the question itself: the answer comes back
    // as free text, and the list is how it is painted, not what it waits for.
    manager.set_pending_question(job_id, Some(question.to_string())).await;
    question.to_string()
}

/// Message shown when the pipeline found no PR. `commits_ahead` is the number
/// of commits the agent's branch has over the base branch, when we could
/// determine it — distinguishing "genuinely nothing to propose" from "made
/// real commits but didn't get as far as opening a PR" (auth/push/`gh`
/// failure). `None` means the `git rev-list` check itself failed or didn't
/// parse — falls back to the old generic message rather than guessing.
/// Where the coder keeps its durable mailbox: INSIDE the sessions directory,
/// because that is the one path the deployment mounts as a volume (the compose
/// file mounts `data/sessions` only). A sibling directory would be lost with
/// the container, and with it every result not yet read. Nothing lists the
/// sessions root itself (sessions are found under a surface subdirectory), so
/// the extra directory cannot show up as a session.
///
/// `None` when the session id is not a UUID: a mailbox is addressed by UUID and
/// the builder refuses anything else, which would fail the whole job.
fn coder_durable_root(config: &crate::config::Config, session_id: &str) -> Option<PathBuf> {
    session_id.parse::<blazer_core::AgentSessionId>().ok()?;
    Some(PathBuf::from(&config.storage.sessions_dir).join(".swarm-runtime"))
}

/// The end of a job that found no pull request, as a marker the web words.
///
/// The server has no language of its own: it does not know who is on the other
/// side of the socket. This used to send a Spanish sentence into an interface
/// that is translated (batch 125, item 10). It carries the case and the count
/// instead — `[done:no-changes]`, `[done:no-pr:<commits>]`, `[done:no-pr]` — and
/// `doneFromProgressLine` in `web/src/lib/chat/coderMessages.ts` says it in the
/// reader's language, exactly as `[stopped:…]` and `[compacted:…]` already do.
fn no_pr_message(commits_ahead: Option<usize>) -> String {
    match commits_ahead {
        Some(0) => "[done:no-changes]".to_string(),
        Some(n) => format!("[done:no-pr:{n}]"),
        None => "[done:no-pr]".to_string(),
    }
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
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}"));
    (
        "http.https://github.com/.extraHeader".to_string(),
        format!("Authorization: Basic {basic}"),
    )
}

/// The prompt profile a coder job starts from: the server's identity and its
/// `[agent] system_prompt`, plus the person's own words (lote 156).
///
/// Read per job instead of once at start-up, so an edit in the web's
/// Personalización page lands on the next job with no restart — the same rule
/// the chat's `prompt_for` follows, and the reason both call
/// [`Personalization::load_store`].
pub(crate) fn job_prompt_profile(
    config: &crate::config::Config,
    surface: blazer_common::ClientSurface,
    workload: PromptWorkload,
) -> blazer_common::PromptProfile {
    blazer_common::PromptProfile {
        assistant_name: config.agent.assistant_name.clone(),
        surface,
        workload,
        execution_mode: PromptExecutionMode::Server,
        additional_instructions: config.agent.system_prompt.clone(),
        personalization: Some(blazer_common::personalization::Personalization::load_store()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_job(tx: broadcast::Sender<String>) -> CoderJob {
        CoderJob {
            id: "job-1".into(),
            session_id: "sess-1".into(),
            project_slug: None,
            repo: "owner/repo".into(),
            base_branch: "main".into(),
            agent_branch: "blazer-auto-x".into(),
            task: "do the thing".into(),
            status: CoderJobStatus::Running,
            created_at: Utc::now(),
            pending_question: None,
            progress_tx: Some(tx),
            cancel: None,
            injection_tx: None,
            host_tx: None,
        }
    }

    // Regression for the "stuck on running forever" bug: the WS forwarder
    // (main.rs) only flips the UI out of "running" via CoderJobDone when the
    // progress broadcast channel reports RecvError::Closed, i.e. every sender
    // clone is gone. A clone kept alive in CoderJob.progress_tx forever (as it
    // was before this fix) meant the channel never closed.
    async fn pending_question(manager: &CoderManager) -> Option<String> {
        manager
            .jobs
            .read()
            .await
            .get("job-1")
            .and_then(|job| job.pending_question.clone())
    }

    /// 2026-11-30, capture 21: the question went out on the progress feed, and
    /// the feed reaches the tab that launched the job and nobody else. A tab
    /// that reloads painted the question from the transcript but offered a
    /// clarification, so the answer arrived as a nudge and the agent kept
    /// waiting. The job itself has to say what it is waiting on.
    #[tokio::test]
    async fn a_question_the_agent_waits_on_stays_in_the_job_not_only_on_the_wire() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, mut rx) = broadcast::channel::<String>(8);
        manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), sample_job(tx.clone()));

        let text = note_question(
            &manager,
            "job-1",
            "¿Keep a Changelog?",
            &["Keep a Changelog".to_string(), "Formato libre".to_string()],
            &tx,
        )
        .await;

        let line = rx.try_recv().expect("the feed still carries it");
        // The question and its options travel as data: the label — and the
        // language it is written in — belongs to the surface that paints it.
        let payload: serde_json::Value = serde_json::from_str(
            line.strip_prefix("[ask:")
                .and_then(|rest| rest.strip_suffix(']'))
                .expect("an ask line"),
        )
        .expect("the payload is JSON");
        assert_eq!(payload["question"], "¿Keep a Changelog?");
        assert_eq!(
            payload["options"],
            serde_json::json!(["Keep a Changelog", "Formato libre"])
        );
        assert!(
            !line.contains("Opciones"),
            "the server words nothing the surface can say itself: {line}"
        );
        assert_eq!(
            pending_question(&manager).await.as_deref(),
            Some("¿Keep a Changelog?"),
            "a tab that reloads reads the question off the job"
        );
        assert_eq!(text, "¿Keep a Changelog?");
    }

    /// Answered is not waiting. Left behind, the question would turn the input
    /// box back into "answer" on a job that is already moving again.
    #[tokio::test]
    async fn answering_the_question_stops_the_job_waiting_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, _rx) = broadcast::channel::<String>(8);
        manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), sample_job(tx));

        manager
            .set_pending_question("job-1", Some("¿Keep a Changelog?".into()))
            .await;
        assert!(pending_question(&manager).await.is_some());

        manager.set_pending_question("job-1", None).await;
        assert_eq!(
            pending_question(&manager).await,
            None,
            "an answered question must not come back"
        );
    }

    /// The one reload the question does not survive, on purpose: a job that was
    /// waiting when the server went down is reconciled to `Error`, and the
    /// process that asked is gone with the restart.
    #[tokio::test]
    async fn a_restart_forgets_the_question_with_the_process_that_asked_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("coder_jobs").join("index.json");
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.pending_question = Some("¿Y ahora?".into());
        std::fs::write(&store, serde_json::to_vec_pretty(&vec![job]).unwrap()).unwrap();

        let manager = CoderManager::new(store.clone());

        let jobs = manager.jobs.read().await;
        let reloaded = jobs.get("job-1").expect("the job was kept");
        assert!(
            matches!(reloaded.status, CoderJobStatus::Error { .. }),
            "a job whose process died is an error: {:?}",
            reloaded.status
        );
        // The sentence the server wrote travels with its key: the web says it in
        // the reader's language, and a client that does not know the key still
        // reads the English fallback (2026-12-01).
        match &reloaded.status {
            CoderJobStatus::Error { code, message } => {
                assert_eq!(code.as_deref(), Some("coder_server_restarted"));
                assert!(message.contains("Server restarted"), "{message}");
            }
            other => panic!("expected an error, got {other:?}"),
        }
        assert_eq!(reloaded.pending_question, None);
        drop(jobs);

        let on_disk = std::fs::read_to_string(&store).unwrap();
        assert!(
            !on_disk.contains("¿Y ahora?"),
            "and the store says so too: {on_disk}"
        );
    }

    /// The person pressed Stop. The line that says so was Spanish only, and it
    /// reaches an English UI as Spanish (2026-12-01). It now travels as data
    /// with its key, the way the launch refusal and the restart do: the web
    /// words it, and the sentence stays as the fallback for a client that does
    /// not know the key.
    #[test]
    fn the_stopped_line_carries_its_key_so_the_web_can_word_it() {
        let line = stopped_progress_line();
        assert!(line.starts_with("[stopped:{"), "{line}");
        assert!(line.ends_with(']'), "{line}");
        let payload = &line["[stopped:".len()..line.len() - 1];
        let value: serde_json::Value =
            serde_json::from_str(payload).expect("the payload is data, not a sentence");
        assert_eq!(value["code"], CODER_STOPPED);
        assert!(
            value["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Parado"),
            "the fallback is the sentence the server used to write: {value}"
        );
    }

    #[tokio::test]
    async fn clearing_job_progress_tx_closes_the_channel_once_other_clones_drop() {
        let (tx, mut rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx.clone());
        // Simulate the pipeline's own short-lived clone (tx_c / the function-local
        // `progress_tx` parameter) still being alive at this instant.
        let pipeline_clone = tx.clone();
        drop(tx); // the original, already dropped by the time the job map holds it

        // Terminal transition: set status + clear the job's own sender, as the
        // fix does at every CoderJobStatus::{Done,Error,Cancelled} call site.
        job.status = CoderJobStatus::Done { pr_url: None };
        job.progress_tx = None;

        // The pipeline's transient clone is still alive -> channel not closed yet.
        drop(job); // job.progress_tx already None; dropping the job is a no-op here
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));

        // Once that last clone drops too (end of the pipeline/spawn scopes), the
        // channel closes and a pending recv resolves to Closed.
        drop(pipeline_clone);
        let result = rx.recv().await;
        assert!(matches!(
            result,
            Err(tokio::sync::broadcast::error::RecvError::Closed)
        ));
    }

    #[tokio::test]
    async fn leaving_job_progress_tx_set_keeps_the_channel_open_forever() {
        // Sanity check that documents the bug this fix closes: if the job's own
        // sender clone is NEVER cleared, recv() never sees Closed even after every
        // other clone is gone — the symptom the user saw (coder/builder stuck on
        // "running" after the agent actually finished).
        let (tx, mut rx) = broadcast::channel::<String>(8);
        let _job = sample_job(tx.clone());
        drop(tx);
        // `_job` (and its progress_tx clone) is still alive in this scope — the
        // bug: nothing ever clears it, so a sender always remains.
        let result = tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv()).await;
        // Times out: recv() would block forever, never observing Closed, because
        // `job` (and its progress_tx clone) is still alive in this scope.
        assert!(result.is_err(), "recv() should still be pending");
    }

    #[tokio::test]
    async fn persisted_done_job_survives_manager_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let store_path = tmp.path().join("coder_jobs").join("index.json");
        let manager = CoderManager::new(store_path.clone());
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Done {
            pr_url: Some("https://github.com/owner/repo/pull/1".into()),
        };
        job.progress_tx = None;
        manager.jobs.write().await.insert(job.id.clone(), job);
        manager.persist_snapshot().await.unwrap();

        let reloaded = CoderManager::new(store_path);
        let jobs = reloaded.jobs.read().await;
        let job = jobs.get("job-1").unwrap();
        assert_eq!(job.task, "do the thing");
        assert_eq!(
            job.status,
            CoderJobStatus::Done {
                pr_url: Some("https://github.com/owner/repo/pull/1".into())
            }
        );
    }

    #[test]
    fn new_index_path_migrates_legacy_coder_jobs_json() {
        let tmp = tempfile::tempdir().unwrap();
        let legacy_path = tmp.path().join("coder_jobs.json");
        let store_path = tmp.path().join("coder_jobs").join("index.json");
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Done { pr_url: None };
        job.progress_tx = None;
        std::fs::write(&legacy_path, serde_json::to_vec_pretty(&vec![job]).unwrap()).unwrap();

        let manager = CoderManager::new(store_path.clone());
        let jobs = manager.jobs.blocking_read();
        assert!(jobs.contains_key("job-1"));
        drop(jobs);
        assert!(store_path.exists());
    }

    #[test]
    fn the_coder_mailbox_lives_inside_the_persisted_sessions_volume() {
        let mut config = crate::config::Config::default();
        config.storage.sessions_dir = "/opt/blazer/data/sessions".into();
        let id = uuid::Uuid::new_v4().to_string();
        let root = coder_durable_root(&config, &id).expect("a UUID session gets a mailbox");
        // The compose file mounts ONLY data/sessions; a sibling directory would
        // vanish with the container and take undelivered results with it.
        assert!(root.starts_with("/opt/blazer/data/sessions"), "{root:?}");
        assert_eq!(coder_durable_root(&config, "not-a-uuid"), None);
    }

    #[test]
    fn git_auth_config_scopes_header_to_github_and_carries_token() {
        use base64::Engine as _;
        let (key, value) = git_auth_config("ghp_secret123");
        assert_eq!(key, "http.https://github.com/.extraHeader");
        // GitHub git smart-HTTP wants Basic (x-access-token:<token>), not Bearer.
        let expected =
            base64::engine::general_purpose::STANDARD.encode("x-access-token:ghp_secret123");
        assert_eq!(value, format!("Authorization: Basic {expected}"));
        assert!(value.starts_with("Authorization: Basic "));
        // The token must NOT be a URL-embedded credential form, and must not
        // leak verbatim (it's base64'd inside the Basic blob).
        assert!(!value.contains("@github.com"));
        assert!(!value.contains("ghp_secret123"));
    }

    /// Batch 125, item 10: the end of a job without a PR used to arrive as a
    /// Spanish sentence, in an interface that is translated. The server has no
    /// language of its own — `serverText` in the web words what it sends — so
    /// this carries the case and the count, and the sentence belongs to whoever
    /// reads it.
    #[test]
    fn no_pr_message_sends_the_case_and_not_a_sentence() {
        assert_eq!(no_pr_message(Some(0)), "[done:no-changes]");
        assert_eq!(no_pr_message(Some(3)), "[done:no-pr:3]");
        assert_eq!(no_pr_message(None), "[done:no-pr]");
        for message in [no_pr_message(Some(0)), no_pr_message(Some(3)), no_pr_message(None)] {
            assert!(
                message.is_ascii(),
                "the marker carries no prose of its own: {message}"
            );
        }
    }

    // Regression for A4 ("Coder no detecta 'sin cambios'"): a missing PR used to
    // produce the exact same generic message whether the agent genuinely had
    // nothing to propose or had made real commits that never became a PR.
    #[test]
    fn no_pr_message_distinguishes_no_commits_from_unopened_pr() {
        assert_eq!(no_pr_message(Some(0)), "[done:no-changes]");
        assert_eq!(no_pr_message(Some(3)), "[done:no-pr:3]");
    }

    #[test]
    fn no_pr_message_falls_back_to_generic_when_commit_count_unknown() {
        assert_eq!(no_pr_message(None), "[done:no-pr]");
    }

    #[tokio::test]
    async fn delete_job_removes_completed_job_and_persists() {
        let tmp = tempfile::tempdir().unwrap();
        let store_path = tmp.path().join("coder_jobs").join("index.json");
        let manager = CoderManager::new(store_path.clone());

        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job1 = sample_job(tx.clone());
        job1.id = "job-a".into();
        job1.status = CoderJobStatus::Done { pr_url: None };
        job1.progress_tx = None;

        let mut job2 = sample_job(tx);
        job2.id = "job-b".into();
        job2.status = CoderJobStatus::Done { pr_url: None };
        job2.progress_tx = None;

        manager.jobs.write().await.insert("job-a".into(), job1);
        manager.jobs.write().await.insert("job-b".into(), job2);
        manager.persist_snapshot().await.unwrap();

        let deleted = manager.delete_job("job-a").await.unwrap();
        assert!(deleted);
        assert!(!manager.jobs.read().await.contains_key("job-a"));
        assert!(manager.jobs.read().await.contains_key("job-b"));

        // Verify persisted
        let reloaded = CoderManager::new(store_path);
        assert!(!reloaded.jobs.read().await.contains_key("job-a"));
        assert!(reloaded.jobs.read().await.contains_key("job-b"));
    }

    #[tokio::test]
    async fn delete_job_returns_false_for_unknown_id() {
        let tmp = tempfile::tempdir().unwrap();
        let store_path = tmp.path().join("coder_jobs").join("index.json");
        let manager = CoderManager::new(store_path);
        let deleted = manager.delete_job("nonexistent").await.unwrap();
        assert!(!deleted);
    }

    #[tokio::test]
    async fn delete_job_refuses_running_job() {
        let tmp = tempfile::tempdir().unwrap();
        let store_path = tmp.path().join("coder_jobs").join("index.json");
        let manager = CoderManager::new(store_path);

        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Running;
        manager.jobs.write().await.insert("job-run".into(), job);

        let result = manager.delete_job("job-run").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Cancel"));
    }

    /// 2026-11-30, §4.1 step 7: an agent that never got built — or whose loop
    /// fell over — only reached the server log, and the pipeline went on to
    /// look for a PR an agent that never ran could not have opened. The job
    /// ended as "done, no PR", which reads as a job that worked. It has to end
    /// as `Error`, carrying the reason.
    #[tokio::test]
    async fn an_agent_that_never_builds_ends_the_job_in_error_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, mut rx) = broadcast::channel::<String>(8);
        manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), sample_job(tx.clone()));
        drop(tx); // the job's own sender is the last one

        let recorded =
            record_agent_failure(&manager, "job-1", "Failed to build agent: no main provider")
                .await;

        assert!(recorded, "there was a job to record it on");
        let jobs = manager.jobs.read().await;
        let job = jobs.get("job-1").expect("the job is kept");
        match &job.status {
            CoderJobStatus::Error { message, .. } => assert!(
                message.contains("no main provider"),
                "the reason travels with the failure: {message}"
            ),
            other => panic!("a failed start is an error, not {other:?}"),
        }
        assert_eq!(
            job.pending_question, None,
            "an agent that never ran waits for no answer"
        );
        drop(jobs);

        // The WS forwarder only flips the tab out of "running" when the feed
        // closes, so the failure must let go of the job's own sender.
        assert!(matches!(
            rx.recv().await,
            Err(tokio::sync::broadcast::error::RecvError::Closed)
        ));
    }

    /// 2026-11-30, §4.2: the ledger, the model and the context window were the
    /// server's ACTIVE provider's even when the form sent the job to another
    /// one. The spend landed on the wrong page, the model named was not the one
    /// running, and the compaction ladder budgeted against a window this
    /// conversation did not have.
    #[test]
    fn the_job_books_the_provider_the_form_chose() {
        let mut chosen = blazer_common::llm::ProviderConfig::default();
        chosen.base_url = "https://api.moonshot.ai/v1".into();
        chosen.model_name = Some("kimi-k2".into());
        chosen.context_window_tokens = Some(262_144);

        let provider = JobProvider::resolve(
            Some(("moonshot".into(), chosen)),
            "ornith",
            Some("ornith-32b".into()),
            8_192,
        );

        assert_eq!(
            provider.id, "moonshot",
            "the ledger groups the spend by the provider that spent it"
        );
        assert_eq!(provider.model.as_deref(), Some("kimi-k2"));
        assert_eq!(
            provider.context_window_tokens, 262_144,
            "the window is the chosen model's, not the active provider's"
        );
    }

    /// No provider in the form still means the server's active one: that path
    /// had the right answer and must keep it.
    #[test]
    fn a_job_left_on_the_server_default_books_the_active_provider() {
        let provider = JobProvider::resolve(None, "ornith", Some("ornith-32b".into()), 8_192);

        assert_eq!(provider.id, "ornith");
        assert_eq!(provider.model.as_deref(), Some("ornith-32b"));
        assert_eq!(provider.context_window_tokens, 8_192);
    }

    /// A configured provider that never declared a window: the active one's is
    /// the only number there is, and it beats zero.
    #[test]
    fn a_chosen_provider_without_a_declared_window_falls_back_to_the_active_one() {
        let mut chosen = blazer_common::llm::ProviderConfig::default();
        chosen.model_name = Some("kimi-k2".into());
        chosen.context_window_tokens = None;

        let provider = JobProvider::resolve(Some(("moonshot".into(), chosen)), "ornith", None, 8_192);

        assert_eq!(provider.context_window_tokens, 8_192);
        assert_eq!(provider.model.as_deref(), Some("kimi-k2"));
    }

    /// Lote 160: the mode decides whether the turn carries `tools` on the wire
    /// or teaches the text protocol in the prompt, and it belongs to the pair
    /// the job runs. Reading the server's ACTIVE model answered for a provider
    /// and a model this job never mentioned.
    #[test]
    fn the_jobs_tool_mode_is_the_one_of_the_pair_it_chose() {
        let mut active = crate::config::LlmConfig::default();
        active.model_name = Some("texto-puro".into());
        let mut chosen = crate::config::LlmConfig::default();
        chosen.model_name = Some("deepseek-v4-1-flash-1017".into());
        chosen
            .model_tool_call
            .insert("deepseek-v4-1-flash-1017".into(), true);

        let job = JobProvider::resolve(
            Some((
                "mistral-1".into(),
                chosen.to_provider_config_for("mistral-1"),
            )),
            "ornith",
            active.model_name.clone(),
            8_192,
        );
        let mut providers = std::collections::BTreeMap::new();
        providers.insert("ornith".to_string(), active);
        providers.insert("mistral-1".to_string(), chosen);

        assert_eq!(
            job.tool_mode(&providers),
            blazer_common::llm::ToolMode::Native,
            "the catalogue flags the model this job runs for native calls"
        );
        assert_eq!(
            providers["ornith"].tool_mode_for_active_model(),
            blazer_common::llm::ToolMode::Text,
            "the active model is another pair, and it says something else"
        );
    }

    /// A provider this server has no entry for declared nothing at all, which
    /// is the text protocol — the tool mode's own default, not a guess.
    #[test]
    fn a_job_on_a_provider_this_server_does_not_know_declares_nothing() {
        let job = JobProvider {
            id: "otro".into(),
            model: Some("algun-modelo".into()),
            context_window_tokens: 8_192,
        };

        assert_eq!(
            job.tool_mode(&std::collections::BTreeMap::new()),
            blazer_common::llm::ToolMode::Text
        );
    }

    /// 2026-11-30, §4.2: the chat's builder hands its agent every configured
    /// provider; the Coder's handed it none, so a sub-agent whose profile pins
    /// another provider could not find it. Containment, not an exact count:
    /// the writable provider store is another source for the same map.
    #[test]
    fn the_coders_builder_knows_the_providers_a_subagent_may_pin() {
        let mut config = crate::config::Config::default();
        let mut active = crate::config::LlmConfig::default();
        active.base_url = "http://ornith.local:8080".into();
        active.model_name = Some("ornith-32b".into());
        config.providers.insert("ornith".into(), active);
        let mut paid = crate::config::LlmConfig::default();
        paid.base_url = "https://api.moonshot.ai/v1".into();
        paid.model_name = Some("kimi-k2".into());
        config.providers.insert("moonshot".into(), paid);

        let catalog = provider_catalog(&config);

        assert!(
            catalog.contains_key("moonshot"),
            "a sub-agent's own provider has to be there: {:?}",
            catalog.keys().collect::<Vec<_>>()
        );
        assert_eq!(catalog["moonshot"].model_name.as_deref(), Some("kimi-k2"));
        assert_eq!(catalog["moonshot"].base_url, "https://api.moonshot.ai/v1");
        assert!(catalog.contains_key("ornith"), "and the parent's too");
    }

    /// 2026-11-30, §4.1 step 6: pressing Stop while the job was cloning painted
    /// `Cancelled`, and the pipeline painted `Running` over it a moment later.
    /// The job flickered between the two and the tab "resumed" a job nobody
    /// wanted. A stopped job stays stopped, and the pipeline stops with it.
    #[tokio::test]
    async fn a_job_stopped_while_it_cloned_does_not_go_back_to_running() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Cancelled;
        manager.jobs.write().await.insert("job-1".into(), job);

        let may_run = manager.mark_running("job-1").await;

        assert!(!may_run, "the pipeline must not run a job that was stopped");
        assert_eq!(
            manager.jobs.read().await["job-1"].status,
            CoderJobStatus::Cancelled,
            "and the job keeps saying it is stopped"
        );
    }

    /// The same call on a job nobody stopped is the ordinary "running" it has
    /// always been.
    #[tokio::test]
    async fn a_job_nobody_stopped_goes_on_running() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Cloning;
        manager.jobs.write().await.insert("job-1".into(), job);

        assert!(manager.mark_running("job-1").await);
        assert_eq!(
            manager.jobs.read().await["job-1"].status,
            CoderJobStatus::Running
        );
    }
}

#[cfg(test)]
mod agent_error_text_tests {
    #[test]
    fn a_job_error_names_the_provider_it_ran_on() {
        let text = super::agent_error_text(
            "server default «opencode-go»",
            "HTTP 401 (authentication failed): Missing API key.",
        );
        assert!(text.contains("opencode-go"), "{text}");
        assert!(text.contains("Missing API key"), "{text}");
    }
}

#[cfg(test)]
mod setup_command_tests {
    use super::{coder_job_project, in_jail_setup_command, signature_for, Signature};
    use blazer_common::remote_sign::Coauthor;

    /// The switch decided on 2026-11-29 is Blazer's mark, as in the TUI: ON —
    /// the default — Blazer authors the commits with the person as co-author;
    /// OFF, the commits are the person's own, with no Blazer anywhere.
    #[test]
    fn the_switch_decides_whether_blazer_signs_the_commits() {
        let person = Coauthor::new("octocat", 42);

        let signed = signature_for(true, Some(person.clone()));
        let cmd = in_jail_setup_command("/w/repo/app", "b", "hdr", "tok", &signed);
        assert!(cmd.contains("user.name 'Blazer'"), "{cmd}");
        assert!(
            cmd.contains("Co-Authored-By: octocat <42+octocat@users.noreply.github.com>"),
            "{cmd}"
        );

        let unsigned = signature_for(false, Some(person));
        let cmd = in_jail_setup_command("/w/repo/app", "b", "hdr", "tok", &unsigned);
        assert!(cmd.contains("user.name 'octocat'"), "the person authors: {cmd}");
        assert!(
            cmd.contains("user.email '42+octocat@users.noreply.github.com'"),
            "{cmd}"
        );
        assert!(!cmd.contains("user.name 'Blazer'"), "{cmd}");
        assert!(
            !cmd.contains("--trailer"),
            "no co-author line is added when the switch is off: {cmd}"
        );
    }

    /// With no account connected there is nobody else to author the commits:
    /// Blazer signs alone, whatever the switch says, and invents no co-author.
    #[test]
    fn no_account_means_blazer_signs_alone() {
        for enabled in [true, false] {
            let cmd = in_jail_setup_command(
                "/w/repo/app",
                "b",
                "hdr",
                "tok",
                &signature_for(enabled, None),
            );
            assert!(cmd.contains("user.name 'Blazer'"), "{cmd}");
            assert!(!cmd.contains("Co-Authored-By: "), "{cmd}");
        }
    }

    // A coder job's commits are Blazer's, with the person who launched the job
    // as co-author. `coder@blazer.local` — an address no GitHub account answers
    // to — is gone, and the signing travels with the branch setup so there is
    // one place that names it.
    #[test]
    fn the_coder_setup_signs_as_blazer_with_the_person_as_coauthor() {
        let person = Coauthor::new("octocat", 42);
        let cmd = in_jail_setup_command(
            "/workspaces/ws1/repo/app",
            "blazer-auto-abc12345",
            "Authorization: Basic aGRy",
            "ghp_tok",
            &Signature::Blazer(Some(person.clone())),
        );
        assert!(cmd.contains("user.name 'Blazer'"), "{cmd}");
        assert!(
            cmd.contains("user.email 'blazer@fenixmotionsystems.com'"),
            "{cmd}"
        );
        assert!(cmd.contains("prepare-commit-msg"), "{cmd}");
        assert!(
            cmd.contains("Co-Authored-By: octocat <42+octocat@users.noreply.github.com>"),
            "{cmd}"
        );
        assert!(!cmd.contains("coder@blazer.local"), "{cmd}");
        assert!(!cmd.contains("Blazer Coder"), "{cmd}");
        // Still sets up what it did before: branch, push credential, gh token.
        assert!(
            cmd.contains("git checkout -b 'blazer-auto-abc12345'"),
            "{cmd}"
        );
        assert!(
            cmd.contains("git config http.https://github.com/.extraHeader"),
            "{cmd}"
        );
        assert!(cmd.contains("export GH_TOKEN=%s\\n' 'ghp_tok'"), "{cmd}");
    }

    // DA5, task 5: the form's «Proyecto (opcional)» wins over the session's
    // scope, because the person picked it there and the job is about to read
    // that project's knowledge and memory. A slug that is not one is ignored.
    #[test]
    fn the_project_the_form_chose_is_the_jobs_scope() {
        assert_eq!(
            coder_job_project(Some("zorro"), Some("otro".to_string())),
            Some("zorro".to_string())
        );
        assert_eq!(
            coder_job_project(None, Some("otro".to_string())),
            Some("otro".to_string()),
            "no choice keeps the launch session's project, as before"
        );
        assert_eq!(
            coder_job_project(Some("   "), Some("otro".to_string())),
            Some("otro".to_string())
        );
        assert_eq!(
            coder_job_project(Some("../escape"), Some("otro".to_string())),
            Some("otro".to_string()),
            "a slug that is not one cannot become a project scope"
        );
        assert_eq!(
            coder_job_project(Some("zorro"), None),
            Some("zorro".to_string())
        );
        assert_eq!(coder_job_project(None, None), None);
    }

    // Without a connected account the job still runs: Blazer signs alone, and
    // no hook is written, so no invented co-author ends up in the commits.
    #[test]
    fn without_a_known_person_the_coder_signs_alone() {
        let cmd = in_jail_setup_command(
            "/workspaces/ws1/repo/app",
            "blazer-auto-abc12345",
            "Authorization: Basic aGRy",
            "ghp_tok",
            &Signature::Blazer(None),
        );
        assert!(cmd.contains("user.name 'Blazer'"), "{cmd}");
        assert!(!cmd.contains("prepare-commit-msg"), "{cmd}");
        assert!(!cmd.contains("Co-Authored-By:"), "{cmd}");
    }
}

#[cfg(test)]
mod agent_tools_tests {
    use super::*;
    use blazer_common::llm::{ChatInput, LlmHealth, LlmProvider, StreamEvent, ToolMode};
    use std::future::Future;
    use std::collections::VecDeque;
    use std::pin::Pin;
    use std::sync::Mutex;

    /// A provider that writes down what the agent asked it and answers with one
    /// sentence — the shape of the failure this lote is about (a job that ends
    /// after one line, with nothing done).
    #[derive(Default)]
    struct RecordingProvider {
        asked: Mutex<Vec<ChatInput>>,
    }

    impl LlmProvider for RecordingProvider {
        fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            self.asked.lock().unwrap().push(input);
            let (tx, rx) = mpsc::channel(8);
            tokio::spawn(async move {
                let _ = tx
                    .send(StreamEvent::Token {
                        content: "I'll start by looking at the relevant files.".into(),
                    })
                    .await;
                let _ = tx
                    .send(StreamEvent::Done {
                        tokens_predicted: 0,
                        tokens_evaluated: 0,
                        duration_ms: 0,
                        finish_reason: None,
                    })
                    .await;
            });
            rx
        }
    }

    fn recording_provider() -> Arc<RecordingProvider> {
        Arc::new(RecordingProvider::default())
    }

    fn handle(provider: &Arc<RecordingProvider>) -> crate::backend::BackendProviderHandle {
        crate::backend::BackendProviderHandle {
            id: "mistral-1".into(),
            config: crate::config::LlmConfig::default(),
            client: Arc::clone(provider) as Arc<dyn LlmProvider>,
        }
    }

    /// The manifest the pipeline builds for a job: `run_coder_job_pipeline`
    /// hands `build_host_capabilities_manifest` the web surface, the autonomous
    /// workload and the job's runner workspace, and nothing else that touches
    /// the tool list.
    fn coder_manifest(provider: &Arc<RecordingProvider>) -> String {
        coder_manifest_at(provider, "http://runner.invalid", "ws-tools")
    }

    /// The same manifest against a runner a test can talk to: `/workspaces/<id>`
    /// is the jail's own view of the job, and `repo/<name>` is the clone inside
    /// it (the pipeline points `workspace.repoDir` at it after building).
    fn coder_manifest_at(
        provider: &Arc<RecordingProvider>,
        runner_base: &str,
        workspace_id: &str,
    ) -> String {
        let routes = crate::backend::BackendRouteHandles {
            agent: handle(provider),
            fim: handle(provider),
            vision: handle(provider),
            oracle: handle(provider),
            configured_fim_provider_id: None,
            configured_vision_provider_id: None,
            configured_oracle_provider_id: None,
        };
        let mut manifest = build_host_capabilities_manifest(
            &crate::config::Config::default(),
            &routes,
            blazer_common::ClientSurface::Web,
            PromptWorkload::Autonomous,
            Some("coder-tools"),
            None,
            Some((runner_base, workspace_id)),
            None,
            None,
            None,
            &[],
            false,
            None,
        );
        if let Some(workspace) = manifest
            .get_mut("workspace")
            .and_then(|workspace| workspace.as_object_mut())
        {
            workspace.insert(
                "repoDir".to_string(),
                serde_json::Value::String(format!(
                    "/workspaces/{workspace_id}/repo/blazer"
                )),
            );
        }
        serde_json::to_string_pretty(&manifest).expect("the manifest serializes")
    }

    /// 09-12: every coder job ended after one sentence, and the recording of the
    /// only request showed a body with no `tools` key at all. Without tools a
    /// model can do nothing, and the turn ends there. The agent the pipeline
    /// builds has to reach the provider asking for the tools its turn needs:
    /// reading and writing the repo, and the runner's shell.
    #[tokio::test]
    async fn a_coder_job_asks_the_provider_for_the_tools_its_turn_needs() {
        let store = tempfile::tempdir().expect("a temp dir");
        let provider = recording_provider();
        let (event_tx, _event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .skills_enabled(false)
            .main_provider(Arc::clone(&provider) as Arc<dyn LlmProvider>)
            .context_window_tokens(200_000)
            .session_store_dir(store.path().to_path_buf())
            .workspace_dir(store.path().to_path_buf())
            .plans_scope(blazer_core::PlansScope::Session)
            .host_capabilities_manifest(coder_manifest(&provider))
            .system_prompt("You are Blazer.".into())
            // What the job's own (provider, model) pair resolves to on the
            // server this was reported from.
            .tool_mode(ToolMode::Native)
            .with_ask_user_tool_enabled(true)
            .use_builtin_agent("build")
            .session_id("coder-tools".into())
            .build(event_tx)
            .expect("the coder's agent builds");

        agent
            .run_autonomous_loop(
                "[Autonomous task on owner/repo branch blazer-auto-x]\nrename the thing".into(),
            )
            .await
            .expect("the turn runs");

        let asked = provider.asked.lock().unwrap();
        assert_eq!(asked.len(), 1, "one turn, one call");
        let names: Vec<String> = asked[0]
            .tools
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        for wanted in ["read_file", "write_file", "edit_file", "bash"] {
            assert!(
                names.iter().any(|name| name == wanted),
                "a coder turn has to be offered `{wanted}`: {names:?}"
            );
        }
    }

    /// Lote 166: the coder's model is offered the TUI's own tools — the names
    /// and schemas a coding model is trained on — and NOT the web chat's
    /// `workspace_exec` wrapper. Behind them the same runner jail runs the
    /// shell, which is why the shell is `bash` here and not that wrapper.
    #[tokio::test]
    async fn a_coder_job_is_offered_the_tuis_tools_and_not_the_web_chats_wrapper() {
        let store = tempfile::tempdir().expect("a temp dir");
        let provider = recording_provider();
        let as_llm: Arc<dyn LlmProvider> = Arc::clone(&provider) as Arc<dyn LlmProvider>;
        let (event_tx, _event_rx) = mpsc::channel(64);
        let mut agent = coder_agent(&as_llm, store.path(), coder_manifest(&provider), event_tx);
        agent
            .run_autonomous_loop("[Autonomous task on owner/repo branch blazer-auto-x]\nfix it".into())
            .await
            .expect("the turn runs");

        let asked = provider.asked.lock().unwrap();
        let names: Vec<String> = asked[0]
            .tools
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        for wanted in [
            "bash",
            "read_file",
            "write_file",
            "edit_file",
            "list_dir",
            "grep",
            "glob",
            "git",
        ] {
            assert!(
                names.iter().any(|name| name == wanted),
                "a coder job works like the TUI and needs `{wanted}`: {names:?}"
            );
        }
        assert!(
            !names.iter().any(|name| name == "workspace_exec"),
            "the wrapper is the web chat's, and offering it costs the coder a turn: {names:?}"
        );
    }

    /// Lote 166: the job's manifest is the prose its model reads about the
    /// jail. It named `workspace_exec` for every runtime, and a coder job is
    /// not offered that tool any more: a block that tells it to run everything
    /// with a tool it does not have is the wasted turn this lote is about.
    #[test]
    fn the_jobs_manifest_describes_the_shell_the_model_was_given() {
        let provider = recording_provider();
        let routes = crate::backend::BackendRouteHandles {
            agent: handle(&provider),
            fim: handle(&provider),
            vision: handle(&provider),
            oracle: handle(&provider),
            configured_fim_provider_id: None,
            configured_vision_provider_id: None,
            configured_oracle_provider_id: None,
        };

        let coder: serde_json::Value = serde_json::from_str(&coder_manifest(&provider)).unwrap();
        let coder_jail = coder["workspace"]["runner"].to_string();
        for wanted in ["bash", "git", "gh pr create"] {
            assert!(
                coder_jail.contains(wanted),
                "the coder's jail must describe what it has — `{wanted}` — not the chat's wrapper: {coder_jail}"
            );
        }
        assert!(
            !coder_jail.contains("workspace_exec"),
            "the coder has no workspace_exec to be told about: {coder_jail}"
        );
        assert_eq!(
            coder["workspace"]["runner"]["shell"], "bash",
            "the manifest says which tool drives its jail, so no reader has to guess"
        );
        assert_eq!(
            coder["workspace"]["repoDir"], "/workspaces/ws-tools/repo/blazer",
            "and names the clone the shell starts in"
        );
        // What the model reads every turn: the turn's own hint. It says which
        // shell it has, and never the wrapper's name.
        let hint = build_host_capabilities_prompt_hint(&coder);
        assert!(hint.contains("`bash`"), "{hint}");
        assert!(
            hint.contains("/workspaces/ws-tools/repo/blazer"),
            "the hint says where commands start: {hint}"
        );
        assert!(!hint.contains("workspace_exec"), "{hint}");

        // The web chat's block is unchanged: there the wrapper IS the shell.
        let web = build_host_capabilities_manifest(
            &crate::config::Config::default(),
            &routes,
            blazer_common::ClientSurface::Web,
            PromptWorkload::Chat,
            Some("chat-tools"),
            None,
            Some(("http://runner.invalid", "ws-chat")),
            None,
            None,
            None,
            &[],
            false,
            None,
        );
        let chat_jail = web["workspace"]["runner"].to_string();
        assert!(
            chat_jail.contains("workspace_exec"),
            "the web chat still drives its jail with workspace_exec: {chat_jail}"
        );
    }

    /// A provider that answers the first call with one tool call and the rest
    /// with a sentence — a job that gets as far as using its shell.
    struct ShellProvider {
        asked: Mutex<Vec<ChatInput>>,
        script: Mutex<VecDeque<Vec<StreamEvent>>>,
    }

    impl ShellProvider {
        fn running(name: &str, args: serde_json::Value) -> Self {
            let done = || StreamEvent::Done {
                tokens_predicted: 0,
                tokens_evaluated: 0,
                duration_ms: 0,
                finish_reason: None,
            };
            Self {
                asked: Mutex::new(Vec::new()),
                script: Mutex::new(VecDeque::from(vec![
                    vec![
                        StreamEvent::ToolCalls(vec![blazer_common::llm::NativeToolCall {
                            id: "call_1".into(),
                            name: name.into(),
                            arguments: args,
                        }]),
                        done(),
                    ],
                    vec![
                        StreamEvent::Token {
                            content: "done".into(),
                        },
                        done(),
                    ],
                ])),
            }
        }
    }

    impl LlmProvider for ShellProvider {
        fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
            Box::pin(async {
                Ok(LlmHealth {
                    status: "ok".into(),
                    slots_idle: None,
                    slots_processing: None,
                })
            })
        }

        fn stream_completion(
            &self,
            input: ChatInput,
            _cancel: CancellationToken,
        ) -> mpsc::Receiver<StreamEvent> {
            self.asked.lock().unwrap().push(input);
            let events = self.script.lock().unwrap().pop_front().unwrap_or_default();
            let (tx, rx) = mpsc::channel(8);
            tokio::spawn(async move {
                for event in events {
                    let _ = tx.send(event).await;
                }
            });
            rx
        }
    }

    /// An in-process stand-in for the runner's `/exec`: it answers one record
    /// and keeps the body of every command the jail was asked to run.
    async fn mock_runner(payload: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let head_end = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse::<usize>().ok())
                                .unwrap_or(0);
                            while buf.len() < pos + 4 + len {
                                let n = sock.read(&mut chunk).await.unwrap_or(0);
                                if n == 0 {
                                    break;
                                }
                                buf.extend_from_slice(&chunk[..n]);
                            }
                            break pos + 4;
                        }
                    };
                    log.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&buf[head_end..]).to_string());
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn coder_agent(
        provider: &Arc<dyn LlmProvider>,
        store: &std::path::Path,
        manifest: String,
        event_tx: mpsc::Sender<blazer_core::AgentMessage>,
    ) -> blazer_core::Agent {
        AgentBuilder::new()
            .skills_enabled(false)
            .main_provider(Arc::clone(provider))
            .context_window_tokens(200_000)
            .session_store_dir(store.to_path_buf())
            .workspace_dir(store.to_path_buf())
            .plans_scope(blazer_core::PlansScope::Session)
            .host_capabilities_manifest(manifest)
            .system_prompt("You are Blazer.".into())
            .tool_mode(ToolMode::Native)
            .with_ask_user_tool_enabled(true)
            .use_builtin_agent("build")
            .session_id("coder-tools".into())
            .build(event_tx)
            .expect("the coder's agent builds")
    }

    /// Lote 166: `bash` on a coder job runs in the job's runner — the same jail
    /// `workspace_exec` uses, reached over HTTP — and what the command wrote
    /// comes back to the model as its tool result.
    #[tokio::test]
    async fn a_coder_jobs_bash_runs_in_the_jobs_runner() {
        let store = tempfile::tempdir().expect("a temp dir");
        let (base, seen) =
            mock_runner(r#"{"stdout":"test result: ok. 3 passed\n","stderr":"","exit_code":0}"#)
                .await;
        let provider: Arc<dyn LlmProvider> = Arc::new(ShellProvider::running(
            "bash",
            serde_json::json!({ "command": "cargo test -p blazer-core" }),
        ));
        let recorder = Arc::clone(&provider);
        let (event_tx, mut event_rx) = mpsc::channel(64);
        tokio::spawn(async move { while event_rx.recv().await.is_some() {} });
        let manifest = {
            // The engine handle only shapes the prompt: any provider will do.
            let recording = recording_provider();
            coder_manifest_at(&recording, &base, "ws-coder")
        };
        let mut agent = coder_agent(&recorder, store.path(), manifest, event_tx);
        agent
            .run_autonomous_loop("[Autonomous task on owner/repo branch blazer-auto-x]\nrun the tests".into())
            .await
            .expect("the turn runs");

        let bodies = seen.lock().unwrap();
        assert_eq!(
            bodies.len(),
            1,
            "the command went to the job's runner and nowhere else: {bodies:?}"
        );
        let body: serde_json::Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!(body["command"], "cargo test -p blazer-core");
        assert_eq!(body["workspace_id"], "ws-coder");
        assert_eq!(
            body["cwd"], "/workspaces/ws-coder/repo/blazer",
            "the shell starts in the repo the job cloned"
        );
    }

    /// ...and the gate is still in front of it. A line that would lose work is
    /// refused by the guardrails, so the jail never sees it and the model reads
    /// why: the runner is the containment, not a way around the rules.
    #[tokio::test]
    async fn a_coder_jobs_bash_still_answers_to_the_guardrails() {
        let store = tempfile::tempdir().expect("a temp dir");
        let (base, seen) = mock_runner(r#"{"stdout":"should not run","stderr":"","exit_code":0}"#).await;
        let provider = Arc::new(ShellProvider::running(
            "bash",
            serde_json::json!({ "command": "git reset --hard" }),
        ));
        let as_llm: Arc<dyn LlmProvider> = provider.clone();
        let (event_tx, mut event_rx) = mpsc::channel(64);
        tokio::spawn(async move { while event_rx.recv().await.is_some() {} });
        let manifest = {
            let recording = recording_provider();
            coder_manifest_at(&recording, &base, "ws-coder")
        };
        let mut agent = coder_agent(&as_llm, store.path(), manifest, event_tx);
        agent
            .run_autonomous_loop("[Autonomous task on owner/repo branch blazer-auto-x]\nundo it".into())
            .await
            .expect("the turn runs");

        assert!(
            seen.lock().unwrap().is_empty(),
            "a command that loses work must not reach the jail"
        );
        let inputs = provider.asked.lock().unwrap();
        assert_eq!(inputs.len(), 2, "the model is told and answers again");
        let told = inputs[1]
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            told.contains("git tool"),
            "the refusal names the way that saves a recovery point first: {told}"
        );
    }
}

