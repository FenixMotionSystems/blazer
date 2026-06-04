use super::*;

use super::text_utils::{delete_range, previous_word_boundary};
use blazer_common::Session;
use blazer_common::{ChatMessage, MessageRole};
use blazer_core::{load_protocol_session as load_local_protocol_session, SessionIndexEntry};
use regex::RegexBuilder;

impl App {
    pub(super) fn open_session_picker(&mut self) -> String {
        let sessions_dir = Self::local_sessions_dir();
        match blazer_core::load_session_index_in_dir(&sessions_dir) {
            Ok(mut entries) => {
                entries.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));

                // #7: collapse compaction continuations. A compacted session keeps
                // its parent's title (see compact_current_session #5), so same-titled
                // entries are one logical session continued — show only the most
                // recent per title (entries are sorted newest first). Display-only:
                // the underlying session .jsonl files on disk are untouched, so the
                // parent is still loadable/referenced from the summary.
                {
                    let mut seen_titles = std::collections::HashSet::new();
                    entries.retain(|entry| {
                        match entry
                            .title
                            .as_deref()
                            .map(str::trim)
                            .filter(|title| !title.is_empty())
                        {
                            Some(title) => seen_titles.insert(title.to_string()),
                            None => true,
                        }
                    });
                }

                if entries.is_empty() {
                    return "No hay sesiones guardadas. Usa /new para crear una.".into();
                }

                let selected = self
                    .active_session()
                    .and_then(|s| s.session.as_ref())
                    .and_then(|session| entries.iter().position(|entry| entry.id == session.id))
                    .unwrap_or(0);

                self.modal = Some(AppModal::SessionPicker(SessionPickerModal {
                    title: "Sesiones".into(),
                    subtitle: format!("{} guardadas para este proyecto", entries.len()),
                    filtered_indices: (0..entries.len()).collect(),
                    entries,
                    filter: String::new(),
                    regex_error: None,
                    selected,
                    scroll: 0,
                }));
                self.modal_scroll = 0;
                String::new()
            }
            Err(error) => format!("No se pudieron leer las sesiones: {}", error),
        }
    }

    pub(super) fn refilter_session_picker(modal: &mut SessionPickerModal) {
        let filter = modal.filter.trim();
        modal.regex_error = None;

        if filter.is_empty() {
            modal.filtered_indices = (0..modal.entries.len()).collect();
        } else {
            let regexes = filter
                .split_whitespace()
                .map(|fragment| RegexBuilder::new(fragment).case_insensitive(true).build())
                .collect::<std::result::Result<Vec<_>, _>>();

            match regexes {
                Ok(regexes) => {
                    modal.filtered_indices = modal
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| {
                            let haystack = format!(
                                "{} {} {} {}",
                                entry.title.as_deref().unwrap_or(""),
                                entry.preview.as_deref().unwrap_or(""),
                                entry.id,
                                entry.project_dir.as_deref().unwrap_or("")
                            );
                            regexes.iter().all(|regex| regex.is_match(&haystack))
                        })
                        .map(|(idx, _)| idx)
                        .collect();
                }
                Err(error) => {
                    modal.filtered_indices.clear();
                    modal.regex_error = Some(error.to_string());
                }
            }
        }

        if modal.filtered_indices.is_empty() {
            modal.selected = 0;
            modal.scroll = 0;
        } else {
            modal.selected = modal.selected.min(modal.filtered_indices.len() - 1);
            modal.scroll = modal.scroll.min(modal.selected);
        }
    }

    pub(super) fn update_session_picker_filter(
        &mut self,
        push: Option<char>,
        backspace: bool,
    ) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };

        if let Some(ch) = push {
            modal.filter.push(ch);
        } else if backspace {
            modal.filter.pop();
        }

        Self::refilter_session_picker(modal);
        true
    }

    pub(super) fn update_session_picker_filter_word(&mut self, backspace: bool) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if backspace {
            let cur = modal.filter.len();
            let start = previous_word_boundary(&modal.filter, cur);
            delete_range(&mut modal.filter, start, cur);
        }
        Self::refilter_session_picker(modal);
        true
    }

    pub(super) fn move_session_picker_selection(&mut self, delta: isize) -> bool {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_mut() else {
            return false;
        };
        if modal.filtered_indices.is_empty() {
            return true;
        }

        let len = modal.filtered_indices.len() as isize;
        let current = modal.selected as isize;
        modal.selected = (current + delta).clamp(0, len - 1) as usize;
        true
    }

    pub(super) fn load_session_from_picker_entry(
        &mut self,
        entry: &SessionIndexEntry,
    ) -> anyhow::Result<String> {
        let sessions_dir = Self::local_sessions_dir();
        let (session, mut messages) = if let Some((session, messages)) =
            load_local_protocol_session(&sessions_dir, &entry.id)?
        {
            (session, messages)
        } else if let Some(history_messages) = Self::load_session_history_messages(&entry.id) {
            let now = chrono::Utc::now();
            (
                Session {
                    id: entry.id.clone(),
                    name: entry
                        .title
                        .clone()
                        .and_then(|value| blazer_core::sanitize_session_title(&value))
                        .unwrap_or_else(|| "Sin título".to_string()),
                    preview: entry
                        .preview
                        .as_deref()
                        .and_then(blazer_core::sanitize_session_preview),
                    mode: "chat".to_string(),
                    workspace: std::env::current_dir()
                        .unwrap_or_else(|_| PathBuf::from("."))
                        .display()
                        .to_string(),
                    created_at: chrono::DateTime::parse_from_rfc3339(&entry.created_at)
                        .map(|value| value.with_timezone(&chrono::Utc))
                        .unwrap_or(now),
                    updated_at: chrono::DateTime::parse_from_rfc3339(&entry.last_updated)
                        .map(|value| value.with_timezone(&chrono::Utc))
                        .unwrap_or(now),
                    message_count: history_messages
                        .iter()
                        .filter(|message| {
                            matches!(message.role, MessageRole::User | MessageRole::Assistant)
                        })
                        .count(),
                    ephemeral: false,
                },
                history_messages,
            )
        } else {
            anyhow::bail!("No se pudo cargar la sesión '{}'", entry.id);
        };

        if let Some(history_messages) = Self::load_session_history_messages(&entry.id) {
            if history_messages.len() > messages.len() {
                messages = history_messages;
            }
        }

        self.reset_runtime_state();
        if let Some(s) = self.active_session_mut() {
            s.mode = session.mode.clone();
            s.session = Some(SessionIndexEntry {
                id: session.id.clone(),
                title: Some(session.name.clone()),
                preview: session.preview.clone(),
                project_dir: Some(session.workspace.clone()),
                created_at: session.created_at.to_rfc3339(),
                last_updated: session.updated_at.to_rfc3339(),
            });
            s.messages = messages;
            s.scroll_offset = usize::MAX;
        }
        // Build a temp Session for away_summary/save_history
        let temp_session = session;
        if let Some(s) = self.active_session() {
            let session_entry = s.session.as_ref().unwrap();
            let updated_at = chrono::DateTime::parse_from_rfc3339(&session_entry.last_updated)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| chrono::Utc::now());
            let created_at = chrono::DateTime::parse_from_rfc3339(&session_entry.created_at)
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| updated_at);
            let _temp = Session {
                id: session_entry.id.clone(),
                name: session_entry
                    .title
                    .clone()
                    .unwrap_or_else(|| "Blazer Session".into()),
                preview: session_entry.preview.clone(),
                mode: s.mode.clone(),
                workspace: session_entry
                    .project_dir
                    .clone()
                    .unwrap_or_else(|| ".".into()),
                created_at,
                updated_at,
                message_count: s
                    .messages
                    .iter()
                    .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                    .count(),
                ephemeral: false,
            };
        }
        self.inject_away_summary_if_needed();
        self.save_history();

        Ok(format!(
            "Sesión cargada: {}",
            entry.title.as_deref().unwrap_or("Sin título")
        ))
    }

    pub(super) fn load_session_history_messages(session_id: &str) -> Option<Vec<ChatMessage>> {
        let history_path = Self::project_session_history_path(session_id)?;
        let raw = std::fs::read_to_string(history_path).ok()?;
        serde_json::from_str::<Vec<ChatMessage>>(&raw).ok()
    }

    pub(super) fn current_session_picker_entry(&self) -> Option<SessionIndexEntry> {
        let Some(AppModal::SessionPicker(modal)) = self.modal.as_ref() else {
            return None;
        };
        let idx = *modal.filtered_indices.get(modal.selected)?;
        modal.entries.get(idx).cloned()
    }
}
