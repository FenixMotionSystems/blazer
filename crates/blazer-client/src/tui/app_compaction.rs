use super::*;
use super::task_models::{title_request_body, TaskSlot};


/// Title-generation prompt for direct mode — the server-side route has its own
/// full prompt (OPENCODE_TITLE_PROMPT), but the direct branch dials the chosen
/// endpoint itself, so it needs a self-contained one with the same core rules
/// (one line, short, same language as the user message).
const DIRECT_TITLE_PROMPT: &str = "/no_think You are a title generator. Output ONLY a thread title: one line, ≤50 characters, in the same language as the user message. Nothing else.";

/// Output budget for the title call when it rides the active provider.
///
/// `/no_think` is a request, not a guarantee — a reasoning model may think
/// anyway, and anything it spends thinking comes out of this. Generous enough
/// that the answer still fits afterwards.
const DIRECT_TITLE_MAX_TOKENS: u32 = 256;

/// Pull a title out of whatever the model actually said.
///
/// Not simply `lines().next()`: a reasoning model can open with a thinking
/// block, or with a blank line, and the first line is then empty or internal
/// monologue. Thinking is stripped first, then the first line with something
/// on it is the candidate — and the sanitizer still has the last word, so a
/// model that answered with the prompt's own placeholder is rejected here as
/// it always was.
fn title_from_completion(content: &str) -> Option<String> {
    let visible = blazer_core::strip_thinking_blocks(content);
    visible
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .and_then(blazer_core::sanitize_session_title)
}

impl App {
    /// `session_id` is the conversation this call belongs to. A compaction or
    /// metadata call is deliberately tagged with the SAME session as the
    /// conversation it summarizes: it is that conversation's traffic, and
    /// OpenCode Go wants a session on every request from 2026-09-06. (Note it
    /// shares no prompt prefix with the conversation's turns, so it is worth
    /// revisiting if OpenCode ever documents what the session key does.)
    /// `None` still sends a header — a process-stable fallback — never nothing.
    /// `connection` is a `[connection]` snapshot the caller captured before
    /// this ran — from `self.connection_snapshot` when called inline (with
    /// `self` in scope), or cloned out before a `tokio::spawn` when it is
    /// not (`app_session_meta.rs`'s metadata task). Never re-reads
    /// `client.toml` itself: the omen-alpha fix applies here too, since a
    /// title/summary call started in this process must resolve against THIS
    /// process's own connection even if a sibling TUI rewrites the file
    /// while it is in flight.
    pub(super) async fn backend_complete(
        connection: &BlazerClientTomlConnection,
        system: String,
        prompt: String,
        max_tokens: u32,
        requested_model: Option<String>,
        session_id: Option<String>,
    ) -> std::result::Result<String, String> {
        match Self::resolved_connection_mode_for(connection).as_str() {
            "server" => {
                let base = Self::server_http_base_url(&Self::resolved_server_url_for(connection));
                // Bound the request: without a timeout a stalled server would hang
                // this task forever, leaving session_metadata_inflight stuck so the
                // title never regenerates ("no genera ningún título").
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(45))
                    .build()
                    .map_err(|error| error.to_string())?;
                let mut body = serde_json::json!({
                    "system": system,
                    "prompt": prompt,
                    "maxTokens": max_tokens,
                    "temperature": 0.2,
                });
                // Only the metadata call names a model — compaction passes
                // `None` and stays on the server's active route (spec §8).
                if let Some(model) = requested_model {
                    body["model"] = serde_json::Value::String(model);
                }
                // /api/backend/complete is behind the API-token middleware; this
                // path builds its own client (for the 45s timeout) so it must add
                // the bearer token itself or it 401s once BLAZER_API_TOKEN is set
                // (silently breaking session-title generation). Retries transient
                // 502/503/504 so a gateway hiccup doesn't abort auto-compaction and
                // leave the context over the limit.
                let url = format!("{}/api/backend/complete", base);
                let response = backend_post_with_retry(
                    &client,
                    &url,
                    &body,
                    Self::server_api_token_for(connection),
                )
                .await?;
                let payload = response
                    .json::<BackendCompletionResponse>()
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(payload.content)
            }
            _ => {
                let mut config = Self::active_provider_config_for(connection)?;
                config.temperature = Some(0.2);
                // Explicit per-call cap (title/summary) — a declared value.
                config.max_tokens = Some(max_tokens);
                let provider = create_provider(config);
                let input = ChatInput {
                    system,
                    messages: vec![LlmChatMessage::text("user", prompt)],
                    session_id,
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
                        // Text protocol here — title/summary never requests native tool calls.
                        StreamEvent::ToolCalls(_) => {}
                        // One-shot helper: no next turn to replay reasoning
                        // into, and the bar takes its windows from the main
                        // turn rather than from a compaction.
                        StreamEvent::Reasoning(_) | StreamEvent::Usage(_) => {}
                    }
                }
                Ok(content)
            }
        }
    }

    /// See [`Self::backend_complete`] for what `session_id` and `connection` carry.
    pub(super) async fn backend_title(
        connection: &BlazerClientTomlConnection,
        message: String,
        session_id: Option<String>,
    ) -> std::result::Result<String, String> {
        let binding = Self::task_binding(connection, TaskSlot::Title);
        match Self::resolved_connection_mode_for(connection).as_str() {
            "server" => {
                let base = Self::server_http_base_url(&Self::resolved_server_url_for(connection));
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(45))
                    .build()
                    .map_err(|error| error.to_string())?;
                let body = title_request_body(&message, binding.as_ref());
                let url = format!("{}/api/backend/title", base);
                let response = backend_post_with_retry(
                    &client,
                    &url,
                    &body,
                    Self::server_api_token_for(connection),
                )
                .await?;
                let payload: serde_json::Value =
                    response.json().await.map_err(|e| e.to_string())?;
                payload
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .ok_or_else(|| "missing title in response".to_string())
            }
            _ => {
                // A binding for the Title slot dials that endpoint; without one
                // the ACTIVE provider does it.
                //
                // It used to give up here and return "title route requires
                // server mode", so a direct-mode session fell back to naming
                // itself after its own first message — a session opened with
                // "hola" was called "hola" forever. The dedicated call is the
                // whole reason titles read like titles, and there is no reason
                // it should depend on having configured a second provider.
                //
                // Through `task_provider_config` when there IS a binding rather
                // than assembling one here: the catalog's config carries the
                // provider KIND and the namespace-resolved key, and a
                // hand-built one carries neither — which sent OpenAI-shaped
                // requests to Anthropic endpoints and no key at all to every
                // `api_key_env` provider.
                let config = match Self::task_provider_config(connection, TaskSlot::Title) {
                    Some(config) => config,
                    None => {
                        let mut config = Self::active_provider_config_for(connection)?;
                        config.temperature = Some(0.2);
                        // Deliberately not the 32 the server's title provider
                        // uses. That number assumes a small, non-reasoning
                        // model; the active provider in direct mode is usually
                        // a reasoning one, which would spend the whole budget
                        // thinking and return an empty string. Room to think
                        // costs nothing when the model answers in six words.
                        config.max_tokens = Some(DIRECT_TITLE_MAX_TOKENS);
                        config
                    }
                };
                let provider = create_provider(config);
                let input = ChatInput {
                    system: DIRECT_TITLE_PROMPT.to_string(),
                    messages: vec![LlmChatMessage::text(
                        "user",
                        truncate_inline(&message, 500),
                    )],
                    session_id,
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
                        // Text protocol here — title generation never requests native tool calls.
                        StreamEvent::ToolCalls(_) => {}
                        // One-shot helper: no next turn to replay reasoning
                        // into, and the bar takes its windows from the main
                        // turn rather than from a compaction.
                        StreamEvent::Reasoning(_) | StreamEvent::Usage(_) => {}
                    }
                }
                title_from_completion(&content)
                    .ok_or_else(|| "title rejected by sanitizer".to_string())
            }
        }
    }

    /// Runs ONE rung of the pre-submit reduction ladder — the rung
    /// `run_pre_submit_compaction_ladder` chose, never a rung this method
    /// picks for itself.
    ///
    /// "Micro is the cheap path you take first" is no longer true and the
    /// branch order below must not be read that way: `Micro` is now the
    /// SECOND rung (85%), reached only after an LLM summary at 80% failed to
    /// buy enough room. It is still fast and still needs no model — it is just
    /// no longer the opening move. See `blazer_core::CompactionLevel` for why
    /// this departs from the DeepSeek "cheapest layer first" ordering.
    ///
    /// Distinct from manual `/compact`, which routes entirely through the core
    /// agent's `force_compaction`/`CompactionReason::Manual` (see
    /// `trigger_manual_compact` below) instead of this client-side
    /// summariser — manual compaction no longer calls this method.
    pub(super) async fn compact_current_session(
        &mut self,
        current_tokens: Option<usize>,
        threshold: Option<usize>,
        level: Option<blazer_core::CompactionLevel>,
    ) -> std::result::Result<String, String> {
        // Second rung: prune verbose tool results. No LLM.
        if matches!(level, Some(blazer_core::CompactionLevel::Micro)) {
            return self.micro_compact_current_session();
        }

        // Last rung: keep the last N. No LLM, cannot fail.
        if matches!(level, Some(blazer_core::CompactionLevel::Emergency)) {
            return self.emergency_compact_current_session();
        }
        // First rung (Auto): the LLM summary path below.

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
            &self.connection_snapshot,
            COMPACTION_PROMPT.to_string(),
            prompt,
            COMPACTION_RESPONSE_MAX_TOKENS,
            None,
            old_session.as_ref().map(|session| session.id.clone()),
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
        let current = current_tokens.unwrap_or(original_tokens);
        let threshold = threshold.unwrap_or_else(|| {
            ((max_context_tokens as f32) * DEFAULT_AUTO_COMPACT_THRESHOLD_PCT) as usize
        });
        let summary_message = i18n::t(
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
        .to_string();

        self.reset_runtime_state();
        self.push_system_message(tr!(self, "compact-divider").to_string());
        self.push_system_message(summary_message);

        // Append the compaction entry to the CURRENT session (same-session, no child).
        let session_id = old_session
            .as_ref()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let mut store =
            SessionStore::new_for_project(&Self::current_workspace_dir(), &session_id)
                .map_err(|error| error.to_string())?;
        store
            .append(&SessionEntry::Compaction {
                summary: summary.to_system_message(),
                part: summary.part,
                ts: now_ts(),
                rung: None,
                trigger: None,
                report: None,
                replay_history: None,
            })
            .map_err(|error| error.to_string())?;
        self.save_history();

        Ok(summary.ui_marker().collapsed_text)
    }

    /// Manual `/compact`: builds a fresh, session-scoped `Agent` — the same
    /// shape `handle_submit` builds for a real turn — and spawns
    /// `Agent::run_manual_compaction()` instead of a real turn. That runs the
    /// SAME core `force_compaction` automatic mid-turn compaction uses
    /// (tagged `CompactionReason::Manual`), so manual compaction now creates
    /// a linked child session and drives the UI purely through
    /// `AgentMessage::Compacting`/`Compacted`/`ResponseComplete`/`Error` —
    /// the same events `session_handler.rs` already renders for automatic
    /// compaction. Non-blocking: spawned like a normal turn instead of
    /// awaited inline, so the render loop keeps running while it compacts.
    ///
    /// Works in both TUI connection modes: the TUI always runs the `Agent`
    /// loop in-process (see `handle_submit`) — "server mode" only changes
    /// which LLM endpoint the provider targets, mirrored here the same way
    /// `handle_submit` resolves `llm`/`config`.
    pub(super) async fn trigger_manual_compact(&mut self) {
        if self.is_agent_busy() {
            self.push_system_message(tr!(self, "compact-busy").to_string());
            return;
        }

        // Snapshot, not the file — same reasoning as `handle_submit_kind`:
        // see `connection_snapshot`'s doc on `App`. Manual `/compact` is a
        // real turn on a different prompt, so it must resolve against the
        // SAME connection a real turn would, not whatever another TUI
        // process last wrote to `client.toml`.
        let connection_mode = self.resolved_connection_mode_snapshot();
        if connection_mode == "offline" {
            self.push_system_message(tr!(self, "status-offline").to_string());
            return;
        }

        let llm = match if connection_mode == "server" {
            self.llm_for_server_relay()
        } else {
            self.llm_from_env_snapshot()
        } {
            Ok(cfg) => cfg,
            Err(error) => {
                self.push_system_message(
                    i18n::t(&self.lang, "llm-not-configured-short", &[("error", &error)])
                        .to_string(),
                );
                return;
            }
        };

        let config = if connection_mode == "server" {
            match server_relay_provider_config(&llm.endpoint, llm.model.clone()) {
                Ok(mut config) => {
                    config.api_key = llm.api_key.clone();
                    config
                }
                Err(error) => {
                    self.push_system_message(
                        i18n::t(
                            &self.lang,
                            "llm-not-configured-short",
                            &[("error", &error.to_string())],
                        )
                        .to_string(),
                    );
                    return;
                }
            }
        } else {
            // Same constructor as the main turn: `/compact` is a real turn on a
            // different prompt, not a different provider. `_snapshot` for the
            // same reason `connection_mode` above is: see omen-alpha.
            self.resolved_direct_provider_config_snapshot(&llm)
        };
        let provider = create_provider(config);

        let session_id = self.ensure_session().id.clone();
        let workspace_dir = Self::current_workspace_dir();
        let session_store_dir = Self::sessions_dir_for_workspace(&workspace_dir);
        let workspace_root = session_store_dir
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| session_store_dir.clone());
        let context_window_tokens = self.resolved_max_context_tokens();

        let (host_tx, host_rx) = tokio::sync::mpsc::unbounded_channel::<HostMessage>();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<AgentMessage>(64);

        let builder = AgentBuilder::new()
            .main_provider(provider)
            .context_window_tokens(context_window_tokens)
            .session_id(session_id.clone())
            .session_store_dir(session_store_dir)
            .workspace_root(workspace_root)
            .workspace_dir(workspace_dir)
            .host_message_receiver(host_rx);

        match builder.build(tx) {
            Ok(mut agent) => {
                let run_active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
                if let Some(s) = self.active_session_mut() {
                    s.agent_host_tx = Some(host_tx.clone());
                    s.agent_run_active = Some(run_active.clone());
                    s.is_agent_running = true;
                }
                self.status = AppStatus::Generating;

                tokio::spawn(async move {
                    let _ = agent.run_manual_compaction().await;
                });

                let events_tx = self.session_events_tx.clone();
                let sid = session_id;
                tokio::spawn(async move {
                    while let Some(msg) = rx.recv().await {
                        if !run_active.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        if events_tx.send((sid.clone(), msg)).is_err() {
                            break;
                        }
                    }
                });

                // Trigger the compaction-only run — mirrors how HostMessage::Cancel
                // reaches an in-flight turn via the same `agent_host_tx` channel.
                let _ = host_tx.send(HostMessage::Compact);
            }
            Err(error) => {
                self.push_system_message(
                    i18n::t(&self.lang, "compact-failed", &[("error", &error.to_string())])
                        .to_string(),
                );
            }
        }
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
        // Client-side compaction never fires a ResponseComplete event, so the
        // pre-compaction real token counts would otherwise keep the header
        // frozen on a stale (too-high) number until the next real LLM turn.
        // Reset them so the header falls back to live estimation from the
        // now-trimmed messages.
        self.last_input_tokens = 0;
        self.last_output_tokens = 0;
        self.last_response_tokens_used = 0;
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
        // Same reasoning as micro_compact_current_session above: no
        // ResponseComplete fires here, so reset the real counts explicitly or
        // the header stays frozen on the pre-compaction number.
        self.last_input_tokens = 0;
        self.last_output_tokens = 0;
        self.last_response_tokens_used = 0;
        self.push_system_message(tr!(self, "compact-emergency-done-sysmsg").to_string());
        Ok(tr!(self, "compact-emergency-done").to_string())
    }
}

/// Total attempts (initial + retries) for backend HTTP calls before giving up.
const BACKEND_MAX_ATTEMPTS: u32 = 3;

/// Transient gateway/overload statuses worth retrying — the upstream or a proxy
/// hiccuped, not a real client error. 502/503/504 = gateway/unavailable/timeout;
/// 429 = rate-limit. A 500 is a real server error and is NOT retried (hammering
/// it won't help).
fn is_retryable_http_status(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}

/// POST a JSON body to a backend endpoint, retrying transient gateway hiccups
/// (retryable statuses above, plus network/timeout errors) up to
/// `BACKEND_MAX_ATTEMPTS` with a short linear backoff. Returns the successful
/// response or the last error as a string. This is what keeps a transient 502
/// from aborting auto-compaction (which would leave the context over the limit)
/// or session-title generation.
async fn backend_post_with_retry(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    token: Option<String>,
) -> std::result::Result<reqwest::Response, String> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let mut request = client.post(url).json(body);
        if let Some(ref t) = token {
            request = request.bearer_auth(t);
        }
        match request.send().await {
            Ok(response) => {
                let status = response.status();
                if status.is_success() {
                    return Ok(response);
                }
                if is_retryable_http_status(status.as_u16()) && attempt < BACKEND_MAX_ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_millis(400 * attempt as u64)).await;
                    continue;
                }
                return Err(format!("HTTP {}", status));
            }
            Err(error) => {
                if attempt < BACKEND_MAX_ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_millis(400 * attempt as u64)).await;
                    continue;
                }
                return Err(error.to_string());
            }
        }
    }
}

#[cfg(test)]
mod direct_title_tests {
    use super::title_from_completion;

    #[test]
    fn a_plain_answer_is_the_title() {
        assert_eq!(
            title_from_completion("Depurar errores 500 en producción").as_deref(),
            Some("Depurar errores 500 en producción")
        );
    }

    #[test]
    fn a_leading_blank_line_does_not_become_the_title() {
        // `lines().next()` used to return "" here and the title was dropped.
        assert_eq!(
            title_from_completion("\n\nRefactor del servicio de usuarios").as_deref(),
            Some("Refactor del servicio de usuarios")
        );
    }

    #[test]
    fn a_reasoning_model_that_thinks_first_still_gets_a_title() {
        // `/no_think` is a request, not a guarantee. This is the case the
        // direct-mode route actually hits, because the active provider there
        // is usually a reasoning model.
        let raw = "<think>El usuario quiere un título. Voy a resumir.</think>\nConexión de Postgres a la API";
        assert_eq!(
            title_from_completion(raw).as_deref(),
            Some("Conexión de Postgres a la API")
        );
    }

    #[test]
    fn the_prompt_template_echoed_back_is_still_refused() {
        // The sanitizer keeps the last word, and a model that repeats the
        // placeholder instead of filling it in must not name the session.
        assert_eq!(title_from_completion("<TITLE>2-6 word title</TITLE>"), None);
    }

    #[test]
    fn nothing_usable_yields_nothing() {
        assert_eq!(title_from_completion(""), None);
        assert_eq!(title_from_completion("   \n  \n"), None);
        assert_eq!(
            title_from_completion("<think>solo pensamiento</think>"),
            None
        );
    }
}

#[cfg(test)]
mod compaction_retry_tests {
    use super::is_retryable_http_status;

    #[test]
    fn transient_gateway_statuses_are_retried() {
        for s in [429u16, 502, 503, 504] {
            assert!(is_retryable_http_status(s), "{s} should be retryable");
        }
    }

    #[test]
    fn real_errors_and_success_are_not_retried() {
        // 500 is a real server error; hammering it won't help. 4xx are client
        // errors. 200 is success. None should be retried.
        for s in [200u16, 400, 401, 403, 404, 500] {
            assert!(!is_retryable_http_status(s), "{s} should NOT be retryable");
        }
    }
}

#[cfg(test)]
mod compaction_token_counter_tests {
use super::*;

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

    // Regression for the "frozen at 121k" header bug: emergency/micro compaction
    // are fully client-side (no ResponseComplete event fires), so the stale
    // pre-compaction last_input_tokens/last_output_tokens/last_response_tokens_used
    // kept being shown in the header — even though the message set had just
    // shrunk — until the next real LLM turn arrived. Reset all three at the
    // compaction site so the header falls back to live estimation from the
    // now-trimmed messages.
    #[test]
    fn emergency_compact_resets_stale_token_counters() {
        let mut app = App::default();
        if let Some(s) = app.active_session_mut() {
            for i in 0..20 {
                s.messages.push(msg(MessageRole::User, &format!("mensaje {i}")));
                s.messages
                    .push(msg(MessageRole::Assistant, &format!("respuesta {i}")));
            }
        }
        app.last_input_tokens = 121_000;
        app.last_output_tokens = 4_000;
        app.last_response_tokens_used = 125_000;

        let result = app.emergency_compact_current_session();

        assert!(
            result.is_ok(),
            "compaction should succeed with a non-empty history: {result:?}"
        );
        assert_eq!(
            app.last_input_tokens, 0,
            "stale pre-compaction input-token count must not survive emergency compaction"
        );
        assert_eq!(
            app.last_output_tokens, 0,
            "stale pre-compaction output-token count must not survive emergency compaction"
        );
        assert_eq!(
            app.last_response_tokens_used, 0,
            "stale pre-compaction response-token count must not survive emergency compaction"
        );
    }
}
