//! Whether `blazer-server` is there, while the connection is in server mode.
//!
//! Every push to `main` deploys and restarts the server. A TUI that was
//! connected (server mode) has no other way of learning that its relay went
//! away and came back: its only contact with the server is a model call, and a
//! model call is a single POST with no read deadline that suits a restart — the
//! stream limits behind the relay are an hour to the first byte, because the
//! relay is the one that owns the real provider's limits. Behind a tunnel, or
//! any front that keeps the client socket open when the origin dies, that POST
//! does not fail: it waits, and the turn stays "Generando…" with everything
//! typed after it parked in the queue (the maintainer, 02-12: after the 19:37 deploy
//! not one request reached the relay until the TUI was closed and reopened).
//!
//! This is the watch that notices. One cheap GET against a route the server
//! answers without touching a provider, on its own task:
//!
//! * **while it answers**, every [`LinkTiming::up_probe`];
//! * **while it does not**, retrying at 1, 2, 4, 8, 16, 30, 30… seconds
//!   ([`retry_delay`]), so a server that takes twenty seconds comes back to a
//!   TUI that is already asking, and one that is down for an hour is not
//!   hammered.
//!
//! It decides nothing on its own: the surface reads [`ServerLink::state`] to
//! paint the bar and drains [`ServerLink::poll`] to cut the turn that died and
//! to ask the server again for whatever it keeps in memory.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::Instant;

/// The route the watch asks. It is one of the auth-bootstrap routes: mounted
/// outside the token layer (so a missing or expired credential cannot read as
/// "the server is gone"), and it answers from memory without asking a provider
/// — `/health`, which looks like the obvious choice, pings the active provider
/// and would take as long as a dead model does.
pub const PROBE_PATH: &str = "/api/auth/status";

/// How the watch paces itself. Defaults are the ones the product uses; the
/// suite shortens them to milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkTiming {
    /// The first retry after a failed probe. Doubles from here.
    pub first_retry: Duration,
    /// The ceiling the doubling stops at.
    pub max_retry: Duration,
    /// How often a server that answers is asked again.
    pub up_probe: Duration,
    /// How long one probe may take before it counts as no answer. Above a LAN
    /// round trip by a wide margin, below "I would have noticed".
    pub probe_timeout: Duration,
    /// How many unanswered probes in a row it takes to call the server away.
    ///
    /// One is not enough: a server busy compiling, or a probe that lost
    /// its five seconds behind a loaded machine, answers the next one and lost
    /// nobody anything. Declaring the outage on the first miss painted a
    /// «reiniciándose» bar and, worse, cut turns that would have finished
    /// (03-12: three notices in three minutes).
    pub misses_before_down: u32,
}

impl Default for LinkTiming {
    fn default() -> Self {
        Self {
            first_retry: Duration::from_secs(1),
            max_retry: Duration::from_secs(30),
            up_probe: Duration::from_secs(10),
            probe_timeout: Duration::from_secs(5),
            misses_before_down: 2,
        }
    }
}

/// The wait before attempt `attempt` (counting from zero): 1, 2, 4, 8, 16, 30,
/// 30… with the schedule's own first step and ceiling.
pub fn retry_delay(attempt: u32, timing: &LinkTiming) -> Duration {
    let doublings: u128 = 1u128 << attempt.min(20);
    let waited = timing
        .first_retry
        .as_millis()
        .saturating_mul(doublings)
        .min(timing.max_retry.as_millis());
    Duration::from_millis(waited as u64)
}

/// What the watch knows right now. Read by the surface on every frame, so it
/// is behind a lock instead of travelling through the event channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// The last probe was answered by the server.
    Up,
    /// It was not, and this is how long until the next try.
    Down {
        retry_in: Duration,
        /// When the server was first missed, so "back after N s" is true.
        since: Instant,
    },
}

impl LinkState {
    pub fn is_down(&self) -> bool {
        matches!(self, LinkState::Down { .. })
    }
}

/// What happened, for the surface that has to react.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkEvent {
    /// A probe went unanswered. Emitted on every failed attempt, so the bar can
    /// count down instead of freezing on the first number.
    Down { retry_in: Duration },
    /// The server answered again after being missed for `down_for`.
    Up { down_for: Duration },
}

/// The watch. One per process: it is the whole server, not one session.
pub struct ServerLink {
    url: String,
    shared: Arc<Mutex<LinkState>>,
    events: mpsc::UnboundedReceiver<LinkEvent>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ServerLink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ServerLink {
    /// Start watching `server_url` (the ordinary `http(s)://host:port` base the
    /// TUI already talks to, never the relay's `/v1`).
    pub fn start(server_url: &str) -> Self {
        Self::start_with(server_url, LinkTiming::default())
    }

    pub fn start_with(server_url: &str, timing: LinkTiming) -> Self {
        let url = probe_url(server_url);
        let shared = Arc::new(Mutex::new(LinkState::Up));
        let (events_tx, events) = mpsc::unbounded_channel();
        let task = tokio::spawn(run_watch(
            url.clone(),
            timing,
            Arc::clone(&shared),
            events_tx,
        ));
        Self {
            url,
            shared,
            events,
            task,
        }
    }

    /// The address being watched, for the status line.
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn state(&self) -> LinkState {
        *self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// How long until the next try, when the server is not answering.
    pub fn retry_in(&self) -> Option<Duration> {
        match self.state() {
            LinkState::Up => None,
            LinkState::Down { retry_in, .. } => Some(retry_in),
        }
    }

    /// The next thing that happened, if anything did since the last call.
    pub fn poll(&mut self) -> Option<LinkEvent> {
        self.events.try_recv().ok()
    }
}

/// `http(s)://host:port` → `http(s)://host:port/api/auth/status`.
pub fn probe_url(server_url: &str) -> String {
    let base = crate::server_agent::http_base(server_url);
    let base = base.trim_end_matches('/');
    format!("{base}{PROBE_PATH}")
}

async fn run_watch(
    url: String,
    timing: LinkTiming,
    shared: Arc<Mutex<LinkState>>,
    events: mpsc::UnboundedSender<LinkEvent>,
) {
    let client = crate::server_agent::http_client(None);
    let mut attempt: u32 = 0;
    let mut misses: u32 = 0;
    let mut missing_since: Option<Instant> = None;
    loop {
        if probe(&client, &url, timing.probe_timeout).await {
            set_state(&shared, LinkState::Up);
            if let Some(since) = missing_since.take() {
                let _ = events.send(LinkEvent::Up {
                    down_for: since.elapsed(),
                });
            }
            attempt = 0;
            misses = 0;
            tokio::time::sleep(timing.up_probe).await;
            continue;
        }
        misses = misses.saturating_add(1);
        // A miss on its own is not an outage (03-12): a server busy compiling
        // the box, or a probe that lost its five seconds, answers the next one and
        // nobody lost anything. Ask again soon — the wait still grows, so a
        // genuinely dead server costs one extra round trip, not one per probe.
        if misses < timing.misses_before_down.max(1) {
            let retry_in = retry_delay(attempt, &timing);
            attempt = attempt.saturating_add(1);
            tokio::time::sleep(retry_in).await;
            continue;
        }
        // Down: say so on every attempt (the bar counts down), with a wait
        // that doubles from the first one up to the ceiling.
        let since = *missing_since.get_or_insert_with(Instant::now);
        let retry_in = retry_delay(attempt, &timing);
        set_state(&shared, LinkState::Down { retry_in, since });
        let _ = events.send(LinkEvent::Down { retry_in });
        attempt = attempt.saturating_add(1);
        tokio::time::sleep(retry_in).await;
    }
}

fn set_state(shared: &Arc<Mutex<LinkState>>, state: LinkState) {
    let mut guard = shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = state;
}

/// Whether the server answered at all. A `4xx` is an answer: the server is
/// there and is telling us something about the request. A `5xx` is not: a
/// tunnel in front of a dead origin answers 502 with the server nowhere in
/// sight, and that is exactly the minute after a deploy.
async fn probe(client: &reqwest::Client, url: &str, timeout: Duration) -> bool {
    match client.get(url).timeout(timeout).send().await {
        Ok(response) => response.status().as_u16() < 500,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const FAST: LinkTiming = LinkTiming {
        first_retry: Duration::from_millis(40),
        max_retry: Duration::from_millis(120),
        up_probe: Duration::from_millis(40),
        probe_timeout: Duration::from_millis(300),
        misses_before_down: 2,
    };

    /// A stand-in for `blazer-server`: answers `status` to anything, until it is
    /// dropped. Dropping it frees the port, which is the restart.
    struct FakeServer {
        stop: Option<tokio::sync::oneshot::Sender<()>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl FakeServer {
        /// Stop answering and *wait* for the port to be free, so the same one
        /// can be bound again — the restart, in a test.
        async fn stop(mut self) {
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
            let _ = (&mut self.task).await;
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
            self.task.abort();
        }
    }

    async fn serve(port: u16, status: u16) -> FakeServer {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("bind the fake server");
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut stopped => return,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { return };
                        tokio::spawn(async move {
                            let mut head = [0u8; 4096];
                            let _ = socket.read(&mut head).await;
                            let body = "{\"setupRequired\":false}";
                            let response = format!(
                                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                            let _ = socket.flush().await;
                            let _ = socket.shutdown().await;
                        });
                    }
                }
            }
        });
        FakeServer {
            stop: Some(stop),
            task,
        }
    }

    /// A port nobody is listening on: ask the OS for one and let it go.
    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        listener.local_addr().expect("the address").port()
    }

    async fn next_event(link: &mut ServerLink) -> LinkEvent {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(event) = link.poll() {
                    return event;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the watch said something in time")
    }

    /// The report of 02-12, as a test: the server goes away (a deploy) and
    /// comes back. A watch that says "down" and stops there leaves the TUI as
    /// it is today — nothing asks again, so nothing recovers without reopening.
    #[tokio::test]
    async fn the_watch_reports_the_server_going_away_and_coming_back() {
        let port = free_port();
        let mut link = ServerLink::start_with(&format!("http://127.0.0.1:{port}"), FAST);
        match next_event(&mut link).await {
            LinkEvent::Down { .. } => {}
            other => panic!("nothing is listening, so the first word is Down: {other:?}"),
        }
        assert!(link.state().is_down());

        // The server comes back on the same port, as `systemctl restart` does.
        let _server = serve(port, 200).await;
        match next_event(&mut link).await {
            LinkEvent::Up { .. } => {}
            other => panic!("the watch must notice the server is back: {other:?}"),
        }
        assert_eq!(link.state(), LinkState::Up);
        assert_eq!(link.retry_in(), None);
    }

    /// While the server is away the waits grow and then hold at the ceiling:
    /// 1, 2, 4… 30 s in production, not a probe every millisecond.
    #[tokio::test]
    async fn the_retry_waits_grow_until_the_ceiling_and_then_hold() {
        let waits: Vec<Duration> = (0..6).map(|attempt| retry_delay(attempt, &FAST)).collect();
        assert_eq!(
            waits,
            vec![
                Duration::from_millis(40),
                Duration::from_millis(80),
                Duration::from_millis(120),
                Duration::from_millis(120),
                Duration::from_millis(120),
                Duration::from_millis(120),
            ]
        );
        let production = LinkTiming::default();
        assert_eq!(retry_delay(0, &production), Duration::from_secs(1));
        assert_eq!(retry_delay(1, &production), Duration::from_secs(2));
        assert_eq!(retry_delay(2, &production), Duration::from_secs(4));
        assert_eq!(retry_delay(3, &production), Duration::from_secs(8));
        assert_eq!(retry_delay(9, &production), Duration::from_secs(30));
    }

    /// A front that answers for a server that is not there yet: the minute
    /// after a deploy, when the tunnel is up and the origin is not. 502 is not
    /// "the server is back", and 401 is not "the server is gone".
    #[tokio::test]
    async fn a_front_answering_502_is_not_the_server_and_a_401_is() {
        let port = free_port();
        let front = serve(port, 503).await;
        let mut link = ServerLink::start_with(&format!("http://127.0.0.1:{port}"), FAST);
        match next_event(&mut link).await {
            LinkEvent::Down { .. } => {}
            other => panic!("a 503 is the origin still missing: {other:?}"),
        }
        front.stop().await;

        let server = serve(port, 401).await;
        match next_event(&mut link).await {
            LinkEvent::Up { .. } => {}
            other => panic!("a 401 is the server answering: {other:?}"),
        }
        server.stop().await;
    }

    /// Un servidor con hipo: los primeros sondeos contestan el estado que diga
    /// la lista, y a partir de ahí un 200. Sirve para el caso de la 03-12 —el servidor
    /// compilando, un sondeo perdido— sin inventar una caída.
    async fn serve_script(port: u16, statuses: Vec<u16>) -> FakeServer {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .expect("bind the fake server");
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut statuses = statuses.into_iter();
            loop {
                tokio::select! {
                    _ = &mut stopped => return,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { return };
                        let status = statuses.next().unwrap_or(200);
                        tokio::spawn(async move {
                            let mut head = [0u8; 4096];
                            let _ = socket.read(&mut head).await;
                            let body = "{}";
                            let response = format!(
                                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                            let _ = socket.shutdown().await;
                        });
                    }
                }
            }
        });
        FakeServer {
            stop: Some(stop),
            task,
        }
    }

    /// 03-12: tres «El servidor ha vuelto tras 1 s / 5 s / 9 s» en pocos
    /// minutos, con un despliegue de por medio. Un solo sondeo perdido
    /// con el servidor cargado no es una caída: el siguiente contesta y nadie
    /// perdió nada. Dos seguidos sí.
    #[tokio::test]
    async fn one_failed_probe_is_not_an_outage() {
        let port = free_port();
        let _server = serve_script(port, vec![503, 200]).await;
        let mut link = ServerLink::start_with(&format!("http://127.0.0.1:{port}"), FAST);

        tokio::time::sleep(Duration::from_millis(300)).await;

        assert!(
            !link.state().is_down(),
            "a single miss with the server loaded is not a dead server"
        );
        assert_eq!(link.retry_in(), None);
        assert!(
            link.poll().is_none(),
            "and nothing was announced to the screens"
        );
    }

    #[tokio::test]
    async fn two_failed_probes_in_a_row_are_an_outage() {
        let port = free_port();
        let _server = serve_script(port, vec![503, 503, 200]).await;
        let mut link = ServerLink::start_with(&format!("http://127.0.0.1:{port}"), FAST);

        match next_event(&mut link).await {
            LinkEvent::Down { .. } => {}
            other => panic!("two misses are the server missing: {other:?}"),
        }
    }

    /// The watch asks the auth-bootstrap route of the base it was given, never
    /// the relay's `/v1` (which would need a model and a credential) and never
    /// `/health` (which pings the active provider).
    #[test]
    fn the_probe_is_the_bootstrap_route_of_the_plain_base() {
        assert_eq!(
            probe_url("http://192.168.1.10:8181"),
            "http://192.168.1.10:8181/api/auth/status"
        );
        assert_eq!(
            probe_url("https://blazer.example.com/"),
            "https://blazer.example.com/api/auth/status"
        );
        assert_eq!(
            probe_url("wss://blazer.example.com/ws/chat"),
            "https://blazer.example.com/api/auth/status"
        );
    }
}
