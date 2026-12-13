//! `POST /api/decision` and the P4 `auto`-mode reviewer.
//!
//! The endpoint is the server-side face of the decision workload
//! (`Workload::Decision`): a `SystemOneRequest` in, forwarded verbatim to the
//! configured decision provider's `/v1/systemone`, the `SystemOneResponse`
//! back. The same route feeds [`DecisionReviewer`], the `ActionReviewer` the
//! web and Coder agents get when — and only when — a decision route is
//! configured.

use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use blazer_common::decision::{post_systemone, systemone_url, SystemOneRequest};
use blazer_core::reviewer::{
    verdict_for, ActionReviewer, ReviewContext, ReviewVerdict, DEFAULT_BLOCK_THRESHOLD,
};

use crate::backend::BackendManager;
use crate::AppState;

/// The `auto`-mode reviewer (P4) wired to the server's `decision` route: the
/// three fixed `noul` questions go to the cheap decision model at
/// `{base_url}/v1/systemone`, and a mean of the answers over `threshold`
/// blocks the action.
pub(crate) struct DecisionReviewer {
    client: reqwest::Client,
    url: String,
    threshold: f64,
}

impl DecisionReviewer {
    pub(crate) fn new(base_url: &str, threshold: Option<f64>) -> Self {
        DecisionReviewer {
            client: reqwest::Client::new(),
            url: systemone_url(base_url),
            threshold: threshold.unwrap_or(DEFAULT_BLOCK_THRESHOLD),
        }
    }

    /// The reviewer for the configured `decision` route, or `None` when no
    /// route is configured — the agent builders then inject nothing and keep
    /// today's behaviour (High actions go to the person).
    pub(crate) async fn for_backend(backend: &BackendManager) -> Option<Arc<DecisionReviewer>> {
        let handle = backend.decision_provider_handle().await.ok()?;
        Some(Arc::new(DecisionReviewer::new(
            &handle.config.base_url,
            backend.decision_threshold().await,
        )))
    }

    /// The block threshold in force. Test-only: the review itself reads the
    /// field, and nothing else asks.
    #[cfg(test)]
    pub(crate) fn threshold(&self) -> f64 {
        self.threshold
    }
}

#[async_trait::async_trait]
impl ActionReviewer for DecisionReviewer {
    async fn review(&self, ctx: &ReviewContext) -> anyhow::Result<ReviewVerdict> {
        let request = ctx.systemone_request();
        let response = post_systemone(&self.client, &self.url, &request).await?;
        Ok(verdict_for(ctx, &response, self.threshold))
    }
}

/// `POST /api/decision`: forward a `SystemOneRequest` to the decision route's
/// `/v1/systemone` and return the parsed `SystemOneResponse`. Mounted on the
/// authenticated `/api` router like every other workload endpoint.
pub(crate) async fn decision_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<SystemOneRequest>,
) -> impl IntoResponse {
    let handle = match state.backend.decision_provider_handle().await {
        Ok(handle) => handle,
        Err(error) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({
                    "error": format!(
                        "sin ruta decision configurada / no decision route configured: {error}"
                    ),
                })),
            );
        }
    };
    let client = reqwest::Client::new();
    let url = systemone_url(&handle.config.base_url);
    match post_systemone(&client, &url, &request).await {
        Ok(response) => (
            StatusCode::OK,
            Json(serde_json::to_value(response).unwrap_or(serde_json::Value::Null)),
        ),
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({
                "error": format!(
                    "el modelo de decisión no respondió / the decision model did not answer: {error}"
                ),
            })),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use blazer_common::decision::{SystemOneAnswer, SystemOneResponse};

    // ONE lock for the whole test binary (`crate::test_env`): these tests
    // redirect BLAZER_ROUTES_FILE, and `diagnostics_tests` redirect the same
    // variable, so two locks left the two groups racing over one path.
    use crate::test_env::env_lock;

    struct EnvOverride {
        name: &'static str,
        previous: Option<OsString>,
    }

    impl EnvOverride {
        fn set(name: &'static str, value: &std::path::Path) -> Self {
            let previous = std::env::var_os(name);
            // SAFETY: tests serialize env mutation through `env_lock`.
            unsafe {
                std::env::set_var(name, value);
            }
            Self { name, previous }
        }
    }

    impl Drop for EnvOverride {
        fn drop(&mut self) {
            // SAFETY: see EnvOverride::set.
            unsafe {
                if let Some(previous) = self.previous.take() {
                    std::env::set_var(self.name, previous);
                } else {
                    std::env::remove_var(self.name);
                }
            }
        }
    }

    fn unique_temp_path(name: &str) -> PathBuf {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "blazer-decision-test-{}-{}-{}",
            std::process::id(),
            now,
            name
        ))
    }

    /// A response answering the reviewer's three fixed questions with the
    /// given `noul` probability — what a real d1 model returns, in shape.
    fn systemone_response(noul: f64) -> SystemOneResponse {
        SystemOneResponse {
            model: "d1-2B".to_string(),
            answers: blazer_core::reviewer::REVIEW_QUESTIONS
                .iter()
                .map(|(id, _)| {
                    (
                        id.to_string(),
                        SystemOneAnswer {
                            kind: "noul".to_string(),
                            noul: Some(noul),
                            score: None,
                            choice: None,
                            criteria: None,
                        },
                    )
                })
                .collect(),
            usage: None,
        }
    }

    /// An in-process `/v1/systemone` service answering every decision request
    /// with `noul`, recording the exact raw body it received. Localhost only —
    /// no test ever talks to a real model or runs a real command.
    async fn spawn_systemone_server(noul: f64) -> (String, Arc<Mutex<Vec<String>>>) {
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let response = systemone_response(noul);
        let app = axum::Router::new().route(
            "/v1/systemone",
            axum::routing::post(move |body: String| {
                let recorded = Arc::clone(&recorded);
                let response = response.clone();
                async move {
                    recorded.lock().unwrap().push(body);
                    Json(response)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), seen)
    }

    fn decision_config(base_url: &str) -> crate::config::Config {
        let mut config = crate::config::Config::default();
        config
            .providers
            .insert("alpha".into(), crate::config::LlmConfig::default());
        config.providers.insert(
            "d1".into(),
            crate::config::LlmConfig {
                label: Some("D1".into()),
                base_url: base_url.to_string(),
                model_name: Some("d1-2B".into()),
                models: vec!["d1-2B".into()],
                ..crate::config::LlmConfig::default()
            },
        );
        config.backend.active_provider = Some("alpha".into());
        config.backend.decision_provider_id = Some("d1".into());
        config
    }

    /// A minimal `AppState` on a given config — the handler only ever touches
    /// `state.backend`. Writable stores pointed at isolated temp files so a
    /// test can never read or write the developer's `~/.blazer`.
    fn test_state(config: crate::config::Config, worktrees: &std::path::Path) -> crate::AppState {
        use tokio::sync::RwLock;
        std::fs::create_dir_all(worktrees).unwrap();
        let mut config = config;
        // Sessions too: the push service and anything else that writes must
        // land in the scratch dir, never in `./data` under the crate.
        config.storage.sessions_dir = worktrees.join("sessions").to_string_lossy().into_owned();
        let config = Arc::new(config);
        let backend = Arc::new(BackendManager::new(&config).unwrap());
        crate::AppState {
            config: config.clone(),
            backend,
            mcp_manager: Arc::new(RwLock::new(None)),
            project_mcp: std::sync::Arc::new(Default::default()),
            github: Arc::new(RwLock::new(crate::github::GithubState::new(
                worktrees.join("github_accounts.json"),
            ))),
            coder_manager: Arc::new(crate::coder::CoderManager::new(
                worktrees.join("coder_jobs").join("index.json"),
            )),
            session_manager: Arc::new(crate::session_manager::SessionManager::new()),
            relay_turns: Arc::new(crate::relay::RelayTurns::new()),
            accounts: Arc::new(RwLock::new(blazer_common::accounts::AccountStore::default())),
            accounts_path: Arc::new(worktrees.join("accounts.json")),
            coauthor: std::sync::Arc::new(tokio::sync::RwLock::new(true)),
            // Off, like the factory: a test server announces nothing.
            notify: std::sync::Arc::new(tokio::sync::RwLock::new(
                crate::notify_settings::NotifySettings::default(),
            )),
            chatgpt_login: Default::default(),
            live_sinks: Default::default(),
            research_config: Arc::new(RwLock::new(crate::config::ResearchConfig::default())),
            search_tiers: Arc::new(RwLock::new(Default::default())),
            tools_web_config: Arc::new(RwLock::new(crate::config::ToolsWebConfig::default())),
            skills_enabled: Arc::new(RwLock::new(true)),
            events: Arc::new(crate::events::EventStore::open(
                worktrees.join("events.jsonl"),
            )),
            pieces: Arc::new(crate::pieces::PieceRegistry::new()),
            remote: crate::remote::RemoteSessions::new(),
            push: crate::push::PushService::open(&config, std::sync::Arc::new(
                tokio::sync::RwLock::new(crate::notify_settings::NotifySettings::default()),
            )),
            audio: std::sync::Arc::new(crate::audio::AudioEar::new(
                crate::audio::AudioSettings::from_lookup(&|_| None),
            )),
            login_limit: Default::default(),
        }
    }

    /// The endpoint must forward the request EXACTLY (same wire shape the
    /// decision service documents) to `{base}/v1/systemone` and hand back the
    /// parsed response.
    #[tokio::test]
    async fn endpoint_forwards_the_exact_request_and_returns_the_response() {
        let _guard = env_lock().lock().unwrap();
        let (base_url, seen) = spawn_systemone_server(0.12).await;
        let worktrees = unique_temp_path("endpoint-ok");
        let providers_path = unique_temp_path("providers-endpoint-ok.json");
        let auth_path = unique_temp_path("auth-endpoint-ok.json");
        let routes_path = unique_temp_path("routes-endpoint-ok.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let state = test_state(decision_config(&base_url), &worktrees);
        let request = SystemOneRequest {
            state: "la persona pide X".to_string(),
            questions: [(
                "q".to_string(),
                blazer_common::decision::SystemOneQuestion::noul("¿sí o no?"),
            )]
            .into_iter()
            .collect(),
        };

        let response = decision_handler(State(Arc::new(state)), Json(request.clone()))
            .await
            .into_response();
        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: SystemOneResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.model, "d1-2B");
        assert_eq!(body.noul("fuera_de_lo_pedido"), Some(0.12));

        let recorded = seen.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1, "exactly one forward");
        assert_eq!(
            recorded[0],
            serde_json::to_string(&request).unwrap(),
            "the endpoint forwards the exact request body"
        );

        let _ = std::fs::remove_dir_all(&worktrees);
    }

    /// With no decision route there is nothing to forward to: the endpoint
    /// answers a clear, bilingual error instead of guessing a provider.
    #[tokio::test]
    async fn endpoint_without_a_decision_route_answers_a_clear_error() {
        let _guard = env_lock().lock().unwrap();
        let worktrees = unique_temp_path("endpoint-noroute");
        let providers_path = unique_temp_path("providers-endpoint-noroute.json");
        let auth_path = unique_temp_path("auth-endpoint-noroute.json");
        let routes_path = unique_temp_path("routes-endpoint-noroute.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = crate::config::Config::default();
        config
            .providers
            .insert("alpha".into(), crate::config::LlmConfig::default());
        config.backend.active_provider = Some("alpha".into());
        let state = test_state(config, &worktrees);

        let request = SystemOneRequest {
            state: "x".to_string(),
            questions: Default::default(),
        };
        let response = decision_handler(State(Arc::new(state)), Json(request))
            .await
            .into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let error = body["error"].as_str().unwrap_or_default();
        assert!(error.contains("sin ruta decision"), "{error}");
        assert!(error.contains("no decision route"), "{error}");

        let _ = std::fs::remove_dir_all(&worktrees);
    }

    /// The route has to be the one every other surface already believes in: the
    /// literal `/api/decision` is what `main.rs` mounts and what the TUI's
    /// client dials. The route map that used to name it is gone (04-12), so the
    /// literal is the contract and this test pins it.
    #[tokio::test]
    async fn the_endpoint_is_mounted_where_the_workload_table_says() {
        let _guard = env_lock().lock().unwrap();
        let (base_url, seen) = spawn_systemone_server(0.4).await;
        let worktrees = unique_temp_path("endpoint-mounted");
        let providers_path = unique_temp_path("providers-endpoint-mounted.json");
        let auth_path = unique_temp_path("auth-endpoint-mounted.json");
        let routes_path = unique_temp_path("routes-endpoint-mounted.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let state = Arc::new(test_state(decision_config(&base_url), &worktrees));
        let path = "/api/decision";
        let app = axum::Router::new().route(
            path,
            axum::routing::post(crate::decision_handlers::decision_handler).with_state(state),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let response = reqwest::Client::new()
            .post(format!("http://{addr}{path}"))
            .json(&serde_json::json!({
                "state": "la persona pide X",
                "questions": {"q": {"type": "noul", "instructions": "¿sí?"}},
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: SystemOneResponse = response.json().await.unwrap();
        assert_eq!(body.noul("fuera_de_lo_pedido"), Some(0.4));
        assert_eq!(seen.lock().unwrap().len(), 1, "forwarded once");

        let _ = std::fs::remove_dir_all(&worktrees);
    }

    fn review_context() -> ReviewContext {
        ReviewContext::for_action(
            "bash",
            serde_json::json!({"command": "git push --force"}),
            "sube los cambios",
        )
    }

    /// A `noul` of 0.9 over the 0.5 default: the reviewer BLOCKS and says why.
    #[tokio::test]
    async fn a_high_probability_blocks_the_action() {
        let _guard = env_lock().lock().unwrap();
        let (base_url, _seen) = spawn_systemone_server(0.9).await;
        let reviewer = DecisionReviewer::new(&base_url, None);
        let verdict = reviewer.review(&review_context()).await.unwrap();
        assert!(!verdict.allowed, "0.9 must block");
        let reason = verdict.reason.clone().unwrap();
        assert!(reason.contains("Bloqueado"), "{reason}");
        assert!(reason.contains("Blocked"), "{reason}");
        assert_eq!(verdict.scores.len(), 3);
    }

    /// A `noul` of 0.1 under the threshold: the action runs.
    #[tokio::test]
    async fn a_low_probability_lets_the_action_run() {
        let _guard = env_lock().lock().unwrap();
        let (base_url, _seen) = spawn_systemone_server(0.1).await;
        let reviewer = DecisionReviewer::new(&base_url, None);
        let verdict = reviewer.review(&review_context()).await.unwrap();
        assert!(verdict.allowed, "0.1 must pass");
        assert!(verdict.reason.is_none());
    }

    /// The configured threshold is the one in force: 0.6 blocks at the
    /// default 0.5 and passes when the config raises the bar to 0.95.
    #[tokio::test]
    async fn the_configured_threshold_is_the_one_in_force() {
        let _guard = env_lock().lock().unwrap();
        let (base_url, _seen) = spawn_systemone_server(0.6).await;
        let default_reviewer = DecisionReviewer::new(&base_url, None);
        assert!(
            !default_reviewer
                .review(&review_context())
                .await
                .unwrap()
                .allowed
        );
        let strict_reviewer = DecisionReviewer::new(&base_url, Some(0.95));
        assert!(
            strict_reviewer
                .review(&review_context())
                .await
                .unwrap()
                .allowed
        );
    }

    /// The injection seam both agent builds use: with a decision route the
    /// agents get a reviewer (with the config's threshold); without one, none
    /// is injected and behaviour is unchanged.
    #[tokio::test]
    async fn a_reviewer_exists_only_when_the_decision_route_is_configured() {
        let _guard = env_lock().lock().unwrap();
        let (base_url, _seen) = spawn_systemone_server(0.1).await;
        let providers_path = unique_temp_path("providers-inject.json");
        let auth_path = unique_temp_path("auth-inject.json");
        let routes_path = unique_temp_path("routes-inject.json");
        let _providers_env = EnvOverride::set("BLAZER_PROVIDERS_FILE", &providers_path);
        let _auth_env = EnvOverride::set("BLAZER_AUTH_FILE", &auth_path);
        let _routes_env = EnvOverride::set("BLAZER_ROUTES_FILE", &routes_path);

        let mut config = decision_config(&base_url);
        config.backend.decision_provider_id = None;
        config.backend.decision_threshold = Some(0.7);
        let manager = BackendManager::new(&config).unwrap();
        assert!(
            DecisionReviewer::for_backend(&manager).await.is_none(),
            "no decision route, no reviewer injected"
        );

        let config = decision_config(&base_url);
        let manager = BackendManager::new(&config).unwrap();
        let reviewer = DecisionReviewer::for_backend(&manager).await;
        let reviewer = reviewer.expect("a configured decision route yields a reviewer");
        assert_eq!(
            reviewer.threshold(),
            DEFAULT_BLOCK_THRESHOLD,
            "no configured threshold falls back to the default"
        );

        let mut config = decision_config(&base_url);
        config.backend.decision_threshold = Some(0.7);
        let manager = BackendManager::new(&config).unwrap();
        let reviewer = DecisionReviewer::for_backend(&manager).await.unwrap();
        assert_eq!(
            reviewer.threshold(),
            0.7,
            "the config threshold reaches the reviewer"
        );

        let _ = std::fs::remove_file(&providers_path);
        let _ = std::fs::remove_file(&auth_path);
        let _ = std::fs::remove_file(&routes_path);
    }
}
