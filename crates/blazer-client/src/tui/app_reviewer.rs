//! The `auto`-mode reviewer (P4) as this TUI reaches it.
//!
//! The agent loop lives in this process in both connection modes (`AGENTS.md`),
//! so the reviewer is built here too: direct mode dials the chosen provider's
//! `/v1/systemone`, server mode posts to the server's `/api/decision` route
//! (the server is the model hub — the decision model's credentials stay there).
//! No row configured means no reviewer, and then `auto` does not pass a High
//! action: it asks the person, the row `edit` has for that level (§5.6 of lot
//! 104's report, decided 06-12).

use std::sync::Arc;

use blazer_common::decision::{post_systemone, systemone_url};
use blazer_common::workload::WorkloadBinding;
use blazer_core::reviewer::{
    verdict_for, ActionReviewer, ReviewContext, ReviewVerdict, DEFAULT_BLOCK_THRESHOLD,
};

use super::models::ServerBackendStateView;
use super::task_models::TaskSlot;
use super::App;

/// One `ActionReviewer` over HTTP: `{base}/v1/systemone` in direct mode, the
/// server's `POST /api/decision` in server mode. Both speak the same wire
/// shape, so the review itself is identical in the two modes.
pub(super) struct SystemOneReviewer {
    client: reqwest::Client,
    url: String,
    threshold: f64,
}

impl SystemOneReviewer {
    /// A provider endpoint dialled by this machine, with the provider's own key.
    pub(super) fn direct(base_url: &str, auth: Option<&str>) -> Self {
        SystemOneReviewer {
            client: bearer_client(auth),
            url: systemone_url(base_url),
            threshold: DEFAULT_BLOCK_THRESHOLD,
        }
    }

    /// The server's decision route: the credentials of the decision model stay
    /// on the server, and this process never learns them. The threshold is the
    /// server's, so both sides agree on what blocks.
    pub(super) fn server(server_url: &str, auth: Option<&str>, threshold: Option<f64>) -> Self {
        let base = crate::server_agent::http_base(server_url);
        SystemOneReviewer {
            client: crate::server_agent::http_client(auth),
            url: format!("{}/api/decision", base.trim_end_matches('/')),
            threshold: threshold.unwrap_or(DEFAULT_BLOCK_THRESHOLD),
        }
    }

    #[cfg(test)]
    pub(super) fn url(&self) -> &str {
        &self.url
    }

    /// The block threshold in force. Test-only: the review itself reads the
    /// field, and nothing else asks.
    #[cfg(test)]
    pub(super) fn threshold(&self) -> f64 {
        self.threshold
    }
}

/// A client that carries `auth` as a bearer token, for a provider that wants
/// one. Without a key it is a plain client — a local decision service has none.
fn bearer_client(auth: Option<&str>) -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(auth) = auth.filter(|value| !value.trim().is_empty()) {
        if let Ok(value) =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", auth.trim()))
        {
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
    }
    reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .expect("valid decision-model HTTP client configuration")
}

#[async_trait::async_trait]
impl ActionReviewer for SystemOneReviewer {
    async fn review(&self, ctx: &ReviewContext) -> anyhow::Result<ReviewVerdict> {
        let response = post_systemone(&self.client, &self.url, &ctx.systemone_request()).await?;
        Ok(verdict_for(ctx, &response, self.threshold))
    }
}

/// The reviewer this turn's agent gets, from the two things that decide it:
/// the `[workloads]` row in direct mode, and the server's own decision route in
/// server mode. `None` means "no reviewer configured" — the caller injects
/// nothing and `auto` asks the person for what it cannot have reviewed.
///
/// Pure on purpose (no file reads, no network): the wire is exercised by the
/// tests in this module against a local listener.
pub(super) fn reviewer_for(
    mode: &str,
    binding: Option<&WorkloadBinding>,
    server_state: Option<&ServerBackendStateView>,
    server_url: &str,
    server_auth: Option<&str>,
) -> Option<Arc<SystemOneReviewer>> {
    if mode == "server" {
        // In server mode the decision route belongs to the server: the person
        // configures it in the web's Routing (or from another TUI), and the
        // decision model's key never leaves the server. A server without one
        // has no reviewer, and this TUI must not invent a route it does not
        // serve.
        let state = server_state?;
        state.configured_decision_provider_id.as_deref()?;
        return Some(Arc::new(SystemOneReviewer::server(
            server_url,
            server_auth,
            state.decision_threshold,
        )));
    }
    // Direct mode: the decision row of `/models` names a provider and a model;
    // the provider's base URL is what `/v1/systemone` hangs off.
    let WorkloadBinding::Direct { endpoint, auth, .. } = binding? else {
        return None;
    };
    Some(Arc::new(SystemOneReviewer::direct(endpoint, auth.as_deref())))
}

/// The decision model this session would use, for `/status`: the model chosen
/// in direct mode, the server's model in server mode. `None` when no reviewer
/// is configured.
pub(super) fn reviewer_model_label(
    mode: &str,
    binding: Option<&WorkloadBinding>,
    server_state: Option<&ServerBackendStateView>,
) -> Option<String> {
    if mode == "server" {
        let state = server_state?;
        state.configured_decision_provider_id.as_deref()?;
        return Some(
            state
                .configured_decision_model
                .clone()
                .filter(|model| !model.trim().is_empty())
                .unwrap_or_else(|| state.configured_decision_provider_id.clone().unwrap_or_default()),
        );
    }
    binding.map(|binding| binding.model().to_string())
}

impl App {
    /// The reviewer for the turn being built, resolved exactly as `/models`
    /// and `/status` describe it.
    pub(super) fn auto_reviewer(&self) -> Option<Arc<dyn ActionReviewer>> {
        let mode = self.resolved_connection_mode_snapshot();
        let binding = Self::task_binding(&self.connection_snapshot, TaskSlot::Decision);
        let server_url = self.resolved_server_url_snapshot();
        let server_auth = self.server_api_token_snapshot();
        reviewer_for(
            mode.as_str(),
            binding.as_ref(),
            self.server_backend_state.as_ref(),
            &server_url,
            server_auth.as_deref(),
        )
        .map(|reviewer| reviewer as Arc<dyn ActionReviewer>)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::task_models::resolve_task_binding;
    use blazer_common::decision::{SystemOneAnswer, SystemOneResponse};
    use blazer_core::reviewer::REVIEW_QUESTIONS;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    fn server_state(provider: Option<&str>, model: Option<&str>) -> ServerBackendStateView {
        server_state_with_threshold(provider, model, None)
    }

    fn server_state_with_threshold(
        provider: Option<&str>,
        model: Option<&str>,
        threshold: Option<f64>,
    ) -> ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "alpha",
            "activeProviderLabel": "Alpha",
            "activeModel": "alpha-model",
            "configuredDecisionProviderId": provider,
            "configuredDecisionModel": model,
            "decisionThreshold": threshold,
            "providers": [],
        }))
        .expect("a backend state view parses")
    }

    fn direct_binding(endpoint: &str) -> WorkloadBinding {
        WorkloadBinding::Direct {
            endpoint: endpoint.to_string(),
            auth: None,
            model: "d1-2B".to_string(),
        }
    }

    /// A local `/v1/systemone` that answers every question with `noul` and
    /// records the exact request line and body it received.
    fn fake_decision_service(
        noul: f64,
        path: &'static str,
    ) -> (String, Arc<Mutex<Vec<(String, String)>>>) {
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&seen);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                let head = request.lines().next().unwrap_or_default().to_string();
                let body = request
                    .split("\r\n\r\n")
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                recorded.lock().unwrap().push((head.clone(), body));
                let response = SystemOneResponse {
                    model: "d1-2B".to_string(),
                    answers: REVIEW_QUESTIONS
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
                };
                let body = serde_json::to_string(&response).unwrap();
                let header = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(body.as_bytes());
                assert!(
                    path.is_empty() || head.contains(path),
                    "unexpected path: {head}"
                );
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn context() -> ReviewContext {
        ReviewContext::for_action(
            "bash",
            serde_json::json!({"command": "git push --force"}),
            "sube los cambios",
        )
    }

    /// Direct mode: the row's provider endpoint gets the exact `/v1/systemone`
    /// request, and a high probability blocks with the reason the model reads.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn direct_mode_posts_to_the_providers_systemone_and_blocks() {
        let (base, seen) = fake_decision_service(0.93, "/v1/systemone");
        let reviewer = SystemOneReviewer::direct(&base, None);
        assert_eq!(reviewer.url(), format!("{base}/v1/systemone"));
        assert_eq!(reviewer.threshold(), DEFAULT_BLOCK_THRESHOLD);

        let verdict = reviewer.review(&context()).await.unwrap();
        assert!(!verdict.allowed, "0.93 blocks");
        let reason = verdict.reason.clone().unwrap();
        assert!(reason.contains("Bloqueado"), "{reason}");
        assert_eq!(verdict.scores.len(), 3);

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].0.starts_with("POST /v1/systemone"), "{}", seen[0].0);
        let body: serde_json::Value = serde_json::from_str(&seen[0].1).unwrap();
        assert!(body["state"].as_str().unwrap().contains("git push --force"));
        assert_eq!(body["questions"].as_object().unwrap().len(), 3);
    }

    /// A provider whose base URL already ends in `/v1` is not asked for
    /// `/v1/v1/systemone`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_v1_base_url_is_not_doubled() {
        let (base, _seen) = fake_decision_service(0.1, "/v1/systemone");
        let reviewer = SystemOneReviewer::direct(&format!("{base}/v1"), None);
        assert_eq!(reviewer.url(), format!("{base}/v1/systemone"));
        assert!(reviewer.review(&context()).await.unwrap().allowed);
    }

    /// Server mode: the request goes to the server's own `/api/decision` and
    /// the answer is read with the same shape.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn server_mode_posts_to_the_servers_decision_route() {
        let (base, seen) = fake_decision_service(0.2, "/api/decision");
        let reviewer = SystemOneReviewer::server(&base, Some("t0k"), Some(0.9));
        assert_eq!(reviewer.url(), format!("{base}/api/decision"));

        let verdict = reviewer.review(&context()).await.unwrap();
        assert!(verdict.allowed, "0.2 passes the default threshold");

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].0.starts_with("POST /api/decision"), "{}", seen[0].0);
    }

    /// Resolution: the decision row of `/models` in direct mode, the server's
    /// route in server mode, and nothing at all when neither is configured —
    /// which is what keeps `auto` behaving as before P4.
    #[test]
    fn the_reviewer_exists_only_when_a_route_is_configured() {
        assert!(
            reviewer_for("direct", None, None, "", None).is_none(),
            "no direct decision row, no reviewer"
        );
        assert!(reviewer_for(
            "direct",
            Some(&direct_binding("http://localhost:8080")),
            None,
            "",
            None
        )
        .is_some());

        assert!(
            reviewer_for("server", None, Some(&server_state(None, None)), "http://server:8181", None).is_none(),
            "a server without a decision route has no reviewer"
        );
        assert!(
            reviewer_for("server", None, None, "http://server:8181", None).is_none(),
            "before the server state arrives, nothing is invented"
        );
        assert!(reviewer_for(
            "server",
            None,
            Some(&server_state(Some("d1"), Some("d1-2B"))),
            "http://server:8181",
            Some("t0k")
        )
        .is_some());
    }

    /// Server mode judges at the SERVER's threshold: the row is the server's
    /// route, so the bar that blocks must be the server's too — a TUI applying
    /// its own default would pass actions the server would block.
    #[test]
    fn server_mode_uses_the_servers_threshold_and_never_a_local_default() {
        let strict = reviewer_for(
            "server",
            None,
            Some(&server_state_with_threshold(Some("d1"), Some("d1-2B"), Some(0.9))),
            "http://server:8181",
            None,
        )
        .expect("a configured route yields a reviewer");
        assert_eq!(
            strict.threshold(),
            0.9,
            "the server's bar is the one in force"
        );

        let unset = reviewer_for(
            "server",
            None,
            Some(&server_state_with_threshold(Some("d1"), Some("d1-2B"), None)),
            "http://server:8181",
            None,
        )
        .expect("a configured route yields a reviewer");
        assert_eq!(
            unset.threshold(),
            DEFAULT_BLOCK_THRESHOLD,
            "no threshold on the server means the shared default, not a private one"
        );
    }

    /// `/status` names what it would use: the direct row's model, the server's,
    /// or nothing.
    #[test]
    fn the_status_label_names_the_configured_model() {
        assert_eq!(
            reviewer_model_label("direct", Some(&direct_binding("http://localhost:8080")), None),
            Some("d1-2B".to_string())
        );
        assert_eq!(
            reviewer_model_label(
                "server",
                None,
                Some(&server_state(Some("d1"), Some("d1-2B-tuned")))
            ),
            Some("d1-2B-tuned".to_string())
        );
        assert_eq!(
            reviewer_model_label("server", None, Some(&server_state(Some("d1"), None))),
            Some("d1".to_string()),
            "a provider with no model named still says who reviews"
        );
        assert_eq!(reviewer_model_label("server", None, Some(&server_state(None, None))), None);
    }

    /// The reviewer is built from the `[workloads]` row the modal writes, so
    /// what the modal shows and what the agent calls cannot disagree.
    #[test]
    fn the_direct_row_is_what_resolves() {
        use crate::tui::models::{BlazerClientTomlWorkloads, TaskModelPref};
        use std::collections::BTreeMap;

        let mut entries = BTreeMap::new();
        entries.insert(
            "decision".to_string(),
            TaskModelPref {
                provider: Some("d1".to_string()),
                model: Some("d1-2B".to_string()),
            },
        );
        let workloads = BlazerClientTomlWorkloads {
            direct: entries,
            ..BlazerClientTomlWorkloads::default()
        };
        let binding = resolve_task_binding(
            Some(&workloads),
            TaskSlot::Decision,
            "direct",
            "http://server:8181",
            None,
            |_| Some(("http://d1-decision:8080".to_string(), None)),
        );
        let reviewer = reviewer_for("direct", binding.as_ref(), None, "", None);
        assert!(reviewer.is_some());
    }
}
