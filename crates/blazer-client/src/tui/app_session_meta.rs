use super::*;

impl App {
    pub(super) fn normalize_mode_value(mode: &str) -> String {
        match mode.trim().to_lowercase().as_str() {
            "question" => "chat".to_string(),
            "chat" | "ask" | "edit" | "auto" | "plan" => mode.trim().to_lowercase(),
            _ => "chat".to_string(),
        }
    }

    pub(super) fn is_chat_mode(&self) -> bool {
        self.active_session()
            .map_or(false, |s| matches!(s.mode.as_str(), "chat" | "question"))
    }

    pub(super) fn display_mode_name(&self) -> &str {
        if self.is_chat_mode() {
            "chat"
        } else if let Some(s) = self.active_session() {
            match s.mode.as_str() {
                "ask" | "edit" | "auto" | "plan" => s.mode.as_str(),
                _ => "chat",
            }
        } else {
            "chat"
        }
    }

    /// Devuelve la carpeta del proyecto en config dir, creándola si falta.
    pub(super) fn project_config_dir() -> Option<std::path::PathBuf> {
        let base = dirs::config_dir()?.join("codex");
        let folder_name = std::env::current_dir()
            .ok()?
            .file_name()?
            .to_string_lossy()
            .to_string();
        let project_dir = base.join(folder_name);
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

    pub(super) fn project_session_history_path(session_id: &str) -> Option<PathBuf> {
        Some(Self::project_sessions_dir()?.join(format!("{}.json", session_id)))
    }

    pub(super) fn sync_session_metadata(&mut self) {
        if let Some(s) = self.active_session_mut() {
            if let Some(session) = s.session.as_mut() {
                session.last_updated = chrono::Utc::now().to_rfc3339();
            }
        }
    }

    pub(super) fn apply_local_session_metadata(
        &mut self,
        title: Option<String>,
        preview: Option<String>,
    ) {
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

        if let Some(s) = self.active_session_mut() {
            if let Some(session) = s.session.as_mut() {
                if let Some(title) = title.clone() {
                    session.title = Some(title);
                }
                if preview.is_some() {
                    session.preview = preview.clone();
                }
                session.last_updated = chrono::Utc::now().to_rfc3339();
            }
        }

        if let Some(s) = self.active_session() {
            if let Some(session) = &s.session {
                if let Ok(mut store) = SessionStore::new_for_project(
                    &std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
                    &session.id,
                ) {
                    let _ = store.append_metadata(title.as_deref(), preview.as_deref(), None);
                }
            }
        }
    }

    pub(super) fn maybe_generate_local_session_metadata(&mut self) {
        // The TUI always manages sessions locally regardless of connection mode —
        // "server" mode only changes the LLM endpoint, not session ownership.
        let s = match self.active_session() {
            Some(s) => s,
            None => return,
        };

        let Some(session) = s.session.as_ref() else {
            return;
        };

        let first_user = s
            .messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::User))
            .map(|message| message.content.trim().to_string())
            .filter(|content| !content.is_empty());
        let first_assistant = s
            .messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::Assistant))
            .map(|message| message.content.trim().to_string())
            .filter(|content| !content.is_empty());

        let (Some(first_user), Some(first_assistant)) = (first_user, first_assistant) else {
            return;
        };

        if !metadata_needs_refresh(
            &session.title.as_deref().unwrap_or(""),
            session.preview.as_deref(),
            &first_user,
        ) {
            return;
        }

        let system = "/no_think You generate chat session metadata. Given a conversation, output ONLY the following XML with no other text — replace the placeholders with real content:\n<META><TITLE>{{2-6 word title specific to the topic, never repeat a generic greeting}}</TITLE><SUMMARY>{{one-line summary, max 90 characters}}</SUMMARY></META>".to_string();
        let prompt = format!(
            "User asked:\n{}\n\nAssistant replied:\n{}",
            truncate_inline(&first_user, 500),
            truncate_inline(&first_assistant, 700),
        );

        let raw = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(Self::backend_complete(system, prompt, 512))
        });

        let metadata_xml = raw.ok();
        let title = metadata_xml
            .as_deref()
            .and_then(|value| extract_meta_tag(value, "TITLE"))
            .and_then(|value| blazer_core::sanitize_session_title(&value))
            .unwrap_or_else(|| metadata_fallback_session_title(&first_user));
        let preview = metadata_xml
            .as_deref()
            .and_then(|value| extract_meta_tag(value, "SUMMARY"))
            .and_then(|value| blazer_core::sanitize_session_preview(&value))
            .unwrap_or_else(|| truncate_inline(&first_assistant, 90));

        self.apply_local_session_metadata(Some(title), Some(preview));
    }

    pub(super) fn load_permissions(&mut self) {
        // 1) Per-project: tool_permissions.json en CWD
        if let Ok(content) = std::fs::read_to_string("tool_permissions.json") {
            if let Ok(perms) = serde_json::from_str::<ToolPermissions>(&content) {
                self.permissions = Some(perms);
                return;
            }
        }
        // 2) Global: config_dir / codex / tool_permissions.json
        if let Some(base) = dirs::config_dir().map(|d| d.join("codex")) {
            std::fs::create_dir_all(&base).ok();
            if let Ok(content) = std::fs::read_to_string(base.join("tool_permissions.json")) {
                if let Ok(perms) = serde_json::from_str::<ToolPermissions>(&content) {
                    self.permissions = Some(perms);
                }
            }
        }
    }
}
