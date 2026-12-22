//! The TUI's side of [`crate::server_link`]: an outage the person can see, a
//! turn that does not hang for an hour, and messages that wait instead of
//! vanishing.
//!
//! In server mode the relay is the only thing between this process and the
//! model, and a deploy replaces it. Three things went wrong together on 02-12
//! and none of them was the relay's fault:
//!
//! * the POST that was streaming when the server went away did not fail — behind
//!   a front it stops answering, and the stream limits behind the relay are an
//!   hour to the first byte, so the turn stayed "Generando…" indefinitely;
//! * while a turn is running, anything typed waits in `command_queue`, so not
//!   one request reached the server;
//! * nothing noticed that the server was back, so the only way out was closing
//!   the TUI.
//!
//! So: the watch says the server went away → the hung turn is cut with a line
//! saying why, which frees the queue → a message typed while it is still away
//! is held in the same queue with a notice saying when the next try is → the
//! watch says it is back → the cache of what the server keeps in memory is
//! asked again, and the queue goes out by itself.

use super::*;
use crate::server_link::{LinkEvent, ServerLink};

/// How much a sub-agent has shown so far: messages, streamed answer, streamed
/// reasoning and tool rows. Two equal readings mean nothing arrived between.
fn subagent_progress(s: &session_state::TuiSessionState) -> (usize, usize, usize, usize) {
    let stream = s.streaming_response.as_ref();
    (
        s.messages.len(),
        stream.map_or(0, |r| r.content.len()),
        stream.map_or(0, |r| r.thinking.len()),
        stream.map_or(0, |r| r.tool_results.len()),
    )
}

impl App {
    /// Start watching the server the first time a frame asks for it, restart
    /// the watch when the address changed, and stop it outside server mode —
    /// direct mode never talks to a server, so a server being down is none of
    /// its business.
    pub(super) fn ensure_server_link(&mut self) {
        let wanted = (self.resolved_connection_mode_snapshot() == "server")
            .then(|| self.resolved_server_url_snapshot())
            .filter(|url| !url.trim().is_empty());
        let Some(url) = wanted else {
            self.server_link = None;
            return;
        };
        if self
            .server_link
            .as_ref()
            .is_some_and(|link| link.url() == crate::server_link::probe_url(&url))
        {
            return;
        }
        self.server_link = Some(ServerLink::start(&url));
        self.server_hold_announced = false;
        self.server_outage_cost_something = false;
    }

    /// How long until the next try, when the server is restarting — `None`
    /// when it is answering, or when this process is not in server mode.
    pub(super) fn server_restart_wait(&self) -> Option<std::time::Duration> {
        self.server_link
            .as_ref()
            .filter(|_| self.resolved_connection_mode_snapshot() == "server")
            .and_then(|link| link.retry_in())
    }

    /// What happened since the last frame, applied. The bar reads the watch's
    /// state on its own; this is what the transcript has to say.
    pub(super) fn poll_server_link(&mut self) -> bool {
        self.ensure_server_link();
        let Some(link) = self.server_link.as_mut() else {
            return false;
        };
        let events: Vec<LinkEvent> = std::iter::from_fn(|| link.poll()).collect();
        events.into_iter().fold(false, |changed, event| {
            self.apply_link_event(event) || changed
        })
    }

    pub(super) fn apply_link_event(&mut self, event: LinkEvent) -> bool {
        match event {
            LinkEvent::Down { retry_in } => {
                self.subagents_at_outage = self
                    .sessions
                    .iter()
                    .filter(|(_, s)| s.is_subagent && sub_agent_panel_is_live(s))
                    .map(|(id, s)| (id.clone(), subagent_progress(s)))
                    .collect();
                // A turn that was talking to the relay when the server went
                // away is not coming back. Left alone it hangs on a socket that
                // will never answer (the stream limits behind the relay are an
                // hour to the first byte), and everything typed after it waits
                // in the queue behind a turn that will never end. Cutting it is
                // what lets the next message through.
                let hung = self.resolved_connection_mode_snapshot() == "server"
                    && matches!(self.status, AppStatus::Generating)
                    && self
                        .active_session()
                        .is_some_and(|session| session.is_agent_running);
                if !hung {
                    return false;
                }
                self.abandon_active_turn();
                // The turn is gone: when the server comes back, saying so is
                // the other half of this sentence.
                self.server_outage_cost_something = true;
                let secs = retry_in.as_secs().max(1).to_string();
                self.push_system_message(
                    i18n::t(&self.lang, "server-turn-cut", &[("secs", &secs)]).to_string(),
                );
                true
            }
            LinkEvent::Up { down_for } => {
                self.server_hold_announced = false;
                // Encargo 270 (1): the server came back as a NEW process, so
                // every model stream that was in flight through the relay died
                // with the old one. A stream behind a front can hang forever
                // instead of erroring, so no turn-end event ever clears the
                // member's flags and its panel stayed «Razonando…» with the
                // counter running. Mark those members interrupted now; the
                // ones with local work in flight are genuinely alive and are
                // left alone.
                let marked = self.interrupt_subagents_orphaned_by_the_restart();
                let cost_something =
                    std::mem::take(&mut self.server_outage_cost_something) || marked > 0;
                // What lived only in the server's memory died with the process:
                // its provider list, the model it resolved for this session's
                // pair, its tool protocol, its llama-server slots. Ask again
                // instead of working from a cache that describes a process that
                // no longer exists.
                //
                // Encargo 270 (2): a plain GET answers with the new process's
                // snapshot so far — the per-model context windows it learned
                // from the providers' /models are gone until its own background
                // refresh re-learns them, and the bar fell back to the flat
                // figure, which is the DEFAULT model's window. So the refresh
                // re-reads the models of the providers this process's sessions
                // run on first; the answer carries the re-learned windows and
                // the bar is recomputed with the session's REAL model.
                self.refresh_server_state_after_restart();
                // Nothing lost, nothing to say: the bar already went back to
                // normal on its own.
                if !cost_something {
                    return false;
                }
                let secs = down_for.as_secs().max(1).to_string();
                self.push_system_message(
                    i18n::t(&self.lang, "server-back", &[("secs", &secs)]).to_string(),
                );
                true
            }
        }
    }

    /// Mark interrupted the sub-agents whose turn died with the old server
    /// process, and leave alone the ones that are genuinely alive
    /// (encargo 270, 1). Returns how many were marked.
    ///
    /// A member is marked only when nothing local is in flight for it: no tool
    /// running or waiting, no approval or question pending for the person.
    /// Those members' own events will clear them; touching them would cut work
    /// that is really still going on. A member left waiting on the model is
    /// different: its stream went through the relay and died with the old
    /// process, and behind a front it can hang forever without erroring, so no
    /// event ever comes — its panel would stay «Razonando…» with the counter
    /// running for hours.
    pub(super) fn interrupt_subagents_orphaned_by_the_restart(&mut self) -> usize {
        if self.resolved_connection_mode_snapshot() != "server" {
            return 0;
        }
        let notice = i18n::t_simple(&self.lang, "server-subagent-turn-cut").to_string();
        let now = std::time::Instant::now();
        let mut marked = 0;
        let at_outage = std::mem::take(&mut self.subagents_at_outage);
        let keys: Vec<String> = self.sessions.keys().cloned().collect();
        for key in keys {
            let orphaned = {
                let Some(s) = self.sessions.get(&key) else {
                    continue;
                };
                if !s.is_subagent || !sub_agent_panel_is_live(s) {
                    continue;
                }
                // Started after the server went away, or moved since: its call
                // was retried and is being answered. Cutting it would lose work
                // that is going on.
                if at_outage.get(&key) != Some(&subagent_progress(s)) {
                    continue;
                }
                let tool_in_flight = |tools: &[blazer_common::protocol::ToolExecution]| {
                    tools.iter().any(|tool| {
                        matches!(
                            tool.status,
                            blazer_common::protocol::ToolStatus::Running { .. }
                                | blazer_common::protocol::ToolStatus::Pending
                                | blazer_common::protocol::ToolStatus::AwaitingApproval
                        )
                    })
                };
                let local_work = s.messages.iter().any(|m| tool_in_flight(&m.tools))
                    || s.streaming_response
                        .as_ref()
                        .is_some_and(|stream| tool_in_flight(&stream.tool_results));
                !local_work && s.pending_approvals.is_empty() && s.pending_user_question.is_none()
            };
            if !orphaned {
                continue;
            }
            let Some(s) = self.sessions.get_mut(&key) else {
                continue;
            };
            // Stop the hung loop, the same way cutting the main turn does.
            if let Some(tx) = &s.agent_host_tx {
                let _ = tx.send(HostMessage::Cancel);
            }
            s.agent_host_tx = None;
            if let Some(f) = s.agent_run_active.take() {
                f.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            // Keep what the turn had produced, as the turn-end path does for a
            // session that is not in front.
            if let Some(stream) = s.streaming_response.take() {
                let has_visible_payload = !stream.content.trim().is_empty()
                    || stream.thinking.chars().any(|ch| !ch.is_whitespace())
                    || !stream.tool_results.is_empty();
                if has_visible_payload {
                    let id = uuid::Uuid::new_v4().to_string();
                    s.collapsed_thinking.insert(id.clone());
                    for tool in &stream.tool_results {
                        if !matches!(
                            tool.status,
                            blazer_common::protocol::ToolStatus::AwaitingApproval
                        ) {
                            s.collapsed_tools.insert(tool.id.clone());
                        }
                    }
                    s.messages.push(blazer_common::protocol::ChatMessage {
                        id,
                        role: blazer_common::MessageRole::Assistant,
                        content: stream.content,
                        thinking: if stream.thinking.is_empty() {
                            None
                        } else {
                            Some(stream.thinking)
                        },
                        tools: stream.tool_results,
                        attachments: vec![],
                        kind: None,
                        timestamp: chrono::Local::now().into(),
                    });
                }
            }
            s.active_tool_catalog.clear();
            s.tool_start_times.clear();
            s.is_agent_running = false;
            s.sub_agent_turn_active = false;
            s.current_tool_activity = None;
            // The counter freezes here instead of running forever.
            s.completed_at = Some(now);
            s.suppress_next_empty_stream_warning = true;
            // A cut turn is not a finished one: the member reads as failed,
            // the same mark an errored turn gets.
            s.agent_errored = true;
            s.swarm_lifecycle = Some(blazer_core::AgentLifecycleStatus::Failed);
            s.messages.push(blazer_common::protocol::ChatMessage {
                id: uuid::Uuid::new_v4().to_string(),
                role: blazer_common::MessageRole::System,
                content: notice.clone(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Local::now().into(),
            });
            marked += 1;
        }
        marked
    }

    /// Re-ask the server for its state after a restart, re-reading first the
    /// models of the providers this process's sessions run on (encargo 270, 2).
    ///
    /// The new process has not re-learned their per-model context windows yet
    /// — they live only in its memory and its startup refresh runs in the
    /// background — so a plain GET would leave the bar on the flat figure,
    /// which is the DEFAULT model's window, until that refresh got there. The
    /// refresh-models answer is a full snapshot carrying the re-learned
    /// windows; the run loop applies it like any other backend answer, which
    /// invalidates the cached window and the bar recomputes with the session's
    /// REAL model. How and when compaction fires is not touched.
    pub(super) fn refresh_server_state_after_restart(&mut self) {
        if self.resolved_connection_mode_snapshot() != "server" {
            let _ = self.refresh_server_backend_state();
            return;
        }
        let Some(tx) = self.backend_refresh_tx.clone() else {
            let _ = self.refresh_server_backend_state();
            return;
        };
        if self.refreshing_backend {
            return;
        }
        // The providers this process's sessions actually run on; the server's
        // active one when no session names one.
        let mut providers: Vec<String> = self
            .sessions
            .values()
            .filter_map(|s| s.provider_id.clone())
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect();
        providers.sort();
        providers.dedup();
        if providers.is_empty() {
            if let Some(state) = self.server_backend_state.as_ref() {
                let active = state.active_provider_id.trim().to_string();
                if !active.is_empty() {
                    providers.push(active);
                }
            }
        }
        if providers.is_empty() {
            let _ = self.refresh_server_backend_state();
            return;
        }
        self.refreshing_backend = true;
        let server_url = self.resolved_server_url_snapshot();
        tokio::spawn(async move {
            // One at a time: each answer is a full snapshot, and the last one
            // carries every refresh before it. A provider that does not answer
            // must not cost the others their refresh.
            let mut result: Option<Result<crate::tui::models::ServerBackendStateView, String>> =
                None;
            let mut any_ok = false;
            for provider_id in providers {
                match Self::refresh_server_backend_models(&server_url, &provider_id).await {
                    Ok(state) => {
                        any_ok = true;
                        result = Some(Ok(state));
                    }
                    Err(error) => {
                        if result.is_none() {
                            result = Some(Err(error));
                        }
                    }
                }
            }
            // A server too old for /api/backend/refresh-models, or one whose
            // providers all refused: fall back to the plain snapshot, exactly
            // as a reconnect did before, rather than keeping a cache that
            // describes the process that no longer exists.
            if !any_ok {
                result = Some(Self::fetch_server_backend_state_async(&server_url).await);
            }
            if let Some(result) = result {
                let _ = tx.send(result);
            }
        });
    }

    /// A turn that cannot go out because the server is restarting: it waits in
    /// the same queue a busy turn uses, and the person is told once, with the
    /// wait. `command_queue` is drained as soon as the status is `Ready`, which
    /// it stays, so the message leaves on its own the moment the server is
    /// back — never an error nobody can act on, never silence.
    pub(super) fn hold_turn_for_server_restart(
        &mut self,
        text: String,
        images: Vec<blazer_common::llm::ImageAttachment>,
        retry_in: std::time::Duration,
    ) {
        self.command_queue().push(
            QueuedCommand::UserTurn {
                text,
                images,
                citations: Vec::new(),
            },
            CommandPriority::Normal,
        );
        if self.server_hold_announced {
            return;
        }
        self.server_hold_announced = true;
        // A message that could not go out is something the outage took: when
        // the server is back, the person is told the queue is moving.
        self.server_outage_cost_something = true;
        let secs = retry_in.as_secs().max(1).to_string();
        self.push_system_message(
            i18n::t(&self.lang, "server-restarting-hold", &[("secs", &secs)]).to_string(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_link::LinkTiming;
    use std::time::Duration;

    const FAST: LinkTiming = LinkTiming {
        first_retry: Duration::from_millis(20),
        max_retry: Duration::from_millis(60),
        up_probe: Duration::from_millis(20),
        probe_timeout: Duration::from_millis(200),
        misses_before_down: 2,
    };

    fn server_mode_app() -> App {
        let mut app = App::default();
        // The texts are read back by the tests below, so the language is
        // pinned instead of depending on the machine's locale.
        app.lang = i18n::lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:1".into());
        app
    }

    /// A port nobody listens on: the watch reports `Down` on its own, with no
    /// mock standing between the test and the socket.
    async fn waiting_link() -> ServerLink {
        let link = ServerLink::start_with("http://127.0.0.1:1", FAST);
        tokio::time::timeout(Duration::from_secs(5), async {
            while link.retry_in().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the watch saw the dead address in time");
        link
    }

    fn transcript(app: &App) -> String {
        app.active_session()
            .map(|session| {
                session
                    .messages
                    .iter()
                    .map(|message| message.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }

    /// A message typed while the server is restarting is kept, not sent into a
    /// socket that is not there, and not dropped: it waits in the queue the
    /// loop drains, which is what makes it leave by itself once the server is
    /// back.
    #[tokio::test]
    async fn a_turn_typed_while_the_server_is_down_waits_in_the_queue() {
        let mut app = server_mode_app();
        app.status = AppStatus::Ready;
        app.server_link = Some(waiting_link().await);
        assert!(
            app.server_restart_wait().is_some(),
            "the server is not there"
        );

        app.hold_turn_for_server_restart("hola".into(), Vec::new(), Duration::from_secs(2));

        assert_eq!(app.command_queue().len(), 1, "the message is not lost");
        match app.command_queue().peek() {
            Some(QueuedCommand::UserTurn { text, .. }) => assert_eq!(text, "hola"),
            other => panic!("a typed message waits as a turn: {other:?}"),
        }
        assert!(
            matches!(app.status, AppStatus::Ready),
            "the status has to stay Ready or the queue never drains"
        );
        assert!(
            transcript(&app).contains("próximo intento"),
            "the person is told why it waits: {}",
            transcript(&app)
        );
    }

    /// Said once per outage: a queue of five messages must not print five
    /// identical notices.
    #[tokio::test]
    async fn the_wait_is_announced_once_per_outage() {
        let mut app = server_mode_app();
        app.server_link = Some(waiting_link().await);
        for text in ["uno", "dos", "tres"] {
            app.hold_turn_for_server_restart(text.into(), Vec::new(), Duration::from_secs(2));
        }
        assert_eq!(app.command_queue().len(), 3);
        let notices = transcript(&app).matches("próximo intento").count();
        assert_eq!(notices, 1, "{}", transcript(&app));
    }

    /// The queue keeps its order and stays put while the server is away: the
    /// drain must not pop a message just to hold it again, over and over, which
    /// would also shuffle everything queued behind it.
    #[tokio::test]
    async fn the_queue_does_not_rotate_while_the_server_is_down() {
        let mut app = server_mode_app();
        app.status = AppStatus::Ready;
        app.server_link = Some(waiting_link().await);
        for text in ["uno", "dos"] {
            app.hold_turn_for_server_restart(text.into(), Vec::new(), Duration::from_secs(2));
        }

        app.process_next_queued_command().await;

        assert_eq!(app.command_queue().len(), 2, "nothing was popped");
        match app.command_queue().peek() {
            Some(QueuedCommand::UserTurn { text, .. }) => {
                assert_eq!(text, "uno", "the first one is still first")
            }
            other => panic!("a typed message stays a turn: {other:?}"),
        }
    }

    /// The turn that was streaming when the deploy landed is cut, with a line
    /// saying why, so the status goes back to `Ready` and the queue drains. Left
    /// alone it hangs on a socket that never answers and nothing typed after it
    /// ever leaves.
    #[tokio::test]
    async fn a_turn_streaming_when_the_server_goes_is_cut_and_says_why() {
        let mut app = server_mode_app();
        app.server_link = Some(waiting_link().await);
        app.status = AppStatus::Generating;
        if let Some(session) = app.active_session_mut() {
            session.is_agent_running = true;
        }

        assert!(app.apply_link_event(LinkEvent::Down {
            retry_in: Duration::from_secs(2),
        }));

        assert_eq!(
            app.status,
            AppStatus::Ready,
            "the status has to fall back or the next message stays queued"
        );
        assert!(
            !app.active_session()
                .is_some_and(|session| session.is_agent_running),
            "the hung turn is gone"
        );
        assert!(
            transcript(&app).contains("se reinició"),
            "the transcript says what happened: {}",
            transcript(&app)
        );
    }

    /// Direct mode talks to its own provider: a server being down has nothing
    /// to do with it, so a turn must not be cut.
    #[tokio::test]
    async fn direct_mode_carries_on_when_the_server_goes() {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.status = AppStatus::Generating;
        if let Some(session) = app.active_session_mut() {
            session.is_agent_running = true;
        }
        assert!(!app.apply_link_event(LinkEvent::Down {
            retry_in: Duration::from_secs(2),
        }));
        assert_eq!(app.status, AppStatus::Generating);
        assert!(app.server_restart_wait().is_none());
    }

    /// 03-12: tres «El servidor ha vuelto tras 1 s / 5 s / 9 s» en pocos
    /// minutos. Una caída que no cortó ningún turno ni dejó nada esperando en la
    /// cola no le costó nada a nadie: al volver, no hay nada que anunciar.
    #[tokio::test]
    async fn an_outage_that_lost_nothing_says_nothing_when_the_server_returns() {
        let mut app = server_mode_app();
        app.status = AppStatus::Ready;
        app.server_link = Some(waiting_link().await);

        assert!(!app.apply_link_event(LinkEvent::Down {
            retry_in: Duration::from_secs(2),
        }));
        assert!(
            !app.apply_link_event(LinkEvent::Up {
                down_for: Duration::from_secs(1),
            }),
            "and nothing is announced when it comes back either"
        );

        assert!(
            !transcript(&app).contains("ha vuelto"),
            "a blip nobody felt is not news: {}",
            transcript(&app)
        );
    }

    /// Cuando sí se perdió un turno, el aviso de vuelta es la otra mitad de la
    /// frase que ya se dijo al cortarlo.
    #[tokio::test]
    async fn an_outage_that_cut_a_turn_says_when_the_server_is_back() {
        let mut app = server_mode_app();
        app.server_link = Some(waiting_link().await);
        app.status = AppStatus::Generating;
        if let Some(session) = app.active_session_mut() {
            session.is_agent_running = true;
        }

        assert!(app.apply_link_event(LinkEvent::Down {
            retry_in: Duration::from_secs(2),
        }));
        assert!(app.apply_link_event(LinkEvent::Up {
            down_for: Duration::from_secs(5),
        }));

        assert!(
            transcript(&app).contains("ha vuelto tras 5 s"),
            "{}",
            transcript(&app)
        );
    }

    /// Un mensaje que se quedó esperando en la cola también es algo perdido: el
    /// aviso de vuelta dice que ya puede salir.
    #[tokio::test]
    async fn a_message_held_through_the_outage_earns_the_notice() {
        let mut app = server_mode_app();
        app.status = AppStatus::Ready;
        app.server_link = Some(waiting_link().await);
        app.apply_link_event(LinkEvent::Down {
            retry_in: Duration::from_secs(2),
        });
        app.hold_turn_for_server_restart("hola".into(), Vec::new(), Duration::from_secs(2));

        app.apply_link_event(LinkEvent::Up {
            down_for: Duration::from_secs(9),
        });

        assert!(
            transcript(&app).contains("ha vuelto tras 9 s"),
            "{}",
            transcript(&app)
        );
    }

    /// The bar and the transcript speak both languages, and both carry the
    /// number of seconds the person is waiting.
    #[test]
    fn the_outage_texts_exist_in_both_languages() {
        for lang in [i18n::lang_es(), i18n::lang_en()] {
            for (key, need_secs) in [
                ("server-restarting-bar", true),
                ("server-restarting-hold", true),
                ("server-turn-cut", true),
                ("server-back", true),
                ("server-subagent-turn-cut", false),
            ] {
                let secs = "4";
                let text = i18n::t(&lang, key, &[("secs", &secs)]).to_string();
                assert!(
                    !text.contains("missing") && !text.trim().is_empty(),
                    "{key} in {lang}: {text}"
                );
                if need_secs {
                    assert!(text.contains(secs), "{key} in {lang}: {text}");
                }
            }
        }
    }

    fn subagent<'a>(
        app: &'a mut App,
        id: &str,
        parent: &str,
    ) -> &'a mut session_state::TuiSessionState {
        let mut s = session_state::TuiSessionState::new(id.to_string());
        s.is_subagent = true;
        s.parent_session_id = Some(parent.to_string());
        s.sub_agent_turn_active = true;
        s.is_agent_running = true;
        s.spawned_at = Some(std::time::Instant::now());
        app.sessions.insert(id.to_string(), s);
        app.sessions.get_mut(id).unwrap()
    }

    /// Encargo 270 (1): the server came back as a NEW process, so every model
    /// stream that was in flight through the relay died with the old one — and
    /// a stream behind a front can hang forever instead of erroring, so no
    /// turn-end event ever clears the member's flags. The member kept its
    /// panel live, «Razonando…» with the counter running. At reconnect those
    /// members are marked interrupted; the ones with local work in flight (a
    /// tool running, an approval or a question waiting for the person) are
    /// genuinely alive and are left alone.
    #[tokio::test]
    async fn reconnect_marks_the_orphaned_subagents_interrupted_and_spares_the_living() {
        let mut app = server_mode_app();
        let parent = app.active_session_id.clone().unwrap();

        // The orphan: live flags, nothing running locally, nobody to wait for.
        subagent(&mut app, "orphan", &parent);

        // Genuinely alive: a local tool running.
        {
            let s = subagent(&mut app, "working", &parent);
            s.messages.push(blazer_common::protocol::ChatMessage {
                id: "m1".to_string(),
                role: blazer_common::MessageRole::Assistant,
                content: String::new(),
                thinking: None,
                tools: vec![blazer_common::protocol::ToolExecution {
                    id: "t1".to_string(),
                    tool_name: "bash".to_string(),
                    args: serde_json::json!({"command": "make"}),
                    status: blazer_common::protocol::ToolStatus::Running {
                        percent: 0,
                        elapsed_ms: 0,
                    },
                    result: None,
                }],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Local::now().into(),
            });
        }

        // Genuinely alive: waiting for the person's approval.
        {
            let s = subagent(&mut app, "waiting", &parent);
            s.pending_approvals.push(crate::tui::models::PendingApproval {
                id: "t2".to_string(),
                tool_name: "bash".to_string(),
                args: serde_json::json!({"command": "make"}),
                risk_warning: None,
                preview: None,
                review_note: None,
            });
        }

        // Recovered on its own: its call was retried and has answered since.
        subagent(&mut app, "recovered", &parent);
        app.apply_link_event(LinkEvent::Down {
            retry_in: Duration::from_secs(2),
        });
        app.sessions.get_mut("recovered").unwrap().messages.push(
            blazer_common::protocol::ChatMessage {
                id: "m2".to_string(),
                role: blazer_common::MessageRole::Assistant,
                content: "sigo".to_string(),
                thinking: None,
                tools: vec![],
                attachments: vec![],
                kind: None,
                timestamp: chrono::Local::now().into(),
            },
        );
        // Started once the server was already away.
        subagent(&mut app, "newborn", &parent);

        app.apply_link_event(LinkEvent::Up {
            down_for: Duration::from_secs(3),
        });

        let orphan = &app.sessions["orphan"];
        assert!(
            !orphan.sub_agent_turn_active && !orphan.is_agent_running,
            "the orphaned member is marked interrupted"
        );
        assert!(
            orphan.completed_at.is_some(),
            "the counter freezes instead of running forever"
        );
        assert!(
            !sub_agent_panel_is_live(orphan),
            "the panel drops out of the live grid"
        );
        assert!(
            orphan
                .messages
                .iter()
                .any(|m| m.content.contains("reinició")),
            "the member's transcript says why it stopped: {:?}",
            orphan.messages.iter().map(|m| &m.content).collect::<Vec<_>>()
        );

        for id in ["working", "waiting", "recovered", "newborn"] {
            let s = &app.sessions[id];
            assert!(
                s.sub_agent_turn_active && s.is_agent_running,
                "{id} is genuinely alive and is left alone"
            );
            assert!(
                sub_agent_panel_is_live(s),
                "{id} keeps its live panel"
            );
            assert!(
                !s.messages.iter().any(|m| m.content.contains("reinició")),
                "{id} gets no cut notice"
            );
        }
    }

    /// Direct mode never talks to a server: a restart there marks nothing.
    #[tokio::test]
    async fn direct_mode_marks_no_subagent_on_reconnect() {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        let parent = app.active_session_id.clone().unwrap();
        subagent(&mut app, "orphan", &parent);

        app.apply_link_event(LinkEvent::Up {
            down_for: Duration::from_secs(3),
        });

        let s = &app.sessions["orphan"];
        assert!(s.sub_agent_turn_active && s.is_agent_running);
        assert!(sub_agent_panel_is_live(s));
    }

    /// A minimal HTTP server that answers canned JSON and records what came
    /// in, so a test can see which endpoint the TUI actually called.
    struct MockServer {
        url: String,
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl MockServer {
        /// `routes` maps a request-line prefix to the JSON body to answer.
        async fn start(routes: Vec<(&'static str, String)>) -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let recorded = requests.clone();
            tokio::spawn(async move {
                loop {
                    let (mut stream, _) = match listener.accept().await {
                        Ok(v) => v,
                        Err(_) => break,
                    };
                    let recorded = recorded.clone();
                    let routes = routes.clone();
                    tokio::spawn(async move {
                        use tokio::io::{AsyncReadExt, AsyncWriteExt};
                        let mut buf = vec![0u8; 1 << 20];
                        let mut read = 0;
                        loop {
                            let n = stream.read(&mut buf[read..]).await.unwrap_or(0);
                            if n == 0 {
                                break;
                            }
                            read += n;
                            if request_complete(&buf[..read]) {
                                break;
                            }
                        }
                        let text = String::from_utf8_lossy(&buf[..read]).to_string();
                        recorded.lock().unwrap().push(text.clone());
                        let line = text.lines().next().unwrap_or("").to_string();
                        let body = routes
                            .iter()
                            .find(|(prefix, _)| line.starts_with(prefix))
                            .map(|(_, body)| body.clone())
                            .unwrap_or_else(|| "{\"error\":\"not found\"}".to_string());
                        let status = if body.contains("\"error\"") {
                            "404 Not Found"
                        } else {
                            "200 OK"
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                    });
                }
            });
            Self {
                url: format!("http://127.0.0.1:{port}"),
                requests,
            }
        }

        fn saw(&self, needle: &str) -> bool {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .any(|request| request.contains(needle))
        }
    }

    /// Whether the buffer holds a whole HTTP request: headers complete and the
    /// body's Content-Length bytes read.
    fn request_complete(buf: &[u8]) -> bool {
        let text = String::from_utf8_lossy(buf);
        let Some(head_end) = text.find("\r\n\r\n") else {
            return false;
        };
        let head = &text[..head_end];
        let content_length = head
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        buf.len() >= head_end + 4 + content_length
    }

    /// The state a NEW server process answers before its background refresh
    /// re-learns anything: the session model's per-model window is gone, and
    /// only the flat figure is left — the window that was persisted for the
    /// DEFAULT model (450k).
    fn state_without_learned_windows() -> String {
        serde_json::json!({
            "activeProviderId": "P",
            "activeProviderLabel": "P",
            "activeModel": "default-model",
            "providers": [{
                "id": "P", "label": "P", "provider": "openai", "baseUrl": "http://p",
                "activeModel": "default-model",
                "models": ["default-model", "session-model"],
                "contextSize": 450000,
                "flatContextSize": 450000,
                "source": "cloud",
                "modelContextSizes": { "default-model": 450000 }
            }]
        })
        .to_string()
    }

    /// The same state after the provider's /models was re-read: the session
    /// model's real window (1M) is back in the per-model table.
    fn state_with_learned_windows() -> String {
        serde_json::json!({
            "activeProviderId": "P",
            "activeProviderLabel": "P",
            "activeModel": "default-model",
            "providers": [{
                "id": "P", "label": "P", "provider": "openai", "baseUrl": "http://p",
                "activeModel": "default-model",
                "models": ["default-model", "session-model"],
                "contextSize": 450000,
                "flatContextSize": 450000,
                "source": "cloud",
                "modelContextSizes": { "default-model": 450000, "session-model": 1048576 }
            }]
        })
        .to_string()
    }

    /// Encargo 270 (2): after a restart the plain GET /api/backend answers with
    /// the new process's incomplete snapshot — the per-model context windows it
    /// learned are gone until its background refresh re-learns them — and the
    /// bar fell back to the flat figure, the DEFAULT model's window (450k),
    /// while the session's model really has 1M. At reconnect the TUI must ask
    /// the server to re-read the models of the provider the session runs on and
    /// recompute the bar with the session's REAL model. Compaction is not
    /// touched; only the figure is.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reconnect_relearns_the_session_models_window_instead_of_the_defaults() {
        let mock = MockServer::start(vec![
            ("GET /api/backend", state_without_learned_windows()),
            (
                "POST /api/backend/refresh-models",
                state_with_learned_windows(),
            ),
        ])
        .await;
        let mut app = server_mode_app();
        app.connection_snapshot.server_url = Some(mock.url.clone());
        // The session runs on its own model, not the server's default.
        {
            let s = app.active_session_mut().unwrap();
            s.provider_id = Some("P".to_string());
            s.model = Some("session-model".to_string());
        }
        // What the TUI held before the restart: the learned windows were there.
        let before: crate::tui::models::ServerBackendStateView =
            serde_json::from_str(&state_with_learned_windows()).unwrap();
        app.update_server_backend_cache(before);
        assert_eq!(
            app.resolved_max_context_tokens(),
            1_048_576,
            "before the restart the bar reads the session model's real window"
        );

        // The channel the run loop would drain; the test drains it here.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        app.backend_refresh_tx = Some(tx);

        app.apply_link_event(LinkEvent::Up {
            down_for: Duration::from_secs(3),
        });

        let result = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("the reconnect refresh answers")
            .expect("the channel delivers a result");
        match result {
            Ok(state) => app.update_server_backend_cache(state),
            Err(error) => panic!("the reconnect refresh failed: {error}"),
        }

        assert!(
            mock.saw("POST /api/backend/refresh-models"),
            "the reconnect asks the server to re-read the session provider's models, not just the plain snapshot; saw: {:?}",
            mock.requests.lock().unwrap()
        );
        assert!(
            mock.saw("\"providerId\":\"P\"") || mock.saw("\"providerId\": \"P\""),
            "the refresh names the SESSION's provider; saw: {:?}",
            mock.requests.lock().unwrap()
        );
        assert_eq!(
            app.resolved_max_context_tokens(),
            1_048_576,
            "the bar is recomputed with the session model's REAL window, not the default model's 450k"
        );
    }
}
