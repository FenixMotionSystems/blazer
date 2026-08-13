//! Which model this TUI asks for, per task, and how that resolves against the
//! current connection mode. See
//! `docs/specs/2026-08-13-tui-per-task-models-design.md`.

use super::models::{BlazerClientTomlWorkloads, TaskModelPref};
use blazer_common::workload::WorkloadBinding;

/// A task this TUI asks a model for.
///
/// Three, derived from callers rather than from `Workload::ALL`: `llm` is
/// owned by `/model`, `fim` and `embeddings` are never requested by the TUI,
/// and `ocr` is deferred (spec §8). Compaction is deliberately absent — its
/// payload is the whole conversation untruncated, so anything serving it needs
/// a context window as large as the main model's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskSlot {
    Title,
    WebFilter,
    Vision,
}

impl TaskSlot {
    pub const ALL: [TaskSlot; 3] = [TaskSlot::Title, TaskSlot::WebFilter, TaskSlot::Vision];

    pub fn as_str(self) -> &'static str {
        match self {
            TaskSlot::Title => "title",
            TaskSlot::WebFilter => "web_filter",
            TaskSlot::Vision => "vision",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<TaskSlot> {
        TaskSlot::ALL.into_iter().find(|slot| slot.as_str() == value)
    }
}

/// Turn a stored preference into a concrete binding for the CURRENT mode, or
/// `None` when there is nothing to say — in which case the caller must do
/// exactly what it does today.
///
/// `direct_lookup` maps a direct-catalog provider id to its
/// `(base_url, api_key)`. It is a parameter rather than a catalog read so this
/// stays pure: no filesystem, no config discovery, testable in isolation.
///
/// For `Server` bindings the call sites use `.model()` only — the route is
/// already known at the call site (`/api/backend/title` and friends), so
/// `resolve_endpoint` is not used there. It stays available for future call
/// sites that need the canonical path.
pub fn resolve_task_binding(
    workloads: Option<&BlazerClientTomlWorkloads>,
    slot: TaskSlot,
    mode: &str,
    server_url: &str,
    server_auth: Option<&str>,
    direct_lookup: impl Fn(&str) -> Option<(String, Option<String>)>,
) -> Option<WorkloadBinding> {
    let is_server = mode == "server";
    let entries = workloads.map(|w| if is_server { &w.server } else { &w.direct })?;
    let pref = entries.get(slot.as_str())?;

    // Half an entry is not an entry. A provider with no model would otherwise
    // silently ask for the provider's default, which is not what was chosen.
    let model = pref.model.as_deref().map(str::trim).filter(|m| !m.is_empty())?;

    if is_server {
        return Some(WorkloadBinding::Server {
            ip: server_url.to_string(),
            auth: server_auth.map(str::to_string),
            model: model.to_string(),
        });
    }

    // Direct mode needs somewhere to dial. A provider that has left the
    // catalog resolves to nothing, so the caller falls back to the main model
    // rather than posting at a dead endpoint on every single title.
    let provider = pref.provider.as_deref().map(str::trim).filter(|p| !p.is_empty())?;
    let (endpoint, auth) = direct_lookup(provider)?;
    Some(WorkloadBinding::Direct { endpoint, auth, model: model.to_string() })
}

/// The JSON body for `POST /api/backend/title`. The `model` key is omitted
/// entirely when nothing was chosen — a server predating this feature ignores
/// unknown keys, but omitting is still the honest wire shape for "no opinion".
pub fn title_request_body(message: &str, binding: Option<&WorkloadBinding>) -> serde_json::Value {
    let mut body = serde_json::json!({ "message": message });
    if let Some(model) = binding.map(WorkloadBinding::model) {
        body["model"] = serde_json::Value::String(model.to_string());
    }
    body
}

impl super::App {
    /// This TUI's chosen model for `slot`, resolved against the current mode.
    /// `None` means "no preference" — callers must fall back to exactly what
    /// they did before this feature existed. Associated rather than taking
    /// `&self`: the title/metadata paths run in spawned tasks without an
    /// `App` in scope, and resolution reads config, not instance state.
    pub(super) fn task_binding(slot: TaskSlot) -> Option<WorkloadBinding> {
        let (_, config) = Self::load_client_toml_for_write().ok()?;
        let cwd = std::env::current_dir().ok();
        let catalog = blazer_common::llm::load_direct_provider_catalog(cwd.as_deref());
        resolve_task_binding(
            config.workloads.as_ref(),
            slot,
            &Self::resolved_connection_mode(),
            &Self::resolved_server_url(),
            Self::server_api_token().as_deref(),
            |id| {
                catalog.iter().find(|entry| entry.id == id).map(|entry| {
                    (entry.base_url.clone(), entry.api_key.clone())
                })
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn workloads(mode: &str, task: &str, provider: &str, model: &str) -> BlazerClientTomlWorkloads {
        let mut entries = BTreeMap::new();
        entries.insert(
            task.to_string(),
            TaskModelPref {
                provider: Some(provider.to_string()),
                model: Some(model.to_string()),
            },
        );
        let mut w = BlazerClientTomlWorkloads::default();
        match mode {
            "server" => w.server = entries,
            _ => w.direct = entries,
        }
        w
    }

    fn no_direct_providers(_: &str) -> Option<(String, Option<String>)> {
        None
    }

    #[test]
    fn unset_resolves_to_nothing_so_the_caller_keeps_todays_behaviour() {
        // This is the regression guard for every existing install. "No
        // preference" must not become "some default I invented".
        assert!(resolve_task_binding(
            None,
            TaskSlot::Title,
            "server",
            "http://server:8181",
            Some("tok"),
            no_direct_providers,
        )
        .is_none());
    }

    #[test]
    fn server_mode_asks_aura_for_the_model_and_carries_the_server_credentials() {
        let w = workloads("server", "title", "local", "qwen3.6-4b");
        let binding = resolve_task_binding(
            Some(&w),
            TaskSlot::Title,
            "server",
            "http://server:8181",
            Some("tok"),
            no_direct_providers,
        )
        .expect("a configured task resolves");
        assert_eq!(
            binding,
            WorkloadBinding::Server {
                ip: "http://server:8181".into(),
                auth: Some("tok".into()),
                model: "qwen3.6-4b".into(),
            }
        );
    }

    #[test]
    fn direct_mode_dials_the_catalog_entrys_endpoint() {
        let w = workloads("direct", "vision", "lmstudio", "qwen3-vl");
        let binding = resolve_task_binding(
            Some(&w),
            TaskSlot::Vision,
            "direct",
            "http://server:8181",
            Some("tok"),
            |id| {
                (id == "lmstudio")
                    .then(|| ("http://localhost:1234/v1".to_string(), Some("sk-local".to_string())))
            },
        )
        .expect("a configured task resolves");
        assert_eq!(
            binding,
            WorkloadBinding::Direct {
                endpoint: "http://localhost:1234/v1".into(),
                auth: Some("sk-local".into()),
                model: "qwen3-vl".into(),
            }
        );
    }

    #[test]
    fn each_mode_only_reads_its_own_block() {
        // A title configured for server mode must not leak into direct mode,
        // where its provider id names nothing.
        let w = workloads("server", "title", "local", "qwen3.6-4b");
        assert!(resolve_task_binding(
            Some(&w),
            TaskSlot::Title,
            "direct",
            "http://server:8181",
            None,
            no_direct_providers,
        )
        .is_none());
    }

    #[test]
    fn a_direct_entry_whose_provider_left_the_catalog_resolves_to_nothing() {
        // Deleting a provider must degrade to the main model, not to a dead
        // endpoint that fails on every title.
        let w = workloads("direct", "title", "deleted-provider", "some-model");
        assert!(resolve_task_binding(
            Some(&w),
            TaskSlot::Title,
            "direct",
            "http://server:8181",
            None,
            no_direct_providers,
        )
        .is_none());
    }

    #[test]
    fn an_entry_with_no_model_is_incomplete_and_resolves_to_nothing() {
        let mut entries = BTreeMap::new();
        entries.insert(
            "title".to_string(),
            TaskModelPref { provider: Some("local".into()), model: None },
        );
        let mut w = BlazerClientTomlWorkloads::default();
        w.server = entries;
        assert!(resolve_task_binding(
            Some(&w),
            TaskSlot::Title,
            "server",
            "http://server:8181",
            None,
            no_direct_providers,
        )
        .is_none());
    }

    #[test]
    fn task_names_round_trip() {
        for slot in TaskSlot::ALL {
            assert_eq!(TaskSlot::from_str(slot.as_str()), Some(slot));
        }
        assert_eq!(TaskSlot::from_str("compaction"), None);
    }

    #[test]
    fn a_title_request_body_carries_the_model_only_when_one_was_chosen() {
        // Sending `"model": null` would be harmless but noisy; sending nothing is
        // what every server before this change expects.
        let plain = title_request_body("hola", None);
        assert_eq!(plain, serde_json::json!({ "message": "hola" }));

        let chosen = title_request_body(
            "hola",
            Some(&WorkloadBinding::Server {
                ip: "http://server:8181".into(),
                auth: None,
                model: "qwen3.6-4b".into(),
            }),
        );
        assert_eq!(
            chosen,
            serde_json::json!({ "message": "hola", "model": "qwen3.6-4b" })
        );
    }
}
