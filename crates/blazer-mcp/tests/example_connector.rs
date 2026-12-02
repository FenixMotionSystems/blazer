//! The example connector, started the way a person starts one.
//!
//! `examples/connector-hello` is the thing the documentation tells people to
//! copy, so it has to be true: this test drives it over the two transports
//! Blazer speaks, by stdio (what a local connector does) and by HTTP (what a
//! container does), and checks the contract it claims to show — the handshake,
//! the card, the annotations and a real tool call.

use blazer_mcp::card::ConnectorScope;
use blazer_mcp::{McpClient, McpServerConfig};
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn example(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/connector-hello")
        .join(relative)
}

/// Is this program on the machine? A test that drives another language skips
/// where that language is not installed, and says so rather than passing
/// quietly.
fn have(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn stdio_config(name: &str, program: &str, args: Vec<String>) -> McpServerConfig {
    McpServerConfig {
        name: name.to_string(),
        server_type: "stdio".to_string(),
        url: None,
        command: Some(program.to_string()),
        args,
        env: HashMap::new(),
        headers: HashMap::new(),
        bearer_token_env: None,
        tool_timeout_secs: Some(30),
        trust_read_only_hints: true,
        oauth: None,
    }
}

/// What the contract promises, whatever the language it is written in.
async fn check_the_contract(client: &McpClient) {
    let card = client
        .card
        .as_ref()
        .expect("the example carries a card, and Blazer reads it");

    assert_eq!(card.api, 1);
    assert_eq!(
        card.id.as_deref(),
        Some("dev.blazer.hello"),
        "the card's id is a fixed reverse-domain name"
    );
    assert_eq!(card.version.as_deref(), Some("0.1.0"));
    assert_eq!(card.display_name("es", "hello"), "Hola");
    assert_eq!(card.display_name("en", "hello"), "Hello");
    assert_eq!(card.scope, ConnectorScope::Local);
    assert!(
        card.warnings.is_empty(),
        "a card written like the documentation says reads whole: {:?}",
        card.warnings
    );

    // Layer 2: the annotations arrive, and the tool that only reads says so.
    let hello = client
        .tools
        .iter()
        .find(|tool| tool.name == "hello")
        .expect("the example offers `hello`");
    assert_eq!(
        hello.annotations.unwrap_or_default().read_only_hint,
        Some(true)
    );
    let note = client
        .tools
        .iter()
        .find(|tool| tool.name == "note")
        .expect("the example offers `note`");
    assert_eq!(
        note.annotations.unwrap_or_default().destructive_hint,
        Some(true)
    );

    // What the card decides: `note` asks every time, and its answer is the
    // connector's own words, so nothing is wrapped.
    assert_eq!(client.always_ask, vec!["note".to_string()]);
    assert_eq!(
        client.untrusted_output,
        Some(Vec::new()),
        "a card that leaves the list out vouches for its own output"
    );

    // Layer 4: the guide for the model.
    assert!(
        client
            .instructions
            .as_deref()
            .is_some_and(|text| text.contains("connector-hello")),
        "{:?}",
        client.instructions
    );

    // And it works: a call goes through and answers.
    let answer = client
        .call_tool("hello", Some(json!({ "name": "Javiju" })))
        .await
        .expect("the tool answers");
    let text = blazer_mcp::mcp_result_to_string(&answer);
    assert!(text.contains("Javiju"), "{text}");
}

// The example in Python, by stdio: the transport of a local connector.
#[tokio::test]
async fn the_python_example_answers_over_stdio() {
    if !have("python3") {
        eprintln!("python3 is not installed here; the stdio example is not driven");
        return;
    }
    let config = stdio_config(
        "hello",
        "python3",
        vec![example("python/hello.py").display().to_string()],
    );
    let client = McpClient::connect_stdio(&config)
        .await
        .expect("the example completes the handshake");
    check_the_contract(&client).await;
}

// The example in Python, by HTTP: the transport of a connector that lives in a
// container of its own. Driven with a plain HTTP request rather than through
// `McpClient`: what this test is about is the example answering where a remote
// connector has to answer, and the transport has its own tests in the crate.
fn post_to_example(port: u16, body: &str) -> serde_json::Value {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("the example listens");
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(request.as_bytes()).expect("the request goes out");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("the answer comes back");
    let (head, body) = answer
        .split_once("\r\n\r\n")
        .unwrap_or(("", answer.as_str()));
    assert!(
        head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.1 202"),
        "the example answered: {head}"
    );
    if body.trim().is_empty() {
        return serde_json::Value::Null;
    }
    serde_json::from_str(body.trim()).expect("the answer is JSON")
}

#[tokio::test]
async fn the_python_example_answers_over_http() {
    if !have("python3") {
        eprintln!("python3 is not installed here; the http example is not driven");
        return;
    }
    // A port nobody is using: ask the operating system for one and let it go.
    let port = {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
        listener.local_addr().expect("the port it chose").port()
    };
    let mut child = Command::new("python3")
        .arg(example("python/hello.py"))
        .arg("--http")
        .arg(port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the example starts");

    // It has to be listening before anything connects.
    let started = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        if started.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            panic!("the example never started listening on port {port}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 1. The handshake, with the card under `_meta`.
    let hello = post_to_example(
        port,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
    );
    let result = &hello["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(
        result["_meta"]["dev.blazer/connector"]["id"],
        "dev.blazer.hello"
    );
    assert_eq!(
        result["_meta"]["dev.blazer/connector"]["name"]["es"],
        "Hola"
    );

    // 2. A notification asks for nothing back.
    let notification = post_to_example(
        port,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    assert!(notification.is_null(), "{notification}");

    // 3. The tools, with their annotations.
    let tools = post_to_example(port, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    let listed = tools["result"]["tools"].as_array().expect("a list of tools");
    let hello_tool = listed.iter().find(|tool| tool["name"] == "hello").unwrap();
    assert_eq!(hello_tool["annotations"]["readOnlyHint"], true);

    // 4. A call, and the answer.
    let called = post_to_example(
        port,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"hello","arguments":{"name":"Javiju"}}}"#,
    );
    assert!(
        called["result"]["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Javiju")),
        "{called}"
    );

    let _ = child.kill();
    let _ = child.wait();
}

// The example in Rust, which builds itself: `rustc` on one file, no crate, no
// manifest. It is the file someone copies into their own connector.
#[tokio::test]
async fn the_rust_example_answers_over_stdio() {
    if !have("rustc") {
        eprintln!("rustc is not installed here; the Rust example is not driven");
        return;
    }
    let dir = std::env::temp_dir().join(format!("connector-hello-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a folder for the binary");
    let binary = dir.join("hello");
    let built = Command::new("rustc")
        .arg("-O")
        .arg(example("rust/main.rs"))
        .arg("-o")
        .arg(&binary)
        .output()
        .expect("rustc runs");
    assert!(
        built.status.success(),
        "the Rust example has to build with nothing but rustc:\n{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let config = stdio_config("hello-rs", binary.to_str().expect("a path"), vec![]);
    let client = McpClient::connect_stdio(&config)
        .await
        .expect("the Rust example completes the handshake");
    let card = client.card.as_ref().expect("it carries a card too");
    assert_eq!(card.id.as_deref(), Some("dev.blazer.hello-rs"));
    assert_eq!(card.display_name("es", "hello"), "Hola (Rust)");
    let answer = client
        .call_tool("hello", Some(json!({ "name": "Javiju" })))
        .await
        .expect("the tool answers");
    assert!(
        blazer_mcp::mcp_result_to_string(&answer).contains("Javiju"),
        "{answer:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// Not a test of Blazer but of the file this batch ships: the example carries a
// licence of its own, because the repository's AGPL is not what lets anyone
// copy it.
#[test]
fn the_example_carries_its_own_permissive_licence() {
    let licence = std::fs::read_to_string(example("LICENSE")).expect("a LICENSE of its own");
    assert!(licence.contains("MIT OR Apache-2.0"), "{licence}");
    assert!(licence.contains("AGPL-3.0"), "and says what stays AGPL");
    let readme = std::fs::read_to_string(example("README.md")).expect("a README");
    assert!(readme.contains("LICENSE"), "{readme}");
}
