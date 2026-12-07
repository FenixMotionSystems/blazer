//! Remote control of a session that runs somewhere else.
//!
//! A session's owner — the TUI, the only surface that offers one — announces
//! it here, sends each finished step already translated to `ServerMessage`,
//! and answers orders that arrive from a browser. The server only relays: it
//! executes nothing and calls no model for these sessions (`AGENTS.md`).
//!
//! Two directions, two enums:
//!
//! - [`RemoteOwnerMessage`]: owner → server (announce, state, steps, snapshot).
//! - [`RemoteOwnerCommand`]: server → owner (an order typed elsewhere, and the
//!   request for the conversation so far when somebody starts watching).
//!
//! The browser's own vocabulary is the ordinary one: it receives
//! `ServerMessage` frames exactly as it does for a session living on the
//! server, and sends `ClientMessage`. That is deliberate — the web needs no
//! second format to follow a session on somebody's PC.

use serde::{Deserialize, Serialize};

use crate::protocol::{ChatMessage, ClientMessage, ServerMessage};

/// Where an owner registers the sessions it is offering.
pub const REMOTE_OWNER_PATH: &str = "/ws/remote/owner";

/// The origin the session list and the web use for sessions whose owner is
/// another computer. One spelling, because the server's listing, the web and
/// each computer's picker all compare against it.
pub const REMOTE_ORIGIN: &str = "remote";

/// `/ws/remote/watch/{session_id}` — one browser per connection.
pub const REMOTE_WATCH_PATH_PREFIX: &str = "/ws/remote/watch/";

/// What the session is doing, as the list and the watchers show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteSessionState {
    /// Not running a turn and not waiting on anybody: finished, or never
    /// started.
    Idle,
    Working,
    WaitingPermission,
    WaitingAnswer,
}

impl RemoteSessionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::WaitingPermission => "waiting_permission",
            Self::WaitingAnswer => "waiting_answer",
        }
    }
}

/// How a session presents itself to the server when its owner connects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteSessionInfo {
    pub session_id: String,
    pub title: String,
    /// The computer's name ("workstation", "portatil"), so the list can say where
    /// the work actually is.
    pub machine: String,
    /// The folder the session works in on that computer.
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The permission mode the session is in — `chat`, `ask`, `edit`, `auto`,
    /// `yolo` or `plan`, the same names the TUI's picker uses.
    ///
    /// It travels with the offer because the browser shows it (and changes it
    /// from the phone), and a watcher that joined would otherwise open a
    /// `yolo` session labelled "Chat" and draw the wrong switches. Absent from
    /// an owner that predates it, and then it is `chat`, which is what the web
    /// used to assume for every remote session.
    #[serde(default = "default_permission_mode")]
    pub permission_mode: String,
    /// Which installation of Blazer on that computer owns it
    /// (`blazer-common/src/client_identity.rs`). Two TUIs on the same machine
    /// are still two owners, and a copy says which one wrote it.
    #[serde(default)]
    pub install_id: String,
    /// The owner number the announcer believes it holds, when it knows one.
    /// `0` means it never got one: a first offer, or a process that lost its
    /// memory. Ownership moving (`/take`) hands out the next number, and an
    /// offer carrying an older one is the owner that has not heard the news
    /// yet — the server refuses it instead of giving it the session back.
    #[serde(default)]
    pub owner_epoch: u64,
    pub state: RemoteSessionState,
}

fn default_permission_mode() -> String {
    "chat".to_string()
}

/// A message from a session on another machine, as the server relays it.
///
/// The server only carries it: whether it may enter is the destination
/// machine's own `peers.remote` policy, applied there when the owner receives
/// this frame. Only the destination knows how its session is called and
/// registered, so the `to_*` half is filled in there, never here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePeerMessage {
    /// The sender's id for the message. Kept, so a reply can name it and the
    /// receiving side's duplicate guard sees the same message twice as one.
    pub id: String,
    /// The sending session's id on its own machine.
    pub from_id: String,
    /// `machine/name`, the sender's address as its `list_sessions` shows it.
    pub from: String,
    pub text: String,
    /// The message this one answers, when it answers one.
    #[serde(default)]
    pub reply_to: Option<String>,
    /// Whether the sender wants a stopped session started.
    #[serde(default)]
    pub wake: bool,
    pub ts: String,
}

/// Frames the owner sends. One connection carries every session that owner is
/// offering: the TUI announces its open ones, the host will announce its
/// agents.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteOwnerMessage {
    /// This session is on offer. Sent again after a reconnect.
    Announce { session: RemoteSessionInfo },
    /// What it is doing now. Only changes are sent.
    State {
        session_id: String,
        state: RemoteSessionState,
    },
    /// The permission mode it is in now. Only changes are sent, for the same
    /// reason: the browser already has the one that came with the offer.
    Mode { session_id: String, mode: String },
    /// Each finished step, already in the browser's own vocabulary. Never the
    /// letter-by-letter drip: a whole message, a tool with its result, a
    /// question, a permission, a change of state.
    Step {
        session_id: String,
        messages: Vec<ServerMessage>,
    },
    /// The conversation so far, in answer to
    /// [`RemoteOwnerCommand::SendSnapshot`].
    Snapshot {
        session_id: String,
        title: String,
        messages: Vec<ChatMessage>,
    },
    /// The session is no longer on offer: closed, or remote turned off.
    Gone { session_id: String },
    /// In answer to [`RemoteOwnerCommand::Release`]: this owner stopped its
    /// turn, uploaded the copy as it stands and is not writing this session
    /// any more. The server moves the owner number on this, so the copy that
    /// came just before it is written under the number that was still its own.
    Released { session_id: String },
    /// With a copy (`/remote keep`): the whole session folder as it stands
    /// after a turn, and the conversation the browser last saw.
    ///
    /// The folder travels packed (`<id>/conversation.jsonl`, `<id>/assets/…`)
    /// so the copy on the server is an ordinary session there: the list, the
    /// archive and the delete work on it without a second storage.
    ///
    /// `owner_epoch` is the number the server told this owner to write under.
    /// An upload carrying an older one is refused: two computers never write
    /// the same session, even if one of them was offline when ownership moved.
    Copy {
        session_id: String,
        owner_epoch: u64,
        machine: String,
        install_id: String,
        /// Base64 of the `.tar.zst` bundle.
        bundle: String,
        /// From the last compaction on, exactly like the snapshot a watcher
        /// gets while the owner is here.
        messages: Vec<ChatMessage>,
    },
}

/// Why a copy came back: the number it was written under is no longer the
/// session's, so somebody else owns it now.
pub const STALE_OWNER_REASON: &str =
    "this session was written by another owner since; reload it before uploading again";

/// Frames the server sends to the owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteOwnerCommand {
    /// Somebody typed this from the web. The owner treats it as if it had been
    /// typed on the computer itself.
    Order {
        session_id: String,
        order: ClientMessage,
    },
    /// Somebody just started watching: send the conversation from the last
    /// compaction on.
    SendSnapshot { session_id: String },
    /// The owner number this session is being written under. Sent when the
    /// offer is accepted and again whenever ownership moves: a copy uploaded
    /// with a number the server does not hold is refused.
    Epoch { session_id: String, epoch: u64 },
    /// A copy did not land: the number it carried is not the session's any
    /// more. The owner reloads before uploading again; it never writes over
    /// another owner's copy.
    CopyRefused { session_id: String, reason: String },
    /// Somebody asked for this session from another computer: stop the turn if
    /// there is one, upload the copy as it stands, and answer with
    /// [`RemoteOwnerMessage::Released`]. From then on this owner only reads.
    Release { session_id: String },
    /// A message from a session on another machine, for one of the sessions
    /// this owner has on offer.
    ///
    /// Not an order: the server only relays it, and the owner applies its own
    /// `peers.remote` policy (`ask`, `allow`, `off`) before it reaches the
    /// agent, exactly as it does for a message from a local peer.
    Peer {
        session_id: String,
        message: RemotePeerMessage,
    },
    /// This offer lost: since this process last held the session, ownership
    /// moved to another computer. The session is read-only here now, and the
    /// steps that never left this computer are offered as a session of their
    /// own — two histories never mix.
    NotOwner {
        session_id: String,
        epoch: u64,
        machine: String,
    },
    Pong,
}

/// The `Copy` frame's bundle as bytes: the server writes it, the owner builds
/// it. Base64 because the frame is JSON and the bundle is compressed bytes.
pub fn decode_bundle(bundle: &str) -> std::result::Result<Vec<u8>, String> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(bundle.trim())
        .map_err(|error| format!("unreadable bundle: {error}"))
}

pub fn encode_bundle(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The reason a losing order comes back with: the same words the browser is
/// shown.
pub const ALREADY_RESOLVED_REASON: &str = "already answered by another watcher";

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser's vocabulary is the ordinary one: a step is an ordinary
    /// `ServerMessage`, so the web needs no second reader.
    #[test]
    fn a_step_carries_the_ordinary_server_messages() {
        let frame = RemoteOwnerMessage::Step {
            session_id: "s1".into(),
            messages: vec![ServerMessage::ToolRequest {
                id: "t1".into(),
                name: "ReadFile".into(),
                args: serde_json::json!({ "path": "a" }),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                session_id: "s1".into(),
            }],
        };
        let value = serde_json::to_value(&frame).expect("serialize");
        assert_eq!(value["type"], "step");
        assert_eq!(value["session_id"], "s1");
        assert_eq!(value["messages"][0]["type"], "tool_request");
        assert_eq!(value["messages"][0]["name"], "ReadFile");
    }

    #[test]
    fn an_announcement_names_the_computer_and_the_state() {
        let frame = RemoteOwnerMessage::Announce {
            session: RemoteSessionInfo {
                session_id: "s1".into(),
                title: "Arreglar el build".into(),
                machine: "workstation".into(),
                workspace: "/home/user/proyectos/blazer".into(),
                model: Some("deepseek".into()),
                permission_mode: "yolo".into(),
                install_id: "inst-workstation".into(),
                owner_epoch: 0,
                state: RemoteSessionState::Working,
            },
        };
        let value = serde_json::to_value(&frame).expect("serialize");
        assert_eq!(value["type"], "announce");
        assert_eq!(value["session"]["machine"], "workstation");
        assert_eq!(value["session"]["state"], "working");
        assert_eq!(value["session"]["permission_mode"], "yolo");
    }

    /// An announcement from an owner that predates the mode is a chat session
    /// — what the web assumed for every remote session before it was sent.
    #[test]
    fn an_announcement_without_a_mode_is_a_chat_session() {
        let value = serde_json::json!({
            "session_id": "s1",
            "title": "Arreglar el build",
            "machine": "workstation",
            "workspace": "/w",
            "state": "working"
        });
        let info: RemoteSessionInfo = serde_json::from_value(value).expect("deserialize");
        assert_eq!(info.permission_mode, "chat");
    }

    /// A mode change is its own frame, with the names the picker uses.
    #[test]
    fn a_mode_change_travels_as_its_own_frame() {
        let frame = RemoteOwnerMessage::Mode {
            session_id: "s1".into(),
            mode: "plan".into(),
        };
        let value = serde_json::to_value(&frame).expect("serialize");
        assert_eq!(value["type"], "mode");
        assert_eq!(value["session_id"], "s1");
        assert_eq!(value["mode"], "plan");
    }

    /// Every state the list can show has a stable spelling on the wire.
    #[test]
    fn the_states_are_spelled_for_the_web() {
        for (state, spelled) in [
            (RemoteSessionState::Idle, "idle"),
            (RemoteSessionState::Working, "working"),
            (RemoteSessionState::WaitingPermission, "waiting_permission"),
            (RemoteSessionState::WaitingAnswer, "waiting_answer"),
        ] {
            assert_eq!(state.as_str(), spelled);
            assert_eq!(
                serde_json::to_value(state).expect("serialize"),
                serde_json::json!(spelled)
            );
            let back: RemoteSessionState =
                serde_json::from_value(serde_json::json!(spelled)).expect("deserialize");
            assert_eq!(back, state);
        }
    }

    #[test]
    fn an_order_carries_an_ordinary_client_message() {
        let frame = RemoteOwnerCommand::Order {
            session_id: "s1".into(),
            order: ClientMessage::StopGeneration {
                session_id: Some("s1".into()),
            },
        };
        let value = serde_json::to_value(&frame).expect("serialize");
        assert_eq!(value["type"], "order");
        assert_eq!(value["order"]["type"], "stop_generation");
    }

    /// The owner's answer to a snapshot request travels back whole.
    #[test]
    fn a_snapshot_carries_the_conversation_whole() {
        let frame = RemoteOwnerMessage::Snapshot {
            session_id: "s1".into(),
            title: "Arreglar el build".into(),
            messages: vec![ChatMessage::new_user("hola".into())],
        };
        let value = serde_json::to_value(&frame).expect("serialize");
        assert_eq!(value["type"], "snapshot");
        assert_eq!(value["messages"][0]["content"], "hola");
    }

    /// Taking the session from another computer: the server asks its owner to
    /// let go, the owner answers when it has uploaded what it had, and an offer
    /// that lost is told so with the number and the computer that has it now.
    #[test]
    fn taking_the_session_has_its_own_orders_and_answers() {
        let release = serde_json::to_value(&RemoteOwnerCommand::Release {
            session_id: "s1".into(),
        })
        .expect("serialize");
        assert_eq!(release["type"], "release");
        assert_eq!(release["session_id"], "s1");

        let released = serde_json::to_value(&RemoteOwnerMessage::Released {
            session_id: "s1".into(),
        })
        .expect("serialize");
        assert_eq!(released["type"], "released");

        let refused = serde_json::to_value(&RemoteOwnerCommand::NotOwner {
            session_id: "s1".into(),
            epoch: 2,
            machine: "portatil".into(),
        })
        .expect("serialize");
        assert_eq!(refused["type"], "not_owner");
        assert_eq!(refused["epoch"], 2);
        assert_eq!(refused["machine"], "portatil");
    }

    /// A peer message crosses as a frame of its own, never as an order from
    /// the person: the owner is what applies `peers.remote`, and the web has
    /// no words for it.
    #[test]
    fn a_peer_message_crosses_as_its_own_frame() {
        let frame = RemoteOwnerCommand::Peer {
            session_id: "s1".into(),
            message: RemotePeerMessage {
                id: "m-1".into(),
                from_id: "b".into(),
                from: "casa/fix-build".into(),
                text: "traigo un parche".into(),
                reply_to: Some("m-0".into()),
                wake: true,
                ts: "2026-12-06T00:00:00Z".into(),
            },
        };
        let value = serde_json::to_value(&frame).expect("serialize");
        assert_eq!(value["type"], "peer");
        assert_eq!(value["session_id"], "s1");
        assert_eq!(value["message"]["from"], "casa/fix-build");
        assert_eq!(value["message"]["reply_to"], "m-0");

        let back: RemoteOwnerCommand = serde_json::from_value(value).expect("deserialize");
        match back {
            RemoteOwnerCommand::Peer {
                session_id,
                message,
            } => {
                assert_eq!(session_id, "s1");
                assert_eq!(message.text, "traigo un parche");
                assert!(message.wake);
            }
            other => panic!("a peer message is not an order: {other:?}"),
        }
    }

    /// An offer from an owner that predates the number says nothing about it,
    /// and the server treats that as "I hold no number".
    #[test]
    fn an_offer_without_a_number_holds_none() {
        let value = serde_json::json!({
            "session_id": "s1",
            "title": "Arreglar el build",
            "machine": "workstation",
            "workspace": "/w",
            "state": "working"
        });
        let info: RemoteSessionInfo = serde_json::from_value(value).expect("deserialize");
        assert_eq!(info.owner_epoch, 0);
    }
}
