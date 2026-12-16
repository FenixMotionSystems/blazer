use super::*;
use crate::llm::{ChatMessage, ImageAttachment, NativeToolDef, ProviderKind, ReasoningTrace};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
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
    assert_eq!(
        ProviderKind::from_str("responses"),
        ProviderKind::OpenAiResponses
    );
    assert_eq!(
        ProviderKind::from_str("codex"),
        ProviderKind::OpenAiResponses
    );
    // Everything unrecognised still lands on Chat Completions.
    assert_eq!(
        ProviderKind::from_str("llamacpp"),
        ProviderKind::OpenAiCompat
    );
}

#[test]
fn url_appends_the_endpoint_but_never_doubles_it() {
    let client = OpenAiResponsesClient::new(config("https://api.openai.com/v1"));
    assert_eq!(
        client.responses_url(),
        "https://api.openai.com/v1/responses"
    );

    // A base already pointing at the endpoint (the ChatGPT backend path is
    // written that way) must survive untouched.
    let direct =
        OpenAiResponsesClient::new(config("https://chatgpt.com/backend-api/codex/responses"));
    assert_eq!(
        direct.responses_url(),
        "https://chatgpt.com/backend-api/codex/responses"
    );
}

#[test]
fn assistant_turns_use_output_text_and_the_rest_input_text() {
    // The API rejects the wrong content type for the role, which is easy to get
    // backwards because Chat Completions has no such distinction.
    let items = OpenAiResponsesClient::build_input(&chat_input(), true, true);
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
    // `strict` is optional, and must stay FALSE. `strict: true` enforces the
    // schema through structured outputs: every property in `required`,
    // `additionalProperties: false`. Our schemas do neither, so flipping this
    // would turn working tools into rejected ones.
    assert_eq!(
        tools[0]["strict"], false,
        "strict: true would require schemas we do not write: {:?}",
        tools[0]
    );

    let mut empty = chat_input();
    empty.tools = Some(vec![]);
    assert!(OpenAiResponsesClient::build_tools(&empty).is_none());
}

#[test]
fn a_tool_result_becomes_a_function_call_output_not_a_tool_role() {
    // The live 400, in one assertion:
    //
    //   invalid type tool, supported values are assistant, system, developer
    //   and user
    //
    // Chat Completions carries a tool result as `role: "tool"`. The Responses
    // API has no such role and refuses the entire request — so the first turn
    // that ever used native calling died before executing anything.
    let mut input = chat_input();
    input.messages = vec![
        ChatMessage {
            role: "assistant".into(),
            content: String::new(),
            tool_calls: Some(vec![crate::llm::NativeToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            }]),
            ..ChatMessage::text("assistant", "")
        },
        ChatMessage {
            role: "tool".into(),
            content: "fn main() {}".into(),
            tool_call_id: Some("call_1".into()),
            ..ChatMessage::text("tool", "")
        },
    ];

    let items = OpenAiResponsesClient::build_input(&input, false, true);

    assert!(
        items.iter().all(|item| item["role"] != "tool"),
        "a tool role reaches the wire and the request is refused: {items:?}"
    );
    let call = items
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("the call itself is a sibling item");
    assert_eq!(call["call_id"], "call_1");
    assert_eq!(call["name"], "read_file");
    assert!(
        call["arguments"].is_string(),
        "arguments go as raw JSON text, not a parsed object: {call:?}"
    );
    let output = items
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .expect("the result is an output item");
    assert_eq!(output["call_id"], "call_1", "call_id is what pairs them");
    assert_eq!(output["output"], "fn main() {}");
}

#[test]
fn an_assistant_turn_that_only_called_tools_sends_no_empty_text() {
    // An empty content item is refused in its own right.
    let mut input = chat_input();
    input.messages = vec![ChatMessage {
        role: "assistant".into(),
        content: String::new(),
        tool_calls: Some(vec![crate::llm::NativeToolCall {
            id: "c1".into(),
            name: "list_dir".into(),
            arguments: serde_json::json!({}),
        }]),
        ..ChatMessage::text("assistant", "")
    }];

    let items = OpenAiResponsesClient::build_input(&input, false, true);

    assert!(
        items.iter().all(|item| item.get("content").is_none()),
        "an empty message went out anyway: {items:?}"
    );
    assert_eq!(items.len(), 1, "just the call: {items:?}");
}

#[test]
fn encrypted_reasoning_items_are_echoed_back_verbatim() {
    // The whole point of the Responses half of the round-trip: Blazer sends
    // `store: false`, so the server keeps nothing and the encrypted items are
    // the ONLY way reasoning survives a turn. They come back opaque — never
    // inspected, never rebuilt — or they stop decrypting on the other side.
    let item = serde_json::json!({
        "type": "reasoning",
        "id": "rs_abc123",
        "encrypted_content": "gAAAAABm7dQ...opaque-bytes...",
        "summary": [{"type": "summary_text", "text": "checking the cache"}],
    });
    let mut input = chat_input();
    input.messages[1].reasoning_trace = Some(ReasoningTrace::Encrypted {
        items: vec![item.clone()],
    });

    let items = OpenAiResponsesClient::build_input(&input, true, true);
    // The reasoning item keeps the provider's output order: it precedes the
    // assistant item it produced.
    assert_eq!(items.len(), 3);
    assert_eq!(
        items[1], item,
        "the encrypted item is handed back byte-identical"
    );
    assert_eq!(items[2]["role"], "assistant");
    assert_eq!(items[2]["content"][0]["type"], "output_text");
}

#[test]
fn reasoning_keeps_its_order_before_a_function_call_and_output() {
    let reasoning_a = serde_json::json!({
        "type": "reasoning", "id": "rs_a", "encrypted_content": "opaque-a", "summary": []
    });
    let reasoning_b = serde_json::json!({
        "type": "reasoning", "id": "rs_b", "encrypted_content": "opaque-b", "summary": []
    });
    let mut input = chat_input();
    input.messages = vec![
        ChatMessage::text("user", "do the work"),
        ChatMessage {
            role: "assistant".into(),
            content: String::new(),
            tool_calls: Some(vec![crate::llm::NativeToolCall {
                id: "call_1".into(),
                name: "todo_create".into(),
                arguments: serde_json::json!({"items": []}),
            }]),
            reasoning_trace: Some(ReasoningTrace::Encrypted {
                items: vec![reasoning_a.clone(), reasoning_b.clone()],
            }),
            ..ChatMessage::text("assistant", "")
        },
        ChatMessage {
            role: "tool".into(),
            content: "created".into(),
            tool_call_id: Some("call_1".into()),
            ..ChatMessage::text("tool", "")
        },
    ];

    let items = OpenAiResponsesClient::build_input(&input, true, true);
    let order: Vec<&str> = items
        .iter()
        .map(|item| {
            item.get("type")
                .and_then(Value::as_str)
                .or_else(|| item.get("role").and_then(Value::as_str))
                .unwrap_or("?")
        })
        .collect();
    assert_eq!(
        order,
        [
            "user",
            "reasoning",
            "reasoning",
            "function_call",
            "function_call_output"
        ]
    );
    assert_eq!(items[1], reasoning_a);
    assert_eq!(items[2], reasoning_b);
    assert_eq!(items[3]["call_id"], items[4]["call_id"]);
}

#[test]
fn without_a_trace_the_input_shape_is_unchanged() {
    // Regression guard for everyone who does not use reasoning: the input
    // items must be exactly what they were before the round-trip existed.
    let items = OpenAiResponsesClient::build_input(&chat_input(), true, true);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["role"], "user");
    assert_eq!(items[1]["role"], "assistant");
    assert!(items[1].get("encrypted_content").is_none());
}

#[test]
fn preserve_off_never_appends_encrypted_items() {
    // The toggle governs cost: off means the encrypted items do not travel
    // (each one is prompt tokens the model must pay for again).
    let mut input = chat_input();
    input.messages[1].reasoning_trace = Some(ReasoningTrace::Encrypted {
        items: vec![serde_json::json!({"type": "reasoning", "encrypted_content": "x"})],
    });
    let items = OpenAiResponsesClient::build_input(&input, false, true);
    assert_eq!(items.len(), 2, "off: no reasoning items on the wire");
}

#[test]
fn images_go_out_as_input_image_parts() {
    // The Responses API takes images as `input_image` parts sitting next to
    // `input_text`, not as a separate message — dropped silently before this.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foto.png");
    std::fs::write(&path, b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB`\x82").unwrap();
    let mut input = chat_input();
    input.messages = vec![ChatMessage::with_images(
        "user",
        "mira esto",
        vec![ImageAttachment::from_path(
            path.to_string_lossy().into_owned(),
        )],
    )];

    let items = OpenAiResponsesClient::build_input(&input, true, true);
    assert_eq!(items.len(), 1);
    let content = items[0]["content"].as_array().expect("content array");
    assert_eq!(content[0]["type"], "input_text");
    assert_eq!(content[0]["text"], "mira esto");
    assert_eq!(content[1]["type"], "input_image");
    assert_eq!(
        content[1]["image_url"],
        format!("data:image/png;base64,{}", B64.encode(b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB`\x82"))
    );
}

#[test]
fn images_are_noted_instead_of_sent_when_vision_is_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foto.png");
    std::fs::write(&path, b"PNG").unwrap();
    let image_path = path.to_string_lossy().into_owned();
    let mut input = chat_input();
    input.messages = vec![ChatMessage::with_images(
        "user",
        "mira esto",
        vec![ImageAttachment::from_path(image_path.clone())],
    )];

    let items = OpenAiResponsesClient::build_input(&input, true, false);
    let content = items[0]["content"].as_array().unwrap();
    assert!(content.iter().all(|part| part["type"] == "input_text"));
    assert!(
        content[1]["text"]
            .as_str()
            .unwrap()
            .contains("does not support vision"),
        "{content:?}"
    );
    assert!(content[1]["text"].as_str().unwrap().contains(&image_path));
}

#[test]
fn audio_and_video_are_noted_instead_of_sent() {
    // Neither the "image" nor a media part exists on this wire format's user
    // content today — both become a text note so nothing silently vanishes.
    let dir = tempfile::tempdir().unwrap();
    let audio_path = dir.path().join("nota.mp3");
    std::fs::write(&audio_path, b"ID3").unwrap();
    let mut input = chat_input();
    input.messages = vec![ChatMessage::with_images(
        "user",
        "escucha esto",
        vec![ImageAttachment::from_path(
            audio_path.to_string_lossy().into_owned(),
        )],
    )];

    let items = OpenAiResponsesClient::build_input(&input, true, true);
    let content = items[0]["content"].as_array().unwrap();
    assert!(content.iter().all(|part| part["type"] == "input_text"));
    let note = content[1]["text"].as_str().unwrap();
    assert!(note.contains("audio"), "{note}");
    assert!(note.contains("nota.mp3"), "{note}");
    assert!(note.contains("does not accept audio"), "{note}");
}

#[test]
fn an_unreadable_image_becomes_a_note_not_a_panic() {
    let mut input = chat_input();
    input.messages = vec![ChatMessage::with_images(
        "user",
        "mira esto",
        vec![ImageAttachment::from_path(
            "/does/not/exist/foto.png".to_string(),
        )],
    )];

    let items = OpenAiResponsesClient::build_input(&input, true, true);
    let content = items[0]["content"].as_array().unwrap();
    assert!(content.iter().all(|part| part["type"] == "input_text"));
    assert!(
        content[1]["text"]
            .as_str()
            .unwrap()
            .contains("could not be read"),
        "{content:?}"
    );
}

/// What a one-shot fake provider answered: the request head as it arrived
/// (request line and headers) and the request body.
struct Captured {
    head: String,
    body: String,
}

impl Captured {
    /// One request header's value, by case-insensitive name.
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim())
        })
    }
}

/// One-shot server that replies to the first POST with `sse` and hands back the
/// request head and body it captured.
async fn spawn_sse_server_capturing(
    sse: &'static str,
    extra_response_headers: &str,
) -> (String, tokio::task::JoinHandle<Captured>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let extra_response_headers = extra_response_headers.to_string();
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
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n{extra_response_headers}\r\n{}",
                        sse.len(),
                        sse
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.flush().await;
                    return Captured {
                        head: text[..head_end].to_string(),
                        body: text[head_end + 4..].to_string(),
                    };
                }
            }
        }
        Captured {
            head: String::new(),
            body: String::new(),
        }
    });
    (format!("http://{addr}"), handle)
}

/// One-shot server that replies to the first POST with `sse` and hands back the
/// request body it captured.
async fn spawn_sse_server(sse: &'static str) -> (String, tokio::task::JoinHandle<String>) {
    let (base, captured) = spawn_sse_server_capturing(sse, "").await;
    let handle = tokio::spawn(async move { captured.await.map(|c| c.body).unwrap_or_default() });
    (base, handle)
}

const SSE: &str = concat!(
    "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"planning\"}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}\n\n",
    "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read_file\"}}\n\n",
    "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":0,\"delta\":\"{\\\"path\\\":\\\"/tmp/x\\\"}\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":11,\"output_tokens\":7}}}\n\n",
);

const SSE_CACHED: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":27391,\"output_tokens\":200,\"input_tokens_details\":{\"cached_tokens\":26816}}}}\n\n",
);

/// Codex/Responses keeps the split too, under `input_tokens_details` — and,
/// unlike Anthropic, `input_tokens` already counts the cached part, so the
/// total stays whole and the slice rides on its own event, exactly like Chat
/// Completions.
#[tokio::test]
async fn a_completed_response_reports_its_cache_split_before_done() {
    let (base, server) = spawn_sse_server(SSE_CACHED).await;
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    server.abort();

    let done_index = events
        .iter()
        .position(|event| matches!(event, StreamEvent::Done { .. }))
        .unwrap_or_else(|| panic!("a stream must end in Done: {events:?}"));
    let (read, written) = events[..done_index]
        .iter()
        .rev()
        .find_map(|event| match event {
            StreamEvent::CacheUsage { read, written } => Some((*read, *written)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the response said where the prompt came from: {events:?}"));
    assert_eq!((read, written), (Some(26816), None));

    let StreamEvent::Done {
        tokens_evaluated, ..
    } = events[done_index]
    else {
        unreachable!("just matched it");
    };
    assert_eq!(tokens_evaluated, 27391);
}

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
            StreamEvent::ToolCallDelta { .. } => {}
            StreamEvent::Done {
                tokens_predicted,
                tokens_evaluated,
                ..
            } => done = Some((tokens_predicted, tokens_evaluated)),
            // Responses carries reasoning as encrypted items, not signed blocks.
            // This helper only collects text and calls, so the trace is ignored
            // here — the round-trip has its own tests.
            StreamEvent::Reasoning(_) => {}
            // Most providers report no subscription windows; this helper is
            // about text and calls either way.
            StreamEvent::Usage(_) => {}
            // The cache split is priced elsewhere; this helper only collects
            // text and calls.
            StreamEvent::CacheUsage { .. } => {}
            // Same for the provider's own diagnosis of it.
            StreamEvent::CacheDiagnostics(_) => {}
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
async fn a_variant_prompt_is_appended_once_to_the_instructions() {
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    let mut cfg = config(&base);
    cfg.model_name = Some("hearing-model".into());
    cfg.variant = Some(crate::variants::VariantBinding::with_prompt(
        "hearing-model+ear",
        None,
        Some("You receive audio.".into()),
    ));
    let client = OpenAiResponsesClient::new(cfg);

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(body["instructions"], "be terse\n\nYou receive audio.", "{body}");
}

#[tokio::test]
async fn a_variant_prompt_alone_becomes_the_instructions() {
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    let mut cfg = config(&base);
    cfg.model_name = Some("hearing-model".into());
    cfg.variant = Some(crate::variants::VariantBinding::with_prompt(
        "hearing-model+ear",
        None,
        Some("You receive audio.".into()),
    ));
    let client = OpenAiResponsesClient::new(cfg);

    let mut input = chat_input();
    input.system = String::new();
    let mut rx = client.stream_completion(input, CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(body["instructions"], "You receive audio.", "{body}");
}

/// What the relay forwards the upstream client is the request the TUI built:
/// a system prompt with the variant's text already appended at its end, and a
/// client with NO variant binding of its own (the relay rebuilds the call from
/// the forwarded body, it does not re-resolve the variant). The text must reach
/// the endpoint exactly once — neither dropped nor doubled.
#[tokio::test]
async fn a_relayed_variant_prompt_passes_through_once() {
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    // No `variant` on the config: this is the relay's upstream client, which
    // replays the system prompt the caller already built.
    let cfg = config(&base);
    let client = OpenAiResponsesClient::new(cfg);

    let mut input = chat_input();
    input.system = "be terse\n\nYou receive audio.".into();
    let mut rx = client.stream_completion(input, CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(body["instructions"], "be terse\n\nYou receive audio.", "{body}");
    assert_eq!(
        body["instructions"].as_str().unwrap().matches("You receive audio.").count(),
        1,
        "{body}"
    );
}

#[tokio::test]
async fn per_turn_effort_overrides_the_model_wide_setting() {
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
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
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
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

#[tokio::test]
async fn a_reasoning_request_asks_for_the_encrypted_items() {
    // The `include` ask is what makes the reasoning items arrive at all: the
    // API omits them by default, and with `store: false` the items are the only
    // way reasoning survives a turn.
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(
        body["include"],
        serde_json::json!(["reasoning.encrypted_content"]),
        "the encrypted items must be asked for"
    );
}

#[tokio::test]
async fn a_non_reasoning_request_does_not_ask_for_the_items() {
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert!(
        body.get("include").is_none(),
        "no reasoning on the request, no include ask"
    );
}

#[tokio::test]
async fn reasoning_items_from_the_stream_are_captured_verbatim() {
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"encrypted_content\":\"gAAAAABm-opaque-\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"checking\"}]}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut captured: Option<ReasoningTrace> = None;
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Reasoning(trace) = event {
            captured = Some(trace);
        }
    }

    let ReasoningTrace::Encrypted { items } = captured.expect("reasoning item captured") else {
        panic!("the captured trace must be the Encrypted variant");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["type"], "reasoning");
    assert_eq!(items[0]["id"], "rs_1");
    assert_eq!(
        items[0]["encrypted_content"], "gAAAAABm-opaque-",
        "the encrypted blob is not inspected or rewritten"
    );
}

#[tokio::test]
async fn the_encrypted_blob_is_taken_from_done_not_from_added() {
    // Measured against OpenCode Zen's Muse on 2026-09-11: `added` carries the
    // item with NO `encrypted_content` and `done` carries 5522 bytes of it.
    // Listening only to `added` replayed an empty shell on every following
    // turn — the round-trip this mechanism exists for was sending nothing back.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"status\":\"in_progress\",\"summary\":[]}}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"status\":\"completed\",\"summary\":[],\"encrypted_content\":\"gAAAAABm-real-blob-\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut captured: Option<ReasoningTrace> = None;
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Reasoning(trace) = event {
            captured = Some(trace);
        }
    }

    let ReasoningTrace::Encrypted { items } = captured.expect("reasoning item captured") else {
        panic!("the captured trace must be the Encrypted variant");
    };
    assert_eq!(items.len(), 1, "one item, not one per event: {items:?}");
    assert_eq!(
        items[0]["encrypted_content"], "gAAAAABm-real-blob-",
        "the blob from `done` won over the shell from `added`"
    );
    assert_eq!(items[0]["status"], "completed");
}

#[tokio::test]
async fn a_reasoning_item_that_never_completes_still_replays_what_arrived() {
    // A stream cut short after `added` leaves a shell. Keeping it beats
    // dropping it: the provider is the only reader of these, and an item it
    // recognises by id is more use than a gap.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_9\",\"summary\":[]}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut captured: Option<ReasoningTrace> = None;
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Reasoning(trace) = event {
            captured = Some(trace);
        }
    }

    let ReasoningTrace::Encrypted { items } = captured.expect("reasoning item captured") else {
        panic!("the captured trace must be the Encrypted variant");
    };
    assert_eq!(items[0]["id"], "rs_9");
}

#[test]
fn the_chatgpt_plan_never_receives_a_temperature() {
    // It answers `400 {"detail":"Unsupported parameter: temperature"}` and
    // refuses the turn outright. The old guard only skipped temperature when a
    // reasoning effort was SET, so choosing effort `none` — which reads as
    // "just answer me" — was exactly what made every request fail.
    //
    // Both paths, because both are the plan: the old endpoint on `chatgpt.com`
    // and the official one, which lives on `api.openai.com` and can only be
    // recognised by the credential's flag (lote 86).
    assert!(!accepts_temperature(is_chatgpt_subscription(
        "https://chatgpt.com/backend-api/codex/responses",
        false
    )));
    assert!(!accepts_temperature(is_chatgpt_subscription(
        "https://api.openai.com/v1/responses",
        true
    )));
}

#[test]
fn the_same_host_without_the_flag_is_the_plain_api() {
    // The point of the flag: `api.openai.com` serves the plan AND the ordinary
    // Responses API, so a host test would either guard the wrong requests or
    // let the plan's through. The credential decides, not the address.
    assert!(accepts_temperature(is_chatgpt_subscription(
        "https://api.openai.com/v1/responses",
        false
    )));
}

#[test]
fn every_other_responses_endpoint_still_gets_one() {
    assert!(accepts_temperature(is_chatgpt_subscription(
        "https://opencode.ai/zen/v1/responses",
        false
    )));
    assert!(accepts_temperature(is_chatgpt_subscription(
        "http://localhost:8081/v1/responses",
        false
    )));
}

#[tokio::test]
async fn the_chatgpt_subscription_never_receives_a_max_output_tokens() {
    // Same endpoint, same shape of refusal as temperature:
    // `400 {"detail":"Unsupported parameter: max_output_tokens"}`.
    //
    // It only ever showed up on compaction (reported live 2026-09-14:
    // "Automatic compaction failed"), because an ordinary turn sends no output
    // cap while compaction sets an explicit budget. A session on this provider
    // therefore could NEVER compact — it just grew until it hit the wall.
    //
    // This asserts on the BODY WE SEND, not on the predicate: a test that only
    // checks `accepts_max_output_tokens` passes just as happily when nothing
    // calls it, which is precisely the wiring that was missing.
    //
    // The flag is the marker, so a local mock can stand in for the real
    // endpoint and still take the production branch (lote 86: the host stopped
    // being the answer the day the plan moved to `api.openai.com`).
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    let mut cfg = config(&format!("{base}/v1/responses"));
    cfg.chatgpt_plan = true;
    cfg.max_tokens = Some(4096);
    let client = OpenAiResponsesClient::new(cfg);

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert!(
        body.get("max_output_tokens").is_none(),
        "the ChatGPT subscription refuses this field outright; body was {body}"
    );
}

#[tokio::test]
async fn every_other_responses_endpoint_still_gets_its_output_cap() {
    let (base, server) =
        spawn_sse_server("data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n")
            .await;
    let mut cfg = config(&base);
    cfg.max_tokens = Some(4096);
    let client = OpenAiResponsesClient::new(cfg);

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    while rx.recv().await.is_some() {}

    let body: serde_json::Value = serde_json::from_str(&server.await.unwrap()).unwrap();
    assert_eq!(
        body["max_output_tokens"], 4096,
        "every real Responses endpoint accepts the cap — it must survive there"
    );
}

#[tokio::test]
async fn a_summary_delivered_whole_is_shown_as_thinking() {
    // Measured against Muse on 2026-09-11: the summary arrives inside the
    // `output_item.done` item, never as `reasoning_summary_text.delta`. The
    // parser listened only for the deltas, so a turn that reasoned for 458
    // tokens reported "thinking 0" and showed nothing — asked for, billed,
    // dropped.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Multiplicando paso a paso.\"}],\"encrypted_content\":\"blob\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"391\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Token { content } = event {
            text.push_str(&content);
        }
    }

    assert!(
        text.contains("<think>Multiplicando paso a paso.</think>"),
        "the summary was shown: {text:?}"
    );
    assert!(text.contains("391"), "and the answer still came through");
}

#[tokio::test]
async fn several_summary_entries_become_separate_thinking_blocks() {
    // `summary` is an array because the model may reason in separate passes.
    // Running them together would read as one confused thought.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Primero.\"},{\"type\":\"summary_text\",\"text\":\"Después.\"}]}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Token { content } = event {
            text.push_str(&content);
        }
    }

    // One block, entries separated by a blank line. A tag pair per entry ran
    // `**A**` and `**B**` together into `**A****B**`, which markdown reads as a
    // single unterminated run — seen live on 2026-09-12.
    assert_eq!(text, "<think>Primero.\n\nDespués.</think>");
}

#[tokio::test]
async fn streamed_summary_parts_are_separated_not_run_together() {
    // ChatGPT does not send its summary in one item — it sends these deltas,
    // one per PART, each opening with its own `**heading**`. Appending them raw
    // produced `**A****B**`, which markdown reads as a single unterminated bold
    // run that mangles everything after it. Seen live 2026-09-12 against
    // chatgpt.com/backend-api/codex/responses.
    // Frame shapes copied from a real capture against
    // chatgpt.com/backend-api/codex/responses, including the `summary_part.added`
    // that announces each part — the boundary this relies on.
    const SSE: &str = concat!(
        "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":0,\"part\":{\"type\":\"summary_text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"**Planning swarm-based repo analysis**\"}\n\n",
        "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":1,\"part\":{\"type\":\"summary_text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"**Preparing to read AGENTS.md**\"}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Voy a leer las instrucciones.\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Token { content } = event {
            text.push_str(&content);
        }
    }

    assert!(
        !text.contains("****"),
        "two headings ran together: {text:?}"
    );
    assert_eq!(
        text,
        "<think>**Planning swarm-based repo analysis**\n\n**Preparing to read AGENTS.md**</think>Voy a leer las instrucciones."
    );
}

#[tokio::test]
async fn a_streamed_summary_after_the_answer_is_dropped_not_printed() {
    // The same rule as the item path, on the arm ChatGPT actually uses. These
    // models reason, speak, and reason AGAIN, so this is the common case here
    // and not an edge — the guard existed only on `output_item.done`, which is
    // why the answer kept arriving with `<think>…</think>` inside it.
    const SSE: &str = concat!(
        "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":0,\"part\":{\"type\":\"summary_text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"**Planning**\"}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Voy a leer las instrucciones.\"}\n\n",
        "data: {\"type\":\"response.reasoning_summary_part.added\",\"summary_index\":1,\"part\":{\"type\":\"summary_text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"**Correcting tool call execution**\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Token { content } = event {
            text.push_str(&content);
        }
    }

    assert!(
        !text.contains("Correcting tool call execution"),
        "late reasoning reached the answer: {text:?}"
    );
    assert_eq!(
        text,
        "<think>**Planning**</think>Voy a leer las instrucciones."
    );
}

#[tokio::test]
async fn a_summary_arriving_after_the_answer_is_dropped_not_printed() {
    // A turn with tool calls reasons AGAIN once the answer has begun. A
    // `<think>` opened at that point reaches a renderer whose thinking block is
    // already closed, so the tags land in the reply as literal text — which is
    // exactly what was seen on a real turn. Losing a late summary beats printing markup into
    // the answer.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Voy a revisar el plan.\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":1,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_2\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"Corrigiendo la llamada\"}]}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Token { content } = event {
            text.push_str(&content);
        }
    }

    assert!(!text.contains("<think>"), "no stray markup: {text:?}");
    assert_eq!(text, "Voy a revisar el plan.");
}

#[tokio::test]
async fn a_streamed_summary_is_not_repeated_by_the_item() {
    // Providers that DO stream the summary must not then get it a second time
    // from `done` — the reader would see the same thought twice.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"pensando\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"pensando\"}]}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Token { content } = event {
            text.push_str(&content);
        }
    }

    assert_eq!(text.matches("pensando").count(), 1, "shown once: {text:?}");
}

#[tokio::test]
async fn an_empty_summary_produces_no_thinking_block_at_all() {
    // The state on `output_item.added`, and on any request that did not ask
    // for a summary. An empty `<think></think>` renders as a stray block.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[],\"encrypted_content\":\"blob\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut text = String::new();
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Token { content } = event {
            text.push_str(&content);
        }
    }

    assert!(!text.contains("<think>"), "no stray block: {text:?}");
}

#[tokio::test]
async fn two_distinct_reasoning_items_are_both_kept() {
    // The de-duplication keys on id, so it must not collapse a turn that
    // genuinely reasoned twice into one item.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_a\",\"encrypted_content\":\"aaa\"}}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"output_index\":2,\"item\":{\"type\":\"reasoning\",\"id\":\"rs_b\",\"encrypted_content\":\"bbb\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut captured: Option<ReasoningTrace> = None;
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Reasoning(trace) = event {
            captured = Some(trace);
        }
    }

    let ReasoningTrace::Encrypted { items } = captured.expect("reasoning items captured") else {
        panic!("the captured trace must be the Encrypted variant");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["encrypted_content"], "aaa");
    assert_eq!(items[1]["encrypted_content"], "bbb");
}

#[tokio::test]
async fn a_finished_message_item_is_not_mistaken_for_reasoning() {
    // `output_item.done` fires for messages too. Sweeping those into the
    // reasoning trace would replay the assistant's own text as an opaque
    // provider item.
    const ITEM_SSE: &str = concat!(
        "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"hola\"}]}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n",
    );
    let (base, _server) = spawn_sse_server(ITEM_SSE).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut captured: Option<ReasoningTrace> = None;
    while let Some(event) = rx.recv().await {
        if let StreamEvent::Reasoning(trace) = event {
            captured = Some(trace);
        }
    }

    assert!(
        captured.is_none(),
        "a message item is not reasoning: {captured:?}"
    );
}

// ── Salvage from the terminal event ──────────────────────────────────────────
//
// Observed on 2026-09-11 against OpenCode Zen's Muse: a turn reported
// "out: 127" tokens and rendered "el modelo no devolvió texto", because the
// stream carried no `output_text.delta` and the parser read only `usage` off
// `response.completed`. The answer was in the event we threw away.

#[test]
fn text_is_recovered_when_no_delta_ever_arrived() {
    let event = serde_json::json!({
        "type": "response.completed",
        "response": {
            "output": [
                {"type": "message", "role": "assistant", "content": [
                    {"type": "output_text", "text": "hola, "},
                    {"type": "output_text", "text": "qué tal"}
                ]}
            ],
            "usage": {"input_tokens": 10, "output_tokens": 127}
        }
    });

    assert_eq!(final_output_text(&event).as_deref(), Some("hola, qué tal"));
}

#[test]
fn reasoning_only_output_yields_no_text_rather_than_an_empty_token() {
    // A response that reasoned and said nothing is a real outcome. Emitting an
    // empty token for it would add a blank assistant turn to the transcript.
    let event = serde_json::json!({
        "type": "response.completed",
        "response": {
            "output": [{"type": "reasoning", "summary": [], "encrypted_content": "gAAA"}],
            "usage": {"output_tokens": 127}
        }
    });

    assert!(final_output_text(&event).is_none());
}

#[test]
fn a_refusal_is_not_passed_off_as_the_answer() {
    // Refusals ride on their own content type. Sweeping them into the text
    // would present the provider's reason for declining as the model's reply.
    let event = serde_json::json!({
        "type": "response.completed",
        "response": {
            "output": [{"type": "message", "content": [
                {"type": "refusal", "refusal": "no puedo ayudar con eso"}
            ]}]
        }
    });

    assert!(final_output_text(&event).is_none());
}

#[test]
fn a_terminal_event_without_an_output_array_is_not_a_panic() {
    // `response.incomplete` on a cut-off turn can arrive with usage and
    // nothing else.
    let event = serde_json::json!({
        "type": "response.incomplete",
        "response": {"usage": {"output_tokens": 3}}
    });

    assert!(final_output_text(&event).is_none());
    let mut calls = BTreeMap::new();
    salvage_final_calls(&event, &mut calls);
    assert!(calls.is_empty());
}

#[test]
fn tool_calls_are_recovered_from_the_terminal_event_too() {
    // Same failure mode, worse consequence: a dropped tool call is a turn that
    // silently does nothing instead of one that renders blank.
    let event = serde_json::json!({
        "type": "response.completed",
        "response": {
            "output": [
                {"type": "reasoning", "encrypted_content": "gAAA"},
                {"type": "function_call", "call_id": "call_1", "name": "read_file",
                 "arguments": "{\"path\":\"a.md\"}"}
            ]
        }
    });

    let mut calls = BTreeMap::new();
    salvage_final_calls(&event, &mut calls);

    assert_eq!(calls.len(), 1);
    let call = calls.get(&1).expect("keyed by position in output");
    assert_eq!(call.id, "call_1");
    assert_eq!(call.name, "read_file");
    assert_eq!(call.arguments, "{\"path\":\"a.md\"}");
}

// ── Stream limits and empty-stream diagnosis ────────────────────────────────
//
// Same contract as the chat clients: a stalled provider ends the turn with the
// limit that tripped, and a stream with no answer says why.

mod stream_limits {
    use super::*;
    use crate::stream_guard::test_server::{spawn, Step};
    use crate::stream_guard::StreamLimits;
    use std::time::Duration;

    fn client(base_url: String) -> OpenAiResponsesClient {
        OpenAiResponsesClient::new(ProviderConfig {
            stream_limits: StreamLimits {
                first_byte: Duration::from_millis(250),
                silence: Duration::from_millis(250),
            },
            ..config(&base_url)
        })
    }

    async fn run(url: String) -> Vec<StreamEvent> {
        let mut rx = client(url).stream_completion(chat_input(), CancellationToken::new());
        let mut events = Vec::new();
        loop {
            let event = match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(_) => panic!("the stream hung; got {events:?}"),
            };
            let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    }

    fn error_of(events: &[StreamEvent]) -> String {
        match events.last() {
            Some(StreamEvent::Error { message }) => message.clone(),
            other => panic!("expected a terminal Error, got {other:?} in {events:?}"),
        }
    }

    #[tokio::test]
    async fn no_response_at_all_trips_the_first_byte_limit() {
        let events = run(spawn(vec![Step::Hang]).await).await;
        assert!(error_of(&events).contains("first-byte"));
        let events = run(spawn(vec![Step::Head, Step::Hang]).await).await;
        assert!(error_of(&events).contains("first-byte"));
    }

    #[tokio::test]
    async fn a_stall_mid_stream_trips_the_silence_limit() {
        let url = spawn(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_text.delta\",\"delta\":\"par\"}\n\n"),
            Step::Hang,
        ])
        .await;
        let events = run(url).await;
        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::Token { content } if content == "par")),
            "{events:?}"
        );
        assert!(error_of(&events).contains("silent"));
    }

    #[tokio::test]
    async fn reasoning_deltas_count_as_activity() {
        let url = spawn(vec![
            Step::Head,
            Step::Sleep(Duration::from_millis(150)),
            Step::Write(
                "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"a\"}\n\n",
            ),
            Step::Sleep(Duration::from_millis(150)),
            Step::Write(": keep-alive\n\n"),
            Step::Sleep(Duration::from_millis(150)),
            Step::Write("data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n"),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;
        let events = run(url).await;
        assert!(
            matches!(events.last(), Some(StreamEvent::Done { .. })),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn reasoning_only_is_reported() {
        let url = spawn(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"seven c\"}\n\n"),
            Step::Write("data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n"),
        ])
        .await;
        let message = error_of(&run(url).await);
        assert!(message.contains("only produced reasoning"), "{message}");
        assert!(message.contains("7 characters"), "{message}");
        // The provider's `max_output_tokens` reaches the diagnosis in the word
        // the agent loop reads (see `cut_finish_reason`).
        assert!(message.contains("finish reason: length"), "{message}");
    }

    #[tokio::test]
    async fn hidden_reasoning_only_is_reported_as_hidden() {
        let url = spawn(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"r1\",\"summary\":[],\"encrypted_content\":\"zz\"}}\n\n"),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;
        let message = error_of(&run(url).await);
        assert!(
            message.contains("only produced reasoning") && message.contains("hidden"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn an_error_object_inside_a_200_is_surfaced_in_every_shape() {
        for frame in [
            "data: {\"type\":\"error\",\"error\":{\"message\":\"boom\",\"type\":\"server_error\"}}\n\n",
            "data: {\"error\":{\"message\":\"boom\"}}\n\n",
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"boom\"}}}\n\n",
        ] {
            let url = spawn(vec![Step::Head, Step::Write(frame), Step::Close]).await;
            let message = error_of(&run(url).await);
            assert!(message.contains("boom"), "{frame}: {message}");
            assert!(message.contains("error inside the stream"), "{frame}: {message}");
        }
    }

    #[tokio::test]
    async fn a_stream_that_closes_with_nothing_says_so() {
        let message = error_of(&run(spawn(vec![Step::Head, Step::Close]).await).await);
        assert!(message.contains("closed with nothing"), "{message}");
    }
}

mod prompt_cache {
    use super::*;

    const ONE_COMPLETED: &str =
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n";

    /// Drain a stream to its end; the body is what the fake server kept.
    pub(super) async fn body_of(input: ChatInput) -> serde_json::Value {
        let (base, server) = spawn_sse_server(ONE_COMPLETED).await;
        let client = OpenAiResponsesClient::new(config(&base));
        let mut rx = client.stream_completion(input, CancellationToken::new());
        while rx.recv().await.is_some() {}
        serde_json::from_str(&server.await.unwrap()).unwrap()
    }

    /// The ChatGPT subscription answers with `store: false` and, without a
    /// `prompt_cache_key`, cannot tell two turns of one conversation apart:
    /// `prefix intact; 11/13 messages shared with the previous call
    /// input=13126 cached=Some(0) hit=0%` on every call of 2026-12-02, and
    /// «caché 3 %» across 11 calls. Codex sends the session id there
    /// (`codex-rs/core/src/client.rs`, `session_derived_cache_key`), and a
    /// field the endpoint does not want is the one thing this endpoint is
    /// known to refuse outright — so the id goes in, exactly as Codex sends it.
    #[tokio::test]
    async fn the_conversation_id_travels_as_the_prompt_cache_key() {
        let mut input = chat_input();
        input.session_id = Some("conv-7c19ddf3".into());
        let body = body_of(input).await;
        assert_eq!(
            body["prompt_cache_key"], "conv-7c19ddf3",
            "the conversation's own id, or the endpoint has no way to find the \
             prefix it cached a moment ago: {body}"
        );
        // The conversation id is Blazer's, not the provider's: it must not
        // travel as anything else.
        assert!(body.get("session_id").is_none(), "{body}");
    }

    /// A sub-agent starts with its parent's system prompt and the head of its
    /// conversation, so its parent's cached prefix is the one worth reusing —
    /// Codex keys it as `<origin>:<parent thread>`, and Blazer's origin for a
    /// child is `subagent`.
    #[tokio::test]
    async fn a_subagent_names_its_parent_in_the_cache_key() {
        let mut input = chat_input();
        input.session_id = Some("child-1".into());
        input.session_parent = Some("parent-9".into());
        let body = body_of(input).await;
        assert_eq!(body["prompt_cache_key"], "subagent:parent-9", "{body}");
    }

    /// A caller that does not know its conversation sends no key at all rather
    /// than an empty one: a blank `prompt_cache_key` would put every such
    /// request in the same bucket.
    #[tokio::test]
    async fn no_conversation_means_no_cache_key() {
        let body = body_of(chat_input()).await;
        assert!(body.get("prompt_cache_key").is_none(), "{body}");
    }

    /// The key derivation itself, without a server: the two shapes Codex has,
    /// and the blanks that must degrade to nothing.
    #[test]
    fn the_key_is_the_session_or_the_subagents_parent() {
        assert_eq!(prompt_cache_key(Some("s1"), None).as_deref(), Some("s1"));
        assert_eq!(
            prompt_cache_key(Some("s1"), Some("p1")).as_deref(),
            Some("subagent:p1")
        );
        assert_eq!(prompt_cache_key(Some("  "), None), None);
        assert_eq!(prompt_cache_key(None, Some(" ")), None);
        assert_eq!(prompt_cache_key(None, None), None);
    }
}

/// The headers the ChatGPT subscription derives its cache affinity from.
///
/// `prompt_cache_key` was not enough: on 2026-12-03 `gpt-6.2-sol` missed its
/// cache on every call while `gpt-6.1-terra` hit 96-98 %, with the same client,
/// the same server and a byte-identical request head. Codex sends three more
/// headers — `session-id`, `thread-id` and `x-client-request-id`
/// (`codex-api/src/requests/headers.rs`, `endpoint/responses.rs`) — and its own
/// comment says why: «ChatGPT derives cache affinity from the Responses
/// session-id header» (`core/src/client.rs`). Blazer sent none of them.
mod cache_affinity {
    use super::*;
    use crate::llm::TurnState;

    const ONE_COMPLETED: &str =
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n";

    async fn capture_of(input: ChatInput) -> Captured {
        capture_with(input, "").await
    }

    async fn capture_with(input: ChatInput, response_headers: &str) -> Captured {
        let sse: &'static str = ONE_COMPLETED;
        let (base, server) = spawn_sse_server_capturing(sse, response_headers).await;
        // The subscription's own shape: the headers only exist for it.
        let client = OpenAiResponsesClient::new(config(&format!("{base}/backend-api/codex")));
        let mut rx = client.stream_completion(input, CancellationToken::new());
        while rx.recv().await.is_some() {}
        server.await.unwrap()
    }

    #[tokio::test]
    async fn a_request_carries_the_three_headers_codex_sends() {
        let mut input = chat_input();
        input.session_id = Some("conv-7c19ddf3".into());
        let captured = capture_of(input).await;
        assert_eq!(
            captured.header("session-id"),
            Some("conv-7c19ddf3"),
            "the session id is what ChatGPT routes the cache by: {}",
            captured.head
        );
        assert_eq!(
            captured.header("thread-id"),
            Some("conv-7c19ddf3"),
            "one conversation is one thread here: {}",
            captured.head
        );
        let request_id = captured
            .header("x-client-request-id")
            .unwrap_or_else(|| panic!("no x-client-request-id: {}", captured.head));
        assert!(!request_id.trim().is_empty(), "{}", captured.head);
    }

    /// A sub-agent starts on its parent's cached prefix, so it must not name a
    /// session of its own: Codex sends the parent's ids for a child, and Blazer
    /// already keys the cache as `subagent:<parent>`.
    #[tokio::test]
    async fn a_subagent_names_its_parents_session_and_thread() {
        let mut input = chat_input();
        input.session_id = Some("child-1".into());
        input.session_parent = Some("parent-9".into());
        let captured = capture_of(input).await;
        assert_eq!(captured.header("session-id"), Some("parent-9"), "{}", captured.head);
        assert_eq!(captured.header("thread-id"), Some("parent-9"), "{}", captured.head);
    }

    /// A request with no conversation says so by sending nothing, rather than
    /// by claiming a session every other such request would share.
    #[tokio::test]
    async fn no_conversation_means_no_affinity_headers() {
        let captured = capture_of(chat_input()).await;
        assert!(captured.header("session-id").is_none(), "{}", captured.head);
        assert!(captured.header("thread-id").is_none(), "{}", captured.head);
        assert!(captured.header("x-client-request-id").is_none(), "{}", captured.head);
    }

    /// `x-client-request-id` identifies the request, not the conversation: two
    /// calls of one session must not look like a retry of each other.
    #[tokio::test]
    async fn every_request_gets_its_own_client_request_id() {
        let mut first = chat_input();
        first.session_id = Some("conv-1".into());
        let mut second = chat_input();
        second.session_id = Some("conv-1".into());
        let a = capture_of(first).await;
        let b = capture_of(second).await;
        assert_ne!(
            a.header("x-client-request-id"),
            b.header("x-client-request-id"),
            "{} / {}",
            a.head,
            b.head
        );
    }

    /// `x-codex-turn-state` is a sticky-routing token: the endpoint answers the
    /// first request of a turn with it and the client replays it on every later
    /// request of that same turn (`core/src/client.rs`: «must be replayed for
    /// all requests within the same turn», and sending it across turns «can
    /// cause routing bugs»).
    #[tokio::test]
    async fn the_turn_state_is_captured_and_replayed_within_the_turn() {
        let turn = TurnState::new();
        let mut first = chat_input();
        first.session_id = Some("conv-1".into());
        first.turn_state = Some(turn.clone());
        let captured = capture_with(first, "x-codex-turn-state: route-77\r\n").await;
        assert!(
            captured.header("x-codex-turn-state").is_none(),
            "the turn's first request has no token to replay yet: {}",
            captured.head
        );
        assert_eq!(
            turn.token().as_deref(),
            Some("route-77"),
            "the answer's routing token never reached the client"
        );

        let mut second = chat_input();
        second.session_id = Some("conv-1".into());
        second.turn_state = Some(turn.clone());
        let captured = capture_of(second).await;
        assert_eq!(
            captured.header("x-codex-turn-state"),
            Some("route-77"),
            "every later request of the turn replays it: {}",
            captured.head
        );

        // A new turn is a new cell, and the old token must not travel.
        let mut next_turn = chat_input();
        next_turn.session_id = Some("conv-1".into());
        next_turn.turn_state = Some(TurnState::new());
        let captured = capture_of(next_turn).await;
        assert!(
            captured.header("x-codex-turn-state").is_none(),
            "a token from a finished turn must not leak into the next: {}",
            captured.head
        );
    }

    /// Codex sends these four only to OpenAI. A third-party `/responses` — a
    /// local runtime, a gateway, another vendor — has no use for our
    /// conversation id, and it is not its business. Lote 71 sent them to every
    /// endpoint; this test pins them to the subscription and the OpenAI API.
    #[tokio::test]
    async fn another_provider_gets_none_of_the_affinity_headers() {
        let sse: &'static str = ONE_COMPLETED;
        let (base, server) = spawn_sse_server_capturing(sse, "").await;
        let mut input = chat_input();
        input.session_id = Some("conv-7c19ddf3".into());
        let turn = TurnState::new();
        turn.remember("route-77");
        input.turn_state = Some(turn);
        // The plain endpoint the helper builds: no Codex backend path, no
        // OpenAI host.
        let client = OpenAiResponsesClient::new(config(&base));
        let mut rx = client.stream_completion(input, CancellationToken::new());
        while rx.recv().await.is_some() {}
        let captured = server.await.unwrap();
        for header in [
            "session-id",
            "thread-id",
            "x-client-request-id",
            "x-codex-turn-state",
        ] {
            assert!(
                captured.header(header).is_none(),
                "{header} went to a provider that is not OpenAI: {}",
                captured.head
            );
        }
    }

    /// The rule itself: the subscription's backend path and the public API,
    /// nothing else.
    #[test]
    fn only_openai_endpoints_are_told_the_conversation() {
        assert!(carries_codex_affinity(
            "https://chatgpt.com/backend-api/codex/responses"
        ));
        assert!(carries_codex_affinity(
            "https://api.openai.com/v1/responses"
        ));
        assert!(!carries_codex_affinity(
            "https://api.mistral.ai/v1/responses"
        ));
        assert!(!carries_codex_affinity(
            "http://127.0.0.1:8080/v1/responses"
        ));
    }
}

// ── The frames as a subscription really sends them ──────────────────────────
//
// Everything here is a fake provider on a socket, so nothing touches the
// network. What is being pinned is the set of shapes the real endpoint uses and
// that the translator used to answer with nothing:
//
// - an event whose payload is spread over several `data:` lines (SSE joins them
//   with a newline; reading line by line threw the whole event away);
// - the text that only ever arrives whole, on `response.output_text.done` or on
//   the finished `message` item (codex reads `output_item.done`, not the
//   deltas, for this);
// - the summary that only arrives whole, on `response.reasoning_summary_text.done`;
// - a function call whose arguments arrive complete on `…function_call_arguments.done`
//   or on the finished item, after the deltas stopped in the middle;
// - and a stream that ends in the middle of a sentence, which must not look
//   like a finished answer.

mod real_frames {
    use super::*;
    use crate::stream_guard::test_server::{spawn, Step};

    async fn events_of(steps: Vec<Step>) -> Vec<StreamEvent> {
        let url = spawn(steps).await;
        let mut rx = OpenAiResponsesClient::new(config(&url))
            .stream_completion(chat_input(), CancellationToken::new());
        let mut events = Vec::new();
        while let Some(event) = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("the client hung")
        {
            let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    }

    fn text_of(events: &[StreamEvent]) -> String {
        events
            .iter()
            .filter_map(|event| match event {
                StreamEvent::Token { content } => Some(content.as_str()),
                _ => None,
            })
            .collect()
    }

    fn calls_of(events: &[StreamEvent]) -> Vec<NativeToolCall> {
        events
            .iter()
            .find_map(|event| match event {
                StreamEvent::ToolCalls(calls) => Some(calls.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn error_of(events: &[StreamEvent]) -> String {
        match events.last() {
            Some(StreamEvent::Error { message }) => message.clone(),
            other => panic!("expected a terminal Error, got {other:?} in {events:?}"),
        }
    }

    /// SSE allows one event to arrive as several `data:` lines, and the reader
    /// joins them with a newline. Parsing each line on its own made both halves
    /// unparseable JSON, so the event — and the text in it — was skipped.
    #[tokio::test]
    async fn a_frame_split_across_two_data_lines_is_still_one_event() {
        let events = events_of(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_text.delta\",\n"),
            Step::Write("data: \"delta\":\"hola\"}\n\n"),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;

        assert_eq!(text_of(&events), "hola", "{events:?}");
    }

    /// The whole answer, in the event that exists to carry it whole. A provider
    /// that sends no deltas at all still answered.
    #[tokio::test]
    async fn the_whole_answer_arrives_on_output_text_done() {
        let events = events_of(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_text.done\",\"text\":\"hola entero\"}\n\n"),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;

        assert_eq!(text_of(&events), "hola entero", "{events:?}");
    }

    /// The same, on the finished `message` item — the shape codex reads its
    /// answer from. Ignoring it lost a message that had already arrived.
    #[tokio::test]
    async fn a_message_item_that_only_arrives_finished_is_not_lost() {
        let events = events_of(vec![
            Step::Head,
            Step::Write(
                "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\
                 \"id\":\"m1\",\"content\":[{\"type\":\"output_text\",\"text\":\"hola entero\"}]}}\n\n",
            ),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;

        assert_eq!(text_of(&events), "hola entero", "{events:?}");
    }

    /// A summary that never streamed, only delivered whole at the end.
    #[tokio::test]
    async fn a_summary_that_only_arrives_finished_is_not_lost() {
        let events = events_of(vec![
            Step::Head,
            Step::Write(
                "data: {\"type\":\"response.output_item.added\",\"item\":\
                 {\"type\":\"reasoning\",\"id\":\"r1\",\"summary\":[]}}\n\n",
            ),
            Step::Write(
                "data: {\"type\":\"response.reasoning_summary_text.done\",\"item_id\":\"r1\",\
                 \"summary_index\":0,\"text\":\"pensando\"}\n\n",
            ),
            Step::Write("data: {\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}\n\n"),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;

        // The opening tag is what makes the renderer read all of this as a
        // reasoning block; without it "thinking" lands in the answer itself.
        assert_eq!(text_of(&events), "<think>pensando</think>hola", "{events:?}");
    }

    /// The arguments, whole, in the event that says they are finished. The
    /// deltas stopped mid-string — which is what the live capture shows
    /// ("EOF while parsing a string at line 1 column 45") — and the complete
    /// copy was in the very next frame, ignored.
    #[tokio::test]
    async fn arguments_that_only_arrive_whole_are_not_cut() {
        let events = events_of(vec![
            Step::Head,
            Step::Write(
                "data: {\"type\":\"response.output_item.added\",\"output_index\":1,\"item\":\
                 {\"type\":\"function_call\",\"call_id\":\"c1\",\"name\":\"bash\"}}\n\n",
            ),
            Step::Write(
                "data: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":1,\
                 \"delta\":\"{\\\"command\\\":\\\"ls\"}\n\n",
            ),
            Step::Write(
                "data: {\"type\":\"response.function_call_arguments.done\",\"output_index\":1,\
                 \"arguments\":\"{\\\"command\\\":\\\"ls -la\\\"}\"}\n\n",
            ),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;

        let calls = calls_of(&events);
        assert_eq!(calls.len(), 1, "{events:?}");
        assert_eq!(calls[0].name, "bash");
        assert_eq!(
            calls[0].arguments,
            serde_json::json!({"command": "ls -la"}),
            "the whole arguments win over the cut ones: {events:?}"
        );
    }

    /// A call that was only ever announced finished. Codex takes its calls from
    /// `output_item.done`; here the finished item was read only for reasoning,
    /// so a provider that skips `output_item.added` lost the call altogether.
    #[tokio::test]
    async fn a_finished_function_call_item_is_a_call_even_without_added() {
        let events = events_of(vec![
            Step::Head,
            Step::Write(
                "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":\
                 {\"type\":\"function_call\",\"call_id\":\"c9\",\"name\":\"bash\",\
                 \"arguments\":\"{\\\"command\\\":\\\"ls\\\"}\"}}\n\n",
            ),
            Step::Write("data: {\"type\":\"response.completed\",\"response\":{}}\n\n"),
        ])
        .await;

        let calls = calls_of(&events);
        assert_eq!(calls.len(), 1, "{events:?}");
        assert_eq!(calls[0].id, "c9");
        assert_eq!(calls[0].arguments, serde_json::json!({"command": "ls"}));
    }

    /// The half-answer of the live report: "…Blur Cam y", and the socket
    /// closes. The Responses API always ends with a terminal event, so a stream
    /// that ends without one was cut — and it used to be handed back as a
    /// finished answer (`Done { finish_reason: None }`), which the relay
    /// translates as `finish_reason: "stop"`. Nothing said the answer was half
    /// written.
    #[tokio::test]
    async fn a_stream_that_stops_mid_sentence_is_not_a_finished_answer() {
        let events = events_of(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_text.delta\",\"delta\":\"Blur Cam y\"}\n\n"),
            Step::Close,
        ])
        .await;

        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::Token { content } if content == "Blur Cam y")),
            "the text that did arrive is kept: {events:?}"
        );
        let message = error_of(&events);
        assert!(message.contains("cut"), "{message}");
    }

    /// The sentinel is a deliberate end: a provider that says `[DONE]` ended
    /// the stream on purpose and must not be reported as cut.
    #[tokio::test]
    async fn the_done_sentinel_is_a_deliberate_end() {
        let events = events_of(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}\n\n"),
            Step::Write("data: [DONE]\n\n"),
            Step::Close,
        ])
        .await;

        assert!(
            matches!(events.last(), Some(StreamEvent::Done { .. })),
            "{events:?}"
        );
    }
}

/// What the end of a cut answer says, in direct mode.
///
/// The relay translates the subscription's `max_output_tokens` into `length`
/// (lote 62), but the TUI talking to the subscription without a server never
/// goes through the relay. The agent loop only resumes an answer whose
/// `finish_reason` is exactly `length` (`doom_loop::should_continue_after_truncation`),
/// so a capped reply in direct mode was handed over as a finished one: the
/// person got the stump, and the model was never asked for the rest.
mod a_cut_answer {
    use super::*;
    use crate::stream_guard::test_server::{spawn, Step};
    use std::time::Duration;

    async fn events_for(frames: Vec<Step>) -> Vec<StreamEvent> {
        let url = spawn(frames).await;
        let mut rx = OpenAiResponsesClient::new(config(&url))
            .stream_completion(chat_input(), CancellationToken::new());
        let mut events = Vec::new();
        loop {
            let event = match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Some(event)) => event,
                Ok(None) => break,
                Err(_) => panic!("the stream hung; got {events:?}"),
            };
            let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
            events.push(event);
            if terminal {
                break;
            }
        }
        events
    }

    fn finish_reason_of(events: &[StreamEvent]) -> Option<String> {
        match events.last() {
            Some(StreamEvent::Done { finish_reason, .. }) => finish_reason.clone(),
            other => panic!("expected a terminal Done, got {other:?} in {events:?}"),
        }
    }

    #[tokio::test]
    async fn a_reply_cut_by_the_output_limit_is_length_not_max_output_tokens() {
        let events = events_for(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_text.delta\",\"delta\":\"la mitad\"}\n\n"),
            Step::Write(
                "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n",
            ),
        ])
        .await;

        assert_eq!(
            finish_reason_of(&events).as_deref(),
            Some("length"),
            "`length` is the only word the agent loop reads as «cut, keep \
             going»: {events:?}"
        );
    }

    /// A cut for any other reason keeps saying what it was: it is not a
    /// truncation to continue, and dressing it as one would loop.
    #[tokio::test]
    async fn a_cut_for_another_reason_keeps_its_own_word() {
        let events = events_for(vec![
            Step::Head,
            Step::Write("data: {\"type\":\"response.output_text.delta\",\"delta\":\"a\"}\n\n"),
            Step::Write(
                "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"}}}\n\n",
            ),
        ])
        .await;

        assert_eq!(
            finish_reason_of(&events).as_deref(),
            Some("content_filter"),
            "{events:?}"
        );
    }
}

/// 03-12: ChatGPT fails inside a 200 with `response.failed`, and its `code` is
/// the machine word that says whether asking again can work. The client handed
/// the loop the prose alone (or the generic `type` riding beside the code), no
/// classifier pattern matched, and the turn died on an overload that Codex
/// retries (`codex-api/src/sse/responses_error.rs:55-93`).
mod failed_response_retry {
    use super::*;
    use crate::provider_error::{classify, is_retryable, ProviderErrorKind};
    use crate::stream_guard::test_server::{spawn, Step};
    use std::time::Duration;

    async fn error_of(frame: &'static str) -> String {
        let url = spawn(vec![Step::Head, Step::Write(frame)]).await;
        let mut rx = OpenAiResponsesClient::new(config(&url))
            .stream_completion(chat_input(), CancellationToken::new());
        loop {
            let event = match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
                Ok(Some(event)) => event,
                Ok(None) => panic!("the stream closed without saying why"),
                Err(_) => panic!("the stream hung"),
            };
            if let StreamEvent::Error { message } = event {
                return message;
            }
        }
    }

    #[tokio::test]
    async fn an_overloaded_response_failed_is_retryable() {
        let message = error_of(concat!(
            "data: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_1\",",
            "\"status\":\"failed\",\"error\":{\"code\":\"server_is_overloaded\",",
            "\"message\":\"Our servers are currently overloaded. Please try again later.\"}}}\n\n",
        ))
        .await;
        assert!(
            message.contains("server_is_overloaded"),
            "the code has to reach the loop: {message}"
        );
        assert_eq!(
            classify(None, &message),
            ProviderErrorKind::ServerError,
            "{message}"
        );
        assert!(is_retryable(classify(None, &message)), "{message}");
    }

    /// The code wins over `type`: `type` is often only the category of the
    /// object (`upstream_error`), while `code` is the machine word that says
    /// whether this is worth another request.
    #[tokio::test]
    async fn the_code_decides_even_when_a_type_rides_beside_it() {
        let message = error_of(concat!(
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",",
            "\"error\":{\"type\":\"upstream_error\",\"code\":\"server_error\",",
            "\"message\":\"An error occurred while processing your request.\"}}}\n\n",
        ))
        .await;
        assert!(message.contains("server_error"), "{message}");
        assert!(is_retryable(classify(None, &message)), "{message}");
    }

    #[tokio::test]
    async fn a_failure_naming_the_context_is_terminal() {
        let message = error_of(concat!(
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",",
            "\"error\":{\"code\":\"context_length_exceeded\",",
            "\"message\":\"Your input exceeds the context window of this model.\"}}}\n\n",
        ))
        .await;
        let kind = classify(None, &message);
        assert_eq!(kind, ProviderErrorKind::ContextOverflow, "{message}");
        assert!(!is_retryable(kind), "{message}");
    }
}

/// 03-12: el 429 de la suscripción traía `usage_limit_reached` y el bucle lo
/// leyó como un límite pasajero. Con el tipo en el texto, la clase ya es la
/// suya; y cuando el cuerpo no dice cuándo vuelve, la hora va en el marco de
/// ventanas de la misma respuesta, así que el texto la lleva.
#[test]
fn a_spent_subscription_carries_the_hour_of_its_window() {
    use crate::provider_error::{classify, is_retryable, ProviderErrorKind};
    use crate::usage::UsageWindow;

    let body = r#"{"error":{"type":"usage_limit_reached","message":"The usage limit has been reached"}}"#;
    let windows = vec![UsageWindow {
        label: "5h".into(),
        used_percent: 100.0,
        window_minutes: 300,
        resets_at_unix: Some(1_796_378_400),
    }];
    let marker = subscription_reset_marker(429, body, &windows);
    assert_eq!(marker, " [reset_at=1796378400 window=300]");

    let text = responses_http_error("", 429, &format!("{body}{marker}"));
    assert_eq!(
        classify(None, &text),
        ProviderErrorKind::SubscriptionLimit,
        "{text}"
    );
    assert!(!is_retryable(ProviderErrorKind::SubscriptionLimit));

    // El cuerpo puede traerlo ya: entonces no se inventa otro.
    let with_seconds = r#"{"error":{"type":"usage_limit_reached","resets_in_seconds":3600}}"#;
    assert!(subscription_reset_marker(429, with_seconds, &windows).is_empty());

    // El plan compartido contesta con su propio código cuando su ventana se
    // gasta: es la misma ventana, y la hora se lee del mismo marco (lote 208).
    let sharing = r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}"#;
    assert_eq!(
        subscription_reset_marker(429, sharing, &windows),
        " [reset_at=1796378400 window=300]"
    );
    let workplace =
        r#"{"error":{"code":"subscription_sharing_workplace_individual_usage_limit_exceeded"}}"#;
    assert_eq!(
        subscription_reset_marker(429, workplace, &windows),
        " [reset_at=1796378400 window=300]"
    );

    // Y ningún otro 429 se toca: un límite de ritmo conserva sus palabras.
    assert!(subscription_reset_marker(429, "slow down", &windows).is_empty());
    assert!(subscription_reset_marker(503, body, &windows).is_empty());
}

/// Un `blazer-server` de mentira para una sola respuesta HTTP: el estado que
/// pida la prueba, con las cabeceras que pida y el cuerpo que pida. Devuelve la
/// URL base.
async fn spawn_http_reply(status: u16, headers: &[(&str, &str)], body: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let status = status.to_string();
    let mut head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let response = format!("{head}{body}");
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 8192];
        let _ = socket.read(&mut buf).await;
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
    });
    format!("http://{addr}")
}

/// 03-12: la ventana que se acaba de gastar la cuenta la misma respuesta que la
/// rechaza, en sus cabeceras. Antes de mirar el estado, para que el 429 no se
/// lleve por delante el único dato que dice cuánto queda.
#[tokio::test]
async fn a_429_that_says_the_window_is_full_paints_it_before_the_refusal() {
    let body = r#"{"error":{"type":"usage_limit_reached","message":"The usage limit has been reached","resets_in_seconds":3600}}"#;
    let url = spawn_http_reply(
        429,
        &[
            ("x-codex-primary-used-percent", "100"),
            ("x-codex-primary-window-minutes", "300"),
        ],
        body,
    )
    .await;
    let mut rx = OpenAiResponsesClient::new(config(&url))
        .stream_completion(chat_input(), CancellationToken::new());
    let mut events = Vec::new();
    while let Some(event) = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("the client hung")
    {
        let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
        events.push(event);
        if terminal {
            break;
        }
    }
    let windows = events
        .iter()
        .find_map(|event| match event {
            StreamEvent::Usage(windows) => Some(windows.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the refusal carries the window: {events:?}"));
    assert_eq!(windows[0].used_percent, 100.0, "{windows:?}");
    assert!(
        matches!(events.last(), Some(StreamEvent::Error { .. })),
        "and the refusal still ends the turn: {events:?}"
    );
}

// ── The head of the request stays put while the conversation grows ──────────

fn tool_defs() -> Vec<NativeToolDef> {
    ["read_file", "grep", "bash", "edit_file"]
        .iter()
        .map(|name| NativeToolDef {
            name: (*name).to_string(),
            description: format!("the {name} tool"),
            parameters: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}},
                "required": ["path"],
            }),
        })
        .collect()
}

/// A conversation `calls` tool round-trips long, on one session with tools.
fn conversation(calls: usize) -> ChatInput {
    let mut messages = vec![ChatMessage::text("user", "mira los ficheros")];
    for n in 0..calls {
        messages.push(ChatMessage::assistant_tool_calls(
            "",
            vec![crate::llm::NativeToolCall {
                id: format!("call_{n}"),
                name: "read_file".into(),
                arguments: json!({"path": format!("/f{n}"), "limit": 10}),
            }],
        ));
        messages.push(ChatMessage::tool_result(format!("call_{n}"), format!("body {n}")));
    }
    ChatInput {
        system: "eres un agente".into(),
        messages,
        tools: Some(tool_defs()),
        session_id: Some("sess-1".into()),
        ..Default::default()
    }
}

/// The cache reads the request from the top: `instructions`, `tools`, then the
/// input in order. Two consecutive calls of one conversation must therefore
/// agree byte for byte on the first two and on the key, and the second call's
/// input must start with the whole of the first call's — a history that only
/// grows. Anything else is OUR change of the head, and the provider's cache
/// cannot be blamed for missing it.
#[tokio::test]
async fn two_consecutive_calls_share_instructions_tools_key_and_an_append_only_input() {
    use prompt_cache::body_of;
    let first = body_of(conversation(2)).await;
    let second = body_of(conversation(3)).await;

    for field in ["instructions", "tools", "prompt_cache_key", "model", "reasoning"] {
        assert_eq!(
            first.get(field).map(Value::to_string),
            second.get(field).map(Value::to_string),
            "`{field}` moved between two calls of one conversation:\n{first}\n{second}"
        );
    }
    let before = first["input"].as_array().unwrap();
    let after = second["input"].as_array().unwrap();
    assert!(after.len() > before.len());
    for (index, item) in before.iter().enumerate() {
        assert_eq!(
            item.to_string(),
            after[index].to_string(),
            "input item {index} was rewritten instead of appended to"
        );
    }
}

/// The log line that makes the test above checkable in production: the same
/// head prints the same hashes, a longer history only changes `items`.
#[test]
fn the_head_fingerprint_does_not_move_when_only_the_history_grows() {
    let body_of_len = |calls: usize| {
        let input = conversation(calls);
        json!({
            "prompt_cache_key": "sess-1",
            "instructions": input.system,
            "tools": OpenAiResponsesClient::build_tools(&input),
            "input": OpenAiResponsesClient::build_input(&input, true, true),
        })
    };
    let short = request_head_fingerprint(&body_of_len(2));
    let long = request_head_fingerprint(&body_of_len(5));
    let field = |line: &str, name: &str| {
        line.split_whitespace()
            .find_map(|part| part.strip_prefix(name).map(str::to_string))
            .unwrap_or_default()
    };
    for stable in ["key=", "instructions=", "tools=", "first_items="] {
        assert_eq!(field(&short, stable), field(&long, stable), "{short} / {long}");
    }
    assert_ne!(field(&short, "items="), field(&long, "items="));

    // And a head that DID change says so.
    let mut changed = body_of_len(2);
    changed["tools"].as_array_mut().unwrap().reverse();
    assert_ne!(
        field(&request_head_fingerprint(&changed), "tools="),
        field(&short, "tools="),
        "a reordered tool list is a different head"
    );
}

/// The provider's own account of a miss, wherever the endpoint put it.
#[test]
fn the_provider_account_of_the_cache_is_found_at_any_depth() {
    let event = json!({
        "type": "response.completed",
        "response": {
            "usage": {"input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 4096}},
            "prompt_cache_diagnostics": {
                "type": "cache_miss",
                "reason": "tools_changed",
                "comparison_reusable_tokens": 5629,
                "cache_missed_tokens": 5629
            }
        }
    });
    let account = provider_cache_account(&event).expect("both are reported");
    assert!(account.contains("tools_changed"), "{account}");
    assert!(account.contains("cache_write_tokens=4096"), "{account}");
    assert_eq!(
        provider_cache_account(&json!({"response": {"usage": {}}})),
        None,
        "a response that says nothing yields no line"
    );
}

const PLAIN_COMPLETION: &str =
    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{}}}\n\n";

/// The body one ordinary turn sends for `model`, against a local stand-in for
/// the endpoint.
///
/// `subscription` appends `chatgpt.com` to the path: the guard matches the host
/// anywhere in the URL, so a local server takes the production branch without a
/// real call — the same trick as
/// `the_chatgpt_subscription_never_receives_a_max_output_tokens`.
async fn body_for(model: &str, effort: Option<&str>, subscription: bool) -> Value {
    let (base, server) = spawn_sse_server(PLAIN_COMPLETION).await;
    let base = if subscription {
        format!("{base}/chatgpt.com/responses")
    } else {
        base
    };
    let mut cfg = config(&base);
    cfg.model_name = Some(model.to_string());
    cfg.reasoning_effort = effort.map(str::to_string);
    let client = OpenAiResponsesClient::new(cfg);

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    while rx.recv().await.is_some() {}

    serde_json::from_str(&server.await.unwrap()).unwrap()
}

/// The subscription runs at the model's own default, not at whatever the
/// connection's flat effort says.
///
/// Codex's `models-manager/models.json` carries a `default_reasoning_level` per
/// model: `low` for the sol/terra/astra line and `medium` for the luna one.
/// Blazer took the effort from `[connection].reasoning_effort`, which is one
/// value per connection — so a level written next to `deepseek-v4.1-flash`
/// (today `high`) ran every ChatGPT turn at `high` for work that comes out the
/// same, draining the five-hour window several times faster (audit finding 5).
#[tokio::test]
async fn the_subscription_runs_at_each_models_own_default_effort() {
    for (model, expected) in [
        ("gpt-6.2-sol", "low"),
        ("gpt-6.1-terra", "low"),
        ("gpt-6-astra", "low"),
        ("gpt-6-luna", "medium"),
    ] {
        let body = body_for(model, None, true).await;
        assert_eq!(body["reasoning"]["effort"], expected, "{model}: {body}");
        assert_eq!(body["reasoning"]["summary"], "auto", "{model}: {body}");
        assert_eq!(
            body["include"],
            json!(["reasoning.encrypted_content"]),
            "{model} must still hand its reasoning back: {body}"
        );
    }
}

/// An effort chosen for one model moves that model and no other.
#[tokio::test]
async fn a_chosen_effort_moves_one_model_and_no_other() {
    let chosen = body_for("gpt-6.2-sol", Some("high"), true).await;
    assert_eq!(chosen["reasoning"]["effort"], "high", "{chosen}");

    // Same endpoint, nothing chosen: luna keeps its own level rather than
    // inheriting the one just picked for sol.
    let untouched = body_for("gpt-6-luna", None, true).await;
    assert_eq!(
        untouched["reasoning"]["effort"], "medium",
        "luna keeps its own default: {untouched}"
    );
}

/// A blank value is not a level: it must never reach the wire as `""`, and the
/// subscription must still be asked for its reasoning.
#[tokio::test]
async fn a_blank_effort_is_not_sent_as_an_empty_level() {
    for blank in ["", "   ", "\t"] {
        let body = body_for("gpt-6.2-sol", Some(blank), true).await;
        assert_ne!(body["reasoning"]["effort"], json!(""), "{blank:?}: {body}");
        assert_eq!(
            body["reasoning"]["effort"], "low",
            "{blank:?} falls to the model's default: {body}"
        );
        assert_eq!(
            body["include"],
            json!(["reasoning.encrypted_content"]),
            "{blank:?}: {body}"
        );
    }
}

/// A model nobody described gets no level — the subscription must not inherit
/// another provider's effort — and the block still travels, because dropping it
/// also drops the summary and the encrypted items.
#[tokio::test]
async fn a_model_the_table_does_not_know_gets_no_effort_but_keeps_the_block() {
    let body = body_for("gpt-7-nobody-listed-me", None, true).await;
    assert!(body["reasoning"].is_object(), "{body}");
    assert!(
        body["reasoning"].get("effort").is_none(),
        "no invented level: {body}"
    );
    assert_eq!(body["reasoning"]["summary"], "auto", "{body}");
    assert_eq!(
        body["include"],
        json!(["reasoning.encrypted_content"]),
        "{body}"
    );
}

/// `none` asks for no thinking, and the subscription has no rung for it — no
/// `gpt-6*` can turn reasoning off. The honest translation is to leave the
/// level out and let the model use its own, never to drop the block: that
/// drops the summary and the items too.
#[tokio::test]
async fn none_on_the_subscription_leaves_the_level_out() {
    let body = body_for("gpt-6.2-sol", Some("none"), true).await;
    assert!(body["reasoning"].is_object(), "{body}");
    assert!(
        body["reasoning"].get("effort").is_none(),
        "the model has no `none` rung: {body}"
    );
    assert_eq!(
        body["include"],
        json!(["reasoning.encrypted_content"]),
        "{body}"
    );
    assert!(
        body.get("temperature").is_none(),
        "the subscription refuses temperature: {body}"
    );
}

/// The model defaults belong to the subscription. Every other `/responses`
/// endpoint keeps sending exactly what it sent before, so a `gpt-6*` model
/// reached through one of them is not handed Codex's level.
#[tokio::test]
async fn the_model_defaults_are_the_subscriptions_only() {
    let body = body_for("gpt-6.2-sol", None, false).await;
    assert!(body.get("reasoning").is_none(), "{body}");
    assert!(body.get("include").is_none(), "{body}");
}

// ── The sealed item, when the endpoint only hands it over at the end ──────
//
// The round-trip of the encrypted reasoning is what makes a turn's second call
// share a prefix with its first: the item call N produced has to come back at
// the head of call N+1, ahead of the `function_call` it belongs to (see
// `build_input`). Lote 72 wired the transport; this is the intake.

/// A stream where the reasoning item never appears as its own
/// `output_item.done` — it is only inside the terminal `response.completed`
/// snapshot, next to the call. That is a shape the endpoint really answers
/// with: `salvage_final_calls` exists for the same reason on the call side.
const SEALED_ONLY_IN_THE_TERMINAL_SNAPSHOT: &str = concat!(
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"miro\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{},\"output\":[",
    "{\"type\":\"reasoning\",\"id\":\"rs_9\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"**Plan**\"}],",
    "\"encrypted_content\":\"sealed-9\"},",
    "{\"type\":\"function_call\",\"call_id\":\"call_9\",\"name\":\"read_file\",",
    "\"arguments\":\"{\\\"path\\\":\\\"/a\\\"}\"}]}}\n\n",
);

#[tokio::test]
async fn a_reasoning_item_that_only_arrives_with_the_end_of_the_stream_still_comes_back() {
    let (base, _server) = spawn_sse_server(SEALED_ONLY_IN_THE_TERMINAL_SNAPSHOT).await;
    let mut input = chat_input();
    input.reasoning_effort = Some("high".into());
    input.session_id = Some("conv-88".into());
    let client = OpenAiResponsesClient::new(config(&base));

    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut trace = None;
    let mut calls = Vec::new();
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Reasoning(found) => trace = Some(found),
            StreamEvent::ToolCalls(found) => calls = found,
            StreamEvent::Done { .. } | StreamEvent::Error { .. } => break,
            _ => {}
        }
    }

    assert_eq!(calls.len(), 1, "the call survives, as it already did");
    let Some(ReasoningTrace::Encrypted { items }) = trace else {
        panic!(
            "the sealed item arrived with the terminal snapshot and was dropped, so the next \
             call of this turn has no reasoning to replay: {trace:?}"
        );
    };
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["encrypted_content"], "sealed-9");
    assert_eq!(items[0]["id"], "rs_9");
}

// ── Asking the provider to say why the cache missed (lote 89) ─────────────
//
// Lote 88 closed with the prefix byte-identical call after call, the key
// steady, and the cache still pinned at 9 600 — a claim only the provider can
// settle. GPT-5.6+ answers `prompt_cache_diagnostics` when the request names
// the response it is to be compared with (`prompt_cache_options.
// comparison_response_id`), so the client remembers the last response of each
// conversation and asks. The id is the conversation's own and never another's,
// and a first call has nothing to name.

/// Read one whole HTTP request off a socket: the head as it arrived, and the
/// body once `content-length` bytes are in.
///
/// `None` when the connection closed without carrying a whole request. That is
/// not a call: the client opened a socket and gave up on it (a pooled
/// connection the pool threw away), and counting it as one would spend an
/// answer that belongs to the call after it.
async fn read_one_request(socket: &mut tokio::net::TcpStream) -> Option<Captured> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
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
                return Some(Captured {
                    head: text[..head_end].to_string(),
                    body: text[head_end + 4..].to_string(),
                });
            }
        }
    }
}

/// One answer a fake endpoint gives.
struct Reply {
    status: &'static str,
    content_type: &'static str,
    body: String,
}

impl Reply {
    fn sse(body: impl Into<String>) -> Self {
        Self {
            status: "200 OK",
            content_type: "text/event-stream",
            body: body.into(),
        }
    }

    /// A refusal with a JSON body, the shape the subscription really answers a
    /// field it does not know with: `400 {"detail":"Unsupported parameter: …"}`.
    fn json(status: &'static str, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into(),
        }
    }
}

/// A server that answers `replies` in order, one per request, handing each
/// captured request back as it arrives. Several calls of one conversation need
/// several requests, and the interesting half of this lote is what the second
/// one carries.
///
/// Every answer says `Connection: close`, and a connection that carries no
/// request does not spend an answer. Both are the same defence: the client pools
/// connections and this server drops each one after answering it, so a request
/// can be written to a connection that is already gone and retried by hyper. The
/// retry is invisible, but the connection it was first written to is not — the
/// old server counted it and answered it, which shifted every answer one place
/// and made the "third request is the retry" assert read somebody else's body.
/// That is the intermittent red of 04-12 (`comparison_response_id == "resp-1"`
/// on a call that never asked): with the answers shifted, the first call was
/// answered with the 400, so nothing was remembered to compare against.
async fn spawn_replies(replies: Vec<Reply>) -> (String, tokio::sync::mpsc::Receiver<Captured>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        let mut replies = replies.into_iter();
        loop {
            // A request first, an answer after: a socket the client opened and
            // abandoned must not consume the answer of the call behind it.
            let (mut socket, captured) = loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                if let Some(captured) = read_one_request(&mut socket).await {
                    break (socket, captured);
                }
            };
            let Some(reply) = replies.next() else {
                return;
            };
            let response = format!(
                "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{}",
                reply.status,
                reply.content_type,
                reply.body.len(),
                reply.body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.flush().await;
            if tx.send(captured).await.is_err() {
                return;
            }
        }
    });
    (format!("http://{addr}"), rx)
}

/// The subscription's own path on a local stand-in.
///
/// `carries_codex_affinity` looks at the host OR at the Codex path, so a fake
/// server under `/backend-api/codex` takes the production branch without a real
/// call — the same trick `body_for` uses with `chatgpt.com`.
fn subscription_config(base: &str) -> ProviderConfig {
    config(&format!("{base}/backend-api/codex"))
}

/// One call of `conversation`, drained, returning the body it put on the wire.
async fn call_and_capture(
    client: &OpenAiResponsesClient,
    conversation: &str,
    text: &str,
    captured: &mut tokio::sync::mpsc::Receiver<Captured>,
) -> (Value, Vec<StreamEvent>) {
    let input = ChatInput {
        system: "be terse".into(),
        messages: vec![ChatMessage::text("user", text)],
        session_id: Some(conversation.to_string()),
        ..Default::default()
    };
    let mut rx = client.stream_completion(input, CancellationToken::new());
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    let request = captured.recv().await.expect("the call reached the server");
    let body = serde_json::from_str(&request.body).unwrap_or_else(|e| {
        panic!("the request body is not JSON ({e}): {}", request.body);
    });
    (body, events)
}

const SSE_WITH_AN_ID: &str = concat!(
    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp-1\"}}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp-1\",\"usage\":{\"input_tokens\":11,\"output_tokens\":7}}}\n\n",
);

#[tokio::test]
async fn the_next_call_of_a_conversation_asks_to_be_compared_with_the_last_response() {
    let _gate = diagnostics_gate();
    let (base, mut captured) = spawn_replies(vec![
        Reply::sse(SSE_WITH_AN_ID),
        Reply::sse(SSE_WITH_AN_ID),
        Reply::sse(SSE_WITH_AN_ID),
    ])
    .await;
    let client = OpenAiResponsesClient::new(subscription_config(&base));

    // The first call of a conversation has nothing to compare with, so it must
    // not name one: a request that points at a response that does not exist is
    // a diagnostics answer of `comparison_response_not_found` and nothing more.
    let (first, _) = call_and_capture(&client, "conv-89-a", "hola", &mut captured).await;
    assert!(
        first.get("prompt_cache_options").is_none(),
        "the first call names no comparison: {first}"
    );

    // The second one names the response the first one produced.
    let (second, _) = call_and_capture(&client, "conv-89-a", "sigue", &mut captured).await;
    assert_eq!(
        second["prompt_cache_options"]["comparison_response_id"], "resp-1",
        "the call after a finished response asks to be compared with it: {second}"
    );

    // And a different conversation never inherits it: two ids mixed would ask
    // the provider about somebody else's prefix.
    let (other, _) = call_and_capture(&client, "conv-89-b", "hola", &mut captured).await;
    assert!(
        other.get("prompt_cache_options").is_none(),
        "ids do not cross conversations: {other}"
    );
}

/// The diagnosis is OpenAI's, so it is asked of OpenAI's endpoints and of
/// nobody else: any other `/responses` server would ignore the field at best
/// and refuse the turn at worst.
#[test]
fn the_diagnosis_is_only_asked_of_openais_endpoints() {
    // The subscription (today's Codex path) and the official API (lote 86).
    assert!(asks_for_cache_diagnostics(
        "https://chatgpt.com/backend-api/codex/responses"
    ));
    assert!(asks_for_cache_diagnostics(
        "https://api.openai.com/v1/responses"
    ));
    // A local runtime, a self-hosted stand-in, somebody else's API.
    assert!(!asks_for_cache_diagnostics(
        "http://127.0.0.1:8080/v1/responses"
    ));
    assert!(!asks_for_cache_diagnostics(
        "https://muse.example/v1/responses"
    ));
}

/// The lock every test that cares whether `prompt_cache_options` is on the wire
/// takes.
///
/// Two memories decide that answer, and both outlive a test: which endpoints
/// have refused the field, and the last response id of each conversation. They
/// are keyed by endpoint and conversation, and every test here talks to its own
/// fake server on its own port, so in principle no test can steer another. The
/// lock is the door all the same — the contract is "one test reads or writes
/// these at a time", and a test that forgets to hold it is the one that turns
/// somebody else's green into a red at three in the morning.
fn diagnostics_gate() -> std::sync::MutexGuard<'static, ()> {
    static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    GATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ── A restricted endpoint that refuses the diagnosis (lote 89) ────────────
//
// The subscription is a variant of the Responses API, not the whole thing: it
// answers a field it does not know with a 400 and refuses the entire turn
// (`temperature`, `max_output_tokens` — both already handled that way). A
// measurement is never worth a failed call, so a 400 that names the diagnostics
// field is retried once without it, the refusal is remembered, and the person
// never sees it.

const REFUSED_DIAGNOSTICS: &str = "{\"detail\":\"Unsupported parameter: prompt_cache_options\"}";

/// Clears every remembered refusal on drop, so a failing assertion cannot leave
/// the next test in this binary starting from somebody else's state.
struct RefusalForgotten;

impl Drop for RefusalForgotten {
    fn drop(&mut self) {
        forget_refused_diagnostics();
    }
}

#[tokio::test]
async fn a_refused_diagnostics_field_is_dropped_from_that_call_and_the_rest_of_the_process() {
    let _gate = diagnostics_gate();
    let _forgotten = RefusalForgotten;
    forget_refused_diagnostics();
    let (base, mut captured) = spawn_replies(vec![
        // One call asks for nothing, the second asks and is refused, and the
        // retry of that same second call is the third request.
        Reply::sse(SSE_WITH_AN_ID),
        Reply::json("400 Bad Request", REFUSED_DIAGNOSTICS),
        Reply::sse(SSE_WITH_AN_ID),
        Reply::sse(SSE_WITH_AN_ID),
    ])
    .await;
    let client = OpenAiResponsesClient::new(subscription_config(&base));

    let (first, _) = call_and_capture(&client, "conv-89-degrade", "hola", &mut captured).await;
    assert!(
        first.get("prompt_cache_options").is_none(),
        "the first call names no comparison: {first}"
    );

    let (asked, events) =
        call_and_capture(&client, "conv-89-degrade", "sigue", &mut captured).await;
    assert_eq!(
        asked["prompt_cache_options"]["comparison_response_id"], "resp-1",
        "this is the call that asked and was refused: {asked}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::Error { .. })),
        "no call of the person's may fail because of a diagnosis: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, StreamEvent::Done { .. })),
        "the ignored answer must still arrive: {events:?}"
    );

    // The retry: the same call, minus the field the endpoint refused.
    let retry = captured
        .recv()
        .await
        .expect("the refused call was repeated");
    let retry: Value = serde_json::from_str(&retry.body).unwrap();
    assert!(
        retry.get("prompt_cache_options").is_none(),
        "the refused field is dropped for this call: {retry}"
    );
    assert_eq!(
        retry["input"], asked["input"],
        "it is the same call, repeated without the field, not a different one: {retry}"
    );

    // And nothing else in this process asks again.
    let (after, _) = call_and_capture(&client, "conv-89-degrade", "y ahora", &mut captured).await;
    assert!(
        after.get("prompt_cache_options").is_none(),
        "the process remembers the refusal: {after}"
    );
}

/// A refusal belongs to the endpoint that made it, and to no other.
///
/// The subscription is a restricted variant of the Responses API while
/// `api.openai.com` answers the whole thing, and one process can hold both: a
/// TUI relays through one while the server talks to the other. A single flag for
/// the whole process let the first refusal silence every other endpoint's
/// account of the cache — and it is also what made two tests that never shared a
/// server interfere, because a refusal provoked by one disarmed the other's
/// request.
#[tokio::test]
async fn a_refusal_belongs_to_the_endpoint_that_made_it() {
    let _gate = diagnostics_gate();
    let _forgotten = RefusalForgotten;
    forget_refused_diagnostics();

    // The endpoint that refuses, in the documented shape: the call that asks is
    // answered with a 400 that names the field, and its retry goes out without
    // it.
    let (refusing, mut refused_calls) = spawn_replies(vec![
        Reply::sse(SSE_WITH_AN_ID),
        Reply::json("400 Bad Request", REFUSED_DIAGNOSTICS),
        Reply::sse(SSE_WITH_AN_ID),
    ])
    .await;
    // A different endpoint, on its own port, that answers the field.
    let (accepting, mut accepted_calls) = spawn_replies(vec![
        Reply::sse(SSE_WITH_AN_ID),
        Reply::sse(SSE_WITH_AN_ID),
    ])
    .await;

    let refusing = OpenAiResponsesClient::new(subscription_config(&refusing));
    let (_, first) = call_and_capture(&refusing, "conv-90-refused", "hola", &mut refused_calls).await;
    assert!(first.iter().any(|event| matches!(event, StreamEvent::Done { .. })));
    let (asked, _) = call_and_capture(&refusing, "conv-90-refused", "sigue", &mut refused_calls).await;
    assert!(
        asked.get("prompt_cache_options").is_some(),
        "the first endpoint asked and was refused: {asked}"
    );

    // The other one was never refused, so its second call must still ask.
    let accepting = OpenAiResponsesClient::new(subscription_config(&accepting));
    let (_, first) = call_and_capture(&accepting, "conv-90-accepted", "hola", &mut accepted_calls).await;
    assert!(first.iter().any(|event| matches!(event, StreamEvent::Done { .. })));
    let (asked, _) =
        call_and_capture(&accepting, "conv-90-accepted", "sigue", &mut accepted_calls).await;
    assert_eq!(
        asked["prompt_cache_options"]["comparison_response_id"], "resp-1",
        "one endpoint's refusal must not disarm another endpoint's diagnosis: {asked}"
    );
}

// ── The provider's own diagnosis, as structured fields (lote 89) ──────────
//
// Lote 88 could only write the provider's answer as text in the log. The book
// has to say WHY per call — `type`, `reason`, how many tokens it could have
// reused and how many it missed — because a jq over the ledger is what a live
// session is read with (`informe-vibe-lote-89.md`, task 4).

#[tokio::test]
async fn every_diagnostic_type_the_provider_answers_with_reaches_the_caller() {
    // (the object the endpoint sends, expected fields)
    let cases = [
        ("{\"type\":\"cache_hit\"}", "cache_hit", None, None, None),
        (
            "{\"type\":\"cache_miss\",\"reason\":\"tools_changed\",\
             \"cache_missed_tokens\":5629,\"comparison_reusable_tokens\":5629}",
            "cache_miss",
            Some("tools_changed"),
            Some(5629),
            Some(5629),
        ),
        (
            "{\"type\":\"comparison_response_not_found\"}",
            "comparison_response_not_found",
            None,
            None,
            None,
        ),
        (
            "{\"type\":\"unavailable\"}",
            "unavailable",
            None,
            None,
            None,
        ),
    ];

    for (answer, kind, reason, missed, reusable) in cases {
        let sse = format!(
            "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}}\n\n\
             data: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"r1\",\
             \"usage\":{{\"input_tokens\":30000,\"output_tokens\":10,\
             \"input_tokens_details\":{{\"cached_tokens\":9600,\"cache_write_tokens\":4096}}}},\
             \"prompt_cache_diagnostics\":{answer}}}}}\n\n"
        );
        let (base, _server) = spawn_replies(vec![Reply::sse(sse)]).await;
        let client = OpenAiResponsesClient::new(subscription_config(&base));

        let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
        let mut found = None;
        let mut cached = None;
        while let Some(event) = rx.recv().await {
            match event {
                StreamEvent::CacheDiagnostics(diagnostics) => found = Some(diagnostics),
                StreamEvent::CacheUsage { read, .. } => cached = read,
                StreamEvent::Done { .. } | StreamEvent::Error { .. } => break,
                _ => {}
            }
        }

        let diagnostics = found.unwrap_or_else(|| panic!("{kind} never reached the caller"));
        assert_eq!(diagnostics.kind, kind, "{answer}");
        assert_eq!(diagnostics.reason.as_deref(), reason, "{answer}");
        assert_eq!(diagnostics.cache_missed_tokens, missed, "{answer}");
        assert_eq!(diagnostics.comparison_reusable_tokens, reusable, "{answer}");
        assert_eq!(
            diagnostics.cache_write_tokens,
            Some(4096),
            "the write count the provider reports travels with the diagnosis: {answer}"
        );
        assert_eq!(
            cached,
            Some(9600),
            "the split still arrives as it did: {answer}"
        );
    }
}

/// A response that says nothing about the cache yields no diagnosis, and the
/// caller must not be handed an empty one: `None` and "everything hit" are not
/// the same answer.
#[tokio::test]
async fn a_response_without_diagnostics_produces_no_diagnosis_event() {
    let (base, _server) = spawn_replies(vec![Reply::sse(SSE_CACHED)]).await;
    let client = OpenAiResponsesClient::new(subscription_config(&base));

    let mut rx = client.stream_completion(chat_input(), CancellationToken::new());
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamEvent::CacheDiagnostics(_))),
        "{events:?}"
    );
}
