use super::*;

impl App {
    /// Guarda los metadatos de la sesión activa en JSON.
    /// Los mensajes NO se guardan aquí — solo viven en el JSONL (fuente de verdad).
    ///
    /// Los datos se serializan en el hilo TUI (rápido, sin I/O) y los writes al disco
    /// se delegan a un hilo de background para no bloquear el event loop en Windows.
    pub(super) fn save_history(&mut self) {
        // A margin (`/btw`) is not a session: its transcript lives in the temp
        // folder and dies with it. Saving it here would make the copy the
        // "current session" of the folder, and the next run would open the
        // margin instead of the conversation it came from.
        if self.active_session().is_some_and(|state| state.is_btw) {
            return;
        }
        self.sync_session_metadata();

        let s = match self.active_session() {
            Some(s) => s,
            None => return,
        };
        let Some(session) = &s.session else {
            return;
        };

        // Serialise current_session.json payload (sync, trivial cost)
        let write_current: Option<(std::path::PathBuf, String)> =
            Self::project_current_session_path().and_then(|path| {
                let slim = CurrentSessionRef {
                    session_id: session.id.clone(),
                };
                serde_json::to_string_pretty(&slim)
                    .ok()
                    .map(|json| (path, json))
            });

        // Serialise sessions/{uuid}.json metadata payload (sync, trivial cost).
        // It follows the session into the folder it belongs to: a resumed
        // session's metadata written under the launch folder is a second copy
        // of a conversation that lives elsewhere.
        let session_workspace = self.session_workspace_dir();
        let metadata_path = Self::project_session_history_path_in(&session_workspace, &session.id);
        let write_metadata: Option<(std::path::PathBuf, String)> =
            metadata_path.and_then(|metadata_path| {
                let updated_at = chrono::DateTime::parse_from_rfc3339(&session.last_updated)
                    .map(|dt| dt.with_timezone(&chrono::Utc))
                    .unwrap_or_else(|_| chrono::Utc::now());
                let created_at = chrono::DateTime::parse_from_rfc3339(&session.created_at)
                    .map(|dt| dt.with_timezone(&chrono::Utc))
                    .unwrap_or_else(|_| updated_at);
                let msg_count = s
                    .messages
                    .iter()
                    .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                    .count();
                let temp_session = Session {
                    id: session.id.clone(),
                    name: session
                        .title
                        .clone()
                        .unwrap_or_else(|| "Blazer Session".into()),
                    preview: session.preview.clone(),
                    mode: s.mode.clone(),
                    workspace: session.project_dir.clone().unwrap_or_else(|| ".".into()),
                    created_at,
                    updated_at,
                    message_count: msg_count,
                    ephemeral: false,
                    agent_slug: None,
                    origin: None,
                    machine: None,
                    connected: None,
                    state: None,
                    model: None,
                };
                let away_summary =
                    build_away_summary(&temp_session, &s.messages, chrono::Utc::now());
                let metadata = SessionMetadata {
                    session_id: session.id.clone(),
                    title: session.title.clone().unwrap_or_default(),
                    preview: session.preview.clone(),
                    last_opened: Some(chrono::Utc::now()),
                    message_count: msg_count,
                    away_summary,
                    workspace: session.project_dir.clone().unwrap_or_default(),
                };
                serde_json::to_string_pretty(&metadata)
                    .ok()
                    .map(|json| (metadata_path, json))
            });

        if write_current.is_none() && write_metadata.is_none() {
            return;
        }

        // Offload disk writes to a background thread so the TUI event loop is never
        // blocked by slow NTFS/AV I/O on Windows (or any other slow filesystem).
        std::thread::spawn(move || {
            if let Some((path, json)) = write_current {
                let _ = std::fs::write(path, json);
            }
            if let Some((path, json)) = write_metadata {
                let _ = std::fs::write(path, json);
            }
        });
    }
}
