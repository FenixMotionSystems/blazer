//! OAuth for remote MCP servers, driven against servers that live inside the
//! test: nothing here reaches a real service, opens a browser or writes the
//! person's `~/.blazer` (the test barrier points every path at the temp dir).
//!
//! What the tests hold the code to:
//!
//! * the access and refresh tokens are kept in the credential store
//!   (`auth.json`), where every other secret Blazer has already lives — not in
//!   `mcp.json`, not in a file of OAuth's own, never in an error;
//! * a login keeps its PKCE verifier and the state it will answer, so the
//!   answer can be exchanged later instead of the verifier being thrown away;
//! * the connection to a server that asks for a token carries it.

use crate::oauth;
use crate::types::McpServerConfig;
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

/// A server that describes itself as an authorization server (RFC 8414) and
/// takes the authorization code back at its token endpoint.
#[derive(Clone, Default)]
struct FakeAuth {
    /// What the token endpoint was asked for, in order.
    exchanges: Arc<Mutex<Vec<Value>>>,
}

async fn metadata(State(fake): State<(String, FakeAuth)>) -> Response {
    let (base, _) = fake;
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": ["S256"],
    }))
    .into_response()
}

/// The authorization server's side of the code exchange: what a real one would
/// check (the verifier, the client) and answer.
async fn token(
    State((base, fake)): State<(String, FakeAuth)>,
    body: String,
) -> Response {
    let form: HashMap<String, String> = body
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    fake.exchanges
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(json!(form));
    Json(json!({
        "access_token": "access-from-the-fake-server",
        "refresh_token": "refresh-from-the-fake-server",
        "expires_in": 3600,
        "token_type": "Bearer",
        "scope": "files:read",
        "iss": base,
    }))
    .into_response()
}

/// Starts a fake authorization server on a port the OS picks.
async fn spawn_auth_server() -> (String, FakeAuth) {
    let fake = FakeAuth::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("no local port");
    let base = format!(
        "http://{}",
        listener.local_addr().expect("no address")
    );
    let app = Router::new()
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/token", post(token))
        .with_state((base.clone(), fake.clone()));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (base, fake)
}

/// An MCP server that refuses anything without the bearer token it wants.
#[derive(Clone)]
struct FakeMcp {
    wanted: String,
    seen: Arc<Mutex<Vec<Option<String>>>>,
}

async fn mcp(
    State(fake): State<FakeMcp>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let sent = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    fake.seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(sent.clone());

    if sent.as_deref() != Some(fake.wanted.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            [(
                header::WWW_AUTHENTICATE,
                format!(
                    "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
                    fake.wanted
                ),
            )],
            "",
        )
            .into_response();
    }

    let id = body["id"].clone();
    let answer = match body["method"].as_str().unwrap_or("") {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": crate::PROTOCOL_VERSION,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "fake", "version": "1.0" },
            },
        }),
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" => json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [] } }),
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("no {other} here") },
        }),
    };
    Json(answer).into_response()
}

async fn spawn_private_mcp(token: &str) -> (String, FakeMcp) {
    let fake = FakeMcp {
        wanted: format!("Bearer {token}"),
        seen: Arc::default(),
    };
    let app = Router::new()
        .route("/mcp", post(mcp))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("no local port");
    let address = listener.local_addr().expect("no address").to_string();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}/mcp"), fake)
}

fn remote_config(name: &str, url: &str) -> McpServerConfig {
    McpServerConfig {
        name: name.to_string(),
        server_type: "http".to_string(),
        url: Some(url.to_string()),
        command: None,
        args: vec![],
        env: HashMap::new(),
        headers: HashMap::new(),
        bearer_token_env: None,
        tool_timeout_secs: None,
    }
}

fn unique(what: &str) -> String {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    format!("{what}-{}-{n}", std::process::id())
}

/// The credential store is one file for the whole process and its atomic write
/// uses one temporary name per process, so two tests saving at the same instant
/// can lose one of the two writes. The tests that write take turns.
static STORE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn store_lock() -> std::sync::MutexGuard<'static, ()> {
    STORE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

// ---------------------------------------------------------------------------
// Where a token is kept
// ---------------------------------------------------------------------------

/// The tokens go where every other secret goes: `auth.json`. The old store
/// (`~/.blazer/mcp-tokens/<server>.json`) is where the code used to write, and a
/// second file of secrets is a second file to protect.
#[test]
fn the_access_and_refresh_tokens_land_in_the_credential_store() {
    let _turns = store_lock();
    let server = unique("store");
    let token = oauth::McpToken {
        access_token: "an-access-token".to_string(),
        refresh_token: Some("a-refresh-token".to_string()),
        expires_at: Some(oauth::now() + 3600),
        server_name: server.clone(),
    };

    oauth::store_mcp_token(&token).expect("the token was not stored");

    let stored = oauth::get_mcp_token(&server).expect("the token was not read back");    assert_eq!(stored.access_token, "an-access-token");
    assert_eq!(stored.refresh_token.as_deref(), Some("a-refresh-token"));

    let auth_path =
        blazer_common::auth::auth_store_path().expect("the credential store has a path");
    let written = std::fs::read_to_string(&auth_path).expect("auth.json was not written");
    assert!(
        written.contains("an-access-token"),
        "the token is not in the credential store"
    );
    let old_store = blazer_core::blazer_dir().join("mcp-tokens");
    assert!(
        !old_store.exists(),
        "a token was written to {}, which is a second file of secrets",
        old_store.display()
    );

    // Printing a token is how a key ends up in a log.
    let printed = format!("{token:?}");
    assert!(
        !printed.contains("an-access-token") && !printed.contains("a-refresh-token"),
        "the debug of a token gives the token away: {printed}"
    );

    oauth::remove_mcp_token(&server).expect("the token was not removed");
    assert!(oauth::get_mcp_token(&server).is_none());
}

/// A token close to its expiry is not offered to a connection: the server would
/// answer 401 half way through a turn.
#[test]
fn a_token_past_its_expiry_is_not_offered() {
    let token = oauth::McpToken {
        access_token: "short".to_string(),
        refresh_token: None,
        expires_at: Some(oauth::now() + 5),
        server_name: unique("expiry"),
    };
    assert!(
        token.is_expired(60),
        "a token that dies in five seconds counts as gone"
    );
}

// ---------------------------------------------------------------------------
// What a login must not throw away
// ---------------------------------------------------------------------------

/// The verifier is the only thing that can exchange the code that comes back.
/// The old `initiate_auth` generated it, put the challenge in the URL and threw
/// the verifier away, so no login could ever be finished.
#[tokio::test]
async fn a_login_keeps_its_pkce_verifier_until_the_answer_comes_back() {
    let (auth_base, _) = spawn_auth_server().await;
    let server = unique("login");
    let redirect = "http://127.0.0.1:43210/callback";

    let start = oauth::begin_login(&server, &format!("{auth_base}/mcp"), redirect)
        .await
        .expect("the login did not start");

    let pending = oauth::take_pending(&start.state).expect("the login state was not kept");
    assert_eq!(pending.server_name, server);
    assert_eq!(pending.redirect_uri, redirect);
    assert_eq!(
        pending.verifier,
        start.verifier,
        "the verifier in the URL and the one on disk are not the same"
    );
    assert!(
        start.auth_url.contains(&oauth::pkce_challenge(&pending.verifier)),
        "the authorization url does not carry the challenge of the stored verifier: {}",
        start.auth_url
    );
    assert!(
        start.auth_url.contains(&format!("state={}", start.state)),
        "the authorization url does not carry the state: {}",
        start.auth_url
    );
    assert!(
        start.auth_url.contains("code_challenge_method=S256"),
        "the challenge is not the S256 one: {}",
        start.auth_url
    );

    // One answer, one exchange: the record is gone once it is taken.
    assert!(
        oauth::take_pending(&start.state).is_none(),
        "a state can be answered twice"
    );
}

// ---------------------------------------------------------------------------
// The connection
// ---------------------------------------------------------------------------

/// A server that asks for a token gets the one stored for it, without anyone
/// writing it into `mcp.json`.
#[tokio::test]
async fn a_private_server_is_reached_with_the_stored_token() {
    let token = "the-token-of-this-server";
    let (url, fake) = spawn_private_mcp(token).await;
    let name = unique("private");
    {
        let _turns = store_lock();
        oauth::store_mcp_token(&oauth::McpToken {
            access_token: token.to_string(),
            refresh_token: None,
            expires_at: Some(oauth::now() + 3600),
            server_name: name.clone(),
        })
        .expect("the token was not stored");
    }

    let configs = HashMap::from([(name.clone(), remote_config(&name, &url))]);
    let manager = crate::McpConnectionManager::new(configs);
    manager
        .connect(&name)
        .await
        .expect("a server with a stored token refused the connection");

    let seen = fake
        .seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(
        seen.first().cloned().flatten().as_deref(),
        Some(format!("Bearer {token}").as_str()),
        "the handshake did not carry the token"
    );
}
