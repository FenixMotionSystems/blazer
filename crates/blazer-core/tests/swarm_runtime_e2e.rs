use blazer_common::llm::{
    ChatInput, ChatMessage, LlmHealth, LlmProvider, NativeToolCall, StreamEvent, ToolMode,
};
use blazer_core::{
    AgentEndpoint, AgentEventEnvelope, AgentEventId, AgentEventKind, AgentLaunchSpec,
    AgentLifecycleStatus, AgentRuntimeProvenance, AgentSessionId, EndpointKind,
    LaunchGenerationConfig, LeaseAcquireResult, LeaseIdentity, MailboxHub, ManualClock,
    MemberRecord, PermissionMode, RuntimeValueSource, SwarmId, SwarmStore, WakePolicy,
    AGENT_LAUNCH_SPEC_SCHEMA_VERSION, MEMBER_RECORD_SCHEMA_VERSION,
};
use chrono::{Duration as ChronoDuration, Utc};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, Barrier, Notify};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Script {
    gate: Option<Arc<Notify>>,
    events: Vec<StreamEvent>,
}

struct ScriptedRecordingProvider {
    identity: String,
    calls: Mutex<Vec<ChatInput>>,
    scripts: Mutex<VecDeque<Script>>,
}

impl ScriptedRecordingProvider {
    fn new(identity: &str, scripts: Vec<Script>) -> Arc<Self> {
        Arc::new(Self {
            identity: identity.into(),
            calls: Mutex::new(Vec::new()),
            scripts: Mutex::new(scripts.into()),
        })
    }

    fn calls(&self) -> Vec<ChatInput> {
        self.calls.lock().unwrap().clone()
    }
}

impl LlmProvider for ScriptedRecordingProvider {
    fn health(&self) -> Pin<Box<dyn Future<Output = anyhow::Result<LlmHealth>> + Send + '_>> {
        Box::pin(async {
            Ok(LlmHealth {
                status: "ok".into(),
                slots_idle: None,
                slots_processing: None,
            })
        })
    }

    fn stream_completion(
        &self,
        input: ChatInput,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<StreamEvent> {
        self.calls.lock().unwrap().push(input);
        let script = self.scripts.lock().unwrap().pop_front().unwrap_or(Script {
            gate: None,
            events: vec![StreamEvent::Error {
                message: format!("{} has no script", self.identity),
            }],
        });
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(async move {
            if let Some(gate) = script.gate {
                tokio::select! {
                    _ = gate.notified() => {}
                    _ = cancel.cancelled() => return,
                }
            }
            for event in script.events {
                if cancel.is_cancelled() || tx.send(event).await.is_err() {
                    break;
                }
            }
        });
        rx
    }
}

fn done() -> StreamEvent {
    StreamEvent::Done {
        tokens_predicted: 1,
        tokens_evaluated: 1,
        duration_ms: 1,
        finish_reason: None,
    }
}

fn token_script(text: &str) -> Script {
    Script {
        gate: None,
        events: vec![
            StreamEvent::Token {
                content: text.into(),
            },
            done(),
        ],
    }
}

async fn run_provider(
    provider: Arc<ScriptedRecordingProvider>,
    input: ChatInput,
    cancel: CancellationToken,
) -> Result<(String, usize), String> {
    let mut rx = provider.stream_completion(input, cancel);
    let mut text = String::new();
    let mut tool_calls = 0;
    while let Some(event) = rx.recv().await {
        match event {
            StreamEvent::Token { content } => text.push_str(&content),
            StreamEvent::ToolCalls(calls) => tool_calls += calls.len(),
            // The replayable trace, not text: this harness measures what the
            // model said and how often it called a tool, and the trace is
            // neither.
            StreamEvent::Reasoning(_) => {}
            // Same: subscription windows are neither.
            StreamEvent::Usage(_) => {}
            // And neither is the cache split — this harness counts turns, not
            // money.
            StreamEvent::CacheUsage { .. } => {}
            // Nor the provider's own account of why a prefix was not reused.
            StreamEvent::CacheDiagnostics(_) => {}
            StreamEvent::ToolCallDelta { .. } => {}
            StreamEvent::Done { .. } => return Ok((text, tool_calls)),
            StreamEvent::Error { message } => return Err(message),
        }
    }
    Err("stream closed before a terminal event".into())
}

fn endpoint(session_id: &AgentSessionId, role: &str) -> AgentEndpoint {
    AgentEndpoint {
        kind: if role == "user" {
            EndpointKind::User
        } else {
            EndpointKind::Agent
        },
        session_id: Some(session_id.clone()),
        display_name: Some(role.into()),
        role: Some(role.into()),
    }
}

fn event(
    from: &AgentSessionId,
    role: &str,
    to: &AgentSessionId,
    kind: AgentEventKind,
    body: impl Into<String>,
    wake_policy: WakePolicy,
    sequence: u64,
) -> AgentEventEnvelope {
    AgentEventEnvelope {
        version: 1,
        event_id: AgentEventId::new(),
        swarm_id: None,
        from: endpoint(from, role),
        to_session_id: to.clone(),
        kind,
        body: body.into(),
        description: None,
        correlation_id: None,
        reason: None,
        wake_policy,
        created_at: Utc::now(),
        sequence,
    }
}

fn launch(provider: &str, model: &str, effort: &str, role: &str) -> AgentLaunchSpec {
    AgentLaunchSpec {
        schema_version: AGENT_LAUNCH_SPEC_SCHEMA_VERSION,
        builtin_role: role.into(),
        system_prompt: format!("{role} prompt"),
        system_prompt_version: "e2e-v1".into(),
        provider_id: provider.into(),
        provider_kind: "openai_compat".into(),
        api_format: "chat_completions".into(),
        endpoint_identity: provider.into(),
        model: model.into(),
        generation: LaunchGenerationConfig {
            reasoning_effort: Some(effort.into()),
            ..Default::default()
        },
        tool_mode: ToolMode::Native,
        context_window_tokens: 400_000,
        output_reserve_tokens: 128_000,
        permission_mode: PermissionMode::BypassPermissions,
        max_iterations: Some(500),
        provenance: AgentRuntimeProvenance {
            provider_id: RuntimeValueSource::NamedProfile,
            model: RuntimeValueSource::NamedProfile,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn member(
    id: &AgentSessionId,
    coordinator: &AgentSessionId,
    swarm: &SwarmId,
    launch: AgentLaunchSpec,
) -> MemberRecord {
    let now = Utc::now();
    MemberRecord {
        schema_version: MEMBER_RECORD_SCHEMA_VERSION,
        session_id: id.clone(),
        swarm_id: Some(swarm.clone()),
        original_swarm_id: Some(swarm.clone()),
        coordinator_session_id: Some(coordinator.clone()),
        original_coordinator_session_id: Some(coordinator.clone()),
        state: AgentLifecycleStatus::Running,
        objective: format!("work for {id}"),
        last_report: None,
        last_error: None,
        launch,
        created_at: now,
        last_active_at: now,
        resume_count: 0,
        transition_history: Vec::new(),
    }
}

fn claim_all(hub: &MailboxHub, session: &AgentSessionId) -> Vec<AgentEventEnvelope> {
    let mut events = Vec::new();
    while let Some(claim) = hub.claim_next(session).unwrap() {
        events.push(claim.event().clone());
        hub.ack(session, &claim).unwrap();
    }
    events
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sol_coordinates_luna_workers_and_mixed_providers_without_route_bleed() {
    let root = tempfile::TempDir::new().unwrap();
    let hub = Arc::new(MailboxHub::new(root.path()).unwrap());
    let store = Arc::new(SwarmStore::new(root.path()).unwrap());
    let coordinator = AgentSessionId::new();
    let swarm = store.create_swarm(&coordinator).unwrap().swarm_id;
    let delayed_gate = Arc::new(Notify::new());

    let routes = [
        (
            AgentSessionId::new(),
            "openai",
            "gpt-5.6-luna",
            "low",
            ScriptedRecordingProvider::new(
                "luna-low",
                vec![token_script("low report"), token_script("follow-up report")],
            ),
        ),
        (
            AgentSessionId::new(),
            "openai",
            "gpt-5.6-luna",
            "max",
            ScriptedRecordingProvider::new(
                "luna-max",
                vec![Script {
                    gate: None,
                    events: vec![
                        StreamEvent::ToolCalls(vec![NativeToolCall {
                            id: "tool-1".into(),
                            name: "read_file".into(),
                            arguments: serde_json::json!({"path": "Cargo.toml"}),
                        }]),
                        StreamEvent::Token {
                            content: "max report".into(),
                        },
                        done(),
                    ],
                }],
            ),
        ),
        (
            AgentSessionId::new(),
            "openai",
            "gpt-5.6-luna",
            "medium",
            ScriptedRecordingProvider::new(
                "luna-delayed",
                vec![Script {
                    gate: Some(Arc::clone(&delayed_gate)),
                    events: token_script("delayed report").events,
                }],
            ),
        ),
        (
            AgentSessionId::new(),
            "openrouter",
            "deepseek/deepseek-v3.2",
            "high",
            ScriptedRecordingProvider::new("deepseek", vec![token_script("deepseek report")]),
        ),
        (
            AgentSessionId::new(),
            "provider-b",
            "kimi-k2.7-code",
            "max",
            ScriptedRecordingProvider::new("kimi", vec![token_script("kimi report")]),
        ),
        (
            AgentSessionId::new(),
            "local",
            "qwen3-coder",
            "low",
            ScriptedRecordingProvider::new("local", vec![token_script("local report")]),
        ),
    ];

    for (id, provider, model, effort, _) in &routes {
        store
            .save_member(&member(
                id,
                &coordinator,
                &swarm,
                launch(provider, model, effort, "execute"),
            ))
            .unwrap();
    }

    let start = Arc::new(Barrier::new(routes.len() + 1));
    let (finished_tx, mut finished_rx) = mpsc::unbounded_channel();
    let mut tasks = Vec::new();
    for (sequence, (id, _, model, effort, provider)) in routes.iter().enumerate() {
        let hub = Arc::clone(&hub);
        let start = Arc::clone(&start);
        let provider = Arc::clone(provider);
        let id = id.clone();
        let coordinator = coordinator.clone();
        let model = (*model).to_string();
        let effort = (*effort).to_string();
        let finished_tx = finished_tx.clone();
        tasks.push(tokio::spawn(async move {
            start.wait().await;
            let (report, tool_calls) = run_provider(
                provider,
                ChatInput {
                    messages: vec![ChatMessage::text("user", format!("run {model}"))],
                    reasoning_effort: Some(effort),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
            hub.send_event(&event(
                &id,
                "execute",
                &coordinator,
                AgentEventKind::Completion,
                report,
                WakePolicy::IfIdleStartTurn,
                sequence as u64 + 1,
            ))
            .unwrap();
            finished_tx.send((id, tool_calls)).unwrap();
        }));
    }
    drop(finished_tx);
    start.wait().await;

    // Every ungated route must finish independently while the deliberately
    // slow Luna remains blocked. Receiving N-1 reports is the barrier; no
    // timing assumption or sleep is involved.
    let delayed_id = routes[2].0.clone();
    let mut tool_calls = 0;
    for _ in 0..routes.len() - 1 {
        let (id, calls) = finished_rx.recv().await.unwrap();
        assert_ne!(id, delayed_id);
        tool_calls += calls;
        store
            .transition_member(
                &id,
                AgentLifecycleStatus::Idle,
                Some("turn completed".into()),
            )
            .unwrap();
    }
    assert_eq!(
        hub.pending_for_session(&coordinator).unwrap(),
        routes.len() - 1
    );
    delayed_gate.notify_one();
    let (id, calls) = finished_rx.recv().await.unwrap();
    assert_eq!(id, delayed_id);
    tool_calls += calls;
    store
        .transition_member(
            &id,
            AgentLifecycleStatus::Idle,
            Some("turn completed".into()),
        )
        .unwrap();
    for task in tasks {
        task.await.unwrap();
    }

    let completions = claim_all(&hub, &coordinator);
    assert_eq!(completions.len(), routes.len());
    assert!(completions
        .iter()
        .all(|event| event.kind == AgentEventKind::Completion));
    assert_eq!(
        tool_calls, 1,
        "the scripted tool event traversed the harness"
    );

    // Follow up an idle Luna, then relay its result to a sibling which is also
    // already idle. Durable delivery does not depend on either live turn.
    let low = &routes[0];
    hub.send_event(&event(
        &coordinator,
        "coordinator",
        &low.0,
        AgentEventKind::Message,
        "follow up on the low report",
        WakePolicy::IfIdleStartTurn,
        20,
    ))
    .unwrap();
    let follow_up = claim_all(&hub, &low.0);
    assert_eq!(follow_up.len(), 1);
    store
        .transition_member(
            &low.0,
            AgentLifecycleStatus::Running,
            Some("follow-up".into()),
        )
        .unwrap();
    let (follow_report, _) = run_provider(
        Arc::clone(&low.4),
        ChatInput {
            messages: vec![ChatMessage::text("user", &follow_up[0].body)],
            reasoning_effort: Some("low".into()),
            ..Default::default()
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    store
        .transition_member(&low.0, AgentLifecycleStatus::Idle, None)
        .unwrap();

    let sibling = &routes[2].0;
    hub.send_event(&event(
        &low.0,
        "execute",
        sibling,
        AgentEventKind::Message,
        follow_report,
        WakePolicy::IfIdleStartTurn,
        21,
    ))
    .unwrap();
    let relayed = claim_all(&hub, sibling);
    assert_eq!(relayed.len(), 1);
    assert_eq!(relayed[0].from.session_id.as_ref(), Some(&low.0));

    let deepseek = &routes[3].0;
    let local = &routes[5].0;
    hub.send_event(&event(
        deepseek,
        "execute",
        local,
        AgentEventKind::Message,
        "late mixed-provider clarification",
        WakePolicy::IfIdleStartTurn,
        22,
    ))
    .unwrap();
    let late = claim_all(&hub, local);
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].from.session_id.as_ref(), Some(deepseek));

    for (id, provider_id, model, effort, provider) in &routes {
        let record = store.get_member(id).unwrap().unwrap();
        assert_eq!(record.launch.provider_id, *provider_id);
        assert_eq!(record.launch.model, *model);
        assert_eq!(
            record.launch.generation.reasoning_effort.as_deref(),
            Some(*effort)
        );
        let calls = provider.calls();
        assert!(!calls.is_empty());
        assert_eq!(calls[0].reasoning_effort.as_deref(), Some(*effort));
        store
            .transition_member(
                id,
                AgentLifecycleStatus::Closing,
                Some("graceful close".into()),
            )
            .unwrap();
        store
            .transition_member(id, AgentLifecycleStatus::Closed, None)
            .unwrap();
        assert_eq!(
            store.get_member(id).unwrap().unwrap().state,
            AgentLifecycleStatus::Closed
        );
    }
}

#[tokio::test]
async fn scripted_provider_records_input_and_propagates_failure() {
    let provider = ScriptedRecordingProvider::new(
        "failing-provider",
        vec![Script {
            gate: None,
            events: vec![StreamEvent::Error {
                message: "scripted failure".into(),
            }],
        }],
    );
    let input = ChatInput {
        messages: vec![ChatMessage::text("user", "fail deterministically")],
        reasoning_effort: Some("high".into()),
        ..Default::default()
    };

    assert_eq!(
        run_provider(
            Arc::clone(&provider),
            input.clone(),
            CancellationToken::new(),
        )
        .await,
        Err("scripted failure".into())
    );
    let calls = provider.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].reasoning_effort, input.reasoning_effort);
    assert_eq!(calls[0].messages.len(), input.messages.len());
}

#[test]
fn mailbox_crash_points_and_cross_session_lease_rescue_are_durable() {
    let root = tempfile::TempDir::new().unwrap();
    let target = AgentSessionId::new();
    let sender = AgentSessionId::new();
    let pending = event(
        &sender,
        "peer",
        &target,
        AgentEventKind::Message,
        "survive pending",
        WakePolicy::IfIdleStartTurn,
        1,
    );
    MailboxHub::new(root.path())
        .unwrap()
        .send_event(&pending)
        .unwrap();

    // Restart while pending.
    let restarted = MailboxHub::new(root.path()).unwrap();
    assert_eq!(restarted.pending_for_session(&target).unwrap(), 1);

    // Restart while processing: recovery returns the claim to pending.
    let processing = restarted.claim_next(&target).unwrap().unwrap();
    assert_eq!(processing.event().event_id, pending.event_id);
    drop(processing);
    let after_processing_crash = MailboxHub::new(root.path()).unwrap();
    assert_eq!(
        after_processing_crash
            .recover_pending(&target)
            .unwrap()
            .requeued,
        1
    );
    let recovered = after_processing_crash.claim_next(&target).unwrap().unwrap();
    after_processing_crash.ack(&target, &recovered).unwrap();

    // Restart after delivered: no replay, and the same event ID deduplicates.
    let after_ack = MailboxHub::new(root.path()).unwrap();
    assert_eq!(after_ack.pending_for_session(&target).unwrap(), 0);
    assert!(matches!(
        after_ack.send_event(&pending).unwrap(),
        blazer_core::SendOutcome::AlreadyQueued { .. }
    ));

    let clock = Arc::new(ManualClock::new(Utc::now()));
    let store = SwarmStore::with_clock_and_identity(
        root.path(),
        clock.clone(),
        LeaseIdentity::new("original-host", 101, "start-original"),
    )
    .unwrap();
    let first_coordinator = AgentSessionId::new();
    let rescuing_coordinator = AgentSessionId::new();
    let swarm = store.create_swarm(&first_coordinator).unwrap().swarm_id;
    store
        .save_member(&member(
            &target,
            &first_coordinator,
            &swarm,
            launch("openai", "gpt-5.6-luna", "max", "execute"),
        ))
        .unwrap();
    let acquired = store
        .acquire_lease(
            &target,
            &first_coordinator,
            &swarm,
            ChronoDuration::seconds(30),
        )
        .unwrap();
    let first_generation = match acquired {
        LeaseAcquireResult::Acquired(lease) => lease.generation,
        other => panic!("first owner did not acquire: {other:?}"),
    };
    assert!(matches!(
        store
            .acquire_lease(
                &target,
                &rescuing_coordinator,
                &swarm,
                ChronoDuration::seconds(30),
            )
            .unwrap(),
        LeaseAcquireResult::AlreadyOwned { .. }
    ));
    clock.advance(ChronoDuration::seconds(31));
    assert!(matches!(
        store
            .acquire_lease(
                &target,
                &rescuing_coordinator,
                &swarm,
                ChronoDuration::seconds(30),
            )
            .unwrap(),
        LeaseAcquireResult::StaleOwner { .. }
    ));
    let rescuing_store = SwarmStore::with_clock_and_identity(
        root.path(),
        clock,
        LeaseIdentity::new("rescue-host", 202, "start-rescue"),
    )
    .unwrap();
    let rescued = rescuing_store
        .takeover_lease(
            &target,
            &rescuing_coordinator,
            &swarm,
            ChronoDuration::seconds(30),
        )
        .unwrap();
    let rescued_generation = match rescued {
        LeaseAcquireResult::Acquired(lease) => lease.generation,
        other => panic!("stale takeover failed: {other:?}"),
    };
    assert!(rescued_generation > first_generation);
    assert!(matches!(
        rescuing_store
            .takeover_lease(
                &target,
                &AgentSessionId::new(),
                &swarm,
                ChronoDuration::seconds(30),
            )
            .unwrap(),
        LeaseAcquireResult::AlreadyOwned { .. }
    ));
    assert!(matches!(
        rescuing_store.release_lease(&target, rescued_generation),
        Ok(blazer_core::LeaseReleaseResult::Released)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_audit_ask_busy_messages_pause_retask_and_close_stay_distinct() {
    let root = tempfile::TempDir::new().unwrap();
    let hub = MailboxHub::new(root.path()).unwrap();
    let store = SwarmStore::new(root.path()).unwrap();
    let user = AgentSessionId::new();
    let coordinator = AgentSessionId::new();
    let child = AgentSessionId::new();
    let peer = AgentSessionId::new();
    let swarm = store.create_swarm(&coordinator).unwrap().swarm_id;
    store
        .save_member(&member(
            &child,
            &coordinator,
            &swarm,
            launch("openai", "gpt-5.6-luna", "max", "execute"),
        ))
        .unwrap();

    let direct = event(
        &user,
        "user",
        &child,
        AgentEventKind::UserMessage,
        "direct instruction",
        WakePolicy::IfIdleStartTurn,
        1,
    );
    let audit = event(
        &user,
        "user",
        &coordinator,
        AgentEventKind::UserMessage,
        format!("user wrote to child {}: direct instruction", child),
        WakePolicy::IfIdleStartTurn,
        2,
    );
    let mut audit = audit;
    audit.correlation_id = Some(direct.event_id.to_string());
    hub.send_event(&direct).unwrap();
    hub.send_event(&audit).unwrap();
    assert_eq!(claim_all(&hub, &child), vec![direct.clone()]);
    let audited = claim_all(&hub, &coordinator);
    assert_eq!(audited.len(), 1);
    assert!(audited[0].body.contains(child.as_str()));
    assert_eq!(audited[0].from.kind, EndpointKind::User);
    assert_eq!(
        audited[0].correlation_id.as_deref(),
        Some(direct.event_id.as_str())
    );

    let question = event(
        &child,
        "execute",
        &coordinator,
        AgentEventKind::CoordinatorQuestion,
        "which migration should I use?",
        WakePolicy::IfIdleStartTurn,
        3,
    );
    hub.send_event(&question).unwrap();
    assert_eq!(claim_all(&hub, &coordinator), vec![question]);
    let consult_user = event(
        &coordinator,
        "coordinator",
        &user,
        AgentEventKind::Message,
        "child asks which migration to use",
        WakePolicy::IfIdleStartTurn,
        4,
    );
    hub.send_event(&consult_user).unwrap();
    assert_eq!(claim_all(&hub, &user), vec![consult_user]);
    let user_answer = event(
        &user,
        "user",
        &coordinator,
        AgentEventKind::UserMessage,
        "use the durable migration",
        WakePolicy::IfIdleStartTurn,
        5,
    );
    hub.send_event(&user_answer).unwrap();
    assert_eq!(claim_all(&hub, &coordinator), vec![user_answer]);
    let reply = event(
        &coordinator,
        "coordinator",
        &child,
        AgentEventKind::CoordinatorReply,
        "use the durable migration",
        WakePolicy::IfIdleStartTurn,
        6,
    );
    hub.send_event(&reply).unwrap();

    // Busy delivery queues both messages and never mutates lifecycle state.
    for sequence in 7..=8 {
        hub.send_event(&event(
            &peer,
            "peer",
            &child,
            AgentEventKind::Message,
            format!("busy message {sequence}"),
            WakePolicy::IfIdleStartTurn,
            sequence,
        ))
        .unwrap();
    }
    assert_eq!(hub.pending_for_session(&child).unwrap(), 3);
    assert_eq!(
        store.get_member(&child).unwrap().unwrap().state,
        AgentLifecycleStatus::Running
    );
    let queued = claim_all(&hub, &child);
    assert_eq!(queued.len(), 3);
    assert_eq!(queued[0].kind, AgentEventKind::CoordinatorReply);

    store
        .transition_member(
            &child,
            AgentLifecycleStatus::Idle,
            Some("completion".into()),
        )
        .unwrap();
    store
        .transition_member(
            &child,
            AgentLifecycleStatus::Running,
            Some("follow-up".into()),
        )
        .unwrap();
    store
        .transition_member(
            &child,
            AgentLifecycleStatus::Paused,
            Some("user pause".into()),
        )
        .unwrap();
    store
        .transition_member(
            &child,
            AgentLifecycleStatus::Running,
            Some("re-task".into()),
        )
        .unwrap();

    // Immediate close while a provider is gated cancels it without producing a
    // synthetic completion.
    let gate = Arc::new(Notify::new());
    let provider = ScriptedRecordingProvider::new(
        "closing-worker",
        vec![Script {
            gate: Some(gate),
            events: token_script("must not finish").events,
        }],
    );
    let cancel = CancellationToken::new();
    let run = tokio::spawn(run_provider(
        provider,
        ChatInput {
            messages: vec![ChatMessage::text("user", "long generation")],
            ..Default::default()
        },
        cancel.clone(),
    ));
    cancel.cancel();
    store
        .transition_member(
            &child,
            AgentLifecycleStatus::Closing,
            Some("user close".into()),
        )
        .unwrap();
    store
        .transition_member(&child, AgentLifecycleStatus::Closed, None)
        .unwrap();
    assert!(run.await.unwrap().is_err());
    assert!(claim_all(&hub, &coordinator)
        .iter()
        .all(|event| event.kind != AgentEventKind::Completion));
    assert_eq!(
        store.get_member(&child).unwrap().unwrap().state,
        AgentLifecycleStatus::Closed
    );
}

#[test]
fn scheduling_races_repeat_without_cross_delivery() {
    for iteration in 0..50 {
        let root = tempfile::TempDir::new().unwrap();
        let hub = Arc::new(MailboxHub::new(root.path()).unwrap());
        let first = AgentSessionId::new();
        let second = AgentSessionId::new();
        let sender = AgentSessionId::new();
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let mut threads = Vec::new();
        for (sequence, target) in [(1, first.clone()), (2, second.clone())] {
            let hub = Arc::clone(&hub);
            let sender = sender.clone();
            let barrier = Arc::clone(&barrier);
            threads.push(std::thread::spawn(move || {
                barrier.wait();
                hub.send_event(&event(
                    &sender,
                    "peer",
                    &target,
                    AgentEventKind::Message,
                    format!("iteration {iteration} target {target}"),
                    WakePolicy::IfIdleStartTurn,
                    sequence,
                ))
                .unwrap();
            }));
        }
        barrier.wait();
        for thread in threads {
            thread.join().unwrap();
        }
        let first_events = claim_all(&hub, &first);
        let second_events = claim_all(&hub, &second);
        assert_eq!(first_events.len(), 1);
        assert_eq!(second_events.len(), 1);
        assert_eq!(first_events[0].to_session_id, first);
        assert_eq!(second_events[0].to_session_id, second);
    }
}
