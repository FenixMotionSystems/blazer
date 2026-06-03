use super::*;

impl App {
    /// Carga historial desde la última sesión activa del proyecto.
    /// Los mensajes se leen SIEMPRE del JSONL (fuente de verdad).
    /// El JSON solo contiene metadatos (título, preview, away_summary…).
    pub(super) fn load_history(&mut self) {
        // Step 1: read current_session.json → get session_id
        let session_id = if let Some(current_path) = Self::project_current_session_path() {
            std::fs::read_to_string(&current_path)
                .ok()
                .and_then(|content| {
                    // Try new slim format first
                    serde_json::from_str::<CurrentSessionRef>(&content)
                        .map(|r| r.session_id)
                        .ok()
                        // Fallback: old format was a full Session JSON
                        .or_else(|| serde_json::from_str::<Session>(&content).map(|s| s.id).ok())
                })
        } else {
            None
        };

        let Some(session_id) = session_id else {
            // No current session reference; nothing to load
            return;
        };

        // Step 2: read SessionMetadata from sessions/{uuid}.json if it exists
        let metadata: Option<SessionMetadata> = Self::project_session_history_path(&session_id)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|content| serde_json::from_str::<SessionMetadata>(&content).ok());

        // Step 3: locate the JSONL
        let workspace_dir =
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let sessions_base = blazer_sessions_dir_for_project(&workspace_dir);
        let jsonl_path = session_file_path(&sessions_base, &session_id);

        // Step 4: load entries from JSONL and convert to ChatMessages
        let entries = if jsonl_path.exists() {
            load_entries_from_path(&jsonl_path).unwrap_or_default()
        } else {
            Vec::new()
        };

        let messages = Self::session_entries_to_chat_messages(&entries);

        // Step 5: derive a Session object from the JSONL + metadata
        let (title, preview, mode, workspace, created_at, updated_at) = {
            let mut title: Option<String> = None;
            let mut preview: Option<String> = None;
            let mut mode: Option<String> = None;
            let mut created_at = chrono::Utc::now();
            let mut updated_at = created_at;

            for entry in &entries {
                match entry {
                    SessionEntry::SessionStart { ts, .. } => {
                        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
                            created_at = dt.with_timezone(&chrono::Utc);
                            updated_at = created_at;
                        }
                    }
                    SessionEntry::SessionMeta {
                        title: t,
                        preview: p,
                        mode: m,
                        ts,
                        ..
                    } => {
                        if t.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                            title = t.clone();
                        }
                        if p.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                            preview = p.clone();
                        }
                        if m.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                            mode = m.clone();
                        }
                        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
                            updated_at = dt.with_timezone(&chrono::Utc);
                        }
                    }
                    SessionEntry::User { ts, .. }
                    | SessionEntry::Assistant { ts, .. }
                    | SessionEntry::ToolCall { ts, .. }
                    | SessionEntry::Compaction { ts, .. } => {
                        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
                            updated_at = dt.with_timezone(&chrono::Utc);
                        }
                    }
                    _ => {}
                }
            }

            // Prefer metadata file for title/preview if JSONL didn't have them
            let title = title
                .or_else(|| {
                    metadata
                        .as_ref()
                        .and_then(|m| blazer_core::sanitize_session_title(&m.title))
                })
                .unwrap_or_else(|| "Blazer Session".to_string());
            let preview = preview.or_else(|| {
                metadata
                    .as_ref()
                    .and_then(|m| m.preview.as_deref())
                    .and_then(blazer_core::sanitize_session_preview)
            });
            let mode = mode.unwrap_or_else(|| "chat".to_string());
            let workspace = metadata
                .as_ref()
                .map(|m| m.workspace.clone())
                .filter(|w| !w.is_empty())
                .unwrap_or_else(|| workspace_dir.to_string_lossy().to_string());

            (title, preview, mode, workspace, created_at, updated_at)
        };

        let session_entry = SessionIndexEntry {
            id: session_id.clone(),
            title: Some(title.clone()),
            preview,
            project_dir: Some(workspace_dir.to_string_lossy().to_string()),
            created_at: created_at.to_rfc3339(),
            last_updated: updated_at.to_rfc3339(),
        };

        let session_for_summary = Session {
            id: session_id.clone(),
            name: title,
            preview: session_entry.preview.clone(),
            mode: mode.clone(),
            workspace,
            created_at,
            updated_at,
            message_count: messages
                .iter()
                .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                .count(),
            ephemeral: false,
        };

        if let Some(s) = self.active_session_mut() {
            s.mode = Self::normalize_mode_value(&mode);
            s.session = Some(session_entry);
            s.messages = messages;
            s.scroll_offset = usize::MAX;
        }

        // Step 6: away summary — use pre-computed value from metadata if session
        // was idle ≥10 min when last saved; otherwise fall back to computing it.
        let precomputed = metadata
            .as_ref()
            .and_then(|m| m.away_summary.as_ref())
            .filter(|s| !s.trim().is_empty());
        let last_opened = metadata.as_ref().and_then(|m| m.last_opened);

        let idle_long_enough = last_opened.map_or(false, |lo| {
            chrono::Utc::now().signed_duration_since(lo) >= chrono::Duration::minutes(10)
        });

        if let Some(summary) = precomputed.filter(|_| idle_long_enough) {
            // Inject the pre-computed summary directly without recalculating
            if let Some(s) = self.active_session_mut() {
                s.messages.retain(|msg| {
                    !matches!(msg.role, MessageRole::System)
                        || !msg.content.starts_with(AWAY_SUMMARY_PREFIX)
                });
            }
            self.push_system_message(summary.clone());
        } else {
            self.inject_away_summary_if_needed();
        }
    }

    /// Guarda los metadatos de la sesión activa en JSON.
    /// Los mensajes NO se guardan aquí — solo viven en el JSONL (fuente de verdad).
    ///
    /// Los datos se serializan en el hilo TUI (rápido, sin I/O) y los writes al disco
    /// se delegan a un hilo de background para no bloquear el event loop en Windows.
    pub(super) fn save_history(&mut self) {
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

        // Serialise sessions/{uuid}.json metadata payload (sync, trivial cost)
        let write_metadata: Option<(std::path::PathBuf, String)> =
            Self::project_session_history_path(&session.id).and_then(|metadata_path| {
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
