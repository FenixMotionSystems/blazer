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
    Decision,
}

impl Workload {
    pub const ALL: [Workload; 7] = [
        Workload::Llm,
        Workload::Fim,
        Workload::Title,
        Workload::Ocr,
        Workload::Vision,
        Workload::Embeddings,
        Workload::Decision,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Workload::Llm => "llm",
            Workload::Fim => "fim",
            Workload::Title => "title",
            Workload::Ocr => "ocr",
            Workload::Vision => "vision",
            Workload::Embeddings => "embeddings",
            Workload::Decision => "decision",
        }
    }

    // Inherent (rather than the `FromStr` trait) so existing call sites keep
    // working without importing the trait.
    #[allow(clippy::should_implement_trait)]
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
            Workload::Decision => "/api/decision",
        }
    }
}

/// How a surface reaches a model for one workload. From the client both shapes
/// behave identically ("call an endpoint with auth + model"); `Server` is sugar
/// that expands the canonical route path from a base IP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WorkloadBinding {
    /// Call the exact endpoint with the surface's own local key.
    Direct {
        endpoint: String,
        #[serde(default)]
        auth: Option<String>,
        model: String,
    },
    /// Only the server base IP; the workload path is expanded from the route map.
    /// The upstream key lives in the server pool; `auth` is the server credential.
    Server {
        ip: String,
        #[serde(default)]
        auth: Option<String>,
        model: String,
        /// The provider the model belongs to.
        ///
        /// A server request takes a PAIR. A slot that named only a model left the
        /// server to find who serves it — and with eleven providers announcing
        /// `gpt-6.2-sol`, or with none announcing it, that search ends on
        /// whichever provider the server has active, which is whatever a
        /// sibling session used last.
        #[serde(default)]
        provider: Option<String>,
    },
}

impl WorkloadBinding {
    /// The concrete endpoint URL to call for `workload`.
    pub fn resolve_endpoint(&self, workload: Workload) -> String {
        match self {
            WorkloadBinding::Direct { endpoint, .. } => endpoint.clone(),
            WorkloadBinding::Server { ip, .. } => {
                format!("{}{}", ip.trim_end_matches('/'), workload.server_path())
            }
        }
    }

    pub fn auth(&self) -> Option<&str> {
        match self {
            WorkloadBinding::Direct { auth, .. } | WorkloadBinding::Server { auth, .. } => {
                auth.as_deref()
            }
        }
    }

    /// The provider this binding names, when it names one. A direct binding
    /// does not need to: its endpoint IS the provider.
    pub fn provider(&self) -> Option<&str> {
        match self {
            WorkloadBinding::Direct { .. } => None,
            WorkloadBinding::Server { provider, .. } => provider.as_deref(),
        }
    }

    pub fn model(&self) -> &str {
        match self {
            WorkloadBinding::Direct { model, .. } | WorkloadBinding::Server { model, .. } => model,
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
        assert_eq!(Workload::Decision.server_path(), "/api/decision");
    }

    #[test]
    fn workload_roundtrips_as_str() {
        for w in Workload::ALL {
            assert_eq!(Workload::from_str(w.as_str()), Some(w));
        }
        assert_eq!(Workload::from_str("nope"), None);
    }

    #[test]
    fn direct_binding_uses_its_endpoint_verbatim() {
        let b = WorkloadBinding::Direct {
            endpoint: "https://api.mistral.ai/v1/ocr".into(),
            auth: Some("sk-local".into()),
            model: "mistral-ocr".into(),
        };
        assert_eq!(
            b.resolve_endpoint(Workload::Ocr),
            "https://api.mistral.ai/v1/ocr"
        );
        assert_eq!(b.auth(), Some("sk-local"));
        assert_eq!(b.model(), "mistral-ocr");
    }

    #[test]
    fn server_binding_appends_the_workload_path_to_the_ip() {
        let b = WorkloadBinding::Server {
            ip: "http://server:8181".into(),
            auth: Some("blazer-key".into()),
            model: "mimo-v2.5".into(),
            provider: Some("local".into()),
        };
        assert_eq!(
            b.resolve_endpoint(Workload::Llm),
            "http://server:8181/v1/chat/completions"
        );
        assert_eq!(
            b.resolve_endpoint(Workload::Fim),
            "http://server:8181/api/fim"
        );
    }

    #[test]
    fn server_binding_trims_trailing_slash_on_ip() {
        let b = WorkloadBinding::Server {
            ip: "http://server:8181/".into(),
            auth: None,
            model: "m".into(),
            provider: None,
        };
        assert_eq!(
            b.resolve_endpoint(Workload::Ocr),
            "http://server:8181/api/ocr"
        );
    }
}
