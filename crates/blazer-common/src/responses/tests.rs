use super::*;
use crate::llm::{ChatMessage, NativeToolDef, ProviderKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn config(base_url: &str) -> ProviderConfig {
    ProviderConfig {
        base_url: base_url.to_string(),
        model_name: Some("gpt-5.6".into()),
        ..ProviderConfig::default()
    }
}

fn chat_input() -> ChatInput {
    ChatInput {
        system: "be terse".into(),
        messages: vec![
            ChatMessage::text("user", "hola"),
            ChatMessage::text("assistant", "hey"),
        ],
        ..Default::default()
    }
}

#[test]
fn responses_is_its_own_provider_kind() {
    // Routed by name so a provider can pick the wire format explicitly rather
    // than it being inferred from the URL.
    assert_eq!(ProviderKind::from_str("responses"), ProviderKind::OpenAiResponses);
    assert_eq!(ProviderKind::from_str("codex"), ProviderKind::OpenAiResponses);
    // Everything unrecognised still lands on Chat Completions.
    assert_eq!(ProviderKind::from_str("llamacpp"), ProviderKind::OpenAiCompat);
}

#[test]
fn url_appends_the_endpoint_but_never_doubles_it() {
    let client = OpenAiResponsesClient::new(config("https://api.openai.com/v1"));
    assert_eq!(client.responses_url(), "https://api.openai.com/v1/responses");

    // A base already pointing at the endpoint (the ChatGPT backend path is
    // written that way) must survive untouched.
    let direct = OpenAiResponsesClient::new(config(
        "https://chatgpt.com/backend-api/codex/responses",
    ));
    assert_eq!(
        direct.responses_url(),
        "https://chatgpt.com/backend-api/codex/responses"
    );
}

#[test]
fn assistant_turns_use_output_text_and_the_rest_input_text() {
    // The API rejects the wrong content type for the role, which is easy to get
    // backwards because Chat Completions has no such distinction.
    let items = OpenAiResponsesClient::build_input(&chat_input());
    assert_eq!(items[0]["role"], "user");
    assert_eq!(items[0]["content"][0]["type"], "input_text");
    assert_eq!(items[1]["role"], "assistant");
    assert_eq!(items[1]["content"][0]["type"], "output_text");
}

#[test]
fn tools_are_flat_not_nested_under_function() {
    let mut input = chat_input();
    input.tools = Some(vec![NativeToolDef {
        name: "read_file".into(),
        description: "read a file".into(),
        parameters: serde_json::json!({"type": "object"}),
    }]);
    let tools = OpenAiResponsesClient::build_tools(&input).expect("tools");
    // Chat Completions nests these under `function`; Responses does not.
    assert_eq!(tools[0]["type"], "function");
    assert_eq!(tools[0]["name"], "read_file");
    assert!(tools[0].get("function").is_none());

    let mut empty = chat_input();
    empty.tools = Some(vec![]);
    assert!(OpenAiResponsesClient::build_tools(&empty).is_none());
}

/// One-shot server that replies to the first POST with `sse` and hands back the
/// request body it captured.
async fn spawn_sse_server(sse: &'static str) -> (String, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let read = socket.read(&mut chunk).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
            let text = String::from_utf8_lossy(&raw).to_string();
            if let Some(head_end) = text.find("\r\n\r\n") {
                let len = text
                    .lines()
                    .find_map(|line| {
                        line.strip_prefix("content-length: ")
                            .or_else(|| line.strip_prefix("Content-Length: "))
                    })
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if text.len() >= head_end + 4 + len {
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                        sse.len(),
                        sse
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.flush().await;
                    return text[head_end + 4..].to_string();
                }
            }
        }
        String::new()
    });
    (format!("http://{addr}"), handle)
}

const SSE: &str = concat!(
    "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"planning\"}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}\n\n",
    "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read_file\"}}\n\n",
    "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"/tmp/x\\\"}\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":11,\"output_tokens\":7}}}\n\n",
);

#[tokio::test]
async fn streams_text_reasoning_and_tool_calls() {
    let (base, server) = spawn_sse_server(SSE).await;
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    let mut text = String::new();
    let mut calls: Vec<NativeToolCall> = Vec::new();
    let mut done: Option<(usize, usize)> = None;
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content } => text.push_str(&content),
            StreamEvent::ToolCalls(list) => calls = list,
            StreamEvent::Done {
                tokens_predicted,
                tokens_evaluated,
                ..
            } => done = Some((tokens_predicted, tokens_evaluated)),
            StreamEvent::Error { message } => panic!("unexpected error: {message}"),
        }
    }

    // Reasoning summaries are wrapped so the existing thinking parser sees them
    // exactly as it does from any other provider.
    assert_eq!(text, "<think>planning</think>hola");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].id, "call_1");
    assert_eq!(calls[0].arguments["path"], "/tmp/x");
    // Usage comes off `response.completed`, not a trailing usage-only frame.
    assert_eq!(done, Some((7, 11)));

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    // The system prompt is `instructions`, not a message in `input`.
    assert_eq!(body["instructions"], "be terse");
    assert_eq!(body["input"].as_array().unwrap().len(), 2);
    assert_eq!(body["stream"], true);
    // Never let the provider retain the transcript: Blazer owns it.
    assert_eq!(body["store"], false);
}

#[tokio::test]
async fn per_turn_effort_overrides_the_model_wide_setting() {
    let (base, server) = spawn_sse_server(
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    )
    .await;
    let mut cfg = config(&base);
    cfg.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(cfg);

    // A sub-agent or compaction pass asking to think less must not have to
    // change the model's configuration for every other surface.
    let mut input = chat_input();
    input.reasoning_effort = Some("low".into());

    let mut rx = client.stream_completion(input, CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(body["reasoning"]["effort"], "low");
}

#[tokio::test]
async fn responses_preserves_gpt_5_6_max_effort_on_the_wire() {
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    let cfg = config(&base);
    let client = OpenAiResponsesClient::new(cfg);

    let mut input = chat_input();
    input.reasoning_effort = Some("max".into());
    let mut rx = client.stream_completion(input, CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(body["reasoning"]["effort"], "max");
}

#[tokio::test]
async fn reasoning_effort_replaces_temperature() {
    let (base, server) = spawn_sse_server(
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    )
    .await;
    let mut cfg = config(&base);
    cfg.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(cfg);

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(body["reasoning"]["effort"], "high");
    // Without a summary the reasoning is billed and never shown — the same trap
    // as Anthropic's `display`.
    assert_eq!(body["reasoning"]["summary"], "auto");
    // Reasoning requests reject `temperature`.
    assert!(body.get("temperature").is_none());
}
