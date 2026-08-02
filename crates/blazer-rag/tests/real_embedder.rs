//! End-to-end retrieval against a **real** embedding server and a real corpus.
//!
//! Ignored unless both are provided, because neither can be faked usefully:
//!
//! ```bash
//! BLAZER_RAG_E2E_URL=http://127.0.0.1:8099 \
//! BLAZER_RAG_E2E_DOCS=/path/to/a/docs/tree \
//!   cargo test -p blazer-rag --test real_embedder -- --nocapture
//! ```
//!
//! The assertions are the queries that measurably failed before hybrid search
//! existed. Vector similarity alone put the document introducing `ILSpy` at rank
//! 23 of 4,400 chunks, and never surfaced a document whose subject was an
//! unusual product name at all — both are rare tokens, which is exactly what an
//! embedding compresses away. A unit test cannot catch that: it needs a real
//! embedder and a corpus with real vocabulary.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use blazer_rag::{HttpEmbedder, IndexKey, RagEngine, VectorStore};

fn config() -> Option<(String, PathBuf)> {
    let url = std::env::var("BLAZER_RAG_E2E_URL").ok()?;
    let docs = std::env::var("BLAZER_RAG_E2E_DOCS").ok()?;
    let docs = PathBuf::from(docs);
    docs.is_dir().then_some((url, docs))
}

fn markdown_files(root: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    let name = path
                        .strip_prefix(root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .to_string();
                    out.push((name, text));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// Ingest the corpus once, then answer several queries against it.
#[tokio::test]
async fn real_corpus_finds_rare_terms_and_broad_answers() {
    let Some((url, docs)) = config() else {
        eprintln!("skipping: set BLAZER_RAG_E2E_URL and BLAZER_RAG_E2E_DOCS to run");
        return;
    };

    let tmp = tempfile::tempdir().unwrap();
    let store = VectorStore::open(tmp.path()).await.unwrap();
    let embedder = Arc::new(HttpEmbedder::new(url, None, "granite-embed".into(), 768));
    let engine = RagEngine::new(store, embedder);
    let key = IndexKey::knowledge("e2e");

    let files = markdown_files(&docs);
    assert!(!files.is_empty(), "no markdown under {}", docs.display());
    eprintln!("ingesting {} documents…", files.len());

    let started = std::time::Instant::now();
    let mut chunks = 0usize;
    for (name, text) in &files {
        match engine.ingest(&key, text, name).await {
            Ok(n) => chunks += n,
            // A single unreadable document must not fail the run; that
            // tolerance is the behaviour under test elsewhere.
            Err(e) => eprintln!("  ingest failed for {name}: {e}"),
        }
    }
    eprintln!(
        "ingested {chunks} chunks from {} docs in {:.0}s",
        files.len(),
        started.elapsed().as_secs_f32()
    );
    assert!(chunks > 100, "corpus looks too small to be meaningful");

    // (query, a substring that must appear in the source path of some hit)
    let cases: &[(&str, &str)] = &[
        // Rare tool name: rank 23 with vectors alone.
        ("decompilacion de ensamblados con ILSpy", "reverse"),
        // Rare product name: never surfaced with vectors alone.
        ("estado del importador de dashboards de SimHub", "simhub"),
        // Was present in the index and never retrieved: the answering chunk is a
        // budget table, and tables lose to prose on a paraphrased question.
        (
            "presupuesto de memoria del framebuffer de la pantalla del volante",
            "display-hardware-profiles",
        ),
    ];

    let mut failures = Vec::new();
    for (query, want) in cases {
        let hits = engine.search(&key, query, 12).await.unwrap();
        let found = hits
            .iter()
            .position(|h| h.source.to_lowercase().contains(want));
        match found {
            Some(rank) => eprintln!("  ok   [{}] {query}", rank + 1),
            None => {
                eprintln!("  MISS      {query}");
                for h in hits.iter().take(5) {
                    eprintln!("           got {}", h.source);
                }
                failures.push(*query);
            }
        }
    }
    assert!(
        failures.is_empty(),
        "queries found nothing relevant: {failures:?}"
    );
}

/// Two projects whose names fold to the same slug must not see each other's
/// documents — verified against the real store rather than a mock.
#[tokio::test]
async fn colliding_projects_stay_isolated_on_a_real_store() {
    let Some((url, _)) = config() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let store = VectorStore::open(tmp.path()).await.unwrap();
    let embedder = Arc::new(HttpEmbedder::new(url, None, "granite-embed".into(), 768));
    let engine = RagEngine::new(store, embedder);

    let a = IndexKey::knowledge("Fenix Mixer");
    let b = IndexKey::knowledge("fenix.mixer");
    engine
        .ingest(&a, "# A\n\nEl mezclador tiene un router matricial.", "a.md")
        .await
        .unwrap();
    engine
        .ingest(
            &b,
            "# B\n\nEl simulador tiene una plataforma de movimiento.",
            "b.md",
        )
        .await
        .unwrap();

    let from_a = engine.search(&a, "router matricial", 10).await.unwrap();
    assert!(from_a.iter().all(|c| c.source == "a.md"), "leaked into A");
    let from_b = engine.search(&b, "router matricial", 10).await.unwrap();
    assert!(from_b.iter().all(|c| c.source == "b.md"), "leaked into B");
}
