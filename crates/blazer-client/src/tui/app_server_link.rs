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
                let cost_something = std::mem::take(&mut self.server_outage_cost_something);
                // What lived only in the server's memory died with the process:
                // its provider list, the model it resolved for this session's
                // pair, its tool protocol, its llama-server slots. Ask again
                // instead of working from a cache that describes a process that
                // no longer exists.
                let _ = self.refresh_server_backend_state();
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
}
