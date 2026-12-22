//! The other Blazer processes of this computer: another window, the host that
//! runs the headless agents. They find each other and talk with no server and
//! nobody in the middle.
//!
//! Each process opens a **door**: a local socket (a named pipe on Windows) that
//! only answers two things, «what sessions do you have» and «this message is
//! for one of them». It leaves a **record** saying where the door is in one
//! folder every process of the same `~/.blazer` reads, and that folder is the
//! whole directory: there is no registry process to start, to find or to lose.
//!
//! Three rules:
//!
//! * **Nobody is asked until somebody wants to know.** `list_sessions` and
//!   `send_message` look around; nothing runs on a timer.
//! * **The record carries a credential** and lives in a folder only this user
//!   can open. A process of another account can see a socket or a pipe name;
//!   without the record it cannot say anything through it.
//! * **A door nobody answers is taken down** by whoever knocks: a window that
//!   was killed leaves its record behind, and the next look cleans it.
//!
//! What a message is, and what happens to it when it arrives, is not decided
//! here: that is `blazer_core::peer_sessions`, the same for a session next to
//! this one and for one on another computer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use blazer_common::remote_session::RemotePeerMessage;
use blazer_core::peer_sessions::{
    Neighbours, PeerHome, PeerMessage, PeerRefusal, PeerRegistration, PeerSend, PeerSessions,
    PeerState,
};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::host::{
    connect_at, read_request_line, restrict_to_this_user, tokens_match, write_json, AsyncStream,
    Listener,
};

/// How long a window has to say what it has open. It is a local round trip to a
/// process that answers from memory; one that is hung must not hold the others.
const LOOK_TIMEOUT: Duration = Duration::from_millis(700);

/// How long a window has to say what it did with a message.
const MESSAGE_TIMEOUT: Duration = Duration::from_secs(5);

/// `[peers] local`: whether this process and the other windows of this computer
/// see each other. Nothing said means yes; a word nobody knows means no, because
/// a typo must never open a door.
pub fn allowed(setting: Option<&str>) -> bool {
    match setting.map(str::trim).filter(|value| !value.is_empty()) {
        None => true,
        Some(value) => matches!(
            value.to_lowercase().as_str(),
            "allow" | "on" | "yes" | "si" | "sí"
        ),
    }
}

/// Which of its sessions a process shows to the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    /// Every one: a window with a person in front, who can come back to any.
    Everything,
    /// The ones in the middle of a turn. A headless agent that finished is
    /// driven by whoever launched it, and its host leaves when nothing runs: a
    /// message queued there would be read by nobody.
    OnlyWorking,
}

/// Where the records and the sockets live.
#[derive(Clone, Debug)]
pub struct Places {
    records: PathBuf,
    /// Apart from the records: a Unix socket path holds about 108 bytes, and a
    /// home folder can be longer than that.
    #[cfg_attr(windows, allow(dead_code))]
    sockets: PathBuf,
}

impl Places {
    pub fn of_this_user() -> Self {
        Self {
            records: blazer_core::blazer_dir().join("peers").join("live"),
            #[cfg(unix)]
            sockets: crate::host::socket_folder(),
            #[cfg(not(unix))]
            sockets: PathBuf::new(),
        }
    }

    #[cfg(test)]
    fn in_dir(dir: &Path) -> Self {
        Self {
            records: dir.join("live"),
            sockets: dir.to_path_buf(),
        }
    }

    fn address_for(&self, id: &str) -> String {
        #[cfg(unix)]
        {
            self.sockets
                .join(format!("w-{id}.sock"))
                .to_string_lossy()
                .into_owned()
        }
        #[cfg(windows)]
        {
            format!(r"\\.\pipe\blazer-window-{id}")
        }
    }
}

/// What a process leaves for the others to find it by.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    pid: u32,
    address: String,
    token: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Order {
    token: String,
    #[serde(flatten)]
    request: Request,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    Sessions,
    Message {
        to: String,
        message: RemotePeerMessage,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Answer {
    Sessions {
        machine: String,
        sessions: Vec<Row>,
    },
    Outcome {
        outcome: PeerSend,
    },
    Error {
        message: String,
    },
}

/// One session as its process shows it: names and states, never its history.
#[derive(Debug, Serialize, Deserialize)]
struct Row {
    id: String,
    name: String,
    project: String,
    /// The folder it works in, for the shared-worktree notice (encargo 272).
    /// Absent in a record an older process wrote: `None`, and the notice
    /// simply cannot compare that session.
    #[serde(default)]
    cwd: Option<String>,
    state: PeerState,
}

/// This process's door. While it lives the other windows can find it; dropping
/// it takes it down.
pub struct Door {
    record: PathBuf,
    #[cfg(unix)]
    socket: PathBuf,
    serving: tokio::task::JoinHandle<()>,
}

impl Door {
    /// Open a door for the sessions of `peers`, and give `peers` the way to
    /// everybody else's. Needs a tokio runtime.
    pub fn open(places: Places, peers: Arc<PeerSessions>, shows: Shows) -> Result<Self> {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let address = places.address_for(&id[..16]);
        let token = format!("{}{id}", uuid::Uuid::new_v4().simple());
        restrict_to_this_user(&places.records)?;
        let listener = Listener::bind_at(&address)?;
        // The record last: whoever reads it finds somebody listening.
        let record = places.records.join(format!("{id}.json"));
        let text = serde_json::to_vec(&Record {
            pid: std::process::id(),
            address: address.clone(),
            token: token.clone(),
        })?;
        blazer_common::auth::write_secret_file(&record, &text)
            .with_context(|| format!("could not write {}", record.display()))?;

        peers.set_neighbours(Arc::new(Around {
            records: places.records,
            own: record.clone(),
            doors: Arc::default(),
        }));
        Ok(Self {
            record,
            #[cfg(unix)]
            socket: PathBuf::from(address),
            serving: tokio::spawn(serve(listener, token, peers, shows)),
        })
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.serving.abort();
        let _ = std::fs::remove_file(&self.record);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.socket);
    }
}

async fn serve(listener: Listener, token: String, peers: Arc<PeerSessions>, shows: Shows) {
    let token: Arc<str> = token.into();
    loop {
        match listener.accept().await {
            Ok(stream) => {
                let token = Arc::clone(&token);
                let peers = Arc::clone(&peers);
                tokio::spawn(async move {
                    let served =
                        tokio::time::timeout(MESSAGE_TIMEOUT, attend(stream, &token, &peers, shows))
                            .await;
                    if let Ok(Err(error)) = served {
                        tracing::debug!(target: "blazer::peers", "another window's visit ended: {error:#}");
                    }
                });
            }
            Err(error) => {
                tracing::warn!(target: "blazer::peers", "the door to the other windows failed: {error:#}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

/// One visit: one line in, one line out.
async fn attend(
    mut stream: Box<dyn AsyncStream>,
    token: &str,
    peers: &PeerSessions,
    shows: Shows,
) -> Result<()> {
    let Some(line) = read_request_line(stream.as_mut()).await? else {
        return Ok(());
    };
    let answer = match serde_json::from_str::<Order>(&line) {
        Ok(order) if tokens_match(token, &order.token) => reply(order.request, peers, shows),
        Ok(_) => Answer::Error {
            message: "that is not this window's credential".into(),
        },
        Err(error) => Answer::Error {
            message: format!("this version does not understand the request: {error}"),
        },
    };
    write_json(stream.as_mut(), &answer).await
}

fn reply(request: Request, peers: &PeerSessions, shows: Shows) -> Answer {
    // The same list answers both questions: a message only enters a session the
    // others can see.
    let mut shown = peers.shown_outside();
    shown.retain(|peer| shows == Shows::Everything || peer.state == PeerState::Working);
    match request {
        Request::Sessions => Answer::Sessions {
            machine: blazer_common::client_identity::machine_name(),
            sessions: shown
                .into_iter()
                .map(|peer| Row {
                    id: peer.id,
                    name: peer.name,
                    project: peer.project,
                    cwd: peer.cwd,
                    state: peer.state,
                })
                .collect(),
        },
        Request::Message { to, message } => Answer::Outcome {
            outcome: if shown.iter().any(|peer| peer.id == to) {
                peers.receive_neighbour(&to, message)
            } else {
                PeerSend::Refused {
                    reason: PeerRefusal::Gone,
                }
            },
        },
    }
}

/// The way from this process to the others.
struct Around {
    records: PathBuf,
    /// This process's own record: nobody looks for themselves.
    own: PathBuf,
    /// Session → the door of the process that runs it, as of the last look.
    doors: Arc<Mutex<HashMap<String, (PathBuf, Record)>>>,
}

impl Neighbours for Around {
    fn sessions(&self) -> BoxFuture<'static, Vec<PeerRegistration>> {
        let (records, own) = (self.records.clone(), self.own.clone());
        let doors = Arc::clone(&self.doors);
        Box::pin(async move {
            let looks = records_in(&records)
                .into_iter()
                .filter(|path| *path != own)
                .map(|path| async move {
                    let record = read_record(&path)?;
                    let answer = ask(&path, &record, Request::Sessions, LOOK_TIMEOUT).await;
                    match answer {
                        Ok(Answer::Sessions { machine, sessions }) => {
                            Some(((path, record), machine, sessions))
                        }
                        Ok(_) => None,
                        Err(error) => {
                            tracing::debug!(target: "blazer::peers", pid = record.pid, "another window did not answer: {error:#}");
                            None
                        }
                    }
                });
            let mut found = Vec::new();
            let mut known = HashMap::new();
            for (door, machine, sessions) in
                futures::future::join_all(looks).await.into_iter().flatten()
            {
                for row in sessions {
                    known.insert(row.id.clone(), door.clone());
                    found.push(PeerRegistration {
                        id: row.id,
                        name: row.name,
                        project: row.project,
                        cwd: row.cwd,
                        machine: machine.clone(),
                        home: PeerHome::Machine,
                        state: row.state,
                    });
                }
            }
            if let Ok(mut doors) = doors.lock() {
                *doors = known;
            }
            found
        })
    }

    fn deliver(&self, message: PeerMessage) -> BoxFuture<'static, PeerSend> {
        let door = self
            .doors
            .lock()
            .ok()
            .and_then(|doors| doors.get(&message.to_id).cloned());
        Box::pin(async move {
            let refused = |why: String| PeerSend::Refused {
                reason: PeerRefusal::NoAnswer {
                    address: message.to.clone(),
                    why,
                },
            };
            let Some((path, record)) = door else {
                return refused("it is not open any more".into());
            };
            let request = Request::Message {
                to: message.to_id.clone(),
                message: RemotePeerMessage {
                    id: message.id.clone(),
                    from_id: message.from_id.clone(),
                    from: message.from.clone(),
                    text: message.text.clone(),
                    reply_to: message.reply_to.clone(),
                    wake: message.wake,
                    ts: message.ts.clone(),
                },
            };
            match ask(&path, &record, request, MESSAGE_TIMEOUT).await {
                Ok(Answer::Outcome { outcome }) => outcome,
                Ok(Answer::Error { message }) => refused(message),
                Ok(Answer::Sessions { .. }) => refused("it answered something else".into()),
                Err(error) => refused(format!("{error:#}")),
            }
        })
    }
}

fn records_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "json"))
        .collect()
}

fn read_record(path: &Path) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Knock on a door, say one thing and read the answer. When nobody is there any
/// more, what it left behind goes too.
async fn ask(path: &Path, record: &Record, request: Request, patience: Duration) -> Result<Answer> {
    let visit = async {
        let mut stream = match connect_at(&record.address).await {
            Ok(stream) => stream,
            Err(error) => {
                if nobody_there(&error) {
                    let _ = std::fs::remove_file(path);
                    #[cfg(unix)]
                    let _ = std::fs::remove_file(&record.address);
                    return Err(anyhow!("it is not open any more"));
                }
                return Err(error.into());
            }
        };
        let order = Order {
            token: record.token.clone(),
            request,
        };
        write_json(stream.as_mut(), &order).await?;
        let line = read_request_line(stream.as_mut())
            .await?
            .ok_or_else(|| anyhow!("it closed without answering"))?;
        serde_json::from_str(&line).context("its version of Blazer answers in another way")
    };
    tokio::time::timeout(patience, visit)
        .await
        .map_err(|_| anyhow!("it did not answer in time, so it may or may not have arrived"))?
}

/// The system saying that nobody listens at an address, for sure: a window that
/// is busy or slow is not one that left.
fn nobody_there(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Window {
        peers: Arc<PeerSessions>,
        door: Door,
    }

    fn window(dir: &Path, shows: Shows, sessions: &[(&str, &str)]) -> Window {
        let peers = Arc::new(PeerSessions::default());
        for (id, name) in sessions {
            peers.register(PeerRegistration {
                machine: blazer_common::client_identity::machine_name(),
                ..PeerRegistration::local(*id, *name, "blazer")
            });
        }
        let door = Door::open(Places::in_dir(dir), Arc::clone(&peers), shows).expect("a door");
        Window { peers, door }
    }

    fn here(name: &str) -> String {
        format!("{}/{name}", blazer_common::client_identity::machine_name())
    }

    /// The whole road, through a real socket: found, written to, and answered
    /// by the address the message carries.
    #[tokio::test]
    async fn two_windows_write_to_each_other_without_a_server() {
        let dir = tempfile::tempdir().unwrap();
        let one = window(dir.path(), Shows::Everything, &[("a", "fix-build")]);
        let two = window(dir.path(), Shows::Everything, &[("b", "diseño")]);
        let (tx, mut reads) = tokio::sync::mpsc::unbounded_channel();
        two.peers.bind_live("b", tx);

        let said = one
            .peers
            .send_and_report("a", &here("diseño"), "¿lo miras?", false, None)
            .await;
        assert!(said.starts_with("Delivered to"), "{said}");
        let message = reads.recv().await.unwrap();
        assert_eq!(message.text, "¿lo miras?");
        assert_eq!(message.from, here("fix-build"));

        // The answer, to the address it came with.
        let said = two
            .peers
            .send_and_report("b", &message.from, "mirado", false, Some(&message.id))
            .await;
        assert!(said.starts_with("Queued for"), "{said}");
    }

    /// The outcome is the other window's own, not «it left».
    #[tokio::test]
    async fn the_sender_is_told_what_happened_on_the_other_side() {
        let dir = tempfile::tempdir().unwrap();
        let one = window(dir.path(), Shows::Everything, &[("a", "fix-build")]);
        let two = window(dir.path(), Shows::Everything, &[("b", "diseño")]);
        let (tx, mut woken) = tokio::sync::mpsc::unbounded_channel();
        two.peers.set_waker("b", tx);
        let say = |text: &'static str| {
            let peers = Arc::clone(&one.peers);
            async move {
                peers
                    .send_and_report("a", &here("diseño"), text, true, None)
                    .await
            }
        };

        assert!(say("despierta").await.contains("asked for a new turn"));
        assert_eq!(woken.recv().await.unwrap().text, "despierta");
        assert!(say("despierta").await.starts_with("Dropped:"));
    }

    #[tokio::test]
    async fn a_window_that_closes_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let one = window(dir.path(), Shows::Everything, &[("a", "fix-build")]);
        let two = window(dir.path(), Shows::Everything, &[("b", "diseño")]);
        one.peers.look_around().await;
        assert_eq!(one.peers.list().len(), 2);

        drop(two.door);

        one.peers.look_around().await;
        assert_eq!(one.peers.list().len(), 1);
        assert_eq!(records_in(&dir.path().join("live")).len(), 1);
    }

    /// Killed, not closed: nobody ran its cleanup.
    #[tokio::test]
    async fn the_record_of_a_killed_window_is_taken_down_by_the_next_look() {
        let dir = tempfile::tempdir().unwrap();
        let one = window(dir.path(), Shows::Everything, &[("a", "fix-build")]);
        let places = Places::in_dir(dir.path());
        let dead = dir.path().join("live").join("dead.json");
        let record = Record {
            pid: 1,
            address: places.address_for("dead"),
            token: "x".into(),
        };
        std::fs::write(&dead, serde_json::to_vec(&record).unwrap()).unwrap();

        one.peers.look_around().await;

        assert!(!dead.exists());
        assert!(one.door.record.exists(), "its own stays");
    }

    #[tokio::test]
    async fn without_the_credential_a_window_says_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let two = window(dir.path(), Shows::Everything, &[("b", "diseño")]);
        let mut record = read_record(&two.door.record).unwrap();
        record.token = "guessed".into();

        let answer = ask(&two.door.record, &record, Request::Sessions, MESSAGE_TIMEOUT)
            .await
            .unwrap();

        assert!(matches!(answer, Answer::Error { .. }), "{answer:?}");
        assert!(two.door.record.exists());
    }

    /// The folder holds credentials: other accounts of the computer stay out.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_records_are_for_this_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let one = window(dir.path(), Shows::Everything, &[]);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&one.door.record), 0o600);
        assert_eq!(mode(one.door.record.parent().unwrap()), 0o700);
    }

    /// A sub-agent answers to the session that launched it, not to the room.
    #[tokio::test]
    async fn a_windows_sub_agents_are_not_shown_to_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let one = window(dir.path(), Shows::Everything, &[("a", "fix-build")]);
        let two = window(dir.path(), Shows::Everything, &[("b", "diseño"), ("s", "buscador")]);
        two.peers.keep_inside("s");

        one.peers.look_around().await;

        assert!(one.peers.get("b").is_some());
        assert!(one.peers.get("s").is_none());
        assert_eq!(two.peers.list().len(), 2, "its own window still knows it");
    }

    /// A headless agent that finished belongs to whoever launched it.
    #[tokio::test]
    async fn a_host_only_shows_the_agents_that_are_working() {
        let dir = tempfile::tempdir().unwrap();
        let one = window(dir.path(), Shows::Everything, &[("a", "fix-build")]);
        let host = window(dir.path(), Shows::OnlyWorking, &[("b", "terminado"), ("c", "activo")]);
        host.peers.set_state("c", PeerState::Working);

        one.peers.look_around().await;
        assert!(one.peers.get("b").is_none());
        assert!(one.peers.get("c").is_some());

        // It finished between the look and the message.
        host.peers.set_state("c", PeerState::Idle);
        let gone = reply(
            Request::Message {
                to: "c".into(),
                message: RemotePeerMessage {
                    id: "m".into(),
                    from_id: "a".into(),
                    from: here("fix-build"),
                    text: "hola".into(),
                    reply_to: None,
                    wake: false,
                    ts: String::new(),
                },
            },
            &host.peers,
            Shows::OnlyWorking,
        );
        assert!(
            matches!(
                gone,
                Answer::Outcome {
                    outcome: PeerSend::Refused { .. }
                }
            ),
            "{gone:?}"
        );
    }

    #[test]
    fn a_typo_never_opens_the_door() {
        assert!(allowed(None));
        assert!(allowed(Some(" ")));
        assert!(allowed(Some("Allow")));
        assert!(!allowed(Some("off")));
        assert!(!allowed(Some("alow")));
    }
}
