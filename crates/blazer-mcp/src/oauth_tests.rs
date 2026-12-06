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
    routing::{any, get, post},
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
#[derive(Clone)]
struct FakeAuth {
    /// What the token endpoint was asked for, in order.
    exchanges: Arc<Mutex<Vec<Value>>>,
    /// Every path this server was asked for, so a test can see which address
    /// the client went to.
    asked: Arc<Mutex<Vec<String>>>,
    /// What the metadata says it can do for PKCE. The default is the only
    /// method Blazer speaks.
    challenge_methods: Vec<String>,
    /// Whether this server registers clients on its own (RFC 7591).
    registers_clients: bool,
    /// Whether the token endpoint refuses a refresh token, the way a server
    /// that revoked a login does.
    refuses_refresh: bool,
    /// The body of every registration request, in order.
    registrations: Arc<Mutex<Vec<Value>>>,
}

impl Default for FakeAuth {
    fn default() -> Self {
        Self {
            exchanges: Arc::default(),
            asked: Arc::default(),
            challenge_methods: vec!["S256".to_string()],
            registers_clients: true,
            refuses_refresh: false,
            registrations: Arc::default(),
        }
    }
}

impl FakeAuth {
    fn asked(&self) -> Vec<String> {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn registrations(&self) -> Vec<Value> {
        self.registrations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

async fn metadata(
    uri: axum::http::Uri,
    State((base, fake)): State<(String, FakeAuth)>,
) -> Response {
    fake.asked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(uri.path().to_string());
    let mut document = json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "response_types_supported": ["code"],
        "code_challenge_methods_supported": fake.challenge_methods,
    });
    if fake.registers_clients {
        document["registration_endpoint"] = json!(format!("{base}/register"));
    }
    Json(document).into_response()
}

/// Client registration (RFC 7591): the server issues the identifier, and what
/// the client asked for is what a test reads back.
async fn register(State((base, fake)): State<(String, FakeAuth)>, Json(body): Json<Value>) -> Response {
    let _ = base;
    fake.registrations
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(body);
    Json(json!({
        "client_id": "client-from-the-fake-server",
        "client_secret": "a-secret-the-fake-server-issued",
        "token_endpoint_auth_method": "client_secret_post",
    }))
    .into_response()
}

/// The authorization server's side of the code exchange: what a real one would
/// check (the verifier, the client) and answer.
async fn token(    State((base, fake)): State<(String, FakeAuth)>,
    body: String,
) -> Response {
    let form: HashMap<String, String> = body
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (decode(name), decode(value)))
        .collect();
    fake.exchanges
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(json!(form.clone()));
    if fake.refuses_refresh && form.get("grant_type").map(String::as_str) == Some("refresh_token") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_grant",
                "error_description": "the refresh token was revoked",
            })),
        )
            .into_response();
    }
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
    spawn_auth_server_with(FakeAuth::default()).await
}

/// The same, announcing only the plain code challenge: a server Blazer cannot
/// run a login against.
async fn spawn_auth_server_without_s256() -> (String, FakeAuth) {
    spawn_auth_server_with(FakeAuth {
        challenge_methods: vec!["plain".to_string()],
        ..FakeAuth::default()
    })
    .await
}

/// The same, with a token endpoint that refuses to renew anything: a login the
/// server has revoked.
async fn spawn_auth_server_refusing_refresh() -> (String, FakeAuth) {
    spawn_auth_server_with(FakeAuth {
        refuses_refresh: true,
        ..FakeAuth::default()
    })
    .await
}

async fn spawn_auth_server_with(fake: FakeAuth) -> (String, FakeAuth) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("no local port");
    let base = format!(
        "http://{}",
        listener.local_addr().expect("no address")
    );
    let app = Router::new()
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/register", post(register))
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
        trust_read_only_hints: false,
        oauth: None,
    }
}

/// The `application/x-www-form-urlencoded` body reqwest sends, read back the way
/// a server reads it.
fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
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

    let start = oauth::begin_login(&server, &format!("{auth_base}/mcp"), redirect, None)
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

// ---------------------------------------------------------------------------
// Discovery: who authorizes this server
// ---------------------------------------------------------------------------

/// Where a resource publishes its document, for the three shapes a real server
/// can have.
#[derive(Clone, Copy, PartialEq)]
enum Publishes {
    /// `/.well-known/oauth-protected-resource/mcp`, which is what RFC 9728 asks
    /// of a resource that lives under a path.
    UnderThePath,
    /// `/.well-known/oauth-protected-resource` at the root.
    AtTheRoot,
    /// Nowhere: the only way to learn is the challenge of a 401.
    OnlyInTheChallenge,
}

/// A server that is a resource: it publishes where its authorization server is.
#[derive(Clone)]
struct FakeResource {
    /// Every path this server was asked for, in order, so a test can read what
    /// was tried and where.
    asked: Arc<Mutex<Vec<String>>>,
}

/// Starts a resource server that publishes a document naming
/// `authorization_servers`, in the shape `publishes` says, and returns its MCP
/// url plus the fake.
async fn spawn_resource(
    authorization_servers: &[String],
    publishes: Publishes,
) -> (String, FakeResource) {
    let fake = FakeResource {
        asked: Arc::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("no local port");
    let base = format!("http://{}", listener.local_addr().expect("no address"));
    let doc = json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": authorization_servers,
        "scopes_supported": ["files:read", "files:write"],
    });
    let state = (base.clone(), fake.clone(), doc);

    let mut app: Router<ResourceState> = Router::new();
    match publishes {
        Publishes::UnderThePath => {
            app = app.route(
                "/.well-known/oauth-protected-resource/mcp",
                get(published_document),
            );
        }
        Publishes::AtTheRoot => {
            app = app.route(
                "/.well-known/oauth-protected-resource",
                get(published_document),
            );
        }
        Publishes::OnlyInTheChallenge => {
            // The document lives somewhere the well-known addresses cannot
            // reach, so the only way to it is what the 401 says.
            app = app.route("/where-the-document-is", get(published_document));
        }
    }
    app = match publishes {
        Publishes::OnlyInTheChallenge => app.route("/mcp", any(wants_a_token)),
        _ => app.route("/mcp", any(not_here)),
    };
    // Anything else is asked for and not there, which is what a test reads to
    // know which addresses were tried.
    let app = app.fallback(missing).with_state(state);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("{base}/mcp"), fake)
}

/// The three things a fake resource can answer with. The state carries the
/// document because it names the port, which is only known once bound.
type ResourceState = (String, FakeResource, Value);

async fn published_document(
    uri: axum::http::Uri,
    State((_, fake, doc)): State<ResourceState>,
) -> Response {
    fake.asked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(uri.path().to_string());
    Json(doc).into_response()
}

async fn not_here(uri: axum::http::Uri, State((_, fake, _)): State<ResourceState>) -> Response {
    fake.asked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(uri.path().to_string());
    StatusCode::NOT_FOUND.into_response()
}

/// Everything this resource does not serve: recorded, so a test can read which
/// addresses were tried, and answered 404 like any server would.
async fn missing(
    uri: axum::http::Uri,
    State((_, fake, _)): State<ResourceState>,
) -> Response {
    fake.asked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(uri.path().to_string());
    StatusCode::NOT_FOUND.into_response()
}

/// A resource that answers 401 with the address of its document, which is the
/// other place RFC 9728 says a client can read it.
async fn wants_a_token(
    uri: axum::http::Uri,
    State((base, fake, _)): State<ResourceState>,
) -> Response {
    fake.asked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(uri.path().to_string());
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            format!("Bearer resource_metadata=\"{base}/where-the-document-is\""),
        )],
        "",
    )
        .into_response()
}

/// RFC 9728 first: the resource says which authorization server to talk to, and
/// that one is asked for its endpoints (RFC 8414). Asking the resource itself
/// for authorization metadata is the old guess, and a server whose authorization
/// server lives somewhere else cannot answer it.
#[tokio::test]
async fn the_resource_says_which_authorization_server_to_ask() {
    let (auth_base, auth) = spawn_auth_server().await;
    let (mcp_url, resource) = spawn_resource(&[auth_base.clone()], Publishes::UnderThePath).await;
    let server = unique("discovered");

    let start = oauth::begin_login(&server, &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .expect("the login did not start");
    let pending = oauth::take_pending(&start.state).expect("the login state was not kept");

    assert!(
        pending.authorization_endpoint.starts_with(&auth_base),
        "the authorization endpoint is not the one the resource named: {}",
        pending.authorization_endpoint
    );
    assert!(pending.token_endpoint.starts_with(&auth_base));
    assert_eq!(
        pending.resource, mcp_url,
        "the code was not asked for the resource the document names"
    );
    assert_eq!(
        resource
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .first()
            .map(String::as_str),
        Some("/.well-known/oauth-protected-resource/mcp"),
        "a resource under /mcp publishes its document under its path"
    );
    assert!(
        auth.asked()
            .contains(&"/.well-known/oauth-authorization-server".to_string()),
        "the authorization server was never asked for its metadata: {:?}",
        auth.asked()
    );
    assert!(
        start.auth_url.contains("scope=files%3Aread%20files%3Awrite"),
        "the scopes the resource publishes do not reach the authorization url: {}",
        start.auth_url
    );
}

/// A server that publishes its document only at the root is still found: the
/// path-inserted address is tried first and the root is the fallback.
#[tokio::test]
async fn a_document_at_the_root_is_found_after_the_path_one() {
    let (auth_base, _) = spawn_auth_server().await;
    let (mcp_url, resource) = spawn_resource(&[auth_base.clone()], Publishes::AtTheRoot).await;

    let start = oauth::begin_login(&unique("root"), &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .expect("the login did not start");
    let pending = oauth::take_pending(&start.state).expect("the login state was not kept");
    assert!(pending.authorization_endpoint.starts_with(&auth_base));

    let asked = resource
        .asked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(
        asked,
        vec![
            "/.well-known/oauth-protected-resource/mcp".to_string(),
            "/.well-known/oauth-protected-resource".to_string(),
        ],
        "the two addresses a resource can publish at were not tried in order"
    );
}

/// The third place a document can be read: the `resource_metadata` of the 401 a
/// server answers when it wants a token. Some servers only say it there.
#[tokio::test]
async fn the_document_is_also_read_from_the_401_challenge() {
    let (auth_base, _) = spawn_auth_server().await;
    let (mcp_url, _) = spawn_resource(&[auth_base.clone()], Publishes::OnlyInTheChallenge).await;

    let start = oauth::begin_login(&unique("challenge"), &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .expect("the login did not start");
    let pending = oauth::take_pending(&start.state).expect("the login state was not kept");
    assert!(
        pending.authorization_endpoint.starts_with(&auth_base),
        "the challenge did not lead to the authorization server"
    );
}

/// PKCE with S256 is the only challenge Blazer can produce. A server that lists
/// its methods and does not have it would take the login and refuse the code
/// later; saying so before the browser opens is cheaper.
#[tokio::test]
async fn a_server_that_cannot_do_s256_is_refused_before_the_browser_opens() {
    let (auth_base, _) = spawn_auth_server_without_s256().await;
    let (mcp_url, _) = spawn_resource(&[auth_base], Publishes::AtTheRoot).await;

    let error = oauth::begin_login(&unique("plain"), &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .err()
        .expect("a server without S256 was accepted");
    assert!(
        error.to_string().contains("S256"),
        "the error does not say what is missing: {error}"
    );
}

// ---------------------------------------------------------------------------
// Who is the client: dynamic registration (RFC 7591)
// ---------------------------------------------------------------------------

/// A server that offers registration issues the identifier: what the client
/// sends is its name, the address it comes back to and that it holds no secret.
/// The identifier it gets is the one it uses from then on, which is why the
/// fixed `claurst` of the first draft could never work.
#[tokio::test]
async fn the_server_issues_the_client_id_and_the_login_uses_it() {
    let (auth_base, auth) = spawn_auth_server().await;
    let (mcp_url, _) = spawn_resource(&[auth_base.clone()], Publishes::UnderThePath).await;

    let start = oauth::begin_login(
        &unique("registered"),
        &mcp_url,
        "http://127.0.0.1:9/callback",
        None,
    )
    .await
    .expect("the login did not start");

    let registrations = auth.registrations();
    assert_eq!(registrations.len(), 1, "the client was not registered once");
    assert_eq!(registrations[0]["client_name"], "Blazer");
    assert_eq!(
        registrations[0]["redirect_uris"][0], "http://127.0.0.1:9/callback",
        "the address the person comes back to was not the one registered"
    );
    assert_eq!(
        registrations[0]["token_endpoint_auth_method"], "none",
        "a client that cannot keep a secret has to say so"
    );

    let pending = oauth::take_pending(&start.state).expect("the login state was not kept");
    assert_eq!(pending.client_id, "client-from-the-fake-server");
    assert!(
        start
            .auth_url
            .contains("client_id=client-from-the-fake-server"),
        "the authorization url does not carry the id the server issued: {}",
        start.auth_url
    );
    assert!(
        !start.auth_url.contains("claurst"),
        "the fixed client id is still in the url: {}",
        start.auth_url
    );
}

/// Registering once is enough: a client that registered before is the same
/// client the next time, and a server does not have to be asked again.
#[tokio::test]
async fn a_registered_client_is_used_again_instead_of_registering_twice() {
    let (auth_base, auth) = spawn_auth_server().await;
    let (mcp_url, _) = spawn_resource(&[auth_base.clone()], Publishes::UnderThePath).await;
    let server = unique("reused");

    oauth::begin_login(&server, &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .expect("the first login did not start");
    let start = oauth::begin_login(&server, &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .expect("the second login did not start");

    assert_eq!(
        auth.registrations().len(),
        1,
        "the server was asked to register the client again"
    );
    let pending = oauth::take_pending(&start.state).expect("the login state was not kept");
    assert_eq!(pending.client_id, "client-from-the-fake-server");
}

/// A server that registers nobody: the identifier has to come from the
/// configuration, and the secret with it.
#[tokio::test]
async fn without_registration_the_client_id_comes_from_the_configuration() {
    let (auth_base, auth) = spawn_auth_server_with(FakeAuth {
        registers_clients: false,
        ..FakeAuth::default()
    })
    .await;
    let (mcp_url, _) = spawn_resource(&[auth_base], Publishes::AtTheRoot).await;
    let configured = crate::types::OAuthClientConfig {
        client_id: Some("client-from-mcp-json".to_string()),
        client_secret: Some("secret-from-mcp-json".to_string()),
        scopes: None,
    };

    let start = oauth::begin_login(
        &unique("configured"),
        &mcp_url,
        "http://127.0.0.1:9/callback",
        Some(&configured),
    )
    .await
    .expect("the login did not start");

    let pending = oauth::take_pending(&start.state).expect("the login state was not kept");
    assert_eq!(pending.client_id, "client-from-mcp-json");
    assert_eq!(
        pending.client_secret.as_deref(),
        Some("secret-from-mcp-json")
    );
    assert!(
        start.auth_url.contains("client_id=client-from-mcp-json"),
        "the configured id did not reach the url: {}",
        start.auth_url
    );
    assert!(auth.registrations().is_empty(), "nobody was to be registered");
    assert!(
        !start.auth_url.contains("secret-from-mcp-json"),
        "the client secret reached a url the browser shows: {}",
        start.auth_url
    );
}

/// Neither registered nor configured: say which key of `mcp.json` is missing
/// instead of sending a login that the server will refuse.
#[tokio::test]
async fn a_server_that_registers_nobody_and_no_configured_id_says_what_is_missing() {
    let (auth_base, _) = spawn_auth_server_with(FakeAuth {
        registers_clients: false,
        ..FakeAuth::default()
    })
    .await;
    let (mcp_url, _) = spawn_resource(&[auth_base], Publishes::AtTheRoot).await;

    let error = oauth::begin_login(&unique("nobody"), &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .err()
        .expect("a login without a client was started");
    let message = error.to_string();
    assert!(
        message.contains("oauth") && message.contains("clientId"),
        "the error does not say what to write in mcp.json: {message}"
    );
}

/// The block that marks a server as one that logs in: `"oauth": {}` is enough
/// when the server registers clients itself, and it carries the identifier when
/// it does not. Both spellings of each key are accepted, because hand-written
/// files use both.
#[test]
fn the_oauth_block_of_mcp_json_is_read_in_every_shape_it_is_written() {
    let empty: McpServerConfig =
        serde_json::from_str(r#"{"type":"http","url":"https://mcp.example.com/mcp","oauth":{}}"#)
            .expect("an empty oauth block does not parse");
    assert!(
        empty.oauth.is_some(),
        "a server that says it has oauth was left without it"
    );

    let written: McpServerConfig = serde_json::from_str(
        r#"{"type":"http","url":"https://mcp.example.com/mcp",
            "oauth":{"clientId":"abc","client_secret":"s3cret","scopes":["files:read"]}}"#,
    )
    .expect("an oauth block with a client does not parse");
    let oauth = written.oauth.clone().expect("the block was dropped");
    assert_eq!(oauth.client_id.as_deref(), Some("abc"));
    assert_eq!(oauth.client_secret.as_deref(), Some("s3cret"));
    assert_eq!(oauth.scopes, Some(vec!["files:read".to_string()]));

    let none: McpServerConfig = serde_json::from_str(r#"{"command":"kicad-mcp"}"#)
        .expect("a local server does not parse");
    assert!(none.oauth.is_none());

    // A client secret printed anywhere is a secret given away.
    assert!(
        !format!("{written:?}").contains("s3cret"),
        "the debug of a config prints the client secret"
    );
}

// ---------------------------------------------------------------------------
// The whole flow: the code comes back, the token is kept, and it renews itself
// ---------------------------------------------------------------------------

/// From `begin_login` to a token on disk: the code the person comes back with
/// is exchanged under the verifier that was kept, for the client and the
/// resource the login was started with.
#[tokio::test]
async fn the_whole_login_ends_with_a_token_in_the_credential_store() {
    let _turns = store_lock();
    let (auth_base, auth) = spawn_auth_server().await;
    let (mcp_url, _) = spawn_resource(&[auth_base.clone()], Publishes::UnderThePath).await;
    let server = unique("whole");

    let start = oauth::begin_login(&server, &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .expect("the login did not start");
    let token = oauth::finish_login(&start.state, "the-code-the-server-gave")
        .await
        .expect("the code was not exchanged");

    assert_eq!(token.access_token, "access-from-the-fake-server");
    assert_eq!(
        token.refresh_token.as_deref(),
        Some("refresh-from-the-fake-server"),
        "the refresh token the server issued was thrown away"
    );
    let stored = oauth::get_mcp_token(&server).expect("the token did not reach the store");
    assert_eq!(stored.access_token, "access-from-the-fake-server");
    assert!(stored.expires_at.is_some(), "the expiry was lost");

    let exchanges = auth
        .exchanges
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(exchanges.len(), 1, "the code was exchanged once");
    let form = &exchanges[0];
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "the-code-the-server-gave");
    assert_eq!(
        form["code_verifier"], start.verifier,
        "the verifier that was kept is not the one the challenge was made from"
    );
    assert_eq!(form["client_id"], "client-from-the-fake-server");
    assert_eq!(form["redirect_uri"], "http://127.0.0.1:9/callback");
    assert_eq!(
        form["resource"], mcp_url,
        "the token was not asked for this server's audience"
    );
}

/// The answer to a state nobody started is refused, and says what to do. The
/// verifier is the only thing that can redeem a code, so an answer that arrives
/// without a login behind it is not worth guessing at.
#[tokio::test]
async fn an_answer_to_a_state_nobody_started_is_refused() {
    let error = oauth::finish_login("a-state-nobody-minted", "a-code")
        .await
        .err()
        .expect("an unknown state was answered");
    assert!(
        error.to_string().contains("start it again"),
        "the error does not say what to do: {error}"
    );
}

/// A token past its expiry is renewed with the refresh token, without a person
/// in front of it and without touching `mcp.json`.
#[tokio::test]
async fn an_expired_token_is_renewed_with_its_refresh_token() {
    let _turns = store_lock();
    let (auth_base, auth) = spawn_auth_server().await;
    let server = unique("refreshed");
    oauth::store_mcp_token(&oauth::McpToken {
        access_token: "the-old-access".to_string(),
        refresh_token: Some("the-old-refresh".to_string()),
        expires_at: Some(oauth::now() - 5),
        server_name: server.clone(),
    })
    .expect("the old token was not stored");
    oauth::store_client(
        &server,
        &oauth::ClientRegistration {
            client_id: "client-from-the-fake-server".to_string(),
            client_secret: None,
            authorization_endpoint: format!("{auth_base}/authorize"),
            token_endpoint: format!("{auth_base}/token"),
            // A client written by hand, as a file from before the way back was
            // part of the registration; renewing a token does not need one.
            redirect_uri: None,
        },
    )
    .expect("the client was not stored");

    let token = oauth::access_token(&server)
        .await
        .expect("the token could not be read")
        .expect("a token with a refresh token was not renewed");
    assert_eq!(token, "access-from-the-fake-server");

    let exchanges = auth
        .exchanges
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(exchanges.len(), 1, "nothing was refreshed");
    assert_eq!(exchanges[0]["grant_type"], "refresh_token");
    assert_eq!(exchanges[0]["refresh_token"], "the-old-refresh");
    assert_eq!(exchanges[0]["client_id"], "client-from-the-fake-server");

    let stored = oauth::get_mcp_token(&server).expect("the new token was not stored");
    assert_eq!(stored.access_token, "access-from-the-fake-server");
    assert!(
        !stored.is_expired(60),
        "the token that was just renewed counts as expired"
    );
}

/// A server that refuses the refresh token has revoked the login: keeping the
/// dead token would mean one 401 per turn and no hint of why.
#[tokio::test]
async fn a_refused_refresh_forgets_the_dead_token() {
    let _turns = store_lock();
    let (auth_base, refused) = spawn_auth_server_refusing_refresh().await;
    let server = unique("revoked");
    oauth::store_mcp_token(&oauth::McpToken {
        access_token: "the-old-access".to_string(),
        refresh_token: Some("a-revoked-refresh".to_string()),
        expires_at: Some(oauth::now() - 5),
        server_name: server.clone(),
    })
    .expect("the old token was not stored");
    oauth::store_client(
        &server,
        &oauth::ClientRegistration {
            client_id: "client-from-the-fake-server".to_string(),
            client_secret: None,
            authorization_endpoint: format!("{auth_base}/authorize"),
            token_endpoint: format!("{auth_base}/token"),
            // A client written by hand, as a file from before the way back was
            // part of the registration; renewing a token does not need one.
            redirect_uri: None,
        },
    )
    .expect("the client was not stored");

    let token = oauth::access_token(&server)
        .await
        .expect("a refused refresh is not an error to shout about");
    assert!(token.is_none(), "a revoked token was handed out");
    assert!(
        oauth::get_mcp_token(&server).is_none(),
        "the dead token is still in the store"
    );
    let _ = refused;
}

/// A token that is still good is not renewed: every refresh is a round trip,
/// and one per turn for a token that lives an hour is noise.
#[tokio::test]
async fn a_good_token_is_handed_out_without_asking_anybody() {
    let _turns = store_lock();
    let (auth_base, auth) = spawn_auth_server().await;
    let server = unique("good");
    oauth::store_mcp_token(&oauth::McpToken {
        access_token: "still-good".to_string(),
        refresh_token: Some("a-refresh".to_string()),
        expires_at: Some(oauth::now() + 3600),
        server_name: server.clone(),
    })
    .expect("the token was not stored");
    let _ = auth_base;

    assert_eq!(
        oauth::access_token(&server).await.expect("the store"),
        Some("still-good".to_string())
    );
    assert!(
        auth.exchanges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty(),
        "a token that was still good was renewed anyway"
    );
}

// ---------------------------------------------------------------------------
// The way back: a loopback address for the TUI
// ---------------------------------------------------------------------------

/// In the TUI the browser comes back to a port of this machine, as it always
/// did for the ChatGPT login. What the authorization server sends back is a
/// code and the state it was asked under, and only that pair is worth an
/// exchange.
#[tokio::test]
async fn the_loopback_callback_answers_with_the_code_and_the_state() {
    let loopback = oauth::loopback().await.expect("no loopback listener");
    let redirect = loopback.redirect_uri.clone();
    assert!(
        redirect.starts_with("http://127.0.0.1:"),
        "the redirect is not a loopback address: {redirect}"
    );

    let answering = tokio::spawn(async move {
        oauth::wait_for_callback(loopback.listener, std::time::Duration::from_secs(5)).await
    });
    let page = reqwest::get(format!("{redirect}?code=the-code&state=the-state"))
        .await
        .expect("the loopback listener did not answer");
    let body = page.text().await.unwrap_or_default();
    let (code, state) = answering
        .await
        .expect("the listener task died")
        .expect("the callback was not read");

    assert_eq!(code, "the-code");
    assert_eq!(state, "the-state");
    assert!(
        body.contains("Conectado") && body.contains("Connected"),
        "the page a person sees is not in both languages: {body}"
    );
}

/// A server that refuses the login says so in the callback, and that is not a
/// code: it is an error to show, not to exchange.
#[tokio::test]
async fn a_callback_that_carries_an_error_is_refused_and_says_why() {
    let loopback = oauth::loopback().await.expect("no loopback listener");
    let redirect = loopback.redirect_uri.clone();
    let answering = tokio::spawn(async move {
        oauth::wait_for_callback(loopback.listener, std::time::Duration::from_secs(5)).await
    });
    let page = reqwest::get(format!(
        "{redirect}?error=access_denied&error_description=the+person+said+no&state=x"
    ))
    .await
    .expect("the loopback listener did not answer");
    let body = page.text().await.unwrap_or_default();

    let error = answering
        .await
        .expect("the listener task died")
        .err()
        .expect("an error callback was taken as a code");
    let message = error.to_string();
    assert!(
        message.contains("access_denied"),
        "the error does not name what the server said: {message}"
    );
    assert!(
        body.contains("Conectado") || body.contains("Could not") || body.contains("No se pudo"),
        "the page does not tell the person what happened: {body}"
    );
}

// ---------------------------------------------------------------------------
// A connector that asks the person to sign in
// ---------------------------------------------------------------------------

/// An MCP server that answers only with its token and publishes where its
/// authorization server lives, the way the remote connectors Blazer aims at do.
/// It keeps what it was sent, so a test can see which token arrived and whether
/// a refused door was hammered.
#[derive(Clone)]
struct FakeLoginMcp {
    /// The authorization server it names in its resource document.
    auth_base: String,
    /// Its own origin, once the operating system has given it a port.
    base: Arc<Mutex<String>>,
    /// Every bearer it was sent, in order.
    seen: Arc<Mutex<Vec<Option<String>>>>,
    /// Every request, as `POST <method>`, in order.
    asked: Arc<Mutex<Vec<String>>>,
    /// The tokens that open it. Empty until a login has minted one.
    accepted: Arc<Mutex<Vec<String>>>,
    /// Tool calls that answer 401 even with a good token, as one whose token was
    /// revoked under a live connection does.
    reject_calls: Arc<Mutex<usize>>,
}

impl FakeLoginMcp {
    fn accepts(&self, token: &str) {
        self.accepted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(token.to_string());
    }

    fn asks(&self, what: &str) -> usize {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|asked| asked.as_str() == what)
            .count()
    }
}

/// The resource document (RFC 9728): who authorizes this server.
async fn login_mcp_document(State(fake): State<FakeLoginMcp>) -> Response {
    Json(json!({ "authorization_servers": [fake.auth_base] })).into_response()
}

/// The MCP endpoint: 401 without the token it takes, and the JSON-RPC answers
/// otherwise.
async fn login_mcp(
    State(fake): State<FakeLoginMcp>,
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
    let method = body["method"].as_str().unwrap_or("").to_string();
    fake.asked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(format!("POST {method}"));

    let good = sent.as_deref().is_some_and(|bearer| {
        fake.accepted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|token| token == bearer)
    });
    if !good {
        let base = fake
            .base
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        return (
            StatusCode::UNAUTHORIZED,
            [(
                header::WWW_AUTHENTICATE,
                format!(
                    "Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\""
                ),
            )],
            "",
        )
            .into_response();
    }

    let id = body["id"].clone();
    let answer = match method.as_str() {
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
        "tools/call" => {
            let mut reject = fake
                .reject_calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *reject > 0 {
                *reject -= 1;
                return (StatusCode::UNAUTHORIZED, "").into_response();
            }
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "content": [{ "type": "text", "text": "read ok" }] },
            })
        }
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("no {other} here") },
        }),
    };
    Json(answer).into_response()
}

async fn spawn_login_mcp(auth_base: &str) -> (String, FakeLoginMcp) {
    let fake = FakeLoginMcp {
        auth_base: auth_base.to_string(),
        base: Arc::default(),
        seen: Arc::default(),
        asked: Arc::default(),
        accepted: Arc::default(),
        reject_calls: Arc::default(),
    };
    let app = Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(login_mcp_document),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(login_mcp_document),
        )
        .route("/mcp", post(login_mcp))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("no local port");
    let address = listener.local_addr().expect("no address").to_string();
    *fake
        .base
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = format!("http://{address}");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}/mcp"), fake)
}

/// Where the switches live for a test: the manager reads them on every call, so
/// a connector that must be called needs its own file with the name on.
fn switched_on_for(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let mut config = blazer_common::connectors::ConnectorsConfig::default();
    config.set_mcp_enabled(name, true);
    let dir = tempfile::TempDir::new().expect("a test can have a directory of its own");
    let path = dir.path().join("connectors.json");
    config
        .save_to(&path)
        .expect("a test can write its switches");
    (dir, path)
}

async fn next_event(
    events: &mut tokio::sync::broadcast::Receiver<crate::McpEvent>,
) -> crate::McpEvent {
    tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .expect("no event came")
        .expect("the event channel closed")
}

/// A remote connector that answers 401 is not one that crashed: it is waiting
/// for the person. The surface is told once, and nothing keeps knocking while
/// nobody signs in.
#[tokio::test]
async fn a_401_says_the_person_has_to_sign_in_and_stops_asking() {
    let (auth_base, _auth) = spawn_auth_server().await;
    let (url, fake) = spawn_login_mcp(&auth_base).await;
    let name = unique("sign-in");
    let configs = HashMap::from([(name.clone(), remote_config(&name, &url))]);
    let manager = crate::McpConnectionManager::new(configs);
    let mut events = manager.subscribe();

    manager.connect_all().await.expect("connect_all");

    assert_eq!(
        next_event(&mut events).await,
        crate::McpEvent::AuthRequired {
            server: name.clone()
        }
    );
    assert!(
        matches!(
            manager.server_status(&name),
            Some(crate::McpServerStatus::Dead { .. })
        ),
        "a server waiting for a sign-in is retried as if it were down: {:?}",
        manager.server_status(&name)
    );

    // One attempt, then quiet: a 401 does not get better by asking again.
    assert_eq!(fake.asks("POST initialize"), 1, "the handshake was tried twice");
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    assert_eq!(
        fake.asks("POST initialize"),
        1,
        "a connector that wants a sign-in was retried on its own"
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), events.recv())
            .await
            .is_err(),
        "the surface was told again and again"
    );
}

/// The login a 401 started ends with the connector connected again, and the
/// surface hears it: that is what lets the TUI carry on by itself when the
/// browser comes back.
#[tokio::test]
async fn a_login_ends_with_the_connector_back_and_the_event_that_says_so() {
    let _turns = store_lock();
    let (auth_base, _auth) = spawn_auth_server().await;
    let (url, fake) = spawn_login_mcp(&auth_base).await;
    let name = unique("sign-in-ok");
    let configs = HashMap::from([(name.clone(), remote_config(&name, &url))]);
    let manager = crate::McpConnectionManager::new(configs);
    let mut events = manager.subscribe();
    manager.connect_all().await.expect("connect_all");
    assert_eq!(
        next_event(&mut events).await,
        crate::McpEvent::AuthRequired {
            server: name.clone()
        }
    );

    let start = manager
        .start_login(&name, "http://127.0.0.1:9/callback")
        .await
        .expect("the login did not start");
    // The browser came back and the authorization server minted the token this
    // connector accepts.
    fake.accepts("Bearer access-from-the-fake-server");
    let signed_in = manager
        .finish_login("the-code-the-server-gave", &start.state)
        .await
        .expect("the code was not exchanged");
    assert_eq!(signed_in, name);
    assert!(
        matches!(
            manager.server_status(&name),
            Some(crate::McpServerStatus::Connected { .. })
        ),
        "the connector was not connected after the login: {:?}",
        manager.server_status(&name)
    );
    assert_eq!(
        next_event(&mut events).await,
        crate::McpEvent::Authenticated {
            server: name.clone()
        }
    );
    // And the screen has nothing left to offer: the login that worked is the
    // end of the sign-in, not one more thing waiting beside it.
    assert!(
        matches!(
            manager.oauth_state(&name),
            oauth::McpAuthState::Authenticated { .. }
        ),
        "a login that worked left the connector asking to sign in: {:?}",
        manager.oauth_state(&name)
    );
    assert!(
        manager.sign_in_servers().is_empty(),
        "the connector is still waiting after its login: {:?}",
        manager.sign_in_servers()
    );
    let seen: Vec<String> = fake
        .seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .flatten()
        .cloned()
        .collect();
    assert!(
        seen.iter()
            .any(|bearer| bearer == "Bearer access-from-the-fake-server"),
        "the handshake after the login did not carry the token it minted: {seen:?}"
    );
}

/// A token the server rejects in the middle of a session — revoked, or dead
/// before its written expiry — is renewed once and the call tried again on the
/// new one, with nobody in front of the screen.
#[tokio::test]
async fn a_call_refused_with_401_renews_once_and_retries() {
    use blazer_core::agent::McpToolExecutor;

    let _turns = store_lock();
    let (auth_base, auth) = spawn_auth_server().await;
    let (url, fake) = spawn_login_mcp(&auth_base).await;
    let name = unique("renewed-call");
    fake.accepts("Bearer the-old-access");
    fake.accepts("Bearer access-from-the-fake-server");
    *fake
        .reject_calls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = 1;
    oauth::store_mcp_token(&oauth::McpToken {
        access_token: "the-old-access".to_string(),
        refresh_token: Some("the-old-refresh".to_string()),
        expires_at: Some(oauth::now() + 3600),
        server_name: name.clone(),
    })
    .expect("the old token was not stored");
    oauth::store_client(
        &name,
        &oauth::ClientRegistration {
            client_id: "client-from-the-fake-server".to_string(),
            client_secret: None,
            authorization_endpoint: format!("{auth_base}/authorize"),
            token_endpoint: format!("{auth_base}/token"),
            // A client written by hand, as a file from before the way back was
            // part of the registration; renewing a token does not need one.
            redirect_uri: None,
        },
    )
    .expect("the client was not stored");

    let manager = crate::McpConnectionManager::new(HashMap::from([(
        name.clone(),
        remote_config(&name, &url),
    )]));
    let (_dir, switches) = switched_on_for(&name);
    manager.set_connectors_path(Some(switches));
    manager.connect(&name).await.expect("the handshake failed");

    let answer = manager
        .call_mcp_tool(&name, "read", json!({}))
        .await
        .expect("a refused token was not renewed and the call retried");
    assert!(answer.contains("read ok"), "the retried call answered {answer:?}");

    let exchanges = auth
        .exchanges
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(exchanges.len(), 1, "the token was renewed {} times", exchanges.len());
    assert_eq!(exchanges[0]["grant_type"], "refresh_token");
    assert_eq!(exchanges[0]["refresh_token"], "the-old-refresh");
    let seen: Vec<String> = fake
        .seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .flatten()
        .cloned()
        .collect();
    assert_eq!(
        seen.last().map(String::as_str),
        Some("Bearer access-from-the-fake-server"),
        "the retried call did not carry the renewed token: {seen:?}"
    );
    assert!(
        matches!(
            manager.server_status(&name),
            Some(crate::McpServerStatus::Connected { .. })
        ),
        "the connector was left down after renewing: {:?}",
        manager.server_status(&name)
    );
    // A token that was renewed is not a person's turn: the notice above the
    // input, and the login button of the web, must not appear for it (lote 119).
    assert!(
        manager.sign_in_servers().is_empty(),
        "a renewed token still reads as a sign-in: {:?}",
        manager.sign_in_servers()
    );
}

/// Only a 401 opens the OAuth road. A 403 is a key that is wrong or a server
/// that takes no token, and a 500 is a server having a bad day: neither is a
/// sign-in, and offering one would be a dead end.
#[test]
fn only_a_401_is_a_sign_in() {
    assert!(oauth::is_token_challenge(
        "MCP server at http://127.0.0.1:1/mcp answered 'initialize' with 401 Unauthorized: "
    ));
    assert!(!oauth::is_token_challenge(
        "MCP server at http://127.0.0.1:1/mcp answered 'initialize' with 403 Forbidden: "
    ));
    assert!(!oauth::is_token_challenge(
        "MCP server at http://127.0.0.1:1/mcp answered 'initialize' with 500 Internal Server Error"
    ));
}

/// A client is registered for the address the browser comes back to, and a
/// login that comes back somewhere else registers again.
///
/// The TUI comes back to a port of `127.0.0.1` and the server to its own
/// `/api/mcp/oauth/callback`. An authorization server refuses a `redirect_uri`
/// it does not know, so reusing the registration of the other surface sends the
/// person to a page that can never finish: the browser is the one place where
/// this cannot be worked around afterwards.
#[tokio::test]
async fn the_client_is_registered_for_the_address_the_person_comes_back_to() {
    let (auth_base, auth) = spawn_auth_server().await;
    let (mcp_url, _) = spawn_resource(&[auth_base.clone()], Publishes::UnderThePath).await;
    let server = unique("two-ways-back");

    let tui = oauth::begin_login(&server, &mcp_url, "http://127.0.0.1:9/callback", None)
        .await
        .expect("the first login did not start");
    let kept = oauth::get_client(&server).expect("the registration was not kept");
    assert_eq!(
        kept.redirect_uri.as_deref(),
        Some("http://127.0.0.1:9/callback"),
        "the registration does not say which way back it was made for"
    );

    let web = oauth::begin_login(
        &server,
        &mcp_url,
        "https://blazer.example.com/api/mcp/oauth/callback",
        None,
    )
    .await
    .expect("the login for the web did not start");

    let registrations = auth.registrations();
    assert_eq!(
        registrations.len(),
        2,
        "the client of the other surface was reused for an address it was never registered for"
    );
    assert_eq!(
        registrations[1]["redirect_uris"][0],
        "https://blazer.example.com/api/mcp/oauth/callback",
        "the second registration did not name the address the browser is sent back to"
    );
    assert!(
        web.auth_url.contains(
            &urlencoding::encode("https://blazer.example.com/api/mcp/oauth/callback").to_string()
        ),
        "the authorization url does not carry the web's way back: {}",
        web.auth_url
    );
    let pending = oauth::take_pending(&web.state).expect("the login state was not kept");
    assert_eq!(
        pending.redirect_uri, "https://blazer.example.com/api/mcp/oauth/callback",
        "the code would be exchanged naming another address than the one it came back to"
    );
    // And the first login is still answerable on its own: registering again did
    // not throw the login that was already waiting away.
    assert!(
        oauth::take_pending(&tui.state).is_some(),
        "the login that was waiting lost its state"
    );
}

/// A token on disk is not a token the server takes. When a connector answers
/// 401 with a token that looks fine in the store — revoked, or issued to
/// another account — the surface has to offer the login anyway: the store says
/// what was kept, and only the server says what it accepts.
#[tokio::test]
async fn a_refused_token_on_disk_is_still_a_sign_in() {
    let _turns = store_lock();
    let (auth_base, _auth) = spawn_auth_server().await;
    let (url, _fake) = spawn_login_mcp(&auth_base).await;
    let name = unique("refused-token");

    oauth::store_mcp_token(&oauth::McpToken {
        access_token: "a-token-the-server-revoked".to_string(),
        refresh_token: Some("a-refresh-the-server-revoked".to_string()),
        expires_at: Some(oauth::now() + 3600),
        server_name: name.clone(),
    })
    .expect("the test's token was not stored");

    let configs = HashMap::from([(name.clone(), remote_config(&name, &url))]);
    let manager = crate::McpConnectionManager::new(configs);
    let mut events = manager.subscribe();
    assert!(
        matches!(
            manager.oauth_state(&name),
            oauth::McpAuthState::Authenticated { .. }
        ),
        "this test is not about a token the store already distrusts"
    );

    manager.connect_all().await.expect("connect_all");
    assert_eq!(
        next_event(&mut events).await,
        crate::McpEvent::AuthRequired {
            server: name.clone()
        }
    );

    assert_eq!(
        manager.oauth_state(&name),
        oauth::McpAuthState::Required,
        "a connector that refused the token on disk was left saying it is logged in"
    );
    assert_eq!(
        manager.sign_in_servers(),
        vec![name.clone()],
        "the connector waiting for a person is not the one reported"
    );
    assert!(
        manager.down_servers().is_empty(),
        "a connector waiting for a sign-in is reported as one that gave up: {:?}",
        manager.down_servers()
    );
}

// ---------------------------------------------------------------------------
// The live one
// ---------------------------------------------------------------------------

/// The official Figma MCP, answering as it does today and not as a fake says it
/// does: the whole road from "who authorizes you" to the url a person opens.
///
/// What it holds to, because Figma is the server that has actually broken the
/// first draft of this module:
///
/// * the resource document (RFC 9728) names an authorization server, and that
///   one describes itself (RFC 8414) with S256 — the only challenge Blazer
///   speaks — so a login for Figma gets as far as a real client;
/// * when the login does come back, the url carries Figma's endpoint, the
///   registered client, the challenge of the verifier kept for the way back and
///   a state;
/// * when it does not, the reason is the one Figma gives today: its
///   registration endpoint admits only the clients in its MCP catalogue and
///   answers `403 Forbidden` to everyone else. That is Figma's policy, not a
///   bug here, so it is checked for what it is instead of turning this test
///   red every morning. Any other refusal — a 400 from a body we got wrong, a
///   discovery that finds nothing — is a failure of this code and fails here.
///
/// It reaches the network, so it is not run by default. Run it on purpose:
///
/// ```sh
/// cargo test -p blazer-mcp --lib the_official_figma_mcp_hands_out_a_login -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "reaches the real mcp.figma.com; run it on purpose"]
async fn the_official_figma_mcp_hands_out_a_login() {
    const FIGMA: &str = "https://mcp.figma.com/mcp";
    const NAME: &str = "figma-live";

    let discovered = oauth::discover(FIGMA)
        .await
        .expect("Figma's discovery answered nothing");
    let authorization_endpoint = discovered
        .metadata
        .authorization_endpoint
        .clone()
        .expect("Figma names no authorization endpoint");
    assert!(
        authorization_endpoint.starts_with("https://") && authorization_endpoint.contains("figma"),
        "the authorization endpoint is not Figma's and not https: {authorization_endpoint}"
    );
    assert_eq!(
        discovered.resource, FIGMA,
        "the code is asked for an audience that is not the resource it is for"
    );

    let loopback = oauth::loopback().await.expect("no loopback listener");
    let start = match oauth::begin_login(NAME, FIGMA, &loopback.redirect_uri, None).await {
        Ok(start) => start,
        Err(error) => {
            let message = error.to_string();
            assert!(
                message.contains("403") && message.contains("registration"),
                "Figma refused the login for a reason this test does not know: {message}"
            );
            println!(
                "\nFigma admits only the clients in its MCP catalogue, so it will not register \
                 Blazer (HTTP 403 at its registration endpoint).\nTo go further today, point \
                 mcp.json at Figma's desktop server (http://127.0.0.1:3845/mcp, no login) or \
                 write an oauth.clientId of an app Figma has admitted.\n"
            );
            return;
        }
    };

    assert!(
        start.auth_url.starts_with(&format!("{authorization_endpoint}?")),
        "the url is not the login of the authorization server: {}",
        start.auth_url
    );
    assert!(
        start.auth_url.contains("code_challenge_method=S256"),
        "Figma's login was not asked for a hashed challenge: {}",
        start.auth_url
    );
    assert!(
        start
            .auth_url
            .contains(&format!("code_challenge={}", oauth::pkce_challenge(&start.verifier))),
        "the challenge in the url is not the one of the verifier kept for the way back"
    );
    assert!(
        start.auth_url.contains(&format!("state={}", start.state)),
        "the login carries no state to recognise its way back"
    );

    let client = oauth::get_client(NAME).expect("the registration was not kept for the way back");
    assert!(
        !client.client_id.trim().is_empty(),
        "the registration carries no client_id"
    );
    assert!(
        start.auth_url.contains(&client.client_id),
        "the login does not go as the client Figma registered: {}",
        client.client_id
    );
    assert!(
        client.token_endpoint.starts_with("https://"),
        "the token endpoint is not https: {}",
        client.token_endpoint
    );

    let pending = oauth::take_pending(&start.state).expect("the pending login was not kept");
    assert_eq!(pending.verifier, start.verifier);
    assert_eq!(pending.redirect_uri, loopback.redirect_uri);

    println!(
        "\nFigma's login for {NAME} is at:\n\n  {}\n\n\
         Open it in a browser to finish the login by hand; the callback goes to {}.\n",
        start.auth_url, loopback.redirect_uri
    );
}

/// The same road, against a real authorization server that registers clients
/// on its own: discovery, a client, and the url a person opens.
///
/// It exists because Figma's door is shut to clients outside its catalogue (see
/// the test above), and a live test that only ever sees a closed door never
/// proves the road is open. Linear registers this client and answers with the
/// url; nothing beyond that needs a person.
///
/// It reaches the network, so run it on purpose:
///
/// ```sh
/// cargo test -p blazer-mcp --lib a_real_authorization_server_registers_this_client -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "reaches the real mcp.linear.app; run it on purpose"]
async fn a_real_authorization_server_registers_this_client() {
    const LINEAR: &str = "https://mcp.linear.app/mcp";
    const NAME: &str = "linear-live";

    let discovered = oauth::discover(LINEAR)
        .await
        .expect("Linear's discovery answered nothing");
    assert!(
        discovered
            .metadata
            .authorization_endpoint
            .as_deref()
            .is_some_and(|endpoint| endpoint.starts_with("https://")),
        "Linear names no https authorization endpoint"
    );

    let loopback = oauth::loopback().await.expect("no loopback listener");
    let start = oauth::begin_login(NAME, LINEAR, &loopback.redirect_uri, None)
        .await
        .expect("a real authorization server did not hand out a login");

    let client = oauth::get_client(NAME).expect("the registration was not kept for the way back");
    assert!(
        start.auth_url.contains(&format!("client_id={}", client.client_id)),
        "the login does not go as the client that was just registered: {}",
        start.auth_url
    );
    assert!(
        start
            .auth_url
            .contains(&format!("code_challenge={}", oauth::pkce_challenge(&start.verifier))),
        "the challenge in the url is not the one of the verifier kept for the way back"
    );
    assert!(
        oauth::take_pending(&start.state).is_some(),
        "the pending login was not kept"
    );

    println!("\nLinear's login is at:\n\n  {}\n", start.auth_url);
}
