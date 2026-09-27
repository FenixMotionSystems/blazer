//! Blazer's own vector store: append-only segments plus a manifest.
//!
//! Replaces LanceDB (design: `design-notes/diseno/2026-09-18-motor-rag-propio.md`).
//! Same five operations as the LanceDB store, so `RagEngine` and the server do
//! not change. What it keeps from LanceDB is the part Blazer uses — versioned,
//! append-only storage and nearest-neighbour search — without the 257 crates
//! that came with it.
//!
//! On disk, one directory per [`IndexKey`]:
//!
//! ```text
//! <root>/segstore/<table>/
//!   manifest.json     ← which segments exist and which sources are dead. Writing it IS the commit
//!   seg-000001.bin    ← written once, never touched again
//!   seg-000002.bin
//! ```
//!
//! - A write adds a segment, then commits a new manifest (temp file + rename,
//!   atomic on POSIX: a power cut leaves the old manifest, never half of one).
//! - Replacing or deleting a source writes a **tombstone** in the manifest: the
//!   source's chunks in every earlier segment are dead. Segments are not
//!   rewritten.
//! - The vector dimension is fixed by the first write and checked on every
//!   write and query after it, so changing embedding model fails loudly
//!   instead of silently comparing incompatible vectors.
//!
//! Search is two-stage: a sweep over 1-bit signs of the leading dimensions
//! (XOR + popcount, all in RAM) keeps a candidate set, and exact distances
//! rank the survivors. Small indexes skip the sweep and are scanned exactly.
//!
//! **Vectors only, for now.** LanceDB's store also fuses BM25; the quality
//! baseline of 2026-09-19 (`design-notes/bench/rag/`) measured that fusion
//! *lowering* MRR from 0.769 to 0.608 on a real corpus, so whether a lexical
//! half comes back — and how — is decided by measuring, not by default.
//! `query_text` is accepted and ignored until then.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::{IndexKey, StoredChunk};
use crate::Chunk;

const MANIFEST: &str = "manifest.json";
const FORMAT_VERSION: u32 = 1;
const SEGMENT_MAGIC: &[u8; 4] = b"BZSG";
/// Leading dimensions whose signs feed the sweep. Modern embedding models are
/// trained so the first dimensions carry the most on their own.
const SWEEP_DIMS: usize = 256;
/// Survivors of the sweep that get an exact distance. Also the size under
/// which an index is scanned exactly and the sweep is skipped.
const SWEEP_CANDIDATES: usize = 1_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    dim: usize,
    next_segment: u32,
    segments: Vec<SegmentRef>,
    /// Source → first segment id that is still alive for it. Chunks of that
    /// source in any segment with a lower id are dead.
    tombstones: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SegmentRef {
    id: u32,
    sources: Vec<String>,
}

impl Manifest {
    fn new(dim: usize) -> Self {
        Self {
            format: FORMAT_VERSION,
            dim,
            next_segment: 1,
            segments: Vec::new(),
            tombstones: BTreeMap::new(),
        }
    }

    fn is_alive(&self, source: &str, segment: u32) -> bool {
        self.tombstones
            .get(source)
            .map_or(true, |first_alive| segment >= *first_alive)
    }
}

struct LiveChunk {
    segment: u32,
    source: String,
    ordinal: usize,
    text: String,
    vector: Vec<f32>,
    signs: Vec<u64>,
}

struct Table {
    dir: PathBuf,
    manifest: Option<Manifest>,
    chunks: Vec<LiveChunk>,
}

/// Per-project vector store on plain files. One directory per [`IndexKey`].
pub struct SegmentStore {
    root: PathBuf,
    /// Tables loaded so far. Everything of a table lives in RAM once touched:
    /// Blazer's indexes are thousands of chunks, not millions.
    tables: tokio::sync::Mutex<HashMap<String, Table>>,
}

impl SegmentStore {
    /// Open (or create) the store rooted at `root`.
    pub async fn open(root: &Path) -> anyhow::Result<Self> {
        let root = root.join("segstore");
        tokio::fs::create_dir_all(&root).await?;
        Ok(Self {
            root,
            tables: tokio::sync::Mutex::new(HashMap::new()),
        })
    }

    /// Replace every chunk of the sources in `items`, then add `items`.
    pub async fn upsert(
        &self,
        key: &IndexKey,
        items: &[(Chunk, Vec<f32>)],
        dim: usize,
    ) -> anyhow::Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        if let Some((chunk, v)) = items.iter().find(|(_, v)| v.len() != dim) {
            anyhow::bail!(
                "vector of {} has dimension {} but the batch says {dim}",
                chunk.source,
                v.len()
            );
        }

        let mut tables = self.tables.lock().await;
        let table = self.load(&mut tables, key).await?;
        let mut manifest = match &table.manifest {
            Some(existing) => {
                check_dim(existing.dim, dim, key)?;
                existing.clone()
            }
            None => Manifest::new(dim),
        };

        let id = manifest.next_segment;
        let mut sources: Vec<String> = items.iter().map(|(c, _)| c.source.clone()).collect();
        sources.sort();
        sources.dedup();

        write_atomic(
            &table.dir.join(segment_name(id)),
            &encode_segment(items, dim),
        )
        .await?;

        manifest.next_segment = id + 1;
        manifest.segments.push(SegmentRef {
            id,
            sources: sources.clone(),
        });
        for source in &sources {
            manifest.tombstones.insert(source.clone(), id);
        }
        write_atomic(
            &table.dir.join(MANIFEST),
            &serde_json::to_vec_pretty(&manifest)?,
        )
        .await?;

        // Only after the commit: memory never runs ahead of the disk.
        table
            .chunks
            .retain(|c| manifest.is_alive(&c.source, c.segment));
        table.chunks.extend(items.iter().map(|(c, v)| LiveChunk {
            segment: id,
            source: c.source.clone(),
            ordinal: c.ordinal,
            text: c.text.clone(),
            signs: signs_of(v),
            vector: v.clone(),
        }));
        table.manifest = Some(manifest);
        Ok(())
    }

    /// Distinct sources with at least one live chunk. Empty if never written.
    pub async fn list_sources(&self, key: &IndexKey) -> anyhow::Result<Vec<String>> {
        let mut tables = self.tables.lock().await;
        let table = self.load(&mut tables, key).await?;
        let Some(manifest) = &table.manifest else {
            return Ok(Vec::new());
        };
        let mut sources: Vec<String> = manifest
            .segments
            .iter()
            .flat_map(|segment| {
                segment
                    .sources
                    .iter()
                    .filter(|source| manifest.is_alive(source, segment.id))
                    .cloned()
            })
            .collect();
        sources.sort();
        sources.dedup();
        Ok(sources)
    }

    /// Kill every chunk of `source`. A tombstone, not a rewrite.
    pub async fn delete_source(&self, key: &IndexKey, source: &str) -> anyhow::Result<()> {
        let mut tables = self.tables.lock().await;
        let table = self.load(&mut tables, key).await?;
        let Some(existing) = &table.manifest else {
            return Ok(());
        };
        let mut manifest = existing.clone();
        manifest
            .tombstones
            .insert(source.to_string(), manifest.next_segment);
        write_atomic(
            &table.dir.join(MANIFEST),
            &serde_json::to_vec_pretty(&manifest)?,
        )
        .await?;
        table.chunks.retain(|c| c.source != source);
        table.manifest = Some(manifest);
        Ok(())
    }

    /// The `top_k` chunks nearest to `query_vec`, most relevant first.
    pub async fn query(
        &self,
        key: &IndexKey,
        query_vec: &[f32],
        _query_text: &str,
        top_k: usize,
    ) -> anyhow::Result<Vec<StoredChunk>> {
        let mut tables = self.tables.lock().await;
        let table = self.load(&mut tables, key).await?;
        let Some(manifest) = &table.manifest else {
            return Ok(Vec::new());
        };
        check_dim(manifest.dim, query_vec.len(), key)?;

        let candidates: Vec<&LiveChunk> = if table.chunks.len() <= SWEEP_CANDIDATES {
            table.chunks.iter().collect()
        } else {
            let query_signs = signs_of(query_vec);
            let mut swept: Vec<(u32, &LiveChunk)> = table
                .chunks
                .iter()
                .map(|c| (hamming(&c.signs, &query_signs), c))
                .collect();
            swept.select_nth_unstable_by_key(SWEEP_CANDIDATES - 1, |(d, _)| *d);
            swept.truncate(SWEEP_CANDIDATES);
            swept.into_iter().map(|(_, c)| c).collect()
        };

        let mut ranked: Vec<(f32, &LiveChunk)> = candidates
            .into_iter()
            .map(|c| (squared_l2(&c.vector, query_vec), c))
            .collect();
        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
        ranked.truncate(top_k);

        Ok(ranked
            .into_iter()
            .map(|(distance, c)| StoredChunk {
                text: c.text.clone(),
                source: c.source.clone(),
                ordinal: c.ordinal,
                // Same mapping as the LanceDB store: higher is better, in (0, 1].
                score: 1.0 / (1.0 + distance.max(0.0)),
            })
            .collect())
    }

    /// The table for `key`, read from disk the first time it is touched.
    async fn load<'a>(
        &self,
        tables: &'a mut HashMap<String, Table>,
        key: &IndexKey,
    ) -> anyhow::Result<&'a mut Table> {
        let name = key.as_table().to_string();
        if !tables.contains_key(&name) {
            let dir = self.root.join(&name);
            tokio::fs::create_dir_all(&dir).await?;
            let table = read_table(dir).await?;
            tables.insert(name.clone(), table);
        }
        Ok(tables.get_mut(&name).expect("inserted above"))
    }
}

fn check_dim(stored: usize, given: usize, key: &IndexKey) -> anyhow::Result<()> {
    if stored != given {
        anyhow::bail!(
            "index {} was built with vectors of dimension {stored}, got dimension {given}: \
             the embedding model changed, so this index must be rebuilt",
            key.as_table()
        );
    }
    Ok(())
}

async fn read_table(dir: PathBuf) -> anyhow::Result<Table> {
    let manifest_path = dir.join(MANIFEST);
    let manifest: Option<Manifest> = match tokio::fs::read(&manifest_path).await {
        Ok(bytes) => Some(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut chunks = Vec::new();
    if let Some(manifest) = &manifest {
        if manifest.format != FORMAT_VERSION {
            anyhow::bail!(
                "{} has format {}, this build reads {FORMAT_VERSION}",
                manifest_path.display(),
                manifest.format
            );
        }
        for segment in &manifest.segments {
            let alive = segment
                .sources
                .iter()
                .any(|source| manifest.is_alive(source, segment.id));
            if !alive {
                continue;
            }
            let bytes = tokio::fs::read(dir.join(segment_name(segment.id))).await?;
            for (source, ordinal, text, vector) in decode_segment(&bytes, manifest.dim)? {
                if manifest.is_alive(&source, segment.id) {
                    chunks.push(LiveChunk {
                        segment: segment.id,
                        signs: signs_of(&vector),
                        source,
                        ordinal,
                        text,
                        vector,
                    });
                }
            }
        }
    }
    Ok(Table {
        dir,
        manifest,
        chunks,
    })
}

fn segment_name(id: u32) -> String {
    format!("seg-{id:06}.bin")
}

/// Write to a sibling temp file, flush it to disk, then rename over the
/// target: readers see the old file or the new one, never a torn write.
async fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    let tmp = path.with_extension("tmp");
    let mut file = tokio::fs::File::create(&tmp).await?;
    file.write_all(bytes).await?;
    file.sync_all().await?;
    drop(file);
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

/// `BZSG`, format, dim, count, then per chunk: ordinal, source, text, vector.
/// Little-endian, lengths as u32.
fn encode_segment(items: &[(Chunk, Vec<f32>)], dim: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(SEGMENT_MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&(dim as u32).to_le_bytes());
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for (chunk, vector) in items {
        out.extend_from_slice(&(chunk.ordinal as u32).to_le_bytes());
        for field in [&chunk.source, &chunk.text] {
            out.extend_from_slice(&(field.len() as u32).to_le_bytes());
            out.extend_from_slice(field.as_bytes());
        }
        for value in vector {
            out.extend_from_slice(&value.to_le_bytes());
        }
    }
    out
}

type DecodedChunk = (String, usize, String, Vec<f32>);

fn decode_segment(bytes: &[u8], dim: usize) -> anyhow::Result<Vec<DecodedChunk>> {
    let mut at = 0usize;
    let mut take = |n: usize| -> anyhow::Result<&[u8]> {
        let slice = bytes
            .get(at..at + n)
            .ok_or_else(|| anyhow::anyhow!("segment truncated at byte {at}"))?;
        at += n;
        Ok(slice)
    };
    let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().expect("4 bytes")) as usize;

    if take(4)? != SEGMENT_MAGIC {
        anyhow::bail!("not a Blazer segment");
    }
    let format = u32_at(take(4)?);
    if format != FORMAT_VERSION as usize {
        anyhow::bail!("segment format {format}, this build reads {FORMAT_VERSION}");
    }
    let seg_dim = u32_at(take(4)?);
    if seg_dim != dim {
        anyhow::bail!("segment has dimension {seg_dim}, manifest says {dim}");
    }
    let count = u32_at(take(4)?);
    let mut chunks = Vec::with_capacity(count);
    for _ in 0..count {
        let ordinal = u32_at(take(4)?);
        let source_len = u32_at(take(4)?);
        let source = String::from_utf8(take(source_len)?.to_vec())?;
        let text_len = u32_at(take(4)?);
        let text = String::from_utf8(take(text_len)?.to_vec())?;
        let vector = take(dim * 4)?
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().expect("4 bytes")))
            .collect();
        chunks.push((source, ordinal, text, vector));
    }
    Ok(chunks)
}

/// One bit per leading dimension: set when the value is positive.
fn signs_of(vector: &[f32]) -> Vec<u64> {
    let dims = vector.len().min(SWEEP_DIMS);
    let mut words = vec![0u64; dims.div_ceil(64)];
    for (i, value) in vector.iter().take(dims).enumerate() {
        if *value > 0.0 {
            words[i / 64] |= 1 << (i % 64);
        }
    }
    words
}

fn hamming(a: &[u64], b: &[u64]) -> u32 {
    a.iter().zip(b).map(|(x, y)| (x ^ y).count_ones()).sum()
}

/// Squared Euclidean distance — what LanceDB reports as `_distance` for L2.
fn squared_l2(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::IndexKey;
    use crate::Chunk;

    fn make_chunk(text: &str, source: &str, ordinal: usize) -> Chunk {
        Chunk {
            text: text.to_string(),
            source: source.to_string(),
            ordinal,
        }
    }

    fn one(text: &str, source: &str, v: [f32; 4]) -> Vec<(Chunk, Vec<f32>)> {
        vec![(make_chunk(text, source, 0), v.to_vec())]
    }

    #[tokio::test]
    async fn upsert_then_query_returns_nearest() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        let items = vec![
            (make_chunk("alpha", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("beta", "b.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
            (make_chunk("gamma", "c.md", 0), vec![0.0, 0.0, 1.0, 0.0]),
        ];
        store.upsert(&key, &items, 4).await.unwrap();

        let hits = store
            .query(&key, &[0.9, 0.1, 0.0, 0.0], "", 1)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source, "a.md");
    }

    #[tokio::test]
    async fn relevance_is_always_higher_is_better() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        let items = vec![
            (make_chunk("cerca", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("lejos", "b.md", 0), vec![0.0, 0.0, 1.0, 0.0]),
        ];
        store.upsert(&key, &items, 4).await.unwrap();

        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 2)
            .await
            .unwrap();
        assert_eq!(hits[0].text, "cerca");
        assert!(hits[0].score > hits[1].score);
        assert!(hits.iter().all(|h| h.score > 0.0 && h.score <= 1.0));
    }

    #[tokio::test]
    async fn a_first_ingest_stores_each_chunk_once() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        let items = vec![
            (make_chunk("uno", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("dos", "a.md", 1), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store.upsert(&key, &items, 4).await.unwrap();

        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
    }

    #[tokio::test]
    async fn reingesting_a_source_replaces_it_across_store_instances() {
        let tmp = tempfile::tempdir().unwrap();
        let key = IndexKey::knowledge("proj");
        {
            let store = SegmentStore::open(tmp.path()).await.unwrap();
            store
                .upsert(&key, &one("v1", "a.md", [1.0, 0.0, 0.0, 0.0]), 4)
                .await
                .unwrap();
        }
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        store
            .upsert(&key, &one("v2", "a.md", [1.0, 0.0, 0.0, 0.0]), 4)
            .await
            .unwrap();

        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "the old revision was not replaced: {hits:?}");
        assert_eq!(hits[0].text, "v2");
    }

    #[tokio::test]
    async fn what_was_written_survives_reopening() {
        let tmp = tempfile::tempdir().unwrap();
        let key = IndexKey::knowledge("proj");
        {
            let store = SegmentStore::open(tmp.path()).await.unwrap();
            store
                .upsert(&key, &one("persistido", "a.md", [0.0, 1.0, 0.0, 0.0]), 4)
                .await
                .unwrap();
            store
                .upsert(&key, &one("borrado", "b.md", [1.0, 0.0, 0.0, 0.0]), 4)
                .await
                .unwrap();
            store.delete_source(&key, "b.md").await.unwrap();
        }
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        assert_eq!(store.list_sources(&key).await.unwrap(), vec!["a.md"]);
        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "persistido");
    }

    #[tokio::test]
    async fn deleting_then_reingesting_a_source_works() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");

        store
            .upsert(&key, &one("v1", "a.md", [1.0, 0.0, 0.0, 0.0]), 4)
            .await
            .unwrap();
        store.delete_source(&key, "a.md").await.unwrap();
        assert!(store.list_sources(&key).await.unwrap().is_empty());

        store
            .upsert(&key, &one("v2", "a.md", [1.0, 0.0, 0.0, 0.0]), 4)
            .await
            .unwrap();
        let hits = store
            .query(&key, &[1.0, 0.0, 0.0, 0.0], "", 100)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text, "v2");
    }

    #[tokio::test]
    async fn delete_source_removes_only_that_source_even_with_quotes_in_the_name() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        let evil = "a.md' OR '1'='1";
        let items = vec![
            (make_chunk("alpha", evil, 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("beta", "safe.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store.upsert(&key, &items, 4).await.unwrap();
        store.delete_source(&key, evil).await.unwrap();

        let hits = store
            .query(&key, &[0.0, 1.0, 0.0, 0.0], "", 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].source, "safe.md");
    }

    #[tokio::test]
    async fn list_sources_returns_distinct_ingested_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        assert!(store.list_sources(&key).await.unwrap().is_empty());

        let items = vec![
            (make_chunk("a1", "a.md", 0), vec![1.0, 0.0, 0.0, 0.0]),
            (make_chunk("a2", "a.md", 1), vec![0.9, 0.1, 0.0, 0.0]),
            (make_chunk("b1", "b.md", 0), vec![0.0, 1.0, 0.0, 0.0]),
        ];
        store.upsert(&key, &items, 4).await.unwrap();

        let mut got = store.list_sources(&key).await.unwrap();
        got.sort();
        assert_eq!(got, vec!["a.md".to_string(), "b.md".to_string()]);
        assert!(store
            .list_sources(&IndexKey::knowledge("other"))
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn projects_and_scopes_do_not_mix() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let v = [1.0, 0.0, 0.0, 0.0];
        store
            .upsert(
                &IndexKey::knowledge("Fenix Mixer"),
                &one("de A", "a.md", v),
                4,
            )
            .await
            .unwrap();
        store
            .upsert(
                &IndexKey::knowledge("fenix.mixer"),
                &one("de B", "b.md", v),
                4,
            )
            .await
            .unwrap();
        store
            .upsert(&IndexKey::memory("Fenix Mixer"), &one("nota", "n.md", v), 4)
            .await
            .unwrap();

        let hits = store
            .query(&IndexKey::knowledge("Fenix Mixer"), &v, "", 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "leaked rows from another index: {hits:?}");
        assert_eq!(hits[0].text, "de A");
    }

    /// Fixed in the manifest on the first write and checked afterwards. Today
    /// the dimension is hard-coded in the server and never validated, so a new
    /// embedding model silently returns garbage from an old index.
    #[tokio::test]
    async fn a_different_dimension_is_refused_loudly() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        store
            .upsert(&key, &one("v", "a.md", [1.0, 0.0, 0.0, 0.0]), 4)
            .await
            .unwrap();

        let three = vec![(make_chunk("w", "b.md", 0), vec![1.0, 0.0, 0.0])];
        let err = store.upsert(&key, &three, 3).await.unwrap_err().to_string();
        assert!(err.contains("dimension"), "got: {err}");
        let err = store
            .query(&key, &[1.0, 0.0, 0.0], "", 1)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("dimension"), "got: {err}");
    }

    /// The two-stage search (1-bit sweep, then exact distances on the
    /// survivors) must return what an exact scan over everything returns.
    /// Enough chunks that the sweep really prunes.
    #[tokio::test]
    async fn the_two_stage_search_matches_an_exact_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SegmentStore::open(tmp.path()).await.unwrap();
        let key = IndexKey::knowledge("proj");
        let dim = 64;
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed as f64 / u64::MAX as f64) as f32 * 2.0 - 1.0
        };
        let vectors: Vec<Vec<f32>> = (0..5_000)
            .map(|_| (0..dim).map(|_| next()).collect())
            .collect();
        let items: Vec<_> = vectors
            .iter()
            .enumerate()
            .map(|(i, v)| {
                (
                    make_chunk(&format!("c{i}"), &format!("s{}", i % 50), i),
                    v.clone(),
                )
            })
            .collect();
        store.upsert(&key, &items, dim).await.unwrap();

        let query = vectors[1234].iter().map(|x| x + 0.05).collect::<Vec<_>>();
        let mut exact: Vec<(f32, usize)> = vectors
            .iter()
            .enumerate()
            .map(|(i, v)| (squared_l2(v, &query), i))
            .collect();
        exact.sort_by(|a, b| a.0.total_cmp(&b.0));
        let expected: Vec<String> = exact
            .iter()
            .take(10)
            .map(|(_, i)| format!("c{i}"))
            .collect();

        let hits = store.query(&key, &query, "", 10).await.unwrap();
        let got: Vec<String> = hits.iter().map(|h| h.text.clone()).collect();
        assert_eq!(got[0], "c1234");
        let overlap = got.iter().filter(|t| expected.contains(t)).count();
        assert!(
            overlap >= 9,
            "two-stage kept {overlap}/10 of the exact top 10"
        );
    }
}
