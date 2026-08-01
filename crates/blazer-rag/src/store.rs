use std::path::Path;
use std::sync::Arc;

use arrow_array::{Array, FixedSizeListArray, Float32Array, RecordBatch, StringArray, UInt32Array};
use arrow_schema::{DataType, Field, Schema};
use futures::TryStreamExt;
use lance_arrow::FixedSizeListArrayExt;
use lancedb::connection::Connection;
use lancedb::query::{ExecutableQuery, QueryBase};

use crate::Chunk;

/// A chunk retrieved from the vector store, including a relevance score.
#[derive(Debug, Clone)]
pub struct StoredChunk {
    pub text: String,
    pub source: String,
    pub ordinal: usize,
    pub score: f32,
}

/// Per-project LanceDB vector store. One table per project slug.
pub struct VectorStore {
    root: std::path::PathBuf,
}

fn schema_for(dim: usize) -> Arc<Schema> {
    Arc::new(Schema::new(vec![
        Field::new("text", DataType::Utf8, false),
        Field::new("source", DataType::Utf8, false),
        Field::new("ordinal", DataType::UInt32, false),
        Field::new(
            "vector",
            DataType::FixedSizeList(
                Arc::new(Field::new("item", DataType::Float32, true)),
                dim as i32,
            ),
            false,
        ),
    ]))
}

fn make_batch(items: &[(Chunk, Vec<f32>)], dim: usize) -> anyhow::Result<RecordBatch> {
    let texts: Vec<&str> = items.iter().map(|(c, _)| c.text.as_str()).collect();
    let sources: Vec<&str> = items.iter().map(|(c, _)| c.source.as_str()).collect();
    let ordinals: Vec<u32> = items.iter().map(|(c, _)| c.ordinal as u32).collect();

    let values: Vec<f32> = items.iter().flat_map(|(_, v)| v.iter().copied()).collect();
    let values_array = Float32Array::from(values);
    let vector_array = FixedSizeListArray::try_new_from_values(values_array, dim as i32)?;

    Ok(RecordBatch::try_new(
        schema_for(dim),
        vec![
            Arc::new(StringArray::from(texts)),
            Arc::new(StringArray::from(sources)),
            Arc::new(UInt32Array::from(ordinals)),
            Arc::new(vector_array),
        ],
    )?)
}

impl VectorStore {
    /// Open (or create) the vector store rooted at `root`.
    pub async fn open(root: &Path) -> anyhow::Result<Self> {
        tokio::fs::create_dir_all(root).await?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    async fn connect(&self) -> anyhow::Result<Connection> {
        let path = self.root.to_str().unwrap();
        Ok(lancedb::connect(path).execute().await?)
    }

    /// Upsert chunks for a project table. Replaces all rows whose `source`
    /// matches (re-ingest), then inserts the new vectors.
    pub async fn upsert(
        &self,
        project: &str,
        items: &[(Chunk, Vec<f32>)],
        dim: usize,
    ) -> anyhow::Result<()> {
        if items.is_empty() {
            return Ok(());
        }

        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;

        let table = if tables.contains(&project.to_string()) {
            db.open_table(project).execute().await?
        } else {
            let batch = make_batch(items, dim)?;
            db.create_table(project, vec![batch]).execute().await?
        };

        // Delete old rows for the sources being re-inserted
        let unique_sources: Vec<&str> = items
            .iter()
            .map(|(c, _)| c.source.as_str())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        for source in &unique_sources {
            table
                .delete(&format!("source = '{}'", source.replace('\'', "''")))
                .await?;
        }

        // Insert new data
        let batch = make_batch(items, dim)?;
        table.add(vec![batch]).execute().await?;

        Ok(())
    }

    /// Distinct `source` names already stored for `project`. Empty if the
    /// project has never been ingested (no table). Used by the startup backfill
    /// to skip docs already indexed.
    pub async fn list_sources(&self, project: &str) -> anyhow::Result<Vec<String>> {
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;
        if !tables.contains(&project.to_string()) {
            return Ok(Vec::new());
        }
        let table = db.open_table(project).execute().await?;
        let results = table.query().limit(1_000_000).execute().await?;
        let batches: Vec<RecordBatch> = results.try_collect().await?;
        let mut sources = std::collections::HashSet::new();
        for batch in &batches {
            if let Some(col) = batch
                .column_by_name("source")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
            {
                for i in 0..batch.num_rows() {
                    sources.insert(col.value(i).to_string());
                }
            }
        }
        Ok(sources.into_iter().collect())
    }

    /// Delete all chunks from a given source in a project table.
    pub async fn delete_source(&self, project: &str, source: &str) -> anyhow::Result<()> {
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;
        if !tables.contains(&project.to_string()) {
            return Ok(());
        }
        let table = db.open_table(project).execute().await?;
        table
            .delete(&format!("source = '{}'", source.replace('\'', "''")))
            .await?;
        Ok(())
    }

    /// Query the vector store for the nearest chunks to a query vector.
    pub async fn query(
        &self,
        project: &str,
        query_vec: &[f32],
        top_k: usize,
    ) -> anyhow::Result<Vec<StoredChunk>> {
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;
        if !tables.contains(&project.to_string()) {
            return Ok(Vec::new());
        }
        let table = db.open_table(project).execute().await?;

        let results = table
            .query()
            .nearest_to(query_vec)?
            .limit(top_k)
            .execute()
            .await?;

        let batches: Vec<RecordBatch> = results.try_collect().await?;

        let mut stored = Vec::new();
        for batch in &batches {
            let text_col = batch
                .column_by_name("text")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
                .ok_or_else(|| anyhow::anyhow!("missing text column"))?;
            let source_col = batch
                .column_by_name("source")
                .and_then(|c| c.as_any().downcast_ref::<StringArray>())
                .ok_or_else(|| anyhow::anyhow!("missing source column"))?;
            let ordinal_col = batch
                .column_by_name("ordinal")
                .and_then(|c| c.as_any().downcast_ref::<UInt32Array>())
                .ok_or_else(|| anyhow::anyhow!("missing ordinal column"))?;
            let distance_col = batch
                .column_by_name("_distance")
                .and_then(|c| c.as_any().downcast_ref::<Float32Array>());

            for i in 0..batch.num_rows() {
                stored.push(StoredChunk {
                    text: text_col.value(i).to_string(),
                    source: source_col.value(i).to_string(),
                    ordinal: ordinal_col.value(i) as usize,
                    score: distance_col.map(|d| d.value(i)).unwrap_or(0.0),
                });
            }
        }

        Ok(stored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_chunk(text: &str, source: &str, ordinal: usize) -> Chunk {
        Chunk {
            text: text.to_string(),
            source: source.to_string(),
            ordinal,
        }
    }

    #[tokio::test]
    async fn list_sources_returns_distinct_ingested_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        // Empty project / never ingested → no sources.
        assert!(store.list_sources("proj").await.unwrap().is_empty());

        let items = vec![
            (make_chunk("a1", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("a2", "a.md", 1), vec![0.9, 0.1, 0.0, 0.0]),
            (make_chunk("b1", "b.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store.upsert("proj", &items, 4).await.unwrap();

        let mut got = store.list_sources("proj").await.unwrap();
        got.sort();
        assert_eq!(got, vec!["a.md".to_string(), "b.md".to_string()]);
        // A different project is unaffected.
        assert!(store.list_sources("other").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn upsert_then_query_returns_nearest() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();

        let items = vec![
            (make_chunk("alpha", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("beta", "b.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
            (make_chunk("gamma", "c.md", 0), vec![0.0, 0.0, 1.0, 0.0]),
        ];

        store.upsert("proj", &items, 4).await.unwrap();

        let results = store.query("proj", &[0.9, 0.1, 0.0, 0.0], 1).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].source, "a.md");
    }

    #[tokio::test]
    async fn delete_source_removes_only_that_source() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();

        let items = vec![
            (make_chunk("alpha", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("beta", "b.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store.upsert("proj", &items, 4).await.unwrap();

        store.delete_source("proj", "a.md").await.unwrap();

        let results = store
            .query("proj", &[1.0, 0.0, 0.0, 0.0], 10)
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].source, "b.md");
    }

    // `delete()` builds its filter via string interpolation with manual
    // `'` → `''` escaping (store.rs, upsert/delete_source), not a
    // parameterized query — the classic injection-risk shape. `source`
    // values may come from user-uploaded filenames. Prove empirically
    // (against a REAL LanceDB, not a mock) whether the escaping actually
    // holds against LanceDB's filter parser, rather than assume either way.
    #[tokio::test]
    async fn delete_source_with_sql_special_characters_only_deletes_that_source() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();

        let evil_source = "a.md' OR '1'='1";
        let items = vec![
            (
                make_chunk("alpha", evil_source, 0),
                vec![1.0, 0.0, 0.0, 0.0],
            ),
            (make_chunk("beta", "safe.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store.upsert("proj", &items, 4).await.unwrap();

        store.delete_source("proj", evil_source).await.unwrap();

        // If escaping holds: only the evil-sourced row is gone, safe.md survives.
        // If injection succeeds via the OR clause: safe.md would ALSO be deleted
        // (or the malformed filter would error differently).
        let results = store
            .query("proj", &[0.0, 1.0, 0.0, 0.0], 10)
            .await
            .unwrap();
        assert_eq!(
            results.len(),
            1,
            "the unrelated 'safe.md' row must survive deleting the crafted source"
        );
        assert_eq!(results[0].source, "safe.md");
    }

    #[tokio::test]
    async fn reupsert_replaces_source() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();

        // First upsert with 2 chunks
        let items = vec![
            (make_chunk("alpha", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("beta", "a.md", 1), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store.upsert("proj", &items, 4).await.unwrap();

        // Second upsert with 1 chunk (same source)
        let items2 = vec![(make_chunk("gamma", "a.md", 0), vec![0.0, 0.0, 1.0, 0.0])];
        store.upsert("proj", &items2, 4).await.unwrap();

        // Query should only find the new chunk from a.md
        let results = store
            .query("proj", &[0.0, 0.0, 1.0, 0.0], 10)
            .await
            .unwrap();
        let a_results: Vec<_> = results.iter().filter(|c| c.source == "a.md").collect();
        assert_eq!(a_results.len(), 1);
        assert_eq!(a_results[0].text, "gamma");
    }
}
