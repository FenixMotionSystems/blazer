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

/// Names one index inside the store: which project, and which kind of content
/// within it.
///
/// The project string alone is not a safe table name. Two different projects
/// can arrive with the *same* slug — `slugify` maps "Fenix Mixer", "Fénix-Mixer"
/// and "fenix.mixer" all to `fenix-mixer` — and a caller that is not the server
/// (a local/direct host keying by directory name) has no uniqueness guarantee at
/// all. Sharing a table silently merges two projects' knowledge, which is the
/// worst possible failure: retrieval keeps working and quietly answers from the
/// wrong repository.
///
/// So the table name carries a **stable hash of the exact inputs**. Identical
/// inputs always resolve to the same table; anything different gets its own,
/// even when the readable part collides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexKey {
    table: String,
}

impl IndexKey {
    /// Uploaded project documentation — what `knowledge_search` reads.
    pub const KNOWLEDGE: &'static str = "knowledge";
    /// Agent memory kept as markdown alongside the project.
    pub const MEMORY: &'static str = "memory";

    pub fn new(project: &str, scope: &str) -> Self {
        // Hash the raw inputs with a separator that cannot appear in either, so
        // ("ab", "c") and ("a", "bc") stay distinct.
        let digest = fnv1a64(&format!("{project}\u{1}{scope}"));
        Self {
            table: format!(
                "{}__{}__{digest:016x}",
                table_safe(project),
                table_safe(scope)
            ),
        }
    }

    pub fn knowledge(project: &str) -> Self {
        Self::new(project, Self::KNOWLEDGE)
    }

    pub fn memory(project: &str) -> Self {
        Self::new(project, Self::MEMORY)
    }

    pub fn as_table(&self) -> &str {
        &self.table
    }
}

/// FNV-1a. Deliberately not `DefaultHasher`: this value ends up in a **table
/// name on disk**, and `DefaultHasher`'s output is explicitly not stable across
/// Rust releases — a toolchain upgrade would silently orphan every index.
fn fnv1a64(data: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Readable, filesystem-safe part of a table name. Purely cosmetic — the hash is
/// what makes the name unique — so lossy folding here is fine.
fn table_safe(s: &str) -> String {
    let folded: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = folded.trim_matches('_');
    let capped: String = trimmed.chars().take(40).collect();
    if capped.is_empty() {
        "x".to_string()
    } else {
        capped
    }
}

/// Per-project LanceDB vector store. One table per [`IndexKey`].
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
        key: &IndexKey,
        items: &[(Chunk, Vec<f32>)],
        dim: usize,
    ) -> anyhow::Result<()> {
        if items.is_empty() {
            return Ok(());
        }

        let name = key.as_table();
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;

        let table = if tables.contains(&name.to_string()) {
            db.open_table(name).execute().await?
        } else {
            let batch = make_batch(items, dim)?;
            db.create_table(name, vec![batch]).execute().await?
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
    pub async fn list_sources(&self, key: &IndexKey) -> anyhow::Result<Vec<String>> {
        let name = key.as_table();
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;
        if !tables.contains(&name.to_string()) {
            return Ok(Vec::new());
        }
        let table = db.open_table(name).execute().await?;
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
    pub async fn delete_source(&self, key: &IndexKey, source: &str) -> anyhow::Result<()> {
        let name = key.as_table();
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;
        if !tables.contains(&name.to_string()) {
            return Ok(());
        }
        let table = db.open_table(name).execute().await?;
        table
            .delete(&format!("source = '{}'", source.replace('\'', "''")))
            .await?;
        Ok(())
    }

    /// Query the vector store for the nearest chunks to a query vector.
    pub async fn query(
        &self,
        key: &IndexKey,
        query_vec: &[f32],
        top_k: usize,
    ) -> anyhow::Result<Vec<StoredChunk>> {
        let name = key.as_table();
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;
        if !tables.contains(&name.to_string()) {
            return Ok(Vec::new());
        }
        let table = db.open_table(name).execute().await?;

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

    // ── Index isolation ──────────────────────────────────────────────────────

    /// The table name is persisted state: the same project must resolve to the
    /// same table on every run, or an index silently becomes unreachable.
    #[test]
    fn the_same_key_always_resolves_to_the_same_table() {
        assert_eq!(
            IndexKey::knowledge("fenix-mixer").as_table(),
            IndexKey::knowledge("fenix-mixer").as_table()
        );
    }

    /// Pins the hash. Changing the algorithm orphans every index on disk, so
    /// this test exists to make that a deliberate, visible decision rather than
    /// a silent side effect of a refactor.
    #[test]
    fn the_table_name_is_stable_across_builds() {
        assert_eq!(
            IndexKey::knowledge("fenix-mixer").as_table(),
            "fenix_mixer__knowledge__b1601e607f1ca43e"
        );
    }

    /// The defect this key type exists for. Distinct projects reach the store
    /// with names that fold together, and sharing a table would silently answer
    /// one project's questions from another's documents.
    #[test]
    fn names_that_fold_together_still_get_separate_tables() {
        let a = IndexKey::knowledge("Fenix Mixer");
        let b = IndexKey::knowledge("fenix.mixer");
        let c = IndexKey::knowledge("fénix-mixer");
        assert_ne!(a.as_table(), b.as_table());
        assert_ne!(b.as_table(), c.as_table());
        assert_ne!(a.as_table(), c.as_table());
    }

    #[test]
    fn scopes_do_not_share_a_table() {
        let project = "blazer";
        assert_ne!(
            IndexKey::knowledge(project).as_table(),
            IndexKey::memory(project).as_table()
        );
    }

    /// The separator must make ("ab","c") and ("a","bc") distinct, or two
    /// unrelated scopes could collide through the concatenation alone.
    #[test]
    fn the_project_scope_boundary_is_unambiguous() {
        assert_ne!(
            IndexKey::new("ab", "c").as_table(),
            IndexKey::new("a", "bc").as_table()
        );
    }

    #[test]
    fn table_names_are_filesystem_safe() {
        for raw in ["../escape", "a/b\\c", "  ", "Ñandú 🔥", ""] {
            let name = IndexKey::knowledge(raw).table;
            assert!(
                name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
                "unsafe table name from {raw:?}: {name}"
            );
            assert!(!name.is_empty());
        }
    }

    /// End to end: two projects whose readable names collide never see each
    /// other's rows.
    #[tokio::test]
    async fn colliding_project_names_keep_separate_data() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();

        let a = IndexKey::knowledge("Fenix Mixer");
        let b = IndexKey::knowledge("fenix.mixer");
        store
            .upsert(
                &a,
                &[(make_chunk("de A", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0])],
                4,
            )
            .await
            .unwrap();
        store
            .upsert(
                &b,
                &[(make_chunk("de B", "b.md", 0), vec![1.0, 0.0, 0.0, 0.0])],
                4,
            )
            .await
            .unwrap();

        assert_eq!(store.list_sources(&a).await.unwrap(), vec!["a.md"]);
        assert_eq!(store.list_sources(&b).await.unwrap(), vec!["b.md"]);

        // Identical query vector: without isolation this would return both.
        let hits = store.query(&a, &[1.0, 0.0, 0.0, 0.0], 10).await.unwrap();
        assert_eq!(hits.len(), 1, "leaked rows from the other project");
        assert_eq!(hits[0].text, "de A");
    }

    /// Memory and knowledge live in the same project but must not mix in a
    /// search — memory is the agent's notes, not the project's documentation.
    #[tokio::test]
    async fn memory_and_knowledge_do_not_mix() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();

        let k = IndexKey::knowledge("blazer");
        let m = IndexKey::memory("blazer");
        store
            .upsert(
                &k,
                &[(make_chunk("doc", "d.md", 0), vec![1.0, 0.0, 0.0, 0.0])],
                4,
            )
            .await
            .unwrap();
        store
            .upsert(
                &m,
                &[(make_chunk("nota", "n.md", 0), vec![1.0, 0.0, 0.0, 0.0])],
                4,
            )
            .await
            .unwrap();

        let hits = store.query(&k, &[1.0, 0.0, 0.0, 0.0], 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "doc");
    }

    #[tokio::test]
    async fn list_sources_returns_distinct_ingested_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        // Empty project / never ingested → no sources.
        assert!(store
            .list_sources(&IndexKey::knowledge("proj"))
            .await
            .unwrap()
            .is_empty());

        let items = vec![
            (make_chunk("a1", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("a2", "a.md", 1), vec![0.9, 0.1, 0.0, 0.0]),
            (make_chunk("b1", "b.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store
            .upsert(&IndexKey::knowledge("proj"), &items, 4)
            .await
            .unwrap();

        let mut got = store
            .list_sources(&IndexKey::knowledge("proj"))
            .await
            .unwrap();
        got.sort();
        assert_eq!(got, vec!["a.md".to_string(), "b.md".to_string()]);
        // A different project is unaffected.
        assert!(store
            .list_sources(&IndexKey::knowledge("other"))
            .await
            .unwrap()
            .is_empty());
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

        store
            .upsert(&IndexKey::knowledge("proj"), &items, 4)
            .await
            .unwrap();

        let results = store
            .query(&IndexKey::knowledge("proj"), &[0.9, 0.1, 0.0, 0.0], 1)
            .await
            .unwrap();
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
        store
            .upsert(&IndexKey::knowledge("proj"), &items, 4)
            .await
            .unwrap();

        store
            .delete_source(&IndexKey::knowledge("proj"), "a.md")
            .await
            .unwrap();

        let results = store
            .query(&IndexKey::knowledge("proj"), &[1.0, 0.0, 0.0, 0.0], 10)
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
        store
            .upsert(&IndexKey::knowledge("proj"), &items, 4)
            .await
            .unwrap();

        store
            .delete_source(&IndexKey::knowledge("proj"), evil_source)
            .await
            .unwrap();

        // If escaping holds: only the evil-sourced row is gone, safe.md survives.
        // If injection succeeds via the OR clause: safe.md would ALSO be deleted
        // (or the malformed filter would error differently).
        let results = store
            .query(&IndexKey::knowledge("proj"), &[0.0, 1.0, 0.0, 0.0], 10)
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
        store
            .upsert(&IndexKey::knowledge("proj"), &items, 4)
            .await
            .unwrap();

        // Second upsert with 1 chunk (same source)
        let items2 = vec![(make_chunk("gamma", "a.md", 0), vec![0.0, 0.0, 1.0, 0.0])];
        store
            .upsert(&IndexKey::knowledge("proj"), &items2, 4)
            .await
            .unwrap();

        // Query should only find the new chunk from a.md
        let results = store
            .query(&IndexKey::knowledge("proj"), &[0.0, 0.0, 1.0, 0.0], 10)
            .await
            .unwrap();
        let a_results: Vec<_> = results.iter().filter(|c| c.source == "a.md").collect();
        assert_eq!(a_results.len(), 1);
        assert_eq!(a_results[0].text, "gamma");
    }
}
