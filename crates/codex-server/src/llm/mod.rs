// LLM provider abstraction for Ollama/LMStudio

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: "http://localhost:11434".into(), // Ollama default
            model: "april-v1.6".into(),
            temperature: 0.2,
            max_tokens: 4096,
        }
    }
}

#[derive(Debug, Serialize)]
struct OllamaRequest {
    model: String,
    prompt: String,
    stream: bool,
    options: OllamaOptions,
}

#[derive(Debug, Serialize)]
struct OllamaOptions {
    temperature: f32,
    num_predict: u32,
}

#[derive(Debug, Deserialize)]
struct OllamaResponse {
    response: String,
    done: bool,
}

pub struct OllamaClient {
    config: LlmConfig,
    client: reqwest::Client,
}

impl OllamaClient {
    pub fn new(config: LlmConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::new(),
        }
    }

    pub async fn generate(&self, prompt: String) -> Result<String> {
        let request = OllamaRequest {
            model: self.config.model.clone(),
            prompt,
            stream: false,
            options: OllamaOptions {
                temperature: self.config.temperature,
                num_predict: self.config.max_tokens,
            },
        };

        let url = format!("{}/api/generate", self.config.base_url);
        let response = self.client
            .post(&url)
            .json(&request)
            .send()
            .await?;

        let ollama_response: OllamaResponse = response.json().await?;
        Ok(ollama_response.response)
    }

    // TODO: Implement streaming version
    // pub async fn generate_stream(&self, prompt: String) -> impl Stream<Item = Result<String>>
}

// TODO: Implement LMStudio client (uses OpenAI-compatible API)
pub struct LmStudioClient {
    config: LlmConfig,
    client: reqwest::Client,
}

impl LmStudioClient {
    pub fn new(config: LlmConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::new(),
        }
    }

    // LMStudio uses OpenAI-compatible endpoint
    pub async fn generate(&self, prompt: String) -> Result<String> {
        // TODO: Implement OpenAI-compatible API call
        unimplemented!("LMStudio client not yet implemented")
    }
}
