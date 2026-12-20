//! The link between a session's owner and the server, for remote control.
//!
//! The owner is the TUI: it does the work and it is the only surface that
//! offers a session (30-11, 07-12 — the host's agents are local and throwaway,
//! so nobody announces them, and `agent_list` is where they are seen). This
//! module is deliberately not part of the TUI — one connection carries every
//! session the process offers, so the TUI's open tabs share one link.
//!
//! What crosses here is steps, not tokens: each finished step (a whole message,
//! a tool with its result, a question, a permission, a change of state) leaves
//! already translated to `ServerMessage` by `blazer_core::wire`, and orders
//! arrive as ordinary `ClientMessage`s to be treated as if they had been typed
//! on the computer.
//!
//! Nothing here decides what a step is: [`RemoteLink`] is a mailbox with a
//! socket behind it, and the surface keeps its own conversations.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use blazer_common::protocol::{ChatMessage, ServerMessage};
use blazer_common::remote_session::{
    RemoteOwnerCommand, RemoteOwnerMessage, RemoteSessionInfo, RemoteSessionState,
    REMOTE_OWNER_PATH,
};
use futures::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::{debug, warn};

/// How long to wait before trying again after a link that was not refused
/// outright. Short enough that a wifi blip is invisible, long enough that a
/// server that is down is not hammered.
const RECONNECT_DELAY: Duration = Duration::from_secs(3);

/// The owner's link. Held by the surface that owns the sessions.
pub struct RemoteLink {
    frames: mpsc::UnboundedSender<RemoteOwnerMessage>,
    commands: mpsc::UnboundedReceiver<RemoteOwnerCommand>,
    connected: Arc<AtomicBool>,
    url: String,
}

/// A handle that can send frames without borrowing the link: packing a session
/// into a bundle is disk work, and it happens on its own task.
#[derive(Clone)]
pub struct RemoteLinkSender {
    frames: mpsc::UnboundedSender<RemoteOwnerMessage>,
}

impl RemoteLinkSender {
    /// The session with a copy (`/remote keep`): its folder, packed, and the
    /// conversation the browser last saw.
    pub fn send_copy(
        &self,
        session_id: &str,
        owner_epoch: u64,
        machine: &str,
        install_id: &str,
        bundle: Vec<u8>,
        messages: Vec<ChatMessage>,
    ) {
        let frame = RemoteOwnerMessage::Copy {
            session_id: session_id.to_string(),
            owner_epoch,
            machine: machine.to_string(),
            install_id: install_id.to_string(),
            bundle: blazer_common::remote_session::encode_bundle(&bundle),
            messages,
        };
        let _ = self.frames.send(frame);
    }

    /// In answer to a release: this owner stopped, uploaded what it had (the
    /// copy frame goes out just before this one) and is not writing the session
    /// any more. The server moves the owner number on it.
    pub fn send_released(&self, session_id: &str) {
        let _ = self.frames.send(RemoteOwnerMessage::Released {
            session_id: session_id.to_string(),
        });
    }
}

/// How the link presents itself when it opens the socket.
///
/// `access` is the Cloudflare Access service token: a public hostname in front
/// of the server refuses a request that is not a browser, and this is how a
/// program says who it is. `tls` exists for the suite, which talks to a server
/// whose certificate no trust store knows; production leaves it `None` and
/// gets the ordinary public roots.
#[derive(Clone, Default)]
pub struct LinkOptions {
    pub access: Option<blazer_common::access::AccessToken>,
    pub tls: Option<tokio_tungstenite::Connector>,
}

impl RemoteLink {
    /// Start the link to `server_url` (the ordinary http(s) base the TUI
    /// already talks to) with `token` (the credential `/login` minted).
    pub fn connect(server_url: &str, token: &str) -> Self {
        Self::connect_with(
            server_url,
            token,
            LinkOptions {
                access: blazer_common::access::current(),
                tls: None,
            },
        )
    }

    pub fn connect_with(server_url: &str, token: &str, options: LinkOptions) -> Self {
        let url = owner_ws_url(server_url, token);
        let (frames, frames_rx) = mpsc::unbounded_channel();
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let connected = Arc::new(AtomicBool::new(false));
        tokio::spawn(run_link(
            url.clone(),
            frames_rx,
            commands_tx,
            Arc::clone(&connected),
            options,
        ));
        Self {
            frames,
            commands,
            connected,
            url,
        }
    }

    /// A handle for work that must not hold the link: the copy upload.
    pub fn sender(&self) -> RemoteLinkSender {
        RemoteLinkSender {
            frames: self.frames.clone(),
        }
    }

    /// The address this link talks to, for the status line.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether the socket is up right now. Between a drop and the next
    /// reconnect this is false while the link keeps trying.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Orders and snapshot requests from the server. The surface drains this;
    /// nothing is decided here.
    pub fn commands(&mut self) -> &mut mpsc::UnboundedReceiver<RemoteOwnerCommand> {
        &mut self.commands
    }

    pub fn announce(&self, session: RemoteSessionInfo) {
        self.send(RemoteOwnerMessage::Announce { session });
    }

    pub fn set_state(&self, session_id: &str, state: RemoteSessionState) {
        self.send(RemoteOwnerMessage::State {
            session_id: session_id.to_string(),
            state,
        });
    }

    pub fn set_mode(&self, session_id: &str, mode: &str) {
        self.send(RemoteOwnerMessage::Mode {
            session_id: session_id.to_string(),
            mode: mode.to_string(),
        });
    }

    pub fn step(&self, session_id: &str, messages: Vec<ServerMessage>) {
        if messages.is_empty() {
            return;
        }
        self.send(RemoteOwnerMessage::Step {
            session_id: session_id.to_string(),
            messages,
        });
    }

    pub fn snapshot(&self, session_id: &str, title: String, messages: Vec<ChatMessage>) {
        self.send(RemoteOwnerMessage::Snapshot {
            session_id: session_id.to_string(),
            title,
            messages,
        });
    }

    pub fn gone(&self, session_id: &str) {
        self.send(RemoteOwnerMessage::Gone {
            session_id: session_id.to_string(),
        });
    }

    fn send(&self, frame: RemoteOwnerMessage) {
        // A closed channel means the task has given up (a refused credential);
        // the caller finds out through `is_connected`.
        let _ = self.frames.send(frame);
    }
}

/// `http(s)://host:port` → `ws(s)://host:port/ws/remote/owner?token=…`.
///
/// The same address and the same credential the TUI already uses in server
/// mode: remote control does not depend on where the model calls go, so this
/// works in direct mode too as long as a server is configured.
pub fn owner_ws_url(server_url: &str, token: &str) -> String {
    let base = blazer_common::normalize_http_base_url(server_url);
    let base = base.trim_end_matches('/');
    let scheme_swapped = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if base.starts_with("ws://") || base.starts_with("wss://") {
        base.to_string()
    } else {
        format!("ws://{base}")
    };
    format!(
        "{scheme_swapped}{REMOTE_OWNER_PATH}?token={}",
        urlencoding::encode(token)
    )
}

/// What a link still offers after it comes back: announcements and their last
/// state, and nothing else. Steps that happened while it was down are gone —
/// a reconnect replays the offer, not the past.
fn record_offer(offered: &mut BTreeMap<String, RemoteSessionInfo>, frame: &RemoteOwnerMessage) {
    match frame {
        RemoteOwnerMessage::Announce { session } => {
            offered.insert(session.session_id.clone(), session.clone());
        }
        RemoteOwnerMessage::State { session_id, state } => {
            if let Some(info) = offered.get_mut(session_id) {
                info.state = *state;
            }
        }
        RemoteOwnerMessage::Mode { session_id, mode } => {
            if let Some(info) = offered.get_mut(session_id) {
                info.permission_mode = mode.clone();
            }
        }
        RemoteOwnerMessage::Gone { session_id } => {
            offered.remove(session_id);
        }
        // Nothing here changes what the link offers: a `Released` is the end of
        // the offer (the surface drops it right after), and the rest is not
        // part of an offer at all.
        RemoteOwnerMessage::Released { session_id } => {
            offered.remove(session_id);
        }
        // A copy is not part of what is replayed: what comes back after a
        // reconnect is the offer, and the next turn uploads the copy anyway.
        RemoteOwnerMessage::Step { .. }
        | RemoteOwnerMessage::Snapshot { .. }
        | RemoteOwnerMessage::Copy { .. } => {}
    }
}

fn owner_frame(frame: &RemoteOwnerMessage) -> Option<WsMessage> {
    serde_json::to_string(frame)
        .ok()
        .map(|text| WsMessage::Text(text.into()))
}

/// The upgrade request: the owner's address, and the service token when one is
/// configured.
fn owner_request(
    url: &str,
    access: Option<&blazer_common::access::AccessToken>,
) -> std::result::Result<tokio_tungstenite::tungstenite::handshake::client::Request, String> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};

    let mut request = url.into_client_request().map_err(|error| error.to_string())?;
    for (name, value) in access.iter().flat_map(|token| token.headers()) {
        let value = HeaderValue::from_str(&value).map_err(|error| error.to_string())?;
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|error| error.to_string())?;
        request.headers_mut().insert(name, value);
    }
    Ok(request)
}

async fn run_link(
    url: String,
    mut frames: mpsc::UnboundedReceiver<RemoteOwnerMessage>,
    commands: mpsc::UnboundedSender<RemoteOwnerCommand>,
    connected: Arc<AtomicBool>,
    options: LinkOptions,
) {
    let mut offered: BTreeMap<String, RemoteSessionInfo> = BTreeMap::new();
    loop {
        let request = match owner_request(&url, options.access.as_ref()) {
            Ok(request) => request,
            Err(error) => {
                warn!(
                    "remote link: unusable address {}: {error}",
                    blazer_common::redact::redact_url(&url)
                );
                return;
            }
        };
        match tokio_tungstenite::connect_async_tls_with_config(
            request,
            None,
            false,
            options.tls.clone(),
        )
        .await
        {
            Ok((mut socket, _)) => {
                debug!(
                    "remote link connected to {}",
                    blazer_common::redact::redact_url(&url)
                );
                connected.store(true, Ordering::SeqCst);
                for info in offered.values() {
                    if let Some(frame) = owner_frame(&RemoteOwnerMessage::Announce {
                        session: info.clone(),
                    }) {
                        if socket.send(frame).await.is_err() {
                            break;
                        }
                    }
                }
                loop {
                    tokio::select! {
                        frame = frames.recv() => {
                            let Some(frame) = frame else {
                                // The surface dropped the link: close cleanly.
                                let _ = socket.close(None).await;
                                connected.store(false, Ordering::SeqCst);
                                return;
                            };
                            record_offer(&mut offered, &frame);
                            let Some(to_send) = owner_frame(&frame) else { continue };
                            if socket.send(to_send).await.is_err() {
                                break;
                            }
                        }
                        incoming = socket.next() => match incoming {
                            Some(Ok(WsMessage::Text(text))) => {
                                match serde_json::from_str::<RemoteOwnerCommand>(&text) {
                                    Ok(command) => {
                                        if commands.send(command).is_err() {
                                            return;
                                        }
                                    }
                                    Err(error) => warn!("remote link: unreadable command: {error}"),
                                }
                            }
                            // Ping/pong/binary: the socket is alive, nothing to do.
                            Some(Ok(_)) => {}
                            Some(Err(error)) => {
                                debug!("remote link dropped: {error}");
                                break;
                            }
                            None => break,
                        },
                    }
                }
                connected.store(false, Ordering::SeqCst);
                // What happened while it was down is lost, deliberately: only
                // the offer is replayed. A stale step would land under a
                // conversation the watcher has since reloaded.
                while let Ok(frame) = frames.try_recv() {
                    record_offer(&mut offered, &frame);
                }
            }
            Err(error) => {
                // A credential the server refuses will not start working by
                // itself; say so once and stop instead of retrying for ever.
                if let tokio_tungstenite::tungstenite::Error::Http(response) = &error {
                    let status = response.status();
                    if status.as_u16() == 401 || status.as_u16() == 403 {
                        warn!(
                            "remote link refused by the server ({status}): check the server \
                             address and the credential from /login"
                        );
                        connected.store(false, Ordering::SeqCst);
                        return;
                    }
                }
                debug!("remote link could not connect: {error}");
                connected.store(false, Ordering::SeqCst);
            }
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A public hostname answers `wss://` behind a Cloudflare Access
    /// application, so the link has to cross TLS and say who it is: the
    /// service token rides on the upgrade request.
    ///
    /// The server here is a real TLS one with a certificate of its own, which
    /// is also why the connector is handed in: nobody's trust store knows this
    /// certificate, and the point is the request the link presents, not the
    /// chain.
    #[tokio::test]
    async fn the_link_crosses_tls_and_presents_the_service_token() {
        use tokio_tungstenite::tungstenite::http::{Request, Response};
        use tokio_tungstenite::Connector;

        const CERT_DER: &[u8] =
            include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls/cert.der"));
        const CA_DER: &[u8] =
            include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls/ca.der"));
        const KEY_DER: &[u8] =
            include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/tls/key.der"));

        let cert = tokio_rustls::rustls::pki_types::CertificateDer::from(CERT_DER.to_vec());
        let key = tokio_rustls::rustls::pki_types::PrivateKeyDer::try_from(KEY_DER.to_vec())
            .expect("a private key");
        let server_config = tokio_rustls::rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .expect("a server config");
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(server_config));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a test port");
        let port = listener.local_addr().expect("address").port();
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("the connection");
            let tls = acceptor.accept(stream).await.expect("the TLS handshake");
            let mut socket = tokio_tungstenite::accept_hdr_async(
                tls,
                move |request: &Request<()>, response: Response<()>| {
                    let header = |name: &str| {
                        request
                            .headers()
                            .get(name)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_string()
                    };
                    let _ = seen_tx.send((
                        header("cf-access-client-id"),
                        header("cf-access-client-secret"),
                    ));
                    Ok(response)
                },
            )
            .await
            .expect("the upgrade");
            // Keep the socket open long enough for the link to see it is up.
            let _ = tokio::time::timeout(std::time::Duration::from_millis(300), socket.next())
                .await;
        });

        let mut roots = tokio_rustls::rustls::RootCertStore::empty();
        roots
            .add(tokio_rustls::rustls::pki_types::CertificateDer::from(
                CA_DER.to_vec(),
            ))
            .expect("trust the test CA");
        let client_config = tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let link = RemoteLink::connect_with(
            &format!("https://localhost:{port}"),
            "token",
            LinkOptions {
                access: Some(
                    blazer_common::access::AccessToken::new("abc.access", "s3cr3t")
                        .expect("both halves"),
                ),
                tls: Some(Connector::Rustls(std::sync::Arc::new(client_config))),
            },
        );
        assert_eq!(
            link.url(),
            format!("wss://localhost:{port}/ws/remote/owner?token=token")
        );
        link.announce(RemoteSessionInfo {
            session_id: "s1".into(),
            title: "Arreglar el build".into(),
            machine: "workstation".into(),
            workspace: "/w".into(),
            model: None,
            permission_mode: "chat".into(),
            install_id: "inst-workstation".into(),
            owner_epoch: 0,
            state: RemoteSessionState::Working,
        });

        let header = tokio::time::timeout(std::time::Duration::from_secs(15), seen.recv())
            .await
            .expect("the TLS server saw the upgrade in time")
            .expect("the TLS server is still running");
        assert_eq!(header.0, "abc.access");
        assert_eq!(header.1, "s3cr3t");
    }

    /// The link talks to the same server the TUI already uses, on the socket
    /// the server opens for owners.
    #[test]
    fn the_owner_address_is_the_servers_own() {
        assert_eq!(
            owner_ws_url("http://192.168.1.10:8181", "abc"),
            "ws://192.168.1.10:8181/ws/remote/owner?token=abc"
        );
        assert_eq!(
            owner_ws_url("https://blazer.example.com/", "abc"),
            "wss://blazer.example.com/ws/remote/owner?token=abc"
        );
        assert_eq!(
            owner_ws_url("https://blazer.example.com", "a b"),
            "wss://blazer.example.com/ws/remote/owner?token=a%20b"
        );
    }

    /// A reconnect replays what is on offer and its last state — not the steps
    /// that happened while the socket was down.
    #[test]
    fn a_reconnect_replays_the_offer_and_not_the_past() {
        let mut offered = BTreeMap::new();
        record_offer(
            &mut offered,
            &RemoteOwnerMessage::Announce {
                session: RemoteSessionInfo {
                    session_id: "s1".into(),
                    title: "Arreglar el build".into(),
                    machine: "workstation".into(),
                    workspace: "/w".into(),
                    model: None,
                    permission_mode: "chat".into(),
                    install_id: "inst-workstation".into(),
                    owner_epoch: 0,
                    state: RemoteSessionState::Working,
                },
            },
        );
        record_offer(
            &mut offered,
            &RemoteOwnerMessage::Step {
                session_id: "s1".into(),
                messages: vec![],
            },
        );
        record_offer(
            &mut offered,
            &RemoteOwnerMessage::State {
                session_id: "s1".into(),
                state: RemoteSessionState::WaitingPermission,
            },
        );

        assert_eq!(offered.len(), 1);
        assert_eq!(
            offered["s1"].state,
            RemoteSessionState::WaitingPermission,
            "the last state is what comes back"
        );
        assert_eq!(offered["s1"].machine, "workstation");

        record_offer(
            &mut offered,
            &RemoteOwnerMessage::Gone {
                session_id: "s1".into(),
            },
        );
        assert!(offered.is_empty(), "a closed session is not replayed");
    }

    /// A state report for a session nobody announced is not an announcement:
    /// it must not invent an offer with an empty title.
    #[test]
    fn a_state_for_an_unknown_session_offers_nothing() {
        let mut offered = BTreeMap::new();
        record_offer(
            &mut offered,
            &RemoteOwnerMessage::State {
                session_id: "otra".into(),
                state: RemoteSessionState::Idle,
            },
        );
        assert!(offered.is_empty());
    }

    /// Over a real socket: the link offers, sends steps, receives orders — and
    /// when the server goes away it comes back and says again what it offers.
    #[tokio::test]
    async fn the_link_offers_sends_and_listens_and_says_again_what_it_offers() {
        use futures::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a test port");
        let port = listener.local_addr().expect("address").port();
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<String>();

        tokio::spawn(async move {
            // First connection: everything the link has to say, then an order,
            // then the socket dies (a server restart, a wifi blip).
            let (stream, _) = listener.accept().await.expect("first connection");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("accept the upgrade");
            let mut heard_announce = false;
            let mut heard_step = false;
            while !(heard_announce && heard_step) {
                let Some(Ok(Message::Text(text))) = socket.next().await else {
                    break;
                };
                let frame: RemoteOwnerMessage = serde_json::from_str(&text).expect("a frame");
                match frame {
                    RemoteOwnerMessage::Announce { session } => {
                        heard_announce = true;
                        let _ = seen_tx.send(format!("announce:{}", session.session_id));
                    }
                    RemoteOwnerMessage::Step { messages, .. } => {
                        heard_step = true;
                        let _ = seen_tx.send(format!("step:{}", messages.len()));
                    }
                    _ => {}
                }
            }
            let order = RemoteOwnerCommand::Order {
                session_id: "s1".into(),
                order: blazer_common::protocol::ClientMessage::StopGeneration {
                    session_id: Some("s1".into()),
                },
            };
            socket
                .send(Message::Text(
                    serde_json::to_string(&order).expect("serialize").into(),
                ))
                .await
                .expect("send the order");
            // Give the client a moment to read it, then break the link.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            drop(socket);

            // Second connection: the offer is repeated, nothing else.
            let (stream, _) = listener.accept().await.expect("second connection");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("accept the upgrade");
            let Some(Ok(Message::Text(text))) = socket.next().await else {
                return;
            };
            if let Ok(RemoteOwnerMessage::Announce { session }) =
                serde_json::from_str::<RemoteOwnerMessage>(&text)
            {
                let _ = seen_tx.send(format!("again:{}", session.session_id));
            }
        });

        let mut link = RemoteLink::connect(&format!("http://127.0.0.1:{port}"), "token");
        assert_eq!(
            link.url(),
            format!("ws://127.0.0.1:{port}/ws/remote/owner?token=token")
        );
        link.announce(RemoteSessionInfo {
            session_id: "s1".into(),
            title: "Arreglar el build".into(),
            machine: "workstation".into(),
            workspace: "/w".into(),
            model: None,
            permission_mode: "chat".into(),
            install_id: "inst-workstation".into(),
            owner_epoch: 0,
            state: RemoteSessionState::Working,
        });
        link.step(
            "s1",
            vec![blazer_common::protocol::ServerMessage::Chunk {
                content: "hola".into(),
                session_id: "s1".into(),
            }],
        );

        let mut heard = Vec::new();
        for _ in 0..3 {
            let next = tokio::time::timeout(std::time::Duration::from_secs(15), seen.recv())
                .await
                .expect("the fake server saw it in time")
                .expect("the fake server is still running");
            heard.push(next);
        }
        assert_eq!(heard, ["announce:s1", "step:1", "again:s1"]);

        // The order the server sent reached the surface, unread by the link.
        let command = tokio::time::timeout(std::time::Duration::from_secs(5), link.commands().recv())
            .await
            .expect("the order arrived")
            .expect("the channel is open");
        assert!(matches!(
            command,
            RemoteOwnerCommand::Order {
                order: blazer_common::protocol::ClientMessage::StopGeneration {
                    session_id: Some(ref id),
                },
                ..
            } if id == "s1"
        ));
    }
}
