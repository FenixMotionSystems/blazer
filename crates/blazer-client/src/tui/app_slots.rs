//! llama-server slots for DIRECT mode.
//!
//! The server reserves llama-server slots for the providers it relays to
//! (`BackendManager` → `blazer_common::slots`). A TUI in direct mode talks to
//! the endpoint itself, with no server in between, and until lote 140 that
//! path sent no `id_slot` at all: llama.cpp then hands each request the slot it
//! used least recently, so a title or a second conversation lands in the slot
//! holding the first one's KV cache. Measured 06-12 on a box with two main
//! slots and one aux: −30/−40 % of decoding speed, because `split_equal()` only
//! batches *contiguous* slots of the same size and half the requests were
//! landing in the small one. How many slots there are, and how big each one is,
//! is whatever the provider declares — never a number known here.
//!
//! So the same scheduler runs here, one per endpoint, for the life of the
//! process:
//!
//! * a conversation takes the main slot nobody is using — the one idle longest
//!   when they are all held — and keeps it while it lives, which is also what
//!   keeps its prompt cache warm;
//! * a swarm sub-agent's turn is a conversation too, and keeps a main slot of
//!   its own; when every main slot is working it waits, because the aux slot is
//!   the small one and a conversation does not fit in it (lote 198);
//! * a one-shot (a title, a recap) goes to the aux slot, and nothing else does.
//!
//! Nothing here runs unless the provider declares slots (`agentSlots`,
//! `auxSlot` in this machine's `providers.json`): with none declared, every
//! request is exactly what it was before.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use blazer_common::llm::{
    create_provider, load_direct_provider_catalog_shared, ChatInput, DirectProviderCatalogEntry,
    LlmHealth, LlmProvider, ProviderConfig, StreamEvent,
};
use blazer_common::slots::{pinned_provider, SlotConfig, SlotScheduler};
use tokio_util::sync::CancellationToken;

/// The slots one direct provider declares, keyed by the id it is configured
/// under. `None` when nothing its endpoint matches declares any.
///
/// Matched by ENDPOINT and not by id: a call site knows the `base_url` it is
/// about to dial, and nothing else — the compaction model, the title model and
/// the main model can each be a different provider, and asking every caller to
/// carry an id would have one of them carry the wrong one.
pub(super) fn slot_config_for(base_url: &str) -> Option<(String, SlotConfig)> {
    let cwd = std::env::current_dir().ok();
    let entries = load_direct_provider_catalog_shared(cwd.as_deref());
    let entry = entries.iter().find(|entry| same_endpoint(&entry.base_url, base_url))?;
    slot_config_of(entry).map(|slots| (entry.id.clone(), slots))
}

/// The slots a catalogue entry declares, when it declares any.
fn slot_config_of(entry: &DirectProviderCatalogEntry) -> Option<SlotConfig> {
    let slots = SlotConfig::new(entry.agent_slots.clone(), entry.aux_slot)
        .with_disk_cache(entry.slot_cache_to_disk.unwrap_or(false), entry.slot_cache_max_gb);
    (!slots.is_empty()).then_some(slots)
}

/// The endpoint without the noise a person may write around it: a trailing
/// slash, and the `/v1` that the client adds itself.
pub(super) fn normalize_endpoint(url: &str) -> String {
    let url = url.trim().trim_end_matches('/');
    url.strip_suffix("/v1").unwrap_or(url).to_string()
}

/// Do these two spellings name the same endpoint?
pub(super) fn same_endpoint(declared: &str, wanted: &str) -> bool {
    !declared.trim().is_empty() && normalize_endpoint(declared) == normalize_endpoint(wanted)
}

/// The scheduler of one endpoint: created on first use and kept for the life of
/// the process, because a slot assignment is a fact about a conversation and
/// outlives every single request.
///
/// Keyed by the ENDPOINT and not by the provider id: the slots belong to the
/// llama-server, so two entries pointing at the same one must agree on who sits
/// where. The first of them gives the scheduler its name.
fn scheduler_for(endpoint: &str, provider_id: &str, slots: SlotConfig) -> Arc<SlotScheduler> {
    static SCHEDULERS: OnceLock<Mutex<HashMap<String, Arc<SlotScheduler>>>> = OnceLock::new();
    let schedulers = SCHEDULERS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut schedulers = schedulers
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    Arc::clone(
        schedulers
            .entry(endpoint.to_string())
            .or_insert_with(|| SlotScheduler::new(provider_id, slots)),
    )
}

/// The provider for a direct-mode call, pinned to the llama-server slots its
/// endpoint declares.
///
/// Every direct-mode construction site goes through here — the main turn, the
/// compaction and title models, the vision helper, the headless host — for the
/// same reason `direct_provider_config` exists: a copy of this at one site and
/// not the others is a conversation that comes back to its cache everywhere
/// except where it matters.
pub(crate) fn direct_provider(config: ProviderConfig) -> Arc<dyn LlmProvider> {
    // A relay client talks to `blazer-server`, which does its own pinning with
    // the provider's own settings. Pinning it here would send `id_slot` to a
    // relay that has its own idea of the slot, and it is not llama.cpp.
    if config.blazer_relay {
        return create_provider(config);
    }
    let slots = slot_config_for(&config.base_url);
    direct_provider_with(config, slots)
}

/// `direct_provider` with the slots already resolved: the pure half, so the
/// wiring can be pinned by a test without a `providers.json` on disk.
fn direct_provider_with(
    config: ProviderConfig,
    slots: Option<(String, SlotConfig)>,
) -> Arc<dyn LlmProvider> {
    let base_url = config.base_url.clone();
    let api_key = config.api_key.clone();
    let Some((provider_id, slots)) = slots.filter(|(_, slots)| !slots.is_empty()) else {
        return create_provider(config);
    };
    let inner = create_provider(config);
    let endpoint = normalize_endpoint(&base_url);
    let scheduler = scheduler_for(&endpoint, &provider_id, slots);
    match pinned_provider(Arc::clone(&inner), scheduler, &base_url, api_key) {
        Some(pinned) => pinned,
        None => inner,
    }
}

/// The margin's (`/btw`) provider: the conversation's own, with every request
/// naming the conversation it was taken from.
///
/// The slot a request lands in is chosen from the session it names (lote 140),
/// so a margin answering under an id of its own would reserve a second main
/// slot and send a second copy of a long prefix — the exact cost the margin
/// exists to avoid. Naming the parent leaves it riding in the slot that already
/// holds the conversation's KV cache, and that is also why the main conversation
/// rereads nothing when the person comes back: the prefix never left.
///
/// Nothing else is touched. A provider that declares no slots is not pinned at
/// all, so two API calls still run in parallel, and on a relay the server keeps
/// doing its own bookkeeping.
pub(crate) fn btw_provider(
    config: ProviderConfig,
    parent_session_id: impl Into<String>,
) -> Arc<dyn LlmProvider> {
    btw_provider_with(direct_provider(config), parent_session_id.into())
}

/// `btw_provider` over an already built provider: the pure half, so the slot a
/// margin's request lands in is pinned by a test against a fake llama-server.
fn btw_provider_with(inner: Arc<dyn LlmProvider>, parent_session_id: String) -> Arc<dyn LlmProvider> {
    Arc::new(BtwProvider {
        inner,
        parent_session_id,
    })
}

struct BtwProvider {
    inner: Arc<dyn LlmProvider>,
    parent_session_id: String,
}

impl LlmProvider for BtwProvider {
    fn health(
        &self,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = anyhow::Result<LlmHealth>> + Send + '_>,
    > {
        self.inner.health()
    }

    fn stream_completion(
        &self,
        mut input: ChatInput,
        cancel: CancellationToken,
    ) -> tokio::sync::mpsc::Receiver<StreamEvent> {
        // The conversation this margin was copied from: slot affinity, and the
        // session header a provider may want, are the parent's.
        input.session_id = Some(self.parent_session_id.clone());
        self.inner.stream_completion(input, cancel)
    }

    fn stream_limits(&self) -> Option<blazer_common::stream_guard::StreamLimits> {
        self.inner.stream_limits()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use blazer_common::fake_llama::FakeLlama;
    use blazer_common::llm::{CallKind, ChatInput, ChatMessage};
    use tokio_util::sync::CancellationToken;

    fn config_for(fake: &FakeLlama) -> ProviderConfig {
        ProviderConfig {
            base_url: fake.base_url(),
            model_name: Some("inkling".into()),
            ..Default::default()
        }
    }

    fn slots(main: Vec<u32>, background: Option<u32>) -> Option<(String, SlotConfig)> {
        Some(("local".to_string(), SlotConfig::new(main, background)))
    }

    /// Send one request and keep it open until the fake has seen it, so the
    /// leases of two conversations overlap — which is the whole point.
    async fn open_request(
        provider: &Arc<dyn LlmProvider>,
        fake: &FakeLlama,
        session: Option<&str>,
        kind: CallKind,
    ) -> tokio::sync::mpsc::Receiver<blazer_common::llm::StreamEvent> {
        let input = ChatInput {
            messages: vec![ChatMessage::text("user", "hi")],
            session_id: session.map(str::to_string),
            slot_call_kind: kind,
            ..Default::default()
        };
        let rx = provider.stream_completion(input, CancellationToken::new());
        let seen = fake.bodies().len();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while fake.bodies().len() <= seen && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        rx
    }

    fn slot_of(fake: &FakeLlama, index: usize) -> serde_json::Value {
        fake.bodies()
            .get(index)
            .and_then(|body| body.get("id_slot").cloned())
            .unwrap_or(serde_json::Value::Null)
    }

    /// The margin (`/btw`) answers from the conversation's own slot: its
    /// request names the parent, so llama-server finds the prefix already in
    /// that slot's cache instead of paying for a second copy of it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_margin_rides_in_the_slot_of_the_conversation_it_came_from() {
        let fake = FakeLlama::start().await;
        let conversation = direct_provider_with(config_for(&fake), slots(vec![0, 1], Some(2)));
        let _main = open_request(&conversation, &fake, Some("conv-a"), CallKind::Session).await;

        // The margin has an id of its own on screen and on disk, and asks for
        // the parent's slot anyway.
        let margin = btw_provider_with(
            direct_provider_with(config_for(&fake), slots(vec![0, 1], Some(2))),
            "conv-a".to_string(),
        );
        let _aside = open_request(&margin, &fake, Some("margen-b"), CallKind::Session).await;

        assert_eq!(slot_of(&fake, 0), 0, "the conversation keeps slot 0");
        assert_eq!(
            slot_of(&fake, 1),
            0,
            "and the margin answers from the same one: no second prefix"
        );
    }

    /// With an API provider nothing declares slots, so nothing is pinned: the
    /// margin and the conversation are two ordinary calls, in parallel.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_margin_on_an_api_provider_is_not_pinned_at_all() {
        let fake = FakeLlama::start().await;
        let conversation = direct_provider_with(config_for(&fake), None);
        let _main = open_request(&conversation, &fake, Some("conv-a"), CallKind::Session).await;
        let margin = btw_provider_with(direct_provider_with(config_for(&fake), None), "conv-a".into());
        let _aside = open_request(&margin, &fake, Some("margen-b"), CallKind::Session).await;

        assert_eq!(slot_of(&fake, 0), serde_json::Value::Null);
        assert_eq!(
            slot_of(&fake, 1),
            serde_json::Value::Null,
            "no id_slot travels: the provider has no slots to share"
        );
    }

    /// The whole point of the lote in direct mode: two conversations open at
    /// once go to slots 0 and 1, and the second turn of the first one comes
    /// back to its own slot instead of landing wherever llama.cpp likes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_direct_conversations_are_pinned_to_the_two_main_slots() {
        let fake = FakeLlama::start().await;
        let provider = direct_provider_with(config_for(&fake), slots(vec![0, 1], Some(2)));

        let a = open_request(&provider, &fake, Some("conv-a"), CallKind::Session).await;
        let b = open_request(&provider, &fake, Some("conv-b"), CallKind::Session).await;
        assert_eq!(slot_of(&fake, 0), 0, "the first conversation: slot 0");
        assert_eq!(slot_of(&fake, 1), 1, "the second: slot 1");

        drop(a);
        let _a_again = open_request(&provider, &fake, Some("conv-a"), CallKind::Session).await;
        assert_eq!(
            slot_of(&fake, 2),
            0,
            "back to its own slot, where its cache is"
        );
        drop(b);
    }

    /// A title or a recap in direct mode is loose work: the background slot,
    /// never one of the two a conversation may be holding.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_direct_one_shot_goes_to_the_background_slot() {
        let fake = FakeLlama::start().await;
        let provider = direct_provider_with(config_for(&fake), slots(vec![0, 1], Some(2)));

        let turn = open_request(&provider, &fake, Some("conv-a"), CallKind::Session).await;
        let _title = open_request(&provider, &fake, Some("conv-a"), CallKind::Aux).await;
        assert_eq!(slot_of(&fake, 0), 0);
        assert_eq!(slot_of(&fake, 1), 2, "the background slot");
        drop(turn);
    }

    /// The compaction model of a direct-mode task is another provider instance
    /// on the same endpoint (`compaction_turn_provider` → `direct_provider`):
    /// it must share the endpoint's scheduler and name the same conversation,
    /// so the summary request rides the slot that holds the conversation's KV
    /// cache instead of taking a second one (lote 255).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_task_provider_on_the_same_endpoint_compacts_in_the_conversations_slot() {
        let fake = FakeLlama::start().await;
        let turn_provider = direct_provider_with(config_for(&fake), slots(vec![0, 1], Some(2)));
        let _conversation = open_request(&turn_provider, &fake, Some("conv-a"), CallKind::Session).await;
        assert_eq!(slot_of(&fake, 0), 0, "the conversation: slot 0");

        // The compaction provider: another client, same endpoint, same slots.
        let compaction_provider =
            direct_provider_with(config_for(&fake), slots(vec![0, 1], Some(2)));
        let _summary = open_request(&compaction_provider, &fake, Some("conv-a"), CallKind::Session).await;
        assert_eq!(
            slot_of(&fake, 1),
            0,
            "the compaction rides the conversation's own slot, where its cache is"
        );
    }
    /// A provider that declares nothing keeps the request it always sent: no
    /// `id_slot`, llama.cpp chooses.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_direct_provider_with_no_slots_is_not_touched() {
        let fake = FakeLlama::start().await;
        let provider = direct_provider_with(config_for(&fake), None);
        let _turn = open_request(&provider, &fake, Some("conv-a"), CallKind::Session).await;
        assert_eq!(slot_of(&fake, 0), serde_json::Value::Null);
    }

    /// The endpoints are compared the way a person writes them: with or without
    /// `/v1`, with or without a trailing slash.
    #[test]
    fn the_endpoint_is_matched_with_or_without_the_version_suffix() {
        assert!(same_endpoint("http://model-box:8081/v1", "http://model-box:8081"));
        assert!(same_endpoint("http://model-box:8081", "http://model-box:8081/v1/"));
        assert!(!same_endpoint("http://model-box:8081/v1", "http://other-box:8081/v1"));
        assert!(!same_endpoint("", "http://model-box:8081/v1"));
    }

    /// One endpoint has one scheduler. Two entries pointing at the same box —
    /// the same llama-server under two ids — must agree on who sits where, or
    /// each would hand the same slot to a different conversation.
    #[test]
    fn one_endpoint_has_one_scheduler() {
        let a = scheduler_for(
            &normalize_endpoint("http://model-box:8081/v1"),
            "local",
            SlotConfig::new(vec![0], None),
        );
        let b = scheduler_for(
            &normalize_endpoint("http://model-box:8081/"),
            "local-under-another-name",
            SlotConfig::new(vec![0, 1], Some(2)),
        );
        assert!(
            Arc::ptr_eq(&a, &b),
            "the same endpoint, the same bookkeeping"
        );
        assert_eq!(
            a.config().agent_slots,
            vec![0],
            "the first declaration is the one in force"
        );
    }

    /// What a hand-written entry has to say for the slots to be read at all.
    #[test]
    fn a_provider_entry_declares_its_slots_or_declares_nothing() {
        let mut entry = DirectProviderCatalogEntry::default();
        assert!(slot_config_of(&entry).is_none());
        entry.agent_slots = vec![0, 1];
        entry.aux_slot = Some(2);
        let slots = slot_config_of(&entry).expect("declared");
        assert_eq!(slots.agent_slots, vec![0, 1]);
        assert_eq!(slots.aux_slot, Some(2));
        assert!(!slots.cache_to_disk, "off unless the entry asks for it");
        entry.slot_cache_to_disk = Some(true);
        entry.slot_cache_max_gb = Some(4);
        let slots = slot_config_of(&entry).expect("declared");
        assert!(slots.cache_to_disk);
        assert_eq!(slots.cache_max_gb, 4);
    }
}
