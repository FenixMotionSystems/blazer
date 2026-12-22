//! Test support shared by the relay format modules (`relay_anthropic`,
//! `relay_responses`): a fake upstream provider that speaks OpenAI Chat
//! Completions SSE, an `AppState` whose `fake` provider points at it, and the
//! pieces the credential tests need. Nothing here ever talks to a real
//! provider.

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::RwLock;

use crate::AppState;

/// A fake upstream provider: answers the i-th POST with `responses[i]` and
/// records every request body, so a test can read what the relay actually
/// sent upstream.
pub(crate) struct FakeUpstream {
    pub base_url: String,
    bodies: Arc<Mutex<Vec<String>>>,
    _task: tokio::task::JoinHandle<()>,
}

impl FakeUpstream {
    /// The JSON body of each POST the upstream received, in arrival order.
    pub(crate) fn bodies(&self) -> Vec<serde_json::Value> {
        self.bodies
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .map(|raw| serde_json::from_str(raw).unwrap_or(serde_json::Value::Null))
            .collect()
    }
}

/// Start a fake upstream. Each queued item is a COMPLETE raw HTTP response;
/// a POST beyond the queue gets a 500 that says so, and a non-POST probe gets
/// a 404, which is what the relay's own tests have always answered.
pub(crate) async fn spawn_upstream(responses: Vec<String>) -> FakeUpstream {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let addr = listener.local_addr().expect("the bound address");
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&bodies);
    let queue = Arc::new(Mutex::new(responses));
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let recorded = Arc::clone(&recorded);
            let queue = Arc::clone(&queue);
            tokio::spawn(async move {
                let Some((head, body)) = read_request(&mut socket).await else {
                    return;
                };
                if !head.starts_with("POST") {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                    let _ = socket.shutdown().await;
                    return;
                }
                recorded
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .push(String::from_utf8_lossy(&body).to_string());
                let response = {
                    let mut queue = queue.lock().unwrap_or_else(|poison| poison.into_inner());
                    if queue.is_empty() {
                        error_response(500, "{\"error\":\"no more queued responses\"}")
                    } else {
                        queue.remove(0)
                    }
                };
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    FakeUpstream {
        base_url: format!("http://{addr}"),
        bodies,
        _task: task,
    }
}

/// A 200 SSE response carrying `payload` (the `data:` frames themselves).
pub(crate) fn sse_response(payload: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{payload}"
    )
}

/// A non-200 response with a body, for a provider that refuses before
/// streaming.
pub(crate) fn error_response(status: u16, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Error\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{body}"
    )
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos + 4;
        }
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let length: usize = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(0);
    while buf.len() < head_end + length {
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let body = buf[head_end..(head_end + length).min(buf.len())].to_vec();
    Some((head, body))
}

/// A whole test server: an `AppState` whose only provider is `fake`, pointing
/// at `upstream`, plus an account whose API key and bearer token the tests
/// can present.
///
/// No process environment is touched: provider resolution runs off the
/// `Config` handed to the manager, so the person's own providers file cannot
/// answer a `fake` route, and nothing here ever writes one.
pub(crate) struct TestServer {
    pub state: Arc<AppState>,
    pub accounts: crate::api_auth::Accounts,
    pub api_key: String,
    pub bearer: String,
    _worktrees: tempfile::TempDir,
}

impl TestServer {
    /// Build the server around a running fake upstream. The provider is
    /// OpenAI-compatible — the format every local runtime speaks — and
    /// announces exactly one model, `fake-model`.
    pub(crate) async fn start(upstream_base_url: &str) -> Self {
        let worktrees = tempfile::tempdir().expect("a scratch dir");
        let dir = worktrees.path();

        let mut config = crate::config::Config::default();
        config.storage.worktrees_dir = dir.to_string_lossy().into_owned();
        config.storage.sessions_dir = dir.join("sessions").to_string_lossy().into_owned();
        config.backend.active_provider = Some("fake".into());
        config.providers.insert(
            "fake".into(),
            crate::config::LlmConfig {
                label: Some("Fake".into()),
                provider: "openai_compat".into(),
                base_url: upstream_base_url.to_string(),
                model_name: Some("fake-model".into()),
                models: vec!["fake-model".into()],
                // Native tool calling and vision, so the round-trip tests
                // exercise the tool and image paths instead of the text
                // protocol's.
                tool_mode: Some("native".into()),
                vision_supported: true,
                ..Default::default()
            },
        );
        let config = Arc::new(config);
        let backend = Arc::new(
            crate::backend::BackendManager::new_with_routes_path(
                &config,
                Some(dir.join("routes.json")),
            )
            .expect("a backend manager"),
        );

        let mut store = blazer_common::accounts::AccountStore::default();
        store
            .create_admin("admin", "longenoughpw")
            .expect("the admin account");
        let api_key = store.add_api_key("admin", "relay-formats-test").expect("an api key");
        let (bearer, _) = store.login("admin", "longenoughpw").expect("a login");
        let accounts: crate::api_auth::Accounts = Arc::new(RwLock::new(store));

        let state = Arc::new(AppState {
            config: config.clone(),
            backend,
            mcp_manager: Arc::new(RwLock::new(None)),
            project_mcp: Arc::new(Default::default()),
            github: Arc::new(RwLock::new(crate::github::GithubState::new(
                dir.join("github_accounts.json"),
            ))),
            coder_manager: Arc::new(crate::coder::CoderManager::new(
                dir.join("coder_jobs").join("index.json"),
            )),
            session_manager: Arc::new(crate::session_manager::SessionManager::new()),
            relay_turns: Arc::new(crate::relay::RelayTurns::new()),
            accounts: Arc::clone(&accounts),
            accounts_path: Arc::new(dir.join("accounts.json")),
            chatgpt_login: Default::default(),
            live_sinks: Default::default(),
            research_config: Arc::new(RwLock::new(crate::config::ResearchConfig::default())),
            search_tiers: Arc::new(RwLock::new(Default::default())),
            tools_web_config: Arc::new(RwLock::new(crate::config::ToolsWebConfig::default())),
            skills_enabled: Arc::new(RwLock::new(true)),
            coauthor: Arc::new(RwLock::new(true)),
            notify: Arc::new(RwLock::new(crate::notify_settings::NotifySettings::default())),
            events: Arc::new(crate::events::EventStore::open(dir.join("events.jsonl"))),
            pieces: Arc::new(crate::pieces::PieceRegistry::new()),
            remote: crate::remote::RemoteSessions::new(),
            push: crate::push::PushService::open(
                &config,
                Arc::new(RwLock::new(crate::notify_settings::NotifySettings::default())),
            ),
            login_limit: Default::default(),
            audio: Arc::new(crate::audio::AudioEar::new(
                crate::audio::AudioSettings::from_lookup(&|_| None),
            )),
        });

        Self {
            state,
            accounts,
            api_key,
            bearer,
            _worktrees: worktrees,
        }
    }
}
