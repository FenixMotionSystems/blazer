//! The protocol version, driven against a stand-in server that speaks an
//! older revision: a server written against 2024-11-05 must keep working, and
//! what Blazer announces has to be the newest revision it knows.

use crate::client::McpClient;
use crate::types::McpServerConfig;
use std::collections::HashMap;

/// Answers the handshake with `$SERVER_VERSION` and keeps the handshake it was
/// sent in `$HANDSHAKE_FILE`, so the test can read what was announced.
fn stand_in_server(server_version: &str, handshake_file: &std::path::Path) -> String {
    format!(
        r#"
answer() {{ printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$1" "$2"; }}
while read -r line; do
  id=$(printf '%s' "$line" | sed -nE 's/.*"id":([0-9]+).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      printf '%s' "$line" > "{handshake}"
      answer "$id" '{{"protocolVersion":"{version}","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"older","version":"1"}}}}' ;;
    *'tools/list'*) answer "$id" '{{"tools":[{{"name":"echo","description":"Says hi","inputSchema":{{"type":"object"}}}}]}}' ;;
    *'"ping"'*) answer "$id" '{{}}' ;;
  esac
done
"#,
        handshake = handshake_file.display(),
        version = server_version
    )
}

fn script_config(name: &str, script: String) -> McpServerConfig {
    McpServerConfig {
        name: name.to_string(),
        server_type: "stdio".to_string(),
        url: None,
        command: Some("sh".to_string()),
        args: vec!["-c".to_string(), script],
        env: HashMap::new(),
        headers: HashMap::new(),
        bearer_token_env: None,
        tool_timeout_secs: None,
        trust_read_only_hints: false,
        oauth: None,
    }
}

fn temp_file(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("blazer_mcp_{tag}_{}.json", std::process::id()))
}

/// What Blazer announces has to be a revision servers can follow, and the
/// newest one it knows — a server is told the truth about what it is talking
/// to, and an old server still recognises it.
#[tokio::test]
async fn the_client_announces_the_newest_version_it_knows() {
    let handshake = temp_file("handshake");
    let script = stand_in_server("2024-11-05", &handshake);

    let client = McpClient::connect_stdio(&script_config("announces", script))
        .await
        .expect("the handshake failed");
    assert_eq!(crate::PROTOCOL_VERSION, crate::KNOWN_PROTOCOL_VERSIONS[0]);
    assert!(
        crate::KNOWN_PROTOCOL_VERSIONS.contains(&crate::PROTOCOL_VERSION),
        "the version announced is not one of the known ones"
    );

    let sent = std::fs::read_to_string(&handshake).unwrap_or_default();
    let _ = std::fs::remove_file(&handshake);
    assert_eq!(client.tools.len(), 1);
    assert!(
        sent.contains(crate::PROTOCOL_VERSION),
        "the client announced something else: {sent}"
    );
    assert!(
        !sent.contains("2024-11-05"),
        "the client still announces the oldest revision: {sent}"
    );
}

/// A server built against an older revision answers with that revision. That
/// is the protocol saying it will speak it, and it has to work.
#[tokio::test]
async fn a_server_that_answers_with_an_older_version_still_works() {
    let handshake = temp_file("older");
    let script = stand_in_server("2024-11-05", &handshake);

    let client = McpClient::connect_stdio(&script_config("older", script))
        .await
        .expect("a server speaking 2024-11-05 was refused");
    let _ = std::fs::remove_file(&handshake);
    assert_eq!(client.tools.len(), 1);
}

/// Anything else is a revision neither side can be sure about, and guessing
/// costs the user a broken tool later on. It is refused, and the message names
/// both so the person can act.
#[tokio::test]
async fn a_version_nobody_knows_is_refused_with_both_of_them_named() {
    let handshake = temp_file("unknown");
    let script = stand_in_server("1999-01-01", &handshake);

    let error = match McpClient::connect_stdio(&script_config("unknown", script)).await {
        Ok(_) => panic!("a version nobody speaks was accepted"),
        Err(error) => error,
    };
    let _ = std::fs::remove_file(&handshake);
    let message = error.to_string();
    assert!(message.contains("1999-01-01"), "{message}");
    assert!(message.contains(crate::PROTOCOL_VERSION), "{message}");
}
