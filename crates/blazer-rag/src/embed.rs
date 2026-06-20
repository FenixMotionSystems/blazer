use async_trait::async_trait;

/// Trait for converting text into vector embeddings.
#[async_trait]
pub trait Embedder: Send + Sync {
    /// Embed a batch of texts, returning one vector per input text.
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>>;
    /// Vector dimension (for store schema).
    fn dim(&self) -> usize;
}

/// OpenAI-compatible embeddings client (POST {base_url}/v1/embeddings).
pub struct HttpEmbedder {
    base_url: String,
    api_key: Option<String>,
    model: String,
    dim: usize,
    http: reqwest::Client,
}

#[derive(serde::Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingData>,
}

#[derive(serde::Deserialize)]
struct EmbeddingData {
    embedding: Vec<f32>,
}

/// Build the embeddings endpoint URL, mirroring blazer's chat client: `/v1` is
/// only appended when the base URL doesn't already include it. Providers are
/// usually configured WITH `/v1` (e.g. `http://host:11434/v1`), so unconditionally
/// appending `/v1/embeddings` would produce a double-`/v1` 404.
fn embeddings_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{}/embeddings", base)
    } else {
        format!("{}/v1/embeddings", base)
    }
}

impl HttpEmbedder {
    pub fn new(base_url: String, api_key: Option<String>, model: String, dim: usize) -> Self {
        Self {
            base_url,
            api_key,
            model,
            dim,
            http: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl Embedder for HttpEmbedder {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        let url = embeddings_url(&self.base_url);

        let mut request = self.http.post(&url).json(&serde_json::json!({
            "model": self.model,
            "input": texts,
        }));

        if let Some(key) = &self.api_key {
            request = request.bearer_auth(key);
        }

        let response = request.send().await?.error_for_status()?;
        let body: EmbeddingResponse = response.json().await?;

        Ok(body.data.into_iter().map(|d| d.embedding).collect())
    }

    fn dim(&self) -> usize {
        self.dim
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A mock embedder for unit testing the trait contract.
    pub struct MockEmbedder {
        dim: usize,
    }

    impl MockEmbedder {
        pub fn new(dim: usize) -> Self {
            Self { dim }
        }
    }

    #[async_trait]
    impl Embedder for MockEmbedder {
        async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![0.1; self.dim]).collect())
        }

        fn dim(&self) -> usize {
            self.dim
        }
    }

    #[tokio::test]
    async fn mock_embedder_returns_correct_dim() {
        let embedder = MockEmbedder::new(128);
        let vectors = embedder
            .embed(&["hello".into(), "world".into()])
            .await
            .unwrap();
        assert_eq!(vectors.len(), 2);
        assert_eq!(vectors[0].len(), 128);
        assert_eq!(vectors[1].len(), 128);
        assert!(vectors[0].iter().all(|&v| (v - 0.1).abs() < f32::EPSILON));
    }

    #[test]
    fn embeddings_url_avoids_double_v1() {
        // base without /v1 → append /v1/embeddings (e.g. granite-embed:8080)
        assert_eq!(
            embeddings_url("http://granite-embed:8080"),
            "http://granite-embed:8080/v1/embeddings"
        );
        // base WITH /v1 (the usual provider config) → only append /embeddings
        assert_eq!(
            embeddings_url("http://host:11434/v1"),
            "http://host:11434/v1/embeddings"
        );
        assert_eq!(
            embeddings_url("http://host:11434/v1/"),
            "http://host:11434/v1/embeddings"
        );
    }

    #[tokio::test]
    async fn mock_embedder_empty_input() {
        let embedder = MockEmbedder::new(64);
        let vectors = embedder.embed(&[]).await.unwrap();
        assert!(vectors.is_empty());
    }
}
