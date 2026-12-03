use super::*;

impl App {
    pub(super) fn local_sessions_dir() -> PathBuf {
        Self::sessions_dir_for_workspace(&Self::current_workspace_dir())
    }

    /// Base dir for the sync modal's local memory staging, mirroring
    /// `local_sessions_dir()`'s `~/.blazer/workspaces/<ws_id>/...` convention.
    /// Callers join a remote slug onto this to get a per-slug memory dir
    /// (e.g. `local_memory_dir().join(slug).join("MEMORY.md")`).
    pub(super) fn local_memory_dir() -> PathBuf {
        blazer_core::blazer_workspaces_dir()
            .join(blazer_core::workspace_id_from_path(
                &Self::current_workspace_dir(),
            ))
            .join("memory")
    }

    pub(super) async fn confirm_session_picker(&mut self) -> bool {
        let Some(entry) = self.current_session_picker_entry() else {
            return false;
        };

        // A copy of another computer's session is brought here first: the same
        // picker row, one download, and it opens read-only until `/session take`.
        if let Some(row) = self
            .remote_copies
            .iter()
            .find(|row| row.id == entry.id)
            .cloned()
        {
            self.close_modal();
            let message = self.open_remote_copy(&row, None).await;
            self.push_system_message(message);
            return true;
        }

        self.close_modal();
        match self.load_session_from_picker_entry(&entry) {
            Ok(message) => self.push_system_message(message),
            Err(error) => {
                self.push_system_message(
                    i18n::t(
                        &self.lang,
                        "session-open-failed",
                        &[("id", &entry.id), ("error", &error)],
                    )
                    .to_string(),
                );
            }
        }
        true
    }

    pub(super) fn prefill_input(&mut self, value: String) {
        if let Some(s) = self.active_session_mut() {
            s.input = value;
            s.input_cursor = s.input.len();
        }
        self.clear_input_selection();
        self.command_menu_selected = None;
        self.mention_popup_selected = None;
    }

    pub(super) fn suggested_command_for_registry_entry(
        entry: &ServerMcpRegistryEntryView,
    ) -> Option<String> {
        let install = entry.install_command.as_deref()?.trim();
        if install.is_empty() {
            return None;
        }

        let mut command = format!("/mcp add stdio {} {}", entry.name, install);
        if entry.name == "filesystem" {
            if let Ok(cwd) = std::env::current_dir() {
                command.push(' ');
                command.push_str(&cwd.display().to_string());
            }
        }
        Some(command)
    }

    pub(super) fn session_entries_for_current_context(&self) -> Vec<SessionEntry> {
        // Return cached entries if available and messages haven't changed.
        if let Some(ref cached) = self.cached_session_entries {
            let msg_count = self.active_session().map_or(0, |s| s.messages.len());
            if msg_count == self.cached_session_entries_msg_count {
                return cached.clone();
            }
        }
        self.session_entries_for_current_context_uncached()
    }

    pub(super) fn session_entries_for_current_context_uncached(&self) -> Vec<SessionEntry> {
        if let Some(s) = self.active_session() {
            if let Some(session) = &s.session {
                if let Ok(store) =
                    SessionStore::new_for_project(&Self::current_workspace_dir(), &session.id)
                {
                    if let Ok(entries) = store.load() {
                        if Self::has_persisted_context_entries(&entries) {
                            return entries;
                        }
                    }
                }
            }
        }

        self.active_session().map_or(Vec::new(), |s| {
            let mut entries = Vec::new();
            for message in &s.messages {
                match message.role {
                    MessageRole::User => entries.push(SessionEntry::User {
                        content: message.content.clone(),
                        ts: now_ts(),
                        kind: message.kind.clone(),
                    }),
                    MessageRole::Assistant => {
                        entries.push(SessionEntry::Assistant {
                            content: message.content.clone(),
                            thinking: None,
                            ts: now_ts(),
                            input_tokens: None,
                            output_tokens: None,
                            model: None,
                            provider: None,
                            kind: message.kind.clone(),
                        });
                        // What the tools did lives in the message's rows, not
                        // in its text: without these entries the context
                        // breakdown counted no tool traffic at all. In server
                        // mode there is no local transcript file, so this is
                        // the only path — and `/status` read
                        // "herramientas (est.) 0" in every session (2026-11-30).
                        for tool in &message.tools {
                            let result = match (&tool.result, &tool.status) {
                                (Some(result), _) => result.output.clone(),
                                (None, ToolStatus::Error { message }) => {
                                    format!("Error: {message}")
                                }
                                (None, ToolStatus::Rejected) => "Rejected".to_string(),
                                (None, _) => String::new(),
                            };
                            entries.push(SessionEntry::ToolCall {
                                name: tool.tool_name.clone(),
                                args: tool.args.clone(),
                                result,
                                ts: now_ts(),
                            });
                        }
                    }
                    MessageRole::System => {}
                }
            }
            entries
        })
    }

    /// Build chat-message content for a compaction marker, i18n'd for the
    /// three ladder rungs. `report` is `None` for entries written before the
    /// redesign (design point 5, 2026-09-28) — those keep the exact old
    /// `"[Compactado]\n{summary}"` shape so pre-existing sessions render
    /// unchanged. When present, the first line carries a machine-readable
    /// rung tag (`[Compactado:auto|micro|emergency]`) that
    /// `render/chat.rs` uses to tell rungs apart; the second line is the
    /// collapsed one-liner shown when the marker is folded; everything after
    /// is the expanded detail (summary text, if any, plus the before/after
    /// report and — for a failed summary attempt — the error).
    pub(super) fn compaction_marker_content(
        lang: &unic_langid::LanguageIdentifier,
        summary: &str,
        report: Option<&blazer_core::CompactionReport>,
    ) -> String {
        use crate::tui::text_utils::compact_token_count;

        let Some(report) = report else {
            return format!("[Compactado]\n{}", summary);
        };

        let (tag, collapsed_key) = match report.rung {
            blazer_core::CompactionLevel::Auto => ("auto", "compact-marker-auto"),
            blazer_core::CompactionLevel::Micro => ("micro", "compact-marker-micro"),
            blazer_core::CompactionLevel::Emergency => ("emergency", "compact-marker-emergency"),
        };
        let before = compact_token_count(report.tokens_before as u64);
        let after = compact_token_count(report.tokens_after as u64);
        let collapsed = i18n::t(
            lang,
            collapsed_key,
            &[("before", &before), ("after", &after)],
        )
        .to_string();

        let mut expanded = String::new();
        if !summary.trim().is_empty() {
            expanded.push_str(summary.trim());
            expanded.push_str("\n\n");
        }
        expanded.push_str(
            &i18n::t(
                lang,
                "compact-marker-report",
                &[
                    ("messages_before", &report.messages_before),
                    ("messages_after", &report.messages_after),
                    ("tokens_before", &report.tokens_before),
                    ("tokens_after", &report.tokens_after),
                    ("dropped", &report.dropped),
                ],
            )
            .to_string(),
        );
        if let Some(error) = &report.error {
            expanded.push('\n');
            expanded.push_str(&i18n::t(lang, "compact-marker-error", &[("error", error)]));
        }

        format!("[Compactado:{}]\n{}\n{}", tag, collapsed, expanded)
    }
}
