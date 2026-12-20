//! Which model this TUI asks for, per task, and how that resolves against the
//! current connection mode.

use super::app_context_metrics::server_context_window;
use super::models::{
    BlazerClientToml, BlazerClientTomlConnection, BlazerClientTomlWorkloads, TaskModelPref,
};
use blazer_common::llm::{DirectProviderCatalogEntry, ProviderConfig};
use blazer_common::workload::WorkloadBinding;

/// A task this TUI asks a model for.
///
/// Derived from callers rather than from `Workload::ALL`: `llm` is owned by
/// `/model`, `fim` and `embeddings` are never requested by the TUI, and `ocr`
/// is deferred (spec §8). Compaction was deliberately absent until 2026-11-30:
/// its payload is the whole conversation untruncated, so anything serving it
/// needs a context window at least as large as the main model's. The
/// decision that day keeps the slot and that requirement, as a check
/// (`compaction_slot_that_fits`) instead of a missing row.
/// The value both the provider and the model lists carry for «inherit» — what
/// the file stores and what the pickers compare against. A row does not SHOW
/// it: it shows the word of the interface language (`task-models-inherited`).
pub const INHERITED: &str = "(heredado)";

/// The value the recap row's provider list carries for «off» — stored, never
/// shown: the row draws the word of the interface language
/// (`task-models-off`). It exists because the recap row is a switch as well as
/// a pair, and «inherit» cannot mean "off" (03-12: with the recap off the row
/// must say so instead of reading «hereda», which would promise a card nobody
/// will write).
pub const RECAP_OFF: &str = "(apagado)";

/// Whether a `/models` provider entry is one of the words this modal invented
/// rather than a provider id: «inherit» and the recap's «off». Both mean "no
/// provider", and both are stored by name, so `set_row` puts a row back on
/// either without knowing which index it sits at.
pub fn is_row_sentinel(id: &str) -> bool {
    id == INHERITED || id == RECAP_OFF
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskSlot {
    Title,
    WebFilter,
    Vision,
    /// "Where you left off" cards. A background task: runs on the model the
    /// person picked here, or on a safe default, or not at all.
    Recap,
    /// `/review`: the second pair of eyes on the current diff. A side call,
    /// like the recap's, so it answers on the session's own pair unless one is
    /// pinned here.
    Review,
    /// The summary `/compact` and the automatic rung write: the model chosen
    /// here if it can carry the conversation, else the session's.
    Compaction,
    /// The `auto`-mode reviewer (P4): which model judges High-risk actions.
    /// Direct mode dials its provider's `/v1/systemone`; server mode posts to
    /// the server's `decision` route (`/api/decision`).
    Decision,
    /// Not a task: the pair a NEW session inherits. In direct mode this is the
    /// `[connection]` default; in server mode it is the server's own default
    /// pair (`POST /api/backend/default`), which the row writes when it changes
    /// and leaves alone when it does not.
    Default,
}

impl TaskSlot {
    pub const ALL: [TaskSlot; 8] = [
        TaskSlot::Title,
        TaskSlot::WebFilter,
        TaskSlot::Vision,
        TaskSlot::Recap,
        TaskSlot::Review,
        TaskSlot::Compaction,
        TaskSlot::Decision,
        TaskSlot::Default,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TaskSlot::Title => "title",
            TaskSlot::WebFilter => "web_filter",
            TaskSlot::Vision => "vision",
            TaskSlot::Recap => "recap",
            TaskSlot::Review => "review",
            TaskSlot::Compaction => "compaction",
            TaskSlot::Decision => "decision",
            TaskSlot::Default => "default",
        }
    }

    // Only the round-trip tests exercise this today; the config keys are read
    // by `as_str`. It is the inverse of `as_str` and will be needed the moment
    // anything resolves a key back to a slot.
    #[allow(dead_code)]
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<TaskSlot> {
        TaskSlot::ALL
            .into_iter()
            .find(|slot| slot.as_str() == value)
    }
}

/// The compaction slot, once the only rule that can veto it has been applied:
/// it must be at least as wide as the session's model, because the summary
/// reads a conversation sized for that window.
///
/// Returns the slot to use — `None` means "the session's model, as before" —
/// and whether a configured slot was IGNORED for being narrower, which the
/// caller announces. An unknown slot window is not second-guessed: the rule is
/// "less window than the session", not "a window I cannot see".
pub fn compaction_slot_that_fits<'a>(
    binding: Option<&'a WorkloadBinding>,
    slot_window: Option<usize>,
    session_window: usize,
) -> (Option<&'a WorkloadBinding>, bool) {
    let (Some(binding), Some(slot_window)) = (binding, slot_window) else {
        return (binding, false);
    };
    if slot_window < session_window {
        return (None, true);
    }
    (Some(binding), false)
}

/// What the automatic recap says in the file, once `[recap]` and the older
/// `[workloads].<mode>.recap` slot have been read together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecapSettings {
    /// Whether coming back to a session recaps by itself.
    ///
    /// ON when `[recap] enabled = true`, and also when a `recap` slot is
    /// pinned in `/models`: lote 68 shipped that slot before the switch
    /// existed, and whoever pinned a model there asked for recaps — turning
    /// them off underneath would silently take away a feature they set up.
    /// `enabled = false` does not veto a pinned slot (the switch is an OR, one
    /// sentence, no precedence puzzle); `/models` drops the slot when it writes
    /// the «off» entry, so the two never contradict each other in a file the
    /// interface wrote.
    pub enabled: bool,
    /// The provider that writes the card: `[recap]`'s when it names one, else
    /// the slot's. `None` means the session's own.
    pub provider: Option<String>,
    /// Same rule for the model.
    pub model: Option<String>,
}

/// One half of a pair as the file can hold it: trimmed, and empty is absent.
fn named(value: Option<&String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The `[workloads]` block one connection mode reads. `server` and `direct`
/// never mix: a provider id only means something inside its own catalog.
fn workloads_block<'a>(
    workloads: Option<&'a BlazerClientTomlWorkloads>,
    mode: &str,
) -> Option<&'a std::collections::BTreeMap<String, TaskModelPref>> {
    let workloads = workloads?;
    Some(if mode == "server" {
        &workloads.server
    } else {
        &workloads.direct
    })
}

/// The automatic recap as the file states it, for `mode`.
///
/// One function, so the switch and the pair can never disagree: the off/on
/// decision, the route of the card and the `/models` row all read this.
pub fn recap_settings(config: &BlazerClientToml, mode: &str) -> RecapSettings {
    let recap = config.recap.as_ref();
    let slot = workloads_block(config.workloads.as_ref(), mode)
        .and_then(|entries| entries.get(TaskSlot::Recap.as_str()));
    RecapSettings {
        enabled: recap.and_then(|recap| recap.enabled).unwrap_or(false) || slot.is_some(),
        provider: named(recap.and_then(|recap| recap.provider.as_ref()))
            .or_else(|| named(slot.and_then(|slot| slot.provider.as_ref()))),
        model: named(recap.and_then(|recap| recap.model.as_ref()))
            .or_else(|| named(slot.and_then(|slot| slot.model.as_ref()))),
    }
}

/// The `[workloads]` table `slot` must resolve against: the file's own, with
/// `[recap]` laid over the `recap` entry of `mode`'s block.
///
/// The recap keeps ONE home in the file (`[recap]`), but its route is resolved
/// like any other task's, through `resolve_task_binding` — that is what makes
/// direct mode dial the chosen provider's `base_url` with its own key, and
/// server mode name the pair, instead of a second request path that would
/// drift from this one. `[recap]` naming only one half keeps the other half of
/// the slot (or, when there is no slot, the caller's own pair).
pub fn workloads_for_slot(
    config: &BlazerClientToml,
    slot: TaskSlot,
    mode: &str,
) -> Option<BlazerClientTomlWorkloads> {
    let mut workloads = config.workloads.clone();
    if slot != TaskSlot::Recap {
        return workloads;
    }
    let settings = recap_settings(config, mode);
    if settings.provider.is_none() && settings.model.is_none() {
        return workloads;
    }
    let with_recap = workloads.get_or_insert_with(BlazerClientTomlWorkloads::default);
    let entries = if mode == "server" {
        &mut with_recap.server
    } else {
        &mut with_recap.direct
    };
    entries.insert(
        TaskSlot::Recap.as_str().to_string(),
        TaskModelPref {
            provider: settings.provider,
            model: settings.model,
        },
    );
    workloads
}

/// The recap row's provider list, as the switch says it must read.
///
/// Off, index 0 is [`RECAP_OFF`]: a row that said «(heredado)» while nothing
/// will ever fire would promise a card nobody writes. On, index 0 stays
/// [`INHERITED`] — on, with the session's own model — and the «off» entry sits
/// right under it, because that is the only way back from on: there is no
/// other row, key or file line a person would find.
pub fn recap_provider_options(providers: Vec<String>, enabled: bool) -> Vec<String> {
    let mut providers = providers;
    if providers.is_empty() {
        providers.push(INHERITED.to_string());
    }
    providers[0] = if enabled {
        INHERITED.to_string()
    } else {
        RECAP_OFF.to_string()
    };
    if enabled {
        providers.insert(1, RECAP_OFF.to_string());
    }
    providers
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
/// already known at the call site (`/api/backend/title` and friends), which is
/// why there is no route map to expand (04-12).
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
    let model = pref
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())?;

    if is_server {
        return Some(WorkloadBinding::Server {
            ip: server_url.to_string(),
            auth: server_auth.map(str::to_string),
            model: model.to_string(),
            // The pair travels whole: a bare model is not a route, and the
            // server no longer guesses one.
            provider: pref
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string),
        });
    }

    // Direct mode needs somewhere to dial. A provider that has left the
    // catalog resolves to nothing, so the caller falls back to the main model
    // rather than posting at a dead endpoint on every single title.
    let provider = pref
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())?;
    let (endpoint, auth) = direct_lookup(provider)?;
    Some(WorkloadBinding::Direct {
        endpoint,
        auth,
        model: model.to_string(),
    })
}

/// The JSON body for `POST /api/backend/title`. A key is omitted entirely when
/// nothing was chosen — a server predating this feature ignores unknown keys,
/// but omitting is still the honest wire shape for "no opinion".
pub fn title_request_body(message: &str, binding: Option<&WorkloadBinding>) -> serde_json::Value {
    let mut body = serde_json::json!({ "message": message });
    if let Some(binding) = binding {
        if let Some(model) = Some(binding.model()).filter(|model| !model.is_empty()) {
            body["model"] = serde_json::Value::String(model.to_string());
        }
        if let Some(provider) = binding.provider().filter(|p| !p.trim().is_empty()) {
            body["providerId"] = serde_json::Value::String(provider.to_string());
        }
    }
    body
}

/// Put the caller's pair on a request body, without overruling a pair the body
/// already carries.
///
/// The session's own `(provider, model)` is the default for every background
/// call — a title, the session's metadata — because the server is a relay: a
/// request that names neither is answered by whatever provider is ACTIVE there,
/// which is the one a sibling session left behind (03-12: a recap and the first
/// turn after reopening went to Inkling while the bar said `gpt-6.2-sol`). A
/// slot the person configured for that task keeps its own pair.
pub fn name_the_pair(
    body: &mut serde_json::Value,
    provider: Option<&str>,
    model: Option<&str>,
) {
    if let Some(provider) = provider.map(str::trim).filter(|p| !p.is_empty()) {
        if body.get("providerId").is_none() {
            body["providerId"] = serde_json::Value::String(provider.to_string());
        }
    }
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        if body.get("model").is_none() {
            body["model"] = serde_json::Value::String(model.to_string());
        }
    }
}

/// True when the body already names a provider or a model.
fn names_a_pair(body: &serde_json::Value) -> bool {
    let named = |key: &str| {
        body.get(key)
            .and_then(|value| value.as_str())
            .is_some_and(|value| !value.trim().is_empty())
    };
    named("providerId") || named("model")
}

/// Name the pair a one-shot call runs on, falling back to the pair this
/// connection runs on, and say whether a pair was named at all.
///
/// The server's `complete` door is now as strict as its chat door: a request
/// that names neither a provider nor a model is refused, instead of being
/// answered by whatever the server had active (22.3/22.4). The TUI therefore
/// never sends one that names nothing. `false` means there was nothing to name
/// — no session pair and no connection pair — and the call must not be made.
pub fn name_the_pair_or(
    body: &mut serde_json::Value,
    provider: Option<&str>,
    model: Option<&str>,
    fallback_provider: Option<&str>,
    fallback_model: Option<&str>,
) -> bool {
    name_the_pair(body, provider, model);
    if !names_a_pair(body) {
        name_the_pair(body, fallback_provider, fallback_model);
    }
    names_a_pair(body)
}

/// Whether `model` can see, model-level data winning over the provider-wide
/// flag — the same precedence `llm.rs` already applies when building a config.
fn model_sees(entry: &DirectProviderCatalogEntry, model: &str) -> bool {
    entry
        .model_vision_support
        .get(model)
        .copied()
        .or(entry.vision_supported)
        .unwrap_or(false)
}

/// The option lists behind one row of the per-task model modal: `(heredado)`
/// plus the provider ids this mode can actually dial, and per-provider model
/// lists. The vision row filters by vision capability — title and web-filter
/// filter nothing (spec §6.1). Mirrors `agent_form_options` in purpose: the
/// modal receives lists and never learns which mode produced them.
///
/// `server_providers` is `(id, models, vision_capable_models)` — the server
/// view carries no per-model vision data (`vision_capable` is provider-wide),
/// so the caller approximates the third element: the full model list when the
/// provider is vision-capable, empty when it is known not to be.
pub fn task_model_options(
    slot: TaskSlot,
    is_server: bool,
    server_providers: &[(String, Vec<String>, Vec<String>)],
    direct_catalog: &[DirectProviderCatalogEntry],
) -> (Vec<String>, Vec<(String, Vec<String>)>) {
    let mut providers = vec!["(heredado)".to_string()];
    let mut models_by_provider: Vec<(String, Vec<String>)> = vec![];
    if is_server {
        for (id, models, vision_capable_models) in server_providers {
            // A provider known to have nothing that sees drops out of the vision
            // row — but only when it HAS a cached model list; an empty list just
            // means "never refreshed", which falls back to free text, not to
            // invisibility.
            if slot == TaskSlot::Vision && vision_capable_models.is_empty() && !models.is_empty() {
                continue;
            }
            let list = if slot == TaskSlot::Vision {
                vision_capable_models.clone()
            } else {
                models.clone()
            };
            providers.push(id.clone());
            models_by_provider.push((id.clone(), list));
        }
    } else {
        // `direct_catalog` is already the configured subset: the caller asks
        // `load_configured_provider_catalog` (same answer as the agents form).
        // Filtering here on `source == "models.dev"` never removed anything —
        // the real marker is `"cloud"` — and would drop a models.dev provider
        // that IS configured with a key.
        for entry in direct_catalog {
            let list: Vec<String> = if slot == TaskSlot::Vision {
                entry
                    .models
                    .iter()
                    .filter(|model| model_sees(entry, model))
                    .cloned()
                    .collect()
            } else {
                entry.models.clone()
            };
            if slot == TaskSlot::Vision && list.is_empty() {
                continue;
            }
            providers.push(entry.id.clone());
            models_by_provider.push((entry.id.clone(), list));
        }
    }
    (providers, models_by_provider)
}

impl super::App {
    /// This TUI's chosen model for `slot`, resolved against the current mode.
    /// `None` means "no preference" — callers must fall back to exactly what
    /// they did before this feature existed.
    ///
    /// `connection` is a `[connection]` snapshot the caller already has —
    /// `&self.connection_snapshot` when called inline, or a clone captured
    /// before a `tokio::spawn` when `self` is not in scope
    /// (`app_session_meta.rs`'s metadata task). Mode/server/token used to be
    /// re-read from disk on every call here, which meant even a vision-helper
    /// or title-generation call on the MAIN send path could resolve against
    /// a sibling TUI's mode switch — the same omen-alpha bug the send path
    /// itself was fixed for. `[workloads]` (which model/provider this task
    /// slot is bound to) is a separate section from `[connection]` and stays
    /// a live read: it is shared, project-level configuration, not a single
    /// process's connection identity.
    pub(super) fn task_binding(
        connection: &BlazerClientTomlConnection,
        slot: TaskSlot,
    ) -> Option<WorkloadBinding> {
        let (_, config) = Self::load_client_toml_for_write().ok()?;
        // `[recap]` laid over the `recap` entry, so the automatic recap's route
        // is resolved by exactly the code every other task's is.
        let mode = Self::resolved_connection_mode_for(connection);
        let workloads = workloads_for_slot(&config, slot, &mode);
        // `direct_provider_catalog_for()`, NOT the raw shared catalogue loader.
        // The raw catalog describes what COULD be configured — presets and
        // models.dev entries the user never set up — and its `api_key` is empty
        // for every provider that keys from `api_key_env`, which is most of the
        // remote ones. The App helper filters to providers.json and resolves the
        // key namespace-aware, which is the host's job by design.
        let catalog = Self::direct_provider_catalog_for_namespace(
            connection.auth_namespace.as_deref().unwrap_or("tui"),
        );
        resolve_task_binding(
            workloads.as_ref(),
            slot,
            &mode,
            &Self::resolved_server_url_for(connection),
            Self::server_api_token_for(connection).as_deref(),
            |id| {
                catalog
                    .get(id)
                    .map(|config| (config.base_url.clone(), config.api_key.clone()))
            },
        )
    }

    /// A ready-to-use provider config for `slot` — for the call sites that must
    /// build a client (the direct-mode title, the vision helper) rather than
    /// just name a model for the server to resolve.
    ///
    /// Two things here are easy to get wrong and are the reason this is not
    /// assembled at the call sites:
    ///
    /// * **Direct mode clones the catalog's config** instead of building one
    ///   from an endpoint and a key. That carries the provider KIND along —
    ///   assembling by hand leaves every provider on the OpenAI shape, so an
    ///   Anthropic endpoint receives a request it cannot parse — and it carries
    ///   the namespace-resolved key, which `entry.api_key` does not hold for
    ///   any `api_key_env` provider.
    /// * **Server mode points at the relay**, not at a workload path, and goes
    ///   through `server_agent::relay_client_for` — the same constructor the
    ///   turn itself uses. The route map's `Workload::Vision.server_path()` was
    ///   `/api/vision` and that route did not exist — nothing in blazer-server
    ///   mounts it, which is why the map is gone (04-12). A vision call is an
    ///   ordinary chat completion carrying an image block, and the relay
    ///   resolves the pair the binding names.
    pub(super) fn task_provider_config(
        connection: &BlazerClientTomlConnection,
        slot: TaskSlot,
    ) -> Option<ProviderConfig> {
        match Self::task_binding(connection, slot)? {
            // A server-bound task is a client of the RELAY, built by the same
            // constructor the turn itself uses (`server_agent::relay_client_for`).
            // It used to be hand-rolled here and came out without
            // `blazer_relay`, so the request left without `blazer_session_id`
            // and `blazer_call_kind` (llm.rs writes them only for a relay
            // client) and without the binding's provider id: the relay booked
            // the call as an anonymous request and the slot scheduler gave it
            // any slot but the conversation's own — a compaction landed on the
            // small aux slot, re-read ~99k tokens from zero and truncated the
            // summary (lote 255, task 9767). No session fallback is baked in:
            // the request names its own conversation, and a one-shot (the
            // vision helper) must not arrive wearing one.
            WorkloadBinding::Server {
                auth,
                model,
                provider,
                ..
            } => crate::server_agent::relay_client_for(
                &Self::server_http_base_url(&Self::resolved_server_url_for(connection)),
                auth.as_deref(),
                provider.as_deref(),
                &model,
                None,
                None,
            )
            .ok(),
            WorkloadBinding::Direct { model, .. } => {
                let (_, config) = Self::load_client_toml_for_write().ok()?;
                let mode = Self::resolved_connection_mode_for(connection);
                // The same table `task_binding` resolved, `[recap]` included:
                // asking the file again here would dial the slot's provider
                // while the binding named `[recap]`'s model.
                let workloads = workloads_for_slot(&config, slot, &mode)?;
                let provider_id = workloads_block(Some(&workloads), &mode)?
                    .get(slot.as_str())?
                    .provider
                    .clone()?;
                let mut resolved = Self::direct_provider_catalog_for_namespace(
                    connection.auth_namespace.as_deref().unwrap_or("tui"),
                )
                .get(&provider_id)?
                .clone();
                resolved.model_name = Some(model);
                Some(resolved)
            }
        }
    }

    /// The window this TUI knows for the model chosen for the `compaction` task,
    /// if it knows one at all: the server's per-model figure in server mode, the
    /// local catalogue's in direct mode.
    ///
    /// `None` is "not known HERE", never a made-up number: the slot is vetoed
    /// only when its window is known to be narrower than the session's.
    pub(super) fn compaction_slot_window(&self) -> Option<usize> {
        let (_, config) = Self::load_client_toml_for_write().ok()?;
        let workloads = config.workloads.as_ref()?;
        let is_server = self.resolved_connection_mode_snapshot() == "server";
        let pref = if is_server {
            workloads.server.get(TaskSlot::Compaction.as_str())?
        } else {
            workloads.direct.get(TaskSlot::Compaction.as_str())?
        };
        let model = pref
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())?;
        let provider_id = pref
            .provider
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())?;
        if is_server {
            let state = self.server_backend_state.as_ref()?;
            let provider = state
                .providers
                .iter()
                .find(|provider| provider.id == provider_id)
                .or_else(|| {
                    state
                        .providers
                        .iter()
                        .find(|provider| provider.models.iter().any(|m| m == model))
                })?;
            return server_context_window(provider, model);
        }
        Self::catalog_model_context_tokens(provider_id, Some(model))
    }

    /// The provider that writes this turn's summaries: the model chosen for the
    /// `compaction` task when it can carry this session, else `None` — the
    /// session's own model, exactly as before this slot existed.
    ///
    /// Decided 30-11: the model chosen for the task, never one picked per
    /// message. A slot whose window is NARROWER than the session's is ignored
    /// and announced once: the summary reads a conversation sized for the
    /// session's window, so a smaller model would refuse the very request the
    /// slot exists to make.
    pub(super) fn compaction_turn_provider(&mut self) -> Option<ProviderConfig> {
        let connection = self.connection_snapshot.clone();
        let binding = Self::task_binding(&connection, TaskSlot::Compaction);
        let slot = binding.as_ref()?;
        let session_window = self.resolved_max_context_tokens();
        let slot_window = self.compaction_slot_window();
        let (fits, ignored) =
            compaction_slot_that_fits(binding.as_ref(), slot_window, session_window);
        if ignored {
            self.announce_narrow_compaction_slot(slot.model(), slot_window, session_window);
            return None;
        }
        fits.and_then(|_| Self::task_provider_config(&connection, TaskSlot::Compaction))
    }

    /// Say it once per process. It is a configuration mistake, not news to
    /// repeat on every turn.
    fn announce_narrow_compaction_slot(
        &mut self,
        model: &str,
        slot_window: Option<usize>,
        session_window: usize,
    ) {
        if self.compaction_slot_warned {
            return;
        }
        self.compaction_slot_warned = true;
        let window = slot_window.unwrap_or_default().to_string();
        let session = session_window.to_string();
        let text = crate::tui::i18n::t(
            &self.lang,
            "compact-slot-ignored",
            &[
                ("model", &model),
                ("window", &window.as_str()),
                ("session", &session.as_str()),
            ],
        )
        .to_string();
        self.toasts
            .push(crate::tui::toast::ToastKind::Warning, "Blazer", text);
    }
}

#[cfg(test)]
mod tests {
    use super::super::models::TaskModelPref;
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
    fn server_mode_asks_the_server_for_the_model_and_carries_the_server_credentials() {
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
                provider: Some("local".into()),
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
                (id == "lmstudio").then(|| {
                    (
                        "http://localhost:1234/v1".to_string(),
                        Some("sk-local".to_string()),
                    )
                })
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
            TaskModelPref {
                provider: Some("local".into()),
                model: None,
            },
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
    fn the_relay_config_points_at_the_relay_not_at_a_workload_path() {
        // The bug this guards: building the config from the route map's vision
        // path gave `{server}/api/vision`, and no such route exists — nothing in
        // blazer-server mounts it, so every image_analysis call in server mode
        // 404'd. `relay_client_for` normalizes the root itself
        // (`server_relay_base_url` adds `/v1` once), so the chat-completions URL
        // is never doubled either.
        let config = crate::server_agent::relay_client_for(
            "http://server:8181",
            Some("tok"),
            Some("local"),
            "qwen3-vl",
            None,
            None,
        )
        .expect("a server pair builds a relay client");
        assert_eq!(config.base_url, "http://server:8181/v1");
        assert!(!config.base_url.contains("chat/completions"));
        assert!(!config.base_url.contains("/api/vision"));
        assert_eq!(config.model_name.as_deref(), Some("qwen3-vl"));
        assert_eq!(config.api_key.as_deref(), Some("tok"));
        // A relay client says so, or none of Blazer's own fields reach the
        // wire (lote 255).
        assert!(config.blazer_relay);
    }

    #[test]
    fn a_trailing_slash_on_the_server_url_does_not_become_a_double_slash() {
        let config = crate::server_agent::relay_client_for(
            "http://server:8181/",
            None,
            None,
            "m",
            None,
            None,
        )
        .expect("a server pair builds a relay client");
        assert_eq!(config.base_url, "http://server:8181/v1");
    }

    #[test]
    fn task_names_round_trip() {
        for slot in TaskSlot::ALL {
            assert_eq!(TaskSlot::from_str(slot.as_str()), Some(slot));
        }
        assert_eq!(
            TaskSlot::from_str("compaction").map(|slot| slot.as_str()),
            Some("compaction"),
            "compaction is a task row now: 30-11"
        );
    }

    /// 30-11: `/compact` uses the model chosen for that task when there
    /// is one, and the session's when there is not. Never per message.
    #[test]
    fn a_compaction_slot_with_a_window_of_its_own_is_the_model_used() {
        let w = workloads("server", "compaction", "local", "qwen3.6-4b");
        let binding = resolve_task_binding(
            Some(&w),
            TaskSlot::Compaction,
            "server",
            "http://server:8181",
            Some("tok"),
            no_direct_providers,
        );
        let (chosen, ignored) = compaction_slot_that_fits(binding.as_ref(), Some(131_072), 32_768);
        assert_eq!(
            chosen.map(|binding| binding.model().to_string()),
            Some("qwen3.6-4b".to_string())
        );
        assert!(!ignored);
    }

    #[test]
    fn without_a_compaction_slot_the_session_model_compacts() {
        let (chosen, ignored) = compaction_slot_that_fits(None, Some(131_072), 32_768);
        assert!(chosen.is_none(), "nothing chosen: the caller keeps its own");
        assert!(!ignored, "and nothing was ignored, so nothing to announce");
    }

    #[test]
    fn a_compaction_slot_narrower_than_the_session_is_ignored_and_reported() {
        // The summary has to read what the SESSION holds; a 8k slot cannot.
        let w = workloads("server", "compaction", "local", "tiny");
        let binding = resolve_task_binding(
            Some(&w),
            TaskSlot::Compaction,
            "server",
            "http://server:8181",
            None,
            no_direct_providers,
        );
        let (chosen, ignored) = compaction_slot_that_fits(binding.as_ref(), Some(8_192), 32_768);
        assert!(
            chosen.is_none(),
            "a narrower window would refuse the summary it exists to make"
        );
        assert!(ignored, "the person has to be told it was ignored");
    }

    #[test]
    fn a_compaction_slot_of_unknown_width_is_not_second_guessed() {
        // Nothing says it is narrower, so it stands: the rule is «less window
        // than the session», not «a window I cannot see».
        let w = workloads("server", "compaction", "local", "qwen3.6-4b");
        let binding = resolve_task_binding(
            Some(&w),
            TaskSlot::Compaction,
            "server",
            "http://server:8181",
            None,
            no_direct_providers,
        );
        let (chosen, ignored) = compaction_slot_that_fits(binding.as_ref(), None, 32_768);
        assert!(chosen.is_some());
        assert!(!ignored);
    }

    #[test]
    fn the_decision_task_resolves_by_its_key() {
        // The auto-mode reviewer is one more task row («Revisor del modo
        // auto»), stored under the same key the server's decision route goes
        // by. Without the slot there is no row and no `[workloads] decision`.
        assert_eq!(
            TaskSlot::from_str("decision").map(|slot| slot.as_str()),
            Some("decision")
        );
    }

    /// `/review` is a task like the recap: the session's own pair unless the
    /// person pinned one in `/models` (03-12, block A). It is stored under
    /// `[workloads] review`, and its row offers what the recap's row offers —
    /// nothing here filters by capability the way the vision row does.
    #[test]
    fn the_review_task_is_a_slot_of_its_own() {
        assert_eq!(
            TaskSlot::from_str("review").map(|slot| slot.as_str()),
            Some("review")
        );
        assert!(
            TaskSlot::ALL.contains(&TaskSlot::Review),
            "a slot that is not in ALL never gets a row in /models"
        );
        assert_eq!(
            task_model_options(TaskSlot::Review, false, &[], &direct_fixture()).0,
            task_model_options(TaskSlot::Recap, false, &[], &direct_fixture()).0,
            "the review row offers the same providers as the recap row"
        );
        let (providers, models) = task_model_options(TaskSlot::Review, true, &server_fixture(), &[]);
        assert!(providers.contains(&"local".to_string()), "{providers:?}");
        assert!(
            models.iter().any(|(id, _)| id == "local"),
            "a text-only server provider is not filtered out of this row: {models:?}"
        );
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
                provider: Some("local".into()),
            }),
        );
        assert_eq!(
            chosen,
            serde_json::json!({
                "message": "hola",
                "model": "qwen3.6-4b",
                // A slot that names a model names who serves it: with eleven
                // providers announcing the same model, a bare model is how the
                // request ended up on the server's active provider.
                "providerId": "local"
            })
        );
    }

    /// A background call names the session's pair; a slot that named its own
    /// pair keeps it. This is what the server needs to stop answering with its
    /// active provider (03-12: titles and metadata written by Inkling for a
    /// session whose bar said `gpt-6.2-sol`).
    #[test]
    fn a_background_call_names_the_pair_and_never_overrules_one() {
        let mut body = serde_json::json!({ "system": "s", "prompt": "p" });
        name_the_pair(&mut body, Some("chatgpt"), Some("gpt-6.2-sol"));
        assert_eq!(body["providerId"], "chatgpt");
        assert_eq!(body["model"], "gpt-6.2-sol");

        let mut chosen = serde_json::json!({ "model": "qwen3.6-4b", "providerId": "local" });
        name_the_pair(&mut chosen, Some("chatgpt"), Some("gpt-6.2-sol"));
        assert_eq!(chosen["providerId"], "local");
        assert_eq!(chosen["model"], "qwen3.6-4b");

        // Nothing to say, nothing added — an old server ignores unknown keys,
        // but an empty pair must not be invented either.
        let mut empty = serde_json::json!({ "system": "s" });
        name_the_pair(&mut empty, None, Some("  "));
        assert_eq!(empty, serde_json::json!({ "system": "s" }));
    }

    /// A one-shot with no session pair names the connection's, and when there
    /// is neither it says so instead of sending a request the server refuses.
    #[test]
    fn a_call_with_no_pair_of_its_own_names_the_connections_or_none_at_all() {
        // The session has no pair; the connection does.
        let mut body = serde_json::json!({ "prompt": "p" });
        assert!(name_the_pair_or(
            &mut body,
            None,
            None,
            Some("chatgpt"),
            Some("gpt-6.2-sol")
        ));
        assert_eq!(body["providerId"], "chatgpt");
        assert_eq!(body["model"], "gpt-6.2-sol");

        // The session's pair wins over the connection's.
        let mut body = serde_json::json!({ "prompt": "p" });
        assert!(name_the_pair_or(
            &mut body,
            Some("local"),
            Some("qwen3.6-4b"),
            Some("chatgpt"),
            Some("gpt-6.2-sol")
        ));
        assert_eq!(body["providerId"], "local");
        assert_eq!(body["model"], "qwen3.6-4b");

        // Nothing anywhere: no pair to name, and the caller has to skip the
        // call rather than let the server pick.
        let mut body = serde_json::json!({ "prompt": "p" });
        assert!(!name_the_pair_or(&mut body, None, Some("  "), None, None));
        assert_eq!(body, serde_json::json!({ "prompt": "p" }));
    }

    fn server_fixture() -> Vec<(String, Vec<String>, Vec<String>)> {
        vec![
            (
                "local".to_string(),
                vec!["qwen3.6-4b".to_string(), "qwen3-vl".to_string()],
                vec!["qwen3-vl".to_string()],
            ),
            (
                "text-only".to_string(),
                vec!["small-chat".to_string()],
                vec![],
            ),
        ]
    }

    fn direct_fixture() -> Vec<blazer_common::llm::DirectProviderCatalogEntry> {
        let mut lmstudio = blazer_common::llm::DirectProviderCatalogEntry {
            id: "lmstudio".into(),
            base_url: "http://localhost:1234/v1".into(),
            ..Default::default()
        };
        lmstudio.models = vec!["qwen3-vl".to_string(), "qwen3.6-4b".to_string()];
        lmstudio
            .model_vision_support
            .insert("qwen3-vl".to_string(), true);
        let mut text_only = blazer_common::llm::DirectProviderCatalogEntry {
            id: "text-only".into(),
            base_url: "http://localhost:1235/v1".into(),
            ..Default::default()
        };
        text_only.models = vec!["small-chat".to_string()];
        let mut mixed = blazer_common::llm::DirectProviderCatalogEntry {
            id: "mixed".into(),
            base_url: "http://localhost:1236/v1".into(),
            ..Default::default()
        };
        mixed.models = vec!["sees".to_string(), "blind".to_string()];
        mixed.vision_supported = Some(false);
        mixed.model_vision_support.insert("sees".to_string(), true);
        let models_dev = blazer_common::llm::DirectProviderCatalogEntry {
            id: "302ai".into(),
            base_url: "https://api.302.ai/v1".into(),
            source: Some("models.dev".into()),
            ..Default::default()
        };
        vec![lmstudio, text_only, mixed, models_dev]
    }

    fn fixture_options() -> Vec<(Vec<String>, Vec<(String, Vec<String>)>)> {
        TaskSlot::ALL
            .iter()
            .map(|slot| task_model_options(*slot, false, &[], &direct_fixture()))
            .collect()
    }

    #[test]
    fn the_inherit_sentinel_is_always_the_first_option() {
        // Index 0 means "no preference", so a freshly opened modal changes nothing.
        // AgentNewModal already establishes this convention with "(inherit)".
        let (providers, _) = task_model_options(TaskSlot::Title, true, &server_fixture(), &[]);
        assert_eq!(providers.first().map(String::as_str), Some("(heredado)"));
    }

    #[test]
    fn server_mode_offers_the_servers_providers_and_direct_mode_the_local_catalog() {
        let (server_side, _) =
            task_model_options(TaskSlot::Title, true, &server_fixture(), &direct_fixture());
        assert!(server_side.contains(&"local".to_string()));
        assert!(!server_side.contains(&"lmstudio".to_string()));

        let (direct_side, _) =
            task_model_options(TaskSlot::Title, false, &server_fixture(), &direct_fixture());
        assert!(direct_side.contains(&"lmstudio".to_string()));
        assert!(!direct_side.contains(&"local".to_string()));
    }

    #[test]
    fn the_direct_catalog_offers_only_the_providers_configured_here() {
        // Same answer as the agents form: the configured subset, not the
        // world catalogue. `302ai` is a models.dev row with no endpoint here.
        let _home_lock = crate::tui::test_env::home_lock();
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-task-models-configured");
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(
            blazer_dir.join("providers.json"),
            r#"{"providers": [{
                "id": "lmstudio",
                "baseUrl": "http://localhost:1234/v1",
                "models": ["qwen3-vl"]
            }]}"#,
        )
        .unwrap();
        struct HomeGuard(Option<std::ffi::OsString>);
        impl Drop for HomeGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
        let previous_home = std::env::var_os("HOME");
        std::env::set_var("HOME", &dir);
        let _guard = HomeGuard(previous_home);

        let configured = blazer_common::llm::load_configured_provider_catalog(Some(&dir));
        let (direct_side, _) =
            task_model_options(TaskSlot::Title, false, &[], &configured);
        assert!(direct_side.contains(&"lmstudio".to_string()));
        assert!(!direct_side.iter().any(|id| id == "302ai"));
        assert!(!direct_side.iter().any(|id| id == "morph"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_vision_row_offers_only_models_that_can_see() {
        // Per MODEL, not per provider: a provider with twenty models of which two
        // have vision must show those two.
        let (_, models) = task_model_options(TaskSlot::Vision, false, &[], &direct_fixture());
        let lmstudio = models
            .iter()
            .find(|(id, _)| id == "lmstudio")
            .expect("lmstudio offered");
        assert_eq!(lmstudio.1, vec!["qwen3-vl".to_string()]);
    }

    #[test]
    fn a_provider_with_nothing_that_sees_drops_out_of_the_vision_row_entirely() {
        let (providers, _) = task_model_options(TaskSlot::Vision, false, &[], &direct_fixture());
        assert!(!providers.contains(&"text-only".to_string()));
        // …but it is still a fine choice for titles.
        let (title_providers, _) =
            task_model_options(TaskSlot::Title, false, &[], &direct_fixture());
        assert!(title_providers.contains(&"text-only".to_string()));
    }

    /// Full TUI-side path: a PrimaLabs connection (not in models.dev at all)
    /// declared in a project's `.blazer/providers.json`, read through
    /// `load_direct_provider_catalog_shared` exactly like `app_context_metrics.rs`
    /// and `app_model_selection.rs` do, then filtered by the vision row the
    /// same way `task_model_options` always has. MiMo must be offered,
    /// DeepSeek V4 Flash must not — with nothing in the hand-written
    /// providers.json saying either way, only the shared origin fallback in
    /// blazer-common's catalogue loader.
    #[test]
    fn primalabs_models_resolve_their_vision_capability_through_the_shared_catalog_loader() {
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-tui-task-models-primalabs");
        let blazer_dir = dir.join(".blazer");
        std::fs::create_dir_all(&blazer_dir).unwrap();
        std::fs::write(
            blazer_dir.join("providers.json"),
            r#"{"providers": [{
                "id": "primalabs",
                "baseUrl": "https://api.primalabs.ai/v1",
                "models": ["primalabs-ai/MiMo-V2.6-Pro-RL", "primalabs-ai/DeepSeek-V4-Flash-0731"]
            }]}"#,
        )
        .unwrap();

        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(Some(&dir));
        let (_, models_by_provider) = task_model_options(TaskSlot::Vision, false, &[], &catalog);
        let primalabs = models_by_provider
            .iter()
            .find(|(id, _)| id == "primalabs")
            .expect("primalabs offered in the vision row (MiMo sees)");
        assert!(
            primalabs
                .1
                .contains(&"primalabs-ai/MiMo-V2.6-Pro-RL".to_string()),
            "MiMo must be offered for vision: {:?}",
            primalabs.1
        );
        assert!(
            !primalabs
                .1
                .contains(&"primalabs-ai/DeepSeek-V4-Flash-0731".to_string()),
            "DeepSeek V4 Flash has no vision and must not be offered: {:?}",
            primalabs.1
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_model_vision_support_beats_the_provider_wide_flag() {
        // Mirrors llm.rs's precedence — the model-level map wins, the provider flag is
        // the fallback for entries that have no per-model data.
        let (_, models) = task_model_options(TaskSlot::Vision, false, &[], &direct_fixture());
        let mixed = models
            .iter()
            .find(|(id, _)| id == "mixed")
            .expect("mixed offered");
        assert_eq!(mixed.1, vec!["sees".to_string()]);
    }

    // ---- the automatic recap's switch, 03-12 -------------------------------

    fn client_toml(text: &str) -> BlazerClientToml {
        toml::from_str(text).expect("client toml parses")
    }

    /// No `[recap]`, no pinned slot: nothing. This is the default every
    /// install gets (the maintainer, 03-12, block A, point 5), and the reason the file
    /// is never stamped with the table.
    #[test]
    fn with_no_config_and_no_slot_the_recap_says_nothing() {
        let settings = recap_settings(&client_toml(""), "direct");
        assert!(!settings.enabled, "a recap is never shipped on");
        assert_eq!((settings.provider, settings.model), (None, None));
    }

    #[test]
    fn the_recap_table_turns_it_on_and_names_its_pair() {
        let settings = recap_settings(
            &client_toml(
                "[recap]\nenabled = true\n\
                 provider = \"opencode-go\"\nmodel = \"deepseek-v4-flash\"\n",
            ),
            "direct",
        );
        assert!(settings.enabled);
        assert_eq!(settings.provider.as_deref(), Some("opencode-go"));
        assert_eq!(settings.model.as_deref(), Some("deepseek-v4-flash"));
    }

    #[test]
    fn the_recap_table_without_a_pair_turns_it_on_for_the_session_to_write() {
        let settings = recap_settings(&client_toml("[recap]\nenabled = true\n"), "direct");
        assert!(settings.enabled);
        assert_eq!(
            (settings.provider, settings.model),
            (None, None),
            "no pair of its own: the session's writes it"
        );
    }

    #[test]
    fn an_explicit_false_with_no_slot_leaves_it_off() {
        assert!(!recap_settings(&client_toml("[recap]\nenabled = false\n"), "direct").enabled);
    }

    /// Lote 68 shipped the slot, and whoever pinned a model there asked for
    /// recaps: the switch is an OR with it, not a veto.
    #[test]
    fn a_pinned_recap_slot_still_turns_it_on() {
        let config = client_toml(
            "[workloads.direct.recap]\nprovider = \"lmstudio\"\nmodel = \"qwen3.6-4b\"\n",
        );
        let settings = recap_settings(&config, "direct");
        assert!(settings.enabled, "a pinned slot is a request for recaps");
        assert_eq!(settings.provider.as_deref(), Some("lmstudio"));
        assert_eq!(settings.model.as_deref(), Some("qwen3.6-4b"));
        // The other mode's block is the other mode's business.
        assert!(!recap_settings(&config, "server").enabled);
    }

    #[test]
    fn the_recap_table_beats_the_slot_half_by_half() {
        let config = client_toml(
            "[recap]\nenabled = true\nmodel = \"deepseek-v4-flash\"\n\
             [workloads.direct.recap]\nprovider = \"lmstudio\"\nmodel = \"qwen3.6-4b\"\n",
        );
        let settings = recap_settings(&config, "direct");
        assert_eq!(
            settings.provider.as_deref(),
            Some("lmstudio"),
            "the half [recap] does not name is the slot's"
        );
        assert_eq!(settings.model.as_deref(), Some("deepseek-v4-flash"));
    }

    /// `[recap]` is read even when the file has no `[workloads]` at all, and
    /// the overlay never invents the other mode's block.
    #[test]
    fn the_overlay_builds_the_recap_entry_from_the_table_alone() {
        let config = client_toml("[recap]\nenabled = true\nprovider = \"p\"\nmodel = \"x\"\n");
        let workloads = workloads_for_slot(&config, TaskSlot::Recap, "server").expect("a table");
        assert_eq!(
            workloads.server[TaskSlot::Recap.as_str()],
            TaskModelPref {
                provider: Some("p".into()),
                model: Some("x".into())
            }
        );
        assert!(workloads.direct.is_empty(), "the other mode is not invented");
    }

    /// A model with no provider is a half entry in direct mode (an endpoint is
    /// the provider), but the server resolves a bare model name — and it now
    /// carries no provider instead of guessing one.
    #[test]
    fn a_recap_model_with_no_provider_still_travels_to_the_server() {
        let config = client_toml("[recap]\nenabled = true\nmodel = \"x\"\n");
        let workloads = workloads_for_slot(&config, TaskSlot::Recap, "server").unwrap();
        let binding = resolve_task_binding(
            Some(&workloads),
            TaskSlot::Recap,
            "server",
            "http://server:8181",
            None,
            no_direct_providers,
        )
        .expect("a binding");
        assert_eq!(
            binding,
            WorkloadBinding::Server {
                ip: "http://server:8181".into(),
                auth: None,
                model: "x".into(),
                provider: None,
            }
        );
        // Direct mode has nowhere to dial: the caller keeps the session's pair
        // rather than posting at a provider nobody named.
        assert!(resolve_task_binding(
            Some(&workloads),
            TaskSlot::Recap,
            "direct",
            "http://server:8181",
            None,
            no_direct_providers,
        )
        .is_none());
    }

    #[test]
    fn the_other_slots_read_the_file_as_it_is() {
        let config = client_toml(
            "[recap]\nenabled = true\nmodel = \"x\"\n\
             [workloads.direct.title]\nprovider = \"lmstudio\"\nmodel = \"qwen3.6-4b\"\n",
        );
        let workloads = workloads_for_slot(&config, TaskSlot::Title, "direct").unwrap();
        assert!(
            !workloads.direct.contains_key(TaskSlot::Recap.as_str()),
            "only the recap slot sees the overlay"
        );
    }

    /// Off, the row must not read «(heredado)»: nothing will write a card. On,
    /// index 0 is «(heredado)» — on with the session's model — and «(apagado)»
    /// sits right under it, which is the only way back from on.
    #[test]
    fn the_recap_row_reads_off_while_off_and_inherit_while_on() {
        let base = || vec![INHERITED.to_string(), "local".to_string()];
        assert_eq!(
            recap_provider_options(base(), false),
            vec![RECAP_OFF.to_string(), "local".to_string()]
        );
        assert_eq!(
            recap_provider_options(base(), true),
            vec![
                INHERITED.to_string(),
                RECAP_OFF.to_string(),
                "local".to_string()
            ]
        );
    }

    #[test]
    fn clearing_a_row_returns_it_to_inherited() {
        let mut modal = super::super::modals::TaskModelsModal::new(
            true,
            "pidiendo al servidor".into(),
            fixture_options(),
        );
        modal.selected = 0;
        modal.provider_index[0] = 2;
        modal.clear_selected_row();
        assert_eq!(modal.provider_index[0], 0);
        assert!(modal.model_text[0].is_empty());
    }

    /// Lote 255: in server mode the compaction of a conversation rides the
    /// task provider this constructor builds (`compaction_turn_provider` →
    /// `task_provider_config` → `direct_provider`), and the request must reach
    /// the relay naming the conversation and its kind. Without those fields
    /// the relay books the call as an anonymous request and the slot scheduler
    /// hands it any slot but the conversation's own — a compaction landed on
    /// the small aux slot, re-read ~99k tokens from zero and truncated the
    /// summary (task 9767).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_server_task_call_names_the_conversation_and_its_kind_to_the_relay() {
        use blazer_common::fake_llama::FakeLlama;
        use blazer_common::llm::{CallKind, ChatInput, ChatMessage};
        use tokio_util::sync::CancellationToken;

        let fake = FakeLlama::start().await;
        // The config the Server arm of `task_provider_config` builds for a
        // bound task, wrapped the way `start_pending_turn` wraps it.
        let config = crate::server_agent::relay_client_for(
            &fake.base_url(),
            Some("tok"),
            Some("local"),
            "qwen4-35b-a3b",
            None,
            None,
        )
        .expect("a server pair builds a relay client");
        let provider = crate::tui::app_slots::direct_provider(config);
        // A compaction-shaped request: the conversation's own id, the kind its
        // turns ask for.
        let input = ChatInput {
            system: "sys".into(),
            messages: vec![ChatMessage::text("user", "summarize")],
            session_id: Some("conv-1".into()),
            slot_call_kind: CallKind::Session,
            ..Default::default()
        };
        let _rx = provider.stream_completion(input, CancellationToken::new());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while fake.bodies().is_empty() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let bodies = fake.bodies();
        let body = bodies.first().expect("the request reached the relay");
        assert_eq!(
            body.get("blazer_session_id").and_then(|v| v.as_str()),
            Some("conv-1"),
            "the compaction must name the conversation whose slot it wants: {body}"
        );
        assert_eq!(
            body.get("blazer_call_kind").and_then(|v| v.as_str()),
            Some("session"),
            "and say it is the conversation's own traffic, not loose work: {body}"
        );
        assert_eq!(
            body.get("provider_id").and_then(|v| v.as_str()),
            Some("local"),
            "and name the pair the binding chose, so the relay does not resolve \
             a bare model against whichever provider happens to be active: {body}"
        );
    }
}
