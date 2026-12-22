use super::app_session_meta::{title_model_choice, TitleModel};
use super::task_models::{name_the_pair_or, title_request_body, TaskSlot};
use super::*;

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
        requested_provider: Option<String>,
        requested_model: Option<String>,
        session_id: Option<String>,
    ) -> std::result::Result<String, String> {
        Self::backend_complete_for(
            connection,
            None,
            system,
            prompt,
            max_tokens,
            requested_provider,
            requested_model,
            session_id,
        )
        .await
    }

    /// [`Self::backend_complete`] for a background task that has its own model
    /// slot (`/models`). In direct mode a configured `slot` supplies the whole
    /// provider config — provider, key AND model, which can live on a different
    /// provider than the active one; with none configured, the active provider
    /// answers as before.
    pub(super) async fn backend_complete_for(
        connection: &BlazerClientTomlConnection,
        slot: Option<TaskSlot>,
        system: String,
        prompt: String,
        max_tokens: u32,
        requested_provider: Option<String>,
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
                // The pair this call belongs to. It used to be the model alone,
                // and a model the server could not place ended on whichever
                // provider was active there — the one a sibling session left
                // behind. The session's pair wins; with none, the pair this
                // connection runs on. A request that names neither is not sent:
                // the server refuses it now (22.3/22.4), and it is not this
                // task's place to have a model chosen for it.
                if !name_the_pair_or(
                    &mut body,
                    requested_provider.as_deref(),
                    requested_model.as_deref(),
                    connection.server_provider.as_deref(),
                    connection.server_model.as_deref(),
                ) {
                    return Err(
                        "no hay proveedor y modelo que nombrar para esta llamada / no provider \
                         and model to name for this call"
                            .to_string(),
                    );
                }
                // A one-shot never resumes, so it must not take a conversation's
                // llama-server slot: it goes to the aux one, or nowhere.
                body["blazerCallKind"] = serde_json::Value::String("aux".into());
                if let Some(session_id) = session_id.filter(|id| !id.trim().is_empty()) {
                    body["blazerSessionId"] = serde_json::Value::String(session_id);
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
                let mut config = match slot.and_then(|s| Self::task_provider_config(connection, s))
                {
                    Some(config) => config,
                    None => Self::active_provider_config_for(connection)?,
                };
                config.temperature = Some(0.2);
                // Explicit per-call cap (title/summary) — a declared value.
                config.max_tokens = Some(max_tokens);

                // The server branch already honors the requested model; direct
                // mode used to ignore it and always dial the active one.
                if let Some(model) = requested_model {
                    config.model_name = Some(model);
                }
                // Direct mode: the endpoint's reserved slots, honoured here too
                // — a recap that took a conversation's slot is the very thing
                // this lote exists to stop (lote 140).
                let provider = crate::tui::app_slots::direct_provider(config);
                let input = ChatInput {
                    system,
                    messages: vec![LlmChatMessage::text("user", prompt)],
                    session_id,
                    // Loose work, in direct mode too: if this endpoint is a
                    // local llama-server with reserved slots, it must not land
                    // on a conversation's.
                    slot_call_kind: blazer_common::llm::CallKind::Aux,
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
                        StreamEvent::ToolCalls(_) | StreamEvent::ToolCallDelta { .. } => {}
                        // One-shot helper: no next turn to replay reasoning
                        // into, and the bar takes its windows from the main
                        // turn rather than from a compaction.
                        StreamEvent::Reasoning(_)
                        | StreamEvent::Usage(_)
                        | StreamEvent::CacheUsage { .. }
                        | StreamEvent::CacheDiagnostics(_) => {}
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
        session_provider: Option<String>,
        session_model: Option<String>,
    ) -> std::result::Result<String, String> {
        let binding = Self::task_binding(connection, TaskSlot::Title);
        match Self::resolved_connection_mode_for(connection).as_str() {
            "server" => {
                let base = Self::server_http_base_url(&Self::resolved_server_url_for(connection));
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(45))
                    .build()
                    .map_err(|error| error.to_string())?;
                let mut body = title_request_body(&message, binding.as_ref());
                // A Title slot names its own pair; with no slot the session's
                // pair names it, because the server is a relay and a request
                // that names neither is refused there. With no session pair
                // either, the pair this connection runs on names it; naming
                // nothing at all is not an option, so the call is not made.
                if !name_the_pair_or(
                    &mut body,
                    session_provider.as_deref(),
                    session_model.as_deref(),
                    connection.server_provider.as_deref(),
                    connection.server_model.as_deref(),
                ) {
                    return Err(
                        "no hay proveedor y modelo que nombrar para el título / no provider and \
                         model to name for the title"
                            .to_string(),
                    );
                }
                // Titles are the stray requests that flattened a 43k cache on
                // 27-11: they are loose work and say so.
                body["blazerCallKind"] = serde_json::Value::String("aux".into());
                if let Some(session_id) = session_id.filter(|id| !id.trim().is_empty()) {
                    body["blazerSessionId"] = serde_json::Value::String(session_id);
                }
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
                // the ACTIVE provider does it, on whatever model the person has
                // chosen (`title_model_choice`).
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
                let configured = match title_model_choice(binding.is_some()) {
                    TitleModel::Configured => {
                        Self::task_provider_config(connection, TaskSlot::Title)
                    }
                    TitleModel::Active => None,
                };
                let config = match configured {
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
                // Direct mode: the background slot when the endpoint declares
                // one, never a conversation's (lote 140).
                let provider = crate::tui::app_slots::direct_provider(config);
                let input = ChatInput {
                    system: DIRECT_TITLE_PROMPT.to_string(),
                    messages: vec![LlmChatMessage::text("user", truncate_inline(&message, 500))],
                    session_id,
                    // Loose work, and it says so: a title that names the
                    // conversation it belongs to is not the conversation's next
                    // answer, and a relay must not let one displace the other
                    // (03-12). Same as the recap's call, a few lines above.
                    slot_call_kind: blazer_common::llm::CallKind::Aux,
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
                        StreamEvent::ToolCalls(_) | StreamEvent::ToolCallDelta { .. } => {}
                        // One-shot helper: no next turn to replay reasoning
                        // into, and the bar takes its windows from the main
                        // turn rather than from a compaction. The cache split
                        // belongs to the turn's bill for the same reason.
                        StreamEvent::Reasoning(_)
                        | StreamEvent::Usage(_)
                        | StreamEvent::CacheUsage { .. }
                        | StreamEvent::CacheDiagnostics(_) => {}
                    }
                }
                title_from_completion(&content)
                    .ok_or_else(|| "title rejected by sanitizer".to_string())
            }
        }
    }

    /// `/compact undo`: mark the last emergency compaction (and the useless
    /// ones right before it) as undone. Append-only: nothing is deleted from
    /// the JSONL, and the effect lands the next time the session is loaded.
    pub(super) fn undo_last_emergency_compaction_command(&mut self) {
        let Some(session_id) = self.active_disk_session_id() else {
            self.push_system_message(tr!(self, "compact-undo-no-session").to_string());
            return;
        };
        // The file that holds the conversation, not one named after the folder
        // this TUI was started in: there, no emergency was ever found and the
        // undo said there was nothing to undo.
        let sessions_dir = self.session_store_dir();
        match blazer_core::session::undo_last_emergency_compaction(&sessions_dir, &session_id) {
            Ok(Some(report)) => {
                let parts = report
                    .parts
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                self.push_system_message(
                    tr!(self, "compact-undo-done", parts = parts).to_string(),
                );
            }
            Ok(None) => self.push_system_message(tr!(self, "compact-undo-none").to_string()),
            Err(error) => self.push_system_message(
                tr!(self, "compact-undo-failed", error = error).to_string(),
            ),
        }
    }

    /// Manual `/compact`: builds a fresh, session-scoped `Agent` — the same
    /// shape `handle_submit` builds for a real turn — and spawns
    /// `Agent::run_manual_compaction()` instead of a real turn. That runs the
    /// SAME core `force_compaction` automatic mid-turn compaction uses
    /// (tagged `CompactionReason::Manual`), so manual compaction folds the same
    /// turns into a summary and stays in the same session — no child session,
    /// see `AgentMessage::Compacted` in `blazer-core/src/protocol.rs` — and
    /// drives the UI purely through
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

        // Built by the same path as a turn, so the summary request carries the
        // same system prompt, tools and mode and reuses the cached prefix.
        self.handle_submit_kind(super::SubmitKind::Compact).await;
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
                    tokio::time::sleep(std::time::Duration::from_millis(400 * attempt as u64))
                        .await;
                    continue;
                }
                return Err(format!("HTTP {}", status));
            }
            Err(error) => {
                if attempt < BACKEND_MAX_ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_millis(400 * attempt as u64))
                        .await;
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

// The "frozen at 121k" header regression this used to guard (client-side
// emergency/micro compaction rewrote `s.messages` without ever firing a
// ResponseComplete, so the header stayed on stale pre-compaction counts) no
// longer applies: emergency/micro compaction is now core-only and the TUI
// never rewrites `s.messages` for it at all (compaction redesign point 2).
// The header-freshness guarantee is re-anchored in
// `session_handler.rs`'s `compacted_event_tests` module, on the
// `AgentMessage::Compacted` handler — see
// `compacted_report_replaces_stale_token_counters_with_tokens_after` there.

#[cfg(test)]
mod backend_retry_wire_tests {
    //! Encargo 278 A — a fake server that fails or stalls the first time. The
    //! title call must retry a transient failure and must end in a reported
    //! error, never in a silent hang: the attempt's inflight flag is released
    //! by the failure event either way.
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A raw HTTP/1.1 responder: one scripted status per connection, counted.
    /// Status 0 means "accept and stay silent" (the stalled server).
    async fn spawn_scripted_server(
        script: Vec<u16>,
    ) -> (String, Arc<Mutex<Vec<u16>>>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen2 = Arc::clone(&seen);
        let handle = tokio::spawn(async move {
            let mut script = script.into_iter();
            loop {
                let (mut socket, _) = match listener.accept().await {
                    Ok(v) => v,
                    Err(_) => break,
                };
                let status = script.next().unwrap_or(500);
                seen2.lock().unwrap().push(status);
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    if status == 0 {
                        // Stalled: read the request and answer nothing.
                        let mut buf = [0u8; 2048];
                        let _ = socket.read(&mut buf).await;
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        return;
                    }
                    let mut buf = vec![0u8; 4096];
                    let mut read = 0;
                    loop {
                        match socket.read(&mut buf[read..]).await {
                            Ok(0) => break,
                            Ok(n) => {
                                read += n;
                                if buf[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                        if read == buf.len() {
                            break;
                        }
                    }
                    let body = b"{}";
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                });
            }
        });
        (format!("http://{addr}"), seen, handle)
    }

    fn client(timeout_ms: u64) -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .build()
            .unwrap()
    }

    /// A gateway hiccup on the first try is retried and the title arrives.
    #[tokio::test]
    async fn a_transient_failure_is_retried_and_the_call_succeeds() {
        let (base, seen, server) = spawn_scripted_server(vec![503, 200]).await;
        let url = format!("{base}/api/backend/title");
        let result =
            backend_post_with_retry(&client(5_000), &url, &serde_json::json!({"a":1}), None).await;
        assert!(result.is_ok(), "the retry must succeed: {result:?}");
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[503, 200],
            "exactly one retry after the 503"
        );
        server.abort();
    }

    /// A server that keeps failing ends in a reported error after the bounded
    /// attempts — never in a silent hang.
    #[tokio::test]
    async fn a_server_that_keeps_failing_ends_in_an_error_after_the_bounded_attempts() {
        let (base, seen, server) = spawn_scripted_server(vec![503, 503, 503, 503, 503]).await;
        let url = format!("{base}/api/backend/title");
        let result =
            backend_post_with_retry(&client(5_000), &url, &serde_json::json!({"a":1}), None).await;
        let err = result.unwrap_err();
        assert!(
            err.starts_with("HTTP 503"),
            "the last failure is reported: {err}"
        );
        assert_eq!(
            seen.lock().unwrap().len(),
            BACKEND_MAX_ATTEMPTS as usize,
            "initial try plus retries, bounded"
        );
        server.abort();
    }

    /// A server that accepts and never answers: the client's timeout fires,
    /// the call is retried, and it ends in an error — the task does not hang
    /// forever holding the session's inflight flag.
    #[tokio::test]
    async fn a_stalled_server_ends_in_an_error_not_in_a_hang() {
        let (base, seen, server) = spawn_scripted_server(vec![0, 0, 0, 0]).await;
        let url = format!("{base}/api/backend/title");
        let result =
            backend_post_with_retry(&client(300), &url, &serde_json::json!({"a":1}), None).await;
        assert!(result.is_err(), "a stalled server must end in an error");
        assert_eq!(
            seen.lock().unwrap().len(),
            BACKEND_MAX_ATTEMPTS as usize,
            "each attempt is bounded by the client timeout and retried"
        );
        server.abort();
    }
}
