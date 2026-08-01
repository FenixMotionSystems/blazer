use std::sync::Arc;

use crate::chunk::chunk_markdown;
use crate::embed::Embedder;
use crate::store::{StoredChunk, VectorStore};

/// Tokens a single chunk may reach.
///
/// The binding limit is the embedding server's **physical batch**, not its
/// context. That distinction cost real debugging time, so it is worth stating
/// plainly: llama.cpp clamps `n_ubatch` to `n_batch`, and `-b` defaults to
/// **2048**. Raising `--ctx-size` (or even `-ub`) alone changes nothing — the
/// server keeps rejecting anything past 2048 tokens with
///
/// ```text
/// input (7503 tokens) is too large to process.
/// increase the physical batch size (current batch size: 2048)
/// ```
///
/// Measured against granite-embed: a 2003-token input succeeded and a
/// 2600-token one failed, so the cap sits exactly on that 2048.
///
/// Hence the default: half of a stock server's batch, which is safe on any
/// llama.cpp embedder nobody has tuned, and leaves 2x headroom for
/// [`CHARS_PER_TOKEN`] guessing low on dense text.
///
/// Raise it with `BLAZER_RAG_MAX_CHUNK_TOKENS` once the server is launched with
/// a matching `-b`/`-ub` (e.g. `-b 8192 -ub 8192` allows ~4096 here). Bigger
/// chunks retrieve better, so this is a floor for safety, not a target — but
/// note that a bidirectional embedding model allocates an attention buffer
/// quadratic in `-ub`, so raise the server side deliberately, not to the max.
const DEFAULT_MAX_CHUNK_TOKENS: usize = 1024;

/// The default is only a default if it works everywhere, so guard it at compile
/// time rather than in a test: raising it past a stock `-b` would leave every
/// untuned deployment failing its backfill, and that must not compile.
const _: () = assert!(
    DEFAULT_MAX_CHUNK_TOKENS < 2048,
    "default chunk budget must fit a stock llama.cpp physical batch (-b 2048)"
);

/// Characters per token to assume when converting the token budget into the
/// character budget the chunker takes. Measured at ~3.4 on this corpus; 3.0 is
/// deliberately pessimistic, because dense text (code, accents, CJK) costs more
/// tokens per character and being over the limit fails the whole ingest.
const CHARS_PER_TOKEN: usize = 3;

/// Upper bound on a single chunk, in characters.
fn max_chunk_chars() -> usize {
    let tokens = std::env::var("BLAZER_RAG_MAX_CHUNK_TOKENS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(DEFAULT_MAX_CHUNK_TOKENS);
    tokens.saturating_mul(CHARS_PER_TOKEN)
}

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
    /// oversized input with a 500, which surfaced as "knowledge backfill: ingest
    /// failed". See [`DEFAULT_MAX_CHUNK_TOKENS`] for where that ceiling actually
    /// comes from.
    pub async fn ingest(
        &self,
        project: &str,
        markdown: &str,
        source: &str,
    ) -> anyhow::Result<usize> {
        let max_chars = max_chunk_chars();
        let overlap_chars = max_chars / 10;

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

    /// `max_chunk_chars` reads a process-global, so the tests that touch
    /// `BLAZER_RAG_MAX_CHUNK_TOKENS` must not run beside each other — cargo runs
    /// tests on threads that share one environment.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    const ENV_KEY: &str = "BLAZER_RAG_MAX_CHUNK_TOKENS";

    /// Holds the override in place for its lifetime and restores the previous
    /// value on drop — including on a panicking assertion, so one failing test
    /// cannot leak a budget into the others. Being a guard rather than a
    /// closure lets async tests hold it across an `.await`.
    struct EnvOverride {
        _lock: std::sync::MutexGuard<'static, ()>,
        previous: Option<String>,
    }

    impl EnvOverride {
        fn set(value: Option<&str>) -> Self {
            let lock = ENV_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let previous = std::env::var(ENV_KEY).ok();
            match value {
                Some(v) => std::env::set_var(ENV_KEY, v),
                None => std::env::remove_var(ENV_KEY),
            }
            Self {
                _lock: lock,
                previous,
            }
        }
    }

    impl Drop for EnvOverride {
        fn drop(&mut self) {
            match &self.previous {
                Some(v) => std::env::set_var(ENV_KEY, v),
                None => std::env::remove_var(ENV_KEY),
            }
        }
    }

    fn with_max_chunk_tokens<R>(value: Option<&str>, f: impl FnOnce() -> R) -> R {
        let _guard = EnvOverride::set(value);
        f()
    }

    #[test]
    fn chunk_budget_defaults_to_the_constant() {
        let chars = with_max_chunk_tokens(None, max_chunk_chars);
        assert_eq!(chars, DEFAULT_MAX_CHUNK_TOKENS * CHARS_PER_TOKEN);
    }

    #[test]
    fn chunk_budget_honours_the_env_override() {
        let chars = with_max_chunk_tokens(Some("4096"), max_chunk_chars);
        assert_eq!(chars, 4096 * CHARS_PER_TOKEN);
    }

    #[test]
    fn chunk_budget_ignores_junk_and_zero() {
        // A typo or an empty value must not silently produce a zero budget,
        // which would make `chunk_markdown` emit degenerate chunks forever.
        for bad in ["", "   ", "not-a-number", "0", "-5"] {
            let chars = with_max_chunk_tokens(Some(bad), max_chunk_chars);
            assert_eq!(
                chars,
                DEFAULT_MAX_CHUNK_TOKENS * CHARS_PER_TOKEN,
                "{bad:?} should have fallen back to the default"
            );
        }
    }

    #[test]
    fn configured_budget_bounds_every_chunk() {
        // One heading over one long unbroken body: the chunker can only stay
        // within budget by splitting, so this exercises the windowing path that
        // actually has to respect the limit. Accented text on purpose — the
        // budget is in bytes, and multibyte chars are where an off-by-one hurts.
        let doc = format!("# Sección\n\n{}\n", "palabra ".repeat(4000));

        for tokens in ["64", "256", "1024"] {
            let (budget, chunks) = with_max_chunk_tokens(Some(tokens), || {
                let budget = max_chunk_chars();
                (budget, chunk_markdown(&doc, "long.md", budget, budget / 10))
            });

            assert_eq!(budget, tokens.parse::<usize>().unwrap() * CHARS_PER_TOKEN);
            assert!(chunks.len() > 1, "a 32k doc must split at {tokens} tokens");
            for chunk in &chunks {
                assert!(
                    chunk.text.len() <= budget,
                    "chunk {} is {} bytes, over the {budget}-byte budget",
                    chunk.ordinal,
                    chunk.text.len()
                );
            }
        }
    }

    #[tokio::test]
    async fn ingest_uses_the_configured_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let engine = RagEngine::new(store, Arc::new(MockEmbedder::new(4)));

        let doc = format!("# Long\n\n{}\n", "palabra ".repeat(4000));

        // A tiny budget must produce strictly more chunks than a large one, which
        // is the observable proof that `ingest` reads the override rather than a
        // constant. Both ingests are serialised by the same env guard.
        let small = {
            let _guard = EnvOverride::set(Some("64"));
            engine.ingest("proj", &doc, "small.md").await.unwrap()
        };
        let large = {
            let _guard = EnvOverride::set(Some("1024"));
            engine.ingest("proj", &doc, "large.md").await.unwrap()
        };

        assert!(
            small > large,
            "64-token chunks ({small}) should outnumber 1024-token ones ({large})"
        );
    }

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
