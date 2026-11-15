pub(crate) use blazer_client::swarm_wake::TargetedWakeQueue;
use blazer_core::{AgentEventEnvelope, AgentSessionId, WakePolicy};
use chrono::Utc;
use std::collections::HashSet;

#[cfg(test)]
use blazer_core::MailboxWake;

use super::*;

impl App {
    /// Resolve either the TUI panel key or the canonical persisted Agent id to
    /// the panel key. Mailboxes and core always speak the latter.
    pub(crate) fn session_key_for_runtime_id(&self, session_id: &str) -> Option<String> {
        if self.sessions.contains_key(session_id) {
            return Some(session_id.to_string());
        }
        self.sessions.iter().find_map(|(key, state)| {
            state
                .session
                .as_ref()
                .is_some_and(|session| session.id == session_id)
                .then(|| key.clone())
        })
    }

    pub(crate) fn canonical_session_id_for_key(&self, key: &str) -> Option<AgentSessionId> {
        let state = self.sessions.get(key)?;
        state
            .session
            .as_ref()
            .map(|session| session.id.as_str())
            .unwrap_or(state.id.as_str())
            .parse()
            .ok()
    }

    pub(crate) fn attach_mailbox_hub(&mut self, hub: std::sync::Arc<blazer_core::MailboxHub>) {
        self.mailbox_hub = Some(hub.clone());
        let sessions = self
            .sessions
            .keys()
            .filter_map(|key| self.canonical_session_id_for_key(key))
            .collect::<Vec<_>>();
        for session_id in sessions {
            let _ = hub.recover_pending(&session_id);
            if hub.has_wakeable_pending(&session_id).unwrap_or(false) {
                self.targeted_wakes.schedule_session(session_id);
            }
        }
    }

    pub(crate) fn handle_mailbox_signal(&mut self, signal: blazer_core::WakeSignal) {
        match signal {
            blazer_core::WakeSignal::Wake(wake) => {
                self.targeted_wakes.schedule(wake);
            }
            blazer_core::WakeSignal::Resync { .. } => {
                let Some(hub) = self.mailbox_hub.clone() else {
                    return;
                };
                let sessions = self
                    .sessions
                    .keys()
                    .filter_map(|key| self.canonical_session_id_for_key(key))
                    .collect::<Vec<_>>();
                for session_id in sessions {
                    if hub.has_wakeable_pending(&session_id).unwrap_or(false) {
                        self.targeted_wakes.schedule_session(session_id);
                    }
                }
            }
            blazer_core::WakeSignal::Closed => {}
        }
    }

    pub(crate) fn schedule_mailbox_follow_up(&mut self, session_key: &str) {
        let pending_hint = self
            .sessions
            .get(session_key)
            .is_some_and(|state| state.mailbox_wake_pending);
        let Some(session_id) = self.canonical_session_id_for_key(session_key) else {
            return;
        };
        let pending_durable = self
            .mailbox_hub
            .as_ref()
            .is_some_and(|hub| hub.has_wakeable_pending(&session_id).unwrap_or(false));
        if pending_durable || (pending_hint && self.mailbox_hub.is_none()) {
            self.targeted_wakes.schedule_session(session_id);
        }
        if let Some(state) = self.sessions.get_mut(session_key) {
            state.mailbox_wake_pending = false;
        }
    }

    pub(crate) async fn process_next_targeted_wake(&mut self) {
        let Some(target_session_id) = self.targeted_wakes.pop() else {
            return;
        };
        let Some(session_key) = self.session_key_for_runtime_id(target_session_id.as_str()) else {
            tracing::warn!(
                target: "swarm_wake",
                session_id = %target_session_id,
                "targeted wake has no hosted TUI session"
            );
            return;
        };
        let busy = self.sessions.get(&session_key).is_some_and(|state| {
            state.is_agent_running || state.sub_agent_turn_active || state.agent_host_tx.is_some()
        });
        if busy {
            if let Some(state) = self.sessions.get_mut(&session_key) {
                state.mailbox_wake_pending = true;
            }
            return;
        }
        if self.mailbox_hub.as_ref().is_some_and(|hub| {
            !hub.has_wakeable_pending(&target_session_id)
                .unwrap_or(false)
        }) {
            // Duplicated or stale: the event was already consumed. Or not saved
            // yet, in which case the hint sent when it lands wakes this session.
            return;
        }

        let is_subagent = self
            .sessions
            .get(&session_key)
            .is_some_and(|state| state.is_subagent);
        if is_subagent {
            let parent_key = self
                .sessions
                .get(&session_key)
                .and_then(|state| state.parent_session_id.clone());
            let Some(parent_id) = parent_key
                .as_deref()
                .and_then(|key| self.canonical_session_id_for_key(key))
            else {
                return;
            };
            let registry = blazer_core::swarm_registry::registry_for_session(parent_id.as_str());
            let Some(host_tx) = registry.get_host_tx(target_session_id.as_str()) else {
                // A persisted but unowned member needs the explicit attach/
                // takeover flow; the TUI must not create a duplicate writer.
                return;
            };
            if host_tx.send(blazer_core::HostMessage::MailboxWake).is_ok() {
                if let Some(state) = self.sessions.get_mut(&session_key) {
                    state.mailbox_wake_pending = false;
                }
            }
            return;
        }

        let previous_focus = self.active_session_id.clone();
        self.active_session_id = Some(session_key.clone());
        self.handle_submit_kind(super::SubmitKind::InternalMailbox)
            .await;
        self.active_session_id = previous_focus;
    }

    /// Pause the active panel's selected swarm without closing its live
    /// handles. `None` means the focused panel is not swarm-owned; `Some(0)`
    /// means it is a swarm panel but no member currently has work in flight.
    pub(crate) fn pause_selected_swarm(&mut self) -> Option<usize> {
        let active_key = self.active_session_id.clone()?;
        let active_state = self.sessions.get(&active_key)?;
        let coordinator_key = self
            .swarm_coordinator_id
            .as_deref()
            .and_then(|id| self.session_key_for_runtime_id(id));
        let owner_key = if active_state.is_subagent {
            active_state.parent_session_id.clone()?
        } else if coordinator_key.as_deref() == Some(active_key.as_str()) {
            active_key.clone()
        } else {
            return None;
        };
        let owner_id = self.canonical_session_id_for_key(&owner_key)?;
        let registry = blazer_core::swarm_registry::registry_for_session(owner_id.as_str());
        let store = self
            .mailbox_hub
            .as_ref()
            .and_then(|hub| blazer_core::SwarmStore::new(hub.runtime_root()).ok());
        let active_member_id = active_state
            .is_subagent
            .then(|| self.canonical_session_id_for_key(&active_key))
            .flatten();
        let selected_swarm = active_member_id
            .as_ref()
            .and_then(|member_id| {
                store
                    .as_ref()
                    .and_then(|store| store.get_member(member_id).ok().flatten())
                    .and_then(|member| member.swarm_id)
            })
            .or_else(|| {
                store.as_ref().and_then(|store| {
                    store
                        .list_swarms(
                            blazer_core::SwarmScope::CurrentSession(owner_id.clone()),
                            &blazer_core::SwarmFilter::default(),
                        )
                        .ok()?
                        .records()
                        .iter()
                        .filter(|swarm| swarm.status == blazer_core::SwarmStatus::Active)
                        .max_by_key(|swarm| swarm.updated_at)
                        .map(|swarm| swarm.swarm_id.clone())
                })
            });
        let selected_members = selected_swarm.as_ref().and_then(|swarm_id| {
            store.as_ref().and_then(|store| {
                store.members_for_swarm(swarm_id).ok().map(|listing| {
                    listing
                        .records()
                        .iter()
                        .map(|member| member.session_id.clone())
                        .collect::<HashSet<_>>()
                })
            })
        });
        let reason = blazer_core::AgentStopReason {
            code: blazer_core::AgentStopCode::UserPause,
            detail: Some("double Esc in the local TUI".into()),
            requested_by: blazer_core::AgentEndpoint {
                kind: blazer_core::EndpointKind::User,
                session_id: None,
                display_name: Some("user".into()),
                role: None,
            },
        };
        let handles = registry
            .list()
            .into_iter()
            .filter(|member| member.is_swarm)
            .filter(|member| {
                matches!(
                    member.status,
                    blazer_core::swarm_registry::MemberStatus::Spawning
                        | blazer_core::swarm_registry::MemberStatus::Running
                )
            })
            .filter(|member| {
                selected_members.as_ref().is_none_or(|selected| {
                    member
                        .session_id
                        .parse::<AgentSessionId>()
                        .ok()
                        .is_some_and(|id| selected.contains(&id))
                })
            })
            .collect::<Vec<_>>();
        let mut paused = Vec::new();
        for member in handles {
            let Ok(member_id) = member.session_id.parse::<AgentSessionId>() else {
                continue;
            };
            let persisted = if let Some(store) = &store {
                match store.transition_member(
                    &member_id,
                    blazer_core::AgentLifecycleStatus::Paused,
                    reason.detail.clone(),
                ) {
                    Ok(_) => true,
                    Err(error) => {
                        tracing::warn!(
                            target: "blazer::swarm",
                            session_id = %member_id,
                            %error,
                            "TUI pause could not persist the lifecycle transition"
                        );
                        false
                    }
                }
            } else {
                true
            };
            if !persisted {
                continue;
            }
            let Some(host_tx) = member.host_tx else {
                if let Some(store) = &store {
                    let _ = store.transition_member(
                        &member_id,
                        blazer_core::AgentLifecycleStatus::Running,
                        Some("pause delivery failed: member has no host channel".into()),
                    );
                }
                continue;
            };
            if host_tx
                .send(blazer_core::HostMessage::Pause {
                    reason: reason.clone(),
                })
                .is_err()
            {
                if let Some(store) = &store {
                    let _ = store.transition_member(
                        &member_id,
                        blazer_core::AgentLifecycleStatus::Running,
                        Some("pause delivery failed: member host channel closed".into()),
                    );
                }
                continue;
            }
            registry.set_status(
                &member.session_id,
                blazer_core::swarm_registry::MemberStatus::Paused,
            );
            let now = Utc::now();
            paused.push((
                member.session_id,
                AgentEventEnvelope {
                    version: 1,
                    event_id: blazer_core::AgentEventId::new(),
                    swarm_id: selected_swarm.clone(),
                    from: reason.requested_by.clone(),
                    to_session_id: member_id,
                    kind: blazer_core::AgentEventKind::PauseRequested,
                    body: "The user paused this member's current turn.".into(),
                    description: Some("member lifecycle: paused".into()),
                    correlation_id: None,
                    reason: Some(reason.clone()),
                    wake_policy: WakePolicy::NeverWake,
                    created_at: now,
                    sequence: now.timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
                },
            ));
        }
        for (session_id, event) in &paused {
            self.handle_session_agent_message(
                session_id,
                blazer_core::AgentMessage::SwarmEvent {
                    event: event.clone(),
                    status: blazer_core::AgentLifecycleStatus::Paused,
                },
            );
        }
        Some(paused.len())
    }

    /// Route a panel message straight to the child and put an exact audit copy
    /// in its coordinator's mailbox. A false result leaves the caller's input
    /// intact: there is deliberately no lossy textual compatibility path.
    pub(crate) fn enqueue_direct_user_message(
        &mut self,
        child_key: &str,
        parent_key: &str,
        text: &str,
    ) -> bool {
        let Some(hub) = self.mailbox_hub.clone() else {
            return false;
        };
        let Some(child_id) = self.canonical_session_id_for_key(child_key) else {
            return false;
        };
        let Some(parent_id) = self.canonical_session_id_for_key(parent_key) else {
            return false;
        };
        let swarm_id = blazer_core::SwarmStore::new(hub.runtime_root())
            .ok()
            .and_then(|store| store.get_member(&child_id).ok().flatten())
            .and_then(|record| record.swarm_id);
        let correlation_id = uuid::Uuid::new_v4().to_string();
        let message_id = correlation_id.clone();
        let created_at = chrono::Utc::now();
        let base_sequence = created_at.timestamp_nanos_opt().unwrap_or(0).max(0) as u64;
        let sender = blazer_core::AgentEndpoint {
            kind: blazer_core::EndpointKind::User,
            session_id: None,
            display_name: Some("user".into()),
            role: None,
        };
        let direct = blazer_core::AgentEventEnvelope {
            version: 1,
            event_id: blazer_core::AgentEventId::new(),
            swarm_id: swarm_id.clone(),
            from: sender.clone(),
            to_session_id: child_id.clone(),
            kind: blazer_core::AgentEventKind::UserMessage,
            body: text.to_string(),
            description: Some("direct user message".into()),
            correlation_id: Some(correlation_id.clone()),
            reason: None,
            wake_policy: WakePolicy::IfIdleStartTurn,
            created_at,
            sequence: base_sequence,
        };
        let audit = blazer_core::AgentEventEnvelope {
            version: 1,
            event_id: blazer_core::AgentEventId::new(),
            swarm_id,
            from: sender,
            to_session_id: parent_id,
            kind: blazer_core::AgentEventKind::UserMessage,
            body: text.to_string(),
            description: Some(format!("user → member {child_id}")),
            correlation_id: Some(correlation_id),
            reason: None,
            // On record only: the child is the one who acts on it. Waking an
            // idle coordinator here spent a turn on work already under way
            // (review 14-11).
            wake_policy: WakePolicy::NeverWake,
            created_at,
            sequence: base_sequence.saturating_add(1),
        };
        if hub.send_event(&direct).is_err() || hub.send_event(&audit).is_err() {
            return false;
        }
        // Painted NOW: the message is the person's, and it exists the moment
        // it is sent. Waiting for the child to read it and for a `try_send`
        // to survive a full channel is how it used to vanish entirely.
        // The id is the correlation id, so the read notice can find it.
        if let Some(child) = self.sessions.get_mut(child_key) {
            child.messages.push(ChatMessage {
                id: message_id,
                role: MessageRole::User,
                content: text.to_string(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: created_at,
            });
        }
        self.pin_session_to_bottom_unless_reading(child_key);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_core::{
        AgentEndpoint, AgentEventEnvelope, AgentEventId, AgentEventKind, EndpointKind,
    };
    use chrono::Utc;
    use tempfile::TempDir;

    fn wake(target_session_id: AgentSessionId, wake_policy: WakePolicy) -> MailboxWake {
        MailboxWake {
            target_session_id,
            event_id: AgentEventId::new(),
            wake_policy,
        }
    }

    #[test]
    fn three_targets_keep_their_identity_and_fifo_order() {
        let mut queue = TargetedWakeQueue::default();
        let targets = [
            AgentSessionId::new(),
            AgentSessionId::new(),
            AgentSessionId::new(),
        ];
        for target in &targets {
            assert!(queue.schedule(wake(target.clone(), WakePolicy::IfIdleStartTurn)));
        }
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.pop(), Some(targets[0].clone()));
        assert_eq!(queue.pop(), Some(targets[1].clone()));
        assert_eq!(queue.pop(), Some(targets[2].clone()));
    }

    #[test]
    fn hints_coalesce_per_session_but_never_wake_membership_news() {
        let mut queue = TargetedWakeQueue::default();
        let target = AgentSessionId::new();
        assert!(queue.schedule(wake(target.clone(), WakePolicy::IfIdleStartTurn)));
        assert!(!queue.schedule(wake(target.clone(), WakePolicy::IfIdleStartTurn)));
        assert!(!queue.schedule(wake(AgentSessionId::new(), WakePolicy::NeverWake)));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop(), Some(target));
    }

    fn state_with_canonical_id(
        key: &str,
        session_id: &AgentSessionId,
    ) -> super::super::session_state::TuiSessionState {
        let mut state = super::super::session_state::TuiSessionState::new(key.to_string());
        let now = Utc::now().to_rfc3339();
        state.session = Some(blazer_core::SessionIndexEntry {
            id: session_id.to_string(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: now.clone(),
            last_updated: now,
        });
        state
    }

    fn event_to(target: &AgentSessionId, sequence: u64) -> AgentEventEnvelope {
        AgentEventEnvelope {
            version: 1,
            event_id: AgentEventId::new(),
            swarm_id: None,
            from: AgentEndpoint {
                kind: EndpointKind::Agent,
                session_id: Some(AgentSessionId::new()),
                display_name: Some("worker".into()),
                role: Some("execute".into()),
            },
            to_session_id: target.clone(),
            kind: AgentEventKind::Message,
            body: format!("event {sequence}"),
            description: None,
            correlation_id: None,
            reason: None,
            wake_policy: WakePolicy::IfIdleStartTurn,
            created_at: Utc::now(),
            sequence,
        }
    }

    #[test]
    fn direct_user_message_and_parent_audit_are_exact_and_correlated() {
        let root = TempDir::new().unwrap();
        let hub = blazer_core::MailboxHub::for_root(root.path()).unwrap();
        let parent_id = AgentSessionId::new();
        let child_id = AgentSessionId::new();
        let mut app = App::default();
        app.sessions.clear();
        app.sessions.insert(
            "parent-panel".into(),
            state_with_canonical_id("parent-panel", &parent_id),
        );
        let mut child = state_with_canonical_id("child-panel", &child_id);
        child.is_subagent = true;
        child.parent_session_id = Some("parent-panel".into());
        app.sessions.insert("child-panel".into(), child);
        app.attach_mailbox_hub(hub.clone());

        assert!(app.enqueue_direct_user_message(
            "child-panel",
            "parent-panel",
            "comprueba exactamente esto"
        ));

        // Painted at once, as the person's message and with its time — not
        // left invisible until (and only if) a `try_send` reaches the panel.
        let painted = app.sessions["child-panel"]
            .messages
            .last()
            .expect("the message must be visible immediately");
        assert!(matches!(painted.role, MessageRole::User));
        assert_eq!(painted.content, "comprueba exactamente esto");
        let painted_id = painted.id.clone();

        let direct = hub.claim_next(&child_id).unwrap().unwrap();
        assert_eq!(
            direct.event().correlation_id.as_deref(),
            Some(painted_id.as_str()),
            "the painted message carries the event's correlation id"
        );
        // When the child reads it, the panel is told; that must mark it
        // delivered, not paint a second copy.
        let before = app.sessions["child-panel"].messages.len();
        app.handle_session_agent_message(
            "child-panel",
            blazer_core::AgentMessage::SwarmEvent {
                event: direct.event().clone(),
                status: blazer_core::AgentLifecycleStatus::Running,
            },
        );
        assert_eq!(
            app.sessions["child-panel"].messages.len(),
            before,
            "the read notice must not duplicate the message"
        );

        // A user message that ARRIVES at a panel (typed in another surface)
        // is painted as its clean text, never as `[running]` plus XML.
        let mut foreign = event_to(&child_id, 99);
        foreign.kind = AgentEventKind::UserMessage;
        foreign.body = "escrito desde otra ventana".into();
        foreign.correlation_id = Some(uuid::Uuid::new_v4().to_string());
        app.handle_session_agent_message(
            "child-panel",
            blazer_core::AgentMessage::SwarmEvent {
                event: foreign,
                status: blazer_core::AgentLifecycleStatus::Running,
            },
        );
        let arrived = app.sessions["child-panel"].messages.last().unwrap();
        assert_eq!(arrived.content, "escrito desde otra ventana");
        assert!(!arrived.content.contains("<agent_event"));
        let audit = hub.claim_next(&parent_id).unwrap().unwrap();
        assert_eq!(direct.event().body, "comprueba exactamente esto");
        assert_eq!(audit.event().body, "comprueba exactamente esto");
        assert_eq!(direct.event().kind, AgentEventKind::UserMessage);
        assert_eq!(audit.event().kind, AgentEventKind::UserMessage);
        assert_eq!(direct.event().correlation_id, audit.event().correlation_id);
        assert_eq!(direct.event().to_session_id, child_id);
        assert_eq!(audit.event().to_session_id, parent_id);
        // The message is the child's to act on, so it wakes the child. The
        // parent's copy only has to be on record: waking an idle coordinator
        // for it spends a turn on work already being done, and it may answer
        // the person about a message that was not addressed to it.
        assert_eq!(direct.event().wake_policy, WakePolicy::IfIdleStartTurn);
        assert_eq!(audit.event().wake_policy, WakePolicy::NeverWake);
    }

    #[tokio::test]
    async fn unavailable_mailbox_keeps_child_input_without_promoting_the_session() {
        let parent_id = AgentSessionId::new();
        let child_id = AgentSessionId::new();
        let mut app = App::default();
        app.sessions.clear();
        app.sessions.insert(
            "parent-panel".into(),
            state_with_canonical_id("parent-panel", &parent_id),
        );
        let mut child = state_with_canonical_id("child-panel", &child_id);
        child.is_subagent = true;
        child.parent_session_id = Some("parent-panel".into());
        child.input = "do not lose this".into();
        app.sessions.insert("child-panel".into(), child);
        app.active_session_id = Some("child-panel".into());

        app.handle_submit().await;

        let child = &app.sessions["child-panel"];
        assert!(child.is_subagent);
        assert_eq!(child.input, "do not lose this");
        assert!(matches!(
            app.status,
            crate::tui::AppStatus::Error(ref message) if message.contains("kept for retry")
        ));
    }

    #[tokio::test]
    async fn tui_pause_interrupts_and_a_mailbox_wake_retasks_the_same_member() {
        let parent_id = AgentSessionId::new();
        let child_id = AgentSessionId::new();
        let registry = blazer_core::swarm_registry::registry_for_session(parent_id.as_str());
        let (inject_tx, _inject_rx) = tokio::sync::mpsc::unbounded_channel();
        let (host_tx, mut host_rx) = tokio::sync::mpsc::unbounded_channel();
        let lifetime = tokio_util::sync::CancellationToken::new();
        registry.insert(blazer_core::swarm_registry::MemberHandle::new_swarm(
            child_id.as_str(),
            "execute",
            "slow work",
            inject_tx,
            lifetime.clone(),
            Some(host_tx),
        ));

        let mut app = App::default();
        app.sessions.clear();
        app.sessions.insert(
            "parent-panel".into(),
            state_with_canonical_id("parent-panel", &parent_id),
        );
        let mut child = state_with_canonical_id("child-panel", &child_id);
        child.is_subagent = true;
        child.parent_session_id = Some("parent-panel".into());
        child.sub_agent_turn_active = true;
        app.sessions.insert("child-panel".into(), child);
        app.active_session_id = Some("parent-panel".into());
        app.swarm_coordinator_id = Some(parent_id.to_string());

        assert_eq!(app.pause_selected_swarm(), Some(1));
        assert!(matches!(
            host_rx.try_recv(),
            Ok(blazer_core::HostMessage::Pause { reason })
                if reason.code == blazer_core::AgentStopCode::UserPause
        ));
        assert_eq!(
            registry.status(child_id.as_str()),
            Some(blazer_core::swarm_registry::MemberStatus::Paused)
        );
        assert_eq!(
            app.sessions["child-panel"].swarm_lifecycle,
            Some(blazer_core::AgentLifecycleStatus::Paused)
        );
        assert!(!app.sessions["child-panel"].sub_agent_turn_active);
        assert!(
            !lifetime.is_cancelled(),
            "pause must preserve the live handle"
        );

        let root = TempDir::new().unwrap();
        let hub = blazer_core::MailboxHub::for_root(root.path()).unwrap();
        hub.send_event(&event_to(&child_id, 1)).unwrap();
        app.attach_mailbox_hub(hub);
        app.process_next_targeted_wake().await;
        assert!(matches!(
            host_rx.try_recv(),
            Ok(blazer_core::HostMessage::MailboxWake)
        ));
        assert_eq!(
            registry.status(child_id.as_str()),
            Some(blazer_core::swarm_registry::MemberStatus::Paused),
            "putting a wake in a channel does not prove the receiver started"
        );
        assert!(!app.sessions["child-panel"].sub_agent_turn_active);
        assert_eq!(
            app.sessions["child-panel"].swarm_lifecycle,
            Some(blazer_core::AgentLifecycleStatus::Paused),
            "the typed receiver-side lifecycle event owns the UI transition"
        );
        assert!(!lifetime.is_cancelled(), "re-task reuses the same lifetime");

        registry.close(child_id.as_str());
    }

    #[tokio::test]
    async fn busy_session_coalesces_two_events_and_rechecks_after_completion() {
        let root = TempDir::new().unwrap();
        let hub = blazer_core::MailboxHub::for_root(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut app = App::default();
        app.sessions.clear();
        let mut state = state_with_canonical_id("target-panel", &target);
        state.is_agent_running = true;
        app.sessions.insert("target-panel".into(), state);
        app.attach_mailbox_hub(hub.clone());
        let mut subscription = hub.subscribe();
        hub.send_event(&event_to(&target, 1)).unwrap();
        hub.send_event(&event_to(&target, 2)).unwrap();
        while let Some(signal) = subscription.try_next() {
            app.handle_mailbox_signal(signal);
        }
        assert_eq!(app.targeted_wakes.len(), 1, "hints coalesce, events do not");

        app.process_next_targeted_wake().await;
        assert!(app.sessions["target-panel"].mailbox_wake_pending);
        app.sessions
            .get_mut("target-panel")
            .unwrap()
            .is_agent_running = false;
        app.schedule_mailbox_follow_up("target-panel");
        assert_eq!(app.targeted_wakes.len(), 1);
        assert_eq!(hub.pending_for_session(&target).unwrap(), 2);
    }

    // Reported live 2026-09-12. The coordinator hung on a swarm_message, the
    // user pressed Esc expecting member messages to wake it back up, and from
    // then on NOTHING reached it: members sent at 20:56 and 20:58, the
    // coordinator sat idle at 20:59.
    //
    // Esc had its own hand-written copy of the turn teardown that cleared every
    // field except `is_agent_running`. The wake path reads that flag as "busy",
    // so every arriving message parked in `mailbox_wake_pending`, whose only
    // drains are this session's own turn events — and a cancelled turn emits
    // none. Permanently deaf.
    #[tokio::test]
    async fn a_cancelled_coordinator_still_wakes_for_its_members() {
        let root = TempDir::new().unwrap();
        let hub = blazer_core::MailboxHub::for_root(root.path()).unwrap();
        let target = AgentSessionId::new();
        let mut app = App::default();
        app.sessions.clear();
        let mut state = state_with_canonical_id("coordinator", &target);
        state.is_agent_running = true; // mid-turn, hung on a swarm_message
        app.sessions.insert("coordinator".into(), state);
        app.active_session_id = Some("coordinator".into());
        app.attach_mailbox_hub(hub.clone());

        // The user presses Esc.
        app.abandon_active_turn();
        assert!(
            !app.sessions["coordinator"].is_agent_running,
            "cancelling must leave the session idle, not merely look idle"
        );

        // A member reports in afterwards.
        let mut subscription = hub.subscribe();
        hub.send_event(&event_to(&target, 1)).unwrap();
        while let Some(signal) = subscription.try_next() {
            app.handle_mailbox_signal(signal);
        }
        app.process_next_targeted_wake().await;

        assert!(
            !app.sessions["coordinator"].mailbox_wake_pending,
            "the message must reach the coordinator, not park forever"
        );
    }

    #[test]
    fn attaching_after_restart_schedules_known_pending_mail() {
        let root = TempDir::new().unwrap();
        let hub = blazer_core::MailboxHub::for_root(root.path()).unwrap();
        let target = AgentSessionId::new();
        hub.send_event(&event_to(&target, 1)).unwrap();
        let mut app = App::default();
        app.sessions.clear();
        app.sessions.insert(
            "target-panel".into(),
            state_with_canonical_id("target-panel", &target),
        );

        app.attach_mailbox_hub(hub);

        assert_eq!(app.targeted_wakes.len(), 1);
        assert_eq!(app.targeted_wakes.pop(), Some(target));
    }
}
