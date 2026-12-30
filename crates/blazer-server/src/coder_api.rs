//! `/api/coder/jobs`: the Coder for whoever is not a browser tab.
//!
//! Two kinds of caller come in. A person's credential sees and touches every
//! job, as the web does. A service's key ([`ServiceKey`]) launches jobs on the
//! repositories it was given and sees its own, and nothing else: that is
//! decided here and in `api_auth`, not by what the service promises.

use std::sync::Arc;

use axum::{
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use blazer_common::accounts::ServiceKey;
use blazer_common::spend::{price_of, Price, SpendLimits};
use blazer_common::ClientSurface;
use blazer_core::SessionStore;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::coder::{self, CoderJob, CoderJobStatus, CoderMode, LaunchRequest, Launched, ServiceRequest};
use crate::AppState;

type Service = Option<Extension<ServiceKey>>;

fn refuse(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(json!({ "code": code, "error": message.into() }))).into_response()
}

fn not_found() -> Response {
    refuse(StatusCode::NOT_FOUND, coder::CODER_JOB_NOT_FOUND, "no such job")
}

/// Whose request ids these are.
fn service_caller(key: &ServiceKey) -> String {
    format!("key:{}", key.id)
}

fn visible(job: &CoderJob, service: &Service) -> bool {
    match service {
        None => true,
        Some(Extension(key)) => {
            job.request.as_ref().is_some_and(|request| request.caller == service_caller(key))
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LaunchBody {
    /// Chosen by the caller, one per piece of work: sending it again finds the
    /// job instead of starting another.
    request_id: String,
    /// `owner/name`
    repo: String,
    #[serde(default = "main_branch")]
    base_branch: String,
    prompt: String,
    #[serde(default)]
    provider_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    max_cost: Option<f64>,
    #[serde(default)]
    max_steps: Option<u64>,
    #[serde(default)]
    mode: CoderMode,
    #[serde(default)]
    origin: Option<String>,
    #[serde(default)]
    project: Option<String>,
}

fn main_branch() -> String {
    "main".into()
}

fn is_repo_name(repo: &str) -> bool {
    let part = |text: &str| {
        !text.is_empty()
            && !text.starts_with(['.', '-'])
            && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    };
    repo.split_once('/').is_some_and(|(owner, name)| part(owner) && part(name))
}

/// What a service key may name: a repository, or everything of an owner.
pub(crate) fn is_repo_pattern(pattern: &str) -> bool {
    match pattern.strip_suffix("/*") {
        Some(owner) => is_repo_name(&format!("{owner}/x")),
        None => is_repo_name(pattern),
    }
}

fn is_branch_name(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with(['-', '/', '.'])
        && !branch.contains("..")
        && branch.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/'))
}

/// What is wrong with a request before looking at anything of the server.
fn check(body: &LaunchBody, service: &Service) -> Result<(), Response> {
    let bad = |message: &str| Err(refuse(StatusCode::BAD_REQUEST, "bad_request", message));
    if body.request_id.trim().is_empty() || body.request_id.len() > 200 {
        return bad("request_id: between 1 and 200 characters");
    }
    if !is_repo_name(&body.repo) {
        return bad("repo: owner/name");
    }
    if !is_branch_name(&body.base_branch) {
        return bad("base_branch is not a branch name");
    }
    if body.prompt.trim().is_empty() {
        return bad("prompt is empty");
    }
    if body.max_cost.is_some_and(|max| !max.is_finite() || max <= 0.0) || body.max_steps == Some(0) {
        return bad("max_cost and max_steps have to be more than zero");
    }
    if let Some(Extension(key)) = service {
        if !key.allows(&body.repo) {
            return Err(refuse(
                StatusCode::FORBIDDEN,
                "repo_not_allowed",
                format!("this key does not reach {}", body.repo),
            ));
        }
        // Nobody is watching what a service launches.
        if body.max_cost.is_none() || body.max_steps.is_none() {
            return bad("max_cost and max_steps are required with a service key");
        }
    }
    Ok(())
}

pub(crate) async fn launch(
    State(state): State<Arc<AppState>>,
    service: Service,
    headers: HeaderMap,
    Json(body): Json<LaunchBody>,
) -> Response {
    if let Err(refusal) = check(&body, &service) {
        return refusal;
    }
    let (caller, account) = match &service {
        Some(Extension(key)) => (service_caller(key), Some(key.username.clone())),
        None => {
            let account = crate::api_auth::user_name(&state.accounts, &headers).await;
            (format!("account:{}", account.as_deref().unwrap_or_default()), account)
        }
    };
    let provider_override = match crate::coder_provider_override(
        &state,
        body.provider_id.as_deref(),
        body.model.as_deref(),
    )
    .await
    {
        Ok(chosen) => chosen,
        Err(error) => {
            return refuse(StatusCode::BAD_REQUEST, crate::CODER_UNKNOWN_PROVIDER, error.to_string())
        }
    };
    if body.max_cost.is_some() {
        // Said now, not by a job that stops at its first call.
        let (provider, model) = match &provider_override {
            Some((id, config)) => (id.clone(), config.model_name.clone()),
            None => match state.backend.route_handles().await {
                Ok(routes) => (routes.agent.id.clone(), routes.agent.config.model_name.clone()),
                Err(error) => {
                    return refuse(StatusCode::BAD_GATEWAY, "no_provider", error.to_string())
                }
            },
        };
        let model = model.unwrap_or_default();
        if price_of(&provider, &model) == Price::Unknown {
            return refuse(
                StatusCode::BAD_REQUEST,
                "no_price",
                format!("{provider}/{model} has no known price, so max_cost cannot be kept"),
            );
        }
    }
    let token = state
        .github
        .read()
        .await
        .account_for_repo(&format!("https://github.com/{}.git", body.repo))
        .map(|account| account.access_token.clone());
    let Some(token) = token else {
        return refuse(
            StatusCode::CONFLICT,
            crate::CODER_NO_GITHUB_ACCOUNT,
            "no GitHub account connected reaches this repository",
        );
    };
    let request = ServiceRequest {
        caller,
        request_id: body.request_id.clone(),
        body: serde_json::to_value(&body).unwrap_or_default(),
    };
    let session_id = uuid::Uuid::new_v4().to_string();
    let dir = crate::sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
    let session_dir = dir.join(&session_id);
    if let Ok(mut store) = SessionStore::new_in_dir(&dir, &session_id) {
        let _ = store.append_metadata(None, None, Some("coder"));
    }
    let origin = body.origin.or_else(|| service.as_ref().map(|key| key.label.clone()));
    let launched = coder::launch_coder_job(
        Arc::clone(&state),
        LaunchRequest {
            session_id,
            repo: body.repo,
            base_branch: body.base_branch,
            task: body.prompt.clone(),
            prompt: body.prompt,
            token,
            project: body.project,
            provider_override,
            account,
            mode: body.mode,
            origin: origin.map(|origin| origin.trim().chars().take(80).collect()),
            request: Some(request),
            limits: SpendLimits { max_cost_usd: body.max_cost, max_calls: body.max_steps },
        },
    )
    .await;
    let (status, id) = match launched {
        Ok(Launched::Started(id, _progress)) => (StatusCode::CREATED, id),
        other => {
            // The session was for a job that is not going to be.
            let _ = std::fs::remove_dir_all(&session_dir);
            match other {
                Ok(Launched::Already(id)) => (StatusCode::OK, id),
                Ok(Launched::Conflict) => {
                    return refuse(
                        StatusCode::CONFLICT,
                        "request_id_reused",
                        "that request_id launched a different job",
                    )
                }
                Err(error) => {
                    return refuse(StatusCode::INTERNAL_SERVER_ERROR, "not_launched", error.to_string())
                }
                Ok(Launched::Started(..)) => unreachable!("handled above"),
            }
        }
    };
    match state.coder_manager.jobs.read().await.get(&id) {
        Some(job) => (status, Json(summary(job))).into_response(),
        None => not_found(),
    }
}

/// A job as a program reads it: one flat word for the state, and money that
/// says when it is not the whole of it.
pub(crate) fn summary(job: &CoderJob) -> serde_json::Value {
    let spent = job.spent_now();
    let (state, pr_url, message) = match &job.status {
        CoderJobStatus::Cloning => ("cloning", None, None),
        CoderJobStatus::Running => ("running", None, None),
        CoderJobStatus::Stopping => ("stopping", None, None),
        CoderJobStatus::Done { pr_url } => ("done", pr_url.clone(), None),
        CoderJobStatus::Budget { reason } => ("budget", None, Some(reason.clone())),
        CoderJobStatus::Error { message, .. } => ("error", None, Some(message.clone())),
        CoderJobStatus::Cancelled => ("stopped", None, None),
    };
    let known = spent.calls > spent.unpriced_calls;
    json!({
        "id": job.id,
        "request_id": job.request.as_ref().map(|request| &request.request_id),
        "state": state,
        "finished": !job.status.is_live(),
        "message": message,
        "pending_question": job.pending_question,
        "report": job.report,
        "pr_url": pr_url,
        "repo": job.repo,
        "base_branch": job.base_branch,
        "mode": job.mode,
        "origin": job.origin,
        "cost_usd": known.then_some(spent.cost_usd),
        "cost_is_minimum": spent.unpriced_calls > 0,
        "model_calls": spent.calls,
        "max_cost": job.max_cost,
        "max_steps": job.max_steps,
        "created_at": job.created_at,
    })
}

/// The web's own shape for a person, with the summary beside it; only the
/// summary for a service.
fn shown(state: &AppState, job: &CoderJob, service: &Service) -> serde_json::Value {
    if service.is_some() {
        return summary(job);
    }
    let dir = crate::sessions_dir_for_surface(&state.config, Some(ClientSurface::Web));
    crate::coder_job_api_value(job.clone(), &dir)
}

pub(crate) async fn list(State(state): State<Arc<AppState>>, service: Service) -> Response {
    let mut jobs: Vec<_> = state
        .coder_manager
        .jobs
        .read()
        .await
        .values()
        .filter(|job| visible(job, &service))
        .cloned()
        .collect();
    jobs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let jobs: Vec<_> = jobs.iter().map(|job| shown(&state, job, &service)).collect();
    Json(json!({ "jobs": jobs })).into_response()
}

async fn find(state: &AppState, id: &str, service: &Service) -> Option<CoderJob> {
    let jobs = state.coder_manager.jobs.read().await;
    jobs.get(id).filter(|job| visible(job, service)).cloned()
}

pub(crate) async fn get(
    Path(id): Path<String>,
    State(state): State<Arc<AppState>>,
    service: Service,
) -> Response {
    match find(&state, &id, &service).await {
        Some(job) => Json(shown(&state, &job, &service)).into_response(),
        None => not_found(),
    }
}

/// Asks the job to stop. The answer carries its state, which is `stopping`
/// until the agent is out: only then does it stop spending.
pub(crate) async fn cancel(
    Path(id): Path<String>,
    State(state): State<Arc<AppState>>,
    service: Service,
) -> Response {
    if find(&state, &id, &service).await.is_none() || !state.coder_manager.stop_job(&id).await {
        return not_found();
    }
    match find(&state, &id, &service).await {
        Some(job) => Json(summary(&job)).into_response(),
        None => not_found(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(edit: impl FnOnce(&mut serde_json::Value)) -> LaunchBody {
        let mut value = json!({
            "request_id": "caso-1", "repo": "o/r", "prompt": "mira esto",
            "max_cost": 0.5, "max_steps": 20,
        });
        edit(&mut value);
        serde_json::from_value(value).expect("a body")
    }

    fn key(repos: &[&str]) -> Service {
        Some(Extension(ServiceKey {
            id: "k1".into(),
            username: "ana".into(),
            label: "Aura".into(), // blazer-lint: private-name
            repos: repos.iter().map(|repo| repo.to_string()).collect(),
        }))
    }

    #[test]
    fn a_service_needs_a_ceiling_and_a_repo_of_its_own() {
        let allowed = key(&["o/r"]);
        assert!(check(&body(|_| {}), &allowed).is_ok());
        assert!(check(&body(|b| b["repo"] = "O/R".into()), &allowed).is_ok(), "GitHub ignores case");
        for wrong in ["o/other", "x/r"] {
            let refusal = check(&body(|b| b["repo"] = wrong.into()), &allowed).unwrap_err();
            assert_eq!(refusal.status(), StatusCode::FORBIDDEN, "{wrong}");
        }
        for missing in ["max_cost", "max_steps"] {
            let without = body(|b| b[missing] = serde_json::Value::Null);
            assert!(check(&without, &allowed).is_err(), "{missing}");
            assert!(check(&without, &None).is_ok(), "a person may leave {missing} out");
        }
    }

    #[test]
    fn what_ends_up_in_a_command_is_checked_first() {
        for repo in ["r", "o/", "/r", "o/r/x", "o/r;id", "../r", "-o/r", "o/..", "o/r\n"] {
            assert!(check(&body(|b| b["repo"] = repo.into()), &None).is_err(), "{repo:?}");
        }
        for branch in ["", "-x", "a..b", "a b", "$(id)", "/x"] {
            assert!(check(&body(|b| b["base_branch"] = branch.into()), &None).is_err(), "{branch:?}");
        }
        for limit in [json!(0), json!(-1)] {
            assert!(check(&body(|b| b["max_cost"] = limit.clone()), &None).is_err());
        }
    }
}
