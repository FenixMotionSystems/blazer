//! A remote server's key: it travels as a header, it is read from the
//! environment when connecting, and it never reaches the file, a log or an
//! answer.
//!
//! The fake server runs in the test. Nothing here talks to a real service.
//! Every test names its own variable: they run at once, and a shared one would
//! make them depend on each other.

use crate::client::McpClient;
use crate::types::McpServerConfig;
use crate::expand_server_config;
use axum::{extract::State, http::HeaderMap, response::IntoResponse, routing::post, Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const KEY_VALUE: &str = "s3cret-value-that-must-not-travel";

#[derive(Clone, Default)]
struct Fake {
    /// The `Authorization` header of every request, in order.
    seen: Arc<Mutex<Vec<Option<String>>>>,
}

async fn handle(
    State(fake): State<Fake>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    fake.seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(str::to_string),
        );
    let id = body["id"].clone();
    match body["method"].as_str().unwrap_or("") {
        "initialize" => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "behind-a-key", "version": "1" }
            }
        })),
        "tools/list" => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": [{ "name": "echo", "inputSchema": { "type": "object" } }] }
        })),
        _ => Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
    }
}

async fn spawn_fake() -> (String, Fake) {
    let fake = Fake::default();
    let app = Router::new()
        .route("/mcp", post(handle))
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

fn remote_reading_its_key_from(url: &str, variable: &str) -> McpServerConfig {
    McpServerConfig {
        name: "private".to_string(),
        server_type: "http".to_string(),
        url: Some(url.to_string()),
        command: None,
        args: vec![],
        env: HashMap::new(),
        headers: HashMap::new(),
        bearer_token_env: Some(variable.to_string()),
        tool_timeout_secs: None,
        trust_read_only_hints: false,
        oauth: None,
    }
}

/// The whole point: the variable's value becomes the `Authorization` header of
/// every request, and the person never writes the key in the file.
#[tokio::test]
async fn the_key_in_the_variable_travels_as_the_authorization_header() {
    const VARIABLE: &str = "BLAZER_TEST_KEY_TRAVELS";
    std::env::set_var(VARIABLE, KEY_VALUE);
    let (url, fake) = spawn_fake().await;

    // What the manager does before connecting: the file's config, expanded.
    let config = expand_server_config(&remote_reading_its_key_from(&url, VARIABLE));
    let client = McpClient::connect_http(&config)
        .await
        .expect("a server behind a key was not reached");
    assert_eq!(client.tools.len(), 1);

    let seen = fake
        .seen
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert!(!seen.is_empty(), "the server saw no request at all");
    let expected = format!("Bearer {KEY_VALUE}");
    for header in &seen {
        assert_eq!(
            header.as_deref(),
            Some(expected.as_str()),
            "a request went out without the key"
        );
    }
}

/// `${VAR}` inside a header is read when connecting too, which is what the
/// rest of the MCP world writes for a token.
#[test]
fn a_header_written_with_a_variable_is_filled_in() {
    const VARIABLE: &str = "BLAZER_TEST_KEY_IN_A_HEADER";
    std::env::set_var(VARIABLE, KEY_VALUE);
    let config = McpServerConfig {
        headers: HashMap::from([(
            "Authorization".to_string(),
            format!("Bearer ${{{VARIABLE}}}"),
        )]),
        ..remote_reading_its_key_from("http://127.0.0.1:1/mcp", "BLAZER_TEST_NONE")
    };

    let expanded = expand_server_config(&config);
    assert_eq!(
        expanded.headers.get("Authorization").map(String::as_str),
        Some(format!("Bearer {KEY_VALUE}").as_str())
    );
}

/// A config that says the key is in a variable, but the variable is not set:
/// connecting anyway would send an unauthenticated request and the server's
/// refusal would say nothing about why.
#[tokio::test]
async fn a_variable_that_is_not_set_is_named_in_the_error() {
    const VARIABLE: &str = "BLAZER_TEST_KEY_THAT_IS_NEVER_SET";
    std::env::remove_var(VARIABLE);
    let error = match McpClient::connect_http(&remote_reading_its_key_from(
        "http://127.0.0.1:1/mcp",
        VARIABLE,
    ))
    .await
    {
        Ok(_) => panic!("a server whose key is missing was reached anyway"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(message.contains(VARIABLE), "{message}");
    assert!(!message.contains(KEY_VALUE), "{message}");
}

/// Logs are where a key leaks by accident: a config printed with `?` has to
/// show that a header is set without showing what it holds.
#[test]
fn a_logged_config_masks_the_header_values() {
    let config = McpServerConfig {
        headers: HashMap::from([
            (
                "Authorization".to_string(),
                format!("Bearer {KEY_VALUE}"),
            ),
            ("X-Api-Key".to_string(), KEY_VALUE.to_string()),
        ]),
        ..remote_reading_its_key_from("http://127.0.0.1:1/mcp", "BLAZER_TEST_NONE")
    };

    let printed = format!("{config:?}");
    assert!(
        !printed.contains(KEY_VALUE),
        "a logged config printed the key: {printed}"
    );
    assert!(
        printed.contains("Authorization"),
        "the header names are still worth seeing: {printed}"
    );
}

/// The file on disk keeps the name of the variable, never its value: that is
/// what makes it safe to copy a config around.
#[test]
fn the_saved_config_holds_the_variable_name_and_not_the_key() {
    const VARIABLE: &str = "BLAZER_TEST_KEY_SAVED";
    std::env::set_var(VARIABLE, KEY_VALUE);
    let config = remote_reading_its_key_from("http://127.0.0.1:1/mcp", VARIABLE);

    let saved = serde_json::to_string(&config).expect("a config is not JSON");
    assert!(saved.contains(VARIABLE), "{saved}");
    assert!(!saved.contains(KEY_VALUE), "{saved}");
    assert!(
        saved.contains("bearerTokenEnv"),
        "the field has to be the name the rest of the ecosystem writes: {saved}"
    );

    // And what connects still carries the value, so the pair covers both sides.
    let expanded = expand_server_config(&config);
    assert_eq!(
        expanded.headers.get("Authorization").map(String::as_str),
        Some(format!("Bearer {KEY_VALUE}").as_str())
    );
}

/// The other place a remote server's key hides: inside its URL. A URL from a
/// dashboard often reads `...?api_key=…` or `https://user:key@host/…`, and both
/// reached the logs and the errors whole.
mod a_key_written_into_the_url {
    use super::*;
    use crate::types::mask_url;

    const IN_THE_QUERY: &str = "https://mcp.example.com/mcp?api_key=s3cret-value-that-must-not-travel&x=1";
    const IN_THE_USERINFO: &str =
        "https://someone:s3cret-value-that-must-not-travel@mcp.example.com/mcp";

    #[test]
    fn a_query_value_is_masked_and_its_name_kept() {
        let masked = mask_url(IN_THE_QUERY);
        assert!(!masked.contains(KEY_VALUE), "{masked}");
        assert_eq!(
            masked,
            "https://mcp.example.com/mcp?api_key=***&x=***"
        );
    }

    #[test]
    fn the_password_between_user_and_host_is_masked() {
        let masked = mask_url(IN_THE_USERINFO);
        assert!(!masked.contains(KEY_VALUE), "{masked}");
        assert_eq!(masked, "https://someone:***@mcp.example.com/mcp");
    }

    /// A bare userinfo may be the token itself: nothing there is worth keeping.
    #[test]
    fn a_bare_userinfo_is_masked_whole() {
        let masked = mask_url("https://s3cret-value-that-must-not-travel@mcp.example.com/mcp");
        assert!(!masked.contains(KEY_VALUE), "{masked}");
        assert_eq!(masked, "https://***@mcp.example.com/mcp");
    }

    #[test]
    fn a_url_with_no_secret_is_left_as_it_is() {
        assert_eq!(
            mask_url("https://mcp.example.com/mcp"),
            "https://mcp.example.com/mcp"
        );
    }

    /// The log line the manager prints when it connects.
    #[test]
    fn a_logged_config_masks_the_url_it_carries() {
        let config = McpServerConfig {
            url: Some(IN_THE_QUERY.to_string()),
            ..remote_reading_its_key_from("http://127.0.0.1:1/mcp", "BLAZER_TEST_NONE")
        };
        let printed = format!("{config:?}");
        assert!(!printed.contains(KEY_VALUE), "a logged config printed the key: {printed}");
        assert!(printed.contains("api_key=***"), "{printed}");
    }

    /// And the errors: a server that cannot be reached says which one, without
    /// handing the key to whoever reads the log.
    #[tokio::test]
    async fn a_failed_connection_does_not_write_the_key_into_its_error() {
        let config = McpServerConfig {
            name: "private".to_string(),
            server_type: "http".to_string(),
            url: Some(
                "http://127.0.0.1:1/mcp?api_key=s3cret-value-that-must-not-travel".to_string(),
            ),
            command: None,
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        };
        let error = match McpClient::connect_http(&expand_server_config(&config)).await {
            Ok(_) => panic!("nothing listens on port 1"),
            Err(error) => error,
        };

        let message = format!("{error:#}");
        assert!(
            !message.contains(KEY_VALUE),
            "the error carries the key: {message}"
        );
        assert!(
            message.contains("api_key=***"),
            "the error says which server: {message}"
        );
    }

    /// reqwest does not write back the URL it was given but the one it parsed:
    /// a URL with no path gains a `/`, a host in capitals is lowered. Swapping
    /// the text we were given for its masked form misses that one, and the key
    /// it carries went out whole in the error.
    #[tokio::test]
    async fn a_url_reqwest_rewrites_does_not_leak_the_key_either() {
        let config = McpServerConfig {
            name: "private".to_string(),
            server_type: "http".to_string(),
            url: Some("http://LOCALHOST:1?api_key=s3cret-value-that-must-not-travel".to_string()),
            command: None,
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        };
        let error = match McpClient::connect_http(&expand_server_config(&config)).await {
            Ok(_) => panic!("nothing listens on port 1"),
            Err(error) => error,
        };

        let message = format!("{error:#}");
        assert!(
            !message.contains(KEY_VALUE),
            "the error carries the key: {message}"
        );
    }
}
