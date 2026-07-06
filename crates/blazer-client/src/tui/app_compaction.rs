use super::*;

impl App {
    pub(super) async fn backend_complete(
        system: String,
        prompt: String,
        max_tokens: u32,
    ) -> std::result::Result<String, String> {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                let base = Self::server_http_base_url(&Self::resolved_server_url());
                // Bound the request: without a timeout a stalled server would hang
                // this task forever, leaving session_metadata_inflight stuck so the
                // title never regenerates ("no genera ningún título").
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(45))
                    .build()
                    .map_err(|error| error.to_string())?;
                let mut request = client.post(format!("{}/api/backend/complete", base)).json(
                    &serde_json::json!({
                        "system": system,
                        "prompt": prompt,
                        "maxTokens": max_tokens,
                        "temperature": 0.2,
                    }),
                );
                // /api/backend/complete is behind the API-token middleware; this
                // path builds its own client (for the 45s timeout) so it must add
                // the bearer token itself or it 401s once BLAZER_API_TOKEN is set
                // (silently breaking session-title generation).
                if let Some(token) = Self::server_api_token() {
                    request = request.bearer_auth(token);
                }
                let response = request.send().await.map_err(|error| error.to_string())?;

                if !response.status().is_success() {
                    return Err(format!("HTTP {}", response.status()));
                }

                let payload = response
                    .json::<BackendCompletionResponse>()
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(payload.content)
            }
            _ => {
                let mut config = Self::active_provider_config()?;
                config.temperature = 0.2;
                config.max_tokens = max_tokens;
                let provider = create_provider(config);
                let input = ChatInput {
                    system,
                    messages: vec![LlmChatMessage::text("user", prompt)],
                    ..Default::default()
                };
                let cancel = CancellationToken::new();
                let mut rx = provider.stream_completion(input, cancel);
                let mut content = String::new();
                while let Some(event) = rx.recv().await {
                    match event {
                        StreamEvent::Token { content: chunk } => content.push_str(&chunk),
                        StreamEvent::Done { .. } => break,
                        StreamEvent::Error { message } => return Err(message),
                    }
                }
                Ok(content)
            }
        }
    }

    pub(super) async fn backend_title(message: String) -> std::result::Result<String, String> {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                let base = Self::server_http_base_url(&Self::resolved_server_url());
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(45))
                    .build()
                    .map_err(|error| error.to_string())?;
                let mut request = client
                    .post(format!("{}/api/backend/title", base))
                    .json(&serde_json::json!({ "message": message }));
                if let Some(token) = Self::server_api_token() {
                    request = request.bearer_auth(token);
                }
                let response = request.send().await.map_err(|e| e.to_string())?;
                if !response.status().is_success() {
                    return Err(format!("HTTP {}", response.status()));
                }
                let payload: serde_json::Value =
                    response.json().await.map_err(|e| e.to_string())?;
                payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .ok_or_else(|| "missing title in response".to_string())
            }
            _ => Err("title route requires server mode".to_string()),
        }
    }

    pub(super) async fn compact_current_session(
        &mut self,
        automatic: bool,
        current_tokens: Option<usize>,
        threshold: Option<usize>,
        level: Option<blazer_core::CompactionLevel>,
    ) -> std::result::Result<String, String> {
        // Fast path: micro-compact (no LLM required)
        if matches!(level, Some(blazer_core::CompactionLevel::Micro)) {
            return self.micro_compact_current_session();
        }

        // Fast path: emergency compact (no LLM required)
        if matches!(level, Some(blazer_core::CompactionLevel::Emergency)) {
            return self.emergency_compact_current_session();
        }
        // Auto-compact falls through to the existing LLM-based path below.

        if self.is_agent_busy() {
            return Err(tr!(self, "compact-busy").to_string());
        }

        let entries = self.session_entries_for_current_context();
        if entries.is_empty() {
            return Err(tr!(self, "compact-no-history").to_string());
        }

        let old_session = self.active_session().and_then(|s| s.session.clone());
        let old_store = old_session.as_ref().and_then(|session| {
            SessionStore::new_for_project(&Self::current_workspace_dir(), &session.id).ok()
        });
        let original_jsonl = old_store
            .as_ref()
            .map(|store: &SessionStore| store.path().display().to_string())
            .unwrap_or_else(|| "history.json".to_string());
        let max_context_tokens = self.resolved_max_context_tokens();
        let (prompt, compacted_messages, original_tokens, part) =
            Self::compaction_prompt_payload(&entries, &original_jsonl, max_context_tokens);
        if compacted_messages < 2 {
            return Err(tr!(self, "compact-no-accumulated").to_string());
        }
        let raw_summary = Self::backend_complete(
            COMPACTION_PROMPT.to_string(),
            prompt,
            COMPACTION_RESPONSE_MAX_TOKENS,
        )
        .await?;
        // Strip <think>...</think> blocks — local models include reasoning traces.
        let raw_summary = {
            let mut s = raw_summary;
            for tag in &["<think>", "<thinking>"] {
                let close = tag.replacen('<', "</", 1);
                while let (Some(open_pos), Some(close_pos)) = (s.find(tag), s.find(close.as_str()))
                {
                    if open_pos < close_pos {
                        s.drain(open_pos..close_pos + close.len());
                    } else {
                        break;
                    }
                }
            }
            s.trim().to_string()
        };
        let summary = parse_compaction_output(
            &raw_summary,
            compacted_messages,
            original_tokens,
            part,
            &original_jsonl,
            None,
        )
        .map_err(|error| {
            i18n::t(&self.lang, "compact-invalid-response", &[("error", &error)]).to_string()
        })?;

        let previous_session = old_session
            .as_ref()
            .and_then(|s| s.title.as_ref())
            .cloned()
            .unwrap_or_else(|| tr!(self, "compact-previous-session").to_string());
        // #5: the compacted session is a CONTINUATION of the parent — keep the
        // parent's title so they read as one session, not a fresh "Blazer Session
        // HH:MM". Falls back to a timestamped name only if the parent was untitled.
        let new_session_name = old_session
            .as_ref()
            .and_then(|s| s.title.clone())
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| {
                i18n::t(
                    &self.lang,
                    "compact-session-title",
                    &[("time", &chrono::Local::now().format("%H:%M").to_string())],
                )
                .to_string()
            });
        let now = chrono::Utc::now().to_rfc3339();
        let new_session = SessionIndexEntry {
            id: uuid::Uuid::new_v4().to_string(),
            title: Some(new_session_name),
            preview: None,
            project_dir: Some(Self::current_workspace_dir().to_string_lossy().to_string()),
            agent_slug: None,
            created_at: now.clone(),
            last_updated: now,
        };
        let summary_message = if automatic {
            let current = current_tokens.unwrap_or(original_tokens);
            let threshold = threshold.unwrap_or_else(|| {
                ((max_context_tokens as f32) * DEFAULT_AUTO_COMPACT_THRESHOLD_PCT) as usize
            });
            i18n::t(
                &self.lang,
                "compact-auto-summary",
                &[
                    ("current", &current.to_string()),
                    ("max", &max_context_tokens.to_string()),
                    ("threshold", &threshold.to_string()),
                    ("source", &previous_session),
                    ("summary", &summary.to_system_message()),
                ],
            )
            .to_string()
        } else {
            i18n::t(
                &self.lang,
                "compact-manual-summary",
                &[
                    ("source", &previous_session),
                    ("summary", &summary.to_system_message()),
                ],
            )
            .to_string()
        };

        if let Some(s) = self.active_session_mut() {
            s.session = Some(new_session.clone());
        }
        self.reset_runtime_state();
        // #6: no welcome splash here — visually the user should just see the
        // "contexto compactado" divider and keep going, not a fresh empty session.
        self.push_system_message(tr!(self, "compact-divider").to_string());
        self.push_system_message(summary_message);

        let mut store =
            SessionStore::new_for_project(&Self::current_workspace_dir(), &new_session.id)
                .map_err(|error| error.to_string())?;
        store
            .append(&SessionEntry::Compaction {
                summary: summary.to_system_message(),
                part: summary.part,
                ts: now_ts(),
            })
            .map_err(|error| error.to_string())?;
        self.save_history();

        Ok(summary.ui_marker().collapsed_text)
    }

    pub(super) fn micro_compact_current_session(&mut self) -> std::result::Result<String, String> {
        let entries = self.session_entries_for_current_context();
        if entries.is_empty() {
            return Err(tr!(self, "compact-micro-no-history").to_string());
        }
        let thresholds = blazer_core::CompactionThresholds::default();
        let compacted = blazer_core::micro_compact_entries(&entries, &thresholds);
        let messages = Self::session_entries_to_chat_messages(&compacted);
        if let Some(s) = self.active_session_mut() {
            s.messages = messages;
        }
        self.push_system_message(tr!(self, "compact-micro-done-sysmsg").to_string());
        Ok(tr!(self, "compact-micro-done").to_string())
    }

    pub(super) fn emergency_compact_current_session(
        &mut self,
    ) -> std::result::Result<String, String> {
        let entries = self.session_entries_for_current_context();
        if entries.is_empty() {
            return Err(tr!(self, "compact-emergency-no-history").to_string());
        }
        let thresholds = blazer_core::CompactionThresholds::default();
        let compacted = blazer_core::emergency_compact_entries(&entries, &thresholds);
        let messages = Self::session_entries_to_chat_messages(&compacted);
        if let Some(s) = self.active_session_mut() {
            s.messages = messages;
        }
        self.push_system_message(tr!(self, "compact-emergency-done-sysmsg").to_string());
        Ok(tr!(self, "compact-emergency-done").to_string())
    }
}
