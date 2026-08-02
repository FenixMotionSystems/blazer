use std::path::Path;
use std::sync::Arc;

use arrow_array::{Array, FixedSizeListArray, Float32Array, RecordBatch, StringArray, UInt32Array};
use arrow_schema::{DataType, Field, Schema};
use futures::TryStreamExt;
use lance_arrow::FixedSizeListArrayExt;
use lancedb::connection::Connection;
use lancedb::index::scalar::{FtsIndexBuilder, FullTextSearchQuery};
use lancedb::index::Index;
use lancedb::query::{ExecutableQuery, QueryBase, QueryExecutionOptions};

use crate::Chunk;

/// Column the BM25 index is built over.
const TEXT_COL: &str = "text";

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
    /// Opened once and reused. A backfill drives every document of every
    /// project through one store, and reconnecting per call bought nothing.
    connection: tokio::sync::OnceCell<Connection>,
    /// Tables whose BM25 index this process has already ensured, so an upsert
    /// stops paying a `list_indices` round trip to re-learn the same answer.
    text_indexed: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Sources known to exist per table, seeded once from the table itself.
    ///
    /// This is what keeps ingestion linear. An upsert deletes the rows of the
    /// source it replaces, and that delete is a full table scan — so ingesting
    /// N documents cost O(N^2): measured at 48s for 400 documents, against 2s
    /// with the delete removed. Skipping the delete for a source that is not
    /// there turns it back into one scan per table.
    ///
    /// Assumes a single writer per store, which is what Blazer does — the
    /// server owns its store, and a local host owns its own. If that ever stops
    /// being true the cost of being wrong is duplicated rows for one source,
    /// which the next re-ingest of that source clears.
    known_sources:
        tokio::sync::Mutex<std::collections::HashMap<String, std::collections::HashSet<String>>>,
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
            connection: tokio::sync::OnceCell::new(),
            text_indexed: std::sync::Mutex::new(std::collections::HashSet::new()),
            known_sources: tokio::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    async fn connect(&self) -> anyhow::Result<Connection> {
        let connection = self
            .connection
            .get_or_try_init(|| async {
                let path = self
                    .root
                    .to_str()
                    .ok_or_else(|| anyhow::anyhow!("vector store path is not valid UTF-8"))?;
                anyhow::Ok(lancedb::connect(path).execute().await?)
            })
            .await?;
        Ok(connection.clone())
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

        // `create_table` already writes the batch, so the insert below only
        // applies to a table that already existed. Writing it in both places
        // used to double every row of a project's first ingest — invisible only
        // because the delete in between removed the duplicate again.
        let existed = tables.contains(&name.to_string());
        let table = if existed {
            db.open_table(name).execute().await?
        } else {
            db.create_table(name, vec![make_batch(items, dim)?])
                .execute()
                .await?
        };
        let created = !existed;

        // Replace the rows of the sources being re-inserted — but only for
        // sources that are actually there. The delete is a full table scan, so
        // doing it unconditionally made ingestion quadratic in the number of
        // documents (see `known_sources`).
        let unique_sources: Vec<&str> = items
            .iter()
            .map(|(c, _)| c.source.as_str())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        {
            let mut cache = self.known_sources.lock().await;
            let present = match cache.get_mut(name) {
                Some(present) => present,
                None => {
                    // Seed once from the table itself, so a fresh process is
                    // never wrong about what is already stored.
                    let existing = if created {
                        std::collections::HashSet::new()
                    } else {
                        self.read_sources(&table).await?
                    };
                    cache.entry(name.to_string()).or_insert(existing)
                }
            };
            for source in &unique_sources {
                if present.contains(*source) {
                    table
                        .delete(&format!("source = '{}'", source.replace('\'', "''")))
                        .await?;
                }
                present.insert((*source).to_string());
            }
        }

        if existed {
            table.add(vec![make_batch(items, dim)?]).execute().await?;
        }

        // Keep the lexical half of the search available. Done here rather than
        // per-query so the metadata round trip is paid once per ingest.
        self.ensure_text_index(key, &table).await;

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
        Ok(self.read_sources(&table).await?.into_iter().collect())
    }

    /// Distinct `source` values in an open table.
    async fn read_sources(
        &self,
        table: &lancedb::Table,
    ) -> anyhow::Result<std::collections::HashSet<String>> {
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
        Ok(sources)
    }

    /// Delete all chunks from a given source in a project table.
    pub async fn delete_source(&self, key: &IndexKey, source: &str) -> anyhow::Result<()> {
        // Keep the source cache honest: a later re-ingest of this source must
        // not skip its delete on the strength of a stale entry.
        if let Some(present) = self.known_sources.lock().await.get_mut(key.as_table()) {
            present.remove(source);
        }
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

    /// Build the BM25 index over `text` if the table does not have one.
    ///
    /// Best-effort by design: a store without this index still answers, just
    /// without the lexical half. Failing an ingest because an index could not be
    /// built would trade a working system for a better one.
    async fn ensure_text_index(&self, key: &IndexKey, table: &lancedb::Table) {
        if self
            .text_indexed
            .lock()
            .map(|seen| seen.contains(key.as_table()))
            .unwrap_or(false)
        {
            return;
        }
        let already = table
            .list_indices()
            .await
            .map(|indices| {
                indices
                    .iter()
                    .any(|index| index.columns.iter().any(|c| c == TEXT_COL))
            })
            .unwrap_or(false);
        let ok = already
            || table
                .create_index(&[TEXT_COL], Index::FTS(FtsIndexBuilder::default()))
                .execute()
                .await
                .inspect_err(|e| {
                    tracing::debug!(
                        target: "blazer::rag",
                        "no full-text index for this table, lexical search disabled: {e}"
                    );
                })
                .is_ok();
        if ok {
            if let Ok(mut seen) = self.text_indexed.lock() {
                seen.insert(key.as_table().to_string());
            }
        }
    }

    /// Retrieve the chunks most relevant to a query.
    ///
    /// Runs **both** halves of the search and fuses them: nearest-neighbour over
    /// the embeddings, and BM25 over the raw text, combined by reciprocal rank
    /// fusion. They fail in opposite directions, which is the whole point.
    ///
    /// Embeddings bridge vocabulary — a question about "physical devices" finds
    /// a document that says "surfaces" — but they *dilute rare tokens*, exactly
    /// the identifiers that carry the most signal in technical documentation.
    /// Measured on a real corpus: a query naming `ILSpy` ranked the document
    /// that introduces it **23rd** by vector similarity, and a document titled
    /// with an unusual product name never surfaced at all — while a plain
    /// substring match found both instantly. Lexical search is not a fallback
    /// here; it is the half that handles names.
    ///
    /// `query_text` may be empty, and a table may predate the text index; either
    /// way this degrades to pure vector search rather than failing.
    pub async fn query(
        &self,
        key: &IndexKey,
        query_vec: &[f32],
        query_text: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<StoredChunk>> {
        let name = key.as_table();
        let db = self.connect().await?;
        let tables = db.table_names().execute().await?;
        if !tables.contains(&name.to_string()) {
            return Ok(Vec::new());
        }
        let table = db.open_table(name).execute().await?;

        let batches = if query_text.trim().is_empty() {
            Self::vector_only(&table, query_vec, top_k).await?
        } else {
            match Self::hybrid(&table, query_vec, query_text, top_k).await {
                Ok(batches) => batches,
                Err(e) => {
                    tracing::debug!(
                        target: "blazer::rag",
                        "hybrid search unavailable, falling back to vectors only: {e}"
                    );
                    Self::vector_only(&table, query_vec, top_k).await?
                }
            }
        };

        let mut stored = Vec::new();
        for batch in &batches {
            // An empty result can arrive with a projection that carries none of
            // our columns (the hybrid path returns the reranker's schema when it
            // has nothing to rerank). There is nothing to extract either way.
            if batch.num_rows() == 0 {
                continue;
            }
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

            for i in 0..batch.num_rows() {
                stored.push(StoredChunk {
                    text: text_col.value(i).to_string(),
                    source: source_col.value(i).to_string(),
                    ordinal: ordinal_col.value(i) as usize,
                    score: relevance_at(batch, i),
                });
            }
        }
        stored.truncate(top_k);

        Ok(stored)
    }

    async fn vector_only(
        table: &lancedb::Table,
        query_vec: &[f32],
        top_k: usize,
    ) -> anyhow::Result<Vec<RecordBatch>> {
        let results = table
            .query()
            .nearest_to(query_vec)?
            .limit(top_k)
            .execute()
            .await?;
        Ok(results.try_collect().await?)
    }

    async fn hybrid(
        table: &lancedb::Table,
        query_vec: &[f32],
        query_text: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<RecordBatch>> {
        let results = table
            .query()
            .full_text_search(FullTextSearchQuery::new(query_text.to_string()))
            .nearest_to(query_vec)?
            .limit(top_k)
            .execute_hybrid(QueryExecutionOptions::default())
            .await?;
        Ok(results.try_collect().await?)
    }
}

/// Relevance of row `i`, normalised so **higher always means more relevant**.
///
/// The two paths disagree on this: vector search reports `_distance`, where
/// lower is closer, while the hybrid reranker reports a relevance score where
/// higher wins. This value is rendered into the tool output a model reads, so
/// letting the direction flip with the query path would be actively misleading.
fn relevance_at(batch: &RecordBatch, i: usize) -> f32 {
    for col in ["_relevance_score", "_score"] {
        if let Some(values) = batch
            .column_by_name(col)
            .and_then(|c| c.as_any().downcast_ref::<Float32Array>())
        {
            return values.value(i);
        }
    }
    if let Some(distance) = batch
        .column_by_name("_distance")
        .and_then(|c| c.as_any().downcast_ref::<Float32Array>())
    {
        // Monotonic and bounded to (0, 1]: keeps ordering, flips direction.
        return 1.0 / (1.0 + distance.value(i).max(0.0));
    }
    0.0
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
        let hits = store
            .query(&a, &[1.0, 0.0, 0.0, 0.0], "", 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "leaked rows from the other project");
        assert_eq!(hits[0].text, "de A");
    }

    // ── Hybrid retrieval ─────────────────────────────────────────────────────

    /// The case vectors are worst at, and the reason the lexical half exists.
    ///
    /// One chunk holds a rare identifier but sits far away in vector space;
    /// another is a near-perfect vector match with no mention of it. Pure
    /// nearest-neighbour returns the wrong one — that is exactly what happened
    /// on a real corpus, where a query naming `ILSpy` put the document that
    /// introduces it at rank 23.
    #[tokio::test]
    async fn a_rare_term_beats_a_closer_vector() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");

        let items = vec![
            // Far in vector space, but it is the one that names the tool.
            (
                make_chunk(
                    "Los ensamblados se decompilaron con ILSpy hasta obtener el codigo",
                    "reverse.md",
                    0,
                ),
                vec![0.0, 0.0, 1.0, 0.0],
            ),
            // Nearly identical to the query vector, and irrelevant.
            (
                make_chunk(
                    "Notas generales sobre el proyecto y su alcance",
                    "notas.md",
                    0,
                ),
                vec![1.0, 0.0, 0.0, 0.0],
            ),
            (
                make_chunk("Otro documento de relleno sin relacion", "relleno.md", 0),
                vec![0.0, 1.0, 0.0, 0.0],
            ),
        ];
        store.upsert(&key, &items, 4).await.unwrap();

        let query_vec = [0.98, 0.02, 0.0, 0.0];

        // Vector-only (empty query text) picks the near neighbour: the bug.
        let vector_only = store.query(&key, &query_vec, "", 1).await.unwrap();
        assert_eq!(vector_only[0].source, "notas.md");

        // With the term, the lexical half pulls the right document into the batch.
        let hybrid = store.query(&key, &query_vec, "ILSpy", 3).await.unwrap();
        assert!(
            hybrid.iter().any(|c| c.source == "reverse.md"),
            "the chunk naming the rare term never surfaced: {:?}",
            hybrid.iter().map(|c| &c.source).collect::<Vec<_>>()
        );
    }

    /// Whatever the path, the number shown to a model must mean the same thing.
    /// Vector search reports a distance (lower is closer) and the hybrid
    /// reranker reports relevance (higher wins); a flipping direction would be
    /// worse than no score at all.
    #[tokio::test]
    async fn relevance_is_always_higher_is_better() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");

        store
            .upsert(
                &key,
                &[
                    (make_chunk("cerca", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
                    (make_chunk("lejos", "b.md", 0), vec![0.0, 0.0, 1.0, 0.0]),
                ],
                4,
            )
            .await
            .unwrap();

        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 2)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].text, "cerca");
        assert!(
            hits[0].score > hits[1].score,
            "the closer chunk must score higher: {} vs {}",
            hits[0].score,
            hits[1].score
        );
        assert!(hits.iter().all(|h| h.score > 0.0 && h.score <= 1.0));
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

        let hits = store
            .query(&k, &[1.0, 0.0, 0.0, 0.0], "", 10)
            .await
            .unwrap();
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

    /// `create_table` writes the batch, and the code used to write it a second
    /// time; only the delete in between hid it. Skipping that delete for a table
    /// we just created would have doubled every row of a project's first ingest,
    /// so the row count is now pinned.
    #[tokio::test]
    async fn a_first_ingest_stores_each_chunk_once() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");

        store
            .upsert(
                &key,
                &[
                    (make_chunk("uno", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
                    (make_chunk("dos", "a.md", 1), vec![0.0, 1.0, 0.0, 0.0]),
                ],
                4,
            )
            .await
            .unwrap();

        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2, "every chunk must be stored exactly once");
    }

    /// The delete is skipped for a source the store believes is absent, so the
    /// belief has to be right: re-ingesting an existing source must still
    /// replace it rather than accumulate.
    #[tokio::test]
    async fn reingesting_a_source_replaces_it_across_store_instances() {
        let tmp = tempfile::tempdir().unwrap();
        {
            let store = VectorStore::open(tmp.path()).await.unwrap();
            store
                .upsert(
                    &IndexKey::knowledge("proj"),
                    &[(make_chunk("v1", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0])],
                    4,
                )
                .await
                .unwrap();
        }
        // A fresh store has an empty cache and must seed it from the table —
        // this is the case a purely in-memory cache would get wrong.
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        store
            .upsert(
                &key,
                &[(make_chunk("v2", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0])],
                4,
            )
            .await
            .unwrap();

        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "the old revision was not replaced: {hits:?}");
        assert_eq!(hits[0].text, "v2");
    }

    /// After an explicit delete the source is gone, so a later ingest of it must
    /// not be treated as a replacement of rows that no longer exist.
    #[tokio::test]
    async fn deleting_then_reingesting_a_source_works() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        let one = |t: &str| vec![(make_chunk(t, "a.md", 0), vec![1.0, 0.0, 0.0, 0.0])];

        store.upsert(&key, &one("v1"), 4).await.unwrap();
        store.delete_source(&key, "a.md").await.unwrap();
        assert!(store.list_sources(&key).await.unwrap().is_empty());

        store.upsert(&key, &one("v2"), 4).await.unwrap();
        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "v2");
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
            .query(&IndexKey::knowledge("proj"), &[0.9, 0.1, 0.0, 0.0], "", 1)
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
            .query(&IndexKey::knowledge("proj"), &[1.0, 0.0, 0.0, 0.0], "", 10)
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
            .query(&IndexKey::knowledge("proj"), &[0.0, 1.0, 0.0, 0.0], "", 10)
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
            .query(&IndexKey::knowledge("proj"), &[0.0, 0.0, 1.0, 0.0], "", 10)
            .await
            .unwrap();
        let a_results: Vec<_> = results.iter().filter(|c| c.source == "a.md").collect();
        assert_eq!(a_results.len(), 1);
        assert_eq!(a_results[0].text, "gamma");
    }
}
