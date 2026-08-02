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
    /// OpenAI-style providers return `data` sorted by `index`, but not all
    /// guarantee it — we sort defensively so vectors stay aligned with inputs.
    #[serde(default)]
    index: usize,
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

/// Inputs per embeddings request.
///
/// An earlier comment here blamed the *number* of inputs: a 23 KB knowledge doc
/// sent as ~14 chunks in one call had failed with a 500, and the batch was cut
/// to 4 in response. Measured against granite-embed, that attribution is wrong —
/// **128 inputs in one request succeed**. llama.cpp's batch bound applies to a
/// single input, not to the request, so what failed back then was one oversized
/// chunk (the era of a 256-token ceiling), not the count.
///
/// Which leaves throughput as the only thing this number decides, and 4 was
/// leaving a lot of it unused. Per chunk, at ~1000 tokens each:
///
/// ```text
///  4 inputs → 139 ms      16 inputs → 115 ms
///  8 inputs → 116 ms      32 inputs → 107 ms
/// ```
///
/// 16 sits at the knee: four times fewer round trips than before, essentially
/// all of the available gain, and without putting 32k tokens in flight at once
/// on a memory-tight host.
pub(crate) const EMBED_BATCH: usize = 16;

/// A sanity bound rather than a server limit: a runaway value here would put an
/// unbounded amount of text in flight on a memory-tight host. Checked at compile
/// time so raising it past what was measured has to be a deliberate edit.
const _: () = assert!(
    EMBED_BATCH > 0 && EMBED_BATCH <= 32,
    "embedding batch must stay within the measured range"
);

#[async_trait]
impl Embedder for HttpEmbedder {
    async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        let mut out: Vec<Vec<f32>> = Vec::with_capacity(texts.len());
        for batch in texts.chunks(EMBED_BATCH) {
            out.extend(self.embed_batch(batch).await?);
        }
        Ok(out)
    }

    fn dim(&self) -> usize {
        self.dim
    }
}

impl HttpEmbedder {
    /// One embeddings request for at most [`EMBED_BATCH`] inputs.
    async fn embed_batch(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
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

        if body.data.len() != texts.len() {
            anyhow::bail!(
                "embeddings provider returned {} vectors for {} inputs",
                body.data.len(),
                texts.len()
            );
        }

        let mut data = body.data;
        data.sort_by_key(|d| d.index);
        let embeddings: Vec<Vec<f32>> = data.into_iter().map(|d| d.embedding).collect();

        // The LanceDB schema is a fixed-size list of `self.dim`. A vector of any
        // other length fails the Arrow batch build with a cryptic error (or, if it
        // happens to divide evenly, silently misaligns). Fail loudly at the source.
        for (i, e) in embeddings.iter().enumerate() {
            if e.len() != self.dim {
                anyhow::bail!(
                    "embeddings provider returned dim {} but the store expects {} \
                     (vector {}); set the RAG dim to match the embeddings model",
                    e.len(),
                    self.dim,
                    i
                );
            }
        }

        Ok(embeddings)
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

    /// The 23 KB knowledge doc that failed to ingest chunked into ~14 texts, all
    /// sent in ONE request → the llama.cpp embedder answered 500. Requests must be
    /// split into bounded batches (order preserved by concatenation).
    #[test]
    fn embed_splits_large_input_into_bounded_batches() {
        // What matters is that batching is exhaustive and bounded — every chunk
        // embedded exactly once, no request over the cap. The old version also
        // asserted `EMBED_BATCH <= 8` and that 14 chunks *must* be split, both
        // of which encoded the belief that a request fails on input count.
        // Measured against granite-embed, 128 inputs in one request succeed; the
        // server's bound is per input. See `EMBED_BATCH`.
        let texts: Vec<String> = (0..37).map(|i| format!("chunk {i}")).collect();
        let batches: Vec<&[String]> = texts.chunks(EMBED_BATCH).collect();
        assert!(
            batches
                .iter()
                .all(|b| !b.is_empty() && b.len() <= EMBED_BATCH),
            "no batch may be empty or exceed the cap"
        );
        assert_eq!(
            batches.iter().map(|b| b.len()).sum::<usize>(),
            texts.len(),
            "every chunk must be embedded exactly once"
        );
        let seen: Vec<&String> = batches.into_iter().flatten().collect();
        assert_eq!(seen.len(), texts.len(), "batching must not drop or repeat");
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
