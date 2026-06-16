//! Workload taxonomy and the canonical server route map, shared by the server
//! and every surface (TUI, web, FenixPad, Nexus). Single source of truth so a
//! new surface inherits endpoints for free and the server cannot drift.
//!
//! See docs/architecture/provider-config-and-relay.md.

use serde::{Deserialize, Serialize};

/// One job a surface needs a model for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Workload {
    Llm,
    Fim,
    Title,
    Ocr,
    Vision,
    Embeddings,
}

impl Workload {
    pub const ALL: [Workload; 6] = [
        Workload::Llm,
        Workload::Fim,
        Workload::Title,
        Workload::Ocr,
        Workload::Vision,
        Workload::Embeddings,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Workload::Llm => "llm",
            Workload::Fim => "fim",
            Workload::Title => "title",
            Workload::Ocr => "ocr",
            Workload::Vision => "vision",
            Workload::Embeddings => "embeddings",
        }
    }

    pub fn from_str(value: &str) -> Option<Workload> {
        Workload::ALL.into_iter().find(|w| w.as_str() == value)
    }

    /// Canonical path on a blazer-server for this workload. Dedicated route per
    /// workload (except `llm`, which is the OpenAI-standard `/v1`). Combined with
    /// a server base IP to form the full endpoint in `server` mode.
    pub fn server_path(self) -> &'static str {
        match self {
            Workload::Llm => "/v1/chat/completions",
            Workload::Fim => "/api/fim",
            Workload::Title => "/api/backend/title",
            Workload::Ocr => "/api/ocr",
            Workload::Vision => "/api/vision",
            Workload::Embeddings => "/v1/embeddings",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_paths_are_stable() {
        assert_eq!(Workload::Llm.server_path(), "/v1/chat/completions");
        assert_eq!(Workload::Ocr.server_path(), "/api/ocr");
        assert_eq!(Workload::Title.server_path(), "/api/backend/title");
        assert_eq!(Workload::Fim.server_path(), "/api/fim");
        assert_eq!(Workload::Vision.server_path(), "/api/vision");
        assert_eq!(Workload::Embeddings.server_path(), "/v1/embeddings");
    }

    #[test]
    fn workload_roundtrips_as_str() {
        for w in Workload::ALL {
            assert_eq!(Workload::from_str(w.as_str()), Some(w));
        }
        assert_eq!(Workload::from_str("nope"), None);
    }
}
