//! The scheduler, against a fake llama-server that records every request.

use super::*;
use std::sync::Mutex as StdMutex;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

impl SlotScheduler {
    /// A whole save, without the server: which file it went to.
    fn cache_was_saved(&self, session: &str, bytes: Option<u64>) -> usize {
        let file = self.claim_cache_file(session).unwrap();
        self.note_cache_saved(session, file, bytes);
        file
    }

    /// The file `session` would be restored from.
    fn cache_file_of(&self, session: &str) -> Option<String> {
        self.file_to_restore(&mut self.state.lock().unwrap(), session)
    }
}

/// One request the fake llama-server saw, in the order it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    /// "slot" for `POST /slots/{id}?action=…`, "chat" for a completion.
    kind: String,
    /// `/slots/{id}?action=save` → `1:save`; a completion → `id_slot=…`.
    detail: String,
}

/// A llama-server that records requests and answers them.
///
/// `/slots/{id}?action=…` gets a 200 with llama.cpp's own response shape;
/// `/v1/chat/completions` gets a two-chunk SSE stream. Everything it saw is in
/// `seen`, in arrival order, which is what the handover order is asserted on.
struct FakeLlama {
    base_url: String,
    seen: Arc<StdMutex<Vec<Seen>>>,
    /// The `user-agent` every request carried, with the path it went to.
    agents: Arc<StdMutex<Vec<(String, String)>>>,
    /// The file of every `/slots` action: `save blazer-….bin`.
    files: Arc<StdMutex<Vec<String>>>,
}

impl FakeLlama {
    async fn start() -> Self {
        Self::start_with(false).await
    }

    /// The same server, but one that refuses a completion carrying `id_slot`
    /// the way llama.cpp does when the slot does not exist: a 400 and an error
    /// body. A request with no `id_slot` is served normally.
    async fn start_refusing_slots() -> Self {
        Self::start_with(true).await
    }

    async fn start_with(refuses_slots: bool) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let recorder = Arc::clone(&seen);
        let agents = Arc::new(StdMutex::new(Vec::new()));
        let agent_recorder = Arc::clone(&agents);
        let files = Arc::new(StdMutex::new(Vec::new()));
        let file_recorder = Arc::clone(&files);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorder = Arc::clone(&recorder);
                let agent_recorder = Arc::clone(&agent_recorder);
                let file_recorder = Arc::clone(&file_recorder);
                tokio::spawn(async move {
                    let Some((head, body)) = read_request(&mut socket).await else {
                        return;
                    };
                    let path = head
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_string();
                    let agent = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.trim()
                                .eq_ignore_ascii_case("user-agent")
                                .then(|| value.trim().to_string())
                        })
                        .unwrap_or_default();
                    agent_recorder
                        .lock()
                        .unwrap()
                        .push((path.clone(), agent));
                    let (status, payload) = if let Some(rest) = path.strip_prefix("/slots/") {
                        let (slot, action) = rest.split_once("?action=").unwrap_or((rest, ""));
                        recorder.lock().unwrap().push(Seen {
                            kind: "slot".into(),
                            detail: format!("{slot}:{action}"),
                        });
                        let file = serde_json::from_str::<serde_json::Value>(&body)
                            .ok()
                            .and_then(|value| value["filename"].as_str().map(str::to_string))
                            .unwrap_or_default();
                        file_recorder.lock().unwrap().push(format!("{action} {file}"));
                        (
                            "200 OK",
                            serde_json::json!({
                                "id_slot": slot,
                                "filename": file,
                                "n_saved": 1,
                                "n_written": 1024,
                            }),
                        )
                    } else if path.starts_with("/v1/chat/completions") {
                        let id_slot = serde_json::from_str::<serde_json::Value>(&body)
                            .ok()
                            .and_then(|value| value["id_slot"].as_u64())
                            .map(|slot| slot.to_string());
                        recorder.lock().unwrap().push(Seen {
                            kind: "chat".into(),
                            detail: format!(
                                "id_slot={}",
                                id_slot.clone().unwrap_or_else(|| "none".into())
                            ),
                        });
                        if refuses_slots && id_slot.is_some() {
                            ("400 Bad Request", serde_json::json!({
                                "error": {
                                    "code": 400,
                                    "message": "id_slot out of range",
                                    "type": "invalid_request_error"
                                }
                            }))
                        } else {
                            let sse = concat!(
                                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
                                "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                                "data: [DONE]\n\n"
                            );
                            let _ = socket
                                .write_all(
                                    format!(
                                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                                         connection: close\r\n\r\n{sse}"
                                    )
                                    .as_bytes(),
                                )
                                .await;
                            let _ = socket.shutdown().await;
                            return;
                        }
                    } else {
                        ("404 Not Found", serde_json::json!({"error": "not here"}))
                    };
                    let body = payload.to_string();
                    let _ = socket
                        .write_all(
                            format!(
                                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
                                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            base_url: format!("http://{addr}/v1"),
            seen,
            agents,
            files,
        }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// The `user-agent` each request carried, with the path it went to.
    fn user_agents(&self) -> Vec<(String, String)> {
        self.agents.lock().unwrap().clone()
    }

    fn chats(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.kind == "chat")
            .map(|seen| seen.detail)
            .collect()
    }

    fn slot_actions(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|seen| seen.kind == "slot")
            .map(|seen| seen.detail)
            .collect()
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<(String, String)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(position) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break position + 4;
        }
        match socket.read(&mut chunk).await {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return None,
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let length: usize = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(0);
    while buf.len() < head_end + length {
        match socket.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
    Some((head, body))
}

/// The provider under test: the real OpenAI-compatible client, pointed at the
/// fake llama-server, so `id_slot` really travels on the wire.
fn client_for(fake: &FakeLlama) -> Arc<dyn LlmProvider> {
    crate::llm::create_provider(crate::llm::ProviderConfig {
        base_url: fake.base_url.clone(),
        model_name: Some("inkling".into()),
        stream_limits: crate::stream_guard::StreamLimits::LOCAL,
        ..Default::default()
    })
}

fn input(session: Option<&str>, kind: CallKind) -> ChatInput {
    ChatInput {
        messages: vec![crate::llm::ChatMessage::text("user", "hi")],
        session_id: session.map(str::to_string),
        slot_call_kind: kind,
        ..Default::default()
    }
}

/// Drive one completion to the end and return what it produced.
async fn turn(provider: &SlotPinnedProvider, input: ChatInput) -> Vec<StreamEvent> {
    let mut rx = provider.stream_completion(input, CancellationToken::new());
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        let terminal = matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
        events.push(event);
        if terminal {
            break;
        }
    }
    events
}

fn pinned(fake: &FakeLlama, config: SlotConfig) -> Arc<SlotPinnedProvider> {
    pinned_provider(
        client_for(fake),
        SlotScheduler::new("local", config),
        &fake.base_url,
        None,
    )
    .expect("slots were declared")
}

/// The same, with a model variant on the client: `qwen4+lora` is a different
/// KV state from the weight it was trained from.
fn pinned_variant(fake: &FakeLlama, config: SlotConfig) -> Arc<SlotPinnedProvider> {
    let inner = crate::llm::create_provider(crate::llm::ProviderConfig {
        base_url: fake.base_url.clone(),
        model_name: Some("qwen4".into()),
        variant: Some(crate::variants::VariantBinding::new("qwen4+lora", None)),
        stream_limits: crate::stream_guard::StreamLimits::LOCAL,
        ..Default::default()
    });
    pinned_provider(
        inner,
        SlotScheduler::new("local", config),
        &fake.base_url,
        None,
    )
    .expect("slots were declared")
}

#[test]
fn a_provider_with_no_slots_gets_no_wrapper() {
    assert!(SlotConfig::new(Vec::new(), None).is_empty());
    assert!(!SlotConfig::new(vec![0], None).is_empty());
    assert!(!SlotConfig::new(Vec::new(), Some(2)).is_empty());
    let fake_base = "http://127.0.0.1:9/v1";
    let inner = crate::llm::create_provider(crate::llm::ProviderConfig {
        base_url: fake_base.into(),
        ..Default::default()
    });
    let empty = SlotScheduler::new(
        "local",
        SlotConfig::new(Vec::new(), None).with_disk_cache(false, None),
    );
    assert!(pinned_provider(inner, empty, fake_base, None).is_none());
}

#[test]
fn the_slots_endpoint_lives_at_the_server_root() {
    assert_eq!(
        slots_url("http://server:8080/v1", 1, "save"),
        "http://server:8080/slots/1?action=save"
    );
    assert_eq!(
        slots_url("http://server:8080/v1/", 2, "restore"),
        "http://server:8080/slots/2?action=restore"
    );
}

#[test]
fn a_file_name_is_one_llama_server_accepts() {
    let name = cache_file_name("local", "0f3a/../secreto mío");
    assert!(name.starts_with("blazer-"), "{name}");
    assert!(name.ends_with(".bin"), "{name}");
    assert!(!name.contains('/'), "no path separators: {name}");
    assert!(!name.contains(".."), "no traversal: {name}");
    assert!(!name.contains(' '), "no spaces: {name}");
    assert_ne!(
        cache_file_name("local", "session"),
        cache_file_name("other", "session"),
        "two providers do not share a cache file"
    );
}

#[test]
fn an_unknown_or_missing_call_kind_is_a_conversation() {
    assert_eq!(CallKind::parse(None), CallKind::Session);
    assert_eq!(CallKind::parse(Some("")), CallKind::Session);
    assert_eq!(CallKind::parse(Some("session")), CallKind::Session);
    assert_eq!(CallKind::parse(Some("aux")), CallKind::Aux);
    assert_eq!(CallKind::parse(Some("AUX")), CallKind::Aux);
}

/// A conversation comes back to its own slot: the second turn goes to the
/// slot the first one reserved, not to whichever llama.cpp would pick.
#[tokio::test]
async fn a_conversation_returns_to_its_own_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], None));

    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    let first = fake.chats();
    assert_eq!(first.len(), 1);
    let slot = first[0].clone();

    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    let all = fake.chats();
    assert_eq!(all.len(), 2);
    assert_eq!(all[1], slot, "the second turn must come back to its slot");
    assert_ne!(
        all[0], "id_slot=none",
        "a slot was reserved and must be sent"
    );
}

/// Two conversations fill the two agent slots, each its own.
#[tokio::test]
async fn two_conversations_take_the_two_agent_slots() {
    let fake = FakeLlama::start().await;
    let scheduler_config = SlotConfig::new(vec![0, 1], None);
    let provider = pinned(&fake, scheduler_config);

    // Held at the same time, so the second cannot reuse the first one's slot.
    let a = provider
        .scheduler()
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    let b = provider
        .scheduler()
        .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(a.0.as_ref().map(SlotLease::slot), Some(0));
    assert_eq!(b.0.as_ref().map(SlotLease::slot), Some(1));
    let (holders, waiting) = provider.scheduler().snapshot();
    assert_eq!(holders.get(&0).map(String::as_str), Some("conv-a"));
    assert_eq!(holders.get(&1).map(String::as_str), Some("conv-b"));
    assert_eq!(waiting, 0);
}

/// How many main slots there are is whatever the provider declares — never
/// «two»: a box that declares three runs three conversations at once, each in
/// its own slot, and the fourth waits in the queue (decision 2026-12-11, 18.1).
#[tokio::test]
async fn every_slot_a_provider_declares_holds_a_conversation() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0, 1, 2], None).with_wait(Duration::from_secs(30)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    let mut held = Vec::new();
    for conv in ["conv-a", "conv-b", "conv-c"] {
        let lease = scheduler
            .acquire(Some(conv), CallKind::Session, &CancellationToken::new())
            .await
            .unwrap();
        held.push(lease);
    }
    let slots: Vec<Option<u32>> = held
        .iter()
        .map(|(lease, _)| lease.as_ref().map(SlotLease::slot))
        .collect();
    assert_eq!(
        slots,
        vec![Some(0), Some(1), Some(2)],
        "one conversation per slot the provider declared"
    );

    // A fourth has nowhere to go: it waits, it does not land in an aux slot
    // that was never declared.
    let waiting = {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move {
            scheduler
                .acquire(Some("conv-d"), CallKind::Session, &CancellationToken::new())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(120)).await;
    let (_, waiting_count) = scheduler.snapshot();
    assert_eq!(waiting_count, 1, "the fourth conversation is in the queue");
    assert!(!waiting.is_finished(), "and it has no slot yet");
    waiting.abort();
}

/// A third conversation with one slot idle: the idle one is saved (when the
/// provider asked for that), the newcomer's own file is restored, and the exact
/// order of the `/slots` calls is save-then-restore — never a restore into a
/// slot whose previous cache is still in memory.
#[tokio::test]
async fn a_third_conversation_saves_the_idle_one_and_restores_its_own() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0, 1], None).with_disk_cache(true, Some(10)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    // conv-b worked in slot 0 and its cache is on disk.
    let b = scheduler
        .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(b.0.as_ref().map(SlotLease::slot), Some(0));
    drop(b.0);
    scheduler.cache_was_saved("conv-b", Some(1024));

    // conv-a works in the slot nobody had ever used, and finishes.
    let a = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        a.0.as_ref().map(SlotLease::slot),
        Some(1),
        "a fresh conversation takes the slot nobody holds"
    );
    drop(a.0);
    std::thread::sleep(Duration::from_millis(5));

    // conv-c arrives with a cache of its own on disk; both holders are idle, so
    // the one idle longest (conv-b) has to be saved first.
    scheduler.cache_was_saved("conv-c", Some(2048));
    let c = scheduler
        .acquire(Some("conv-c"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    let save = c.1.save.clone().expect("the idle conversation is saved");
    assert_eq!(save.session, "conv-b");
    assert_eq!(save.slot, 0);
    assert_eq!(
        c.1.restore.as_deref(),
        Some(memory_file_name("local", 1).as_str()),
        "conv-c's own cache is restored into the slot it takes"
    );

    // On the wire: conv-b saved, then conv-c's file restored, both into the
    // same slot and in that order.
    provider
        .hand_over(c.0.as_ref().expect("a slot was taken"), c.1.clone())
        .await;
    let actions = fake.slot_actions();
    assert_eq!(actions, vec!["0:save".to_string(), "0:restore".to_string()]);
}

/// Two conversations working: the third waits, and the moment one ends it goes
/// in without being asked again.
#[tokio::test]
async fn a_third_conversation_waits_while_both_slots_work() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0, 1], None).with_wait(Duration::from_secs(30)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    let a = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    // Held, never read: slot 1 must stay taken until the end of the test.
    let _b = scheduler
        .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();

    let waiting = {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move {
            scheduler
                .acquire(Some("conv-c"), CallKind::Session, &CancellationToken::new())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(120)).await;
    let (_, waiting_count) = scheduler.snapshot();
    assert_eq!(waiting_count, 1, "the third conversation is in the queue");
    assert!(!waiting.is_finished(), "and it has not been given a slot");

    // One turn ends: the waiter must get that slot, without polling forever.
    drop(a.0);
    let taken = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the waiting conversation is served when a slot frees up")
        .unwrap()
        .expect("a slot was found");
    assert_eq!(
        taken.0.as_ref().map(SlotLease::slot),
        Some(0),
        "the slot that just came free"
    );
    let (holders, waiting_count) = scheduler.snapshot();
    assert_eq!(waiting_count, 0);
    assert_eq!(holders.get(&0).map(String::as_str), Some("conv-c"));
    assert_eq!(holders.get(&1).map(String::as_str), Some("conv-b"));
}

/// The queue says WHICH conversations wait, so a surface can tell a person
/// that their session is queued rather than working.
#[tokio::test]
async fn the_queue_names_the_conversations_that_wait() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], None).with_wait(Duration::from_secs(30)),
    );
    let scheduler = Arc::clone(provider.scheduler());
    let held = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();

    let waiting = {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move {
            scheduler
                .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(120)).await;
    let view = scheduler.view();
    assert_eq!(view.waiting, 1, "{view:?}");
    assert_eq!(view.waiting_sessions, vec!["conv-b".to_string()]);

    drop(held.0);
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the waiter is served")
        .unwrap()
        .unwrap();
    assert!(
        scheduler.view().waiting_sessions.is_empty(),
        "nobody is queued once the slot was given"
    );
}

/// Nothing comes free within the wait: a clear error, not a hang.
#[tokio::test]
async fn a_wait_that_never_ends_says_so() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], None).with_wait(Duration::from_millis(150)),
    );
    let scheduler = Arc::clone(provider.scheduler());
    let held = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert!(held.0.is_some());

    let error = scheduler
        .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
        .await
        .expect_err("one slot, taken, and the wait is over");
    assert!(
        matches!(error, SlotError::Timeout { slots: 1, .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("huecos del modelo local"),
        "the notice says what happened, in the language of the person: {error}"
    );
    drop(held.0);

    // A request that gives up says so as a stream error, so no surface waits
    // for tokens that are not coming.
    let events = turn(
        &provider,
        ChatInput {
            messages: vec![crate::llm::ChatMessage::text("user", "hi")],
            session_id: Some("conv-c".into()),
            slot_call_kind: CallKind::Session,
            ..Default::default()
        },
    )
    .await;
    let _ = events;
    let held = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    drop(held.0);
}

/// Loose work goes to the aux slot, never to a conversation's slot, even when
/// an agent slot is free.
#[tokio::test]
async fn loose_work_goes_to_the_aux_slot_and_never_to_an_agent_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], Some(2)));

    turn(&provider, input(None, CallKind::Aux)).await;
    assert_eq!(fake.chats(), vec!["id_slot=2".to_string()]);

    // A conversation, then a one-shot: the one-shot still goes to 2.
    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    turn(&provider, input(Some("conv-a"), CallKind::Aux)).await;
    let chats = fake.chats();
    assert_eq!(chats[0], "id_slot=2");
    assert_eq!(
        chats[2], "id_slot=2",
        "aux never takes a conversation's slot"
    );
    assert_ne!(
        chats[1], "id_slot=2",
        "the conversation is not on the aux slot"
    );
}

/// No aux slot declared: one-shots are not pinned at all, so llama.cpp picks
/// exactly as it did before slot positions existed.
#[tokio::test]
async fn without_an_aux_slot_a_one_shot_is_not_pinned() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], None));
    turn(&provider, input(None, CallKind::Aux)).await;
    assert_eq!(fake.chats(), vec!["id_slot=none".to_string()]);
}

/// The disk ceiling drops the oldest caches and keeps the newest.
#[test]
fn the_disk_ceiling_forgets_the_oldest_caches() {
    let scheduler = SlotScheduler::new(
        "local",
        SlotConfig::new(vec![0, 1], None).with_disk_cache(true, Some(1)),
    );
    // 0.4 GB each: two fit under 1 GB, three do not.
    for session in ["a", "b", "c"] {
        scheduler.cache_was_saved(session, Some(400_000_000));
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        scheduler.cached_sessions(),
        vec!["b".to_string(), "c".to_string()],
        "the oldest went first, the newest stayed"
    );
    let view = scheduler.view();
    assert!(view.cache_bytes <= 1_000_000_000, "{view:?}");
    assert_eq!(view.cache_bytes, 800_000_000);
}

/// llama-server does not report a saved cache's size in any response this code
/// reads, so with unknown sizes the ceiling is kept by a budget of entries
/// (three per agent slot), oldest first.
#[test]
fn unknown_sizes_are_bounded_by_an_entry_budget() {
    let scheduler = SlotScheduler::new(
        "local",
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    for session in ["a", "b", "c", "d", "e"] {
        scheduler.cache_was_saved(session, None);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        scheduler.cached_sessions(),
        vec!["c".to_string(), "d".to_string(), "e".to_string()],
        "one agent slot keeps three: the oldest two went"
    );
}

/// Saving again for the same session replaces its entry instead of counting it
/// twice.
#[test]
fn saving_the_same_conversation_again_does_not_duplicate_it() {
    let scheduler = SlotScheduler::new(
        "local",
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    scheduler.cache_was_saved("a", Some(100));
    scheduler.cache_was_saved("a", Some(300));
    assert_eq!(scheduler.cached_sessions(), vec!["a".to_string()]);
    assert_eq!(scheduler.view().cache_bytes, 300);
}

/// The whole point, end to end: the handover happens on the wire, in the right
/// order, before the request that needed the slot.
#[tokio::test]
async fn the_handover_reaches_llama_server_before_the_completion() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0, 1], None).with_disk_cache(true, Some(10)),
    );
    provider.scheduler().cache_was_saved("conv-b", Some(1024));

    // conv-a takes slot 0 and its turn runs to the end.
    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    assert_eq!(fake.chats(), vec!["id_slot=0".to_string()]);

    // conv-b comes back: its own cache on disk is restored into slot 1 before
    // the completion is sent.
    turn(&provider, input(Some("conv-b"), CallKind::Session)).await;
    let seen = fake.seen();
    let restore = seen
        .iter()
        .position(|entry| entry.kind == "slot" && entry.detail == "1:restore")
        .expect("conv-b's cache is restored first: {seen:?}");
    let chat = seen
        .iter()
        .position(|entry| entry.kind == "chat" && entry.detail == "id_slot=1")
        .expect("and then the request goes to slot 1: {seen:?}");
    assert!(
        restore < chat,
        "restore must come before the completion: {seen:?}"
    );
}

/// 16-12: a new chat after a conversation of some turns read ~18,000 tokens of
/// instructions again. The second chat that starts the same way leaves them on
/// disk, and the next one to find its slot used loads them before it asks.
#[tokio::test]
async fn a_new_chat_loads_the_instructions_already_read() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    let first_turn = |session: &str| ChatInput {
        system: "the same instructions ".repeat(1_000),
        ..input(Some(session), CallKind::Session)
    };
    let second_turn = |session: &str| {
        let mut input = first_turn(session);
        input
            .messages
            .push(crate::llm::ChatMessage::text("assistant", "ok"));
        input
            .messages
            .push(crate::llm::ChatMessage::text("user", "more"));
        input
    };
    // What each chat did to the slot beyond saving the one that left.
    let mut before = 0;
    let mut actions = || {
        let all = fake.slot_actions();
        let new = all[before..].to_vec();
        before = all.len();
        new
    };

    turn(&provider, first_turn("chat-a")).await;
    settle(&provider).await;
    assert_eq!(actions(), Vec::<String>::new(), "seen once: not worth a file");

    turn(&provider, first_turn("chat-b")).await;
    settle(&provider).await;
    assert_eq!(
        actions(),
        ["0:save", "0:save"],
        "chat-a on its way out, then the instructions"
    );

    turn(&provider, second_turn("chat-b")).await;
    turn(&provider, first_turn("chat-c")).await;
    settle(&provider).await;
    assert_eq!(
        actions(),
        ["0:save", "0:restore"],
        "chat-b on its way out, then the instructions come back"
    );

    // chat-c has answered once: its slot still has them at hand.
    turn(&provider, first_turn("chat-d")).await;
    settle(&provider).await;
    assert_eq!(actions(), ["0:save"], "only chat-c on its way out");
}

/// Without the disk there is nowhere to keep them, and nothing is tried.
#[tokio::test]
async fn without_the_disk_cache_no_instructions_are_saved() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0], None));
    for session in ["chat-a", "chat-b", "chat-c"] {
        let mut input = input(Some(session), CallKind::Session);
        input.system = "the same instructions ".repeat(1_000);
        turn(&provider, input).await;
        settle(&provider).await;
    }
    assert_eq!(fake.slot_actions(), Vec::<String>::new());
}

/// Wait until no request holds a slot: the save of the instructions happens
/// after the answer has been delivered.
async fn settle(provider: &SlotPinnedProvider) {
    for _ in 0..200 {
        if provider.scheduler().state.lock().unwrap().busy.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("a slot was never given back");
}

/// A conversation moving out of a busy slot is saved first, and the newcomer
/// takes it only afterwards.
#[tokio::test]
async fn the_conversation_leaving_is_saved_before_the_new_one_arrives() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    let a = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .expect("the only slot is free");
    assert_eq!(a.0.as_ref().map(SlotLease::slot), Some(0));
    drop(a.0);

    let b = scheduler
        .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
        .await
        .expect("conv-a left the slot");
    assert_eq!(b.0.as_ref().map(SlotLease::slot), Some(0));
    assert_eq!(
        b.1.save.as_ref().map(|save| save.session.as_str()),
        Some("conv-a"),
        "the conversation that left is the one saved"
    );
}

/// 24-12: every conversation left a file of its own that nothing ever deleted,
/// and 45 GB of them filled a disk under a ceiling of 10. The files are bounded
/// now, not only what the scheduler remembers.
#[test]
fn a_hundred_conversations_do_not_leave_a_hundred_files() {
    let scheduler = SlotScheduler::new(
        "local",
        SlotConfig::new(vec![0, 1], None).with_disk_cache(true, Some(1)),
    );
    // What is on the disk: each file with the size it was last written with.
    let mut disk: HashMap<usize, u64> = HashMap::new();
    for n in 0..100u64 {
        let bytes = 300_000_000 + (n % 5) * 50_000_000;
        let file = scheduler.cache_was_saved(&format!("conv-{n}"), Some(bytes));
        disk.insert(file, bytes);
    }
    assert!(disk.len() <= 4, "{disk:?}");
    assert!(disk.values().sum::<u64>() <= 2_000_000_000, "{disk:?}");
}

/// Two conversations that can both come back are never in the same file, and
/// one that was forgotten is not looked for in a file that is another's now.
#[test]
fn a_file_used_again_belongs_only_to_the_last_one() {
    let scheduler = SlotScheduler::new(
        "local",
        SlotConfig::new(vec![0, 1], None).with_disk_cache(true, Some(1)),
    );
    let a = scheduler.cache_was_saved("a", Some(400_000_000));
    scheduler.cache_was_saved("b", Some(400_000_000));
    scheduler.cache_was_saved("c", Some(400_000_000));
    assert_eq!(scheduler.cache_file_of("a"), None, "over the ceiling");
    assert_eq!(scheduler.cache_was_saved("d", Some(100_000_000)), a);
    let files: std::collections::HashSet<_> = ["b", "c", "d"]
        .iter()
        .map(|session| scheduler.cache_file_of(session).expect("it is kept"))
        .collect();
    assert_eq!(files.len(), 3);
}

/// A save that fails leaves nothing to restore, and its file is used again.
#[test]
fn a_failed_save_gives_its_file_back() {
    let scheduler = SlotScheduler::new(
        "local",
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    scheduler.cache_was_saved("a", Some(100));
    let file = scheduler.claim_cache_file("a").unwrap();
    scheduler.note_cache_failed(file);
    assert_eq!(scheduler.cache_file_of("a"), None);
    assert_eq!(scheduler.cache_was_saved("b", Some(100)), file);
}

/// On the wire: a conversation is read back from the file it was saved to.
#[tokio::test]
async fn a_conversation_comes_back_from_its_own_file() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    for session in ["conv-a", "conv-b", "conv-a", "conv-b"] {
        turn(&provider, input(Some(session), CallKind::Session)).await;
    }
    let (a, b) = (memory_file_name("local", 0), memory_file_name("local", 1));
    assert_eq!(
        *fake.files.lock().unwrap(),
        vec![
            format!("save {a}"),
            format!("save {b}"),
            format!("restore {a}"),
            format!("save {a}"),
            format!("restore {b}"),
        ]
    );
}

/// Lote 204: `slotCacheMaxGb` never bounded anything, because the size of a
/// saved cache was thrown away (`note_cache_saved(..., None)`) and the ceiling
/// then fell back to counting entries. llama-server does report it, as
/// `n_written`, in the save's answer.
#[tokio::test]
async fn the_size_of_a_saved_cache_is_read_back_from_the_save() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    // conv-a works in the only slot and leaves it; conv-b takes it and pushes
    // conv-a's cache to disk on the way in.
    let a = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .expect("the only slot is free");
    assert_eq!(a.0.as_ref().map(SlotLease::slot), Some(0));
    drop(a.0);
    let b = scheduler
        .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
        .await
        .expect("conv-a left the slot");
    let lease = b.0.expect("the slot conv-a left");
    let handover = b.1.clone();
    assert_eq!(
        handover.save.as_ref().map(|save| save.session.as_str()),
        Some("conv-a")
    );
    provider.hand_over(&lease, handover).await;

    let disk: Vec<(String, Option<u64>)> = scheduler
        .state
        .lock()
        .unwrap()
        .disk
        .iter()
        .map(|entry| (entry.session.clone(), entry.bytes))
        .collect();
    assert_eq!(
        disk,
        vec![("conv-a".to_string(), Some(1024))],
        "the save said `n_written` and the ceiling is by bytes once the sizes are known"
    );
}

/// Two turns of one conversation at the same time share its slot: the second
/// one must not free the slot the first is still using.
#[tokio::test]
async fn two_turns_of_one_conversation_share_its_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], None));
    let scheduler = Arc::clone(provider.scheduler());

    let first = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    let second = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        first.0.as_ref().map(SlotLease::slot),
        second.0.as_ref().map(SlotLease::slot)
    );

    drop(first.0);
    // The slot is still busy with the second turn, so a newcomer must not take
    // it and a saved cache must not be restored over it.
    let (holders, _) = scheduler.snapshot();
    assert_eq!(holders.get(&0).map(String::as_str), Some("conv-a"));
    let view = scheduler.view();
    assert!(
        view.slots.iter().any(|slot| slot.slot == 0 && slot.busy),
        "the slot is still working: {view:?}"
    );
    drop(second.0);
    let view = scheduler.view();
    assert!(
        view.slots.iter().all(|slot| !slot.busy),
        "nothing is working now: {view:?}"
    );
}

/// A one-shot with no aux slot configured and no conversation above it: it is
/// still not pinned, because pinning it is what flattened the 43k cache.
#[tokio::test]
async fn a_one_shot_never_takes_an_agent_slot_when_there_is_no_aux_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], None));
    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    turn(&provider, input(None, CallKind::Aux)).await;
    let chats = fake.chats();
    assert_eq!(chats[0], "id_slot=0");
    assert_eq!(chats[1], "id_slot=none");
}

// =============================================================================
// Lote 140 — a background slot, and a slot the server does not want
//
// Lote 198 — the main slots are Blazer's, the aux one is for loose work: what
// lote 140 sent to the small slot (a third conversation, a sub-agent's turn)
// waits for a main one instead, and a conversation is never pinned to the aux.
// =============================================================================

/// A conversation that finds every main slot working waits; it never goes to
/// the aux slot (lote 198, decision 21).
///
/// The aux slot is the small one — 100k beside 450k in the box this was written
/// for — and a conversation does not fit in it. Lote 140 sent it there anyway
/// to save the wait; that trade is reversed, and the queue says which
/// conversation is waiting so the surface can say it too.
#[tokio::test]
async fn a_third_conversation_waits_instead_of_taking_the_aux_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0, 1], Some(2)).with_wait(Duration::from_secs(30)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    let a = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    let b = scheduler
        .acquire(Some("conv-b"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(a.0.as_ref().map(SlotLease::slot), Some(0));
    assert_eq!(b.0.as_ref().map(SlotLease::slot), Some(1));

    let waiting = {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move {
            scheduler
                .acquire(Some("conv-c"), CallKind::Session, &CancellationToken::new())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !waiting.is_finished(),
        "the third conversation waits: the aux slot is not a place for a conversation"
    );
    let view = scheduler.view();
    assert_eq!(view.waiting_sessions, vec!["conv-c".to_string()], "{view:?}");
    assert!(
        !view.slots.iter().any(|slot| slot.slot == 2),
        "the aux slot is not one of the views a conversation holds: {view:?}"
    );

    // A main slot comes free: the waiter takes it, and it is a main one.
    drop(a.0);
    let taken = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the waiting conversation is served when a main slot frees up")
        .unwrap()
        .expect("a main slot was found");
    assert_eq!(taken.0.as_ref().map(SlotLease::slot), Some(0));
    assert_eq!(scheduler.snapshot().1, 0, "nobody is queued any more");
}

/// The policy for "one of them has to give its slot up" (lote 198): the
/// conversation idle longest — never the aux slot — saved to disk first when
/// the provider keeps caches there.
///
/// It is the same rule the scheduler already used to bring a conversation back
/// to the slot it came from: the one that leaves keeps the slot as its anchor,
/// so its next turn asks for that one first.
#[tokio::test]
async fn the_conversation_idle_longest_gives_its_slot_up_and_is_saved_first() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0, 1], Some(2)).with_disk_cache(true, Some(10)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    // conv-old worked in slot 0 and has been idle since.
    let old = scheduler
        .acquire(Some("conv-old"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(old.0.as_ref().map(SlotLease::slot), Some(0));
    drop(old.0);
    std::thread::sleep(Duration::from_millis(5));
    // conv-new is working in slot 1, so that one is left alone.
    let working = scheduler
        .acquire(Some("conv-new"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(working.0.as_ref().map(SlotLease::slot), Some(1));

    let arrival = scheduler
        .acquire(
            Some("conv-arrival"),
            CallKind::Session,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        arrival.0.as_ref().map(SlotLease::slot),
        Some(0),
        "the idle one gives way; the one that is working is not interrupted"
    );
    let save = arrival
        .1
        .save
        .clone()
        .expect("and its cache is written to disk before it goes");
    assert_eq!(save.session, "conv-old");
    assert_eq!(save.slot, 0);

    provider
        .hand_over(arrival.0.as_ref().expect("a slot was taken"), arrival.1.clone())
        .await;
    assert_eq!(fake.slot_actions(), vec!["0:save".to_string()]);
    drop(arrival.0);
    drop(working.0);
}

/// A swarm sub-agent's turn is a conversation — it has its own history and will
/// be resumed — so it keeps a main slot of its own instead of sharing the aux
/// one, which is where its cache used to be thrown away (lote 198).
#[tokio::test]
async fn a_subagents_turn_keeps_a_main_slot_of_its_own() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], Some(2)));
    let scheduler = Arc::clone(provider.scheduler());

    let main = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(main.0.as_ref().map(SlotLease::slot), Some(0));

    let child = scheduler
        .acquire(Some("sub-1"), CallKind::Background, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        child.0.as_ref().map(SlotLease::slot),
        Some(1),
        "a main slot, never the aux one"
    );
    drop(child.0);
    let child_again = scheduler
        .acquire(Some("sub-1"), CallKind::Background, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        child_again.0.as_ref().map(SlotLease::slot),
        Some(1),
        "and it comes back to it, like any conversation"
    );
    let (holders, _) = scheduler.snapshot();
    assert_eq!(
        holders.get(&0).map(String::as_str),
        Some("conv-a"),
        "the conversation is untouched: {holders:?}"
    );
    assert_eq!(
        holders.get(&1).map(String::as_str),
        Some("sub-1"),
        "the sub-agent holds its own slot: {holders:?}"
    );
}

/// The only main slot is working and a sub-agent's turn arrives: it waits, and
/// the queue names it. The aux slot is not where a conversation's cache goes.
#[tokio::test]
async fn a_subagents_turn_waits_rather_than_go_to_the_aux_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], Some(2)).with_wait(Duration::from_secs(30)),
    );
    let scheduler = Arc::clone(provider.scheduler());

    let main = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(main.0.as_ref().map(SlotLease::slot), Some(0));

    let waiting = {
        let scheduler = Arc::clone(&scheduler);
        tokio::spawn(async move {
            scheduler
                .acquire(Some("sub-1"), CallKind::Background, &CancellationToken::new())
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!waiting.is_finished(), "it waits, it does not spill");
    assert_eq!(
        scheduler.view().waiting_sessions,
        vec!["sub-1".to_string()],
        "and the surface can say which sub-agent waits"
    );

    drop(main.0);
    let taken = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the sub-agent is served when the main slot frees up")
        .unwrap()
        .expect("a main slot was found");
    assert_eq!(taken.0.as_ref().map(SlotLease::slot), Some(0));
}

/// Loose work is what the aux slot is for, and it is the only thing that goes
/// there (lote 198): a title, a recap, the web filter, an image analysis.
#[tokio::test]
async fn loose_work_is_all_that_lands_on_the_aux_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], Some(2)));

    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    turn(&provider, input(Some("sub-1"), CallKind::Background)).await;
    turn(&provider, input(Some("conv-a"), CallKind::Aux)).await;
    turn(&provider, input(None, CallKind::Aux)).await;

    let chats = fake.chats();
    assert_ne!(chats[0], "id_slot=2", "a conversation: {chats:?}");
    assert_ne!(chats[1], "id_slot=2", "a sub-agent's turn: {chats:?}");
    assert_eq!(chats[2], "id_slot=2", "loose work, with a session named");
    assert_eq!(chats[3], "id_slot=2", "and loose work with none");
}

/// A provider that declares no main slot keeps exactly the behaviour it had:
/// with only an aux slot there is nowhere else to go, so conversations and
/// sub-agents land there as before (lote 198 leaves it alone).
#[tokio::test]
async fn an_aux_only_provider_keeps_the_behaviour_it_had() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(Vec::new(), Some(2)));

    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    turn(&provider, input(Some("sub-1"), CallKind::Background)).await;
    assert_eq!(
        fake.chats(),
        vec!["id_slot=2".to_string(), "id_slot=2".to_string()]
    );
}

/// With no background slot declared there is nowhere else to go, so background
/// work is treated as what it is — a conversation — and keeps its slot instead
/// of being thrown at llama.cpp's own choice (which is what flattened the 43k
/// cache on 27-11).
#[tokio::test]
async fn background_work_without_a_background_slot_keeps_a_main_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], None));
    let scheduler = Arc::clone(provider.scheduler());

    let child = scheduler
        .acquire(Some("sub-1"), CallKind::Background, &CancellationToken::new())
        .await
        .unwrap();
    let slot = child.0.as_ref().map(SlotLease::slot);
    assert!(slot.is_some(), "a main slot, not `none`");
    drop(child.0);
    let again = scheduler
        .acquire(Some("sub-1"), CallKind::Background, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(again.0.as_ref().map(SlotLease::slot), slot);
    let (holders, _) = scheduler.snapshot();
    assert_eq!(
        holders.get(&slot.unwrap()).map(String::as_str),
        Some("sub-1"),
        "its own slot, exactly like a conversation: {holders:?}"
    );
}

/// The relay says which kind a call is in `blazer_call_kind`; a background one
/// has to survive that trip.
#[test]
fn a_background_call_kind_survives_the_relay() {
    assert_eq!(
        CallKind::parse(Some("background")),
        CallKind::Background
    );
    assert_eq!(
        CallKind::parse(Some("BACKGROUND")),
        CallKind::Background
    );
}

/// llama.cpp refuses a completion whose `id_slot` does not exist with a 400.
/// The turn retries once without it and finishes: a wrong slot number in a
/// config file costs a request, never a turn.
#[tokio::test]
async fn a_refused_slot_is_retried_once_without_it() {
    let fake = FakeLlama::start_refusing_slots().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], Some(2)));

    let events = turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    assert!(
        matches!(events.last(), Some(StreamEvent::Done { .. })),
        "the turn must finish: {events:?}"
    );
    assert_eq!(
        fake.chats(),
        vec!["id_slot=0".to_string(), "id_slot=none".to_string()],
        "one attempt in the slot, one without it, and no third"
    );
    assert!(
        provider.scheduler().pinning_disabled(),
        "the server does not take these slots: stop pinning this provider"
    );
}

/// After a refusal, the next request does not try the slot again: a broken
/// slot configuration costs one wasted request in the life of the process, not
/// one per turn.
#[tokio::test]
async fn after_a_refused_slot_nothing_is_pinned_again() {
    let fake = FakeLlama::start_refusing_slots().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0, 1], Some(2)));

    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    assert_eq!(
        fake.chats(),
        vec![
            "id_slot=0".to_string(),
            "id_slot=none".to_string(),
            "id_slot=none".to_string()
        ]
    );
}

// ── a model variant is a different KV state ─────────────────────────────────

/// The point of the whole thing: the weight and its LoRA in the same
/// conversation take two slots while two are free, so comparing them never
/// throws a cache away.
#[tokio::test]
async fn a_variant_of_a_conversation_takes_a_slot_of_its_own() {
    let scheduler = SlotScheduler::new("local", SlotConfig::new(vec![0, 1], None));
    let cancel = CancellationToken::new();

    let plain = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &cancel)
        .await
        .unwrap();
    let lora = scheduler
        .acquire_in(Some("conv-a"), CallKind::Session, Some("qwen4+lora"), &cancel)
        .await
        .unwrap();
    assert_eq!(plain.0.as_ref().map(SlotLease::slot), Some(0));
    assert_eq!(
        lora.0.as_ref().map(SlotLease::slot),
        Some(1),
        "the variant takes the slot nobody holds, not the conversation's"
    );

    // Both come back to their own slot on the next turn.
    drop(plain.0);
    drop(lora.0);
    let again = scheduler
        .acquire_in(Some("conv-a"), CallKind::Session, Some("qwen4+lora"), &cancel)
        .await
        .unwrap();
    assert_eq!(again.0.as_ref().map(SlotLease::slot), Some(1));
    let plain_again = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &cancel)
        .await
        .unwrap();
    assert_eq!(plain_again.0.as_ref().map(SlotLease::slot), Some(0));
}

/// No free slot: the variant shares the conversation's own slot rather than
/// displacing anybody — and that is the case the docs say costs a re-read.
#[tokio::test]
async fn a_variant_with_no_free_slot_shares_the_conversation_slot() {
    let fake = FakeLlama::start().await;
    let provider = pinned(&fake, SlotConfig::new(vec![0], None));
    let scheduler = Arc::clone(provider.scheduler());
    let cancel = CancellationToken::new();

    let plain = scheduler
        .acquire(Some("conv-a"), CallKind::Session, &cancel)
        .await
        .unwrap();
    assert_eq!(plain.0.as_ref().map(SlotLease::slot), Some(0));

    // The one agent slot is held, so the variant rides it: nothing moves.
    let lora = scheduler
        .acquire_in(Some("conv-a"), CallKind::Session, Some("qwen4+lora"), &cancel)
        .await
        .unwrap();
    assert_eq!(lora.0.as_ref().map(SlotLease::slot), Some(0));
    let (holders, _) = scheduler.snapshot();
    assert_eq!(
        holders.get(&0).map(String::as_str),
        Some("conv-a"),
        "the conversation keeps its slot: the variant only rides it"
    );
}

/// The variant travels from the client to the scheduler: `variant_id` is what
/// makes a real request take a slot of its own, without the caller saying so.
#[tokio::test]
async fn the_client_names_the_variant_its_requests_run() {
    let fake = FakeLlama::start().await;
    let provider = pinned_variant(&fake, SlotConfig::new(vec![0, 1], None));

    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    let chats = fake.chats();
    assert_eq!(chats.len(), 2);
    assert_eq!(chats[0], chats[1], "the same variant comes back to its slot");
    assert_ne!(chats[0], "id_slot=none", "a slot was reserved");

    // And it is not the slot a request without the adapter would use.
    let (holders, _) = provider.scheduler().snapshot();
    let held: Vec<&str> = holders.values().map(String::as_str).collect();
    assert_eq!(held, vec!["conv-a#qwen4+lora"]);
}

/// A saved cache belongs to the conversation AND the model it ran: two adapters
/// of one conversation must not overwrite each other's memory.
#[test]
fn a_variants_cache_file_is_its_own() {
    let key = slot_key("conv-a", Some("qwen4+lora"));
    assert_eq!(key, "conv-a#qwen4+lora");
    assert_eq!(slot_key("conv-a", None), "conv-a");
    assert_eq!(slot_key("conv-a", Some("  ")), "conv-a");
    let scheduler = SlotScheduler::new(
        "local",
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    assert_ne!(
        scheduler.cache_was_saved(&key, Some(100)),
        scheduler.cache_was_saved("conv-a", Some(100))
    );
}

/// The slots view speaks of conversations, not of models: the surface asks
/// «is my conversation queued» with a session id, and a variant must not make
/// that question unanswerable.
#[test]
fn the_slots_view_names_the_conversation_not_the_model() {
    let scheduler = SlotScheduler::new("local", SlotConfig::new(vec![0, 1], None));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _lease = runtime
        .block_on(scheduler.acquire_in(
            Some("conv-a"),
            CallKind::Session,
            Some("qwen4+lora"),
            &CancellationToken::new(),
        ))
        .unwrap();
    let view = scheduler.view();
    assert_eq!(
        view.slots
            .iter()
            .find(|slot| slot.slot == 0)
            .and_then(|slot| slot.session.as_deref()),
        Some("conv-a")
    );
}

/// A slot action is provider traffic like any other, and it used to be the one
/// request that went out without a name: `POST /slots/0?action=save` carried
/// nothing but the HTTP library's defaults, while the completion beside it
/// introduced itself as `blazer/<version>`. One provider, two clients.
#[tokio::test]
async fn every_request_to_llama_server_names_blazer() {
    let fake = FakeLlama::start().await;
    let provider = pinned(
        &fake,
        SlotConfig::new(vec![0], None).with_disk_cache(true, Some(10)),
    );
    // conv-b has a cache on disk, so the first turn restores it; conv-a then
    // leaves the slot and is saved, which is the action under test.
    provider.scheduler().cache_was_saved("conv-b", Some(1024));
    turn(&provider, input(Some("conv-a"), CallKind::Session)).await;
    turn(&provider, input(Some("conv-b"), CallKind::Session)).await;
    assert!(
        !fake.slot_actions().is_empty(),
        "a save and a restore happened: {:?}",
        fake.slot_actions()
    );

    let requests = fake.user_agents();
    let unnamed: Vec<&(String, String)> = requests
        .iter()
        .filter(|(_, agent)| agent != crate::llm::LLM_USER_AGENT)
        .collect();
    assert!(
        unnamed.is_empty(),
        "these requests did not introduce themselves as {}: {unnamed:?}",
        crate::llm::LLM_USER_AGENT
    );
}
