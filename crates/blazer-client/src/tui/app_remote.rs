//! `/remote`: offering this process's sessions to the web.
//!
//! The work never leaves the computer. What leaves is a *step*: a whole
//! message, a tool with its result, a question, a permission, a change of
//! state — never the letter-by-letter drip, which stays on the screen in front
//! of the person. Orders travel the other way and are treated as if they had
//! been typed here.
//!
//! Two switches, and their difference is on purpose:
//!
//! - `/remote` (or `/remote live`) offers **this session**, in memory. Closing
//!   the TUI forgets it, and nothing of it is written anywhere. That is what
//!   "en vivo" means.
//! - `/remote all` is a setting: `[remote] all` in `client.toml`. Every session
//!   this client opens is offered from birth, and the ones already open are
//!   offered too. `/remote all off` clears it.
//!
//! The link itself (`crate::remote_link`) knows nothing about the TUI; it is
//! still the TUI's channel. Nothing else offers sessions: the agents the host
//! starts are local and throwaway (30-11, 07-12), they are never announced,
//! and `agent_list` is where they are seen.

use super::*;
use crate::remote_link::RemoteLink;
use crate::tui::session_state::TuiSessionState;
use blazer_common::protocol::ServerMessage;
use blazer_common::remote_session::{
    RemoteOwnerCommand, RemoteSessionInfo, RemoteSessionState,
};
use std::collections::HashMap;

/// One session this process offers to the server.
#[derive(Clone, Debug)]
pub(super) struct Offered {
    /// The id the server knows it by: the TUI's own key.
    pub id: String,
    /// With a copy (`/remote keep`): after each turn the session is uploaded
    /// and stored next to the server's own, so it survives this process.
    pub keep: bool,
}

/// What `/remote` has turned on in this process.
#[derive(Default)]
pub(crate) struct RemoteControl {
    /// Session key → what the server was told about it.
    offered: HashMap<String, Offered>,
    /// The number the server says this owner writes its copy under. Sent with
    /// every copy; the server refuses an upload carrying another one.
    epoch: HashMap<String, u64>,
    /// The link, once a server is configured and something is offered.
    link: Option<RemoteLink>,
    /// The last state told to the server for each session, so only changes
    /// travel.
    last_state: HashMap<String, RemoteSessionState>,
    /// The last permission mode told to the server, for the same reason.
    last_mode: HashMap<String, String>,
    /// The id of the last question asked in each session, so an answer coming
    /// back from the web is matched to the question it belongs to.
    last_ask: HashMap<String, String>,
}

impl RemoteControl {
    pub(super) fn is_offered(&self, key: &str) -> bool {
        self.offered.contains_key(key)
    }

    /// Whether anything at all is offered: the run loop's cheap gate before it
    /// does any remote work.
    pub(super) fn is_offered_any(&self) -> bool {
        !self.offered.is_empty()
    }

    pub(super) fn offered_keys(&self) -> Vec<String> {
        self.offered.keys().cloned().collect()
    }

    /// Whether a session was offered and its link is up: what the status bar
    /// reports.
    pub(super) fn live(&self, key: &str) -> bool {
        self.is_offered(key) && self.link.as_ref().is_some_and(|link| link.is_connected())
    }

    pub(super) fn take_commands(&mut self) -> Option<&mut tokio::sync::mpsc::UnboundedReceiver<RemoteOwnerCommand>> {
        self.link.as_mut().map(|link| link.commands())
    }
}

/// What a `/remote` line asked for, once parsed. Pure, so the vocabulary is
/// pinned by a test instead of by the message it happens to print.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RemoteRequest {
    /// `/remote live` — this session, in memory.
    ThisSession,
    /// `/remote off` — this session, no longer offered.
    Off,
    /// `/remote all` — every session, and every future one (a setting).
    All,
    /// `/remote all off` — the setting goes away.
    AllOff,
    /// `/remote` alone: what is on right now.
    Status,
    /// `/remote keep` — this session, and a copy on the server after each
    /// turn (`/remote live` without one).
    Keep,
    /// `/remote folder [ruta]`: where to continue a copy whose own folder is
    /// not on this computer.
    Folder { path: Option<String> },
    /// `/remote archive [off]`: the server copy stops appearing in the list
    /// (D6). `off` brings it back; nothing is deleted either way.
    Archive { archived: bool },
    /// `/remote delete [yes]`: delete the server copy (D6). The yes is the
    /// confirmation: there is no undo and no copy left anywhere.
    Delete { confirm: bool },
    Usage,
}

/// A session another computer owns, as the server lists it: a copy that can be
/// brought here, with the name of the computer that has it and when it last
/// saved it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteCopyRow {
    pub id: String,
    pub title: Option<String>,
    pub machine: String,
    pub install_id: String,
    pub uploaded_at: Option<String>,
    pub workspace: String,
    pub connected: bool,
}

/// A copy waiting for the person to say where to continue it here.
#[derive(Clone, Debug)]
pub(crate) struct PendingRemoteCopy {
    pub row: RemoteCopyRow,
    /// A project of this computer with the same name as the one the session
    /// worked in, when there is one.
    pub proposed: Option<std::path::PathBuf>,
}

/// A `/take` waiting for the yes that moves a session whose owner is
/// away.
#[derive(Clone, Debug)]
pub(crate) struct PendingTake {
    pub machine: String,
}

/// Where a session that came from another computer continues here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RemoteFolder {
    /// The folder it worked in exists on this computer.
    Here(std::path::PathBuf),
    /// It does not: ask, proposing a project with the same name when there is
    /// one. A folder is never created to fit a session.
    Ask {
        proposed: Option<std::path::PathBuf>,
    },
}

/// What the server answered to a `/take`, read as what happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TakeStep {
    /// Ownership moved: this computer writes copies under this number now.
    Taken { epoch: u64 },
    /// Its owner is away: nothing moved, and the person has to say yes.
    NeedsYes {
        machine: String,
        uploaded_at: Option<String>,
    },
    /// The owner is here but did not let go in time.
    NoAnswer,
    /// Neither the server nor a copy knows the session.
    NotACopy,
    Failed(String),
}

/// One finished `/take`: what the server answered, and for which
/// session. Carried from the runtime to the UI thread through
/// `App::remote_take_inbox`.
#[derive(Clone, Debug)]
pub(super) struct RemoteTakeOutcome {
    pub key: String,
    pub machine: String,
    pub step: TakeStep,
}

/// The two questions the remote control asks — the yes of `/take` and
/// the folder of `/remote folder` — as a short list the arrows walk and Enter
/// answers, like the theme, model and session pickers. The orders stay: this is
/// the same answer without typing it.
#[derive(Clone, Debug)]
pub struct RemotePromptModal {
    pub title: String,
    pub question: String,
    pub choices: Vec<RemotePromptChoice>,
    pub selected: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemotePromptChoice {
    /// `/take yes`: the other computer is away and this one takes it.
    TakeYes,
    /// Nothing moves; the copy stays where it was.
    TakeNo,
    /// `/remote folder <ruta>`, with a folder this computer already has.
    Folder(std::path::PathBuf),
    /// The order, for a path none of the offered folders is.
    FolderManual,
}

/// The folders the `/remote folder` question offers: the one the copy worked in
/// when this computer has it, the project that matched by name, and the other
/// projects here. Only folders that exist, each once — a folder is never
/// created to fit a session.
pub(super) fn remote_folder_choices(
    workspace: &str,
    proposed: Option<&std::path::Path>,
    projects: &[std::path::PathBuf],
) -> Vec<std::path::PathBuf> {
    let mut choices: Vec<std::path::PathBuf> = Vec::new();
    let candidates = std::iter::once(std::path::PathBuf::from(workspace))
        .chain(proposed.map(std::path::Path::to_path_buf))
        .chain(projects.iter().cloned());
    for folder in candidates {
        if folder.is_dir() && !choices.contains(&folder) {
            choices.push(folder);
        }
    }
    choices
}

/// The three answers that matter, out of the endpoint's status and body.
/// Pure, so the branches are pinned by a test instead of by what happens to
/// arrive.
pub(super) fn parse_take_answer(status: u16, body: &serde_json::Value) -> TakeStep {
    let text = |name: &str| {
        body.get(name)
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    if (200..300).contains(&status) {
        return TakeStep::Taken {
            epoch: body
                .get("epoch")
                .and_then(|value| value.as_u64())
                .unwrap_or(1),
        };
    }
    // Only `needs_confirmation` asks for a yes. A 409 that says something else
    // is somebody else already taking the session, and that is a failure.
    if status == 409
        && body
            .get("needs_confirmation")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    {
        let uploaded_at = text("uploaded_at");
        return TakeStep::NeedsYes {
            machine: text("machine"),
            uploaded_at: (!uploaded_at.is_empty()).then_some(uploaded_at),
        };
    }
    if status == 504 {
        return TakeStep::NoAnswer;
    }
    if status == 404 {
        return TakeStep::NotACopy;
    }
    TakeStep::Failed(text("error"))
}

pub(super) fn parse_remote_request(args: &[&str]) -> RemoteRequest {
    let words: Vec<&str> = args
        .iter()
        .map(|word| word.trim())
        .filter(|word| !word.is_empty())
        .collect();
    match words.as_slice() {
        [] => RemoteRequest::Status,
        ["live"] => RemoteRequest::ThisSession,
        ["off"] => RemoteRequest::Off,
        ["all"] => RemoteRequest::All,
        ["all", "off"] => RemoteRequest::AllOff,
        ["keep"] => RemoteRequest::Keep,
        // Taking a session over is not a subcommand of this family: it is
        // `/take`, decided on 03-12. `take`
        // falls to the usage line with every other word this family does not
        // know.
        // `/remote archive` takes the server copy out of the list; `off` puts
        // it back. Deleting is separate and asks first.
        ["archive"] => RemoteRequest::Archive { archived: true },
        ["archive", "off"] | ["archive", "no"] => RemoteRequest::Archive { archived: false },
        ["delete"] | ["borrar"] => RemoteRequest::Delete { confirm: false },
        ["delete", "yes"] | ["delete", "si"] | ["delete", "sí"] | ["borrar", "si"] => {
            RemoteRequest::Delete { confirm: true }
        }
        ["folder", rest @ ..] => {
            let path = rest.join(" ").trim().to_string();
            RemoteRequest::Folder {
                path: (!path.is_empty()).then_some(path),
            }
        }
        _ => RemoteRequest::Usage,
    }
}

impl App {
    /// `/remote`.
    pub(super) fn remote_command(&mut self, args: &[&str]) -> String {
        match parse_remote_request(args) {
            RemoteRequest::Status => self.remote_status_text(),
            RemoteRequest::ThisSession => self.remote_offer_active(),
            RemoteRequest::Off => self.remote_stop_active(),
            RemoteRequest::All => self.remote_all_on(),
            RemoteRequest::AllOff => self.remote_all_off(),
            RemoteRequest::Keep => self.remote_offer_kept(),
            RemoteRequest::Archive { archived } => self.remote_archive_command(archived),
            RemoteRequest::Delete { confirm } => self.remote_delete_command(confirm),
            RemoteRequest::Folder { path } => self.remote_folder_command(path),
            RemoteRequest::Usage => crate::tr!(self, "cmd-remote-usage").to_string(),
        }
    }

    /// The copies the picker offers, out of the server's own listing: sessions
    /// that belong to another computer and have a copy to bring. Pure, so the
    /// rule is pinned by a test instead of by whatever the server happens to
    /// send.
    pub(super) fn remote_copy_rows(
        listing: &serde_json::Value,
        our_install: &str,
        our_machine: &str,
    ) -> Vec<RemoteCopyRow> {
        let empty = Vec::new();
        let rows = listing
            .get("sessions")
            .and_then(|sessions| sessions.as_array())
            .unwrap_or(&empty);
        let mut out: Vec<RemoteCopyRow> = rows
            .iter()
            .filter(|row| row.get("origin").and_then(|o| o.as_str()) == Some("remote"))
            .filter(|row| row.get("has_copy").and_then(|c| c.as_bool()).unwrap_or(false))
            .filter(|row| Self::copy_is_another_computers(row, our_install, our_machine))
            .filter_map(|row| {
                let text = |name: &str| {
                    row.get(name)
                        .and_then(|value| value.as_str())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string)
                };
                Some(RemoteCopyRow {
                    id: text("id")?,
                    title: text("title"),
                    machine: text("machine").unwrap_or_default(),
                    install_id: text("install_id").unwrap_or_default(),
                    uploaded_at: text("uploaded_at").or_else(|| text("last_updated")),
                    workspace: text("workspace")
                        .or_else(|| text("project_dir"))
                        .unwrap_or_default(),
                    connected: row
                        .get("connected")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false),
                })
            })
            .collect();
        out.sort_by(|a, b| b.uploaded_at.cmp(&a.uploaded_at));
        out
    }

    /// Whether a listed session belongs to another owner than this process.
    ///
    /// The installation is the precise answer: the copy says which one of
    /// Blazer's installs wrote it, and this one's own copies are already in the
    /// local list. When the listing does not say, the computer's name is the
    /// next best thing — and when it says neither, the row is left out rather
    /// than offered as somebody else's session.
    fn copy_is_another_computers(
        row: &serde_json::Value,
        our_install: &str,
        our_machine: &str,
    ) -> bool {
        let install = row
            .get("install_id")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim();
        if !install.is_empty() {
            return install != our_install;
        }
        let machine = row
            .get("machine")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim();
        !machine.is_empty() && machine != our_machine
    }

    /// Ask the server which copies another computer has and keep them for the
    /// picker. One listing per picker open; failure leaves no rows rather than
    /// a stale screen.
    pub(super) fn refresh_remote_copies(&mut self) {
        let listing = self.remote_server_listing();
        self.remote_copies = match listing {
            Some(listing) => Self::remote_copy_rows(
                &listing,
                &blazer_common::client_identity::install_id(),
                &blazer_common::client_identity::machine_name(),
            ),
            None => Vec::new(),
        };
    }

    /// `/api/sessions` as the server answers it. `None` when there is no server
    /// configured, or it does not answer: remote copies are an extra on the
    /// picker, never a reason to fail opening it — which is also why the wait is
    /// short. A LAN or a Cloudflare tunnel answers in milliseconds; a server
    /// that is away must not hold the picker shut.
    fn remote_server_listing(&self) -> Option<serde_json::Value> {
        let (url, token) = self.remote_endpoint()?;
        let base = blazer_common::normalize_http_base_url(&url);
        let client = crate::server_agent::http_client(Some(&token));
        crate::server_agent::block_on(async move {
            let res = client
                .get(format!("{base}/api/sessions"))
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await
                .ok()?;
            if !res.status().is_success() {
                return None;
            }
            res.json::<serde_json::Value>().await.ok()
        })
    }

    /// Where a session that came from another computer continues here: the
    /// folder it worked in when it exists, and otherwise a question — with a
    /// project of this computer that has the same name as the proposal. It
    /// never invents a folder.
    pub(super) fn remote_session_folder(
        remote_workspace: &str,
        known_projects: &[std::path::PathBuf],
    ) -> RemoteFolder {
        let remote_workspace = remote_workspace.trim();
        if remote_workspace.is_empty() {
            return RemoteFolder::Ask { proposed: None };
        }
        let path = std::path::PathBuf::from(remote_workspace);
        if path.is_dir() {
            return RemoteFolder::Here(path);
        }
        let name = path.file_name();
        let proposed = name.and_then(|name| {
            known_projects
                .iter()
                .find(|candidate| candidate.is_dir() && candidate.file_name() == Some(name))
                .cloned()
        });
        RemoteFolder::Ask { proposed }
    }

    /// `/remote archive [off]`: this session's copy on the server stops
    /// appearing in the list, or comes back. Nothing is deleted either way —
    /// every file stays in the copy's folder (D6).
    fn remote_archive_command(&mut self, archived: bool) -> String {
        let Some(id) = self.active_disk_session_id() else {
            return crate::tr!(self, "remote-take-nothing").to_string();
        };
        let Some((url, token)) = self.remote_endpoint() else {
            return crate::tr!(self, "cmd-remote-no-server").to_string();
        };
        let base = blazer_common::normalize_http_base_url(&url);
        let client = crate::server_agent::http_client(Some(&token));
        let endpoint = format!("{base}/api/sessions/{id}/archive");
        let body = serde_json::json!({
            "archived": archived,
            // Only the computer that owns the copy may archive it; the server
            // checks this against the copy's own marker.
            "install_id": blazer_common::client_identity::install_id(),
        });
        let answer = crate::server_agent::block_on(async move {
            client
                .post(&endpoint)
                .json(&body)
                .timeout(std::time::Duration::from_secs(20))
                .send()
                .await
        });
        match answer {
            Ok(response) if response.status().is_success() => {
                if archived {
                    crate::tr!(self, "remote-archive-done").to_string()
                } else {
                    crate::tr!(self, "remote-archive-restored").to_string()
                }
            }
            Ok(response) => {
                let status = response.status().as_u16().to_string();
                crate::tr!(self, "remote-archive-failed", status = status).to_string()
            }
            Err(error) => {
                crate::tr!(self, "remote-archive-failed", status = error.to_string()).to_string()
            }
        }
    }

    /// `/remote delete [yes]`: delete this session's copy on the server. It asks
    /// first, because there is no undo and no other copy.
    fn remote_delete_command(&mut self, confirm: bool) -> String {
        let Some(id) = self.active_disk_session_id() else {
            return crate::tr!(self, "remote-take-nothing").to_string();
        };
        if !confirm {
            return crate::tr!(self, "remote-delete-confirm", id = id).to_string();
        }
        let Some((url, token)) = self.remote_endpoint() else {
            return crate::tr!(self, "cmd-remote-no-server").to_string();
        };
        let base = blazer_common::normalize_http_base_url(&url);
        let client = crate::server_agent::http_client(Some(&token));
        let endpoint = format!("{base}/api/sessions/{id}");
        let install = blazer_common::client_identity::install_id();
        let answer = crate::server_agent::block_on(async move {
            client
                .delete(&endpoint)
                .query(&[("install_id", install.as_str())])
                .timeout(std::time::Duration::from_secs(20))
                .send()
                .await
        });
        match answer {
            Ok(response) if response.status().is_success() => {
                // The copy is gone from the server: this window keeps reading
                // the local transcript it still has, and says which one went.
                if let Some(key) = self.active_session_id.clone() {
                    if let Some(session) = self.sessions.get_mut(&key) {
                        session.read_only = true;
                        session.remote_machine = None;
                    }
                }
                crate::tr!(self, "remote-delete-done").to_string()
            }
            Ok(response) => {
                let status = response.status().as_u16().to_string();
                crate::tr!(self, "remote-delete-failed", status = status).to_string()
            }
            Err(error) => {
                crate::tr!(self, "remote-delete-failed", status = error.to_string()).to_string()
            }
        }
    }

    /// `/remote folder [ruta]`: where to continue a copy whose own folder is
    /// not on this computer. With no path it takes the proposal; a path is
    /// checked to exist and is never created.
    fn remote_folder_command(&mut self, path: Option<String>) -> String {
        let Some(pending) = self.pending_remote_copy.clone() else {
            return crate::tr!(self, "remote-copy-nothing-pending").to_string();
        };
        let folder = match path {
            Some(path) => std::path::PathBuf::from(path.trim()),
            None => match pending.proposed.clone() {
                Some(proposed) => proposed,
                // Nothing to propose: the question still stands, and asking
                // again with the order reopens the picker that answers it. The
                // order is the shortcut, never the only way to answer.
                None => {
                    self.open_remote_folder_prompt(&pending.row, None);
                    let text = crate::tr!(
                        self,
                        "remote-copy-ask-folder",
                        folder = pending.row.workspace.clone()
                    )
                    .to_string();
                    return text;
                }
            },
        };
        if !folder.is_dir() {
            return crate::tr!(
                self,
                "remote-copy-folder-missing",
                folder = folder.display().to_string()
            )
            .to_string();
        }
        self.pending_remote_copy = None;
        let row = pending.row;
        crate::server_agent::block_on(async move {
            self.open_remote_copy(&row, Some(folder)).await
        })
    }

    /// Ask the yes `/take` needs when the other computer is away. The
    /// answer a stray Enter lands on is the one that moves nothing.
    fn open_remote_take_prompt(&mut self) {
        self.modal = Some(AppModal::RemotePrompt(RemotePromptModal {
            title: crate::tr!(self, "remote-prompt-take-title").to_string(),
            question: crate::tr!(self, "remote-prompt-take-question").to_string(),
            choices: vec![RemotePromptChoice::TakeYes, RemotePromptChoice::TakeNo],
            selected: 1,
        }));
        self.modal_scroll = 0;
    }

    /// Ask where to continue a copy whose own folder is not on this computer,
    /// offering the folders that are.
    fn open_remote_folder_prompt(
        &mut self,
        row: &RemoteCopyRow,
        proposed: Option<&std::path::Path>,
    ) {
        let here = remote_folder_choices(&row.workspace, proposed, &self.known_projects());
        let mut choices: Vec<RemotePromptChoice> =
            here.into_iter().map(RemotePromptChoice::Folder).collect();
        // The order stays for the path none of these is: a folder is never
        // invented, and the person may know one this list does not.
        choices.push(RemotePromptChoice::FolderManual);
        self.modal = Some(AppModal::RemotePrompt(RemotePromptModal {
            title: crate::tr!(self, "remote-prompt-folder-title").to_string(),
            question: crate::tr!(
                self,
                "remote-prompt-folder-question",
                folder = row.workspace.clone()
            )
            .to_string(),
            choices,
            selected: 0,
        }));
        self.modal_scroll = 0;
    }

    /// Up/Down in the remote control's prompt. False when another modal is open.
    pub(super) fn move_remote_prompt(&mut self, delta: isize) -> bool {
        let Some(AppModal::RemotePrompt(modal)) = self.modal.as_mut() else {
            return false;
        };
        if !modal.choices.is_empty() {
            let len = modal.choices.len() as isize;
            modal.selected = (modal.selected as isize + delta).clamp(0, len - 1) as usize;
        }
        true
    }

    /// Enter on the remote control's prompt: the choice runs the order it
    /// stands for, and the prompt closes.
    pub(super) fn confirm_remote_prompt(&mut self) -> bool {
        let Some(AppModal::RemotePrompt(modal)) = self.modal.clone() else {
            return false;
        };
        let choice = modal.choices.get(modal.selected).cloned();
        self.close_modal();
        let Some(choice) = choice else {
            return true;
        };
        let message = match choice {
            RemotePromptChoice::TakeYes => self.remote_take_command(true),
            RemotePromptChoice::TakeNo => {
                let machine = self
                    .pending_take
                    .as_ref()
                    .map(|pending| pending.machine.clone())
                    .unwrap_or_default();
                crate::tr!(self, "remote-prompt-take-left", machine = machine).to_string()
            }
            RemotePromptChoice::Folder(folder) => {
                self.remote_folder_command(Some(folder.display().to_string()))
            }
            RemotePromptChoice::FolderManual => {
                crate::tr!(self, "remote-prompt-folder-manual").to_string()
            }
        };
        self.push_system_message(message);
        true
    }

    /// Esc on the remote control's prompt: it closes and says how to answer
    /// with the orders, which still work.
    pub(super) fn cancel_remote_prompt(&mut self) -> bool {
        if !matches!(self.modal, Some(AppModal::RemotePrompt(_))) {
            return false;
        }
        self.close_modal();
        self.push_system_message(crate::tr!(self, "remote-prompt-closed").to_string());
        true
    }

    /// `/take [yes]`: the hand-over, spelled by the session it belongs
    /// to (decided 02-12).
    ///
    /// A word it does not know is answered with how the order is used, rather
    /// than with a guess: `yes` is the only argument it takes.
    pub(super) fn take_command(&mut self, args: &[&str]) -> String {
        let words: Vec<&str> = args
            .iter()
            .map(|word| word.trim())
            .filter(|word| !word.is_empty())
            .collect();
        let confirm = match words.as_slice() {
            [] => false,
            ["yes"] | ["si"] | ["sí"] => true,
            _ => return crate::tr!(self, "remote-take-usage").to_string(),
        };
        self.remote_take_command(confirm)
    }

    /// What `/take [yes]` runs: this read-only copy becomes this
    /// computer's session.
    ///
    /// The server asks its owner to let go. With the owner away there is nobody
    /// to ask, so the first take only says who has it and since when; nothing
    /// moves until the `yes`.
    fn remote_take_command(&mut self, confirm: bool) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "remote-take-nothing").to_string();
        };
        // Between two windows of this machine there is no server to ask: the
        // other window owns the folder and the hand-over is a request file plus
        // the owner lock (D2).
        if self
            .sessions
            .get(&key)
            .is_some_and(|session| session.read_only && session.remote_machine.is_none())
        {
            return self.local_take_command();
        }
        let Some(machine) = self
            .sessions
            .get(&key)
            .filter(|session| session.read_only)
            .and_then(|session| session.remote_machine.clone())
        else {
            return crate::tr!(self, "remote-take-not-a-copy").to_string();
        };
        let Some(id) = self.active_disk_session_id() else {
            return crate::tr!(self, "remote-take-nothing").to_string();
        };
        let Some((url, token)) = self.remote_endpoint() else {
            return crate::tr!(self, "cmd-remote-no-server").to_string();
        };
        // The wait (up to the server's 20 s) runs on the runtime, not on the
        // UI thread: taking a session used to freeze the whole TUI for it. The
        // answer lands in `remote_take_inbox` and the loop settles it.
        if self.remote_take_inflight.contains(&key) {
            return crate::tr!(self, "remote-take-inflight", machine = machine).to_string();
        }
        let base = blazer_common::normalize_http_base_url(&url);
        let client = crate::server_agent::http_client(Some(&token));
        let endpoint = format!("{base}/api/remote/take/{id}");
        self.remote_take_inflight.insert(key.clone());
        let inbox = std::sync::Arc::clone(&self.remote_take_inbox);
        let outcome_key = key.clone();
        let outcome_machine = machine.clone();
        tokio::spawn(async move {
            let step = match client
                .post(&endpoint)
                .json(&serde_json::json!({ "confirm": confirm }))
                .timeout(std::time::Duration::from_secs(20))
                .send()
                .await
            {
                Ok(answer) => {
                    let status = answer.status().as_u16();
                    let body = answer.json::<serde_json::Value>().await.unwrap_or_default();
                    parse_take_answer(status, &body)
                }
                Err(error) => TakeStep::Failed(error.to_string()),
            };
            if let Ok(mut queue) = inbox.lock() {
                queue.push(RemoteTakeOutcome {
                    key: outcome_key,
                    machine: outcome_machine,
                    step,
                });
            }
        });
        crate::tr!(self, "remote-take-waiting", machine = machine).to_string()
    }

    /// Settle one `/take` answer on the UI thread: the side effects
    /// (ownership, the pending question, the refresh) need `&mut self`, which
    /// is why the request only carries the answer back here.
    fn settle_remote_take(&mut self, key: String, machine: String, step: TakeStep) -> String {
        match step {
            TakeStep::Taken { epoch } => {
                // The session is this computer's now: it is written here like
                // any other, and offered to the web under the number that just
                // moved.
                if let Some(session) = self.sessions.get_mut(&key) {
                    session.read_only = false;
                    session.remote_machine = None;
                }
                let sessions_dir = self
                    .sessions
                    .get(&key)
                    .and_then(|session| session.session.as_ref())
                    .and_then(|entry| entry.project_dir.clone())
                    .map(|dir| Self::sessions_dir_for_workspace(std::path::Path::new(&dir)))
                    .unwrap_or_else(Self::local_sessions_dir);
                self.claim_session_owner(&key, &sessions_dir, false).ok();
                self.remote.epoch.insert(key.clone(), epoch);
                // The question, if there was one, is answered.
                self.pending_take = None;
                // Its owner uploaded what it had a moment before letting go:
                // bring it again, or the last of that computer's work would be
                // missing here.
                self.refresh_remote_copy(&key);
                // And it is offered with a copy from now on: the next computer
                // that takes it must find what happens here.
                let _ = self.remote_offer(&key, true);
                self.save_history();
                crate::tr!(self, "remote-take-taken", epoch = epoch.to_string()).to_string()
            }
            TakeStep::NeedsYes {
                machine: owner_machine,
                uploaded_at,
            } => {
                // Nothing has moved: the server wants the person's yes, said
                // here because the other computer cannot be asked.
                let owner_machine = if owner_machine.trim().is_empty() {
                    machine.clone()
                } else {
                    owner_machine
                };
                // The key and the upload time are not kept: the yes below only
                // needs to say which computer is holding the session.
                self.pending_take = Some(PendingTake {
                    machine: owner_machine.clone(),
                });
                // The yes, asked with a picker: arrows and Enter, the same
                // answer `/take yes` gives.
                self.open_remote_take_prompt();
                match uploaded_at {
                    Some(uploaded_at) => crate::tr!(
                        self,
                        "remote-take-away",
                        machine = owner_machine,
                        uploaded_at = uploaded_at
                    )
                    .to_string(),
                    None => {
                        crate::tr!(self, "remote-take-away-no-date", machine = owner_machine)
                            .to_string()
                    }
                }
            }
            TakeStep::NoAnswer => {
                crate::tr!(self, "remote-take-no-answer", machine = machine).to_string()
            }
            TakeStep::NotACopy => crate::tr!(self, "remote-take-not-a-copy").to_string(),
            TakeStep::Failed(error) => {
                crate::tr!(self, "remote-take-failed", error = error).to_string()
            }
        }
    }

    /// Drain the answers of every `/take` that finished since the last
    /// frame. The UI thread applies them; the request never did.
    pub(super) fn poll_remote_take_inbox(&mut self) -> bool {
        let finished = match self.remote_take_inbox.lock() {
            Ok(mut queue) if !queue.is_empty() => std::mem::take(&mut *queue),
            _ => return false,
        };
        for outcome in finished {
            self.remote_take_inflight.remove(&outcome.key);
            let message = self.settle_remote_take(outcome.key, outcome.machine, outcome.step);
            self.push_system_message(message);
        }
        true
    }

    /// The copy's bytes, from the server's own export endpoint — the same
    /// archive the sync modal pulls, so the folder here is an ordinary session.
    async fn download_remote_copy(&self, id: &str) -> std::result::Result<Vec<u8>, String> {
        let Some((url, token)) = self.remote_endpoint() else {
            return Err(crate::tr!(self, "cmd-remote-no-server").to_string());
        };
        let base = blazer_common::normalize_http_base_url(&url);
        let client = crate::server_agent::http_client(Some(&token));
        let answer = client
            .get(format!("{base}/api/sessions/{id}/export"))
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !answer.status().is_success() {
            return Err(answer.status().to_string());
        }
        answer
            .bytes()
            .await
            .map(|bytes| bytes.to_vec())
            .map_err(|error| error.to_string())
    }

    /// Bring an open copy up to date with what the server holds now. Used after
    /// a take: the owner that let go uploaded what it had just before, and
    /// without this the last of that computer's work would be missing here.
    fn refresh_remote_copy(&mut self, key: &str) {
        let Some((id, project_dir)) = self.sessions.get(key).and_then(|session| {
            session
                .session
                .as_ref()
                .map(|entry| (entry.id.clone(), entry.project_dir.clone()))
        }) else {
            return;
        };
        let sessions_dir = project_dir
            .map(|dir| Self::sessions_dir_for_workspace(std::path::Path::new(&dir)))
            .unwrap_or_else(Self::local_sessions_dir);
        let Ok(data) = crate::server_agent::block_on(self.download_remote_copy(&id)) else {
            return;
        };
        if crate::tui::session_sync::extract_bundle(&sessions_dir, &data).is_err() {
            return;
        }
        if let Ok(Some((_, messages))) = blazer_core::load_protocol_session(&sessions_dir, &id) {
            if let Some(session) = self.sessions.get_mut(key) {
                session.messages = messages;
                session.scroll_offset = usize::MAX;
            }
        }
    }

    /// Bring a copy of another computer's session here and open it, read-only.
    ///
    /// `folder` is the one the person chose when the session's own is not on
    /// this computer. Without one the folder question is asked first, and this
    /// returns that question: nothing is downloaded, and no folder is created.
    pub(super) async fn open_remote_copy(
        &mut self,
        row: &RemoteCopyRow,
        folder: Option<std::path::PathBuf>,
    ) -> String {
        let folder = match folder {
            Some(folder) if folder.is_dir() => folder,
            Some(folder) => {
                return crate::tr!(
                    self,
                    "remote-copy-folder-missing",
                    folder = folder.display().to_string()
                )
                .to_string()
            }
            None => match Self::remote_session_folder(&row.workspace, &self.known_projects()) {
                RemoteFolder::Here(folder) => folder,
                RemoteFolder::Ask { proposed } => {
                    self.pending_remote_copy = Some(PendingRemoteCopy {
                        row: row.clone(),
                        proposed: proposed.clone(),
                    });
                    // The same answer, without typing the order: a list of the
                    // folders this computer has (plus the order, for another).
                    self.open_remote_folder_prompt(row, proposed.as_deref());
                    return match proposed {
                        Some(proposed) => crate::tr!(
                            self,
                            "remote-copy-ask-folder-proposed",
                            folder = row.workspace.clone(),
                            proposed = proposed.display().to_string()
                        )
                        .to_string(),
                        None => crate::tr!(
                            self,
                            "remote-copy-ask-folder",
                            folder = row.workspace.clone()
                        )
                        .to_string(),
                    };
                }
            },
        };

        // The folder the session continues in decides where it is unpacked:
        // the same way any other session of that project is stored.
        let sessions_dir = Self::sessions_dir_for_workspace(&folder);
        let id = row.id.clone();

        // Something with this id is already here — this computer used to own
        // the session, most likely. Downloading the other copy over it would
        // wipe the steps that never left here, and two histories must never
        // mix: open what is here, read-only, and let the person decide.
        if blazer_core::session_dir(&sessions_dir, &id).is_dir() {
            let now = chrono::Utc::now().to_rfc3339();
            let entry = SessionIndexEntry {
                id: id.clone(),
                title: row.title.clone(),
                preview: None,
                project_dir: Some(folder.display().to_string()),
                agent_slug: None,
                model: None,
                provider_id: None,
                parent_session_id: None,
                origin: Some(blazer_common::remote_session::REMOTE_ORIGIN.to_string()),
                created_at: now.clone(),
                last_updated: row.uploaded_at.clone().unwrap_or(now),
            };
            if let Err(error) = self.load_remote_copy_session(&entry, &sessions_dir, &row.machine)
            {
                return crate::tr!(self, "remote-copy-open-failed", error = error.to_string())
                    .to_string();
            }
            return crate::tr!(
                self,
                "remote-copy-local-kept",
                machine = row.machine.clone()
            )
            .to_string();
        }

        let data = match self.download_remote_copy(&id).await {
            Ok(data) => data,
            Err(error) => {
                return crate::tr!(
                    self,
                    "remote-copy-download-failed",
                    machine = row.machine.clone(),
                    error = error
                )
                .to_string()
            }
        };

        // The folder the session continues in decides where it is unpacked:
        // the same way any other session of that project is stored.
        if let Err(error) = crate::tui::session_sync::extract_bundle(&sessions_dir, &data) {
            return crate::tr!(self, "remote-copy-open-failed", error = error.to_string())
                .to_string();
        }

        let now = chrono::Utc::now().to_rfc3339();
        let entry = SessionIndexEntry {
            id: id.clone(),
            title: row.title.clone(),
            preview: None,
            project_dir: Some(folder.display().to_string()),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: Some(
                blazer_common::remote_session::REMOTE_ORIGIN.to_string(),
            ),
            created_at: now.clone(),
            last_updated: row.uploaded_at.clone().unwrap_or(now),
        };
        if let Err(error) = self.load_remote_copy_session(&entry, &sessions_dir, &row.machine) {
            return crate::tr!(self, "remote-copy-open-failed", error = error.to_string())
                .to_string();
        }

        match &row.uploaded_at {
            Some(uploaded_at) => crate::tr!(
                self,
                "remote-copy-opened",
                machine = row.machine.clone(),
                uploaded = uploaded_at.clone()
            )
            .to_string(),
            None => crate::tr!(self, "remote-copy-opened-no-date", machine = row.machine.clone())
                .to_string(),
        }
    }

    /// Open a brought copy as a read-only session: no owner lock, no resume
    /// recap (that would call a model for a session this computer does not
    /// own), and the transcript the copy carries.
    fn load_remote_copy_session(
        &mut self,
        entry: &SessionIndexEntry,
        sessions_dir: &std::path::Path,
        machine: &str,
    ) -> anyhow::Result<()> {
        let Some((session, messages)) = blazer_core::load_protocol_session(sessions_dir, &entry.id)?
        else {
            anyhow::bail!("the copy carries no transcript");
        };
        let switching_away = self
            .active_session()
            .and_then(|state| state.session.as_ref())
            .is_some_and(|current| current.id != entry.id);
        if switching_away {
            self.save_history();
        }
        let key = entry.id.clone();
        let mut state = TuiSessionState::new(key.clone());
        state.mode = session.mode.clone();
        state.model = entry.model.clone();
        state.provider_id = entry.provider_id.clone();
        state.model_pair_pending = false;
        state.messages = messages;
        state.scroll_offset = usize::MAX;
        state.read_only = true;
        state.remote_machine = Some(machine.to_string());
        state.session = Some(SessionIndexEntry {
            id: entry.id.clone(),
            title: Some(session.name.clone()),
            preview: entry.preview.clone(),
            project_dir: entry.project_dir.clone(),
            agent_slug: None,
            model: entry.model.clone(),
            provider_id: entry.provider_id.clone(),
            parent_session_id: None,
            origin: Some(
                blazer_common::remote_session::REMOTE_ORIGIN.to_string(),
            ),
            created_at: entry.created_at.clone(),
            last_updated: entry.last_updated.clone(),
        });
        self.sessions.insert(key.clone(), state);
        self.active_session_id = Some(key);
        self.status = AppStatus::Ready;
        Ok(())
    }

    /// The projects this computer knows: the one it is in, and those the
    /// session indexes remember. What "a project with the same name" is looked
    /// up in.
    pub(super) fn known_projects(&self) -> Vec<std::path::PathBuf> {
        let mut projects = vec![Self::current_workspace_dir()];
        for dir in Self::all_known_session_dirs() {
            let Ok(entries) = blazer_core::load_session_index_in_dir(&dir) else {
                continue;
            };
            for entry in entries {
                let Some(project_dir) = entry.project_dir else {
                    continue;
                };
                let project_dir = std::path::PathBuf::from(project_dir);
                if project_dir.is_dir() && !projects.contains(&project_dir) {
                    projects.push(project_dir);
                }
            }
        }
        projects
    }

    fn remote_status_text(&self) -> String {
        let session_on = self
            .active_session_id
            .as_deref()
            .is_some_and(|key| self.remote.is_offered(key));
        let all_on = self.remote_all;
        if !session_on && !all_on {
            return crate::tr!(self, "cmd-remote-status-off").to_string();
        }
        let kept = self
            .active_session_id
            .as_deref()
            .and_then(|key| self.remote.offered.get(key))
            .is_some_and(|offered| offered.keep);
        let mut text = if kept {
            crate::tr!(self, "cmd-remote-status-kept").to_string()
        } else if session_on {
            crate::tr!(self, "cmd-remote-status-live").to_string()
        } else {
            crate::tr!(self, "cmd-remote-status-off").to_string()
        };
        if all_on {
            text.push('\n');
            text.push_str(&crate::tr!(self, "cmd-remote-status-all").to_string());
        }
        if let Some(link) = self.remote.link.as_ref() {
            text.push('\n');
            text.push_str(&crate::tr!(
                self,
                "cmd-remote-status-link",
                link = if link.is_connected() {
                    crate::tr!(self, "cmd-remote-link-up").to_string()
                } else {
                    crate::tr!(self, "cmd-remote-link-retrying").to_string()
                },
                url = link.url().to_string()
            ));
        }
        text
    }

    fn remote_offer_active(&mut self) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "cmd-remote-no-session").to_string();
        };
        if self.remote.is_offered(&key) {
            return crate::tr!(self, "cmd-remote-already-live").to_string();
        }
        match self.remote_offer(&key, false) {
            Ok(()) => crate::tr!(self, "cmd-remote-now-live").to_string(),
            Err(why) => why,
        }
    }

    /// `/remote keep`: live, and a copy on the server after each turn.
    fn remote_offer_kept(&mut self) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "cmd-remote-no-session").to_string();
        };
        match self.remote_offer(&key, true) {
            Ok(()) => {
                // The copy exists from now, not from the end of the next turn:
                // the point of keeping one is that closing the TUI loses
                // nothing of what is already here.
                self.remote_upload_copy(&key);
                crate::tr!(self, "cmd-remote-now-kept").to_string()
            }
            Err(why) => why,
        }
    }

    fn remote_stop_active(&mut self) -> String {
        let Some(key) = self.active_session_id.clone() else {
            return crate::tr!(self, "cmd-remote-no-session").to_string();
        };
        if self.remote_stop(&key) {
            crate::tr!(self, "cmd-remote-now-off").to_string()
        } else {
            crate::tr!(self, "cmd-remote-was-off").to_string()
        }
    }

    fn remote_all_on(&mut self) -> String {
        self.remote_all = true;
        let saved = Self::set_remote_all(true);
        // Already open: they start being offered now, not at the next restart.
        let keys: Vec<String> = self
            .sessions
            .iter()
            // Not a margin: a copy that exists only until the person goes back
            // has nothing to follow from another window.
            .filter(|(_, session)| !session.is_subagent && !session.is_btw)
            .map(|(key, _)| key.clone())
            .collect();
        let mut offered = 0;
        for key in keys {
            if self.remote_offer(&key, false).is_ok() {
                offered += 1;
            }
        }
        let mut text = crate::tr!(self, "cmd-remote-all-on", count = offered.to_string()).to_string();
        if let Err(error) = saved {
            text.push('\n');
            text.push_str(&crate::tr!(self, "cmd-remote-save-failed", error = error).to_string());
        }
        text
    }

    fn remote_all_off(&mut self) -> String {
        self.remote_all = false;
        let saved = Self::set_remote_all(false);
        let keys = self.remote.offered_keys();
        for key in keys {
            self.remote_stop(&key);
        }
        let mut text = crate::tr!(self, "cmd-remote-all-off").to_string();
        if let Err(error) = saved {
            text.push('\n');
            text.push_str(&crate::tr!(self, "cmd-remote-save-failed", error = error).to_string());
        }
        text
    }

    /// The address and credential the offer would travel on. `None` when there
    /// is no server to offer to — the order then says so and does nothing
    /// else, whatever the connection mode.
    pub(super) fn remote_endpoint(&self) -> Option<(String, String)> {
        let url = self
            .connection_snapshot
            .server_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())?;
        let token = Self::server_api_token()?;
        Some((url.to_string(), token))
    }

    /// Offer one session to the server. The link is created on the first one:
    /// nothing is connected while nothing is offered.
    fn remote_offer(&mut self, key: &str, keep: bool) -> std::result::Result<(), String> {
        if let Some(offered) = self.remote.offered.get_mut(key) {
            // Offering it again is how `/remote keep` turns a live session
            // into a kept one; the rest of the offer stays.
            offered.keep |= keep;
            return Ok(());
        }
        // Only the owner of a session can put it in remote: this window is
        // showing somebody else's session read-only (D1), and offering it
        // would hand the web a session that cannot obey a single order.
        if self.sessions.get(key).is_some_and(|session| session.read_only) {
            return Err(crate::tr!(self, "cmd-remote-not-owner").to_string());
        }
        let Some(info) = self.remote_info_for(key) else {
            return Err(crate::tr!(self, "cmd-remote-no-session").to_string());
        };
        if self.remote.link.is_none() {
            let Some((url, token)) = self.remote_endpoint() else {
                return Err(crate::tr!(self, "cmd-remote-no-server").to_string());
            };
            self.remote.link = Some(RemoteLink::connect(&url, &token));
        }
        let announced_id = info.session_id.clone();
        if let Some(link) = self.remote.link.as_ref() {
            link.announce(info);
        }
        self.remote.offered.insert(
            key.to_string(),
            Offered {
                id: announced_id,
                keep,
            },
        );
        Ok(())
    }

    /// Stop offering one session. The rest of the link stays up.
    fn remote_stop(&mut self, key: &str) -> bool {
        let Some(offered) = self.remote.offered.remove(key) else {
            return false;
        };
        let announced_id = offered.id;
        self.remote.last_state.remove(key);
        self.remote.last_mode.remove(key);
        self.remote.last_ask.remove(key);
        self.remote.epoch.remove(key);
        if let Some(link) = self.remote.link.as_ref() {
            link.gone(&announced_id);
        }
        true
    }

    /// The announcement for a session: what the list and the watchers need to
    /// say where the work is and what it is doing.
    pub(super) fn remote_info_for(&self, key: &str) -> Option<RemoteSessionInfo> {
        let session = self.sessions.get(key)?;
        let title = session
            .session
            .as_ref()
            .and_then(|entry| entry.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| crate::tr!(self, "remote-untitled-session").to_string());
        let workspace = session
            .session
            .as_ref()
            .and_then(|entry| entry.project_dir.clone())
            .filter(|dir| !dir.trim().is_empty())
            .unwrap_or_else(|| Self::current_workspace_dir().display().to_string());
        Some(RemoteSessionInfo {
            // The TUI's own key: stable for the life of the process, and the
            // only id every session has — a brand-new one has no file yet.
            session_id: key.to_string(),
            title,
            machine: blazer_common::client_identity::machine_name(),
            workspace,
            model: session.model.clone(),
            // The web shows the mode and changes it; a watcher that joined a
            // `yolo` session labelled «Chat» was drawing the wrong switches.
            permission_mode: session.mode.clone(),
            install_id: blazer_common::client_identity::install_id(),
            owner_epoch: self.remote.epoch.get(key).copied().unwrap_or(0),
            state: Self::remote_state_of(session),
        })
    }

    /// What the session is doing, from what it is already keeping track of.
    /// Pure, so the mapping is pinned by a test.
    pub(super) fn remote_state_of(session: &TuiSessionState) -> RemoteSessionState {
        if session.pending_user_question.is_some() {
            return RemoteSessionState::WaitingAnswer;
        }
        if !session.pending_approvals.is_empty() || session.generation_waits() {
            return RemoteSessionState::WaitingPermission;
        }
        if session.is_agent_running {
            return RemoteSessionState::Working;
        }
        RemoteSessionState::Idle
    }

    /// The conversation a watcher gets on arrival: from the last compaction on,
    /// which is exactly what the person sees above the compacted marker.
    pub(super) fn remote_snapshot_of(messages: &[ChatMessage]) -> Vec<ChatMessage> {
        let from = messages
            .iter()
            .rposition(|message| message.id.starts_with("compact-part-"))
            .map(|index| index + 1)
            .unwrap_or(0);
        messages[from..].to_vec()
    }

    /// One message from an agent, through the only door there is: what the web
    /// is owed goes out first — the whole reply when the turn ends, a step
    /// otherwise — and this screen keeps its own conversation after.
    ///
    /// The channel is read in two places (everything already queued before a
    /// frame, and the one message that arrives while the loop waits), so the
    /// publishing cannot live in either of them alone: a step drained by the
    /// other door would never leave this computer, and the web would see the
    /// turn only in the burst at its end.
    pub(super) fn note_session_agent_message(&mut self, session_id: &str, msg: AgentMessage) {
        if matches!(msg, AgentMessage::ResponseComplete { .. }) {
            self.remote_note_turn_complete(session_id, &msg);
        } else {
            self.remote_note_step(session_id, &msg);
        }
        self.handle_session_agent_message(session_id, msg);
    }

    /// Everything already queued, for every session, in the order it arrived.
    /// Returns whether there was anything — that is what asks for a redraw.
    pub(super) fn drain_session_agent_messages(
        &mut self,
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<(String, AgentMessage)>,
    ) -> bool {
        let mut tagged: Vec<(String, AgentMessage)> = Vec::new();
        while let Ok(pair) = rx.try_recv() {
            tagged.push(pair);
        }
        let arrived = !tagged.is_empty();
        for (session_id, msg) in tagged {
            self.note_session_agent_message(&session_id, msg);
        }
        arrived
    }

    /// A finished step for a session that is on offer.
    ///
    /// Chunks are not steps: the letter-by-letter drip stays on this screen,
    /// and the whole reply travels when the turn ends (see
    /// `remote_note_turn_complete`).
    pub(super) fn remote_note_step(&mut self, key: &str, msg: &AgentMessage) {
        let Some(announced_id) = self.remote.offered.get(key).map(|offered| offered.id.clone())
        else {
            return;
        };
        if !Self::remote_message_is_a_step(msg) {
            return;
        }
        // An ask needs an id both sides can name: the web answers with it.
        let ask_id = match msg {
            AgentMessage::AskUserQuestion { .. } => {
                let id = uuid::Uuid::new_v4().to_string();
                self.remote.last_ask.insert(key.to_string(), id.clone());
                Some(id)
            }
            _ => None,
        };
        // Nothing is cloned that the answer being written would duplicate: the
        // loop hands us a reference, and a step is a finished thing.
        let steps = blazer_core::wire::translate_agent_message(
            &blazer_core::wire::WireContext {
                session_id: &announced_id,
                client_runs_tools: false,
                ask_id: ask_id.as_deref(),
                ask_options: None,
            },
            msg.clone(),
        );
        if let Some(link) = self.remote.link.as_ref() {
            link.step(&announced_id, steps);
        }
    }

    /// The whole reply of a turn that just ended, then the step that closes it.
    /// This is the one place a message travels as a message instead of as a
    /// drip: the web shows the finished text, not the typing.
    pub(super) fn remote_note_turn_complete(&mut self, key: &str, msg: &AgentMessage) {
        let Some(offered) = self.remote.offered.get(key).cloned() else {
            return;
        };
        let announced_id = offered.id;
        let AgentMessage::ResponseComplete { .. } = msg else {
            return;
        };
        let text = self
            .sessions
            .get(key)
            .and_then(|session| session.streaming_response.as_ref())
            .map(|stream| stream.content.clone())
            .unwrap_or_default();
        let thinking = self
            .sessions
            .get(key)
            .and_then(|session| session.streaming_response.as_ref())
            .map(|stream| stream.thinking.clone())
            .unwrap_or_default();
        let mut steps = Vec::new();
        if !thinking.trim().is_empty() {
            steps.push(ServerMessage::Thinking {
                content: thinking,
                session_id: announced_id.clone(),
            });
        }
        if !text.trim().is_empty() {
            steps.push(ServerMessage::Chunk {
                content: text,
                session_id: announced_id.clone(),
            });
        }
        if let Some(link) = self.remote.link.as_ref() {
            link.step(&announced_id, steps);
        }
        self.remote_note_step(key, msg);
        if offered.keep {
            self.remote_upload_copy(key);
        }
    }

    /// Messages that are not steps: the drip, the transient indicators and the
    /// live counters. Everything else is a finished thing worth showing.
    pub(super) fn remote_message_is_a_step(msg: &AgentMessage) -> bool {
        !matches!(
            msg,
            AgentMessage::ResponseChunk(_)
                | AgentMessage::ThinkingChunk(_)
                | AgentMessage::CanvasPreview { .. }
                | AgentMessage::ToolProgress { .. }
                | AgentMessage::ToolCallPending { .. }
                | AgentMessage::LlmCallUsage { .. }
                | AgentMessage::UsageWindows(_)
                | AgentMessage::Compacting
                | AgentMessage::SubAgentResult { .. }
                | AgentMessage::SwarmEvent { .. }
                | AgentMessage::SwarmModeActivated { .. }
                | AgentMessage::SwarmModeDeactivated
                | AgentMessage::SwarmMemberAdded { .. }
                | AgentMessage::GoalActivated { .. }
                | AgentMessage::GoalFinished { .. }
                | AgentMessage::SessionMetadataUpdated { .. }
                | AgentMessage::SessionMetadataFailed { .. }
        )
    }

    /// The photo of a session, in answer to a watcher arriving.
    fn remote_answer_snapshot_request(&mut self, announced_id: &str) {
        let Some(key) = self
            .remote
            .offered
            .iter()
            .find(|(_, offered)| offered.id == announced_id)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        let Some(session) = self.sessions.get(&key) else {
            return;
        };
        let title = session
            .session
            .as_ref()
            .and_then(|entry| entry.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| crate::tr!(self, "remote-untitled-session").to_string());
        let messages = Self::remote_snapshot_of(&session.messages);
        if let Some(link) = self.remote.link.as_ref() {
            link.snapshot(announced_id, title, messages);
        }
        // What the session is waiting on rides behind the photo, in the same
        // vocabulary a live step uses: a question asked before the page was
        // opened is still a card with the id an answer is matched against.
        self.remote_note_waiting(&key, announced_id);
    }

    /// The card a browser has to see when it arrives mid-question: the
    /// permission the session is holding, and the question it was asked.
    ///
    /// Neither is in the conversation yet — both live in the turn that is
    /// still running — so the snapshot cannot carry them, and without them a
    /// watcher that joined late shows a session waiting for an answer with
    /// nothing to answer.
    fn remote_note_waiting(&mut self, key: &str, announced_id: &str) {
        let Some(session) = self.sessions.get(key) else {
            return;
        };
        let approval = session.pending_approvals.first().map(|approval| {
            (
                approval.id.clone(),
                approval.tool_name.clone(),
                approval.args.clone(),
                approval.risk_warning.clone(),
                approval.preview.clone(),
                approval.review_note.clone(),
            )
        });
        let question = session.pending_user_question.as_ref().map(|question| {
            (
                question.question.clone(),
                question.options.clone(),
                question.allow_freeform,
                question.rich.clone(),
                question.position,
            )
        });
        let mut steps = Vec::new();
        if let Some((id, tool_name, args, risk_warning, preview, review_note)) = approval {
            steps.extend(blazer_core::wire::translate_agent_message(
                &blazer_core::wire::WireContext {
                    session_id: announced_id,
                    client_runs_tools: false,
                    ask_id: None,
                    ask_options: None,
                },
                AgentMessage::ToolRequest {
                    tool_id: id,
                    tool_name,
                    args,
                    requires_approval: true,
                    risk_warning,
                    preview,
                    review_note,
                },
            ));
        }
        if let Some((question, options, allow_freeform, rich, position)) = question {
            // The same id the live step used, so an answer arriving after the
            // reload closes the question it belongs to.
            let ask_id = self
                .remote
                .last_ask
                .entry(key.to_string())
                .or_insert_with(|| uuid::Uuid::new_v4().to_string())
                .clone();
            steps.extend(blazer_core::wire::translate_agent_message(
                &blazer_core::wire::WireContext {
                    session_id: announced_id,
                    client_runs_tools: false,
                    ask_id: Some(&ask_id),
                    ask_options: None,
                },
                AgentMessage::AskUserQuestion {
                    question,
                    options,
                    allow_freeform,
                    rich,
                    position,
                },
            ));
        }
        if let Some(link) = self.remote.link.as_ref() {
            link.step(announced_id, steps);
        }
    }

    /// Everything the remote side needs doing, once per loop turn: sessions
    /// opened under `/remote all`, the state each one is in, and the orders
    /// that arrived. Cheap — a handful of hash lookups when nothing is on.
    pub(super) async fn remote_pump(&mut self) {
        if self.remote_all {
            let keys: Vec<String> = self
                .sessions
                .iter()
                .filter(|(_, session)| !session.is_subagent && !session.is_btw && !session.read_only)
                .map(|(key, _)| key.clone())
                .collect();
            for key in keys {
                if !self.remote.is_offered(&key) {
                    let _ = self.remote_offer(&key, false);
                }
            }
        }
        if self.remote.link.is_none() {
            return;
        }

        // The state, only when it changed.
        for key in self.remote.offered_keys() {
            let Some(session) = self.sessions.get(&key) else {
                continue;
            };
            // A question answered here (on the keyboard) closes its id: an
            // answer arriving late from the web must not reach the agent as a
            // second response to something it is no longer waiting on.
            if session.pending_user_question.is_none() {
                self.remote.last_ask.remove(&key);
            }
            let state = Self::remote_state_of(session);
            if self.remote.last_state.get(&key) == Some(&state) {
                continue;
            }
            self.remote.last_state.insert(key.clone(), state);
            if let (Some(link), Some(announced_id)) = (
                self.remote.link.as_ref(),
                self.remote.offered.get(&key).map(|offered| offered.id.clone()),
            ) {
                link.set_state(&announced_id, state);
            }
        }

        // The permission mode, also only when it changed. Changing it from the
        // web lands here like any other order, so this is what tells the other
        // watchers (and the web's own switches) that it took.
        for key in self.remote.offered_keys() {
            let Some(session) = self.sessions.get(&key) else {
                continue;
            };
            let mode = session.mode.clone();
            if self.remote.last_mode.get(&key) == Some(&mode) {
                continue;
            }
            self.remote.last_mode.insert(key.clone(), mode.clone());
            if let (Some(link), Some(announced_id)) = (
                self.remote.link.as_ref(),
                self.remote.offered.get(&key).map(|offered| offered.id.clone()),
            ) {
                link.set_mode(&announced_id, &mode);
            }
        }

        let commands: Vec<RemoteOwnerCommand> = {
            let Some(receiver) = self.remote.take_commands() else {
                return;
            };
            let mut drained = Vec::new();
            while let Ok(command) = receiver.try_recv() {
                drained.push(command);
            }
            drained
        };
        for command in commands {
            match command {
                RemoteOwnerCommand::SendSnapshot { session_id } => {
                    self.remote_answer_snapshot_request(&session_id);
                }
                RemoteOwnerCommand::Order { session_id, order } => {
                    self.remote_apply_order(&session_id, order).await;
                }
                RemoteOwnerCommand::Epoch { session_id, epoch } => {
                    if let Some(key) = self
                        .remote
                        .offered
                        .iter()
                        .find(|(_, offered)| offered.id == session_id)
                        .map(|(key, _)| key.clone())
                    {
                        self.remote.epoch.insert(key, epoch);
                    }
                }
                RemoteOwnerCommand::CopyRefused { session_id, reason } => {
                    let key = self
                        .remote
                        .offered
                        .iter()
                        .find(|(_, offered)| offered.id == session_id)
                        .map(|(key, _)| key.clone());
                    if let Some(key) = key {
                        // Somebody else owns the session now: stop writing over
                        // it and say so, here and on the web.
                        if let Some(offered) = self.remote.offered.get_mut(&key) {
                            offered.keep = false;
                        }
                        let text = crate::tui::i18n::t(
                            &self.lang,
                            "cmd-remote-copy-refused",
                            &[("reason", &reason)],
                        )
                        .to_string();
                        self.push_system_message(text);
                    }
                }
                RemoteOwnerCommand::Pong => {}
                // A message from a session on another machine, relayed by the
                // server: this client's own `peers.remote` decides what to do
                // with it, exactly as it does for a local peer.
                RemoteOwnerCommand::Peer {
                    session_id,
                    message,
                } => {
                    self.receive_remote_peer(&session_id, message);
                }
                // Another computer is taking the session (`/take`): let go of
                // it as the web's stop would, upload what there is, and answer.
                RemoteOwnerCommand::Release { session_id } => {
                    self.remote_let_go(&session_id);
                }
                // This offer lost the session to another computer while this
                // process was away: read-only here from now on.
                RemoteOwnerCommand::NotOwner {
                    session_id,
                    epoch,
                    machine,
                } => {
                    self.remote_lost_ownership(&session_id, epoch, &machine);
                }
            }
        }
    }

    /// The server asks this owner to let go: another computer is taking the
    /// session. The turn is stopped as Esc stops it, what there is goes up, and
    /// then this window says it has let go — in that order, on one socket, so
    /// the copy lands under the number that is still this owner's.
    fn remote_let_go(&mut self, announced_id: &str) {
        let Some(key) = self.remote_key_for(announced_id) else {
            return;
        };
        if self
            .sessions
            .get(&key)
            .is_some_and(|session| session.is_agent_running)
        {
            self.switch_to_session_key(&key);
            self.abandon_active_turn();
        }
        self.remote_upload_copy_then_release(&key);
        // From here this window reads it: the work continues on the computer
        // that asked for it.
        if let Some(session) = self.sessions.get_mut(&key) {
            session.read_only = true;
            session.remote_machine = None;
        }
        // Not offered any more, and no `Gone`: the server keeps the session and
        // its copy for the computer that took it.
        self.remote.offered.remove(&key);
        let text = crate::tr!(self, "remote-released").to_string();
        self.push_system_message(text);
    }

    /// This offer lost: ownership moved while this process was away. The
    /// session is read-only here now, and what never made it to the server is
    /// offered as a session of its own — the two histories never mix.
    fn remote_lost_ownership(&mut self, announced_id: &str, epoch: u64, machine: &str) {
        let Some(key) = self.remote_key_for(announced_id) else {
            return;
        };
        if let Some(session) = self.sessions.get_mut(&key) {
            session.read_only = true;
            session.remote_machine = Some(machine.to_string());
        }
        self.remote.offered.remove(&key);
        self.remote.epoch.insert(key, epoch);
        let text = crate::tr!(self, "remote-lost-ownership", machine = machine).to_string();
        self.push_system_message(text);
    }

    fn remote_key_for(&self, announced_id: &str) -> Option<String> {
        self.remote
            .offered
            .iter()
            .find(|(_, offered)| offered.id == announced_id)
            .map(|(key, _)| key.clone())
    }

    /// Upload the copy as it stands and then say this owner has let go. The two
    /// frames are queued by the same task, so the copy is written under the
    /// number that is still this owner's when the server reads the answer.
    fn remote_upload_copy_then_release(&mut self, key: &str) {
        let Some(offered) = self.remote.offered.get(key).cloned() else {
            return;
        };
        let Some(sender) = self.remote.link.as_ref().map(|link| link.sender()) else {
            return;
        };
        let dir = self.remote_session_dir(key);
        let messages = self
            .sessions
            .get(key)
            .map(|session| Self::remote_snapshot_of(&session.messages))
            .unwrap_or_default();
        let epoch = self.remote.epoch.get(key).copied().unwrap_or(1);
        let session_id = offered.id;
        let machine = blazer_common::client_identity::machine_name();
        let install_id = blazer_common::client_identity::install_id();
        tokio::task::spawn_blocking(move || {
            // A session that was never saved has no folder to pack; the answer
            // still has to travel, or the other computer waits for nothing.
            if let Some(bundle) = dir.as_ref().and_then(|dir| {
                crate::tui::session_sync::build_bundle(dir, &[session_id.clone()])
                    .ok()
                    .filter(|bundle| !bundle.is_empty())
            }) {
                sender.send_copy(&session_id, epoch, &machine, &install_id, bundle, messages);
            }
            sender.send_released(&session_id);
        });
    }

    /// Send the session's copy to the server: the folder, packed, and the
    /// conversation from the last compaction on.
    ///
    /// Packing touches the disk, so it happens on its own blocking task and the
    /// loop keeps running; the frame goes out when it is ready. A session with
    /// no file yet (never saved) has nothing to copy, and says nothing.
    pub(super) fn remote_upload_copy(&mut self, key: &str) {
        let Some(offered) = self.remote.offered.get(key).cloned() else {
            return;
        };
        if !offered.keep {
            return;
        }
        let Some(sender) = self.remote.link.as_ref().map(|link| link.sender()) else {
            return;
        };
        let Some(dir) = self.remote_session_dir(key) else {
            return;
        };
        let Some(session) = self.sessions.get(key) else {
            return;
        };
        let messages = Self::remote_snapshot_of(&session.messages);
        let epoch = self.remote.epoch.get(key).copied().unwrap_or(1);
        let session_id = offered.id;
        let machine = blazer_common::client_identity::machine_name();
        let install_id = blazer_common::client_identity::install_id();
        tokio::task::spawn_blocking(move || {
            let Ok(bundle) = crate::tui::session_sync::build_bundle(&dir, &[session_id.clone()])
            else {
                return;
            };
            // An empty bundle means the session was never saved: there is no
            // folder to copy, and an empty copy would replace a good one.
            if bundle.is_empty() {
                return;
            }
            sender.send_copy(&session_id, epoch, &machine, &install_id, bundle, messages);
        });
    }

    /// Where this session's folder is, if it has one. A session lives under its
    /// project's sessions dir; the current workspace is where a brand-new one
    /// will land.
    pub(super) fn remote_session_dir(&self, key: &str) -> Option<std::path::PathBuf> {
        let project_dir = self
            .sessions
            .get(key)
            .and_then(|session| session.session.as_ref())
            .and_then(|entry| entry.project_dir.clone());
        let mut candidates = Vec::new();
        if let Some(project_dir) = project_dir.filter(|dir| !dir.trim().is_empty()) {
            candidates.push(Self::sessions_dir_for_workspace(std::path::Path::new(
                &project_dir,
            )));
        }
        candidates.push(Self::local_sessions_dir());
        candidates.extend(Self::all_known_session_dirs());
        candidates
            .into_iter()
            .find(|dir| blazer_core::session_dir(dir, key).is_dir())
    }

    /// An order from the web, applied as if it had been typed here.
    pub(super) async fn remote_apply_order(&mut self, announced_id: &str, order: ClientMessage) {
        let Some(key) = self
            .remote
            .offered
            .iter()
            .find(|(_, offered)| offered.id == announced_id)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        match order {
            // A message starts a turn, and a turn belongs to the session in
            // front: focus follows the order, as it would if the person had
            // switched to that session to type.
            ClientMessage::Message {
                content,
                attachments,
                ..
            } => {
                self.remote_start_turn(&key, content, attachments).await;
            }
            ClientMessage::InjectUserMessage { content, steer, .. } => {
                if steer {
                    self.remote_steer(&key, content);
                } else if !self.remote_remind(&key, content.clone()) {
                    // An injection carries ids, not files: only a new turn can
                    // bring an attachment with it.
                    self.remote_start_turn(&key, content, Vec::new()).await;
                }
            }
            ClientMessage::StopGeneration { session_id } => {
                // A stop has to say which conversation it stops. Without one
                // nothing is cut and the person is told why (2026-11-30).
                if session_id
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty)
                {
                    self.push_system_message_to(
                        &key,
                        "stop_generation needs the conversation it stops: the order carried no session_id",
                    );
                    return;
                }
                self.switch_to_session_key(&key);
                self.abandon_active_turn();
            }
            ClientMessage::ApproveToolExecution { id, payload } => {
                self.remote_decide_tool(&key, &id, true, payload, None);
            }
            ClientMessage::RejectToolExecution { id, reason } => {
                self.remote_decide_tool(&key, &id, false, None, reason);
            }
            ClientMessage::AnswerUserQuestion {
                id,
                answer,
                selected,
                ..
            } => {
                if self.remote.last_ask.get(&key) == Some(&id) {
                    self.remote.last_ask.remove(&key);
                    self.remote_answer_question(&key, answer, selected);
                }
            }
            ClientMessage::SetPermissionMode { mode, .. } => {
                if let Some(mode) = super::session_mode::canonical_mode(mode.trim()) {
                    self.switch_to_session_key(&key);
                    self.set_active_session_mode(mode);
                }
            }
            // Everything else is not something a watcher can ask of a session
            // that lives here.
            _ => {}
        }
        if let Some(session) = self.sessions.get_mut(&key) {
            session.scroll_offset = usize::MAX;
        }
    }

    async fn remote_start_turn(&mut self, key: &str, content: String, attachments: Vec<String>) {
        // A file from the phone lands in the session first: a turn that starts
        // without it would answer a message that asked about a picture nobody
        // can see.
        let taken = match self.remote_take_attachments(key, &attachments) {
            Ok(taken) => taken,
            Err(error) => {
                self.push_system_message(error);
                return;
            }
        };
        let content = format!("{content}{}", taken.note);
        if content.trim().is_empty() && taken.saved.is_empty() {
            return;
        }
        self.switch_to_session_key(key);
        // What the person was writing in this session stays theirs.
        let draft = self
            .sessions
            .get_mut(key)
            .map(|session| {
                (
                    std::mem::take(&mut session.input),
                    session.input_cursor,
                )
            })
            .unwrap_or_default();
        if let Some(session) = self.sessions.get_mut(key) {
            session.input = content.clone();
            session.input_cursor = content.len();
        }
        self.handle_submit_kind(SubmitKind::Typed).await;
        if let Some(session) = self.sessions.get_mut(key) {
            session.input = draft.0;
            session.input_cursor = draft.1;
        }
        self.remote_mark_user_message(key, &content, &taken.saved);
    }

    /// It reached the model from a phone, and the transcript says so — and
    /// shows the file that came with it, because that is where the person put
    /// it.
    fn remote_mark_user_message(
        &mut self,
        key: &str,
        content: &str,
        attachments: &[blazer_common::protocol::ChatAttachment],
    ) {
        if let Some(session) = self.sessions.get_mut(key) {
            if let Some(message) = session.messages.iter_mut().rev().find(|message| {
                matches!(message.role, MessageRole::User)
                    && message.kind.is_none()
                    && message.content == content
            }) {
                message.kind = Some("remote".to_string());
                if !attachments.is_empty() {
                    message.attachments = attachments.to_vec();
                }
            }
        }
    }

    fn remote_remind(&mut self, key: &str, content: String) -> bool {
        if content.trim().is_empty() {
            return true;
        }
        self.switch_to_session_key(key);
        self.send_active_reminder(content)
    }

    fn remote_steer(&mut self, key: &str, content: String) {
        self.switch_to_session_key(key);
        self.interrupt_and_queue_steer(content, Vec::new());
    }

    fn remote_decide_tool(
        &mut self,
        key: &str,
        tool_id: &str,
        approve: bool,
        payload: Option<serde_json::Value>,
        deny_reason: Option<String>,
    ) {
        let Some(session) = self.sessions.get_mut(key) else {
            return;
        };
        let Some(position) = session
            .pending_approvals
            .iter()
            .position(|approval| approval.id == tool_id)
        else {
            // Already answered here, or never asked of this session.
            return;
        };
        // The approval goes first so the ordinary paths (which work on the
        // head of the list) decide it exactly as they would for a keystroke.
        let approval = session.pending_approvals.remove(position);
        session.pending_approvals.insert(0, approval);
        self.switch_to_session_key(key);
        if approve {
            if let Some(payload) = payload {
                self.approve_tool_with_payload(payload);
            } else {
                self.approve_pending_tool();
            }
        } else {
            self.remote_deny_tool(deny_reason.as_deref());
        }
    }

    /// `approve_pending_tool`, carrying the batch approval's selection.
    fn approve_tool_with_payload(&mut self, payload: serde_json::Value) {
        let Some(session) = self.active_session_mut() else {
            return;
        };
        let Some(approval) = session.pending_approvals.first().cloned() else {
            return;
        };
        session.pending_approvals.remove(0);
        if let Some(tx) = &session.agent_host_tx {
            let _ = tx.send(HostMessage::ApproveToolWithPayload {
                tool_id: approval.id,
                payload,
            });
        }
    }

    /// `deny_pending_tool` runs detached from the borrow of what it just read,
    /// and it is async for no reason this path needs: it sends one message.
    fn remote_deny_tool(&mut self, reason: Option<&str>) {
        let Some(session) = self.active_session_mut() else {
            return;
        };
        let Some(approval) = session.pending_approvals.first().cloned() else {
            return;
        };
        session.pending_approvals.remove(0);
        let reason = reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(str::to_string);
        if let Some(tx) = &session.agent_host_tx {
            let _ = tx.send(HostMessage::RejectTool {
                tool_id: approval.id.clone(),
                reason: reason.clone(),
            });
        }
        session.denied_tool_ids.insert(approval.id.clone());
        if let Some(stream) = session.streaming_response.as_mut() {
            if let Some(tool) = stream
                .tool_results
                .iter_mut()
                .find(|tool| tool.id == approval.id)
            {
                tool.status = ToolStatus::Rejected;
                if let Some(reason) = &reason {
                    tool.result = Some(ToolExecutionResult {
                        success: false,
                        output: reason.clone(),
                        error: None,
                        metadata: ToolMetadata::default(),
                    });
                }
            }
        }
        if session.pending_approvals.is_empty() {
            self.status = AppStatus::Generating;
        }
        self.save_history();
    }

    /// The answer to the question this session was asked, from the web.
    fn remote_answer_question(&mut self, key: &str, answer: String, selected: Vec<usize>) {
        let Some(session) = self.sessions.get_mut(key) else {
            return;
        };
        let Some(tx) = session.agent_host_tx.as_ref() else {
            return;
        };
        // A question of the multi-question form is answered with what the
        // remote side ticked, so the model gets the same record it would have
        // got with the person on this screen. A legacy answer, with nothing
        // ticked, travels as it always did.
        let message = if selected.is_empty() {
            HostMessage::UserInputResponse(answer)
        } else {
            HostMessage::UserInputSelection {
                selected,
                text: answer,
            }
        };
        if tx.send(message).is_err() {
            return;
        }
        // The answer borrowed the composer on the way in; give back what the
        // person was writing when the question arrived.
        if let Some(question) = session.pending_user_question.take() {
            if let Some(text) = question.parked_input {
                session.input = text;
                session.input_cursor = question.parked_input_cursor.min(session.input.len());
                session.pending_images = question.parked_images;
            }
        }
        self.switch_to_session_key(key);
        self.clear_input_selection();
        self.status = AppStatus::Generating;
        self.save_history();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::remote_session::RemoteSessionState;

    fn push_outcome(app: &mut App, key: &str, machine: &str, step: TakeStep) {
        app.remote_take_inflight.insert(key.to_string());
        app.remote_take_inbox
            .lock()
            .unwrap()
            .push(RemoteTakeOutcome {
                key: key.to_string(),
                machine: machine.to_string(),
                step,
            });
    }

    /// `/take` ya no espera en el hilo de la interfaz: la petición corre
    /// en el runtime y deja su respuesta en la bandeja, que el bucle vacía.
    #[test]
    fn a_finished_take_lands_on_the_ui_thread() {
        let mut app = App::default();
        let sid = app.active_session_id.clone().expect("default session");
        push_outcome(&mut app, &sid, "workstation", TakeStep::NoAnswer);

        assert!(app.poll_remote_take_inbox(), "the answer is drained");
        assert!(
            app.remote_take_inflight.is_empty(),
            "the session is no longer in flight"
        );
        let last = app
            .sessions
            .get(&sid)
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default();
        assert!(
            last.contains("workstation"),
            "the answer names the machine that did not reply: {last}"
        );

        // An empty inbox changes nothing, and does not repaint.
        assert!(!app.poll_remote_take_inbox());
    }

    /// La espera no puede volver al hilo de la interfaz: el comando que pide la
    /// sesión no tiene ninguna llamada bloqueante.
    #[test]
    fn the_take_command_never_blocks_the_ui_thread() {
        let source = include_str!("app_remote.rs");
        let start = source
            .find("fn remote_take_command")
            .expect("the command is in this file");
        let rest = &source[start..];
        let end = rest.find("fn settle_remote_take").expect("the settle follows");
        let body = &rest[..end];
        assert!(
            !body.contains("block_on"),
            "/take must not wait on the UI thread: {body}"
        );
        assert!(
            body.contains("remote_take_inbox"),
            "the answer has to travel through the inbox: {body}"
        );
    }

    /// The server's listing, as the picker reads it: copies of another
    /// computer's sessions, and nothing else.
    #[test]
    fn only_other_computers_copies_come_to_the_picker() {
        let listing = serde_json::json!({ "sessions": [
            { "id": "local", "origin": null, "title": "mía" },
            { "id": "mismo", "origin": "remote", "machine": "este-pc",
              "install_id": "inst-aqui", "has_copy": true,
              "uploaded_at": "2026-11-18T10:00:00Z" },
            // This installation's own copy: it is in the local list already.
            { "id": "sin-copia", "origin": "remote", "machine": "workstation",
              "install_id": "inst-otra", "has_copy": false },
            { "id": "workstation-viva", "origin": "remote", "machine": "workstation",
              "install_id": "inst-otra", "has_copy": true, "connected": true,
              "uploaded_at": "2026-11-18T09:00:00Z", "title": "Arreglar el build",
              "workspace": "/w", "state": "working" },
            { "id": "portatil", "origin": "remote", "machine": "portatil",
              "has_copy": true, "uploaded_at": "2026-11-17T08:00:00Z",
              "title": "Otra", "workspace": "/x" },
            // Another installation on this same machine is still another
            // owner: it is not written from here.
            { "id": "otra-inst", "origin": "remote", "machine": "este-pc",
              "install_id": "inst-otra-2", "has_copy": true,
              "uploaded_at": "2026-11-16T08:00:00Z" },
            // Nothing says whose it is: guessing would put somebody else's
            // session on this list as if it were ours to bring.
            { "id": "sin-datos", "origin": "remote", "has_copy": true },
        ]});

        let rows = App::remote_copy_rows(&listing, "inst-aqui", "este-pc");

        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["workstation-viva", "portatil", "otra-inst"]);
        let live = &rows[0];
        assert_eq!(live.machine, "workstation");
        assert!(live.connected);
        assert_eq!(live.uploaded_at.as_deref(), Some("2026-11-18T09:00:00Z"));
        assert_eq!(live.title.as_deref(), Some("Arreglar el build"));
        assert_eq!(live.workspace, "/w");
        assert!(!rows[1].connected, "no owner connected is not an error");
    }

    /// The folder a session that came from another computer continues in here:
    /// its own when it exists, otherwise the question — with a project of this
    /// computer that has the same name as the proposal. Nothing is created.
    #[test]
    fn a_folder_that_is_not_here_is_asked_about_never_created() {
        let home = tempfile::tempdir().expect("tempdir");
        let blazer = home.path().join("proyectos/blazer");
        std::fs::create_dir_all(&blazer).expect("the same project");
        let known = vec![blazer.clone(), home.path().join("proyectos/otra")];

        // The session's own folder is here: nothing to ask.
        assert!(matches!(
            App::remote_session_folder(&blazer.display().to_string(), &known),
            RemoteFolder::Here(ref folder) if folder == &blazer
        ));

        // It is not, but this computer has a project with the same name.
        match App::remote_session_folder("/otra-casa/proyectos/blazer", &known) {
            RemoteFolder::Ask { proposed } => assert_eq!(proposed.as_deref(), Some(blazer.as_path())),
            other => panic!("{other:?}"),
        }

        // Neither: ask, with nothing to propose, and create nothing.
        let missing = home.path().join("por-venir");
        match App::remote_session_folder("/otra-casa/proyectos/nada", &known) {
            RemoteFolder::Ask { proposed } => assert!(proposed.is_none()),
            other => panic!("{other:?}"),
        }
        assert!(!missing.exists());
        assert!(!home.path().join("proyectos/nada").exists());

        // A session that never recorded a folder is the same question.
        assert!(matches!(
            App::remote_session_folder("  ", &known),
            RemoteFolder::Ask { proposed: None }
        ));
    }

    /// The three answers `/take` can get, and what each one means: taken,
    /// "its owner is away, do you want to go ahead", or nothing changed.
    #[test]
    fn the_answer_to_a_take_says_which_of_the_three_it_is() {
        assert_eq!(
            parse_take_answer(200, &serde_json::json!({ "taken": true, "epoch": 2 })),
            TakeStep::Taken { epoch: 2 }
        );
        assert_eq!(
            parse_take_answer(
                409,
                &serde_json::json!({
                    "needs_confirmation": true,
                    "machine": "workstation",
                    "uploaded_at": "2026-11-18T16:02:00Z"
                })
            ),
            TakeStep::NeedsYes {
                machine: "workstation".into(),
                uploaded_at: Some("2026-11-18T16:02:00Z".into()),
            }
        );
        // Away, and with no record of when it last uploaded.
        assert_eq!(
            parse_take_answer(
                409,
                &serde_json::json!({ "needs_confirmation": true, "machine": "workstation" })
            ),
            TakeStep::NeedsYes {
                machine: "workstation".into(),
                uploaded_at: None,
            }
        );
        // A different 409 is not a question: somebody else is taking it.
        assert_eq!(
            parse_take_answer(
                409,
                &serde_json::json!({
                    "error": "another computer is already taking this session"
                })
            ),
            TakeStep::Failed("another computer is already taking this session".into())
        );
        assert_eq!(
            parse_take_answer(504, &serde_json::json!({})),
            TakeStep::NoAnswer
        );
        assert_eq!(
            parse_take_answer(404, &serde_json::json!({})),
            TakeStep::NotACopy
        );
        assert_eq!(
            parse_take_answer(500, &serde_json::json!({ "error": "boom" })),
            TakeStep::Failed("boom".into())
        );
    }

    /// An owner that is here lets go: the turn is stopped as Esc stops it, the
    /// session stops being offered, and this window only reads it from then on.
    #[tokio::test]
    async fn a_release_stops_the_turn_and_leaves_the_session_read_only() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let (tx, mut host) = tokio::sync::mpsc::unbounded_channel();
        if let Some(session) = app.sessions.get_mut(&key) {
            session.agent_host_tx = Some(tx);
            session.is_agent_running = true;
        }
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: true,
            },
        );

        app.remote_let_go(&key);

        assert!(
            matches!(host.try_recv(), Ok(HostMessage::Cancel)),
            "the turn is cut, as Esc cuts it"
        );
        assert!(!app.remote.is_offered(&key), "it is not offered any more");
        let session = &app.sessions[&key];
        assert!(session.read_only, "this window only reads it now");
        assert!(session.remote_machine.is_none());
    }

    /// The owner that comes back after somebody else took the session: it is
    /// read-only here, says which computer has it, and stops being offered.
    /// What never left this computer is offered as a session of its own.
    #[test]
    fn a_lost_session_is_read_only_and_says_which_computer_has_it() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let key = app.active_session_id.clone().expect("a session");
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: true,
            },
        );

        app.remote_lost_ownership(&key, 2, "portatil");

        assert!(!app.remote.is_offered(&key));
        let session = &app.sessions[&key];
        assert!(session.read_only);
        assert_eq!(session.remote_machine.as_deref(), Some("portatil"));
        assert_eq!(app.remote.epoch.get(&key), Some(&2));
        let said = session
            .messages
            .iter()
            .map(|message| message.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(said.contains("portatil"), "{said}");
        assert!(
            said.contains("/fork"),
            "the unsent work is offered as a new session: {said}"
        );
    }

    /// A copy brought from another computer opens read-only, says which
    /// computer it is from, and does not claim the session: no owner lock, so
    /// it cannot start writing here by accident.
    #[test]
    fn a_brought_copy_opens_read_only_and_names_its_computer() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let id = "copia-de-workstation";
        let mut store = blazer_core::SessionStore::new_in_dir(dir.path(), id).expect("store");
        store
            .append(&blazer_core::SessionEntry::User {
                content: "desde la workstation".to_string(),
                ts: "2026-11-18T10:00:00Z".to_string(),
                kind: None,
            })
            .expect("append");
        drop(store);

        let entry = SessionIndexEntry {
            id: id.to_string(),
            title: Some("La de la workstation".into()),
            preview: None,
            project_dir: Some("/otra-casa/proyectos/blazer".into()),
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: Some(blazer_common::remote_session::REMOTE_ORIGIN.to_string()),
            created_at: "2026-11-18T10:00:00Z".into(),
            last_updated: "2026-11-18T10:00:00Z".into(),
        };
        let mut app = App::default();
        app.load_remote_copy_session(&entry, dir.path(), "workstation")
            .expect("the copy opens");

        let session = app.active_session().expect("the copy is on screen");
        assert!(session.read_only);
        assert_eq!(session.remote_machine.as_deref(), Some("workstation"));
        assert!(session.owner_lock.is_none(), "the lock is the owner's");
        assert_eq!(session.messages.len(), 1);
        assert_eq!(session.messages[0].content, "desde la workstation");
        assert!(!session.is_agent_running);
        assert!(
            app.pending_take.is_none(),
            "opening is not taking: nothing has moved"
        );
    }

    /// A copy whose folder is not on this computer stops at the question: no
    /// transcript is written anywhere and no folder appears.
    #[tokio::test]
    async fn a_copy_with_no_folder_here_asks_and_writes_nothing() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let row = RemoteCopyRow {
            id: "copia".into(),
            title: Some("La de la workstation".into()),
            machine: "workstation".into(),
            install_id: "inst-workstation".into(),
            uploaded_at: Some("2026-11-18T10:00:00Z".into()),
            workspace: "/otra-casa/proyectos/blazer".into(),
            connected: false,
        };

        let said = app.open_remote_copy(&row, None).await;
        assert!(said.contains("/remote folder"), "{said}");
        assert!(app.pending_remote_copy.is_some(), "the question is open");
        assert!(!std::path::Path::new("/otra-casa/proyectos/blazer").exists());

        // A folder that does not exist is refused outright, and still nothing
        // is created.
        let nowhere = std::path::PathBuf::from("/otra-casa/proyectos");
        let said = app.open_remote_copy(&row, Some(nowhere.clone())).await;
        assert!(said.contains("no existe"), "{said}");
        assert!(!nowhere.exists());
    }

    /// The old owner that comes back to a session somebody else took: what is
    /// still here is opened read-only and the server's copy is NOT unpacked
    /// over it, so the steps that never uploaded survive to be forked.
    #[tokio::test]
    async fn what_never_uploaded_is_not_overwritten_by_the_servers_copy() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let project = tempfile::tempdir().expect("tempdir");
        let id = "la-de-aqui";
        let sessions_dir = App::sessions_dir_for_workspace(project.path());
        let mut store =
            blazer_core::SessionStore::new_in_dir(&sessions_dir, id).expect("a local session");
        store
            .append(&blazer_core::SessionEntry::User {
                content: "esto no llegó a subirse".to_string(),
                ts: "2026-11-18T10:00:00Z".to_string(),
                kind: None,
            })
            .expect("append");
        drop(store);

        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let row = RemoteCopyRow {
            id: id.into(),
            title: Some("La de aquí".into()),
            machine: "portatil".into(),
            install_id: "inst-portatil".into(),
            uploaded_at: Some("2026-11-18T11:00:00Z".into()),
            workspace: project.path().display().to_string(),
            connected: false,
        };

        // No server is configured, and none is needed: this path must not
        // download anything.
        let said = app.open_remote_copy(&row, Some(project.path().to_path_buf())).await;
        assert!(said.contains("/fork"), "{said}");
        let session = app.active_session().expect("the local copy is open");
        assert!(session.read_only);
        assert_eq!(session.remote_machine.as_deref(), Some("portatil"));
        assert!(
            session
                .messages
                .iter()
                .any(|message| message.content == "esto no llegó a subirse"),
            "what never uploaded is still here"
        );

        // And it can be kept: `/fork` writes it as a session of this
        // computer, with a new id, leaving the lost one exactly as it was.
        let said = app.fork_session_in(&sessions_dir, Some("lo que no subió"));
        let kept = app.active_disk_session_id().expect("the new session");
        assert_ne!(kept, id);
        assert!(said.contains("lo que no subió"), "{said}");
        let kept_state = app.active_session().expect("the fork is open");
        assert!(!kept_state.read_only, "the new one is ours");
        assert!(kept_state
            .messages
            .iter()
            .any(|message| message.content == "esto no llegó a subirse"));
        let lost = &app.sessions[id];
        assert!(lost.read_only, "the lost one is still read-only");
        assert_eq!(
            lost.messages.len(),
            1,
            "and was not mixed with the new session"
        );
    }

    /// A stand-in for the server's owner socket: it takes the link and hands
    /// back every frame the client sends, as the JSON text it sent.
    async fn fake_owner_socket() -> (u16, tokio::sync::mpsc::UnboundedReceiver<String>) {
        use futures::StreamExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a test port");
        let port = listener.local_addr().expect("address").port();
        let (sent_tx, sent) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("the link connects");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("the upgrade");
            while let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) =
                socket.next().await
            {
                let _ = sent_tx.send(text.to_string());
            }
        });
        (port, sent)
    }

    /// One frame from the fake server, or a sentence saying which one never
    /// came.
    async fn next_frame(
        seen: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
        which: &str,
    ) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(15), seen.recv())
            .await
            .unwrap_or_else(|_| panic!("{which} never arrived"))
            .expect("the fake server is running")
    }

    /// The run loop reads the agent channel through two doors: everything
    /// already queued before a frame, and the one message that lands while it
    /// waits. Both have to publish, or a step the web is owed now is a step it
    /// only hears about with the burst at the end of the turn.
    #[tokio::test]
    async fn a_step_drained_before_a_frame_reaches_the_web_at_once() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (port, mut seen) = fake_owner_socket().await;
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.remote.link = Some(RemoteLink::connect(
            &format!("http://127.0.0.1:{port}"),
            "token",
        ));
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: false,
            },
        );

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send((
            key.clone(),
            AgentMessage::ToolRequest {
                tool_id: "t1".into(),
                tool_name: "ReadFile".into(),
                args: serde_json::json!({ "path": "a" }),
                requires_approval: false,
                risk_warning: None,
                preview: None,
                review_note: None,
            },
        ))
        .expect("queued");
        tx.send((
            key.clone(),
            AgentMessage::ToolCompleted {
                tool_id: "t1".into(),
                result: blazer_core::protocol::ToolResult::ok("listo"),
                parent_tool_id: None,
            },
        ))
        .expect("queued");
        assert!(
            app.drain_session_agent_messages(&mut rx),
            "both were drained"
        );

        let first = next_frame(&mut seen, "the call").await;
        assert!(
            first.contains("\"tool_request\""),
            "the call is the first step: {first}"
        );
        let second = next_frame(&mut seen, "the result").await;
        assert!(
            second.contains("\"tool_result\""),
            "the result follows the call: {second}"
        );
    }

    /// Somebody opens the page while the session is waiting on an answer. The
    /// question is not in the photo — it belongs to the turn that is still
    /// running — so it rides behind it as the very card the live step sends,
    /// with the id an answer coming back is matched against. Without it the web
    /// shows a session waiting for its person with nothing to answer.
    #[tokio::test]
    async fn a_question_asked_before_the_page_opened_is_a_card_that_can_be_answered() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (port, mut seen) = fake_owner_socket().await;
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.remote.link = Some(RemoteLink::connect(
            &format!("http://127.0.0.1:{port}"),
            "token",
        ));
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: false,
            },
        );
        let (answers_tx, mut answers) = tokio::sync::mpsc::unbounded_channel();
        let session = app.sessions.get_mut(&key).expect("the session");
        session.agent_host_tx = Some(answers_tx);
        session.pending_user_question = Some(PendingUserQuestion {
            question: "¿Sigo con el refactor?".into(),
            options: vec!["Sí".into(), "No".into()],
            allow_freeform: true,
            selected_option: None,
            freeform_active: false,
            freeform_answer: String::new(),
            freeform_answer_cursor: 0,
            freeform_answer_images: Vec::new(),
            parked_input: None,
            parked_input_cursor: 0,
            parked_images: Vec::new(),
            // A question of the form: the card that comes back after a reload
            // has to carry its header, its place in the call and its drawings,
            // or the page would show a bare question (decision 10.3).
            rich: Some(blazer_common::ask::AskQuestion {
                header: "Refactor".into(),
                question: "¿Sigo con el refactor?".into(),
                options: vec![
                    blazer_common::ask::AskOption {
                        label: "Sí".into(),
                        description: Some("hasta el final".into()),
                        preview: None,
                    },
                    blazer_common::ask::AskOption {
                        label: "No".into(),
                        description: None,
                        preview: Some(blazer_common::ask::AskPreview {
                            kind: blazer_common::ask::AskPreviewKind::Text,
                            content: "┌──┐\n│  │\n└──┘".into(),
                        }),
                    },
                ],
                multiple: false,
            }),
            position: Some(blazer_common::ask::AskPosition { index: 1, total: 3 }),
            toggled: vec![],
        });

        app.remote_answer_snapshot_request(&key);

        let photo = next_frame(&mut seen, "the photo").await;
        assert!(
            photo.contains("\"snapshot\""),
            "the conversation goes first: {photo}"
        );
        let card = next_frame(&mut seen, "the question").await;
        assert!(
            card.contains("\"ask_user_question\""),
            "the waiting question follows the photo: {card}"
        );
        let frame: serde_json::Value = serde_json::from_str(&card).expect("a frame");
        let asked = frame["messages"]
            .as_array()
            .and_then(|messages| {
                messages
                    .iter()
                    .find(|message| message["type"] == "ask_user_question")
            })
            .expect("the question is in the step");
        assert_eq!(asked["question"], "¿Sigo con el refactor?");
        assert_eq!(asked["options"][1], "No");
        // With everything: the header, the place in the call and the drawing
        // of the option, so the reloaded page is the card it was.
        assert_eq!(asked["rich"]["header"], "Refactor");
        assert_eq!(asked["rich"]["options"][0]["description"], "hasta el final");
        assert_eq!(asked["rich"]["options"][1]["preview"]["content"], "┌──┐\n│  │\n└──┘");
        assert_eq!(asked["position"]["index"], 1);
        assert_eq!(asked["position"]["total"], 3);
        let id = asked["id"].as_str().expect("an id the answer can name");

        // And it is answerable: the order the web sends closes this question
        // and reaches the agent that is waiting.
        app.remote_apply_order(
            &key,
            blazer_common::protocol::ClientMessage::AnswerUserQuestion {
                session_id: key.clone(),
                id: id.to_string(),
                answer: "Sí, adelante".into(),
                selected: vec![],
            },
        )
        .await;
        assert!(
            app.sessions[&key].pending_user_question.is_none(),
            "the answer closed the question"
        );
        match answers.try_recv().expect("the agent heard the answer") {
            HostMessage::UserInputResponse(answer) => assert_eq!(answer, "Sí, adelante"),
            other => panic!("expected the answer, got {other:?}"),
        }
    }

    /// The same for a permission: a card the person answers from the phone,
    /// whether it was asked before the page opened or after.
    #[tokio::test]
    async fn a_permission_the_session_is_holding_is_there_when_the_page_arrives() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (port, mut seen) = fake_owner_socket().await;
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.remote.link = Some(RemoteLink::connect(
            &format!("http://127.0.0.1:{port}"),
            "token",
        ));
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: false,
            },
        );
        app.sessions
            .get_mut(&key)
            .expect("the session")
            .pending_approvals
            .push(PendingApproval {
                id: "t-bash".into(),
                tool_name: "Bash".into(),
                args: serde_json::json!({ "command": "cargo test" }),
                risk_warning: None,
                preview: None,
                review_note: None,
            });

        app.remote_answer_snapshot_request(&key);

        let _photo = next_frame(&mut seen, "the photo").await;
        let card = next_frame(&mut seen, "the permission").await;
        let frame: serde_json::Value = serde_json::from_str(&card).expect("a frame");
        let asked = frame["messages"]
            .as_array()
            .and_then(|messages| {
                messages
                    .iter()
                    .find(|message| message["type"] == "tool_request")
            })
            .expect("the permission is in the step");
        assert_eq!(asked["id"], "t-bash");
        assert_eq!(asked["name"], "Bash");
        assert_eq!(asked["requires_approval"], true);
    }

    /// A release goes up in the order the server needs: the copy first, under
    /// the number that is still this owner's, and then the word that it has let
    /// go. The two frames travel on the one socket the link already has.
    #[tokio::test]
    async fn letting_go_uploads_the_copy_before_saying_it_has_let_go() {
        use futures::StreamExt;

        let _home = crate::tui::test_env::HomeGuard::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a test port");
        let port = listener.local_addr().expect("address").port();
        let (seen_tx, mut seen) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("the link connects");
            let mut socket = tokio_tungstenite::accept_async(stream)
                .await
                .expect("the upgrade");
            while let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(text))) =
                socket.next().await
            {
                let frame: blazer_common::remote_session::RemoteOwnerMessage =
                    serde_json::from_str(&text).expect("a frame");
                match frame {
                    blazer_common::remote_session::RemoteOwnerMessage::Copy {
                        owner_epoch, ..
                    } => {
                        let _ = seen_tx.send(format!("copy:{owner_epoch}"));
                    }
                    blazer_common::remote_session::RemoteOwnerMessage::Released {
                        session_id,
                    } => {
                        let _ = seen_tx.send(format!("released:{session_id}"));
                        break;
                    }
                    _ => {}
                }
            }
        });

        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let id = app.active_disk_session_id().expect("an id");
        // A session that has been saved once: there is a folder to pack.
        let sessions_dir = App::local_sessions_dir();
        std::fs::create_dir_all(blazer_core::session_dir(&sessions_dir, &id))
            .expect("a saved session");
        std::fs::write(
            blazer_core::session_file_path(&sessions_dir, &id),
            "{\"type\":\"user\",\"content\":\"hola\"}\n",
        )
        .expect("a transcript");
        if let Some(session) = app.sessions.get_mut(&key) {
            session.session = Some(SessionIndexEntry {
                id: id.clone(),
                title: Some("La de aquí".into()),
                preview: None,
                project_dir: Some(App::current_workspace_dir().display().to_string()),
                agent_slug: None,
                model: None,
                provider_id: None,
                parent_session_id: None,
                origin: None,
                created_at: String::new(),
                last_updated: String::new(),
            });
        }
        app.remote.link = Some(crate::remote_link::RemoteLink::connect(
            &format!("http://127.0.0.1:{port}"),
            "token",
        ));
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: id.clone(),
                keep: true,
            },
        );
        app.remote.epoch.insert(key.clone(), 3);

        app.remote_upload_copy_then_release(&key);

        let first = tokio::time::timeout(std::time::Duration::from_secs(15), seen.recv())
            .await
            .expect("the copy arrives")
            .expect("the fake server is running");
        let second = tokio::time::timeout(std::time::Duration::from_secs(15), seen.recv())
            .await
            .expect("the answer arrives")
            .expect("the fake server is running");
        assert_eq!(first, "copy:3", "the copy is written under the number held");
        assert_eq!(second, format!("released:{id}"));
    }

    /// `/take` in a session that is not another computer's copy says so
    /// and touches nothing.
    #[test]
    fn taking_what_is_not_a_copy_does_nothing() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        assert_eq!(
            app.take_command(&[]),
            crate::tui::i18n::t_simple(&app.lang, "remote-take-not-a-copy")
        );
        assert!(app.pending_take.is_none());
        assert!(!app.sessions.values().any(|session| session.read_only));
    }

    /// D6 — `/remote delete` asks first: with no `yes` nothing is sent, and
    /// what comes back is the confirmation, not a complaint about a missing
    /// server.
    #[test]
    fn deleting_a_copy_asks_before_it_does_anything() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let id = app.active_disk_session_id().expect("a session");
        assert_eq!(
            app.remote_command(&["delete"]),
            crate::tui::i18n::t(&app.lang, "remote-delete-confirm", &[("id", &id)]).to_string()
        );
    }

    #[test]
    fn the_order_speaks_one_vocabulary() {
        assert_eq!(parse_remote_request(&[]), RemoteRequest::Status);
        assert_eq!(parse_remote_request(&["live"]), RemoteRequest::ThisSession);
        assert_eq!(parse_remote_request(&["off"]), RemoteRequest::Off);
        assert_eq!(parse_remote_request(&["all"]), RemoteRequest::All);
        assert_eq!(parse_remote_request(&["all", "off"]), RemoteRequest::AllOff);
        assert_eq!(parse_remote_request(&["keep"]), RemoteRequest::Keep);
        // `/remote take` was retired on 03-12: taking a session is
        // `/take`, and the `/remote` family answers
        // the usage line for the word it no longer knows.
        assert_eq!(parse_remote_request(&["take"]), RemoteRequest::Usage);
        assert_eq!(parse_remote_request(&["take", "yes"]), RemoteRequest::Usage);
        assert_eq!(
            parse_remote_request(&["folder"]),
            RemoteRequest::Folder { path: None }
        );
        assert_eq!(
            parse_remote_request(&["folder", "/home/user/proyectos/blazer"]),
            RemoteRequest::Folder {
                path: Some("/home/user/proyectos/blazer".into())
            }
        );
        assert_eq!(parse_remote_request(&["keep", "x"]), RemoteRequest::Usage);
        // D6: archiving is reversible and deleting asks first. Both are
        // subcommands of `/remote`, never new orders.
        assert_eq!(
            parse_remote_request(&["archive"]),
            RemoteRequest::Archive { archived: true }
        );
        assert_eq!(
            parse_remote_request(&["archive", "off"]),
            RemoteRequest::Archive { archived: false }
        );
        assert_eq!(
            parse_remote_request(&["delete"]),
            RemoteRequest::Delete { confirm: false }
        );
        assert_eq!(
            parse_remote_request(&["delete", "yes"]),
            RemoteRequest::Delete { confirm: true }
        );
        assert_eq!(parse_remote_request(&["inventado"]), RemoteRequest::Usage);
    }

    fn session_with(state: RemoteSessionState) -> TuiSessionState {
        let mut session = TuiSessionState::new("s".into());
        match state {
            RemoteSessionState::Idle => {}
            RemoteSessionState::Working => session.is_agent_running = true,
            RemoteSessionState::WaitingPermission => {
                session.is_agent_running = true;
                session.pending_approvals.push(PendingApproval {
                    id: "t1".into(),
                    tool_name: "Bash".into(),
                    args: serde_json::json!({}),
                    risk_warning: None,
                    preview: None,
                    review_note: None,
                });
            }
            RemoteSessionState::WaitingAnswer => {
                session.is_agent_running = true;
                session.pending_user_question = Some(PendingUserQuestion {
                    question: "¿?".into(),
                    options: vec!["si".into()],
                    allow_freeform: false,
                    selected_option: None,
                    freeform_active: false,
                    freeform_answer: String::new(),
                    freeform_answer_cursor: 0,
                    freeform_answer_images: vec![],
                    parked_input: None,
                    parked_input_cursor: 0,
                    parked_images: vec![],
                    rich: None,
                    position: None,
                    toggled: vec![],
                });
            }
        }
        session
    }

    /// The four states the web draws, straight from what the session already
    /// tracks.
    #[test]
    fn the_state_comes_from_what_the_session_is_doing() {
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::Idle)),
            RemoteSessionState::Idle
        );
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::Working)),
            RemoteSessionState::Working
        );
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::WaitingPermission)),
            RemoteSessionState::WaitingPermission
        );
        assert_eq!(
            App::remote_state_of(&session_with(RemoteSessionState::WaitingAnswer)),
            RemoteSessionState::WaitingAnswer
        );
    }

    /// The announcement says where the work is and what the session is doing —
    /// including the permission mode, which the web draws as switches and can
    /// change from the phone.
    #[test]
    fn the_announcement_carries_the_permission_mode() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.sessions.get_mut(&key).unwrap().mode = "yolo".into();
        let info = app.remote_info_for(&key).expect("an announcement");
        assert_eq!(info.permission_mode, "yolo");

        app.sessions.get_mut(&key).unwrap().mode = "plan".into();
        let info = app.remote_info_for(&key).expect("an announcement");
        assert_eq!(info.permission_mode, "plan");
    }

    /// The photo starts at the last compaction: everything above the marker is
    /// already summarized and would only arrive twice.
    #[test]
    fn the_photo_starts_at_the_last_compaction() {
        let message = |id: &str, text: &str| ChatMessage {
            id: id.into(),
            role: MessageRole::User,
            content: text.into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: chrono::Utc::now(),
        };
        let messages = vec![
            message("1", "viejo"),
            message("compact-part-1", "compactado"),
            message("2", "nuevo"),
            message("3", "mas nuevo"),
        ];
        let snapshot = App::remote_snapshot_of(&messages);
        assert_eq!(
            snapshot.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            ["nuevo", "mas nuevo"]
        );
        // With no compaction, the whole conversation travels.
        assert_eq!(App::remote_snapshot_of(&messages[2..]).len(), 2);
    }

    /// Steps, not tokens: the drip and the transient indicators stay here.
    #[test]
    fn the_drip_is_not_a_step_and_finished_things_are() {
        assert!(!App::remote_message_is_a_step(&AgentMessage::ResponseChunk(
            "hola".into()
        )));
        assert!(!App::remote_message_is_a_step(&AgentMessage::ThinkingChunk(
            "pienso".into()
        )));
        assert!(!App::remote_message_is_a_step(&AgentMessage::Compacting));
        assert!(App::remote_message_is_a_step(&AgentMessage::ToolRequest {
            tool_id: "t1".into(),
            tool_name: "ReadFile".into(),
            args: serde_json::json!({}),
            requires_approval: false,
            risk_warning: None,
            preview: None,
            review_note: None,
        }));
        assert!(App::remote_message_is_a_step(&AgentMessage::AskUserQuestion {
            question: "¿?".into(),
            options: vec![],
            allow_freeform: true,
            rich: None,
            position: None,
        }));
        assert!(App::remote_message_is_a_step(&AgentMessage::ToolCompleted {
            tool_id: "t1".into(),
            result: blazer_core::protocol::ToolResult::ok("ok"),
            parent_tool_id: None,
        }));
    }

    /// The connection and the setting are different things: `/remote live`
    /// never touches the config file, and turning remote off for a session
    /// leaves the rest of the link alone.
    #[test]
    fn offering_one_session_is_memory_and_offering_all_is_a_setting() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        assert!(!app.remote.is_offered(&key));

        // No server configured for this process (a temp home has no
        // credential): the order says so and offers nothing.
        let message = app.remote_command(&["live"]);
        assert_eq!(message, crate::tr!(app, "cmd-remote-no-server").to_string());
        assert!(!app.remote.is_offered(&key));
    }

    /// Keep is live plus a copy: the same offer, flagged, so the turn that ends
    /// later knows it has to upload.
    #[test]
    fn keep_turns_an_offer_into_a_copy() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: false,
            },
        );
        assert!(app.remote_offer(&key, true).is_ok());
        assert!(app.remote.offered.get(&key).expect("offered").keep);
        // And the status bar says which of the two it is.
        app.lang = crate::tui::i18n::lang_es();
        let status = app.remote_status_text();
        assert_eq!(
            status.lines().next().unwrap_or_default(),
            crate::tui::i18n::t_simple(&app.lang, "cmd-remote-status-kept")
        );
    }

    /// The copy is the session's own folder, so the upload has to find it: in
    /// its project's sessions, or in the current workspace's.
    #[test]
    fn the_upload_finds_the_session_folder() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let sessions = App::sessions_dir_for_workspace(&App::current_workspace_dir());
        std::fs::create_dir_all(blazer_core::session_dir(&sessions, &key))
            .expect("a saved session");
        assert_eq!(app.remote_session_dir(&key), Some(sessions));

        // A session that was never saved has nothing to copy.
        let never_saved = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(app.remote_session_dir(never_saved), None);
        let _ = &mut app;
    }

    /// An order to keep a session with no server configured changes nothing:
    /// there is nowhere to put the copy, and the order says so.
    #[test]
    fn keep_without_a_server_says_so() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let message = app.remote_command(&["keep"]);
        assert_eq!(message, crate::tr!(app, "cmd-remote-no-server").to_string());
        assert!(!app.remote.is_offered(&key));
    }

    /// `/remote all` is the one part that is remembered.
    #[test]
    fn the_all_switch_is_written_to_the_client_config() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[connection]\nmode = \"direct\"\n").expect("write");

        let (_, mut config) = App::load_client_toml_at(&path).expect("load");
        assert!(!App::remote_all_in(&config));
        config.remote.get_or_insert_with(Default::default).all = true;
        App::save_client_toml(&path, &config).expect("save");

        let (_, reread) = App::load_client_toml_at(&path).expect("reload");
        assert!(App::remote_all_in(&reread));
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("[remote]"), "{text}");
        assert!(text.contains("all = true"), "{text}");
    }

    /// A session another window owns is shown here, not run here: offering it
    /// would hand the web something that cannot obey a single order.
    #[test]
    fn a_session_another_window_owns_is_not_offered() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.sessions.get_mut(&key).unwrap().read_only = true;
        assert_eq!(
            app.remote_command(&["live"]),
            crate::tr!(app, "cmd-remote-not-owner").to_string()
        );
        assert!(!app.remote.is_offered(&key));
    }

    /// An offered session with its host channel open, so what an order sends
    /// can be read back.
    fn offered_app(tool_id: &str) -> (App, String, tokio::sync::mpsc::UnboundedReceiver<HostMessage>) {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        if let Some(session) = app.sessions.get_mut(&key) {
            session.agent_host_tx = Some(tx);
            session.is_agent_running = true;
            session.pending_approvals.push(PendingApproval {
                id: tool_id.to_string(),
                tool_name: "Bash".into(),
                args: serde_json::json!({ "command": "ls" }),
                risk_warning: None,
                preview: None,
                review_note: None,
            });
        }
        app.remote.offered.insert(
            key.clone(),
            Offered {
                id: key.clone(),
                keep: false,
            },
        );
        (app, key, rx)
    }

    /// What the web sends goes down the same channel a keystroke goes down.
    #[tokio::test]
    async fn an_approval_from_the_web_approves_the_call_that_was_asked_about() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, mut host) = offered_app("t1");

        app.remote_apply_order(
            &key,
            ClientMessage::ApproveToolExecution {
                id: "t1".into(),
                payload: None,
            },
        )
        .await;

        match host.try_recv() {
            Ok(HostMessage::ApproveTool { tool_id }) => assert_eq!(tool_id, "t1"),
            other => panic!("{other:?}"),
        }
        assert!(app.sessions[&key].pending_approvals.is_empty());
    }

    /// A rejection and the answer to a question take the same road.
    #[tokio::test]
    async fn a_rejection_and_an_answer_from_the_web_take_the_same_road() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, mut host) = offered_app("t1");

        app.remote_apply_order(
            &key,
            ClientMessage::RejectToolExecution {
                id: "t1".into(),
                reason: Some("no lo toques".into()),
            },
        )
        .await;
        match host.try_recv() {
            Ok(HostMessage::RejectTool { tool_id, reason }) => {
                assert_eq!(tool_id, "t1");
                assert_eq!(
                    reason.as_deref(),
                    Some("no lo toques"),
                    "the web's reason travels with the rejection"
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(app.sessions[&key]
            .denied_tool_ids
            .contains("t1"));

        // The question the session is waiting on, by the id that was handed to
        // the web when the ask went out.
        app.sessions.get_mut(&key).unwrap().pending_user_question =
            Some(PendingUserQuestion {
                question: "¿sigo?".into(),
                options: vec!["si".into()],
                allow_freeform: true,
                selected_option: None,
                freeform_active: false,
                freeform_answer: String::new(),
                freeform_answer_cursor: 0,
                freeform_answer_images: vec![],
                parked_input: Some("lo que estaba escribiendo".into()),
                parked_input_cursor: 0,
                parked_images: vec![],
                rich: None,
                position: None,
                toggled: vec![],
            });
        app.remote
            .last_ask
            .insert(key.clone(), "q-1".into());

        app.remote_apply_order(
            &key,
            ClientMessage::AnswerUserQuestion {
                session_id: key.clone(),
                id: "q-1".into(),
                answer: "si".into(),
                selected: vec![],
            },
        )
        .await;
        match host.try_recv() {
            Ok(HostMessage::UserInputResponse(answer)) => assert_eq!(answer, "si"),
            other => panic!("{other:?}"),
        }
        // The composer goes back to what the person was writing.
        assert_eq!(app.sessions[&key].input, "lo que estaba escribiendo");
        assert!(app.sessions[&key].pending_user_question.is_none());
    }

    /// Stopping and changing the permission mode are orders too.
    #[tokio::test]
    async fn stopping_and_switching_mode_act_on_the_session_they_name() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, mut host) = offered_app("t1");

        app.remote_apply_order(
            &key,
            ClientMessage::StopGeneration {
                session_id: Some(key.clone()),
            },
        )
        .await;
        assert!(
            matches!(host.try_recv(), Ok(HostMessage::Cancel)),
            "the turn is cut, as Esc does"
        );

        app.remote_apply_order(
            &key,
            ClientMessage::SetPermissionMode {
                session_id: key.clone(),
                mode: "plan".into(),
            },
        )
        .await;
        assert_eq!(app.sessions[&key].mode, "plan");
    }

    /// The web's stop reaches the same state Esc does: the queue is left alone
    /// and the loop hands its first message over, instead of the message being
    /// shelved for another Enter (lote 177). Nothing here recovers a queue, so
    /// the two surfaces cannot drift.
    #[tokio::test]
    async fn a_remote_stop_lets_what_was_queued_go_out() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, _host) = offered_app("t1");
        // A message written from the phone while the turn ran waits in this
        // session's queue.
        app.command_queue().push(
            blazer_core::command_queue::QueuedCommand::UserTurn {
                text: "revisa el informe".into(),
                images: Vec::new(),
                citations: Vec::new(),
            },
            blazer_core::command_queue::CommandPriority::Normal,
        );

        app.remote_apply_order(
            &key,
            ClientMessage::StopGeneration {
                session_id: Some(key.clone()),
            },
        )
        .await;

        assert_eq!(
            app.command_queue().len(),
            1,
            "the stop does not move the queue"
        );
        app.process_next_queued_command().await;
        assert!(app.command_queue().is_empty(), "and it goes out");
        assert!(app.sessions[&key]
            .messages
            .iter()
            .any(|m| m.content == "revisa el informe"));
    }

    /// A stop that names no conversation cuts nothing: it used to be the
    /// order's only shape, so it was read as "stop whatever is running".
    #[tokio::test]
    async fn a_stop_that_names_no_conversation_cuts_nothing_and_says_so() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let (mut app, key, mut host) = offered_app("t1");

        app.remote_apply_order(
            &key,
            ClientMessage::StopGeneration { session_id: None },
        )
        .await;

        assert!(
            host.try_recv().is_err(),
            "a stop with no conversation must not cut the turn"
        );
        let last = app.sessions[&key]
            .messages
            .last()
            .expect("a notice in the transcript");
        assert!(
            last.content.contains("session_id"),
            "the notice must name what was missing: {}",
            last.content
        );
    }

    /// The transcript says the words came from a phone.
    #[test]
    fn a_message_that_arrived_remotely_is_marked_in_the_transcript() {
        let mut app = App::default();
        let key = app.active_session_id.clone().expect("a session");
        app.push_user_message("desde el móvil");
        app.remote_mark_user_message(&key, "desde el móvil", &[]);
        assert_eq!(
            app.sessions[&key].messages.last().unwrap().kind.as_deref(),
            Some("remote")
        );

        // A different message is left alone.
        app.push_user_message("tecleado aquí");
        app.remote_mark_user_message(&key, "otra cosa", &[]);
        assert_eq!(app.sessions[&key].messages.last().unwrap().kind, None);
    }

    /// «El «sí» de `/take` y la elección de `/remote folder` se hacen
    /// escribiendo órdenes»: the two questions the remote control asks are
    /// answered with the arrows and Enter, like every other picker, and the
    /// orders keep working for anyone who has them in their fingers.
    #[test]
    fn the_yes_the_take_question_wants_is_a_picker() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();

        let said = app.settle_remote_take(
            "copia".into(),
            "workstation".into(),
            TakeStep::NeedsYes {
                machine: "workstation".into(),
                uploaded_at: Some("2026-11-18T10:00:00Z".into()),
            },
        );

        // The order still explains itself, and the same answer is on screen.
        assert!(said.contains("/take yes"), "{said}");
        assert!(
            app.modal.is_some(),
            "the yes is asked with a picker, not only with an order"
        );
    }

    /// The folder question is a list of the folders this computer has, never a
    /// folder that is not there: the copy is not created to fit a session.
    #[tokio::test]
    async fn the_folder_the_copy_asks_for_is_a_picker() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        let row = RemoteCopyRow {
            id: "copia".into(),
            title: Some("La de la workstation".into()),
            machine: "workstation".into(),
            install_id: "inst-workstation".into(),
            uploaded_at: Some("2026-11-18T10:00:00Z".into()),
            workspace: "/otra-casa/proyectos/blazer".into(),
            connected: false,
        };

        app.open_remote_copy(&row, None).await;

        assert!(
            app.modal.is_some(),
            "the folder question opens a picker, not only a line to type"
        );
    }

    /// The row a stray Enter lands on is the one that moves nothing, and
    /// choosing it leaves the copy where it is.
    #[test]
    fn the_take_question_starts_on_no_and_enter_moves_nothing() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.settle_remote_take(
            "copia".into(),
            "workstation".into(),
            TakeStep::NeedsYes {
                machine: "workstation".into(),
                uploaded_at: None,
            },
        );

        let Some(AppModal::RemotePrompt(modal)) = app.modal.as_ref() else {
            panic!("the take question is a picker");
        };
        assert_eq!(
            modal.choices.get(modal.selected),
            Some(&RemotePromptChoice::TakeNo),
            "a stray Enter must not take the session"
        );

        assert!(app.confirm_remote_prompt());
        assert!(app.modal.is_none(), "Enter answers and closes");
        let said = app.sessions[&app.active_session_id.clone().unwrap()]
            .messages
            .last()
            .map(|message| message.content.clone())
            .unwrap_or_default();
        assert!(said.contains("workstation"), "{said}");
        assert!(said.contains("Nada se ha movido"), "{said}");
    }

    /// Esc leaves both questions without answering, and the notice says how
    /// to answer them by typing — the orders are still there.
    #[test]
    fn escape_closes_the_question_and_names_the_orders() {
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.open_remote_take_prompt();

        assert!(app.cancel_remote_prompt());
        assert!(app.modal.is_none());
        let said = app.sessions[&app.active_session_id.clone().unwrap()]
            .messages
            .last()
            .map(|message| message.content.clone())
            .unwrap_or_default();
        assert!(said.contains("/take yes"), "{said}");
        assert!(said.contains("/remote folder"), "{said}");
    }

    /// Asking for the folder again, with no path, reopens the same picker:
    /// the order is the shortcut, not the only way to answer.
    #[tokio::test]
    async fn the_folder_order_with_no_path_reopens_the_picker() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        app.lang = crate::tui::i18n::lang_es();
        app.pending_remote_copy = Some(PendingRemoteCopy {
            row: RemoteCopyRow {
                id: "copia".into(),
                title: None,
                machine: "workstation".into(),
                install_id: "inst-workstation".into(),
                uploaded_at: None,
                workspace: "/otra-casa/proyectos/blazer".into(),
                connected: false,
            },
            proposed: None,
        });

        app.remote_folder_command(None);

        let Some(AppModal::RemotePrompt(modal)) = app.modal.as_ref() else {
            panic!("/remote folder must answer with the picker, not only a line to type");
        };
        assert_eq!(
            modal.choices.last(),
            Some(&RemotePromptChoice::FolderManual),
            "the order stays, for a path none of the offered folders is"
        );
        assert!(
            modal
                .choices
                .iter()
                .filter_map(|choice| match choice {
                    RemotePromptChoice::Folder(folder) => Some(folder),
                    _ => None,
                })
                .all(|folder| folder.is_dir()),
            "a folder that is not here is never offered: {:?}",
            modal.choices
        );
    }

    /// The folders offered are the ones that exist, each once. The copy's own
    /// folder is never created to fit a session.
    #[test]
    fn the_folder_choices_are_the_folders_that_exist() {
        let home = tempfile::tempdir().expect("tempdir");
        let here = home.path().join("proyectos/blazer");
        std::fs::create_dir_all(&here).expect("the same project");
        let missing = home.path().join("por-venir");

        let choices = remote_folder_choices(
            &missing.display().to_string(),
            Some(&here),
            &[here.clone(), here.clone(), missing],
        );

        assert_eq!(choices, vec![here]);
    }
}
