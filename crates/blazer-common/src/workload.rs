//! Workload taxonomy and how a surface binds a workload to a model, shared by
//! the server and every surface (TUI, web, FenixPad, Nexus).
//!
//! There is no route map here any more (04-12). `Workload::server_path` named
//! seven endpoints, two of them (`/api/vision`, `/v1/embeddings`) that no
//! blazer-server has ever mounted, and nothing read it: a call to the server is
//! either the relay (`/v1/chat/completions`) with a model for the server to
//! resolve, or a route its own call site names (`/api/backend/title`,
//! `/api/fim`, `/api/ocr`, `/api/decision`). A table of paths nobody dials is
//! worse than none: it reads as a contract and drifts.
//!
//! See docs/specs/provider-config-and-relay.md.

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
}

/// How a surface reaches a model for one workload. From the client both shapes
/// behave identically ("call an endpoint with auth + model"); `Server` names the
/// server's own base instead of an endpoint, and the call site knows the route
/// it is asking for.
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
    /// Only the server base IP; the call site names its own route.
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
    fn workload_roundtrips_as_str() {
        for w in Workload::ALL {
            assert_eq!(Workload::from_str(w.as_str()), Some(w));
        }
        assert_eq!(Workload::from_str("nope"), None);
    }

    /// A direct binding is its own endpoint, so the key is the surface's own, and
    /// it names no provider: the endpoint IS the provider.
    #[test]
    fn a_direct_binding_keeps_its_own_key_and_model() {
        let b = WorkloadBinding::Direct {
            endpoint: "https://api.mistral.ai/v1/ocr".into(),
            auth: Some("sk-local".into()),
            model: "mistral-ocr".into(),
        };
        assert_eq!(b.auth(), Some("sk-local"));
        assert_eq!(b.model(), "mistral-ocr");
        assert_eq!(b.provider(), None);
    }

    /// A server request travels as a PAIR. A slot that named only a model left
    /// the server to find who serves it, and that search ends on whichever
    /// provider the server has active (11-12).
    #[test]
    fn a_server_binding_names_the_model_and_the_provider_that_serves_it() {
        let b = WorkloadBinding::Server {
            ip: "http://server:8181".into(),
            auth: Some("blazer-key".into()),
            model: "mimo-v2.5".into(),
            provider: Some("local".into()),
        };
        assert_eq!(b.auth(), Some("blazer-key"));
        assert_eq!(b.model(), "mimo-v2.5");
        assert_eq!(b.provider(), Some("local"));
    }
}
