//! How a local surface talks to `blazer-server` when the connection is in
//! server mode.
//!
//! Both the TUI and the headless host of `blazer run` build their agent in this
//! process, and they used to do it with two different recipes. The host's was
//! the older one: it sent `client.toml`'s provider key to a relay that sits
//! behind the accounts layer (a 401 for anyone logged in), never named the
//! provider the session was on, and handed its child agents an empty provider
//! catalog, so a child on any other server provider died at birth. The TUI had
//! already been fixed (encargo 40); the pieces live here so the two cannot
//! drift apart again.
//!
//! Nothing here decides or executes anything on the server: the relay only
//! routes the model call. Tools, files and shell stay in this process.

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use blazer_common::llm::{self, ProviderConfig, ToolMode};

use crate::tui::models::{ServerBackendProviderView, ServerBackendStateView};

/// How long a server-mode start waits for `/api/backend`. The relay itself
/// bounds the model call; this only bounds the question "which providers do
/// you have", which a LAN answers in single-digit milliseconds.
pub(crate) const STATE_TIMEOUT: Duration = Duration::from_secs(10);

/// The credential this installation logs in to `blazer-server` with — the
/// token the TUI minted at `/login`, under the auth store's `blazer-server`
/// slot. `[connection] api_key` in `client.toml` is a provider key and is not
/// it: sending that one is how a logged-in server-mode run came back 401.
pub(crate) fn token(auth_namespace: Option<&str>) -> Option<String> {
    std::env::var("BLAZER_API_TOKEN")
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
        .or_else(|| {
            let namespace = auth_namespace.unwrap_or("tui");
            let namespaces = blazer_common::auth_lookup_namespaces(Some(namespace));
            blazer_common::resolve_provider_api_key(
                &namespaces,
                blazer_common::BLAZER_SERVER_PROVIDER_ID,
            )
        })
}

pub(crate) fn http_base(server_url: &str) -> String {
    blazer_common::normalize_http_base_url(server_url)
}

/// A client that carries `token` on every request. The relay and the rest of
/// the API are behind `api_auth::require_token`, which reads the bearer
/// header.
///
/// One client per credential, kept for the life of the process. It used to be
/// one client per CALL — and a call is made per provider in the catalogue at
/// turn start, every three seconds while a turn runs, once a minute by the
/// watchdogs — so a single Enter rebuilt the system CA store hundreds of times
/// (333 `rustls_platform_verifier` lines, 4 s of frozen screen, 2026-12-02).
/// The pool is shared too, which is where the round trips speed up.
///
/// The credential is **both** halves: the bearer this call passes and the
/// Cloudflare Access service token in force right now. The second one is a
/// process global that `/server access` rewrites mid-session, and a client is
/// born with the headers it was built with — keyed by the bearer alone, the
/// first client built before Access was configured kept answering without the
/// `CF-Access-*` headers (lote 121).
pub(crate) fn http_client(token: Option<&str>) -> reqwest::Client {
    use std::sync::Mutex;
    type Key = (Option<String>, Option<blazer_common::access::AccessToken>);
    static CACHE: std::sync::OnceLock<Mutex<Vec<(Key, reqwest::Client)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    let key: Key = (
        token
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(str::to_string),
        blazer_common::access::current(),
    );
    let mut cached = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, client)) = cached.iter().find(|(held, _)| *held == key) {
        return client.clone();
    }
    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(token) = key.0.as_deref() {
        if let Ok(value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token)) {
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
    }
    // The Cloudflare Access service token, when this installation has one: the
    // public hostname refuses a request that cannot identify itself.
    headers.extend(blazer_common::access::header_map());
    blazer_common::llm::note_http_client_built();
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .expect("valid blazer-server HTTP client configuration");
    // A login mints a new token; the old one is dead weight, and keeping every
    // credential ever used alive is not this cache's job.
    cached.clear();
    cached.push((key, client.clone()));
    client
}

/// Run `future` to completion from code that is not async. Server-mode
/// resolution is synchronous (it feeds `AgentBuilder` through sync builders),
/// and both callers already run inside the process runtime, so this parks the
/// worker instead of spawning a second runtime.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(future)),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime for one blocking server request")
            .block_on(future),
    }
}

#[derive(Debug)]
pub(crate) enum FetchError {
    /// The server answered 401/403: reachable, but it did not accept the
    /// bearer we sent (or we sent none).
    Unauthorized,
    Status(u16),
    Api(String),
    Transport(String),
}

/// One blocking read of `/api/backend`: the server's providers, its active
/// pair and the tool protocol it resolved for it.
pub(crate) fn fetch_state(
    client: &reqwest::Client,
    server_url: &str,
    timeout: Option<Duration>,
) -> Result<ServerBackendStateView, FetchError> {
    block_on(fetch_state_async(client, server_url, timeout))
}

/// `fetch_state` without blocking the caller's thread — what a picker uses,
/// because the picker runs on the thread that draws the screen.
pub(crate) async fn fetch_state_async(
    client: &reqwest::Client,
    server_url: &str,
    timeout: Option<Duration>,
) -> Result<ServerBackendStateView, FetchError> {
    let base = http_base(server_url);
    let request = client.get(format!("{}/api/backend", base));
    let request = match timeout {
        Some(timeout) => request.timeout(timeout),
        None => request,
    };
    let res = request
        .send()
        .await
        .map_err(|error| FetchError::Transport(error.to_string()))?;
    if !res.status().is_success() {
        let status = res.status();
        return Err(if status == reqwest::StatusCode::UNAUTHORIZED {
            FetchError::Unauthorized
        } else {
            FetchError::Status(status.as_u16())
        });
    }
    let value = res
        .json::<serde_json::Value>()
        .await
        .map_err(|error| FetchError::Transport(error.to_string()))?;
    if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
        return Err(FetchError::Api(error.to_string()));
    }
    serde_json::from_value::<ServerBackendStateView>(value)
        .map_err(|error| FetchError::Transport(error.to_string()))
}

/// The server's tool protocol for one `(provider, model)` that is not the
/// active pair — `activeToolMode` only describes the active model.
pub(crate) fn fetch_model_tool_mode(
    client: &reqwest::Client,
    server_url: &str,
    provider_id: &str,
    model: &str,
) -> Result<ToolMode, String> {
    block_on(fetch_model_tool_mode_async(
        client,
        server_url,
        provider_id,
        model,
    ))
}

/// The same read, for callers that are already on the runtime — the background
/// warm-up of the tool modes a turn's child agents may need, which must never
/// run on the thread that draws the screen.
pub(crate) async fn fetch_model_tool_mode_async(
    client: &reqwest::Client,
    server_url: &str,
    provider_id: &str,
    model: &str,
) -> Result<ToolMode, String> {
    let base = http_base(server_url);
    let provider_id = provider_id.trim();
    let model = model.trim();
    if provider_id.is_empty() || model.is_empty() {
        return Err("providerId and model are required".to_string());
    }
    let url = format!(
        "{}/api/backend/model-metadata?providerId={}&model={}",
        base,
        urlencoding::encode(provider_id),
        urlencoding::encode(model)
    );
    let res = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("model-metadata failed with {}", res.status()));
    }
    let value = res
        .json::<serde_json::Value>()
        .await
        .map_err(|e| e.to_string())?;
    if let Some(error) = value.get("error").and_then(|v| v.as_str()) {
        return Err(error.to_string());
    }
    Ok(match value.get("toolMode").and_then(|v| v.as_str()) {
        Some("native") => ToolMode::Native,
        _ => ToolMode::Text,
    })
}

pub(crate) fn provider<'a>(
    state: &'a ServerBackendStateView,
    provider_id: &str,
) -> Option<&'a ServerBackendProviderView> {
    let wanted = provider_id.trim();
    state
        .providers
        .iter()
        .find(|provider| provider.id.trim() == wanted)
}

/// The model a provider runs on unless someone names another one.
pub(crate) fn model_for(provider: &ServerBackendProviderView) -> Option<String> {
    provider
        .active_model
        .clone()
        .or_else(|| provider.models.first().cloned())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[derive(Debug, PartialEq)]
pub(crate) enum PairError {
    /// Neither half was named, and guessing one is exactly what the relay rule
    /// forbids: the server's active provider is whatever session touched it
    /// last, not this one's choice.
    NoPair,
    /// A model was named and no provider was; nothing in the server's state
    /// says who serves it, or several do. The message names the candidates so
    /// the person can pick.
    UnknownModel {
        model: String,
        candidates: Vec<String>,
    },
    /// The server does not have that provider. A server-mode agent can only
    /// run on a provider the server is configured with.
    UnknownProvider {
        provider_id: String,
        available: Vec<String>,
    },
    NoModel {
        provider_id: String,
    },
}

/// The `(provider, model)` a server-mode agent runs on: what the launcher
/// asked for — a flag, a profile, the session's own pair — and nothing else.
///
/// It used to fall back to the server's ACTIVE pair, which is only what some
/// other session touched last. A caller that names neither half gets an error
/// instead (the relay's rule: a request without a pair is a mistake, not a
/// prompt to choose on the person's behalf), and a caller that names a model
/// without a provider gets the providers that announce it — or an error naming
/// them when there is more than one.
pub(crate) fn pair(
    state: &ServerBackendStateView,
    requested_provider: Option<&str>,
    requested_model: Option<&str>,
) -> Result<(String, String), PairError> {
    let requested_provider = requested_provider
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let requested_model = requested_model
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(provider_id) = requested_provider else {
        let Some(model) = requested_model else {
            return Err(PairError::NoPair);
        };
        // A bare model is a half, and the server's catalogue is the only place
        // that can complete it. Without a single answer it is not completed.
        let candidates: Vec<String> = state
            .providers
            .iter()
            .filter(|provider| {
                provider.models.iter().any(|m| m.trim() == model)
                    || provider.active_model.as_deref().map(str::trim) == Some(model)
            })
            .map(|provider| provider.id.clone())
            .collect();
        return match candidates.len() {
            1 => Ok((candidates[0].clone(), model.to_string())),
            _ => Err(PairError::UnknownModel {
                model: model.to_string(),
                candidates,
            }),
        };
    };
    let provider_id = provider_id.to_string();
    let Some(provider) = provider(state, &provider_id) else {
        return Err(PairError::UnknownProvider {
            provider_id,
            available: state
                .providers
                .iter()
                .map(|provider| provider.id.clone())
                .collect(),
        });
    };
    let model = requested_model
        .map(str::to_string)
        .or_else(|| model_for(provider))
        .ok_or_else(|| PairError::NoModel {
            provider_id: provider_id.clone(),
        })?;
    Ok((provider_id, model))
}

/// The context window the server declares for `(provider, model)`: its
/// per-model table, then the provider's own. `None` means nobody declared one
/// and the caller keeps its fallback.
pub(crate) fn context_window(provider: &ServerBackendProviderView, model: &str) -> Option<usize> {
    provider
        .model_context_sizes
        .get(model.trim())
        .copied()
        .filter(|value| *value > 0)
        .map(|value| value as usize)
        .or_else(|| {
            provider
                .context_size
                .filter(|value| *value > 0)
                .map(|value| value as usize)
        })
}

/// Native or text tool calling for `(provider, model)` in server mode. The
/// server resolved it for its own active pair and publishes that in
/// `/api/backend`; any other pair is asked about through `lookup`
/// (`/api/backend/model-metadata`) and is text when nobody can say — a wrong
/// native assumption reaches the model as a broken request, while the text
/// protocol works with every model.
pub(crate) fn session_tool_mode(
    state: Option<&ServerBackendStateView>,
    provider_id: Option<&str>,
    model: &str,
    lookup: &mut dyn FnMut(&str, &str) -> Option<ToolMode>,
) -> ToolMode {
    let model = model.trim();
    let provider_id = provider_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            state
                .map(|state| state.active_provider_id.trim().to_string())
                .filter(|value| !value.is_empty())
        });
    let Some(provider_id) = provider_id else {
        return ToolMode::Text;
    };
    if let Some(state) = state {
        let same_pair = state.active_provider_id.trim() == provider_id
            && state.active_model.as_deref().map(str::trim) == Some(model);
        if same_pair {
            return match state.active_tool_mode.as_deref() {
                Some("native") => ToolMode::Native,
                _ => ToolMode::Text,
            };
        }
    }
    lookup(&provider_id, model).unwrap_or(ToolMode::Text)
}

/// The relay client for one `(provider, model)` of the server: the token, and
/// the provider id on every request so a bare model name that two providers
/// list is not ambiguous.
pub(crate) fn relay_client(
    server_url: &str,
    token: Option<&str>,
    provider_id: Option<&str>,
    model: &str,
) -> Result<ProviderConfig, String> {
    relay_client_for(server_url, token, provider_id, model, None, None)
}

/// The relay client for a CONVERSATION: it also names the session, which is how
/// the server keeps the turn in the llama-server slot that holds that
/// conversation's KV cache instead of letting llama.cpp pick by least recently
/// used (2026-11-27: a stray 735-token request flattened a 43k cache).
///
/// The session id is Blazer's own field: the server reads it and never forwards
/// it to the provider.
///
/// It is a fallback, not the last word: a request that names its own
/// conversation (`ChatInput::session_id`, which every agent turn sets) wins over
/// this one. That is what lets one client serve a parent and its sub-agents
/// without the children arriving as the parent — see the body builder in
/// `blazer_common::llm`.
pub(crate) fn relay_client_for(
    server_url: &str,
    token: Option<&str>,
    provider_id: Option<&str>,
    model: &str,
    session_id: Option<&str>,
    parent_session: Option<&str>,
) -> Result<ProviderConfig, String> {
    let mut config =
        llm::server_relay_provider_config(server_url, model).map_err(|error| error.to_string())?;
    config.api_key = token.map(str::to_string);
    let mut extra = serde_json::Map::new();
    if let Some(provider_id) = provider_id.map(str::trim).filter(|id| !id.is_empty()) {
        extra.insert(
            "provider_id".into(),
            serde_json::Value::String(provider_id.to_string()),
        );
    }
    if let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) {
        extra.insert(
            "blazer_session_id".into(),
            serde_json::Value::String(session_id.to_string()),
        );
        extra.insert(
            "blazer_call_kind".into(),
            serde_json::Value::String("session".into()),
        );
    }
    // A sub-agent's calls are booked by the relay under this session; the
    // conversation it was launched from travels too, because the relay has none
    // of this machine's session files and «what did this task cost» needs the
    // parent to add them up.
    if let Some(parent) = parent_session.map(str::trim).filter(|id| !id.is_empty()) {
        extra.insert(
            "blazer_session_parent".into(),
            serde_json::Value::String(parent.to_string()),
        );
    }
    if !extra.is_empty() {
        config.extra_body = Some(serde_json::Value::Object(extra));
    }
    // The relay is reached through the same public hostname as everything
    // else: the service token rides along, and only along (a direct provider
    // never sees it).
    config.extra_headers.extend(
        blazer_common::access::outbound_headers()
            .into_iter()
            .map(|(name, value)| (name.to_string(), value)),
    );
    Ok(config)
}

/// Every provider the server has, each as a client of the relay that names its
/// own `provider_id`. A child pinned to another provider then reaches that
/// provider through the server instead of dying with "provider 'X' is not
/// available to the parent runtime". Tools still run in this process.
pub(crate) fn child_catalog(
    state: &ServerBackendStateView,
    server_url: &str,
    token: Option<&str>,
    lookup: &mut dyn FnMut(&str, &str) -> Option<ToolMode>,
) -> HashMap<String, ProviderConfig> {
    let mut catalog = HashMap::new();
    for provider in &state.providers {
        // A provider the server switched off is not a place to put a worker
        // (lote 163): the relay would refuse the turn, and the child would be
        // born failing. It is out of the listing, the same as it is out of
        // every picker.
        if !provider.is_enabled() {
            continue;
        }
        let Some(model) = model_for(provider) else {
            continue;
        };
        let Ok(mut config) = relay_client(server_url, token, Some(&provider.id), &model) else {
            continue;
        };
        config.vision_supported = provider.vision_supported;
        config.max_tokens = provider.model_output_tokens.get(&model).copied();
        config.context_window_tokens = context_window(provider, &model);
        config.tool_mode = Some(session_tool_mode(
            Some(state),
            Some(&provider.id),
            &model,
            lookup,
        ));
        catalog.insert(provider.id.clone(), config);
    }
    catalog
}

/// Hand this machine's spending to the server's book, when this installation
/// has one configured. Used by the headless host, which may never show a screen.
///
/// `connection` is the `[connection]` this process is running on: with no
/// server URL — or a direct-mode setup that names one only as a fallback —
/// there is nothing to hand over, and the local book stays the whole story.
pub(crate) async fn upload_pending_spend(
    connection_mode: &str,
    server_url: Option<&str>,
    auth_namespace: Option<&str>,
) -> blazer_common::ledger_upload::UploadOutcome {
    use blazer_common::ledger_upload::{self, UploadOutcome};
    // Only a process that runs in server mode has a book to hand over to: in
    // direct mode the server URL names a place this run never talks to.
    if connection_mode != "server" {
        return UploadOutcome::NoServer;
    }
    let Some(url) = server_url.map(str::trim).filter(|url| !url.is_empty()) else {
        return UploadOutcome::NoServer;
    };
    let Some(dir) = blazer_common::ledger::default_dir() else {
        return UploadOutcome::NoServer;
    };
    let token = token(auth_namespace);
    let outcome =
        ledger_upload::upload_pending(url, token.as_deref(), &dir, ledger_upload::BATCH).await;
    match &outcome {
        UploadOutcome::Uploaded { entries, .. } if *entries > 0 => {
            tracing::info!(
                target: "blazer::ledger",
                entries,
                "handed this machine's spending to the server"
            );
        }
        UploadOutcome::Failed { why, .. } => {
            tracing::warn!(target: "blazer::ledger", %why, "could not hand the spending over");
        }
        _ => {}
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Behind the tunnel, every request to the server has to identify itself to
    /// Cloudflare Access — the sync and login calls included, which is why the
    /// headers are on the client and not on one call site.
    #[test]
    fn the_server_http_client_carries_the_service_token() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        let (head_tx, head_rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("one request");
            let mut head = Vec::new();
            let mut chunk = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).expect("read the request");
                if read == 0 {
                    break;
                }
                head.extend_from_slice(&chunk[..read]);
            }
            let _ = head_tx.send(String::from_utf8_lossy(&head).to_string());
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}");
        });

        blazer_common::access::configure(blazer_common::access::AccessToken::new(
            "abc123.access",
            "s3cr3t",
        ));
        let client = http_client(Some("t0k"));
        let answered = block_on(async move {
            client
                .get(format!("{url}/api/backend"))
                .send()
                .await
                .map(|response| response.status().as_u16())
        })
        .expect("the request reached the fake server");
        assert_eq!(answered, 200);

        let head = head_rx.recv().expect("the request head");
        let lower = head.to_ascii_lowercase();
        assert!(
            lower.contains("cf-access-client-id: abc123.access"),
            "{head}"
        );
        assert!(lower.contains("cf-access-client-secret: s3cr3t"), "{head}");
        assert!(lower.contains("authorization: bearer t0k"), "{head}");

        blazer_common::access::configure(None);
    }

    fn state(json: serde_json::Value) -> ServerBackendStateView {
        serde_json::from_value(json).unwrap()
    }

    fn two_providers() -> ServerBackendStateView {
        state(serde_json::json!({
            "activeProviderId": "qwencloud",
            "activeProviderLabel": "Qwen",
            "activeModel": "qwen4-max-preview",
            "activeToolMode": "native",
            "providers": [
                {
                    "id": "qwencloud",
                    "label": "Qwen",
                    "provider": "openai",
                    "baseUrl": "https://qwen.example",
                    "activeModel": "qwen4-max-preview",
                    "models": ["qwen4-max-preview"],
                    "contextSize": 262144,
                    "modelContextSizes": {"qwen4-max-preview": 262144},
                    "modelOutputTokens": {"qwen4-max-preview": 32768},
                    "visionSupported": false
                },
                {
                    "id": "deepseek",
                    "label": "DeepSeek",
                    "provider": "openai",
                    "baseUrl": "https://deepseek.example",
                    "activeModel": "deepseek-v4.1-flash",
                    "models": ["deepseek-v4.1-flash"],
                    "contextSize": 1000000,
                    "modelContextSizes": {"deepseek-v4.1-flash": 1000000},
                    "modelOutputTokens": {"deepseek-v4.1-flash": 8192},
                    "visionSupported": true
                }
            ]
        }))
    }

    /// A request that names no pair is an error, not the server's active pair.
    ///
    /// The active provider is whatever session touched it last: on 03-12 that
    /// sent a `gpt-6.2-sol` turn to the local model, which answered as if it
    /// were sol.
    #[test]
    fn a_server_agent_without_a_named_pair_refuses_to_choose_one() {
        let state = two_providers();
        assert_eq!(pair(&state, None, None).unwrap_err(), PairError::NoPair);
        // What `blazer run --provider/--model` sends: both, untouched.
        assert_eq!(
            pair(&state, Some("deepseek"), Some("deepseek-v4.1-flash")).unwrap(),
            ("deepseek".to_string(), "deepseek-v4.1-flash".to_string())
        );
        // A bare model is completed only when exactly one provider announces it.
        assert_eq!(
            pair(&state, None, Some("deepseek-v4.1-flash")).unwrap(),
            ("deepseek".to_string(), "deepseek-v4.1-flash".to_string())
        );
        assert_eq!(
            pair(&state, None, Some("nadie-lo-tiene")).unwrap_err(),
            PairError::UnknownModel {
                model: "nadie-lo-tiene".into(),
                candidates: vec![],
            }
        );
    }

    #[test]
    fn a_provider_the_server_does_not_have_is_an_error_that_names_the_ones_it_does() {
        let state = two_providers();
        assert_eq!(
            pair(&state, Some("nadie"), None).unwrap_err(),
            PairError::UnknownProvider {
                provider_id: "nadie".into(),
                available: vec!["qwencloud".into(), "deepseek".into()],
            }
        );
    }

    #[test]
    fn the_relay_client_names_the_provider_it_routes_to() {
        let config = relay_client(
            "http://127.0.0.1:1",
            Some("t0k"),
            Some("deepseek"),
            "deepseek-v4.1-flash",
        )
        .unwrap();
        assert_eq!(config.api_key.as_deref(), Some("t0k"));
        assert_eq!(
            config.extra_body.as_ref().unwrap()["provider_id"],
            "deepseek"
        );
        assert_eq!(config.model_name.as_deref(), Some("deepseek-v4.1-flash"));
    }

    /// A conversation's turn names its session, so the server can keep it in
    /// the llama-server slot that holds its KV cache.
    #[test]
    fn a_conversations_relay_client_names_its_session() {
        let config = relay_client_for(
            "http://127.0.0.1:1",
            Some("t0k"),
            Some("local"),
            "inkling",
            Some("sess-7"),
            None,
        )
        .unwrap();
        let extra = config.extra_body.as_ref().expect("a body with the session");
        assert_eq!(extra["blazer_session_id"], "sess-7");
        assert_eq!(extra["blazer_call_kind"], "session");
        assert_eq!(extra["provider_id"], "local", "the provider still travels");
        assert!(
            extra.get("blazer_session_parent").is_none(),
            "a top-level conversation has no parent to name"
        );
    }

    /// A sub-agent's turn names the conversation it was launched from: the
    /// relay books the call, and it has none of this machine's session files.
    #[test]
    fn a_subagents_relay_client_names_the_conversation_that_launched_it() {
        let config = relay_client_for(
            "http://127.0.0.1:1",
            Some("t0k"),
            Some("local"),
            "inkling",
            Some("sub-1"),
            Some("parent-1"),
        )
        .unwrap();
        let extra = config.extra_body.as_ref().expect("a body with the session");
        assert_eq!(extra["blazer_session_id"], "sub-1");
        assert_eq!(extra["blazer_session_parent"], "parent-1");
    }

    /// A caller with no session (a child without one, an older path) sends what
    /// it always sent: the provider and nothing about slots.
    #[test]
    fn a_relay_client_without_a_session_says_nothing_about_slots() {
        let config = relay_client_for(
            "http://127.0.0.1:1",
            Some("t0k"),
            Some("local"),
            "inkling",
            None,
            None,
        )
        .unwrap();
        let extra = config
            .extra_body
            .as_ref()
            .expect("the provider is still named");
        assert!(extra.get("blazer_session_id").is_none());
        assert!(extra.get("blazer_call_kind").is_none());
        assert!(extra.get("blazer_session_parent").is_none());
    }

    #[test]
    fn a_child_catalog_entry_carries_the_providers_own_model_window_and_tool_protocol() {
        let state = two_providers();
        let mut asked: Vec<(String, String)> = Vec::new();
        let mut lookup = |provider_id: &str, model: &str| {
            asked.push((provider_id.to_string(), model.to_string()));
            Some(ToolMode::Native)
        };
        let catalog = child_catalog(&state, "http://127.0.0.1:1", Some("t0k"), &mut lookup);

        let deepseek = catalog
            .get("deepseek")
            .expect("the other provider is there");
        assert_eq!(
            deepseek.extra_body.as_ref().unwrap()["provider_id"],
            "deepseek"
        );
        assert_eq!(deepseek.model_name.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(deepseek.max_tokens, Some(8192));
        assert_eq!(deepseek.context_window_tokens, Some(1_000_000));
        // Not the active pair, so it had to be asked.
        assert_eq!(deepseek.tool_mode, Some(ToolMode::Native));
        assert!(asked
            .iter()
            .any(|(p, m)| p == "deepseek" && m == "deepseek-v4.1-flash"));
        // The active pair costs no round trip: the state already says.
        let qwen = catalog
            .get("qwencloud")
            .expect("the active provider is there");
        assert_eq!(qwen.tool_mode, Some(ToolMode::Native));
        assert!(!asked.iter().any(|(p, _)| p == "qwencloud"));
    }

    #[test]
    fn a_pair_nobody_can_describe_keeps_the_text_protocol() {
        let state = two_providers();
        let mut lookup = |_: &str, _: &str| None;
        assert_eq!(
            session_tool_mode(
                Some(&state),
                Some("deepseek"),
                "deepseek-v4.1-flash",
                &mut lookup
            ),
            ToolMode::Text
        );
        assert_eq!(
            session_tool_mode(
                Some(&state),
                Some("qwencloud"),
                "qwen4-max-preview",
                &mut lookup
            ),
            ToolMode::Native,
            "the server's own answer for its active pair is authoritative"
        );
        assert_eq!(
            session_tool_mode(None, None, "m", &mut lookup),
            ToolMode::Text
        );
    }

    /// A direct-mode run talks to no server, so there is nothing to hand over
    /// and no request is made: the local book is the whole story, as before.
    #[tokio::test]
    async fn a_direct_run_hands_nothing_over() {
        let outcome = upload_pending_spend("direct", Some("http://127.0.0.1:1"), Some("tui")).await;
        assert_eq!(
            outcome,
            blazer_common::ledger_upload::UploadOutcome::NoServer
        );
    }

    /// A server run with no URL configured has nothing to hand over either:
    /// the fallback address is not a place this process ever used.
    #[tokio::test]
    async fn a_server_run_without_an_address_hands_nothing_over() {
        let outcome = upload_pending_spend("server", None, Some("tui")).await;
        assert_eq!(
            outcome,
            blazer_common::ledger_upload::UploadOutcome::NoServer
        );
    }
}
