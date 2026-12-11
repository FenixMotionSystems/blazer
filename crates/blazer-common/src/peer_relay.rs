//! The wire between a session on one machine and a session on another.
//!
//! The server keeps what each owner is offering: a session with `/remote live`
//! (or `/remote all`) announces itself over `/ws/remote/owner`, and while that
//! link is up the server can hand it a message. This module is a client's half:
//! the list of sessions other machines are offering, and the post that hands
//! one of them a message.
//!
//! Nothing here decides whether a message may enter. The server only carries
//! it; the destination's own `peers.remote` (`ask`, `allow`, `off`) is what
//! says, applied where the person set it. So an `Ok` from [`Relay::send`] is a
//! hand-over to that machine's owner link, never a delivery.
//!
//! One person, several computers: the sessions in the list are theirs, and the
//! caller drops the ones its own installation is announcing.
//!
//! `AGENTS.md`: the server relays, it executes nothing. The `POST
//! /api/peers/send` route (`crates/blazer-server/src/remote.rs`) does nothing
//! but hand a frame to the owner socket of the destination.

use std::time::Duration;

use crate::remote_session::{RemotePeerMessage, REMOTE_ORIGIN};

/// Where a session hands another machine's session a message.
pub const PEER_SEND_PATH: &str = "/api/peers/send";

/// Where a session takes the answers that wait for it: a message to another
/// machine never required being on offer, so its answer cannot either.
pub const PEER_INBOX_PATH: &str = "/api/peers/inbox";

/// The listing that says what each owner is offering, remote ones included.
pub const SESSIONS_PATH: &str = "/api/sessions";

/// How long a request waits for a server. The server is one hop away — a LAN,
/// a tunnel — and a request that hangs is worse than one that fails and says
/// so.
const RELAY_TIMEOUT: Duration = Duration::from_secs(10);

/// A session another owner is announcing, as the server lists it: what makes it
/// a destination here, with the machine that runs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferedSession {
    /// The id that owner announced. It is what a message is addressed to.
    pub id: String,
    /// The name its `list_sessions` gives it (the session's title).
    pub name: String,
    /// The folder it works in, as its last segment.
    pub project: String,
    /// The computer it runs on.
    pub machine: String,
    /// Which installation on that computer owns it.
    pub install_id: String,
    /// Whether it is in the middle of a turn right now.
    pub working: bool,
}

impl OfferedSession {
    /// `machine/name`: how `send_message` addresses it.
    pub fn address(&self) -> String {
        format!("{}/{}", self.machine, self.name)
    }
}

/// The client of the relay: one address, one credential.
pub struct Relay {
    base: String,
    token: String,
    client: reqwest::Client,
}

impl Relay {
    /// A client of its own. The TUI builds one per send, which is rare; a
    /// surface that sends in a loop should hand one in
    /// ([`Relay::with_client`]) instead of rebuilding the CA store each time.
    pub fn new(server_url: &str, token: &str) -> Self {
        Self::with_client(server_url, token, default_client())
    }

    /// A client of its own over an HTTP client the caller already keeps.
    pub fn with_client(server_url: &str, token: &str, client: reqwest::Client) -> Self {
        Self {
            base: crate::auth::normalize_http_base_url(server_url),
            token: token.trim().to_string(),
            client,
        }
    }

    /// The sessions the other owners are offering right now. Empty is a real
    /// answer — nobody is offering anything — and `Err` is the server not
    /// answering or not knowing the route, which the caller reports as such.
    pub async fn offered(&self, timeout: Duration) -> Result<Vec<OfferedSession>, String> {
        let url = format!("{}{}", self.base, SESSIONS_PATH);
        let answer = self
            .client
            .get(&url)
            .bearer_auth(&self.token)
            .timeout(timeout)
            .send()
            .await
            .map_err(|error| format!("could not reach the server: {error}"))?;
        let status = answer.status();
        let body: serde_json::Value = answer
            .json()
            .await
            .map_err(|error| format!("the server did not answer JSON: {error}"))?;
        if !status.is_success() {
            return Err(server_words(&body, status.as_u16()));
        }
        Ok(offered_from_listing(&body))
    }

    /// Hand `message` to the session `to` on its own machine. `Ok(machine)` is
    /// the machine the server handed it to; whether it enters is that
    /// machine's `peers.remote`.
    pub async fn send(&self, to: &str, message: &RemotePeerMessage) -> Result<String, String> {
        let url = format!("{}{}", self.base, PEER_SEND_PATH);
        let answer = self
            .client
            .post(&url)
            .bearer_auth(&self.token)
            .json(&body_of(to, message))
            .timeout(RELAY_TIMEOUT)
            .send()
            .await
            .map_err(|error| format!("could not reach the server: {error}"))?;
        let status = answer.status();
        let body: serde_json::Value = answer
            .json()
            .await
            .map_err(|error| format!("the server did not answer JSON: {error}"))?;
        if !status.is_success() {
            return Err(server_words(&body, status.as_u16()));
        }
        Ok(body
            .get("machine")
            .and_then(|machine| machine.as_str())
            .unwrap_or_default()
            .to_string())
    }

    /// The answers waiting for these sessions, oldest first, with the session
    /// each one is for.
    ///
    /// Taking them is what empties the mailbox: the server hands one over
    /// once. A session takes this on the same link it already keeps, which is
    /// why an answer reaches one that is not on offer at all.
    pub async fn inbox(
        &self,
        sessions: &[String],
        timeout: Duration,
    ) -> Result<Vec<(String, RemotePeerMessage)>, String> {
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}{}{}", self.base, PEER_INBOX_PATH, inbox_query(sessions));
        let answer = self
            .client
            .get(&url)
            .bearer_auth(&self.token)
            .timeout(timeout)
            .send()
            .await
            .map_err(|error| format!("could not reach the server: {error}"))?;
        let status = answer.status();
        let body: serde_json::Value = answer
            .json()
            .await
            .map_err(|error| format!("the server did not answer JSON: {error}"))?;
        if !status.is_success() {
            return Err(server_words(&body, status.as_u16()));
        }
        Ok(inbox_from_answer(&body))
    }
}

/// `?session=a&session=b`, each id written the way a URL writes it.
fn inbox_query(sessions: &[String]) -> String {
    let mut query = String::new();
    for (index, id) in sessions.iter().enumerate() {
        query.push(if index == 0 { '?' } else { '&' });
        query.push_str("session=");
        query.push_str(&urlencoding::encode(id));
    }
    query
}

/// The messages in a `/api/peers/inbox` answer: each one with the session it is
/// for, and a message that does not say who wrote it dropped rather than handed
/// to a session as an anonymous one.
pub fn inbox_from_answer(body: &serde_json::Value) -> Vec<(String, RemotePeerMessage)> {
    body.get("messages")
        .and_then(|messages| messages.as_array())
        .map(|messages| {
            messages
                .iter()
                .filter_map(|row| {
                    let session = row
                        .get("session_id")
                        .and_then(|id| id.as_str())
                        .map(str::trim)
                        .filter(|id| !id.is_empty())?;
                    let message = row.get("message")?;
                    let message: RemotePeerMessage =
                        serde_json::from_value(message.clone()).ok()?;
                    if message.id.trim().is_empty() || message.from_id.trim().is_empty() {
                        return None;
                    }
                    Some((session.to_string(), message))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What `POST /api/peers/send` takes, field by field. Split out so the shape
/// the server reads and the shape this client writes are one thing, and a test
/// can pin it without a socket.
pub fn body_of(to: &str, message: &RemotePeerMessage) -> serde_json::Value {
    serde_json::json!({
        "to": to,
        "id": message.id,
        "from_id": message.from_id,
        "from": message.from,
        "text": message.text,
        "reply_to": message.reply_to,
        "wake": message.wake,
    })
}

/// The sessions in a `/api/sessions` answer that another owner is offering:
/// the live remote ones, with the machine that runs them. A copy whose owner is
/// away is not a destination — there is no link to hand anything to — and the
/// server's own sessions are not another machine's.
pub fn offered_from_listing(listing: &serde_json::Value) -> Vec<OfferedSession> {
    listing
        .get("sessions")
        .and_then(|sessions| sessions.as_array())
        .map(|sessions| {
            sessions
                .iter()
                .filter(|row| row.get("origin").and_then(|origin| origin.as_str()) == Some(REMOTE_ORIGIN))
                .filter(|row| row.get("connected").and_then(|connected| connected.as_bool()) == Some(true))
                .filter_map(|row| {
                    let id = row.get("id").and_then(|id| id.as_str())?.trim().to_string();
                    if id.is_empty() {
                        return None;
                    }
                    let title = row
                        .get("title")
                        .and_then(|title| title.as_str())
                        .map(str::trim)
                        .filter(|title| !title.is_empty())
                        .map(str::to_string);
                    let short: String = id.chars().take(8).collect();
                    let state = row
                        .get("state")
                        .and_then(|state| state.as_str())
                        .unwrap_or_default();
                    Some(OfferedSession {
                        id,
                        name: title.unwrap_or_else(|| format!("sesion-{short}")),
                        project: project_of(row),
                        machine: row
                            .get("machine")
                            .and_then(|machine| machine.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        install_id: row
                            .get("install_id")
                            .and_then(|install| install.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        working: matches!(
                            state,
                            "working" | "waiting_permission" | "waiting_answer"
                        ),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The folder a session works in, as its last segment: `blazer`, `landing`.
fn project_of(row: &serde_json::Value) -> String {
    let dir = row
        .get("project_dir")
        .and_then(|dir| dir.as_str())
        .filter(|dir| !dir.trim().is_empty())
        .or_else(|| row.get("workspace").and_then(|dir| dir.as_str()))
        .unwrap_or_default()
        .trim();
    std::path::Path::new(dir)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| dir.to_string())
}

/// The server's own words for a refusal, or the status when it did not write
/// any: the caller repeats one or the other, never a decision of its own.
fn server_words(body: &serde_json::Value, status: u16) -> String {
    body.get("error")
        .and_then(|error| error.as_str())
        .map(str::trim)
        .filter(|error| !error.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("HTTP {status}"))
}

fn default_client() -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    // The Cloudflare Access service token, when this installation has one: a
    // public hostname refuses a request that cannot identify itself.
    headers.extend(crate::access::header_map());
    reqwest::Client::builder()
        .default_headers(headers)
        .build()
        .expect("a valid peer relay HTTP client")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, title: &str, machine: &str, connected: bool, state: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "title": title,
            "project_dir": "/home/user/proyectos/blazer",
            "origin": REMOTE_ORIGIN,
            "machine": machine,
            "install_id": "inst-portatil",
            "connected": connected,
            "state": state,
        })
    }

    /// The list keeps what can be written to: a session another owner is
    /// offering right now, with the machine that runs it and the project it
    /// works in. Everything else in `/api/sessions` is not a destination.
    #[test]
    fn the_listing_keeps_only_the_sessions_another_machine_is_offering() {
        let listing = serde_json::json!({
            "sessions": [
                row("s1", "Arreglar el build", "portatil", true, "idle"),
                row("s2", "Diseño", "oficina", true, "working"),
                row("s3", "Copiada", "oficina", false, "idle"),
                serde_json::json!({ "id": "local", "title": "Aquí", "state": "idle" }),
            ]
        });

        let offered = offered_from_listing(&listing);

        assert_eq!(offered.len(), 2, "{offered:?}");
        assert_eq!(offered[0].id, "s1");
        assert_eq!(offered[0].address(), "portatil/Arreglar el build");
        assert_eq!(offered[0].project, "blazer");
        assert_eq!(offered[0].install_id, "inst-portatil");
        assert!(!offered[0].working);
        assert!(offered[1].working, "a session in a turn is working");
    }

    /// A title that is missing still names the session, with the same fallback
    /// the announcing side uses.
    #[test]
    fn a_session_without_a_title_is_named_after_its_id() {
        let listing = serde_json::json!({
            "sessions": [{
                "id": "0123456789abcdef",
                "origin": REMOTE_ORIGIN,
                "machine": "oficina",
                "connected": true,
                "workspace": "/home/user/landing",
                "state": "idle"
            }]
        });

        let offered = offered_from_listing(&listing);

        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].name, "sesion-01234567");
        assert_eq!(offered[0].project, "landing");
    }

    /// The look at the inbox is a list of names the server reads back: one
    /// `session=` per id, written the way a URL writes it.
    #[test]
    fn the_inbox_query_names_each_session() {
        let sessions = vec!["a".to_string(), "s2".to_string()];
        assert_eq!(inbox_query(&sessions), "?session=a&session=s2");
        assert_eq!(inbox_query(&[]), "");
    }

    /// The answer is the relay's own message shape, with the session it is for:
    /// who wrote it, what it says and which message it answers all arrive, and a
    /// row that cannot be read as a message is dropped instead of handed over
    /// without an author.
    #[test]
    fn the_inbox_answer_keeps_the_message_and_the_session_it_is_for() {
        let row = |session: &str, id: &str, reply_to: Option<&str>| {
            serde_json::json!({
                "session_id": session,
                "message": {
                    "id": id,
                    "from_id": "b",
                    "from": "casa/fix-build",
                    "text": "no, gracias",
                    "reply_to": reply_to,
                    "wake": false,
                    "ts": "2026-12-11T00:00:00Z",
                },
            })
        };
        let body = serde_json::json!({
            "messages": [
                row("a", "m-2", Some("m-1")),
                row("", "m-3", None),
                row("c", "", None),
            ]
        });

        let taken = inbox_from_answer(&body);

        assert_eq!(taken.len(), 1, "{taken:?}");
        assert_eq!(taken[0].0, "a");
        assert_eq!(taken[0].1.id, "m-2");
        assert_eq!(taken[0].1.from, "casa/fix-build");
        assert_eq!(taken[0].1.text, "no, gracias");
        assert_eq!(taken[0].1.reply_to.as_deref(), Some("m-1"));
        assert!(inbox_from_answer(&serde_json::json!({})).is_empty());
    }

    /// The body is the server's contract: the id travels, so a repeated relay
    /// is one message and a reply can name it.
    #[test]
    fn the_body_carries_who_wrote_it_and_what_it_answers() {
        let message = RemotePeerMessage {
            id: "m-1".into(),
            from_id: "a".into(),
            from: "casa/fix-build".into(),
            text: "traigo un parche".into(),
            reply_to: Some("m-0".into()),
            wake: true,
            ts: "2026-12-06T00:00:00Z".into(),
        };

        let body = body_of("s1", &message);

        assert_eq!(body["to"], "s1");
        assert_eq!(body["id"], "m-1");
        assert_eq!(body["from_id"], "a");
        assert_eq!(body["from"], "casa/fix-build");
        assert_eq!(body["text"], "traigo un parche");
        assert_eq!(body["reply_to"], "m-0");
        assert_eq!(body["wake"], true);
    }
}
