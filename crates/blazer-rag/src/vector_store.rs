//! The store `RagEngine` talks to.
//!
//! A thin name over [`SegmentStore`]: the server and the engine open a
//! `VectorStore` and never learn which store sits behind it. During the
//! replacement of LanceDB this was a switch between the two, so both could be
//! measured on the same bench; LanceDB lost nothing and went.

use std::path::Path;

use crate::segment_store::SegmentStore;
use crate::store::{IndexKey, StoredChunk};
use crate::Chunk;

/// Per-project vector store.
pub struct VectorStore(SegmentStore);

impl VectorStore {
    /// Open (or create) the store rooted at `root`.
    pub async fn open(root: &Path) -> anyhow::Result<Self> {
        Ok(Self(SegmentStore::open(root).await?))
    }

    pub async fn upsert(
        &self,
        key: &IndexKey,
        items: &[(Chunk, Vec<f32>)],
        dim: usize,
    ) -> anyhow::Result<()> {
        self.0.upsert(key, items, dim).await
    }

    pub async fn list_sources(&self, key: &IndexKey) -> anyhow::Result<Vec<String>> {
        self.0.list_sources(key).await
    }

    pub async fn delete_source(&self, key: &IndexKey, source: &str) -> anyhow::Result<()> {
        self.0.delete_source(key, source).await
    }

    pub async fn query(
        &self,
        key: &IndexKey,
        query_vec: &[f32],
        query_text: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<StoredChunk>> {
        self.0.query(key, query_vec, query_text, top_k).await
    }
}
