// LLM client — streaming HTTP calls to Ollama / LM Studio
//
// Activación: export CODEX_LLM_ENDPOINT=http://localhost:11434
//             export CODEX_LLM_MODEL=qwen2.5-coder:8b
//
// Ollama API: POST /api/chat → NDJSON stream
// LM Studio:  compatible con Ollama si se usa el endpoint /api/chat

use futures::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Instant;
use tokio::sync::mpsc;

use blazer_common::ServerMessage;

/// Configuración del cliente LLM, cargada desde env vars.
#[derive(Clone, Debug)]
pub struct LlmClient {
    endpoint: String,   // base URL sin trailing slash, ej: http://localhost:11434
    pub model: String,
    client: Client,
}

// ── Ollama request/response types ──────────────────────────────────────────

#[derive(Serialize)]
struct OllamaRequest {
    model: String,
    messages: Vec<OllamaMsg>,
    stream: bool,
    options: OllamaOptions,
}

#[derive(Serialize)]
struct OllamaMsg {
    role: String,
    content: String,
}

#[derive(Serialize)]
struct OllamaOptions {
    temperature: f64,
    num_predict: i32,
}

#[derive(Deserialize)]
struct OllamaChunk {
    message: OllamaChunkMsg,
    done: bool,
}

#[derive(Deserialize)]
struct OllamaChunkMsg {
    #[allow(dead_code)]
    role: String,
    content: String,
}

// ── Client ─────────────────────────────────────────────────────────────────

impl LlmClient {
    /// Intenta crear un cliente desde las env vars CODEX_LLM_ENDPOINT y CODEX_LLM_MODEL.
    /// Retorna None si no están configuradas.
    pub fn from_env() -> Option<Self> {
        let endpoint = std::env::var("CODEX_LLM_ENDPOINT").ok()?;
        let model    = std::env::var("CODEX_LLM_MODEL").ok()?;
        Some(Self::new(&endpoint, &model))
    }

    pub fn new(endpoint: &str, model: &str) -> Self {
        Self {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            model: model.to_string(),
            client: Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .build()
                .expect("reqwest Client"),
        }
    }

    /// Stream a chat completion.  Returns a channel that emits ServerMessage chunks
    /// compatible with the same protocol used by MockAgent.
    ///
    /// `history`: vector of (role, content) — "user" / "assistant" / "system"
    /// `temperature` / `max_tokens`: override defaults if needed
    pub fn chat(
        &self,
        history: &[(String, String)],
        temperature: f64,
        max_tokens: i32,
    ) -> mpsc::Receiver<ServerMessage> {
        let (tx, rx) = mpsc::channel(256);

        let url    = format!("{}/api/chat", self.endpoint);
        let client = self.client.clone();
        let msgs: Vec<OllamaMsg> = history.iter()
            .map(|(role, content)| OllamaMsg { role: role.clone(), content: content.clone() })
            .collect();
        let model = self.model.clone();

        tokio::spawn(async move {
            let body = OllamaRequest {
                model,
                messages: msgs,
                stream: true,
                options: OllamaOptions { temperature, num_predict: max_tokens },
            };

            let response = match client.post(&url).json(&body).send().await {
                Ok(r)  => r,
                Err(e) => {
                    let _ = tx.send(ServerMessage::TokenChunk {
                        content: blazer_common::tx!("[Connection error: {}]", "[Error conexión: {}]", e),
                    }).await;
                    let _ = tx.send(ServerMessage::MessageComplete { tokens_used: 0, duration_ms: 0, tokens_per_sec: 0.0 }).await;
                    return;
                }
            };

            if !response.status().is_success() {
                let status = response.status();
                let body_text = response.text().await.unwrap_or_default();
                let _ = tx.send(ServerMessage::TokenChunk {
                    content: format!("[Error HTTP {}: {}]", status, body_text),
                }).await;
                let _ = tx.send(ServerMessage::MessageComplete { tokens_used: 0, duration_ms: 0, tokens_per_sec: 0.0 }).await;
                return;
            }

            let start          = Instant::now();
            let mut byte_stream = response.bytes_stream();
            let mut buffer      = String::new();
            let mut total_chars = 0usize;

            while let Some(chunk_result) = byte_stream.next().await {
                let chunk = match chunk_result {
                    Ok(c)  => c,
                    Err(e) => {
                        let _ = tx.send(ServerMessage::TokenChunk {
                            content: format!("[Error stream: {}]", e),
                        }).await;
                        break;
                    }
                };

                buffer.push_str(&String::from_utf8_lossy(&chunk));

                // Process every complete line (NDJSON)
                while let Some(nl) = buffer.find('\n') {
                    let line: String = buffer.drain(..=nl).collect();
                    let trimmed = line.trim();
                    if trimmed.is_empty() { continue; }

                    match serde_json::from_str::<OllamaChunk>(trimmed) {
                        Ok(ollama_chunk) => {
                            if !ollama_chunk.message.content.is_empty() {
                                total_chars += ollama_chunk.message.content.len();
                                let _ = tx.send(ServerMessage::TokenChunk {
                                    content: ollama_chunk.message.content,
                                }).await;
                            }
                            if ollama_chunk.done {
                                // Flush and finish
                                let duration_ms = start.elapsed().as_millis() as u64;
                                let tokens_used = total_chars / 4; // ~4 chars / token
                                let tps = if duration_ms > 0 {
                                    (tokens_used as f64 * 1000.0 / duration_ms as f64) as f32
                                } else { 0.0 };
                                let _ = tx.send(ServerMessage::MessageComplete {
                                    tokens_used,
                                    duration_ms,
                                    tokens_per_sec: tps,
                                }).await;
                                return;
                            }
                        }
                        Err(_) => { /* skip malformed lines */ }
                    }
                }
            }

            // Stream ended without done:true — send completion anyway
            let duration_ms = start.elapsed().as_millis() as u64;
            let tokens_used = total_chars / 4;
            let tps = if duration_ms > 0 { (tokens_used as f64 * 1000.0 / duration_ms as f64) as f32 } else { 0.0 };
            let _ = tx.send(ServerMessage::MessageComplete { tokens_used, duration_ms, tokens_per_sec: tps }).await;
        });

        rx
    }
}
