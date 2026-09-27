//! The store `RagEngine` talks to, with the backend chosen at open time.
//!
//! Two backends while the replacement is measured against the original
//! (`design-notes/diseno/2026-09-18-motor-rag-propio.md`): the LanceDB store
//! and Blazer's own segment store. Same operations, same `IndexKey`, so
//! swapping them changes nothing above this file. Once the own store wins on
//! the quality bench, LanceDB and this switch go away.

use std::path::Path;

use crate::segment_store::SegmentStore;
use crate::store::{IndexKey, LanceStore, StoredChunk};
use crate::Chunk;

/// Environment variable that picks the backend: `segments` for the own store,
/// anything else (or unset) for LanceDB.
pub const STORE_ENV: &str = "BLAZER_RAG_STORE";

enum Backend {
    Lance(LanceStore),
    Segments(SegmentStore),
}

/// Per-project vector store.
pub struct VectorStore(Backend);

impl VectorStore {
    /// Open the backend named by [`STORE_ENV`] at `root`.
    pub async fn open(root: &Path) -> anyhow::Result<Self> {
        match std::env::var(STORE_ENV).as_deref() {
            Ok("segments") => Self::open_segments(root).await,
            _ => Self::open_lance(root).await,
        }
    }

    pub async fn open_lance(root: &Path) -> anyhow::Result<Self> {
        Ok(Self(Backend::Lance(LanceStore::open(root).await?)))
    }

    pub async fn open_segments(root: &Path) -> anyhow::Result<Self> {
        Ok(Self(Backend::Segments(SegmentStore::open(root).await?)))
    }

    pub async fn upsert(
        &self,
        key: &IndexKey,
        items: &[(Chunk, Vec<f32>)],
        dim: usize,
    ) -> anyhow::Result<()> {
        match &self.0 {
            Backend::Lance(store) => store.upsert(key, items, dim).await,
            Backend::Segments(store) => store.upsert(key, items, dim).await,
        }
    }

    pub async fn list_sources(&self, key: &IndexKey) -> anyhow::Result<Vec<String>> {
        match &self.0 {
            Backend::Lance(store) => store.list_sources(key).await,
            Backend::Segments(store) => store.list_sources(key).await,
        }
    }

    pub async fn delete_source(&self, key: &IndexKey, source: &str) -> anyhow::Result<()> {
        match &self.0 {
            Backend::Lance(store) => store.delete_source(key, source).await,
            Backend::Segments(store) => store.delete_source(key, source).await,
        }
    }

    pub async fn query(
        &self,
        key: &IndexKey,
        query_vec: &[f32],
        query_text: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<StoredChunk>> {
        match &self.0 {
            Backend::Lance(store) => store.query(key, query_vec, query_text, top_k).await,
            Backend::Segments(store) => store.query(key, query_vec, query_text, top_k).await,
        }
    }
}
