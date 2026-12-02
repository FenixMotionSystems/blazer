use blazer_core::KnowledgeSearch;
use blazer_rag::{IndexKey, RagEngine};
use std::path::PathBuf;

/// Read one whole knowledge document of a project, by (stem of) its name.
///
/// One implementation for the agent's `knowledge_read` and for the
/// `/api/tools/execute` route a linked TUI uses (DA6): two readers would drift
/// on the extension, the cap or the traversal guard, and the tool the person
/// sees in the TUI would answer differently from the one the web gets.
///
/// Matches by scanning the directory, never by joining the raw name onto the
/// path: that resolves the `.md` extension (the manifest lists stems) and makes
/// `../otro-proyecto/x` simply find nothing.
pub(crate) fn read_knowledge_document(
    projects_root: &std::path::Path,
    project: &str,
    name: &str,
) -> std::io::Result<Option<String>> {
    let kdir = projects_root
        .join(project)
        .join(".blazer")
        .join("knowledge");
    if !kdir.exists() {
        return Ok(None);
    }
    let want = name.trim().trim_end_matches(".md").to_ascii_lowercase();
    if want.is_empty() {
        return Ok(None);
    }
    let mut found: Option<PathBuf> = None;
    for entry in std::fs::read_dir(&kdir)?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let fname = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if stem == want || fname == want {
            found = Some(path);
            break;
        }
    }
    let Some(path) = found else {
        return Ok(None);
    };
    let content = std::fs::read_to_string(&path)?;
    // Cap to keep a large document from blowing the context window; the agent
    // can fall back to knowledge_search for specific sections.
    //
    // Cut on a real boundary, not a byte offset. A char-safe slice still ends
    // inside a word — `"...the configuration val"` — which reads as a corrupt
    // file and tempts the model to complete the fragment itself.
    const CAP: usize = 120_000;
    let head = blazer_rag::truncate_on_boundary(&content, CAP);
    if head.len() < content.len() {
        Ok(Some(format!(
            "{head}\n\n[... document truncated at {} of {} bytes — use knowledge_search for specific sections beyond this point ...]",
            head.len(),
            content.len()
        )))
    } else {
        Ok(Some(content))
    }
}

/// Server-side KnowledgeSearch over the RAG engine. Holds the engine (for
/// semantic search) and the projects root (to read a whole knowledge document
/// off disk). The project slug is passed per-call (from the core's project_slug).
pub struct ServerKnowledgeSearch {
    engine: RagEngine,
    projects_root: PathBuf,
}

impl ServerKnowledgeSearch {
    pub fn new(engine: RagEngine, projects_root: PathBuf) -> Self {
        Self {
            engine,
            projects_root,
        }
    }

    /// `<projects_root>/<project>/.blazer/knowledge` — where uploaded knowledge
    /// documents are stored as `.md` (mirrors `agentes::knowledge_dir`).
    fn knowledge_dir(&self, project: &str) -> PathBuf {
        self.projects_root
            .join(project)
            .join(".blazer")
            .join("knowledge")
    }
}

#[async_trait::async_trait]
impl KnowledgeSearch for ServerKnowledgeSearch {
    /// Searches the project's documentation **and** the agent's own memory,
    /// reported as separate sections.
    ///
    /// They live in separate indexes on purpose (see `IndexKey`) so a question
    /// about the codebase is never answered out of a scratch note. But the
    /// answer to "why is it done this way" is often in memory rather than in a
    /// document, and making the agent guess which to search would cost it a turn
    /// for nothing. So both are queried and the origin is labelled — what the
    /// model needs is *provenance*, not two tools.
    ///
    /// Memory takes a small share of the batch: it is far smaller than the
    /// documentation and should inform an answer, not crowd it out.
    async fn search(&self, project: &str, query: &str, top_k: usize) -> anyhow::Result<String> {
        let memory_k = (top_k / 4).clamp(1, 5);
        let docs = self
            .engine
            .search(&IndexKey::knowledge(project), query, top_k)
            .await?;
        // Best-effort: a project that has never written a memory file must not
        // turn a working documentation search into an error.
        let notes = self
            .engine
            .search(&IndexKey::memory(project), query, memory_k)
            .await
            .unwrap_or_default();

        if docs.is_empty() && notes.is_empty() {
            return Ok("No relevant knowledge found for this query.".to_string());
        }

        let mut output = String::new();
        if !docs.is_empty() {
            output.push_str("## From project documentation\n\n");
            for chunk in &docs {
                output.push_str(&format!(
                    "### {} (score: {:.2})\n{}\n\n",
                    chunk.source, chunk.score, chunk.text
                ));
            }
        }
        if !notes.is_empty() {
            output.push_str("## From agent memory (notes and decisions, not documentation)\n\n");
            for chunk in &notes {
                output.push_str(&format!(
                    "### memory/{} (score: {:.2})\n{}\n\n",
                    chunk.source, chunk.score, chunk.text
                ));
            }
        }
        Ok(output)
    }

    async fn read_document(&self, project: &str, name: &str) -> anyhow::Result<Option<String>> {
        Ok(read_knowledge_document(&self.projects_root, project, name)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_rag::{IndexKey, RagEngine, VectorStore};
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
            .ingest(
                &IndexKey::knowledge("proj-x"),
                "# Doc\n\nalpha content here.",
                "doc.md",
            )
            .await
            .unwrap();
        let ks = ServerKnowledgeSearch::new(engine, tmp.path().to_path_buf());
        let out = ks.search("proj-x", "alpha", 3).await.unwrap();
        assert!(out.contains("doc.md"));
        assert!(out.contains("alpha"));
    }

    /// Documentation and memory answer different kinds of question, so both are
    /// searched — but the model must be able to tell which it is reading. A note
    /// presented as documentation is worse than no note.
    #[tokio::test]
    async fn search_labels_documentation_and_memory_separately() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let engine = RagEngine::new(store, Arc::new(OneEmbedder));
        engine
            .ingest(
                &IndexKey::knowledge("proj-x"),
                "# Protocolo\n\nEl formato del cable es COBS.",
                "protocolo.md",
            )
            .await
            .unwrap();
        engine
            .ingest(
                &IndexKey::memory("proj-x"),
                "# Decision\n\nDescartamos LVGL por complejidad.",
                "decisiones.md",
            )
            .await
            .unwrap();

        let ks = ServerKnowledgeSearch::new(engine, tmp.path().to_path_buf());
        let out = ks.search("proj-x", "formato", 12).await.unwrap();

        assert!(out.contains("From project documentation"), "{out}");
        assert!(out.contains("From agent memory"), "{out}");
        assert!(out.contains("protocolo.md"), "{out}");
        assert!(out.contains("memory/decisiones.md"), "{out}");
        // Provenance must be unambiguous: the memory hit is prefixed.
        assert!(
            !out.contains("### decisiones.md"),
            "memory not labelled: {out}"
        );
    }

    /// A project with no memory at all must still return its documentation.
    #[tokio::test]
    async fn search_works_when_a_project_has_no_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(tmp.path()).await.unwrap();
        let engine = RagEngine::new(store, Arc::new(OneEmbedder));
        engine
            .ingest(
                &IndexKey::knowledge("proj-y"),
                "# Solo docs\n\nContenido documentado.",
                "d.md",
            )
            .await
            .unwrap();
        let ks = ServerKnowledgeSearch::new(engine, tmp.path().to_path_buf());
        let out = ks.search("proj-y", "contenido", 12).await.unwrap();
        assert!(out.contains("d.md"));
        assert!(!out.contains("From agent memory"));
    }

    /// A document past the cap must come back cut on a real boundary. The old
    /// `char_safe_prefix` ended mid-word, which reads as a corrupt file and
    /// invites the model to complete the fragment it was handed.
    #[tokio::test]
    async fn read_document_truncates_on_a_word_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(&tmp.path().join("rag")).await.unwrap();
        let engine = RagEngine::new(store, Arc::new(OneEmbedder));
        let kdir = tmp.path().join("proj-x").join(".blazer").join("knowledge");
        std::fs::create_dir_all(&kdir).unwrap();

        // Comfortably past the 120 KB cap, with no paragraph breaks so the cut
        // has to fall through to the word rule.
        let body = "palabra ".repeat(40_000);
        std::fs::write(kdir.join("grande.md"), format!("# Grande\n\n{body}")).unwrap();
        let ks = ServerKnowledgeSearch::new(engine, tmp.path().to_path_buf());

        let out = ks.read_document("proj-x", "grande").await.unwrap().unwrap();
        assert!(out.contains("truncated at"), "should announce the cut");

        let head = out.split("\n\n[...").next().unwrap();
        let last = head.split_whitespace().last().unwrap();
        assert!(
            last == "palabra" || last == "Grande" || last == "#",
            "truncation cut a word: {last:?}"
        );
    }

    #[tokio::test]
    async fn read_document_returns_whole_file_and_resolves_by_stem() {
        let tmp = tempfile::tempdir().unwrap();
        let store = VectorStore::open(&tmp.path().join("rag")).await.unwrap();
        let engine = RagEngine::new(store, Arc::new(OneEmbedder));
        // Lay out a knowledge doc exactly where the server stores them.
        let kdir = tmp.path().join("proj-x").join(".blazer").join("knowledge");
        std::fs::create_dir_all(&kdir).unwrap();
        std::fs::write(
            kdir.join("fenixmixer-ecosystem.md"),
            "# FenixMixer\n\nFull ecosystem document body.",
        )
        .unwrap();
        let ks = ServerKnowledgeSearch::new(engine, tmp.path().to_path_buf());

        // By stem (as the manifest lists it), by full name, and case-insensitively.
        for name in [
            "fenixmixer-ecosystem",
            "fenixmixer-ecosystem.md",
            "FenixMixer-Ecosystem",
        ] {
            let out = ks.read_document("proj-x", name).await.unwrap();
            assert_eq!(
                out.as_deref(),
                Some("# FenixMixer\n\nFull ecosystem document body."),
                "reading '{name}' must return the whole document"
            );
        }

        // Unknown doc → None (the tool turns this into a helpful message).
        assert!(ks.read_document("proj-x", "nope").await.unwrap().is_none());
        // Path traversal must not escape the knowledge dir.
        assert!(ks
            .read_document("proj-x", "../../../etc/passwd")
            .await
            .unwrap()
            .is_none());
    }
}

#[cfg(test)]
mod linked_project_tests {
    use super::*;

    // DA6: a TUI linked to a project has the documents on the server, not on
    // its disk. `knowledge_read` travels the tool route and must find the same
    // file the web chat's agent finds, by the name the manifest lists (the
    // stem), without opening anything outside that project's folder.
    #[test]
    fn a_project_document_is_read_by_its_stem_and_never_outside_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let projects = tmp.path().join("projects");
        let knowledge = projects
            .join("simracing")
            .join(".blazer")
            .join("knowledge");
        std::fs::create_dir_all(&knowledge).unwrap();
        std::fs::write(knowledge.join("precios.md"), "# Precios\n\n45 EUR\n").unwrap();
        // A document of another project: reachable only by climbing out.
        let other = projects.join("blog").join(".blazer").join("knowledge");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("borrador.md"), "# Ajeno\n").unwrap();

        let found = read_knowledge_document(&projects, "simracing", "precios")
            .unwrap()
            .expect("the document is there");
        assert!(found.contains("45 EUR"), "{found}");

        // With or without the extension: the manifest lists stems, a model
        // copies what it read.
        assert!(read_knowledge_document(&projects, "simracing", "precios.md")
            .unwrap()
            .is_some());

        assert!(read_knowledge_document(&projects, "simracing", "no-existe")
            .unwrap()
            .is_none());
        assert!(read_knowledge_document(&projects, "simracing", "../blog/borrador")
            .unwrap()
            .is_none());
    }
}
