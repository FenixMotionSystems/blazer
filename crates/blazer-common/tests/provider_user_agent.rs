//! Every HTTP client that speaks to a provider names Blazer.
//!
//! OpenCode Go asks each client for a user agent of its own instead of the HTTP
//! library's, and other providers tell traffic apart by it too. The completion
//! client has always sent [`LLM_USER_AGENT`]; the clients that probe an
//! endpoint, ask for a balance, count a prompt with the provider's tokenizer,
//! hear a phrase or talk to a generation provider sent nothing at all, so one
//! process introduced itself two ways.

use blazer_common::balance::{self, BalanceKind};
use blazer_common::context_tokens;
use blazer_common::generation::{pricing, FalSchemaReader, OpenRouterClient};
use blazer_common::llm::LLM_USER_AGENT;
use blazer_common::probe;
use blazer_common::voice::mistral::MistralEar;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// One request the fake provider saw: where it went, and how it introduced
/// itself.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    user_agent: Option<String>,
}

/// A provider that records every request and answers the shapes these clients
/// parse, so the call under test goes all the way through instead of failing on
/// a body it cannot read.
struct FakeProvider {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl FakeProvider {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorder = Arc::clone(&recorder);
                tokio::spawn(async move {
                    let Some((head, _body)) = read_request(&mut socket).await else {
                        return;
                    };
                    let path = head
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let user_agent = head.lines().find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("user-agent")
                            .then(|| value.trim().to_string())
                    });
                    recorder.lock().unwrap().push(Seen {
                        path: path.clone(),
                        user_agent,
                    });
                    let body = answer_for(&path);
                    let _ = socket
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            base: format!("http://{addr}"),
            seen,
        }
    }

    fn base(&self) -> &str {
        &self.base
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// Read one whole request: its head, then its body by `content-length`.
async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<(String, String)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(position) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break position + 4;
        }
        match socket.read(&mut chunk).await {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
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
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
    Some((head, body))
}

/// The smallest answer each client accepts on that path.
fn answer_for(path: &str) -> String {
    if path.contains("credits") {
        r#"{"data":{"total_credits":10.0,"total_usage":1.0}}"#.to_string()
    } else if path.contains("apply-template") {
        r#"{"prompt":"hola"}"#.to_string()
    } else if path.contains("tokenize") {
        r#"{"tokens":[1,2,3]}"#.to_string()
    } else if path.contains("audio/transcriptions") {
        r#"{"text":"hola"}"#.to_string()
    } else if path.contains("pricing/estimate") {
        r#"{"unit_price":0.05,"quantity":1}"#.to_string()
    } else if path.contains("models/pricing") {
        r#"{"prices":[]}"#.to_string()
    } else if path.contains("openapi") {
        r#"{"info":{"title":"flux"},"paths":{},"components":{"schemas":{}}}"#.to_string()
    } else {
        r#"{"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#
            .to_string()
    }
}

#[tokio::test]
async fn every_provider_client_names_blazer_in_the_user_agent() {
    let fake = FakeProvider::start().await;
    let base = fake.base();

    // The probe: two whole responses and a streamed one.
    let _ = probe::measure_chat(base, None, "m", &[]).await;
    // The balance: one GET.
    let _ = balance::fetch(BalanceKind::OpenRouter, "key", Some(base)).await;
    // The provider's own tokenizer: the chat template, then `/tokenize`.
    let _ = context_tokens::count_prompt_tokens(base, "hola").await;
    // The ear, in file mode (`transcribe_pcm` would open the realtime socket).
    let ear = MistralEar::new("key")
        .with_model("voxtral-mini-latest")
        .with_base_url(format!("{base}/v1"));
    let _ = ear.file(b"RIFF....WAVE").await;
    // Generation: OpenRouter's images, fal's prices and a fal schema.
    let _ = OpenRouterClient::new("key")
        .with_base(&format!("{base}/api/v1"))
        .generate_image(&serde_json::json!({ "prompt": "un gato" }))
        .await;
    let _ = pricing::fetch_fal_prices(
        "key",
        &["fal-ai/flux".to_string()],
        Some(&format!("{base}/models/pricing")),
    )
    .await;
    let _ = pricing::fetch_fal_typical_call(
        "key",
        "fal-ai/flux",
        Some(&format!("{base}/pricing/estimate")),
    )
    .await;
    let cache = tempfile::tempdir().unwrap();
    let reader = FalSchemaReader::new(cache.path()).with_base_url(base);
    let _ = reader.published_text("fal-ai/flux").await;

    let seen = fake.seen();
    // Each of the clients above really went out; a typo in a base URL must not
    // make this test pass by sending nothing.
    for expected in [
        "/v1/chat/completions",
        "/api/v1/credits",
        "/apply-template",
        "/tokenize",
        "/v1/audio/transcriptions",
        "/api/v1/images",
        "/models/pricing",
        "/pricing/estimate",
        "/api/openapi",
    ] {
        assert!(
            seen.iter().any(|request| request.path.contains(expected)),
            "nothing went to {expected}: {seen:?}"
        );
    }

    let unnamed: Vec<&Seen> = seen
        .iter()
        .filter(|request| request.user_agent.as_deref() != Some(LLM_USER_AGENT))
        .collect();
    assert!(
        unnamed.is_empty(),
        "these requests did not introduce themselves as {LLM_USER_AGENT}: {unnamed:?}"
    );
}
