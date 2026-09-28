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
            s.messages
                .iter()
                .filter_map(|message| match message.role {
                    MessageRole::User => Some(SessionEntry::User {
                        content: message.content.clone(),
                        ts: now_ts(),
                        kind: message.kind.clone(),
                    }),
                    MessageRole::Assistant => Some(SessionEntry::Assistant {
                        content: message.content.clone(),
                        thinking: None,
                        ts: now_ts(),
                        input_tokens: None,
                        output_tokens: None,
                        model: None,
                        provider: None,
                        kind: message.kind.clone(),
                    }),
                    MessageRole::System => None,
                })
                .collect()
        })
    }

    /// Fresh `(current_tokens, window_tokens)` for the pre-submit ladder, or
    /// `None` when the session is too short to be worth reducing at all.
    ///
    /// Read again between every rung: `CompactionLadder` only offers the next
    /// layer when a NEW measurement still asks for it, which is what makes
    /// "prune, but only if the summary was not enough" a fact rather than a
    /// hope.
    pub(super) fn compaction_measurement(&self, next_user_input: &str) -> Option<(usize, usize)> {
        let enough_history = self.active_session().map_or(0, |s| {
            s.messages
                .iter()
                .filter(|message| {
                    matches!(message.role, MessageRole::User | MessageRole::Assistant)
                })
                .count()
        }) >= 4;

        if !enough_history {
            return None;
        }

        Some((
            self.estimated_context_tokens(Some(next_user_input)),
            self.resolved_max_context_tokens(),
        ))
    }

    /// Pre-submit context reduction, climbing the ladder in
    /// `blazer_core::CompactionLevel` order: LLM summary first (so it reads
    /// complete material), pruning only if that was not enough, emergency trim
    /// as the floor.
    ///
    /// The loop is bounded by the ladder itself — each rung is handed out at
    /// most once and only upward — so a rung that fails or frees nothing costs
    /// one extra iteration, never a spin.
    pub(super) async fn run_pre_submit_compaction_ladder(&mut self, user_input: &str) {
        let mut ladder =
            blazer_core::CompactionLadder::new(blazer_core::COMPACTION_RESPONSE_MAX_TOKENS as usize);
        while let Some((current_tokens, max_tokens)) = self.compaction_measurement(user_input) {
            let Some(level) = ladder.next_step(current_tokens, max_tokens) else {
                break;
            };
            if let Err(error) = self
                .compact_current_session(Some(current_tokens), Some(max_tokens), Some(level))
                .await
            {
                self.push_system_message(
                    i18n::t(&self.lang, "compact-failed", &[("error", &error)]).to_string(),
                );
            }
            // The next measurement has to see what that rung did, never the
            // snapshot taken before it.
            self.cached_session_entries = None;
        }
    }

    pub(super) fn compaction_prompt_payload(
        entries: &[SessionEntry],
        original_jsonl: &str,
        max_context_tokens: usize,
    ) -> (String, usize, usize, u32) {
        let mut rendered = String::new();
        let mut compacted_messages = 0usize;
        let mut part = 1u32;

        for entry in entries {
            match entry {
                // A contract this session read: bookkeeping, not conversation,
                // so compaction neither summarises nor drops it.
                SessionEntry::SkillLoaded { .. } | SessionEntry::Migration { .. } => {}
                SessionEntry::SessionStart {
                    session_id,
                    project_dir,
                    ts,
                } => {
                    rendered.push_str(&format!(
                        "SESSION_START id={} project_dir={:?} ts={}\n\n",
                        session_id, project_dir, ts
                    ));
                }
                SessionEntry::User { content, ts, .. } => {
                    compacted_messages += 1;
                    rendered.push_str(&format!("USER [{}]\n{}\n\n", ts, content));
                }
                SessionEntry::Assistant { content, ts, .. } => {
                    compacted_messages += 1;
                    rendered.push_str(&format!("ASSISTANT [{}]\n{}\n\n", ts, content));
                }
                SessionEntry::AgentEvent { event, ts } => {
                    compacted_messages += 1;
                    rendered.push_str(&format!(
                        "AGENT_EVENT [{}]\n{}\n\n",
                        ts,
                        event.project_for_model()
                    ));
                }
                SessionEntry::ToolCall {
                    name,
                    args,
                    result,
                    ts,
                } => {
                    rendered.push_str(&format!(
                        "TOOL_CALL [{}] {} args={}\n{}\n\n",
                        ts,
                        name,
                        args,
                        result.chars().take(1_200).collect::<String>()
                    ));
                }
                SessionEntry::Attachment {
                    original_name,
                    stored_path,
                    kind,
                    preview,
                    ts,
                    ..
                } => {
                    rendered.push_str(&format!(
                        "ATTACHMENT [{}] {} kind={} path={}\n{}\n\n",
                        ts,
                        original_name,
                        kind,
                        stored_path,
                        preview.as_deref().unwrap_or("")
                    ));
                }
                SessionEntry::Artifact {
                    original_name,
                    stored_path,
                    kind,
                    preview,
                    label,
                    publication_mode,
                    ts,
                    ..
                } => {
                    rendered.push_str(&format!(
                        "ARTIFACT [{}] {} kind={} path={} label={:?} publication_mode={:?}\n{}\n\n",
                        ts,
                        original_name,
                        kind,
                        stored_path,
                        label,
                        publication_mode,
                        preview.as_deref().unwrap_or("")
                    ));
                }
                SessionEntry::Compaction {
                    summary,
                    part: existing_part,
                    ts,
                    ..
                } => {
                    part = part.max(existing_part.saturating_add(1));
                    rendered.push_str(&format!(
                        "PREVIOUS_COMPACTION [{} part={}]\n{}\n\n",
                        ts, existing_part, summary
                    ));
                }
                SessionEntry::SessionMeta {
                    title,
                    preview,
                    mode,
                    ts,
                    ..
                } => {
                    rendered.push_str(&format!(
                        "SESSION_META [{}] title={:?} preview={:?} mode={:?}\n\n",
                        ts, title, preview, mode
                    ));
                }
                SessionEntry::CompactionLink { .. } | SessionEntry::LlmCallUsage { .. } => {}
            }
        }

        let original_tokens = estimate_conversation_tokens(
            &entries
                .iter()
                .filter_map(|entry| match entry {
                    SessionEntry::SkillLoaded { .. } | SessionEntry::Migration { .. } => None,
                    SessionEntry::User { content, .. } => {
                        Some(("user".to_string(), content.clone()))
                    }
                    SessionEntry::Assistant { content, .. } => {
                        Some(("assistant".to_string(), content.clone()))
                    }
                    SessionEntry::AgentEvent { event, .. } => {
                        Some(("user".to_string(), event.project_for_model()))
                    }
                    SessionEntry::Compaction { summary, .. } => Some((
                        "user".to_string(),
                        format!("[Session summary]\n{}", summary),
                    )),
                    SessionEntry::ToolCall { .. }
                    | SessionEntry::Attachment { .. }
                    | SessionEntry::Artifact { .. }
                    | SessionEntry::SessionStart { .. }
                    | SessionEntry::SessionMeta { .. }
                    | SessionEntry::LlmCallUsage { .. }
                    | SessionEntry::CompactionLink { .. } => None,
                })
                .collect::<Vec<_>>(),
        );

        let user_prompt = format!(
            "Max context tokens available for the next session: {}.\n\
             Preserve enough detail for coding work to resume immediately.\n\
             Replace {{jsonl_path}} with this path: {}\n\n\
             Conversation transcript:\n{}",
            max_context_tokens, original_jsonl, rendered
        );

        (
            user_prompt,
            compacted_messages.max(1),
            original_tokens,
            part,
        )
    }
}
