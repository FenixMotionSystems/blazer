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
use blazer_common::spend::{SpendLimits, SpendMeter, Spent};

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
    /// The runner workspace this job's clone and branch live in, once they are
    /// there. Recorded so a job that was stopped can go back to it: the runner
    /// hands out a fresh id per workspace, so the id is the only way back to the
    /// jail the agent was working in (lote 193). Absent until the clone and the
    /// branch are ready, which is also the honest answer for a job stopped
    /// before that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The provider and model the form chose, if it chose any: a resumed job
    /// runs on the pair it started on, instead of quietly falling back to the
    /// server's active one (lote 193, the same rule as lote 14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The account that asked for the job, which is whose page of the ledger its
    /// spend lands on. Kept with the job so a resumed run books the same way as
    /// the launch did (lote 193).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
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
    /// What the job may do with the repository.
    #[serde(default)]
    pub mode: CoderMode,
    /// Who asked for it, when it was not the person at the web: shown as it
    /// came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// The request a service launched it with. Asking again with the same id
    /// finds this job instead of starting another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ServiceRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u64>,
    /// What it has spent, as of the last time it was written down.
    #[serde(default)]
    pub spent: Spent,
    /// The agent's last words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    /// The live count behind `spent`, while the job runs.
    #[serde(skip)]
    pub meter: Option<Arc<SpendMeter>>,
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

impl CoderJob {
    /// Spent so far: the live count while there is one.
    pub fn spent_now(&self) -> Spent {
        self.meter.as_ref().map_or(self.spent, |meter| meter.spent())
    }

    fn limits(&self) -> SpendLimits {
        SpendLimits { max_cost_usd: self.max_cost, max_calls: self.max_steps }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoderMode {
    /// Works on a branch of its own, pushes it and opens the PR.
    #[default]
    Change,
    /// Reads and answers. The jail gets no GitHub credential after the clone,
    /// so what cannot be done does not depend on what the model decides.
    Look,
}

/// The request behind a job a service launched, kept whole to tell a repeated
/// one from a different one that reuses its id.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ServiceRequest {
    /// Whose id it is: the service's key, or the account.
    pub caller: String,
    pub request_id: String,
    pub body: serde_json::Value,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoderJobStatus {
    Cloning,
    Running,
    /// Somebody pressed Stop and the agent has not finished stopping: it may
    /// still be spending. `Cancelled` comes when it has.
    Stopping,
    Done { pr_url: Option<String> },
    /// It reached the ceiling it was launched with.
    Budget { reason: String },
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

/// Key of "the workspace this job was stopped in is gone" (lote 193). The words
/// live in the web's `i18n.ts` (`serverCoderWorkspaceGone`), next to the offer to
/// start a new job with the same task; the sentence here is the fallback.
pub const CODER_WORKSPACE_GONE: &str = "coder_workspace_gone";

/// Key of "this job is not stopped, so there is nothing to resume" (lote 193).
pub const CODER_NOT_STOPPED: &str = "coder_not_stopped";

/// Key of "no job by that id" (lote 193).
pub const CODER_JOB_NOT_FOUND: &str = "coder_job_not_found";

/// Key of "the job could not be started again, for a reason of its own"
/// (lote 193): a refusal that is a diagnostic rather than copy.
pub const CODER_RESUME_FAILED: &str = "coder_resume_failed";

pub struct CoderManager {
    pub jobs: RwLock<HashMap<String, CoderJob>>,
    store_path: PathBuf,
}

impl CoderJobStatus {
    /// The job still has a pipeline behind it.
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Cloning | Self::Running | Self::Stopping)
    }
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
                        // A stop the restart overtook did what it asked for.
                        if job.status == CoderJobStatus::Stopping {
                            job.status = CoderJobStatus::Cancelled;
                            job.pending_question = None;
                            reconciled_stale_jobs = true;
                        }
                        if job.status.is_live() {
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

    /// Ask a job to stop. `false` when there is no such job.
    ///
    /// The one door for the socket and the API. It does not say the job has
    /// stopped: the pipeline does, once the agent is out and nothing can spend
    /// any more. Asking a finished job is not an error and changes nothing.
    pub async fn stop_job(&self, id: &str) -> bool {
        {
            let mut jobs = self.jobs.write().await;
            let Some(job) = jobs.get_mut(id) else {
                return false;
            };
            if !job.status.is_live() {
                return true;
            }
            if let Some(cancel) = &job.cancel {
                cancel.cancel();
            }
            if let Some(tx) = &job.host_tx {
                let _ = tx.send(HostMessage::Cancel);
            }
            job.status = CoderJobStatus::Stopping;
        }
        if let Err(e) = self.persist_snapshot().await {
            warn!("failed to persist coder job {id} while it stops: {e}");
        }
        true
    }

    /// Write down how a job ended, with what it spent and said. Every ending
    /// goes through here.
    async fn finish(&self, id: &str, status: CoderJobStatus, report: Option<String>) {
        {
            let mut jobs = self.jobs.write().await;
            if let Some(job) = jobs.get_mut(id) {
                job.spent = job.spent_now();
                job.meter = None;
                job.status = status;
                // A job that is over waits for no answer.
                job.pending_question = None;
                // Let the broadcast channel close: that is what tells a tab
                // the job is no longer running.
                job.progress_tx = None;
                if report.is_some() {
                    job.report = report;
                }
            }
        }
        if let Err(e) = self.persist_snapshot().await {
            warn!("failed to persist the end of coder job {id}: {e}");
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
        if job.status.is_live() {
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

/// The same `/exec`, for a job going back to the jail it was stopped in
/// (lote 193): the signature, the push credential and `GH_TOKEN` again — all of
/// them can have gone stale while the job was stopped — and the branch checked
/// out where it is.
///
/// The branch is NOT cut again: `git checkout -b` fails on a branch that already
/// exists, and the whole point of a resume is that the branch and the work in it
/// are still there. The fallback covers a job whose branch never got cut.
fn in_jail_resume_command(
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
         && git checkout {branch} 2>/dev/null || git checkout -b {branch} \
         && printf 'export GH_TOKEN=%s\\n' {tok} >> \"$HOME/.bash_profile\"",
        repo = sq(repo_dir),
        signing = signing,
        hdr = sq(extra_header),
        branch = sq(branch),
        tok = sq(token),
    )
}

/// What to launch, whoever asks: the web's form or a service.
pub struct LaunchRequest {
    pub session_id: String,
    pub repo: String,
    pub base_branch: String,
    pub task: String,
    /// The task with whatever was attached to it.
    pub prompt: String,
    pub token: String,
    /// The project the form chose, if any (DA5). A blank or malformed slug is
    /// ignored: the session's own scope is what the job had before.
    pub project: Option<String>,
    /// The provider the form chose, with the id it chose it by: the ledger
    /// groups by that id, and `ProviderConfig` alone does not carry it.
    pub provider_override: Option<(String, ProviderConfig)>,
    /// The account that asked for the job: its spend lands on its own page of
    /// the ledger, exactly like a chat turn's.
    pub account: Option<String>,
    pub mode: CoderMode,
    pub origin: Option<String>,
    pub request: Option<ServiceRequest>,
    pub limits: SpendLimits,
}

pub enum Launched {
    Started(String, broadcast::Receiver<String>),
    /// The same request had launched this job already.
    Already(String),
    /// Its id had been used for another request.
    Conflict,
}

pub async fn launch_coder_job(state: Arc<AppState>, launch: LaunchRequest) -> Result<Launched> {
    let LaunchRequest {
        session_id,
        repo,
        base_branch,
        task,
        prompt,
        token,
        project,
        provider_override,
        account,
        mode,
        origin,
        request,
        limits,
    } = launch;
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

    let meter = SpendMeter::new(limits, Spent::default());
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
        // Filled in once the clone and the branch are actually there: a job
        // stopped before that has no workspace to go back to.
        workspace_id: None,
        // The pair the form chose, kept with the job: a resume runs on it too
        // (lote 193).
        provider_id: provider_override.as_ref().map(|(id, _)| id.clone()),
        model: provider_override
            .as_ref()
            .and_then(|(_, config)| config.model_name.clone()),
        account: account.clone(),
        mode,
        origin,
        request: request.clone(),
        max_cost: limits.max_cost_usd,
        max_steps: limits.max_calls,
        spent: Spent::default(),
        report: None,
        meter: Some(Arc::clone(&meter)),
        progress_tx: Some(progress_tx.clone()),
        cancel: Some(cancel.clone()),
        injection_tx: Some(injection_tx),
        host_tx: Some(host_tx),
    };

    {
        // Looked up and inserted under one lock: two copies of a request that
        // arrive together must not both find nothing.
        let mut jobs = state.coder_manager.jobs.write().await;
        if let Some(request) = &request {
            let same_id = jobs.values().find(|job| {
                job.request.as_ref().is_some_and(|other| {
                    other.caller == request.caller && other.request_id == request.request_id
                })
            });
            if let Some(job) = same_id {
                return Ok(if job.request.as_ref() == Some(request) {
                    Launched::Already(job.id.clone())
                } else {
                    Launched::Conflict
                });
            }
        }
        jobs.insert(job_id.clone(), job);
    }
    if let Err(e) = state.coder_manager.persist_snapshot().await {
        if request.is_some() {
            // The promise not to launch it twice lives in that file.
            state.coder_manager.jobs.write().await.remove(&job_id);
            return Err(e.context("the job could not be written down, so it was not started"));
        }
        warn!("failed to persist coder job {} at launch: {e}", job_id);
    }

    spawn_coder_pipeline(
        state,
        PipelineArgs {
            session_id,
            project_slug,
            job_id: job_id.clone(),
            origin: JobOrigin::Fresh,
            repo,
            base_branch,
            agent_branch,
            prompt,
            token,
            provider_override,
            progress_tx,
            cancel,
            injection_rx,
            host_rx,
            coauthor,
            account,
            mode,
            meter,
        },
    );

    Ok(Launched::Started(job_id, progress_rx))
}

/// Continue a job the person stopped (lote 193): the same branch, the same
/// runner workspace and the same conversation, running again.
///
/// What a resume is NOT is a new job: nothing is cloned, no branch is cut and no
/// agent is started on a fresh transcript. The workspace, the branch and the
/// session are the job's own, and the pipeline is handed them.
///
/// Refused, with a key the web words, when there is nothing to go back to: the
/// workspace the job was stopped in may have been cleaned up by the runner's
/// reaper, and a job stopped before its clone was ready never had one. The job
/// stays stopped in every refusal — a resume that cannot run leaves it as it was.
pub async fn resume_coder_job(
    state: Arc<AppState>,
    job_id: &str,
) -> std::result::Result<broadcast::Receiver<String>, ResumeRefusal> {
    let job = state
        .coder_manager
        .jobs
        .read()
        .await
        .get(job_id)
        .cloned()
        .ok_or_else(|| ResumeRefusal {
            code: CODER_JOB_NOT_FOUND,
            message: "No coder job with that id.".to_string(),
        })?;

    if !matches!(job.status, CoderJobStatus::Cancelled) {
        return Err(ResumeRefusal {
            code: CODER_NOT_STOPPED,
            message: "This job is not stopped: it is already running.".to_string(),
        });
    }
    let Some(workspace_id) = job.workspace_id.clone() else {
        return Err(ResumeRefusal::workspace_gone());
    };
    let base_url = crate::runner::runner_base_url()
        .ok_or_else(|| anyhow::anyhow!("BLAZER_RUNNER_URL not set — the autonomous coder requires the runner sidecar"))
        .map_err(ResumeRefusal::failed)?;
    // A live workspace on the runner, or nothing to go back to. The check trusts
    // a runner that cannot be reached (a blip must not refuse a resume that would
    // have worked), which is the same rule the session's workspace binding uses.
    if !crate::runner::workspace_is_live(&base_url, &workspace_id).await {
        return Err(ResumeRefusal::workspace_gone());
    }

    // The push credential and the person's account can have changed since the
    // job ran; the token is refreshed from the same place the launch took it,
    // and the commit signature with it.
    let token = {
        let github = state.github.read().await;
        github
            .account_for_repo(&format!("https://github.com/{}.git", job.repo))
            .map(|account| account.access_token.clone())
    };
    let Some(token) = token else {
        return Err(ResumeRefusal {
            code: crate::CODER_NO_GITHUB_ACCOUNT,
            message: "No GitHub account connected. Connect GitHub first.".to_string(),
        });
    };
    let signing_on = *state.coauthor.read().await;
    let connected = {
        let mut github = state.github.write().await;
        github
            .coauthor_for_repo(&format!("https://github.com/{}.git", job.repo))
            .await
    };
    let coauthor = signature_for(signing_on, connected);

    // The pair the job was launched on, resolved again: a provider that is no
    // longer configured is a refusal, never a silent fall back to the server's
    // active one (lote 14, kept here).
    let provider_override = crate::coder_provider_override(
        &state,
        job.provider_id.as_deref(),
        job.model.as_deref(),
    )
    .await
    .map_err(|error| ResumeRefusal {
        code: if matches!(error, crate::CoderProviderError::Unknown { .. }) {
            crate::CODER_UNKNOWN_PROVIDER
        } else {
            CODER_RESUME_FAILED
        },
        message: error.to_string(),
    })?;

    // The job goes back to "running" here, and it takes the live controls with
    // it: from this instant the tab can stop it, steer it and answer it again.
    let Some(resumed) = state.coder_manager.start_resume(job_id).await else {
        // Somebody else resumed it (or the job moved on) between the checks and
        // here: one pipeline per job, the first one wins.
        return Err(ResumeRefusal {
            code: CODER_NOT_STOPPED,
            message: "This job is not stopped: it is already running.".to_string(),
        });
    };
    if let Err(e) = state.coder_manager.persist_snapshot().await {
        warn!("failed to persist coder job {} running again: {e}", job_id);
    }

    let progress_tx = resumed.progress_tx.clone();
    spawn_coder_pipeline(
        state,
        PipelineArgs {
            session_id: job.session_id.clone(),
            project_slug: job.project_slug.clone(),
            job_id: job.id.clone(),
            origin: JobOrigin::Resume {
                workspace_id: resumed.workspace_id,
            },
            repo: job.repo.clone(),
            base_branch: job.base_branch.clone(),
            agent_branch: job.agent_branch.clone(),
            // The task, not the enriched launch prompt: the attachments are
            // already in the conversation the resume continues.
            prompt: job.task.clone(),
            token,
            provider_override,
            progress_tx,
            cancel: resumed.cancel,
            injection_rx: resumed.injection_rx,
            host_rx: resumed.host_rx,
            coauthor,
            account: job.account.clone(),
            mode: job.mode,
            meter: resumed.meter,
        },
    );

    Ok(resumed.progress_rx)
}

/// Why a resume could not start, as the surface reads it: a key the web words
/// (`i18n.ts`), and the sentence as the fallback for a client that does not know
/// it.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumeRefusal {
    pub code: &'static str,
    pub message: String,
}

impl ResumeRefusal {
    fn workspace_gone() -> Self {
        Self {
            code: CODER_WORKSPACE_GONE,
            message: "The workspace this job was stopped in no longer exists (the runner cleaned it up, or it never got prepared), so there is nothing left to continue. Start a new job with the same task.".to_string(),
        }
    }

    fn failed(error: anyhow::Error) -> Self {
        Self {
            code: CODER_RESUME_FAILED,
            message: format!("The job could not be resumed: {error}"),
        }
    }
}

/// How a pipeline attaches to the job it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum JobOrigin {
    /// A launch: the workspace does not exist yet, so it is provisioned and the
    /// repo cloned into it before the agent starts.
    Fresh,
    /// A resume (lote 193): the workspace, the clone and the branch are where
    /// the stop left them, and they are reused, not rebuilt.
    Resume { workspace_id: String },
}

/// Everything one run of a job's pipeline needs — a launch's or a resume's.
///
/// It used to be sixteen positional arguments; with two ways to attach to the
/// same job, a struct is what keeps the two call sites from being a game of
/// spot-the-order.
struct PipelineArgs {
    session_id: String,
    project_slug: Option<String>,
    job_id: String,
    origin: JobOrigin,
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
    mode: CoderMode,
    meter: Arc<SpendMeter>,
}

/// Run a job's pipeline in the background, ending the job in `Error` if it could
/// not even run. Shared by a launch and a resume: the two differ in what is
/// prepared before the agent starts, not in how a broken run is recorded.
fn spawn_coder_pipeline(state: Arc<AppState>, args: PipelineArgs) {
    let job_id = args.job_id.clone();
    let tx = args.progress_tx.clone();
    let (meter, cancel) = (Arc::clone(&args.meter), args.cancel.clone());
    tokio::spawn(async move {
        if let Err(e) = run_coder_job_pipeline(Arc::clone(&state), args).await {
            meter.close().await;
            // A step that broke because the person stopped it is a stop.
            if cancel.is_cancelled() {
                end_job_as_stopped(&state, &job_id, &tx, None).await;
                return;
            }
            warn!("Coder job {} failed: {}", job_id, e);
            let status = CoderJobStatus::Error { message: e.to_string(), code: None };
            state.coder_manager.finish(&job_id, status, None).await;
            // Signal completion to any subscriber
            let _ = tx.send(format!("[ERROR] {}", e));
        }
    });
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
    /// be painted `Running` over its stop here, and the tab "resumed" a job
    /// nobody wanted (2026-11-30, §4.1 step 6).
    pub async fn mark_running(&self, job_id: &str) -> bool {
        let mut jobs = self.jobs.write().await;
        match jobs.get_mut(job_id) {
            Some(job) if job.status == CoderJobStatus::Cloning => {
                job.status = CoderJobStatus::Running;
                true
            }
            _ => false,
        }
    }

    /// The runner workspace the job's clone and branch are in, once they are
    /// there. A job stopped after this has a jail to go back to; one stopped
    /// before it does not, and says so instead of pretending.
    pub async fn set_workspace_id(&self, job_id: &str, workspace_id: &str) {
        if let Some(job) = self.jobs.write().await.get_mut(job_id) {
            job.workspace_id = Some(workspace_id.to_string());
        }
    }

    /// A stopped job goes back to running (lote 193), with the live controls a
    /// running job takes: a cancel token, the clarification channel and the
    /// host channel. The workspace, the branch and the session are the job's
    /// own and are not touched here — that is the whole point of a resume.
    ///
    /// `None` when there is nothing to resume: the job is not stopped (only a
    /// stopped job may continue — a second pipeline on the same branch is two
    /// agents editing one tree), or it has no workspace to go back to.
    pub async fn start_resume(&self, job_id: &str) -> Option<ResumedJob> {
        let mut jobs = self.jobs.write().await;
        let job = jobs.get_mut(job_id)?;
        if !matches!(job.status, CoderJobStatus::Cancelled) {
            return None;
        }
        let workspace_id = job.workspace_id.clone()?;

        let (progress_tx, progress_rx) = broadcast::channel::<String>(512);
        let cancel = CancellationToken::new();
        let (injection_tx, injection_rx) = mpsc::unbounded_channel::<String>();
        let (host_tx, host_rx) = mpsc::unbounded_channel::<HostMessage>();

        let meter = SpendMeter::new(job.limits(), job.spent);
        job.meter = Some(Arc::clone(&meter));
        job.status = CoderJobStatus::Running;
        // A resumed job waits for nothing: the question it may have held died
        // with the agent that asked it.
        job.pending_question = None;
        job.progress_tx = Some(progress_tx.clone());
        job.cancel = Some(cancel.clone());
        job.injection_tx = Some(injection_tx);
        job.host_tx = Some(host_tx);

        Some(ResumedJob {
            workspace_id,
            progress_tx,
            progress_rx,
            cancel,
            injection_rx,
            host_rx,
            meter,
        })
    }
}

/// What a resumed pipeline takes from its job, in one write: the workspace to go
/// back to, the feed the tab watches, and the live controls.
pub struct ResumedJob {
    pub workspace_id: String,
    pub progress_tx: broadcast::Sender<String>,
    pub progress_rx: broadcast::Receiver<String>,
    pub cancel: CancellationToken,
    pub injection_rx: mpsc::UnboundedReceiver<String>,
    pub host_rx: mpsc::UnboundedReceiver<HostMessage>,
    /// Goes on from what the job had spent, under the ceiling it had.
    pub meter: Arc<SpendMeter>,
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

async fn run_coder_job_pipeline(state: Arc<AppState>, args: PipelineArgs) -> Result<()> {
    let PipelineArgs {
        session_id,
        project_slug,
        job_id,
        origin,
        repo,
        base_branch,
        agent_branch,
        prompt,
        token,
        provider_override,
        progress_tx,
        cancel,
        injection_rx,
        host_rx,
        coauthor,
        account,
        mode,
        meter,
    } = args;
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

    // 1 and 2 differ by where the job is coming from, and by nothing else: a
    // launch builds the jail; a resume (lote 193) finds it where the stop left
    // it, with the branch already checked out and the work still in the tree.
    let ws_id = match &origin {
        JobOrigin::Fresh => {
            let ws_id = crate::runner::create_workspace_with_profile_in_scope(
                &base_url,
                &job_id,
                "repo_analysis",
                project_slug.as_deref(),
            )
            .await
            .context("failed to create the runner workspace")?;

            // Clone the base branch (auth injected in-jail, transient — see
            // clone.rs). The commit signature is prepared below, with the
            // branch, so this clone takes no coauthor: the setup step is the one
            // place that names it.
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
            //   - the repo's identity and the co-author hook (Blazer is the author,
            //     the person who launched the job the co-author — GitHub lists only
            //     authors under Contributors),
            //   - git `extraHeader` (Basic) in the repo config so `git push`
            //     authenticates,
            //   - the agent branch (cut from the cloned base branch),
            //   - GH_TOKEN exported in the jail's login profile so the agent's
            //     `gh pr create` is authenticated.
            // NOTE: we deliberately do NOT use `gh auth login --with-token` — it
            // validates the token and REQUIRES the `read:org` scope, which our
            // `repo read:user` device-flow token lacks (that was the "failed to set
            // up auth/branch" error). `GH_TOKEN` in the environment is used by gh
            // directly with no scope check. The jail runs `bash -lc` (login shell,
            // $HOME=scratch), so ~/.bash_profile is sourced by every later command
            // the agent runs. The token lives in the jail (accepted with the
            // gh-in-image choice) — the workspace is isolated/ephemeral.
            let (_hdr_key, hdr_val) = git_auth_config(&token);
            let setup_cmd = in_jail_setup_command(
                &repo_dir.to_string_lossy(),
                &agent_branch,
                &hdr_val,
                &token,
                &coauthor,
            );
            // No cwd: the command cds to an absolute repo path of its own. A job
            // that only looks gets none of this: the clone's credential was
            // transient, and without another one there is nothing to push with.
            if mode == CoderMode::Change {
                crate::runner::exec_in_workspace(&base_url, &ws_id, "git_lab", &setup_cmd, None)
                    .await
                    .context("failed to set up auth/branch in the runner workspace")?;
            }

            // Mark as running — unless the person stopped it while it was
            // cloning, in which case the job is over and no model turn is
            // started for it.
            if !state.coder_manager.mark_running(&job_id).await {
                end_job_as_stopped(&state, &job_id, &progress_tx, None).await;
                return Ok(());
            }
            // From here the job has a jail to go back to, which is what makes it
            // resumable (lote 193). Recorded only once the clone AND the branch
            // are there: a job stopped before that has nothing to resume.
            state.coder_manager.set_workspace_id(&job_id, &ws_id).await;
            if let Err(e) = state.coder_manager.persist_snapshot().await {
                warn!("failed to persist coder job {} running state: {e}", job_id);
            }
            ws_id
        }
        JobOrigin::Resume { workspace_id } => {
            let ws_id = workspace_id.clone();
            let repo_dir = PathBuf::from(format!("/workspaces/{ws_id}/repo/{repo_name}"));
            // The jail, the clone and the branch are where the stop left them.
            // What a resume refreshes is what goes stale: the push credential,
            // the `gh` token and the commit signature. The branch is checked out
            // where it is — the launch's `git checkout -b` would fail on a branch
            // that already exists.
            let (_hdr_key, hdr_val) = git_auth_config(&token);
            let resume_cmd = in_jail_resume_command(
                &repo_dir.to_string_lossy(),
                &agent_branch,
                &hdr_val,
                &token,
                &coauthor,
            );
            if mode == CoderMode::Change {
                crate::runner::exec_in_workspace(&base_url, &ws_id, "git_lab", &resume_cmd, None)
                    .await
                    .context("failed to reattach to the runner workspace")?;
            }

            // Stopped again between the click and the agent starting: the job
            // stays stopped and no model turn is started for it, exactly as a
            // stop during the clone does on a launch.
            if cancel.is_cancelled() {
                end_job_as_stopped(&state, &job_id, &progress_tx, None).await;
                return Ok(());
            }
            ws_id
        }
    };

    // Where the clone is, for the manifest and for the turn's own words.
    let repo_dir = PathBuf::from(format!("/workspaces/{ws_id}/repo/{repo_name}"));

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
        backend_routes
            .agent
            .config
            .context_window_tokens_for_active_model(&backend_routes.agent.id),
    );
    let model_name = job_provider.model.clone().unwrap_or_default();
    let provider = meter.wrap(provider, &job_provider.id, &model_name);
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

    // The person's Stop stops the agent; the agent stopping for a reason of its
    // own is not the person's Stop.
    let agent_stop = cancel.child_token();
    let mut builder = AgentBuilder::new()
        // A coder job is an agent like any other, so the user's skills switch
        // governs it too. Left unset it defaulted to `true`, which made the
        // settings copy ("every load answers that you have them off") untrue
        // for this one surface.
        .skills_enabled(*state.skills_enabled.read().await)
        .skills_allowed(*state.skills_enabled.read().await)
        // A job starts in the factory mode of every conversation (decided
        // 11-12-2026): `auto`. Left unset it was `PermissionMode::Default`
        // (`chat`), which raises approval cards for its own edits — and a job
        // that runs unattended has nobody in front to answer them.
        .permission_mode(crate::permission_mode_for_client_mode(match mode {
            CoderMode::Change => blazer_core::DEFAULT_SESSION_MODE,
            CoderMode::Look => "plan",
        }))
        .main_provider(provider)
        .spend_meter(Some(Arc::clone(&meter)))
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
        .cancel_token(agent_stop.clone())
        .injection_receiver(injection_rx)
        .host_message_receiver(host_rx)
        .with_ask_user_tool_enabled(true)
        .use_builtin_agent("build")
        .session_id(session_id.clone())
        // The places this server opens to the cage its jobs run in (lote
        // 226): a build wrapper's shared lock may live outside the checkout,
        // and inside the cage it was read-only. Read from `[sandbox]
        // writable_paths`, and only the entries the one rule accepts.
        .jail_writable_paths(
            state
                .config
                .sandbox
                .writable_paths
                .iter()
                .filter_map(|raw| {
                    blazer_common::sandbox::valid_jail_writable_path(raw)
                })
                .collect::<Vec<_>>(),
        )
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
            provider: meter.wrap(
                Arc::clone(&backend_routes.vision.client),
                &backend_routes.vision.id,
                backend_routes.vision.config.model_name.as_deref().unwrap_or_default(),
            ),
            provider_label: backend_routes
                .vision
                .config
                .display_name(&backend_routes.vision.id),
            model_name: backend_routes.vision.config.model_name.clone(),
        });
    }

    // The connectors act with the person's accounts, GitHub among them: a job
    // that only looks at a repository does not get them.
    let connectors = match mode {
        CoderMode::Change => state.mcp_manager.read().await.clone(),
        CoderMode::Look => None,
    };
    if let Some(mgr) = connectors {
        builder = builder.mcp_executor(mgr.clone());
        builder =
            builder.with_hook(Arc::new(blazer_mcp::McpDetectionHook::already_told(mgr)));
    }

    // What the agent reads as this run's opening turn. A launch starts from the
    // form's prompt; a resume (lote 193) says it is continuing, and the
    // conversation it continues is already its history — the same session id is
    // loaded from the store the agent is built with.
    //
    // Which tools it has, what the shell is and where commands start is the
    // tool block's business (`host_capabilities`): naming them here by hand is
    // how this text kept promising a `workspace_exec` the coder had been given
    // `bash` instead of, and burning a turn on the difference (lote 166).
    let opening_turn = match &origin {
        _ if mode == CoderMode::Look => look_context(&repo, &base_branch, &prompt, &repo_dir),
        JobOrigin::Fresh => autonomous_context(&repo, &agent_branch, &prompt, &repo_dir),
        JobOrigin::Resume { .. } => resume_context(&repo, &agent_branch, &prompt, &repo_dir),
    };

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
                match agent.run_autonomous_loop(opening_turn).await {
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
    // What the agent said last, which is what it ends the job with.
    let mut last_words: Option<String> = None;
    let mut failure: Option<String> = None;
    let mut saved_at = std::time::Instant::now();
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
                if !text_buf.trim().is_empty() {
                    last_words = Some(text_buf.trim().to_string());
                }
                flush_text(&mut text_buf, &progress_tx);
            }
            // The job ends here, but not yet: walking away from the agent left
            // it working, and spending, with nobody listening. It is told to
            // stop, and the loop goes on until it has.
            blazer_core::AgentMessage::Error { message } => {
                if failure.is_none() && !cancel.is_cancelled() {
                    failure = Some(agent_error_text(&provider_label, message));
                }
                agent_stop.cancel();
            }
            blazer_core::AgentMessage::LlmCallUsage { .. } => {
                // So a restart loses half a minute of the count, not all of it.
                if saved_at.elapsed() > std::time::Duration::from_secs(30) {
                    saved_at = std::time::Instant::now();
                    if let Some(job) = state.coder_manager.jobs.write().await.get_mut(&job_id) {
                        job.spent = meter.spent();
                    }
                    if let Err(e) = state.coder_manager.persist_snapshot().await {
                        warn!("failed to persist what coder job {job_id} has spent: {e}");
                    }
                }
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
            // A line the agent's loop wants the person to read: an approval
            // nobody was asked about (decision of 13-12-2026) is the first of
            // them. It goes into the job's transcript as `[notice]`, which the
            // panel paints as a note, so a job that approved something unseen
            // says so where the work is read.
            blazer_core::AgentMessage::SkillNotice { text } => {
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
                let _ = progress_tx.send(format!("[notice] {text}"));
            }
            // A compaction notice travels as data, like `[stopped:…]`: the
            // facts and a kind, and the web words it in the reader's language
            // (lote 260 — the old text was one bilingual string).
            blazer_core::AgentMessage::CompactionNotice { kind } => {
                flush_think(&mut think_buf, &progress_tx);
                flush_text(&mut text_buf, &progress_tx);
                let payload = match kind {
                    blazer_core::protocol::CompactionNoticeKind::TailCondensed {
                        stubbed_results,
                        chars_removed,
                    } => serde_json::json!({
                        "kind": "tail_condensed",
                        "stubbed_results": stubbed_results,
                        "chars_removed": chars_removed,
                    }),
                    blazer_core::protocol::CompactionNoticeKind::SummaryCut { finish_reason } => {
                        serde_json::json!({
                            "kind": "summary_cut",
                            "finish_reason": finish_reason,
                        })
                    }
                };
                let _ = progress_tx.send(format!("[compaction_notice:{payload}]"));
            }
            _ => {}
        }
    }

    flush_think(&mut think_buf, &progress_tx);
    flush_text(&mut text_buf, &progress_tx);

    if !text_buf.trim().is_empty() {
        last_words = Some(text_buf.trim().to_string());
    }
    // The agent is out. A sub-agent it left behind is not, until this: from
    // here on nothing of this job spends, and what it spent is final.
    meter.close().await;

    // Hard stop: the user pressed Stop. Leave the worktree on disk exactly as the
    // agent left it (changes preserved for a later resume/redirect) — do NOT
    // commit, push, or open a PR. Mirrors the TUI: stop in place, work is on "its
    // disk".
    if cancel.is_cancelled() {
        end_job_as_stopped(&state, &job_id, &progress_tx, last_words).await;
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
    let failure = failure.or(match agent_report {
        Some(AgentReport::Failed(message)) => Some(message),
        _ => None,
    });
    if let Some(stop) = meter.reached().filter(|_| failure.is_some()) {
        let status = CoderJobStatus::Budget { reason: stop.to_string() };
        state.coder_manager.finish(&job_id, status, last_words).await;
        let _ = progress_tx.send(format!("[notice] {stop}"));
        return Ok(());
    }
    if let Some(message) = failure {
        warn!("Coder job {} failed: {message}", job_id);
        let status = CoderJobStatus::Error { message: message.clone(), code: None };
        state.coder_manager.finish(&job_id, status, last_words).await;
        let _ = progress_tx.send(format!("[ERROR] {message}"));
        return Ok(());
    }
    if mode == CoderMode::Look {
        let status = CoderJobStatus::Done { pr_url: None };
        state.coder_manager.finish(&job_id, status, last_words).await;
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

    let status = CoderJobStatus::Done { pr_url: pr_url.clone() };
    state.coder_manager.finish(&job_id, status, last_words).await;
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
    report: Option<String>,
) {
    state.coder_manager.finish(job_id, CoderJobStatus::Cancelled, report).await;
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

/// The turn a job starts from when it is launched: the task, where the clone is
/// and how a job finishes.
fn autonomous_context(repo: &str, branch: &str, prompt: &str, repo_dir: &std::path::Path) -> String {
    format!(
        "[Autonomous task on {repo} branch {branch}]\n{prompt}\n\n\
         The repo is already cloned at {repo_dir} and you are on branch {branch}. \
         When done, FINISH by: commit your changes, push the branch, and open a \
         pull request with a clear title and a body saying what you changed and \
         how you verified it. Auth for git and gh is already set up.",
        repo_dir = repo_dir.display(),
    )
}

/// The opening turn of a job that only looks. That it cannot write is settled
/// elsewhere (no credential, `plan` mode); this only saves it from trying.
fn look_context(repo: &str, branch: &str, prompt: &str, repo_dir: &std::path::Path) -> String {
    format!(
        "You are looking at the GitHub repository {repo}, branch {branch}, cloned at {}. \
         Read what you need and answer the task below. This job is read-only: do not change files, \
         commit, push or open a PR. Your last message is the whole answer the requester gets, so \
         make it complete on its own.\n\nTask:\n{prompt}",
        repo_dir.display()
    )
}

/// The turn a STOPPED job starts from when it is resumed (lote 193).
///
/// It says the one thing the conversation cannot: this is the same job going on,
/// not a new one. The task is repeated because it is what the agent is for, and
/// the clone and the branch are named because they are where it left them —
/// including the uncommitted work in the tree, which a resume must not throw
/// away.
fn resume_context(repo: &str, branch: &str, task: &str, repo_dir: &std::path::Path) -> String {
    format!(
        "[Continuing the task on {repo} branch {branch} after a stop]\n{task}\n\n\
         You were stopped while working on this, and you are now continuing the same \
         job: this conversation is the one you were stopped in. The repo is still at \
         {repo_dir} on branch {branch}, with the working tree exactly as you left it \
         — your uncommitted changes are there. Carry on from where you stopped; do \
         not start over. When done, FINISH by: commit your changes, push the branch, \
         and open a pull request with a clear title and a body saying what you \
         changed and how you verified it. Auth for git and gh is already set up.",
        repo_dir = repo_dir.display(),
    )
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
            workspace_id: None,
            provider_id: None,
            model: None,
            account: None,
            mode: Default::default(),
            origin: None,
            request: None,
            max_cost: None,
            max_steps: None,
            spent: Default::default(),
            report: None,
            meter: None,
            progress_tx: Some(tx),
            cancel: None,
            injection_tx: None,
            host_tx: None,
        }
    }

    /// `BLAZER_RUNNER_URL` pointing at a fake runner, put back on drop. Every
    /// blazer-server test mutates the environment under the crate's one lock
    /// (`test_env::env_lock`), so a test that reaches a runner of its own cannot
    /// hand its address to the next one.
    struct RunnerUrlEnv {
        previous: Option<std::ffi::OsString>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl RunnerUrlEnv {
        fn set(base: &str) -> Self {
            let lock = crate::test_env::env_lock()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let previous = std::env::var_os("BLAZER_RUNNER_URL");
            // SAFETY: every blazer-server test mutates the environment under
            // this one lock.
            unsafe { std::env::set_var("BLAZER_RUNNER_URL", base) };
            Self {
                previous,
                _lock: lock,
            }
        }
    }

    impl Drop for RunnerUrlEnv {
        fn drop(&mut self) {
            // SAFETY: see `RunnerUrlEnv::set`.
            unsafe {
                match self.previous.take() {
                    Some(value) => std::env::set_var("BLAZER_RUNNER_URL", value),
                    None => std::env::remove_var("BLAZER_RUNNER_URL"),
                }
            }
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

    /// Asked to stop, a job says `Stopping`; only its pipeline says it stopped.
    /// Deleting or resuming it in between would find an agent still at work.
    #[tokio::test]
    async fn a_job_is_stopped_when_its_agent_is_and_not_before() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("coder_jobs").join("index.json");
        let manager = CoderManager::new(store.clone());
        let mut job = sample_job(broadcast::channel(8).0);
        job.workspace_id = Some("ws-1".into());
        job.meter = Some(SpendMeter::new(
            SpendLimits::default(),
            Spent { cost_usd: 0.25, calls: 3, unpriced_calls: 0 },
        ));
        manager.jobs.write().await.insert("job-1".into(), job);

        assert!(!manager.stop_job("otro").await);
        assert!(manager.stop_job("job-1").await);
        assert_eq!(manager.jobs.read().await["job-1"].status, CoderJobStatus::Stopping);
        assert!(!manager.mark_running("job-1").await, "a clone that ends late does not revive it");
        assert!(manager.delete_job("job-1").await.is_err());
        assert!(manager.start_resume("job-1").await.is_none());

        // A server that goes down here comes back with the job stopped.
        let after = CoderManager::new(store);
        assert_eq!(after.jobs.read().await["job-1"].status, CoderJobStatus::Cancelled);

        manager.finish("job-1", CoderJobStatus::Cancelled, Some("a medias".into())).await;
        assert!(manager.stop_job("job-1").await, "twice is not an error");
        {
            let jobs = manager.jobs.read().await;
            let job = &jobs["job-1"];
            assert_eq!(job.status, CoderJobStatus::Cancelled, "and it does not go back");
            assert_eq!((job.spent.cost_usd, job.spent.calls), (0.25, 3));
            assert_eq!(job.report.as_deref(), Some("a medias"));
        }
        let resumed = manager.start_resume("job-1").await.expect("now it can go on");
        assert_eq!(resumed.meter.spent().calls, 3, "from what it had spent");
    }

    fn launch_request(id: &str, body: &str) -> LaunchRequest {
        LaunchRequest {
            session_id: uuid::Uuid::new_v4().to_string(),
            repo: "o/r".into(),
            base_branch: "main".into(),
            task: body.into(),
            prompt: body.into(),
            token: "t".into(),
            project: None,
            provider_override: None,
            account: None,
            mode: CoderMode::Look,
            origin: None,
            request: Some(ServiceRequest {
                caller: "key:k1".into(),
                request_id: id.into(),
                body: serde_json::json!(body),
            }),
            limits: SpendLimits::default(),
        }
    }

    /// A service that did not hear the answer asks again, and sometimes twice at
    /// once: one job.
    #[tokio::test]
    async fn a_repeated_request_finds_its_job_and_a_different_one_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(dir.path()));
        let all = futures::future::join_all((0..5).map(|_| {
            launch_coder_job(Arc::clone(&state), launch_request("caso-1", "mira"))
        }))
        .await;
        let (mut started, mut found) = (Vec::new(), Vec::new());
        for launched in all {
            match launched.expect("none fails") {
                Launched::Started(id, _) => started.push(id),
                Launched::Already(id) => found.push(id),
                Launched::Conflict => panic!("it is the same request"),
            }
        }
        assert_eq!((started.len(), found.len()), (1, 4));
        assert!(found.iter().all(|id| *id == started[0]));

        let other = launch_coder_job(Arc::clone(&state), launch_request("caso-1", "otra")).await;
        assert!(matches!(other, Ok(Launched::Conflict)));
        let next = launch_coder_job(Arc::clone(&state), launch_request("caso-2", "mira")).await;
        assert!(matches!(next, Ok(Launched::Started(..))));
        assert_eq!(state.coder_manager.jobs.read().await.len(), 2);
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

        let message = "Failed to build agent: no main provider".to_string();
        manager.finish("job-1", CoderJobStatus::Error { message, code: None }, None).await;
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

    /// Lote 193: a stopped job is not the end of it. Resuming hands the same job
    /// back to a pipeline — its status goes back to "running" — and what it
    /// continues is its own branch, its own workspace and its own conversation,
    /// never a new job with a new workspace.
    #[tokio::test]
    async fn resuming_a_stopped_job_puts_it_back_in_running_with_its_own_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Cancelled;
        job.workspace_id = Some("ws-1".into());
        manager.jobs.write().await.insert("job-1".into(), job);

        let resumed = manager
            .start_resume("job-1")
            .await
            .expect("a stopped job with a workspace is resumed");

        assert_eq!(
            resumed.workspace_id, "ws-1",
            "the pipeline goes back to the jail the job was working in"
        );
        let jobs = manager.jobs.read().await;
        let job = &jobs["job-1"];
        assert_eq!(
            job.status,
            CoderJobStatus::Running,
            "the state is \"in progress\" again"
        );
        assert_eq!(job.session_id, "sess-1", "on the same conversation");
        assert_eq!(job.agent_branch, "blazer-auto-x", "and the same branch");
        assert_eq!(
            job.workspace_id.as_deref(),
            Some("ws-1"),
            "and the same workspace"
        );
        assert!(
            job.progress_tx.is_some(),
            "a resumed job has somewhere to say how it goes"
        );
        assert!(
            job.cancel.is_some() && job.injection_tx.is_some() && job.host_tx.is_some(),
            "and the live controls a running job takes"
        );
    }

    /// Resume is not "run again": a job that is already running has a pipeline
    /// of its own, and a second one would work the same branch at the same time.
    #[tokio::test]
    async fn a_job_that_is_not_stopped_is_not_resumed_over_itself() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Running;
        job.workspace_id = Some("ws-1".into());
        manager.jobs.write().await.insert("job-1".into(), job);

        assert!(
            manager.start_resume("job-1").await.is_none(),
            "only a stopped job may continue"
        );
        assert_eq!(
            manager.jobs.read().await["job-1"].status,
            CoderJobStatus::Running
        );
    }

    /// A job stopped before its clone was ready has no workspace to go back to,
    /// and pretending otherwise would hand the agent an empty directory.
    #[tokio::test]
    async fn a_job_with_no_workspace_to_go_back_to_is_not_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let manager = CoderManager::new(dir.path().join("coder_jobs").join("index.json"));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Cancelled;
        job.workspace_id = None;
        manager.jobs.write().await.insert("job-1".into(), job);

        assert!(manager.start_resume("job-1").await.is_none());
        assert_eq!(
            manager.jobs.read().await["job-1"].status,
            CoderJobStatus::Cancelled,
            "and it stays stopped, as it was"
        );
    }

    /// The resume the tab asked for, refused: the frame has to say which job and
    /// why, because the tab shows it on that job (lote 193).
    #[tokio::test]
    async fn resuming_a_job_with_no_workspace_is_refused_with_the_key_the_web_words() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            dir.path(),
        ));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Cancelled;
        job.workspace_id = None;
        state
            .coder_manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), job);

        let refusal = resume_coder_job(Arc::clone(&state), "job-1")
            .await
            .err()
            .expect("there is nothing to continue");

        assert_eq!(refusal.code, CODER_WORKSPACE_GONE);
        assert!(
            refusal.message.contains("workspace"),
            "the sentence names what is gone: {refusal:?}"
        );
        assert_eq!(
            state.coder_manager.jobs.read().await["job-1"].status,
            CoderJobStatus::Cancelled,
            "a refused resume leaves the job stopped"
        );
    }

    #[tokio::test]
    async fn resuming_a_running_job_is_refused_and_stays_running() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            dir.path(),
        ));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Running;
        job.workspace_id = Some("ws-1".into());
        state
            .coder_manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), job);

        let refusal = resume_coder_job(Arc::clone(&state), "job-1")
            .await
            .err()
            .expect("a running job is not resumed");

        assert_eq!(refusal.code, CODER_NOT_STOPPED);
        assert_eq!(
            state.coder_manager.jobs.read().await["job-1"].status,
            CoderJobStatus::Running
        );
    }

    #[tokio::test]
    async fn resuming_a_job_nothing_knows_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            dir.path(),
        ));

        let refusal = resume_coder_job(Arc::clone(&state), "job-inexistente")
            .await
            .err()
            .expect("there is no such job");

        assert_eq!(refusal.code, CODER_JOB_NOT_FOUND);
    }

    /// The person's workspace is gone when the runner does not list it any more
    /// (an idle reaper may have taken it): the job is not resumed into an empty
    /// jail, and the sentence says the workspace is what is missing.
    #[tokio::test]
    async fn resuming_a_job_whose_workspace_the_runner_reaped_is_refused() {
        let store = tempfile::tempdir().unwrap();
        let (base, _seen) = super::agent_tools_tests::mock_runner(r#"{"workspaces":[]}"#).await;
        let _env = RunnerUrlEnv::set(&base);
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            store.path(),
        ));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Cancelled;
        job.workspace_id = Some("ws-reaped".into());
        state
            .coder_manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), job);

        let refusal = resume_coder_job(Arc::clone(&state), "job-1")
            .await
            .err()
            .expect("the jail is not there any more");

        assert_eq!(refusal.code, CODER_WORKSPACE_GONE);
        assert_eq!(
            state.coder_manager.jobs.read().await["job-1"].status,
            CoderJobStatus::Cancelled
        );
    }

    /// ...and a workspace the runner still lists is not: the resume goes on to
    /// the next thing it needs, which in this server is a GitHub account.
    #[tokio::test]
    async fn a_workspace_the_runner_still_lists_is_resumed_past_the_liveness_check() {
        let store = tempfile::tempdir().unwrap();
        let (base, _seen) =
            super::agent_tools_tests::mock_runner(r#"{"workspaces":[{"id":"ws-live"}]}"#).await;
        let _env = RunnerUrlEnv::set(&base);
        let state = Arc::new(crate::project_root_tests::test_state_with_worktrees_dir(
            store.path(),
        ));
        let (tx, _rx) = broadcast::channel::<String>(8);
        let mut job = sample_job(tx);
        job.status = CoderJobStatus::Cancelled;
        job.workspace_id = Some("ws-live".into());
        state
            .coder_manager
            .jobs
            .write()
            .await
            .insert("job-1".into(), job);

        let refusal = resume_coder_job(Arc::clone(&state), "job-1")
            .await
            .err()
            .expect("this server has no GitHub account to push with");

        assert_eq!(
            refusal.code,
            crate::CODER_NO_GITHUB_ACCOUNT,
            "the workspace was fine, so the refusal is about the next thing"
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
    use super::{
        coder_job_project, in_jail_resume_command, in_jail_setup_command, signature_for, Signature,
    };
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

    /// Lote 193: resuming a job goes back to the branch it was working on. The
    /// launch's `git checkout -b` would fail on a branch that already exists,
    /// and cloning again would throw away everything the agent had done — so the
    /// resume checks the branch out where it is, and only creates it if it is
    /// missing. The push credential and the `gh` token are refreshed (the resume
    /// may be days later), and so is the commit signature: the person's switch
    /// or their account may have changed meanwhile.
    #[test]
    fn resuming_a_job_goes_back_to_its_branch_without_rebuilding_it() {
        let person = Coauthor::new("octocat", 42);
        let cmd = in_jail_resume_command(
            "/workspaces/ws1/repo/app",
            "blazer-auto-abc12345",
            "Authorization: Basic aGRy",
            "ghp_tok",
            &Signature::Blazer(Some(person)),
        );

        assert!(cmd.contains("cd '/workspaces/ws1/repo/app'"), "{cmd}");
        assert!(!cmd.contains("git clone"), "nothing is cloned again: {cmd}");
        let existing = cmd
            .find("git checkout 'blazer-auto-abc12345'")
            .unwrap_or_else(|| panic!("the branch is checked out as it is: {cmd}"));
        let created = cmd
            .find("git checkout -b 'blazer-auto-abc12345'")
            .unwrap_or_else(|| panic!("and created only when it is missing: {cmd}"));
        assert!(
            existing < created,
            "the branch that is there wins over a new one: {cmd}"
        );
        assert!(
            cmd.contains("git config http.https://github.com/.extraHeader"),
            "the push credential is refreshed: {cmd}"
        );
        assert!(cmd.contains("export GH_TOKEN=%s\\n' 'ghp_tok'"), "{cmd}");
        assert!(cmd.contains("user.name 'Blazer'"), "and the signature: {cmd}");
        assert!(
            cmd.contains("Co-Authored-By: octocat <42+octocat@users.noreply.github.com>"),
            "{cmd}"
        );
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
    pub(super) async fn mock_runner(payload: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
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
        coder_agent_on("coder-tools", provider, store, manifest, event_tx)
    }

    /// The same agent, on a session of the test's choosing: a job's conversation
    /// is a session id, and a resume rebuilds the agent on that same id.
    fn coder_agent_on(
        session_id: &str,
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
            .session_id(session_id.into())
            .build(event_tx)
            .expect("the coder's agent builds")
    }

    /// Lote 193, the whole point of it: stop, resume, and the conversation is the
    /// same one. The resume rebuilds the agent (the stopped one is gone) on the
    /// job's own session, and the turn it starts from reads everything that came
    /// before — the task it was given and the answer it was stopped after — while
    /// the opening turn says it is continuing, not starting over.
    #[tokio::test]
    async fn a_resumed_job_reads_the_conversation_it_was_stopped_in() {
        let store = tempfile::tempdir().expect("a temp dir");
        let provider = recording_provider();
        let as_llm: Arc<dyn LlmProvider> = Arc::clone(&provider) as Arc<dyn LlmProvider>;
        let manifest = coder_manifest(&provider);
        let (event_tx, mut event_rx) = mpsc::channel(64);
        tokio::spawn(async move { while event_rx.recv().await.is_some() {} });
        let (resume_tx, mut resume_rx) = mpsc::channel(64);
        tokio::spawn(async move { while resume_rx.recv().await.is_some() {} });
        let repo_dir = std::path::Path::new("/workspaces/ws-1/repo/blazer");

        // The job runs its turn, and the person stops it: the pipeline returns,
        // the agent is dropped, the conversation stays on disk.
        let mut stopped = coder_agent_on("coder-resume", &as_llm, store.path(), manifest.clone(), event_tx);
        stopped
            .run_autonomous_loop(autonomous_context(
                "owner/repo",
                "blazer-auto-x",
                "rename the thing",
                repo_dir,
            ))
            .await
            .expect("the first turn runs");

        // The resume: a new agent, the same session, the resume's own opening.
        let mut again = coder_agent_on("coder-resume", &as_llm, store.path(), manifest, resume_tx);
        again
            .run_autonomous_loop(resume_context(
                "owner/repo",
                "blazer-auto-x",
                "rename the thing",
                repo_dir,
            ))
            .await
            .expect("the resumed turn runs");

        let asked = provider.asked.lock().unwrap();
        assert_eq!(asked.len(), 2, "one call per turn, and the resume asks again");
        let resumed: String = asked[1]
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            resumed.contains("rename the thing"),
            "the resumed turn still knows its task: {resumed}"
        );
        assert!(
            resumed.contains("I'll start by looking at the relevant files."),
            "and reads what the agent answered before it was stopped: {resumed}"
        );
        let opening = resume_context(
            "owner/repo",
            "blazer-auto-x",
            "rename the thing",
            repo_dir,
        );
        assert!(
            resumed.contains(opening.trim()),
            "the turn it starts from says it is continuing: {resumed}"
        );
        assert!(
            !opening.contains("[Autonomous task on"),
            "and does not pretend the job is starting: {opening}"
        );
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

    /// ...and the gate is still in front of it. A line that would lose work
    /// used to be refused by the guardrails before the jail saw it; since the
    /// decision of 13-12-2026 it is the jail that contains it, like any other
    /// command, and the model is not sent looking for the git tool.
    #[tokio::test]
    async fn a_coder_jobs_bash_runs_destructive_git_inside_the_jail() {
        let store = tempfile::tempdir().expect("a temp dir");
        let (base, seen) = mock_runner(r#"{"stdout":"should run","stderr":"","exit_code":0}"#).await;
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

        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "the jail is the containment: the command reaches the runner"
        );
        let inputs = provider.asked.lock().unwrap();
        let told = inputs[1]
            .messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !told.contains("must go through the git tool"),
            "the dry rejection is gone: {told}"
        );
    }
}
