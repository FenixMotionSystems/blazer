//! The other sessions of this Blazer, as seen from the TUI.
//!
//! Two jobs, both cheap: keep the process-wide registry in step with the
//! sessions this window has open, and start a turn for a session another agent
//! woke while it was stopped.
//!
//! A message to a session that is working does not come through here: it goes
//! down the turn's own channel and the agent reads it between two tools. What
//! arrives here is the `wake` of a session that had nothing running.

use super::{App, SubmitKind};
use blazer_common::remote_session::RemotePeerMessage;
use blazer_core::peer_sessions::{
    PeerHome, PeerMessage, PeerRegistration, PeerSend, PeerState, RemoteInbound,
};

impl App {
    /// `[peers] remote` from the client config, read once at startup: what
    /// this client does with a message from a session on another machine. A
    /// file that cannot be read, or a value this build does not know, keeps
    /// asking — the answer that moves nothing without the person.
    pub(super) fn peers_remote_policy() -> RemoteInbound {
        crate::tui::config_paths::find_client_config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|content| toml::from_str::<super::models::BlazerClientToml>(&content).ok())
            .map(|config| Self::peers_remote_in(&config))
            .unwrap_or(RemoteInbound::Ask)
    }

    /// The policy a parsed config names. Split from the file read so the three
    /// answers and the typo rule are pinned without touching a real file.
    pub(super) fn peers_remote_in(config: &super::models::BlazerClientToml) -> RemoteInbound {
        RemoteInbound::from_setting(
            config
                .peers
                .as_ref()
                .and_then(|peers| peers.remote.as_deref()),
        )
    }

    /// A message from a session on another machine, handed over by the
    /// server's relay. The client's `peers.remote` decides: `off` refuses it,
    /// `ask` holds it for the person and `allow` delivers it like a local one.
    ///
    /// The screen that shows a held message and asks yes or no is not here
    /// yet (PENDIENTES, «Sesiones entre pares, fases 2 y 3»): until it lands,
    /// a held message waits in the registry, capped, and the log says so. It
    /// is never dropped on the floor and never enters without the policy.
    pub(super) fn receive_remote_peer(
        &mut self,
        session_id: &str,
        message: RemotePeerMessage,
    ) -> PeerSend {
        let from = message.from.clone();
        let outcome = self.session_peers.receive_remote(session_id, message);
        match &outcome {
            PeerSend::Held { .. } => tracing::info!(
                target: "blazer::peers",
                session = %session_id,
                %from,
                "a peer message from another machine is held until the person answers"
            ),
            PeerSend::Refused { reason } => tracing::warn!(
                target: "blazer::peers",
                session = %session_id,
                %from,
                %reason,
                "a peer message from another machine did not enter"
            ),
            _ => {}
        }
        outcome
    }

    /// Register every session of this window, by name, with the state it is in
    /// right now. Called once per frame: a handful of hash lookups, and it
    /// keeps names honest after renaming from the picker and `/new` without threading
    /// a call through every command.
    pub(super) fn sync_peer_sessions(&mut self) {
        for (id, session) in &self.sessions {
            let registration = PeerRegistration {
                id: id.clone(),
                name: peer_name(id, session),
                project: peer_project(session),
                machine: String::new(),
                home: PeerHome::Instance,
                state: if session.is_agent_running {
                    PeerState::Working
                } else {
                    PeerState::Idle
                },
            };
            let registered = self.session_peers.register(registration);
            self.session_peers
                .set_waker(&registered.id, self.peer_wake_tx.clone());
        }
        // A session that closed is no longer a destination.
        for peer in self.session_peers.list() {
            if peer.home == PeerHome::Instance && !self.sessions.contains_key(&peer.id) {
                self.session_peers.unregister(&peer.id);
            }
        }
    }

    /// Start the turns other sessions asked for. A stopped session only runs
    /// because its sender set `wake`; the message itself is already in the
    /// registry's queue and goes down the turn's channel when it starts.
    pub(super) async fn peer_wake_pump(&mut self) {
        self.sync_peer_sessions();
        let mut wakes: Vec<PeerMessage> = Vec::new();
        while let Ok(message) = self.peer_wake_rx.try_recv() {
            wakes.push(message);
        }
        for message in wakes {
            let target = message.to_id.clone();
            let Some(session) = self.sessions.get(&target) else {
                continue;
            };
            // It started working on its own in the meantime: the message is
            // already in its queue and will be read there.
            if session.is_agent_running {
                continue;
            }
            self.switch_to_session_key(&target);
            self.handle_submit_kind(SubmitKind::InternalMailbox).await;
        }
    }
}

/// The name a session answers to. Its own title when it has one a person would
/// use; otherwise a short, stable handle, because two sessions titled "Blazer
/// Session" are one name too many.
fn peer_name(id: &str, session: &super::session_state::TuiSessionState) -> String {
    if let Some(title) = session
        .session
        .as_ref()
        .and_then(|entry| entry.title.as_deref())
        .map(str::trim)
        .filter(|title| !title.is_empty() && *title != "Blazer Session")
    {
        return title.to_string();
    }
    let short: String = id.chars().take(8).collect();
    format!("sesion-{short}")
}

/// The project a session works in, as the folder that holds it.
fn peer_project(session: &super::session_state::TuiSessionState) -> String {
    session
        .session
        .as_ref()
        .and_then(|entry| entry.project_dir.as_deref())
        .map(std::path::Path::new)
        .and_then(|dir| dir.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| {
            App::current_workspace_dir()
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three answers, and the one a typo gets: asking. The value is text
    /// so a build that does not know it still reads the rest of the file.
    #[test]
    fn the_peers_remote_answer_comes_from_the_client_config() {
        let allow: super::super::models::BlazerClientToml =
            toml::from_str("[peers]\nremote = \"allow\"\n").expect("client toml");
        assert_eq!(App::peers_remote_in(&allow), RemoteInbound::Allow);

        let off: super::super::models::BlazerClientToml =
            toml::from_str("[peers]\nremote = \"off\"\n").expect("client toml");
        assert_eq!(App::peers_remote_in(&off), RemoteInbound::Off);

        let absent: super::super::models::BlazerClientToml =
            toml::from_str("[connection]\nmode = \"direct\"\n").expect("client toml");
        assert_eq!(
            App::peers_remote_in(&absent),
            RemoteInbound::Ask,
            "absent means ask"
        );

        let typo: super::super::models::BlazerClientToml =
            toml::from_str("[peers]\nremote = \"allowed?\"\n").expect("client toml");
        assert_eq!(
            App::peers_remote_in(&typo),
            RemoteInbound::Ask,
            "a typo never opens the door"
        );
    }

    /// Read from the file the rest of the settings come from, and a file that
    /// is not there keeps asking.
    #[test]
    fn the_peers_policy_is_read_from_the_client_config_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("client.toml");
        std::fs::write(&path, "[peers]\nremote = \"off\"\n").expect("config");
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path.clone());
        assert_eq!(App::peers_remote_policy(), RemoteInbound::Off);

        std::fs::write(&path, "[peers]\nremote = \"allow\"\n").expect("config");
        assert_eq!(App::peers_remote_policy(), RemoteInbound::Allow);

        std::fs::write(&path, "[peers]\nremote = \"vete\"\n").expect("config");
        assert_eq!(App::peers_remote_policy(), RemoteInbound::Ask);

        std::fs::remove_file(&path).expect("remove");
        assert_eq!(
            App::peers_remote_policy(),
            RemoteInbound::Ask,
            "no file is not a yes"
        );
    }

    /// A started TUI hands the policy to the registry it will use, so the
    /// answer is not something `/remote` has to remember to apply.
    #[test]
    fn a_started_tui_takes_its_peers_policy_from_the_config() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("client.toml");
        std::fs::write(
            &path,
            "[connection]\nmode = \"direct\"\nprovider = \"custom\"\nmodel = \"llama3\"\n\n\
             [peers]\nremote = \"off\"\n",
        )
        .expect("config");
        let _guard =
            crate::tui::config_paths::test_override::override_client_config_path(path);

        let app = App::new();

        assert_eq!(app.session_peers.remote_policy(), RemoteInbound::Off);
    }

    /// The frame the server relays is not delivered by the server: it is this
    /// client's own `peers.remote` that says allow, ask or off, here where the
    /// person's config lives.
    #[test]
    fn a_relayed_message_follows_this_clients_policy() {
        let relayed = || RemotePeerMessage {
            id: "m-1".into(),
            from_id: "b".into(),
            from: "casa/fix-build".into(),
            text: "traigo un parche".into(),
            reply_to: None,
            wake: false,
            ts: "2026-12-06T00:00:00Z".into(),
        };
        let mut app = App::default();
        let id = app.active_session_id.clone().unwrap();

        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Allow);
        app.sync_peer_sessions();
        let outcome = app.receive_remote_peer(&id, relayed());
        assert!(matches!(outcome, PeerSend::Queued { .. }), "{outcome:?}");

        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Ask);
        app.sync_peer_sessions();
        let outcome = app.receive_remote_peer(&id, relayed());
        assert!(matches!(outcome, PeerSend::Held { .. }), "{outcome:?}");
        assert_eq!(app.session_peers.held().len(), 1);

        app.session_peers =
            blazer_core::peer_sessions::PeerSessions::with_remote(RemoteInbound::Off);
        app.sync_peer_sessions();
        let outcome = app.receive_remote_peer(&id, relayed());
        assert!(matches!(outcome, PeerSend::Refused { .. }), "{outcome:?}");
    }

    #[test]
    fn every_session_of_this_window_is_in_the_registry_and_nothing_else_is() {
        let mut app = App::default();
        let first = app.active_session_id.clone().unwrap();
        app.new_session();
        let second = app.active_session_id.clone().unwrap();
        app.sync_peer_sessions();

        let peers: Vec<String> = app
            .session_peers
            .list()
            .iter()
            .map(|peer| peer.id.clone())
            .collect();
        assert!(peers.contains(&first), "{peers:?}");
        assert!(peers.contains(&second), "{peers:?}");
        assert_eq!(peers.len(), 2, "only this window's sessions belong here");
        assert!(app
            .session_peers
            .list()
            .iter()
            .all(|peer| peer.home == PeerHome::Instance));
    }

    #[test]
    fn a_session_of_another_window_is_never_painted_as_one_of_ours() {
        let app = App::default();
        app.session_peers.register(PeerRegistration {
            id: "otra".into(),
            name: "fix-build".into(),
            project: "web".into(),
            machine: "casa".into(),
            home: PeerHome::Machine,
            state: PeerState::Idle,
        });

        let other = app
            .session_peers
            .list()
            .into_iter()
            .find(|peer| peer.id == "otra")
            .expect("listed");
        assert!(!other.is_local());
        assert_eq!(other.address(), "casa/fix-build");
    }

    #[tokio::test]
    async fn a_wake_for_a_session_this_window_does_not_have_is_ignored() {
        let mut app = App::default();
        let before = app.active_session_id.clone();

        app.peer_wake_tx
            .send(PeerMessage {
                id: "m-1".into(),
                from_id: "otra".into(),
                from: "workstation".into(),
                to_id: "no-existe".into(),
                to: "no-existe".into(),
                text: "hola".into(),
                reply_to: None,
                wake: true,
                ts: "2026-11-18T00:00:00Z".into(),
            })
            .unwrap();
        app.peer_wake_pump().await;

        assert_eq!(app.active_session_id, before, "nothing to focus, nothing runs");
    }

    #[tokio::test]
    async fn a_wake_does_not_start_a_second_turn_on_a_working_session() {
        let mut app = App::default();
        let id = app.active_session_id.clone().unwrap();
        if let Some(session) = app.sessions.get_mut(&id) {
            session.is_agent_running = true;
        }
        app.sync_peer_sessions();

        app.peer_wake_tx
            .send(PeerMessage {
                id: "m-2".into(),
                from_id: "otra".into(),
                from: "workstation".into(),
                to_id: id.clone(),
                to: "esta".into(),
                text: "hola".into(),
                reply_to: None,
                wake: true,
                ts: "2026-11-18T00:00:00Z".into(),
            })
            .unwrap();
        app.peer_wake_pump().await;

        let session = app.sessions.get(&id).unwrap();
        assert!(session.is_agent_running);
        assert!(
            session.agent_run_active.is_none(),
            "a wake must not run a turn over the one in flight"
        );
    }
}
