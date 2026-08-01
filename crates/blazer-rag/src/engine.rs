use std::sync::Arc;

use crate::chunk::chunk_markdown;
use crate::embed::Embedder;
use crate::store::{StoredChunk, VectorStore};

/// Upper bound on a single chunk, in characters. Sized so one chunk stays well
/// inside the embedding server's 512-token physical batch — see `ingest`.
const MAX_CHUNK_CHARS: usize = 1400;

/// High-level RAG engine: chunk + embed + store + search.
pub struct RagEngine {
    store: VectorStore,
    embedder: Arc<dyn Embedder>,
}

impl RagEngine {
    pub fn new(store: VectorStore, embedder: Arc<dyn Embedder>) -> Self {
        Self { store, embedder }
    }

    /// Chunk + embed + upsert one converted markdown doc for a project.
    /// Returns the number of chunks ingested.
    ///
    /// The size bound is the embedding server's, not ours: it refuses any single
    /// input past its physical batch (512 tokens on granite-embed) with a 500,
    /// which surfaced as "knowledge backfill: ingest failed". At 2000 chars a
    /// chunk reached ~590 tokens — roughly 3.4 chars per token — so this leaves
    /// real headroom rather than sitting on the edge, since denser text (code,
    /// accents, CJK) costs more tokens per character.
    pub async fn ingest(
        &self,
        project: &str,
        markdown: &str,
        source: &str,
    ) -> anyhow::Result<usize> {
        let max_chars = MAX_CHUNK_CHARS;
        let overlap_chars = MAX_CHUNK_CHARS / 10;

        let chunks = chunk_markdown(markdown, source, max_chars, overlap_chars);
        if chunks.is_empty() {
            return Ok(0);
        }

        let texts: Vec<String> = chunks.iter().map(|c| c.text.clone()).collect();
        let vectors = self.embedder.embed(&texts).await?;

        // A conformant embedder returns one vector per input. If it returns fewer,
        // `zip` would silently drop the trailing chunks — fail loudly instead.
        if vectors.len() != texts.len() {
            anyhow::bail!(
                "embedder returned {} vectors for {} chunks",
                vectors.len(),
                texts.len()
            );
        }

        let items: Vec<_> = chunks.into_iter().zip(vectors).collect();
        let count = items.len();

        self.store
            .upsert(project, &items, self.embedder.dim())
            .await?;

        Ok(count)
    }

    /// Source names already ingested for `project` (for the startup backfill).
    pub async fn ingested_sources(&self, project: &str) -> anyhow::Result<Vec<String>> {
        self.store.list_sources(project).await
    }

    /// Remove all chunks from a given source.
    pub async fn remove(&self, project: &str, source: &str) -> anyhow::Result<()> {
        self.store.delete_source(project, source).await
    }

    /// Embed the query, return top-k chunks for the project.
    pub async fn search(
        &self,
        project: &str,
        query: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<StoredChunk>> {
        let query_vec = self.embedder.embed(&[query.to_string()]).await?;
        let vec = query_vec
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("empty embedding response"))?;
        self.store.query(project, &vec, top_k).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::tests::MockEmbedder;

    /// A mock embedder that maps known words to orthogonal vectors.
    struct WordMockEmbedder;

    #[async_trait::async_trait]
    impl Embedder for WordMockEmbedder {
        async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
            Ok(texts
                .iter()
                .map(|t| {
                    if t.contains("alpha") {
                        vec![1.0, 0.0, 0.0, 0.0]
                    } else if t.contains("beta") {
                        vec![0.0, 1.0, 0.0, 0.0]
                    } else {
                        vec![0.0, 0.0, 1.0, 0.0]
                    }
                })
                .collect())
        }

        fn dim(&self) -> usize {
            4
        }
    }

    #[tokio::test]
    async fn ingest_and_search_returns_relevant_section() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let embedder = Arc::new(WordMockEmbedder);
        let engine = RagEngine::new(store, embedder);

        let doc = "# Section Alpha\n\nThis is all about alpha and its properties.\n\nLots of alpha content here.\n\nMore alpha discussion.\n\n# Section Beta\n\nThis section covers beta topics exclusively.\n\nBeta has many interesting features.\n\nMore beta details here.\n";

        let count = engine.ingest("proj", doc, "test.md").await.unwrap();
        assert!(count >= 2, "Expected multiple chunks, got {}", count);

        // Search for alpha - should return section alpha
        let results = engine.search("proj", "alpha", 2).await.unwrap();
        assert!(!results.is_empty());
        assert!(
            results[0].text.contains("alpha"),
            "Expected alpha in result"
        );
    }

    #[tokio::test]
    async fn ingest_returns_chunk_count() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let embedder = Arc::new(MockEmbedder::new(4));
        let engine = RagEngine::new(store, embedder);

        let doc = "# Short\n\nJust a brief doc.";
        let count = engine.ingest("proj", doc, "short.md").await.unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn remove_deletes_source() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let embedder = Arc::new(MockEmbedder::new(4));
        let engine = RagEngine::new(store, embedder);

        let doc = "# Test\n\nSome content here for testing.";
        engine.ingest("proj", doc, "test.md").await.unwrap();

        engine.remove("proj", "test.md").await.unwrap();

        let results = engine.search("proj", "test", 10).await.unwrap();
        assert!(results.is_empty());
    }
}
