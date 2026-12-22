use super::task_models::TaskSlot;
use super::*;

/// Title attempts a session gets per run of the TUI. A failed attempt releases
/// the session for a later turn; after this many, it stays unnamed until the
/// next start. Bounded so a dead endpoint is not called on every turn.
pub(super) const SESSION_TITLE_MAX_ATTEMPTS: u32 = 3;

pub(super) fn session_title_attempt_allowed(attempts: u32) -> bool {
    attempts < SESSION_TITLE_MAX_ATTEMPTS
}

/// Which model names a session in direct mode: the Title slot when one is
/// configured, otherwise the session's own active model. The recap's
/// aggregator refusal does not apply here, because the person chose the
/// active model and nothing is picked for them.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TitleModel {
    Configured,
    Active,
}

pub(super) fn title_model_choice(has_title_binding: bool) -> TitleModel {
    if has_title_binding {
        TitleModel::Configured
    } else {
        TitleModel::Active
    }
}

/// What one title attempt produced. A failure carries no title, so nothing is
/// written that would make the session look named.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TitleAttempt {
    Named(String),
    Failed(String),
}

/// Pick the title from the dedicated call, else from the `<META>` reply of the
/// summary call. Anything else is a failure with its reason.
pub(super) fn title_attempt_outcome(
    dedicated: Result<String, String>,
    metadata_xml: Option<&str>,
) -> TitleAttempt {
    if let Ok(title) = &dedicated {
        if !title.trim().is_empty() {
            return TitleAttempt::Named(title.clone());
        }
    }
    let from_metadata = metadata_xml
        .and_then(|value| extract_meta_tag(value, "TITLE"))
        .and_then(|value| blazer_core::sanitize_session_title(&value));
    if let Some(title) = from_metadata {
        return TitleAttempt::Named(title);
    }
    match dedicated {
        Err(reason) => TitleAttempt::Failed(reason),
        Ok(_) => TitleAttempt::Failed("no title in reply".to_string()),
    }
}

/// Wait for the title work. A panic inside it is reported as a failure, so the
/// inflight flag is always released.
pub(super) async fn settle_title_task(
    inner: tokio::task::JoinHandle<(TitleAttempt, Option<String>)>,
) -> (TitleAttempt, Option<String>) {
    match inner.await {
        Ok(outcome) => outcome,
        Err(error) => (
            TitleAttempt::Failed(format!("title task ended early: {error}")),
            None,
        ),
    }
}

impl App {
    /// The title the header shows for the active session. Display only: a
    /// session with no title shows its first message once the title budget is
    /// spent, and nothing is written. Before that, nothing is shown.
    pub(crate) fn visible_session_title(&self) -> Option<String> {
        let session = self.active_session()?;
        let entry = session.session.as_ref()?;
        if let Some(title) = entry.title.as_deref().filter(|t| !t.trim().is_empty()) {
            return Some(title.to_string());
        }
        // Display only, and shown while a title is still pending too: the
        // first message says more than a generic "no session" placeholder.
        // Nothing is written, so later title attempts are not blocked.
        naming_inputs(&session.messages)
            .0
            .map(|first| normalize_inline_text(&first))
    }

    /// A title attempt ended without a title. Releases the inflight flag so a
    /// later turn can try again. A preview from the attempt is kept; no title
    /// is written, so the session is not marked as generated.
    pub(super) fn on_session_title_failed(
        &mut self,
        session_id: &str,
        reason: &str,
        preview: Option<String>,
    ) {
        self.session_metadata_inflight.remove(session_id);
        tracing::warn!(
            target: "blazer::naming",
            session_id = %session_id,
            %reason,
            "title not generated; will retry on a later turn"
        );
        if preview.is_some() {
            self.apply_session_metadata(session_id, None, preview);
        }
    }

    pub(super) fn normalize_mode_value(mode: &str) -> String {
        match mode.trim().to_lowercase().as_str() {
            "question" => "chat".to_string(),
            // Every picker mode has to be listed here. This used to be
            // `chat | ask | edit | auto | plan`, which left "yolo" to fall
            // into the catch-all below and come back as "chat" — so a YOLO
            // session was decided as a chat session, and a chat session runs
            // the old `tool_permissions.json` check (removed 2026-11-02)
            // instead of honouring what the agent already decided. That is why
            // `bash` kept asking for approval with YOLO on: the mode string
            // that says "ask about nothing" was never seen as itself.
            //
            // The picker list is `PICKER_MODES`; this must not fall behind it.
            m if crate::tui::session_mode::PICKER_MODES.contains(&m) => m.to_string(),
            _ => "chat".to_string(),
        }
    }

    /// The one way to change a session's mode. The agent of a running turn was
    /// built with the old mode and decides approvals itself, so it is told too:
    /// relabelling only the TUI left a "yolo" session asking for every bash
    /// call until the next message (2026-10-26).
    pub(super) fn set_active_session_mode(&mut self, new_mode: &str) {
        let is_coordinator =
            self.active_session_id.is_some() && self.swarm_coordinator_id == self.active_session_id;
        // The transcript on disk is named by the session's own id
        // (`TuiSessionState.session`), not by the TUI key in `active_session_id`.
        let mut session_id = None;
        if let Some(s) = self.active_session_mut() {
            s.mode = new_mode.to_string();
            session_id = s.session.as_ref().map(|entry| entry.id.clone());
            if let Some(tx) = s.agent_host_tx.as_ref().filter(|_| !is_coordinator) {
                let _ = tx.send(blazer_core::protocol::HostMessage::SetPermissionMode {
                    mode: super::session_mode::permission_mode_for(new_mode),
                });
            }
        }
        // P5: switching into `auto` is the moment to say the jail is not
        // there. Said once per session, so flipping back and forth is quiet.
        if let Some(key) = self.active_session_id.clone() {
            let status = blazer_core::tools::jail::status();
            self.note_auto_jail(&key, new_mode, &status);
        }
        // Saved with the session, or reopening it would show the creation-time
        // mode ("chat") instead of the one it was used in. In the session's own
        // folder: written under the launch folder, a conversation opened from
        // another project found no file to guard on and the mode was dropped.
        // A read-only session belongs to another window, which owns its transcript.
        if let Some(id) = session_id.filter(|_| !self.active_session_is_read_only()) {
            let sessions_dir = self.session_store_dir();
            super::session_mode::persist_session_mode(&sessions_dir, &id, new_mode);
        }
    }

    /// The wheel `Shift+Tab` turns (07-12): `ask → edit → auto → yolo → plan →
    /// ask…`. It takes the path `/mode` takes — `set_active_session_mode` — so
    /// the agent of a running turn hears about it and the session keeps the
    /// mode when it reopens, and it acts on the session that has the keyboard:
    /// that is a focused sub-agent while one is on screen, exactly as `/mode`
    /// has always done.
    pub(super) fn cycle_session_mode(&mut self) {
        let next = super::session_mode::next_mode(self.display_mode_name());
        self.set_active_session_mode(next);
        let msg = tr!(self, "mode-changed-to", mode = self.display_mode_name()).into_owned();
        self.push_system_message(msg);
    }

    /// P5 (lotes 105 and 105c) and 105d: `auto` is the mode where the reviewer
    /// answers and the person hardly intervenes, so the jail is the net. When it
    /// cannot be there, the person has to hear it — once per session, in the
    /// language they are reading, and with the reason that is true here (Linux
    /// misses `bwrap`; Windows and macOS have no jail to miss, `jail_notice`).
    /// The session remembers having said it, so the next turn and `/status`
    /// agree and the transcript is not spammed.
    ///
    /// `yolo` says nothing: it is everything approved and no cage, on purpose,
    /// and a warning there would describe the mode as a fault.
    ///
    /// `status` is an argument on purpose: the probe is cached process-wide,
    /// and a test has to be able to say "this machine has no bwrap".
    pub(super) fn note_auto_jail(
        &mut self,
        session_key: &str,
        mode: &str,
        status: &blazer_core::tools::jail::JailStatus,
    ) {
        if super::session_mode::permission_mode_for(mode) != blazer_core::PermissionMode::BypassPermissions
        {
            return;
        }
        let Some(problem) = status.problem() else {
            return;
        };
        if self
            .sessions
            .get(session_key)
            .is_none_or(|session| session.auto_jail_said)
        {
            return;
        }
        let text = jail_notice::auto_notice(&self.lang, self.host, problem);
        self.push_system_message_to(session_key, text);
        if let Some(session) = self.sessions.get_mut(session_key) {
            session.auto_jail_said = true;
        }
    }

    pub(super) fn is_chat_mode(&self) -> bool {
        self.active_session()
            .map_or(false, |s| matches!(s.mode.as_str(), "chat" | "question"))
    }

    /// Single source of truth for "the agent is busy" (submitting now would need
    /// to queue/interrupt instead of running immediately). Historically this
    /// 3-way check got re-typed ad hoc at each call site, and some of them
    /// silently dropped `WaitingUserInput` (an AskUserQuestion pending) —
    /// letting Ctrl+Enter/Ctrl+Shift+Enter/the `!reminder` prefix fall through
    /// to handle_submit()'s OWN busy-check instead of their intended
    /// HostMessage::Reminder/Cancel+redirect path, so the message silently sat
    /// in command_queue until the whole turn ended instead of reaching the
    /// model. Route every "is busy" decision through this one function so it
    /// can't drift again.
    pub(super) fn is_agent_busy(&self) -> bool {
        matches!(
            self.status,
            AppStatus::Generating | AppStatus::WaitingApproval | AppStatus::WaitingUserInput
        )
    }

    /// Whether NEW input to the FOCUSED session should wait (be queued) rather
    /// than submit now. Unlike `is_agent_busy`, the "generating" half is checked
    /// PER-SESSION: a background swarm keeps the global `status == Generating`
    /// even when the focused coordinator is idle, and that must not make the
    /// coordinator look busy (it stranded member-completion wakes until the user
    /// typed). Modal waits (approval / user input) are genuinely app-wide and
    /// still block.
    pub(super) fn active_input_should_wait(&self) -> bool {
        matches!(
            self.status,
            AppStatus::WaitingApproval | AppStatus::WaitingUserInput
        ) || self
            .active_session()
            .map(|s| s.is_agent_running || s.agent_host_tx.is_some())
            .unwrap_or(false)
    }

    /// Whether the agent is stopped waiting for the person: an approval to
    /// give, a question to answer. A «ya» cannot be read until they do, and
    /// the queue row says so instead of promising a moment that has not come.
    pub(super) fn agent_waits_for_the_person(&self) -> bool {
        matches!(
            self.status,
            AppStatus::WaitingApproval | AppStatus::WaitingUserInput
        ) || self.active_session().is_some_and(|s| {
            !s.pending_approvals.is_empty()
                || s.pending_user_question.is_some()
                || s.generation_waits()
        })
    }

    pub(super) fn display_mode_name(&self) -> &str {
        if self.is_chat_mode() {
            "chat"
        } else if let Some(s) = self.active_session() {
            match s.mode.as_str() {
                "ask" | "edit" | "auto" | "yolo" | "plan" => s.mode.as_str(),
                _ => "chat",
            }
        } else {
            "chat"
        }
    }

    /// Devuelve la carpeta del proyecto en config dir, creándola si falta.
    pub(super) fn project_config_dir() -> Option<std::path::PathBuf> {
        let base = blazer_common::machine_guard::blazer_config_dir()?;
        let folder_name = std::env::current_dir()
            .ok()?
            .file_name()?
            .to_string_lossy()
            .to_string();
        let project_dir = base.join(folder_name);
        std::fs::create_dir_all(&project_dir).ok()?;
        Some(project_dir)
    }

    /// The same config folder for a project named by its path, so a session
    /// opened from another folder keeps its metadata there. The folder is still
    /// named after the project (not its workspace id): an existing
    /// installation keeps finding what it wrote.
    pub(super) fn project_config_dir_in(workspace: &Path) -> Option<std::path::PathBuf> {
        let base = blazer_common::machine_guard::blazer_config_dir()?;
        let project_dir = base.join(workspace.file_name()?.to_string_lossy().to_string());
        std::fs::create_dir_all(&project_dir).ok()?;
        Some(project_dir)
    }

    pub(super) fn project_sessions_dir() -> Option<PathBuf> {
        let dir = Self::project_config_dir()?.join("sessions");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }

    pub(super) fn project_current_session_path() -> Option<PathBuf> {
        Some(Self::project_config_dir()?.join("current_session.json"))
    }

    /// The metadata mirror of a session that lives in `workspace`.
    pub(super) fn project_session_history_path_in(
        workspace: &Path,
        session_id: &str,
    ) -> Option<PathBuf> {
        let dir = Self::project_config_dir_in(workspace)?.join("sessions");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir.join(format!("{}.json", session_id)))
    }

    pub(super) fn sync_session_metadata(&mut self) {
        if let Some(s) = self.active_session_mut() {
            if let Some(session) = s.session.as_mut() {
                session.last_updated = chrono::Utc::now().to_rfc3339();
            }
        }
    }

    pub(super) fn apply_session_metadata(
        &mut self,
        session_id: &str,
        title: Option<String>,
        preview: Option<String>,
    ) -> bool {
        let title = title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let preview = preview
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);

        tracing::warn!(
            target: "blazer::naming",
            session_id = %session_id,
            title = title.as_deref().unwrap_or("<none>"),
            map_keys = ?self.sessions.keys().collect::<Vec<_>>(),
            "apply_session_metadata: enter"
        );

        let found = self.update_session_metadata_in_memory(session_id, &title, &preview);
        if found {
            tracing::warn!(target: "blazer::naming", session_id = %session_id, "apply: in-memory HIT (by inner id)");
        } else {
            tracing::warn!(target: "blazer::naming", session_id = %session_id, "apply: in-memory MISS (no session with this inner id)");
        }

        match SessionStore::new_in_dir_with_project(
            &self.session_store_dir_of_disk_id(session_id),
            session_id,
            Some(&self.session_workspace_dir_of_disk_id(session_id)),
        ) {
            Ok(mut store) => {
                let result = store.append_metadata(title.as_deref(), preview.as_deref(), None);
                tracing::warn!(target: "blazer::naming", session_id = %session_id, ok = result.is_ok(), "apply: append_metadata to disk");
            }
            Err(error) => {
                tracing::warn!(target: "blazer::naming", session_id = %session_id, %error, "apply: SessionStore::new_for_project FAILED");
            }
        }

        title.is_some() || preview.is_some()
    }

    /// Updates the in-memory `SessionIndexEntry` for the session identified by its
    /// **inner** id (`s.session.id`). Returns whether a matching session was found
    /// and updated. Pure (no filesystem) so the lookup is unit-testable.
    pub(super) fn update_session_metadata_in_memory(
        &mut self,
        session_id: &str,
        title: &Option<String>,
        preview: &Option<String>,
    ) -> bool {
        // Look up by the inner SessionIndexEntry.id, NOT the `self.sessions` map
        // key. For main sessions the map is keyed by `TuiSessionState.id` while
        // `ensure_session` mints an independent uuid for the `SessionIndexEntry`,
        // so `get_mut(session_id)` (the inner id) always missed and the generated
        // title never reached the live session (T4 root cause).
        let Some(s) = self
            .sessions
            .values_mut()
            .find(|s| s.session.as_ref().is_some_and(|e| e.id == session_id))
        else {
            return false;
        };
        if let Some(session) = s.session.as_mut() {
            if let Some(title) = title.clone() {
                session.title = Some(title);
            }
            if preview.is_some() {
                session.preview = preview.clone();
            }
            session.last_updated = chrono::Utc::now().to_rfc3339();
        }
        true
    }

    pub(super) fn maybe_generate_local_session_metadata(&mut self) {
        // The TUI always manages sessions locally regardless of connection mode —
        // "server" mode only changes the LLM endpoint, not session ownership.
        let Some(key) = self.active_session_id.clone() else {
            tracing::warn!(target: "blazer::naming", "skip: no active session");
            return;
        };
        self.maybe_generate_session_metadata_for(&key);
    }

    /// The naming attempt for ONE session, focused or not. A turn that ends
    /// while another session is in front used to get no attempt at all — the
    /// attempt ran only from the focused session's turn end — so a session
    /// that did all its work in the background kept the first message as its
    /// title until the person sent another message there (lote 261).
    pub(super) fn maybe_generate_session_metadata_for(&mut self, key: &str) {
        // The attempt runs in its own task. A caller with no Tokio runtime
        // (a sync test driving events by hand) cannot run it and must not
        // panic on the spawn; in the TUI there is always a runtime.
        if tokio::runtime::Handle::try_current().is_err() {
            tracing::warn!(target: "blazer::naming", session_key = %key, "skip: no async runtime to run the attempt in");
            return;
        }
        let s = match self.sessions.get(key) {
            Some(s) => s,
            None => {
                tracing::warn!(target: "blazer::naming", session_key = %key, "skip: no such session");
                return;
            }
        };
        // Swarm-member mirror sessions live in the AGENT's subagent store, not
        // the workspace. Titling one here called SessionStore::new_for_project,
        // which CREATED a stub session (session_start + session_meta) in the
        // workspace dir and upserted it into the workspace index — that's how
        // swarm members ended up at the top of the recents list (2026-07-20).
        if s.is_subagent {
            return;
        }
        // A margin (`/btw`) is a copy in the temp folder that dies on the way
        // back: a title for it would be a model call spent on a name nobody
        // will ever read, written into a folder that is about to disappear.
        if s.is_btw {
            return;
        }

        let Some(session) = s.session.as_ref() else {
            tracing::warn!(target: "blazer::naming", session_key = %key, "skip: session has no SessionIndexEntry");
            return;
        };
        let session_id = session.id.clone();
        if self.session_metadata_inflight.contains(&session_id) {
            tracing::warn!(target: "blazer::naming", session_id = %session_id, "skip: already inflight");
            return;
        }

        let (first_user, last_user, last_assistant) = naming_inputs(&s.messages);
        let message_count = s
            .messages
            .iter()
            .filter(|message| matches!(message.role, MessageRole::User | MessageRole::Assistant))
            .count();

        let (Some(first_user), Some(representative_user), Some(last_assistant)) =
            (first_user, last_user, last_assistant)
        else {
            tracing::warn!(
                target: "blazer::naming",
                session_id = %session_id,
                message_count,
                "skip: missing first_user/last_user/last_assistant (empty content?)"
            );
            return;
        };
        if message_count < 2 {
            tracing::warn!(target: "blazer::naming", session_id = %session_id, message_count, "skip: message_count < 2");
            return;
        }

        // The guards are the session's own file, in the session's own folder:
        // the panel `key`, not the one in front. Read in the focused session's
        // folder they cannot see the name a background session from another
        // project already has, and the attempt regenerated over it (encargo 278).
        let sessions_dir = self.session_store_dir_of(key);
        if blazer_core::session_has_locked_title(&sessions_dir, &session_id) {
            tracing::warn!(target: "blazer::naming", session_id = %session_id, "skip: title locked");
            return;
        }
        if blazer_core::session_has_generated_meta(&sessions_dir, &session_id) {
            tracing::warn!(target: "blazer::naming", session_id = %session_id, "skip: metadata already generated once");
            return;
        }
        let needs_refresh = metadata_needs_refresh(
            &session.title.as_deref().unwrap_or(""),
            session.preview.as_deref(),
            &first_user,
        );
        if !needs_refresh {
            tracing::warn!(
                target: "blazer::naming",
                session_id = %session_id,
                title = session.title.as_deref().unwrap_or(""),
                "skip: metadata_needs_refresh=false"
            );
            return;
        }

        let existing_preview = session
            .preview
            .as_deref()
            .and_then(blazer_core::sanitize_session_preview);
        let system = "/no_think You generate chat session metadata. Given a conversation, output ONLY the following XML with no other text — replace the placeholders with real content:\n<META><TITLE>{{2-6 word title specific to the topic, never repeat a generic greeting}}</TITLE><SUMMARY>{{one-line summary, max 90 characters}}</SUMMARY></META>".to_string();
        let prompt = format!(
            "Recent user message:\n{}\n\nRecent assistant reply:\n{}",
            truncate_inline(&representative_user, 500),
            truncate_inline(&last_assistant, 700),
        );
        let tx = self.session_events_tx.clone();

        // Routing key for session_events_tx: handle_session_agent_message() gates
        // delivery on `self.sessions.contains_key(routing_id)` — the OUTER map key
        // (TuiSessionState.id), same convention every other event producer uses
        // (mod.rs's regular agent-event forwarder tags with `active_session_id`).
        // `session_id` above is the INNER SessionIndexEntry.id (`ensure_session`
        // mints it independently — T4), which apply_session_metadata/
        // update_session_metadata_in_memory correctly search by, and must stay
        // that way in the AgentMessage payload below. But tagging the OUTER
        // tuple/routing slot with that same inner id made the dispatcher's
        // contains_key() check fail whenever the two ids differ (routine for
        // "main" sessions) -> "received agent event for unknown session,
        // dropping" -> apply_session_metadata never runs -> session_metadata_
        // inflight never clears -> the session is stuck with no title forever.
        // Confirmed live in ~/.blazer/tui.log 2026-06-29: a session sat in
        // "skip: already inflight" for 6 minutes straight after exactly this drop.
        //
        // The routing key is the session's own map key, not whichever session
        // happens to be focused when the attempt runs: the attempt can now
        // fire for a session whose turn ended in the background (lote 261).
        let routing_id = key.to_string();
        // The metadata call names the title model when one was chosen, and
        // the connection itself — mode, provider/model, server url/token —
        // is captured here too: both computed before the spawn so nothing
        // borrows `self` inside the async block. The connection clone is the
        // omen-alpha fix for this path: without it `backend_complete`/
        // `backend_title` would re-read `client.toml` from inside the
        // detached task, and a sibling TUI process could rewrite it while
        // this metadata call is in flight.
        let connection = self.connection_snapshot.clone();
        // The pair this session runs on, captured before the spawn so the
        // detached task never reads `self`.
        //
        // It is what the metadata and title calls name. They used to name at
        // most a model — the Title slot's, in server mode — so the server, a
        // relay, answered with its ACTIVE provider: on 03-12 that was the one a
        // sibling session had left behind, and a session whose bar said
        // `gpt-6.2-sol` was titled by Inkling. A Title slot still wins for the
        // title itself (`backend_title` resolves that binding whole).
        let (session_model, session_provider) = self.session_model_pair_for(key);
        // With no Title slot, direct mode names the session with the model the
        // person already chose (`TitleModel::Active`), on any provider. Nothing
        // is picked for them, so the aggregator refusal of the recap does not
        // apply here.
        let attempts = self
            .session_title_attempts
            .get(&session_id)
            .copied()
            .unwrap_or(0);
        if !session_title_attempt_allowed(attempts) {
            tracing::warn!(
                target: "blazer::naming",
                session_id = %session_id,
                attempts,
                "skip: title attempts used up for this run"
            );
            return;
        }
        self.session_title_attempts
            .insert(session_id.clone(), attempts + 1);
        self.session_metadata_inflight.insert(session_id.clone());
        tracing::warn!(
            target: "blazer::naming",
            session_id = %session_id,
            attempt = attempts + 1,
            "spawning metadata task"
        );

        // The work runs in its own task so a panic inside it is seen from
        // outside (`settle_title_task`) and still reports back.
        let work_session = session_id.clone();
        let inner = tokio::spawn(async move {
            let meta_session = Some(work_session.clone());
            let metadata_result = Self::backend_complete(
                &connection,
                system,
                prompt,
                512,
                session_provider.clone(),
                session_model.clone(),
                meta_session,
            )
            .await;
            match &metadata_result {
                Ok(value) => {
                    tracing::warn!(target: "blazer::naming", session_id = %work_session, len = value.len(), "backend_complete OK")
                }
                Err(error) => {
                    tracing::warn!(target: "blazer::naming", session_id = %work_session, %error, "backend_complete ERR")
                }
            }
            let metadata_xml = metadata_result.ok();
            // Prefer the dedicated title route (separate provider → runs in
            // parallel with the main turn); fall back to the <META> parse.
            let dedicated = Self::backend_title(
                &connection,
                representative_user,
                Some(work_session.clone()),
                session_provider,
                session_model,
            )
            .await;
            if let Err(error) = &dedicated {
                tracing::warn!(target: "blazer::naming", session_id = %work_session, %error, "backend_title ERR");
            }
            let attempt = title_attempt_outcome(dedicated, metadata_xml.as_deref());
            let preview = metadata_xml
                .as_deref()
                .and_then(|value| extract_meta_tag(value, "SUMMARY"))
                .and_then(|value| blazer_core::sanitize_session_preview(&value))
                .or(existing_preview)
                .unwrap_or_else(|| truncate_inline(&last_assistant, 90));
            (attempt, Some(preview))
        });

        tokio::spawn(async move {
            let (attempt, preview) = settle_title_task(inner).await;
            let event = match attempt {
                TitleAttempt::Named(name) => AgentMessage::SessionMetadataUpdated {
                    session_id,
                    name,
                    preview,
                },
                TitleAttempt::Failed(reason) => AgentMessage::SessionMetadataFailed {
                    session_id,
                    reason,
                    preview,
                },
            };
            let _ = tx.send((routing_id, event));
        });
    }
}

/// Naming inputs from a transcript: first/last user messages and last
/// assistant reply **with actual text**. Agentic turns produce assistant (and
/// occasionally user) messages whose content is empty (tool-only / attachment-
/// only); the old find-then-filter bailed whenever the newest message of a
/// role happened to be empty, so long agentic sessions never got auto-named.
///
/// Only the PERSON's words may name the session (lote 261): a note the runtime
/// wrote into the user slot, a peer session's message or a tool result riding
/// that role used to become the title — a session was named from what the
/// session read, not from the person's request. The core's `is_person_message`
/// keeps the same rule for the wire history; the transcript carries a `kind`
/// instead, so the check lives here too.
pub(super) fn naming_inputs(
    messages: &[ChatMessage],
) -> (Option<String>, Option<String>, Option<String>) {
    /// Content prefixes that say a message was not written by the person.
    const NOT_THE_PERSON: &[&str] = &[
        "[Tool:",
        "<system_reminder>",
        "[Injected]",
        "[Injected mid-session]",
        "[Runtime context",
        "[Session summary",
        "[System note",
        "[Goal check]",
        "[Rolling context summary",
        "[Images returned by the tool calls",
        "<agent_event",
        "[peer-message",
    ];
    let text_of = |message: &ChatMessage| {
        // A note the runtime wrote into the user slot is not the person's
        // words, whatever its text says.
        if message.kind.as_deref() == Some(blazer_core::INJECTED_KIND) {
            return None;
        }
        let trimmed = message.content.trim();
        if NOT_THE_PERSON
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
        {
            return None;
        }
        // A slash line is an order, known or not, never a title. A path that
        // starts with `/` is not command-shaped, so `/etc/hosts` can still
        // name a session.
        if matches!(message.role, MessageRole::User) && looks_like_slash_command(trimmed) {
            return None;
        }
        // A bare "." or "?" is not what the conversation is about. When the
        // first turn failed at the provider (30-11, Inkling) that dot was the
        // only thing on record, so the session got named "Quick check in" —
        // and a generated title is never generated again. Naming waits for the
        // first message with words in it instead.
        if !trimmed.chars().any(char::is_alphanumeric) {
            return None;
        }
        Some(trimmed.to_string())
    };
    let first_user = messages
        .iter()
        .filter(|m| matches!(m.role, MessageRole::User))
        .find_map(text_of);
    let last_user = messages
        .iter()
        .rev()
        .filter(|m| matches!(m.role, MessageRole::User))
        .find_map(text_of)
        .or_else(|| first_user.clone());
    let last_assistant = messages
        .iter()
        .rev()
        .filter(|m| matches!(m.role, MessageRole::Assistant))
        .find_map(text_of);
    (first_user, last_user, last_assistant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::session_state::TuiSessionState;
    use blazer_core::SessionIndexEntry;

    /// Encargo 278 A — the disk guards of a naming attempt must read the folder
    /// of the session being named, not the folder of the session in front.
    /// Since lote 261 the attempt runs per session (a background turn included),
    /// but the guards still read `session_store_dir()` — the FOCUSED session's
    /// folder. A background session whose transcript lives in another project's
    /// folder had `session_has_generated_meta` and `session_has_locked_title`
    /// read in the wrong folder: the title already on disk was not seen, and
    /// the attempt regenerated over it (or over a title the person locked).
    #[tokio::test]
    async fn a_background_sessions_title_guards_read_its_own_folder() {
        use blazer_core::SessionEntry;

        let _home = crate::tui::test_env::HomeGuard::new();
        let focused_dir = tempfile::tempdir().unwrap();
        let background_dir = tempfile::tempdir().unwrap();
        let mut app = App::default();
        let focused_key = app.active_session_id.clone().expect("default session");
        let now = chrono::Utc::now().to_rfc3339();
        let entry = |id: &str| SessionIndexEntry {
            id: id.to_string(),
            title: Some("Blazer Session".into()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: now.clone(),
            last_updated: now.clone(),
        };
        {
            let s = app.sessions.get_mut(&focused_key).expect("focused session");
            s.store_dir = Some(focused_dir.path().to_path_buf());
            s.session = Some(entry("focused-inner"));
        }
        // The background session's transcript, in ITS OWN folder, already titled.
        let bg_key = "bg-key".to_string();
        let bg_inner = "bg-inner".to_string();
        {
            let mut store = SessionStore::new_in_dir(background_dir.path(), &bg_inner).unwrap();
            store
                .append(&SessionEntry::User {
                    content: "el encargo de B".into(),
                    ts: now.clone(),
                    kind: None,
                })
                .unwrap();
            store
                .append(&SessionEntry::Assistant {
                    content: "la respuesta de B".into(),
                    thinking: None,
                    ts: now.clone(),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                })
                .unwrap();
            store
                .append_metadata(Some("Título ya generado"), None, None)
                .unwrap();
        }
        {
            let mut state = TuiSessionState::new(bg_key.clone());
            state.store_dir = Some(background_dir.path().to_path_buf());
            state.session = Some(entry(&bg_inner));
            state.messages = vec![
                msg(MessageRole::User, "el encargo de B"),
                msg(MessageRole::Assistant, "la respuesta de B"),
            ];
            app.sessions.insert(bg_key.clone(), state);
        }
        // The other session stays in front while B's turn ends.
        assert_eq!(app.active_session_id.as_deref(), Some(focused_key.as_str()));

        app.maybe_generate_session_metadata_for(&bg_key);

        assert!(
            !app.session_metadata_inflight.contains(&bg_inner),
            "no attempt may start: the title is already on disk in the session's OWN folder"
        );
        assert_eq!(
            app.session_title_attempts.get(&bg_inner).copied(),
            None,
            "the attempt budget is not spent on an already-titled session"
        );
    }

    fn msg(role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role,
            content: content.to_string(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            timestamp: chrono::Utc::now(),
            kind: None,
        }
    }

    fn msg_kind(role: MessageRole, content: &str, kind: &str) -> ChatMessage {
        let mut message = msg(role, content);
        message.kind = Some(kind.to_string());
        message
    }

    /// Lote 261 — the title must come from the person's words. A note the
    /// runtime wrote into the user slot (the reviewer's critique, a goal
    /// check) or a tool result riding that role used to be picked as "the
    /// user message", and the session was named from what the session read,
    /// not from the person's request.
    #[test]
    fn naming_inputs_take_only_the_persons_words() {
        let messages = vec![
            msg(MessageRole::User, "revisa por qué /cost no cuadra"),
            msg(MessageRole::Assistant, "voy a inspeccionar el system prompt"),
            msg_kind(
                MessageRole::User,
                "[Injected] Coverage evaluation for Moles Mega Fit",
                blazer_core::INJECTED_KIND,
            ),
            msg(MessageRole::User, "[Tool: read_file]\n# System prompt\n…"),
            msg(
                MessageRole::User,
                "<system_reminder>\n[User annotation]: sigue\n</system_reminder>",
            ),
            msg(MessageRole::Assistant, "ya está"),
        ];
        let (first_user, last_user, last_assistant) = naming_inputs(&messages);
        assert_eq!(first_user.as_deref(), Some("revisa por qué /cost no cuadra"));
        assert_eq!(
            last_user.as_deref(),
            Some("revisa por qué /cost no cuadra"),
            "runtime notes and tool results are not the person: {last_user:?}"
        );
        assert_eq!(last_assistant.as_deref(), Some("ya está"));
    }

    /// P5 (105c) and 105d: `auto` without a jail is the mode where the reviewer
    /// answers and nothing contains. The session says it once, in its language,
    /// and the reason it gives is the one that is true on this machine: Linux
    /// has a jail to miss, Windows and macOS never had one.
    #[test]
    fn an_auto_session_says_once_why_its_commands_are_not_jailed() {
        use blazer_core::tools::jail::JailStatus;
        use blazer_core::tools::jail::Platform;

        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.host = Platform::Linux;
        app.sessions
            .insert("s1".into(), TuiSessionState::new("s1".into()));
        app.active_session_id = Some("s1".into());
        app.sessions.get_mut("s1").unwrap().mode = "auto".into();

        // Said once, however many turns go by.
        app.note_auto_jail("s1", "auto", &JailStatus::Missing);
        app.note_auto_jail("s1", "auto", &JailStatus::Missing);
        let said = notices_of_text(&app, "s1");
        assert_eq!(said.len(), 1, "once per session, got: {said:?}");
        assert_eq!(
            said[0],
            i18n::t_simple(&app.lang, "auto-jail-missing"),
            "the notice is the locale's sentence"
        );

        // The exact sentences, in both languages.
        assert_eq!(
            i18n::t_simple(&i18n::lang_es(), "auto-jail-missing"),
            "No encuentro bwrap: en AUTO los comandos corren sin aislar."
        );
        assert_eq!(
            i18n::t_simple(&i18n::lang_en(), "auto-jail-missing"),
            "bwrap not found: in AUTO commands run unsandboxed."
        );

        // Windows: no jail exists on that platform, so «no encuentro bwrap»
        // would send the person looking for a package that would not help. The
        // note says what runs the commands and what still looks at them.
        let mut windows = App::default();
        windows.lang = i18n::lang_es();
        windows.host = Platform::Windows;
        windows
            .sessions
            .insert("s3".into(), TuiSessionState::new("s3".into()));
        windows.note_auto_jail("s3", "auto", &JailStatus::Missing);
        windows.note_auto_jail("s3", "auto", &JailStatus::Missing);
        let said = notices_of_text(&windows, "s3");
        assert_eq!(said.len(), 1, "once per session, got: {said:?}");
        assert!(
            said[0].contains("En Windows")
                && said[0].contains("tus permisos")
                && said[0].contains("revisor"),
            "the reason is the platform, and it says who is left watching: {}",
            said[0]
        );
        assert!(
            !said[0].contains("bwrap"),
            "no bwrap on Windows: {}",
            said[0]
        );

        // `yolo` owes nothing, on any platform: no note and no card. The 104
        // lot's warning described a mode as if it were a fault; the decision of
        // 06-12 is that `yolo` has no cage on purpose.
        let mut yolo = App::default();
        yolo.lang = i18n::lang_es();
        yolo.host = Platform::Windows;
        yolo.sessions
            .insert("s4".into(), TuiSessionState::new("s4".into()));
        yolo.active_session_id = Some("s4".into());
        yolo.set_active_session_mode("yolo");
        assert!(
            yolo.sessions["s4"].messages.is_empty(),
            "yolo is told nothing: {:?}",
            notices_of_text(&yolo, "s4")
        );
        assert_eq!(yolo.toasts.iter().count(), 0, "and no card either");

        // A machine where the jail works says nothing, and neither does
        // another mode — `yolo` included: it has no jail by decision.
        let mut other = App::default();
        other
            .sessions
            .insert("s2".into(), TuiSessionState::new("s2".into()));
        other.note_auto_jail("s2", "auto", &JailStatus::Ready);
        other.note_auto_jail("s2", "yolo", &JailStatus::Missing);
        other.note_auto_jail("s2", "ask", &JailStatus::Missing);
        assert!(
            other.sessions["s2"].messages.is_empty(),
            "nothing to say: {:?}",
            other.sessions["s2"].messages.len()
        );

        // A second session in auto gets its own line: the notice is per
        // session, not per process.
        let mut two = App::default();
        for key in ["a", "b"] {
            two.sessions
                .insert(key.into(), TuiSessionState::new(key.into()));
            two.note_auto_jail(key, "auto", &JailStatus::Missing);
        }
        assert_eq!(notices_of(&two, "a"), 1);
        assert_eq!(notices_of(&two, "b"), 1);
    }

    fn notices_of(app: &App, key: &str) -> usize {
        app.sessions[key]
            .messages
            .iter()
            .filter(|message| matches!(message.role, MessageRole::System))
            .count()
    }

    fn notices_of_text(app: &App, key: &str) -> Vec<String> {
        app.sessions[key]
            .messages
            .iter()
            .filter(|message| matches!(message.role, MessageRole::System))
            .map(|message| message.content.clone())
            .collect()
    }

    /// An agentic turn often ends in a tool-only assistant message (empty
    /// content). Naming must fall back to the newest assistant message that
    /// actually has text, not bail because the very last one is empty.
    #[test]
    fn naming_inputs_skip_tool_only_tail_messages() {
        let messages = vec![
            msg(MessageRole::User, "hola, arregla el bug"),
            msg(MessageRole::Assistant, "voy a mirar el código"),
            msg(MessageRole::Assistant, ""), // tool-only turn, no text
            msg(MessageRole::User, ""),      // e.g. attachment-only
        ];
        let (first_user, last_user, last_assistant) = naming_inputs(&messages);
        assert_eq!(first_user.as_deref(), Some("hola, arregla el bug"));
        assert_eq!(last_user.as_deref(), Some("hola, arregla el bug"));
        assert_eq!(last_assistant.as_deref(), Some("voy a mirar el código"));
    }

    /// A bare "." is not a subject. On 30-11 the first turn failed at the
    /// provider with only a "." sent, and the session came out named "Quick
    /// check in" — from the dot. Naming has to wait for the first message with
    /// words in it, because a generated title is never generated again.
    #[test]
    fn naming_inputs_ignore_a_message_with_no_words() {
        let messages = vec![
            msg(MessageRole::User, "."),
            msg(MessageRole::Assistant, "error del proveedor"),
            msg(MessageRole::User, "arregla el bug del parser"),
            msg(MessageRole::Assistant, "voy a mirar"),
        ];
        let (first_user, last_user, last_assistant) = naming_inputs(&messages);
        assert_eq!(first_user.as_deref(), Some("arregla el bug del parser"));
        assert_eq!(last_user.as_deref(), Some("arregla el bug del parser"));
        assert_eq!(last_assistant.as_deref(), Some("voy a mirar"));

        // Nothing but dots: there is no title to make, and naming must not
        // invent one from punctuation.
        let only_dots = vec![
            msg(MessageRole::User, "."),
            msg(MessageRole::User, "  ?  "),
        ];
        let (first_user, _, _) = naming_inputs(&only_dots);
        assert_eq!(first_user, None);
    }

    /// A slash line is an order, known or not, and never a title. A path that
    /// starts with `/` is not command-shaped, so it still can name a session.
    #[test]
    fn naming_inputs_skip_slash_commands_but_not_paths() {
        let messages = vec![
            msg(MessageRole::User, "/mdoe auto"),
            msg(MessageRole::User, "arregla el bug de /etc/hosts"),
            msg(MessageRole::Assistant, "voy a mirar el código"),
        ];
        let (first_user, last_user, _) = naming_inputs(&messages);
        assert_eq!(
            first_user.as_deref(),
            Some("arregla el bug de /etc/hosts")
        );
        assert_eq!(last_user.as_deref(), Some("arregla el bug de /etc/hosts"));

        let only_command = vec![msg(MessageRole::User, "/foo")];
        let (first_user, last_user, _) = naming_inputs(&only_command);
        assert_eq!(first_user, None);
        assert_eq!(last_user, None);
    }

    #[test]
    fn naming_inputs_prefer_newest_non_empty_messages() {
        let messages = vec![
            msg(MessageRole::User, "primera"),
            msg(MessageRole::Assistant, "respuesta vieja"),
            msg(MessageRole::User, "última pregunta"),
            msg(MessageRole::Assistant, "respuesta nueva"),
        ];
        let (first_user, last_user, last_assistant) = naming_inputs(&messages);
        assert_eq!(first_user.as_deref(), Some("primera"));
        assert_eq!(last_user.as_deref(), Some("última pregunta"));
        assert_eq!(last_assistant.as_deref(), Some("respuesta nueva"));
    }

    #[test]
    fn naming_inputs_all_none_when_nothing_has_text() {
        let messages = vec![
            msg(MessageRole::User, "  "),
            msg(MessageRole::Assistant, ""),
        ];
        let (first_user, last_user, last_assistant) = naming_inputs(&messages);
        assert_eq!(first_user, None);
        assert_eq!(last_user, None);
        assert_eq!(last_assistant, None);
    }

    /// Reproduces T4: a session's `self.sessions` map key (TuiSessionState.id)
    /// differs from its inner `SessionIndexEntry.id` (ensure_session mints a fresh
    /// uuid). The metadata event carries the inner id, so the in-memory update
    /// must find the session by inner id — keying by the map id misses and the
    /// generated title never reaches the live session.
    #[test]
    fn applies_metadata_when_map_key_differs_from_inner_session_id() {
        let mut app = App::default();
        let inner_id = "inner-session-id-distinct".to_string();
        {
            let now = chrono::Utc::now().to_rfc3339();
            let s = app.active_session_mut().expect("active session exists");
            s.session = Some(SessionIndexEntry {
                id: inner_id.clone(),
                title: Some("Blazer Session".into()),
                preview: None,
                project_dir: Some(App::current_workspace_dir().to_string_lossy().to_string()),
                agent_slug: None,
                model: None,
                provider_id: None,
                parent_session_id: None,
                origin: None,
                created_at: now.clone(),
                last_updated: now,
            });
        }
        // Precondition that triggers the bug: the map key is NOT the inner id.
        assert!(
            !app.sessions.contains_key(&inner_id),
            "test setup: map must be keyed by a different id than the inner one"
        );

        let updated = app.update_session_metadata_in_memory(
            &inner_id,
            &Some("Generated Title".to_string()),
            &Some("a preview".to_string()),
        );

        assert!(
            updated,
            "must locate the session by its inner SessionIndexEntry.id"
        );
        let entry = app
            .active_session()
            .and_then(|s| s.session.as_ref())
            .expect("session entry");
        assert_eq!(entry.title.as_deref(), Some("Generated Title"));
        assert_eq!(entry.preview.as_deref(), Some("a preview"));
    }

    /// Every mode the picker offers must survive normalisation as itself.
    ///
    /// `yolo` did not: it fell through to "chat", and the tool-approval gate
    /// reads this string. A "chat" session used to consult `tool_permissions.json`
    /// for `bash`, so YOLO kept asking about every `grep` — the agent had
    /// already said no approval was needed and the client overruled it.
    ///
    /// Deriving the list from `PICKER_MODES` means adding a mode to the picker
    /// can no longer silently produce this again.
    #[test]
    fn every_picker_mode_survives_normalisation() {
        for mode in crate::tui::session_mode::PICKER_MODES {
            assert_eq!(
                App::normalize_mode_value(mode),
                *mode,
                "{mode} is offered by the picker but does not survive normalisation"
            );
        }
        // "question" is the alias for chat and keeps folding into it.
        assert_eq!(App::normalize_mode_value("question"), "chat");
        // Case and padding still tolerated.
        assert_eq!(App::normalize_mode_value("  YOLO "), "yolo");
        // A typo is still chat rather than an unknown mode nobody handles.
        assert_eq!(App::normalize_mode_value("yol"), "chat");
    }

    /// A failed dedicated call must not turn into a name. The old code fell
    /// back to the first message and wrote that as the session's title, which
    /// then counted as "metadata already generated" and blocked every retry.
    #[test]
    fn a_failed_title_call_is_a_failure_not_a_name() {
        assert_eq!(
            title_attempt_outcome(Err("HTTP 401".into()), None),
            TitleAttempt::Failed("HTTP 401".into())
        );
    }

    /// A new conversation starts in `auto` whatever the one before was doing
    /// (decided 11-12-2026). It used to inherit the focused session's mode, so
    /// leaving a `yolo` conversation and pressing `/new` gave you a second
    /// `yolo` conversation nobody had chosen.
    #[test]
    fn a_new_conversation_starts_in_auto_after_a_yolo_one() {
        let mut app = App::default();
        app.set_active_session_mode("yolo");
        assert_eq!(app.display_mode_name(), "yolo");

        app.new_session();

        assert_eq!(app.display_mode_name(), "auto");
        assert_eq!(
            app.active_session().map(|s| s.mode.as_str()),
            Some("auto"),
            "the panel keeps the factory mode, not the previous one"
        );
    }

    /// And the conversation left behind does not lose the mode it had: only a
    /// fresh one resets.
    #[test]
    fn starting_another_conversation_leaves_the_previous_modes_alone() {
        let mut app = App::default();
        app.set_active_session_mode("plan");
        let previous = app.active_session_id.clone().unwrap();

        app.new_session();

        assert_eq!(
            app.sessions.get(&previous).map(|s| s.mode.as_str()),
            Some("plan")
        );
    }

    #[test]
    fn an_empty_dedicated_title_uses_the_metadata_reply() {
        let xml = "<META><TITLE>Diseño del hypercar</TITLE><SUMMARY>x</SUMMARY></META>";
        assert_eq!(
            title_attempt_outcome(Ok(String::new()), Some(xml)),
            TitleAttempt::Named("Diseño del hypercar".into())
        );
    }

    #[test]
    fn a_reply_without_a_usable_title_is_a_failure() {
        assert_eq!(
            title_attempt_outcome(Ok("   ".into()), Some("<META></META>")),
            TitleAttempt::Failed("no title in reply".into())
        );
    }

    /// With no Title model, the title goes to the session's own model: the
    /// person chose that model, nothing is picked for them.
    #[test]
    fn with_no_title_model_the_title_uses_the_sessions_own_model() {
        assert_eq!(title_model_choice(false), TitleModel::Active);
    }

    #[test]
    fn a_configured_title_model_is_used() {
        assert_eq!(title_model_choice(true), TitleModel::Configured);
    }

    /// Display only: once the budget is spent and there is still no title,
    /// the header shows the first message. It is not written as a title, so
    /// it never counts as generated.
    #[test]
    fn an_exhausted_title_shows_the_first_message_and_writes_no_title() {
        let mut app = App::default();
        {
            let now = chrono::Utc::now().to_rfc3339();
            let s = app.active_session_mut().expect("active session exists");
            s.session = Some(SessionIndexEntry {
                id: "s1".into(),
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
            s.messages = vec![
                msg(MessageRole::User, "  hola,   arregla el bug  "),
                msg(MessageRole::Assistant, "voy"),
            ];
        }
        app.session_title_attempts
            .insert("s1".into(), SESSION_TITLE_MAX_ATTEMPTS);
        assert_eq!(
            app.visible_session_title().as_deref(),
            Some("hola, arregla el bug")
        );

        app.on_session_title_failed("s1", "HTTP 503", None);
        let entry = app
            .active_session()
            .and_then(|s| s.session.as_ref())
            .expect("session entry");
        assert_eq!(entry.title, None, "a failed attempt must not write a title");
    }

    #[test]
    fn while_a_title_is_pending_the_header_shows_the_first_message() {
        let mut app = App::default();
        {
            let now = chrono::Utc::now().to_rfc3339();
            let s = app.active_session_mut().expect("active session exists");
            s.session = Some(SessionIndexEntry {
                id: "s1".into(),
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
            s.messages = vec![msg(MessageRole::User, "hola")];
        }
        app.session_title_attempts
            .insert("s1".into(), SESSION_TITLE_MAX_ATTEMPTS - 1);
        assert_eq!(app.visible_session_title().as_deref(), Some("hola"));
        // Display only: nothing was written as the session's title.
        assert!(app.active_session().unwrap().session.as_ref().unwrap().title.is_none());
    }

    #[test]
    fn title_attempts_stop_at_the_budget() {
        assert!(session_title_attempt_allowed(0));
        assert!(session_title_attempt_allowed(SESSION_TITLE_MAX_ATTEMPTS - 1));
        assert!(!session_title_attempt_allowed(SESSION_TITLE_MAX_ATTEMPTS));
    }

    /// A failed attempt must release the inflight flag, or the session is
    /// stuck and never gets another try.
    #[test]
    fn a_failed_attempt_clears_inflight_so_the_next_turn_can_retry() {
        let mut app = App::default();
        app.session_metadata_inflight.insert("s1".into());
        app.on_session_title_failed("s1", "HTTP 503", None);
        assert!(!app.session_metadata_inflight.contains("s1"));
    }

    /// A panic inside the title task used to vanish: nothing was sent, so the
    /// inflight flag stayed set for good. It must still report back.
    #[tokio::test]
    async fn a_panicking_title_task_still_reports_a_failure() {
        let inner: tokio::task::JoinHandle<(TitleAttempt, Option<String>)> =
            tokio::spawn(async { panic!("boom") });
        let (attempt, preview) = settle_title_task(inner).await;
        assert!(matches!(attempt, TitleAttempt::Failed(_)));
        assert_eq!(preview, None);
    }

    /// Shift+Tab's wheel (07-12): one step per press, from `ask` to `plan` and
    /// back to `ask`. `yolo` is inside it, and reaching it is the point of the
    /// change — it used to take the picker or `/mode yolo`.
    #[test]
    fn the_mode_wheel_turns_one_step_at_a_time_and_comes_back_to_ask() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        // A mode that is not a step of the wheel, so the first press is `ask`.
        app.sessions.get_mut("s").unwrap().mode = "chat".into();

        let mut walked = Vec::new();
        for _ in 0..5 {
            app.cycle_session_mode();
            walked.push(app.sessions["s"].mode.clone());
        }
        assert_eq!(walked, vec!["ask", "edit", "auto", "yolo", "plan"]);

        app.cycle_session_mode();
        assert_eq!(
            app.sessions["s"].mode, "ask",
            "the wheel closes on itself: {walked:?}"
        );
    }

    /// The wheel lands on the permission each stop means, and it takes the same
    /// path `/mode` takes (`set_active_session_mode`), which is what tells a
    /// running turn.
    #[test]
    fn every_stop_of_the_wheel_means_its_own_permission() {
        use blazer_core::PermissionMode;

        let mut app = App::default();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        // A mode that is not a step of the wheel, so the first press is `ask`.
        app.sessions.get_mut("s").unwrap().mode = "chat".into();

        let mut seen = Vec::new();
        for _ in 0..5 {
            app.cycle_session_mode();
            let mode = app.sessions["s"].mode.clone();
            let permission = crate::tui::session_mode::permission_mode_for(&mode);
            seen.push(permission);
        }
        assert_eq!(
            seen,
            vec![
                PermissionMode::Ask,
                PermissionMode::AcceptEdits,
                PermissionMode::BypassPermissions,
                PermissionMode::Yolo,
                PermissionMode::Plan,
            ]
        );
    }

    /// The change is said in the transcript, in the language in force, the way
    /// the picker says it.
    #[test]
    fn the_wheel_says_which_mode_it_landed_on() {
        let mut app = App::default();
        app.lang = i18n::lang_es();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        // A mode that is not a step of the wheel, so the first press is `ask`.
        app.sessions.get_mut("s").unwrap().mode = "chat".into();

        app.cycle_session_mode();

        let said = notices_of_text(&app, "s");
        assert_eq!(said.len(), 1, "one line, got: {said:?}");
        assert!(
            said[0].contains("ask") && said[0].starts_with("Modo cambiado a"),
            "the transcript does not say where the wheel landed: {said:?}"
        );
    }

    /// A focused sub-agent is a session of its own and has the keyboard, so the
    /// wheel turns ITS mode and leaves the coordinator's alone — the same thing
    /// `/mode` does.
    #[test]
    fn the_wheel_turns_the_focused_subagents_mode_not_the_coordinators() {
        let mut app = App::default();
        let coordinator = app
            .active_session_id
            .clone()
            .expect("default active session");
        app.sessions
            .get_mut(&coordinator)
            .expect("the coordinator is a session")
            .mode = "plan".into();
        let mut member = TuiSessionState::new("member".into());
        member.is_subagent = true;
        // A mode that is not a step of the wheel, so the first press is `ask`.
        member.mode = "chat".into();
        member.parent_session_id = Some(coordinator.clone());
        app.sessions.insert("member".into(), member);
        app.active_session_id = Some("member".into());

        app.cycle_session_mode();

        assert_eq!(app.sessions["member"].mode, "ask");
        assert_eq!(
            app.sessions[&coordinator].mode,
            "plan",
            "the coordinator keeps the mode it had"
        );
    }

    /// A session whose mode is `chat` — a conversation reopened from before
    /// the mode was saved — is not on a stop of the wheel: the first press
    /// lands on `ask`.
    #[test]
    fn a_session_on_chat_starts_the_wheel_at_ask() {
        let mut app = App::default();
        app.sessions
            .insert("s".into(), TuiSessionState::new("s".into()));
        app.active_session_id = Some("s".into());
        app.sessions.get_mut("s").unwrap().mode = "chat".into();

        app.cycle_session_mode();

        assert_eq!(app.sessions["s"].mode, "ask");
    }
}
