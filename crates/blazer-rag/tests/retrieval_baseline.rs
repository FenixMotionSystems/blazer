//! Retrieval quality and cost of whatever store sits behind `VectorStore`,
//! written to a report so that two stores can be compared line by line.
//!
//! LanceDB is being replaced. The replacement is only worth shipping if it
//! answers at least as well, and that cannot be judged after the fact: the
//! numbers for the store being replaced have to exist before it is removed.
//! This test produces them — and produces the same numbers for any store behind
//! the same API, so the comparison is the same run, twice.
//!
//! ```bash
//! BLAZER_RAG_E2E_URL=http://127.0.0.1:8099 \
//! BLAZER_RAG_E2E_DOCS=/path/to/corpus \
//! BLAZER_RAG_E2E_QUERIES=/path/to/queries.tsv \
//! BLAZER_RAG_E2E_REPORT=/path/to/report.md \
//! BLAZER_RAG_E2E_LABEL=lancedb \
//!   cargo test -p blazer-rag --test retrieval_baseline -- --nocapture
//! ```
//!
//! Queries file: one per line, `category<TAB>query<TAB>expected`, where
//! `expected` is a fragment of the path of the document that answers the query.
//! Blank lines and lines starting with `#` are skipped. Nothing about the corpus
//! lives in this repository: the corpus, the queries and the report are all
//! paths given at run time.

mod common;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use blazer_rag::{Embedder, HttpEmbedder, IndexKey, RagEngine, StoredChunk, VectorStore};

/// How deep the ranking is read. A document found below this counts as a miss.
const TOP_K: usize = 20;

struct Config {
    url: String,
    docs: PathBuf,
    queries: PathBuf,
    report: PathBuf,
    label: String,
}

fn config() -> Option<Config> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let docs = PathBuf::from(var("BLAZER_RAG_E2E_DOCS")?);
    docs.is_dir().then_some(())?;
    Some(Config {
        url: var("BLAZER_RAG_E2E_URL")?,
        docs,
        queries: PathBuf::from(var("BLAZER_RAG_E2E_QUERIES")?),
        report: PathBuf::from(var("BLAZER_RAG_E2E_REPORT")?),
        label: var("BLAZER_RAG_E2E_LABEL").unwrap_or_else(|| "VectorStore".to_string()),
    })
}

struct Query {
    category: String,
    text: String,
    expected: String,
}

fn read_queries(path: &Path) -> Vec<Query> {
    let raw = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read queries at {}: {e}", path.display()));
    raw.lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (Some(category), Some(text), Some(expected)) =
                (parts.next(), parts.next(), parts.next())
            else {
                panic!("query line needs three tab-separated fields: {line:?}");
            };
            Query {
                category: category.trim().to_string(),
                text: text.trim().to_string(),
                expected: expected.trim().to_string(),
            }
        })
        .collect()
}

/// 1-based position of the first hit whose source path contains `expected`.
fn rank_of(hits: &[StoredChunk], expected: &str) -> Option<usize> {
    let expected = expected.to_lowercase();
    hits.iter()
        .position(|hit| hit.source.to_lowercase().contains(&expected))
        .map(|i| i + 1)
}

fn dir_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                dir_bytes(&path)
            } else {
                entry.metadata().map(|m| m.len()).unwrap_or(0)
            }
        })
        .sum()
}

#[derive(Default)]
struct Scores {
    n: usize,
    at1: usize,
    at5: usize,
    at10: usize,
    misses: usize,
    reciprocal_rank_sum: f64,
}

impl Scores {
    fn add(&mut self, rank: Option<usize>) {
        self.n += 1;
        match rank {
            Some(r) => {
                self.at1 += usize::from(r <= 1);
                self.at5 += usize::from(r <= 5);
                self.at10 += usize::from(r <= 10);
                self.reciprocal_rank_sum += 1.0 / r as f64;
            }
            None => self.misses += 1,
        }
    }

    fn mrr(&self) -> f64 {
        if self.n == 0 {
            0.0
        } else {
            self.reciprocal_rank_sum / self.n as f64
        }
    }
}

fn show(rank: Option<usize>) -> String {
    rank.map_or_else(|| "—".to_string(), |r| r.to_string())
}

#[tokio::test]
async fn retrieval_baseline_report() {
    let Some(cfg) = config() else {
        eprintln!(
            "skipping: set BLAZER_RAG_E2E_URL, BLAZER_RAG_E2E_DOCS, \
             BLAZER_RAG_E2E_QUERIES and BLAZER_RAG_E2E_REPORT to run"
        );
        return;
    };
    let queries = read_queries(&cfg.queries);
    assert!(
        !queries.is_empty(),
        "no queries in {}",
        cfg.queries.display()
    );

    let tmp = tempfile::tempdir().unwrap();
    let embedder: Arc<dyn Embedder> = Arc::new(HttpEmbedder::new(
        cfg.url.clone(),
        None,
        "granite-embed".into(),
        768,
    ));
    let engine = RagEngine::new(
        VectorStore::open(tmp.path()).await.unwrap(),
        embedder.clone(),
    );
    let key = IndexKey::knowledge("retrieval-baseline");

    let files = common::markdown_files(&cfg.docs);
    assert!(
        !files.is_empty(),
        "no markdown under {}",
        cfg.docs.display()
    );
    eprintln!("ingesting {} documents…", files.len());
    let started = Instant::now();
    let mut chunks = 0usize;
    let mut failed = 0usize;
    for (name, text) in &files {
        match engine.ingest(&key, text, name).await {
            Ok(n) => chunks += n,
            Err(e) => {
                failed += 1;
                eprintln!("  ingest failed for {name}: {e}");
            }
        }
    }
    let ingest_secs = started.elapsed().as_secs_f64();
    assert!(chunks > 100, "corpus looks too small to measure anything");
    let index_bytes = dir_bytes(tmp.path());

    // A second handle on the same files for the vectors-only half. An empty
    // query text is how `VectorStore::query` is told to skip the text search;
    // any replacement store has to honour that too, or this column lies.
    let vectors_only = VectorStore::open(tmp.path()).await.unwrap();

    let mut hybrid = Scores::default();
    let mut vector = Scores::default();
    let mut by_category: BTreeMap<String, (Scores, Scores)> = BTreeMap::new();
    let mut latencies_ms: Vec<f64> = Vec::new();
    let mut identical_rankings = 0usize;
    let mut rows = String::new();

    for query in &queries {
        let t = Instant::now();
        let hybrid_hits = engine.search(&key, &query.text, TOP_K).await.unwrap();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        latencies_ms.push(ms);

        let embedding = embedder
            .embed(&[query.text.clone()])
            .await
            .unwrap()
            .into_iter()
            .next()
            .expect("empty embedding response");
        let vector_hits = vectors_only
            .query(&key, &embedding, "", TOP_K)
            .await
            .unwrap();

        let same = hybrid_hits
            .iter()
            .map(|c| (&c.source, c.ordinal))
            .eq(vector_hits.iter().map(|c| (&c.source, c.ordinal)));
        identical_rankings += usize::from(same);

        let h = rank_of(&hybrid_hits, &query.expected);
        let v = rank_of(&vector_hits, &query.expected);
        hybrid.add(h);
        vector.add(v);
        let entry = by_category.entry(query.category.clone()).or_default();
        entry.0.add(h);
        entry.1.add(v);

        eprintln!(
            "  híbrido {:>2}  vectores {:>2}  {}",
            show(h),
            show(v),
            query.text
        );
        let _ = writeln!(
            rows,
            "| {} | {} | `{}` | {} | {} | {:.0} |",
            query.category,
            query.text,
            query.expected,
            show(h),
            show(v),
            ms
        );
    }

    latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let mean_ms = latencies_ms.iter().sum::<f64>() / latencies_ms.len() as f64;
    let max_ms = latencies_ms.last().copied().unwrap_or(0.0);

    let mut report = String::new();
    let _ = writeln!(report, "# Línea base de recuperación — {}\n", cfg.label);
    let _ = writeln!(report, "- **Almacén:** {}", cfg.label);
    let _ = writeln!(report, "- **Corpus:** `{}`", cfg.docs.display());
    let _ = writeln!(
        report,
        "- **Documentos:** {} ({} fallaron al ingerir) · **trozos:** {chunks}",
        files.len(),
        failed
    );
    let _ = writeln!(report, "- **Ingesta:** {ingest_secs:.0} s");
    let _ = writeln!(
        report,
        "- **Índice en disco:** {:.1} MB",
        index_bytes as f64 / 1_048_576.0
    );
    let _ = writeln!(
        report,
        "- **Consultas:** {} · ranking leído hasta el puesto {TOP_K}",
        queries.len()
    );
    let _ = writeln!(
        report,
        "- **Latencia híbrida** (con el embedding de la consulta): media {mean_ms:.0} ms · máx {max_ms:.0} ms\n"
    );
    if identical_rankings == queries.len() {
        let _ = writeln!(
            report,
            "> ⚠️ **El híbrido devolvió exactamente lo mismo que solo-vectores en \
             todas las consultas.** Casi seguro que la búsqueda por texto no se \
             está usando: el almacén cae a solo-vectores en silencio si el índice \
             de texto falla. Esta medida NO vale como línea base del híbrido.\n"
        );
    }

    let _ = writeln!(report, "## Resumen\n");
    let _ = writeln!(report, "| | acierto @1 | @5 | @10 | MRR | fallos |");
    let _ = writeln!(report, "|---|---|---|---|---|---|");
    for (name, s) in [("híbrido", &hybrid), ("solo vectores", &vector)] {
        let _ = writeln!(
            report,
            "| {name} | {}/{} | {}/{} | {}/{} | {:.3} | {} |",
            s.at1,
            s.n,
            s.at5,
            s.n,
            s.at10,
            s.n,
            s.mrr(),
            s.misses
        );
    }

    let _ = writeln!(report, "\n## Por categoría (acierto @5)\n");
    let _ = writeln!(report, "| categoría | híbrido | solo vectores |");
    let _ = writeln!(report, "|---|---|---|");
    for (category, (h, v)) in &by_category {
        let _ = writeln!(
            report,
            "| {category} | {}/{} | {}/{} |",
            h.at5, h.n, v.at5, v.n
        );
    }

    let _ = writeln!(report, "\n## Consulta a consulta\n");
    let _ = writeln!(
        report,
        "Puesto del primer trozo del documento esperado; «—» = no aparece en los {TOP_K} primeros.\n"
    );
    let _ = writeln!(
        report,
        "| categoría | consulta | esperado | híbrido | vectores | ms |"
    );
    let _ = writeln!(report, "|---|---|---|---|---|---|");
    report.push_str(&rows);

    if let Some(parent) = cfg.report.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&cfg.report, report).unwrap();
    eprintln!("report written to {}", cfg.report.display());
}
