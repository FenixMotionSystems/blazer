use blazer_core::KnowledgeSearch;
use blazer_rag::RagEngine;

/// Server-side KnowledgeSearch over the RAG engine. Holds the engine; the project
/// is passed per-call (from the core's project_slug).
pub struct ServerKnowledgeSearch {
    engine: RagEngine,
}

impl ServerKnowledgeSearch {
    pub fn new(engine: RagEngine) -> Self {
        Self { engine }
    }
}

#[async_trait::async_trait]
impl KnowledgeSearch for ServerKnowledgeSearch {
    async fn search(&self, project: &str, query: &str, top_k: usize) -> anyhow::Result<String> {
        let results = self.engine.search(project, query, top_k).await?;
        if results.is_empty() {
            return Ok("No relevant knowledge found for this query.".to_string());
        }
        let mut output = String::new();
        for chunk in &results {
            output.push_str(&format!(
                "### {} (score: {:.2})\n{}\n\n",
                chunk.source, chunk.score, chunk.text
            ));
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_rag::{RagEngine, VectorStore};
    use std::sync::Arc;

    // Reuse blazer-rag's test embedder shape: maps text → a fixed-dim vector.
    struct OneEmbedder;
    #[async_trait::async_trait]
    impl blazer_rag::Embedder for OneEmbedder {
        async fn embed(&self, texts: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0, 0.0, 0.0]).collect())
        }
        fn dim(&self) -> usize {
            4
        }
    }

    #[tokio::test]
    async fn formats_chunks_for_project() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let engine = RagEngine::new(store, Arc::new(OneEmbedder));
        engine
            .ingest("proj-x", "# Doc\n\nalpha content here.", "doc.md")
            .await
            .unwrap();
        let ks = ServerKnowledgeSearch::new(engine);
        let out = ks.search("proj-x", "alpha", 3).await.unwrap();
        assert!(out.contains("doc.md"));
        assert!(out.contains("alpha"));
    }
}
