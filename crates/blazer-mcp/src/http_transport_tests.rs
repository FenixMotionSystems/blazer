//! The remote transport, driven against a fake MCP server that runs inside the
//! test: nothing here reaches a real service.
//!
//! What a Streamable HTTP server must see and answer, in order:
//!
//! 1. `initialize` over POST, answered with JSON and a session id;
//! 2. `notifications/initialized` over POST, answered with nothing (202);
//! 3. `tools/list`, answered with JSON, and only if the session id came back;
//! 4. `tools/call`, answered as a Server-Sent Event, which is the other shape
//!    the protocol allows for an answer.

use crate::client::McpClient;
use crate::types::McpServerConfig;
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const SESSION: &str = "session-from-the-fake-server";

/// One request as the fake server saw it: what it asked, the session id it
/// carried and the protocol version it came under.
type Seen = (String, Option<String>, Option<String>);

#[derive(Clone, Default)]
struct Fake {
    /// The id of every request, in order, and the headers it carried.
    calls: Arc<Mutex<Vec<Seen>>>,
    /// The version this server answers the handshake with. The protocol says
    /// every later request comes back under THAT one, not under the one the
    /// client announced.
    answers: Arc<Mutex<Option<String>>>,
}

impl Fake {
    fn answering(version: &str) -> Self {
        Self {
            calls: Arc::default(),
            answers: Arc::new(Mutex::new(Some(version.to_string()))),
        }
    }

    fn version(&self) -> String {
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(|| crate::PROTOCOL_VERSION.to_string())
            .clone()
    }

    fn record(&self, method: &str, session: Option<String>, version: Option<String>) {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((method.to_string(), session, version));
    }

    fn methods(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(method, _, _)| method.clone())
            .collect()
    }

    fn session_of(&self, method: &str) -> Option<Option<String>> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(seen, _, _)| seen == method)
            .map(|(_, session, _)| session.clone())
    }

    /// What `MCP-Protocol-Version` the request for `method` carried.
    fn version_of(&self, method: &str) -> Option<Option<String>> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(seen, _, _)| seen == method)
            .map(|(_, _, version)| version.clone())
    }
}

fn sse(answer: &Value) -> Response {
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        format!("event: message\ndata: {answer}\n\n"),
    )
        .into_response()
}

async fn handle(State(fake): State<Fake>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let session = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let version = headers
        .get("mcp-protocol-version")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let method = body["method"].as_str().unwrap_or("").to_string();
    let id = body["id"].clone();
    fake.record(&method, session.clone(), version.clone());

    // The protocol says every request AFTER the handshake travels under the
    // version the handshake settled on, and a server may refuse the ones that
    // do not. This one does (2025-06-18, "Protocol Version Header").
    if method != "initialize" && version.as_deref() != Some(fake.version().as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            format!(
                "MCP-Protocol-Version did not come back with '{}' (saw {version:?})",
                method
            ),
        )
            .into_response();
    }

    match method.as_str() {
        "initialize" => {
            let answer = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": fake.version(),
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "fake", "version": "1" }
                }
            });
            (
                [
                    (header::CONTENT_TYPE, "application/json"),
                    (header::HeaderName::from_static("mcp-session-id"), SESSION),
                ],
                Json(answer),
            )
                .into_response()
        }
        // A notification has no answer: the protocol says 202 and no body.
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        // Everything else belongs to the session the handshake opened.
        _ if session.as_deref() != Some(SESSION) => (
            StatusCode::BAD_REQUEST,
            format!("the session id did not come back (saw {session:?})"),
        )
            .into_response(),
        "tools/list" => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [{
                    "name": "echo",
                    "description": "Says hi",
                    "inputSchema": { "type": "object" }
                }]
            }
        }))
        .into_response(),
        "tools/call" => {
            let answer = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": "hi" }],
                    "isError": false
                }
            });
            sse(&answer)
        }
        other => (StatusCode::NOT_FOUND, format!("no such method: {other}")).into_response(),
    }
}

/// Starts the fake server on a port the OS picks, and returns its address.
async fn spawn_fake() -> (String, Fake) {
    spawn_fake_answering(crate::PROTOCOL_VERSION).await
}

/// The same, answering the handshake with a version of its own choosing.
async fn spawn_fake_answering(version: &str) -> (String, Fake) {
    let fake = Fake::answering(version);
    let app = Router::new().route("/mcp", post(handle)).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("no local port");
    let address = listener.local_addr().expect("no address").to_string();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}/mcp"), fake)
}

fn remote_config(url: String) -> McpServerConfig {
    McpServerConfig {
        name: "remote".to_string(),
        server_type: "http".to_string(),
        url: Some(url),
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

/// The whole point of the transport: a server that is already running, over
/// HTTP, does the handshake, lists its tools and runs one.
#[tokio::test]
async fn a_remote_server_speaks_the_handshake_lists_its_tools_and_runs_one() {
    let (url, fake) = spawn_fake().await;

    let client = McpClient::connect_http(&remote_config(url))
        .await
        .expect("the handshake over HTTP failed");

    assert_eq!(client.tools.len(), 1, "tools/list was not read");
    assert_eq!(client.tools[0].name, "echo");

    let result = client
        .call_tool("echo", Some(json!({ "text": "hi" })))
        .await
        .expect("tools/call over HTTP failed");
    assert!(!result.is_error);

    // The session the handshake opened is what the next calls travel under.
    assert_eq!(fake.session_of("initialize"), Some(None));
    assert_eq!(
        fake.session_of("tools/list"),
        Some(Some(SESSION.to_string())),
        "tools/list did not carry the session id the server handed out"
    );
    assert_eq!(fake.session_of("tools/call"), Some(Some(SESSION.to_string())));

    let methods = fake.methods();
    assert_eq!(
        methods,
        vec![
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call"
        ],
        "the server was spoken to in an order it cannot follow"
    );
}

/// The protocol says every request after the handshake carries
/// `MCP-Protocol-Version`, and the id travels in the header while the session
/// does in another. It is the version the two sides SETTLED ON that comes back,
/// not the one we announced: a server that answers with an older revision must
/// see that older one from then on (2026-12-01).
#[tokio::test]
async fn every_request_after_the_handshake_carries_the_version_it_settled_on() {
    let (url, fake) = spawn_fake_answering("2024-11-05").await;

    let client = McpClient::connect_http(&remote_config(url))
        .await
        .expect("the handshake over HTTP failed");
    client
        .call_tool("echo", Some(json!({ "text": "hi" })))
        .await
        .expect("tools/call over HTTP failed");

    // The handshake is where the two agree: it cannot carry the answer.
    assert_eq!(fake.version_of("initialize"), Some(None));
    assert_eq!(
        fake.version_of("notifications/initialized"),
        Some(Some("2024-11-05".to_string())),
        "the notification after the handshake did not carry the version"
    );
    assert_eq!(
        fake.version_of("tools/list"),
        Some(Some("2024-11-05".to_string())),
        "tools/list did not carry the version the handshake settled on"
    );
    assert_eq!(
        fake.version_of("tools/call"),
        Some(Some("2024-11-05".to_string())),
        "tools/call did not carry it either"
    );
    assert!(fake.version().as_str() == "2024-11-05");
}
