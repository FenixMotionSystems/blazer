//! What every store shares: the chunk a search returns, and the key that names
//! one index. The store itself is `SegmentStore` (see `segment_store.rs`),
//! reached through `VectorStore`.
//!
//! LanceDB lived here until 2026-09-27. It went because Blazer's own store
//! matched it query for query on the quality bench (MRR 0.769, 23 of 24
//! queries at the same rank) with ~25 ms per search instead of ~430, and
//! without the 257 crates it pulled in. Its BM25 half went with it: the same
//! bench measured that fusion *lowering* MRR to 0.608. See
//! `design-notes/diseno/2026-09-18-motor-rag-propio.md`.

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
