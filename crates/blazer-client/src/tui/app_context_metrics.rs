use super::*;

use super::text_utils::compact_token_count;
use blazer_common::build_system_prompt_with_workspace;
use blazer_common::llm::load_direct_provider_catalog_shared;
use blazer_core::{
    build_tool_definitions, compute_context_window_metrics, prompt_tools_from_host_manifest, Agent,
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
};

/// Fallback window used while the active model's context is undeclared, so the
/// header still renders and the agent can still plan: the same 32,768 the
/// server and the web use (`DEFAULT_CONTEXT_WINDOW_TOKENS`).
///
/// The figure used to be 8,192, and the agent compacts at 90% of whatever this
/// returns: a model newer than every table compacted after ~7k tokens while the
/// header announced an 8.2k window for a model with 200k. The undeclared state
/// is still reported as undeclared (`/context`, the notice after `/model`), and
/// nothing blocks the switch — the person is told which window is in force and
/// how to declare the real one.
const DEFAULT_UNDECLARED_CONTEXT_FLOOR: usize =
    blazer_common::llm::DEFAULT_CONTEXT_WINDOW_TOKENS as usize;

/// Which server provider and model the context window belongs to: the
/// session's own pair when it has one, else the server's active pair.
///
/// A session can run on a provider other than the server's default (the TUI
/// on `local`/inkling while the server's default is OpenCode/DeepSeek). Reading
/// the server's active provider there showed DeepSeek's 1M under inkling's
/// name instead of the 350k configured for it (live, 2026-11-27).
pub(crate) fn server_context_target<'a>(
    state: &'a ServerBackendStateView,
    session_provider: Option<&'a str>,
    session_model: Option<&'a str>,
) -> Option<(&'a ServerBackendProviderView, &'a str)> {
    let session_provider = session_provider.map(str::trim).filter(|p| !p.is_empty());
    let session_model = session_model.map(str::trim).filter(|m| !m.is_empty());
    let provider_id = session_provider.unwrap_or(state.active_provider_id.as_str());
    let provider = state.providers.iter().find(|p| p.id == provider_id)?;
    let on_server_default = provider.id == state.active_provider_id;
    let model = session_model
        .or(provider.active_model.as_deref())
        .or(if on_server_default {
            state.active_model.as_deref()
        } else {
            None
        })
        .unwrap_or_default();
    Some((provider, model))
}

/// The window of one `(provider, model)` as the server's state describes it,
/// through the chain every surface shares
/// ([`blazer_common::models_dev::resolve_context_window`]) — the same one the
/// server builds the turn's agent with.
///
/// This is the fix of 15-12: the bar and the agent's compaction threshold read
/// the same facts and the same rule, so a session on a 1M model that the
/// provider's flat figure calls 262k paints 1.0M and compacts at 900k.
pub(crate) fn server_context_window(
    provider: &ServerBackendProviderView,
    model: &str,
) -> Option<usize> {
    let declared = blazer_common::models_dev::DeclaredContextWindow {
        per_model: &provider.model_context_sizes,
        // The provider's own figure when the server sends it; the figure in
        // force for its active model from a server older than the field.
        provider_window: provider.flat_context_size.or(provider.context_size),
        provider_window_is_ceiling: provider
            .source
            .as_deref()
            .map(blazer_common::models_dev::provider_window_is_ceiling)
            // An older server still says whether the figure it sent is the
            // provider-wide one: it then speaks for every model it serves,
            // exactly as before.
            .unwrap_or(!provider.context_is_default),
    };
    // The catalogue the SERVER resolves against, never this machine's own
    // provider list: one chain means one answer.
    let catalog = blazer_common::cost::models_dev_catalog();
    blazer_common::models_dev::resolve_context_window(
        &provider.id,
        &provider.base_url,
        model,
        declared,
        &catalog,
    )
}

/// How long the top bar's model label is reused before it is resolved again.
///
/// The name of the active model is a header string. What produced it is not:
/// `llm_from_env_snapshot` — despite the name — re-resolves the configuration
/// from disk on every call, walking the CWD to its ancestors looking for a
/// client TOML, and then a second and third time for the TUI and server TOMLs.
/// `render_top_bar` asks for the label twice a frame, so the header was doing
/// up to six directory walks and TOML parses per frame to paint seven
/// characters, and that is where the frame went: measured 266 ms of a 250 ms
/// frame, while the chat area — the part that actually wraps text — took half
/// a millisecond.
///
/// A TTL rather than an invalidation hook on purpose. The value cannot change
/// faster than the person switches provider, and every caller of this is a
/// display string, so a stale second is invisible — whereas an invalidation
/// that missed a code path would be a header stuck on the wrong model, which
/// looks like a lie. Being wrong in the harmless direction is the better trade.
const MODEL_LABEL_TTL: std::time::Duration = std::time::Duration::from_secs(1);

/// The focused session and its own `(model, provider)` pair.
pub(super) type ContextWindowKey = (Option<String>, (Option<String>, Option<String>));

impl App {
    // Snapshot-backed — the header must name THIS process's model, not
    // whatever a sibling TUI most recently wrote to `client.toml`.
    ///
    /// The name of the active model is a header string. What produced it is not:
    /// `llm_from_env_snapshot` — despite the name — re-resolves the configuration
    /// from disk on every call, walking the CWD to its ancestors looking for a
    /// client TOML, and then a second and third time for the TUI and server TOMLs.
    /// `render_top_bar` asks for the label twice a frame, so the header was doing
    /// up to six directory walks and TOML parses per frame to paint seven
    /// characters, and that is where the frame went: measured 266 ms of a 250 ms
    /// frame, while the chat area — the part that actually wraps text — took half
    /// a millisecond.
    ///
    pub(super) fn active_model_provider_label(&self) -> String {
        // A turn is running with the model it was built with. A `/model` or
        // `/provider` typed meanwhile lands on the next turn; the header must
        // not claim it is already in use.
        if self.is_agent_busy() {
            if let Some(label) = &self.turn_model_label {
                return label.clone();
            }
        }
        if let Some((at, label)) = self.cached_model_label.borrow().as_ref() {
            if at.elapsed() < MODEL_LABEL_TTL {
                return label.clone();
            }
        }
        let label = self.resolve_model_provider_label();
        *self.cached_model_label.borrow_mut() = Some((std::time::Instant::now(), label.clone()));
        label
    }

    pub(super) fn resolve_model_provider_label(&self) -> String {
        if self.resolved_connection_mode_snapshot() == "offline" {
            return "offline".into();
        }
        // A model with no provider is not a pair: naming the model alone would
        // hide that nothing has chosen where the turn goes. The old code
        // borrowed the active provider here, which is exactly the lie this
        // whole path stopped telling.
        let (session_model, session_provider) = self.session_model_pair();
        if let Some(model) = session_model {
            if session_provider.is_none() {
                return format!(
                    "{model} ({})",
                    i18n::t_simple(&self.lang, "provider-none")
                );
            }
        }
        // One truth with `/status`, the startup badge and the relay request:
        // `active_turn_model_pair` is the pair this turn is actually sent with.
        self.active_turn_model_pair()
            .0
            .unwrap_or_else(|| i18n::t_simple(&self.lang, "provider-no-model").to_string())
    }

    /// Real token counts for the session currently on screen, falling back to
    /// the App-global counters when that session has none of its own.
    ///
    /// The header must describe the pane you are looking at. Reading the
    /// globals directly meant a sub-agent's header showed whatever the last
    /// response to arrive happened to be — another agent's numbers, presented
    /// as its own — or, once a session switch had reset them, just "ctx est".
    /// Both views set `active_session_id` to the session they draw before
    /// rendering the top bar, so resolving through it covers the full window
    /// and the focused panel of the overview alike.
    pub(super) fn displayed_token_counts(&self) -> (u64, u64, usize) {
        match self.active_session() {
            Some(s) if s.last_input_tokens > 0 || s.last_response_tokens_used > 0 => (
                s.last_input_tokens,
                s.last_output_tokens,
                s.last_response_tokens_used,
            ),
            _ => (
                self.last_input_tokens,
                self.last_output_tokens,
                self.last_response_tokens_used,
            ),
        }
    }

    /// Whether the counts `displayed_token_counts` returns are an ESTIMATE
    /// (a compaction just landed, lote 260) rather than a figure the provider
    /// reported. Same source rule as the counts themselves: the session's own
    /// flag when that session has counts, the App-global one otherwise. The
    /// bar paints a «~» while this holds.
    pub(super) fn displayed_counts_are_estimate(&self) -> bool {
        match self.active_session() {
            Some(s) if s.last_input_tokens > 0 || s.last_response_tokens_used > 0 => {
                s.context_counts_are_estimate
            }
            _ => self.context_counts_are_estimate,
        }
    }

    /// Cache key for the header's context text. It folds in WHICH session is
    /// being described: without that, switching panes kept a neighbour's
    /// numbers on screen until some count happened to change.
    fn context_usage_hash(&self) -> u64 {
        let (input, output, used) = self.displayed_token_counts();
        let mut hash = input
            .wrapping_mul(31)
            .wrapping_add(output)
            .wrapping_add(used as u64)
            .wrapping_add(self.displayed_counts_are_estimate() as u64);
        if let Some(id) = self.active_session_id.as_deref() {
            for byte in id.as_bytes() {
                hash = hash.wrapping_mul(131).wrapping_add(*byte as u64);
            }
        }
        hash
    }

    pub(super) fn context_usage_text(&self) -> String {
        // Invalidate cache when token counts change (new LLM response arrived).
        let hash = self.context_usage_hash();
        if let Some(ref cached) = self.cached_context_usage_text {
            if self.cached_context_usage_hash == hash {
                return cached.clone();
            }
        }
        // Caller needs &mut self to store cache — but context_usage_text takes &self.
        // We'll compute and return; the mutable caller (render_top_bar path) stores it.
        self.compute_context_usage_text_inner(hash).0
    }

    /// Percent of the full max context in use — the same number embedded in
    /// `context_usage_text()`, exposed for the graphical meter in the top bar.
    /// Shares the text cache's hash so both stay in sync within a frame.
    pub(super) fn context_usage_pct(&self) -> usize {
        let hash = self.context_usage_hash();
        if self.cached_context_usage_text.is_some() && self.cached_context_usage_hash == hash {
            return self.cached_context_usage_pct;
        }
        self.compute_context_usage_text_inner(hash).1
    }

    fn compute_context_usage_text_inner(&self, _hash: u64) -> (String, usize) {
        let max_ctx = self.resolved_max_context_tokens();
        let (input_tokens, output_tokens, response_tokens_used) = self.displayed_token_counts();

        // Use real API token counts when available (like OpenCode).
        // input_tokens = prompt tokens of the last LLM call = real context in use.
        if input_tokens > 0 {
            let pct = ((input_tokens as f64 / max_ctx as f64) * 100.0).round() as usize;
            let pct = pct.min(999);
            // The trigger figure ("compacta a X") lives in the /status modal
            // since 2026-10-02 — the header carries only counts.
            // Lote 260: right after a compaction the count is the ESTIMATE of
            // what the next call will read, not a figure the provider
            // reported, and it says so with a «~» until the next real count.
            let mark = if self.displayed_counts_are_estimate() {
                "~"
            } else {
                ""
            };
            return (
                format!(
                    "{mark}{}/{} · {}% · in {mark}{} out {}",
                    compact_token_count(input_tokens),
                    compact_token_count(max_ctx as u64),
                    pct,
                    compact_token_count(input_tokens),
                    compact_token_count(output_tokens),
                ),
                pct,
            );
        }

        // Fallback: estimation before first real response.
        let entries = self.session_entries_for_current_context();
        let system_prompt = self.current_system_prompt_for_metrics();
        let metrics = compute_context_window_metrics(
            &entries,
            max_ctx,
            None,
            system_prompt.as_deref(),
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            Some(response_tokens_used),
        );
        // When the prompt being measured is the one a built agent sends, the
        // request also carries that agent's native tool schemas — beside the
        // prompt, not inside it — and the provider's real count pays for them.
        // Add what the agent itself reported (encargo 278: the bar read 12k
        // next to a real 33.3k first call because the schemas were never
        // counted). With any other prompt source there is nothing to add: the
        // reconstruction carries its own tool block inside the string.
        let native_tool_tokens = match self.sent_system_prompt.as_ref() {
            Some(sent) if sent.key == self.system_prompt_key() => sent.native_tool_tokens,
            _ => 0,
        };
        let estimated = metrics.estimated_context_tokens + native_tool_tokens;
        // Same denominator as the real-count path above (% of the FULL max):
        // showing percent-of-threshold under the same "%" label made
        // 169k/1M read as 21% instead of 17% (live finding 2026-07-06).
        let pct = ((estimated as f32 / metrics.max_context_tokens as f32) * 100.0).round() as usize;
        let pct = pct.min(999);
        (
            format!(
                "{}/{} ctx est · {}%",
                compact_token_count(estimated as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
            ),
            pct,
        )
    }

    /// The header's right-hand text for exactly `budget` columns. See
    /// [`fit_header_context`].
    pub(super) fn header_context_text(&self, budget: usize, with_model: bool) -> String {
        let model = if with_model {
            self.active_model_provider_label()
        } else {
            String::new()
        };
        fit_header_context(&model, &self.context_usage_text(), budget)
    }

    /// Pre-compute and cache context metrics. Call once per frame before rendering.
    pub(super) fn update_context_caches(&mut self) {
        use super::render::{
            timed, SECTION_CTX_ENTRIES, SECTION_CTX_PROMPT, SECTION_CTX_SPEND, SECTION_CTX_TEXT,
        };
        timed(SECTION_CTX_SPEND, || self.refresh_session_spend());
        let max_ctx = self.resolved_max_context_tokens();
        self.cached_max_context_tokens = Some((self.context_window_key(), max_ctx));

        // Cache session entries (avoids disk I/O + message conversion per frame).
        //
        // Refilled only when the message count actually moved. It used to call
        // the CACHED getter and store the result back — and on a hit that
        // getter returns `cached.clone()`, so every single frame deep-copied
        // the whole transcript and then replaced the cache with a copy of
        // itself. On a long session that is megabytes of string allocation per
        // frame, twenty-five times a second while anything is animating, to
        // arrive at exactly the bytes already held.
        let msg_count = self.active_session().map_or(0, |s| s.messages.len());
        if self.cached_session_entries.is_none()
            || msg_count != self.cached_session_entries_msg_count
        {
            self.cached_session_entries = Some(timed(SECTION_CTX_ENTRIES, || {
                self.session_entries_for_current_context_uncached()
            }));
            self.cached_session_entries_msg_count = msg_count;
        }

        // Cache system prompt (avoids rebuilding tool defs + permission prompt per frame).
        if let Some(prompt) = timed(SECTION_CTX_PROMPT, || {
            self.current_system_prompt_for_metrics()
        }) {
            self.cached_system_prompt_key = Some(self.system_prompt_key());
            self.cached_system_prompt_for_metrics = Some(prompt);
        }

        // Cache context usage text.
        let hash = self
            .last_input_tokens
            .wrapping_mul(31)
            .wrapping_add(self.last_output_tokens)
            .wrapping_add(self.last_response_tokens_used as u64)
            .wrapping_add(self.context_counts_are_estimate as u64);
        self.cached_context_usage_hash = hash;
        let (text, pct) = timed(SECTION_CTX_TEXT, || {
            self.compute_context_usage_text_inner(hash)
        });
        self.cached_context_usage_text = Some(text);
        self.cached_context_usage_pct = pct;
    }

    /// What the cached window belongs to. Connection and server changes are not
    /// here: those paths drop the cache themselves.
    fn context_window_key(&self) -> ContextWindowKey {
        (self.active_session_id.clone(), self.session_model_pair())
    }

    /// Invalidate max-context cache (call when model/provider changes).
    pub(super) fn invalidate_max_context_cache(&mut self) {
        self.cached_max_context_tokens = None;
    }

    pub(super) fn resolved_max_context_tokens(&self) -> usize {
        // The key comes from memory only: the full resolution may read files,
        // and this runs on every frame.
        // Return cached value if available — invalidated when model/provider changes.
        if let Some((key, cached)) = &self.cached_max_context_tokens {
            if *key == self.context_window_key() {
                return *cached;
            }
        }
        self.resolved_max_context_tokens_uncached()
    }

    /// Look up the enriched per-model context window for `model` from the
    /// direct-provider catalog (`model_context_sizes`). Returns `None` when the
    /// provider isn't in the catalog, no model is given, or the catalog has no
    /// per-model size for it — callers then fall back to coarser sources. This
    /// is what surfaces e.g. mimo's true 1M context instead of a provider's
    /// flat/stale `context_size`.
    pub(super) fn catalog_model_context_tokens(
        provider_id: &str,
        model: Option<&str>,
    ) -> Option<usize> {
        let model = model.map(str::trim).filter(|m| !m.is_empty())?;
        let cwd = std::env::current_dir().ok();
        let catalog = load_direct_provider_catalog_shared(cwd.as_deref());
        let indexed = blazer_common::models_dev::IndexedCatalog::new(catalog);
        blazer_common::models_dev::catalog_context_window(provider_id, "", model, &indexed)
    }
}

impl App {
    fn resolved_max_context_tokens_uncached(&self) -> usize {
        // 1. Env escape-hatch.
        if let Ok(value) = std::env::var("CODEX_MAX_CONTEXT_TOKENS") {
            if let Ok(parsed) = value.trim().parse::<usize>() {
                if parsed > 0 {
                    return parsed;
                }
            }
        }
        // 2. Per-(provider,model) declared value.
        if let Some(v) = self.declared_context_for_active_model() {
            return v;
        }
        // 3. Undeclared: the 32k default the server and the web use, so the UI
        //    still renders and the agent plans against a believable window.
        //    `context_is_declared()` still answers false, which is what makes
        //    the notice say the window is unknown rather than pretend 32k is
        //    this model's real ceiling.
        DEFAULT_UNDECLARED_CONTEXT_FLOOR
    }

    /// `[connection] tool_mode`, against `self.connection_snapshot` — see
    /// `resolved_tool_mode_snapshot`.
    fn client_toml_tool_mode_snapshot(&self) -> Option<blazer_common::llm::ToolMode> {
        let raw = self.connection_snapshot.tool_mode.as_deref()?;
        blazer_common::llm::parse_tool_mode_setting(raw)
    }

    /// Resolve the tool-calling mode for the direct-mode (provider, model).
    ///
    /// Order: the user's `[connection] tool_mode` wins outright, then the
    /// catalogue's per-model override, then `auto` — native wherever the
    /// catalogue says the model supports tool calls, text everywhere else.
    ///
    /// This used to hand `resolve_tool_mode` a provider default of `None`,
    /// which meant the ladder could only ever reach `Auto` through a per-model
    /// catalogue entry — and there are none, for any provider. So the whole
    /// mechanism existed, was tested, and resolved to `Text` for every model in
    /// the world, including the 200 providers whose `modelToolCall` flags were
    /// being downloaded and cached the entire time.
    ///
    /// Server mode leaves the resolution to the server side, so this only
    /// applies to direct connections.
    ///
    /// Reads `self.connection_snapshot`, not the file — the omen-alpha fix.
    /// Called from `handle_submit_kind`/`trigger_manual_compact` for the
    /// tool-calling mode of the turn about to be sent; a sibling TUI process
    /// switching provider must not change it mid-process.
    pub(super) fn resolved_tool_mode_snapshot(&self, model: &str) -> blazer_common::llm::ToolMode {
        let provider_id = self.current_client_direct_provider_id_snapshot();
        self.resolved_tool_mode_snapshot_for(provider_id.as_deref(), model)
    }

    /// `resolved_tool_mode_snapshot`, for an explicit provider — the session's
    /// provider, which is not necessarily the process's.
    pub(super) fn resolved_tool_mode_snapshot_for(
        &self,
        provider_id: Option<&str>,
        model: &str,
    ) -> blazer_common::llm::ToolMode {
        let cwd = std::env::current_dir().ok();
        let catalog = blazer_common::llm::load_direct_provider_catalog_shared(cwd.as_deref());
        blazer_common::llm::direct_connection_tool_mode(
            self.client_toml_tool_mode_snapshot(),
            provider_id,
            &self.resolved_api_format_snapshot(),
            model,
            &catalog,
        )
    }

    /// Resolve the max output tokens for the direct-mode (provider, model):
    /// the user override in blazer-client.toml `[connection].model_output_tokens`
    /// beats the models.dev `limit.output` from the direct-provider catalog,
    /// which beats the catalog entry's provider-level `maxTokens`. `None` means
    /// nothing is declared at any level — the request then omits `max_tokens`
    /// entirely (no artificial floor).
    /// Server mode leaves the resolution to the server side (the relay
    /// inherits the server handle's resolved value).
    ///
    /// Against an explicit `[connection]` snapshot — used by
    /// `resolved_direct_provider_config_for` (the
    /// turn-sending path, and `backend_complete`/`backend_title` which run
    /// detached from `self`) and by `max_output_status` (the `/maxoutput`
    /// status line), so the cap actually applied and the cap displayed always
    /// agree for this process, regardless of what a sibling TUI has since
    /// written. Pure over `connection` for the same reason as
    /// `App::current_client_direct_provider_id_for`.
    pub(super) fn resolved_max_output_tokens_for(
        connection: &BlazerClientTomlConnection,
        model: &str,
    ) -> Option<u32> {
        let user_override =
            resolve_context_from_map(&connection.model_output_tokens, model).map(|v| v as u32);
        let (catalog_output, provider_max) =
            Self::current_client_direct_provider_id_for(connection)
                .and_then(|pid| {
                    let cwd = std::env::current_dir().ok()?;
                    load_direct_provider_catalog_shared(Some(cwd.as_path()))
                        .iter()
                        .find(|entry| {
                            entry.id == blazer_common::models_dev::normalize_provider_id(&pid)
                        })
                        .cloned()
                })
                .map(|entry| {
                    (
                        resolve_context_from_map(&entry.model_output_tokens, model)
                            .map(|v| v as u32),
                        entry.max_tokens,
                    )
                })
                .unwrap_or((None, None));
        blazer_common::llm::resolve_max_output_tokens(user_override, catalog_output, provider_max)
    }

    /// `resolved_max_output_tokens_for`, against `self.connection_snapshot`.
    pub(super) fn resolved_max_output_tokens_snapshot(&self, model: &str) -> Option<u32> {
        Self::resolved_max_output_tokens_for(&self.session_connection_snapshot(), model)
    }

    /// (value, declared) for the `/maxoutput` status line. `None` means no
    /// declared cap anywhere → the request omits `max_tokens` ("auto, sin
    /// tope"). Server mode reads the active provider's effective per-model map
    /// (user override or models.dev gap-fill); when nothing per-model is
    /// declared the server resolves its provider-level `maxTokens`/None chain,
    /// which the client cannot see — report undeclared. Direct mode resolves
    /// the full local chain and reports whether any explicit value (user
    /// override or catalog) exists for the model.
    pub(super) fn max_output_status(&self, model: &str) -> (Option<u32>, bool) {
        if self.resolved_connection_mode_snapshot() == "server" {
            if let Some(state) = &self.server_backend_state {
                if let Some(provider) = state
                    .providers
                    .iter()
                    .find(|p| p.id == state.active_provider_id)
                {
                    if let Some(v) = resolve_context_from_map(&provider.model_output_tokens, model)
                    {
                        return (Some(v as u32), true);
                    }
                }
            }
            return (None, false);
        }
        let user_override =
            resolve_context_from_map(&self.connection_snapshot.model_output_tokens, model);
        let catalog_output = self
            .current_client_direct_provider_id_snapshot()
            .and_then(|pid| {
                let cwd = std::env::current_dir().ok()?;
                load_direct_provider_catalog_shared(Some(cwd.as_path()))
                    .iter()
                    .find(|entry| {
                        entry.id == blazer_common::models_dev::normalize_provider_id(&pid)
                    })
                    .cloned()
            })
            .and_then(|entry| resolve_context_from_map(&entry.model_output_tokens, model));
        let declared = user_override.is_some() || catalog_output.is_some();
        (self.resolved_max_output_tokens_snapshot(model), declared)
    }

    /// True when the active (provider, model) has a known context (user-declared or
    /// models.dev/server). When false, the UI must force the user to declare it.
    pub(super) fn context_is_declared(&self) -> bool {
        self.declared_context_for_active_model().is_some()
    }

    /// Resolve the declared context for the active model across modes. None = undeclared.
    ///
    /// The two modes answer from their own world and never from each other's:
    /// in server mode the window belongs to the provider the relay request
    /// names, so a session whose provider the server does not have (a pair
    /// carried over from a direct-era session) used to fall through to
    /// `[connection].model_context_sizes` and report the OLD direct model's
    /// 1M for a 350k model (live, 30-11).
    fn declared_context_for_active_model(&self) -> Option<usize> {
        if self.resolved_connection_mode_snapshot() == "server" {
            return self.declared_context_on_server();
        }
        // Direct mode: client.toml connection.model_context_sizes + models.dev catalog,
        // through the same chain as every other surface.
        // Snapshot-backed: the header's context figure must describe THIS
        // process's model, not a sibling TUI's.
        let (model, map) = self.current_client_model_and_context_map_snapshot();
        let model = model.unwrap_or_default();
        let provider_id = self
            .current_client_direct_provider_id_snapshot()
            .unwrap_or_default();
        let cwd = std::env::current_dir().ok();
        let catalog =
            blazer_common::models_dev::IndexedCatalog::new(load_direct_provider_catalog_shared(
                cwd.as_deref(),
            ));
        blazer_common::models_dev::resolve_context_window(
            &provider_id,
            "",
            &model,
            blazer_common::models_dev::DeclaredContextWindow {
                per_model: &map,
                // A direct `[connection]` declares per-model windows and
                // nothing provider-wide: there is no `-c` to read here.
                provider_window: None,
                provider_window_is_ceiling: false,
            },
            &catalog,
        )
    }

    /// The window of the model the relay request carries, as the SERVER
    /// describes it — through the same chain the server builds the turn's agent
    /// with ([`server_context_window`]), so the bar and the compaction
    /// threshold cannot disagree.
    fn declared_context_on_server(&self) -> Option<usize> {
        let (model, provider_id) = self.active_turn_model_pair();
        let state = self.server_backend_state.as_ref();
        if let Some(state) = state {
            let target = server_context_target(
                state,
                provider_id.as_deref(),
                model.as_deref(),
            )
            .map(|(provider, model)| (provider, model.to_string()))
            // The session may name a provider this server does not have: fall
            // back to the pair the relay would serve anyway, never to the
            // direct config.
            .or_else(|| {
                let provider = state
                    .providers
                    .iter()
                    .find(|provider| provider.id == state.active_provider_id)?;
                let model = model
                    .clone()
                    .or_else(|| provider.active_model.clone())
                    .or_else(|| state.active_model.clone())
                    .unwrap_or_default();
                Some((provider, model))
            });
            if let Some((provider, model)) = target {
                return server_context_window(provider, &model);
            }
        }
        // No state yet (first frame of the process): the catalogue still
        // describes the provider the session names. The server's own, never
        // this machine's: one chain, one answer.
        let model = model?;
        let catalog = blazer_common::cost::models_dev_catalog();
        blazer_common::models_dev::catalog_context_window(
            provider_id.as_deref()?,
            "",
            &model,
            &catalog,
        )
    }

    /// What makes a system prompt a different system prompt: the connection,
    /// the session mode, the language the command section is written in, and
    /// this session's two tool doors (they filter the tool list, and with it
    /// the prompt). One string, so a cache and a captured prompt can never
    /// disagree about which prompt they are describing.
    pub(super) fn system_prompt_key(&self) -> String {
        format!(
            "{}|{}|{}|{:?}",
            self.resolved_connection_mode_snapshot(),
            self.active_session()
                .map_or("chat".to_string(), |s| s.mode.clone()),
            self.lang,
            self.session_tools_setting()
        )
    }

    pub(super) fn current_system_prompt_for_metrics(&self) -> Option<String> {
        // The prompt the last built agent is sending, when the session has not
        // changed under it. This is the one the model pays for and the one
        // `/status` must publish (P8, lote 115): everything below is a
        // reconstruction, kept for the frames before the first agent exists.
        let key = self.system_prompt_key();
        if let Some(sent) = self.sent_system_prompt.as_ref() {
            if sent.key == key {
                return Some(sent.text.clone());
            }
        }
        if let Some(ref cached) = self.cached_system_prompt_for_metrics {
            if self.cached_system_prompt_key.as_deref() == Some(key.as_str()) {
                return Some(cached.clone());
            }
        }
        self.current_system_prompt_for_metrics_uncached()
    }

    /// The pre-first-turn fallback: the same pieces `AgentBuilder` joins, in
    /// the order the builder joins them — the base and the command list first,
    /// the memory block, the permission mode, and the tool block last.
    ///
    /// It is a stand-in, not the truth: two pieces are built inside the builder
    /// and cannot be rebuilt here (the skills index and an agent definition's
    /// role), so this figure is only what `/status` shows until the session's
    /// first agent reports the prompt it really sends
    /// ([`App::current_system_prompt_for_metrics`]).
    fn current_system_prompt_for_metrics_uncached(&self) -> Option<String> {
        let cwd = std::env::current_dir().ok();
        let profile = Self::current_prompt_profile();
        let base_prompt = build_system_prompt_with_workspace(&profile, cwd.as_deref());
        // What the turn carries of the linked project, so the figure `/status`
        // shows before the first turn is the prompt the turn will send.
        let base_prompt = with_project_instructions(
            base_prompt,
            self.shared_project_instructions.as_deref(),
        );
        let permission_mode = super::session_mode::permission_mode_for(
            self.active_session()
                .map_or("chat".to_string(), |s| s.mode.clone())
                .as_str(),
        );
        // The tools this session would actually be given, its two doors
        // included (lote 110).
        let prompt_tools =
            prompt_tools_from_host_manifest(None, self.session_tools_setting());
        let memory = match cwd.as_deref() {
            Some(workspace) => crate::memory_dirs::MemoryDirs::for_workspace(workspace).prompt(
                workspace,
                Self::claude_code_skills_enabled(),
                &self.shared_memory_entries,
            ),
            None => String::new(),
        };
        Some(format!(
            "{}\n\n{}\n\n{}\n\n{}\n\n{}",
            base_prompt,
            commands_prompt_section(&self.lang),
            memory,
            Agent::permission_mode_system_prompt(&permission_mode),
            build_tool_definitions(None, &prompt_tools),
        ))
    }
}

/// Look up a model's context size in a `model_context_sizes` map, with the same
/// suffix-insensitive matching used elsewhere (`vendor/model` ~ `model`). Zero is
/// treated as "unset". Pure — unit-tested.
pub(crate) fn resolve_context_from_map(
    map: &std::collections::BTreeMap<String, u32>,
    model: &str,
) -> Option<usize> {
    let model = model.trim();
    if model.is_empty() {
        return None;
    }
    if let Some(size) = map.get(model).copied().filter(|v| *v > 0) {
        return Some(size as usize);
    }
    map.iter().find_map(|(known, size)| {
        let matches = known
            .rsplit_once('/')
            .map(|(_, suffix)| suffix == model)
            .unwrap_or(false)
            || model
                .rsplit_once('/')
                .map(|(_, suffix)| suffix == known.as_str())
                .unwrap_or(false);
        (matches && *size > 0).then_some(*size as usize)
    })
}

/// `primalabs-ai/MiMo-V2.6-Pro` → `MiMo-V2.6-Pro`, for display only. The prefix
/// names the lab that published the model, which the provider already implies;
/// the full id is still what gets sent and what `/status` shows.
fn display_model(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

fn cut_with_ellipsis(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let head: String = text.chars().take(width - 1).collect();
    format!("{head}…")
}

/// Fit the model name and the context figures into `budget` columns.
///
/// The figures are what the header is FOR, and a number cut in half reads as a
/// different number (`98.3k/1…`), so they are never cut. What gives way, in
/// order: the redundant `in … out …` tail, then the model name (first without
/// its lab prefix, then with an ellipsis, then not at all), and only if even
/// the figures do not fit, the usage count goes and the percentage stays.
///
/// `ctx` is the usual `"98.3k/1.0M · 9% · in 98.3k out 253"`; an empty `model`
/// leaves it out.
pub(super) fn fit_header_context(model: &str, ctx: &str, budget: usize) -> String {
    let parts: Vec<&str> = ctx.split(" · ").collect();
    let counts = parts.first().copied().unwrap_or_default();
    let pct = parts.get(1).copied().filter(|p| p.ends_with('%'));
    let detail = parts
        .get(2..)
        .map(|rest| rest.join(" · "))
        .unwrap_or_default();
    let model = display_model(model);
    let width = |s: &str| s.chars().count();
    let essential = match pct {
        Some(pct) => format!("{counts} · {pct}"),
        None => counts.to_string(),
    };

    // 1. Everything.
    let mut full = String::new();
    if !model.is_empty() {
        full.push_str(model);
        full.push_str(" · ");
    }
    full.push_str(&essential);
    if !detail.is_empty() {
        full.push_str(" · ");
        full.push_str(&detail);
    }
    if width(&full) <= budget {
        return full;
    }
    // 2. Without the in/out tail.
    let with_model = if model.is_empty() {
        essential.clone()
    } else {
        format!("{model} · {essential}")
    };
    if width(&with_model) <= budget {
        return with_model;
    }
    // 3. The model shortened to whatever room is left (never to a stub).
    const MIN_MODEL: usize = 8;
    let room = budget.saturating_sub(width(&essential) + 3);
    if !model.is_empty() && room >= MIN_MODEL {
        return format!("{} · {essential}", cut_with_ellipsis(model, room));
    }
    // 4. Figures only.
    if width(&essential) <= budget {
        return essential;
    }
    if width(counts) <= budget {
        return counts.to_string();
    }
    pct.filter(|p| width(p) <= budget)
        .map(str::to_string)
        .unwrap_or_default()
}

#[cfg(test)]
mod origin_context_tests {
    use blazer_common::llm::DirectProviderCatalogEntry;

    fn entry(id: &str, models: &[&str], sizes: &[(&str, u32)]) -> DirectProviderCatalogEntry {
        DirectProviderCatalogEntry {
            id: id.into(),
            base_url: format!("https://{id}.example/v1"),
            models: models.iter().map(|m| m.to_string()).collect(),
            model_context_sizes: sizes.iter().map(|(m, s)| (m.to_string(), *s)).collect(),
            ..Default::default()
        }
    }

    /// The catalogue an entry set answers with — the same function every
    /// surface uses, so these are about the direct-mode catalogue's shape and
    /// nothing local to the TUI.
    fn window(
        catalog: &[DirectProviderCatalogEntry],
        provider_id: &str,
        model: &str,
    ) -> Option<usize> {
        blazer_common::models_dev::catalog_context_window(
            provider_id,
            "",
            model,
            &blazer_common::models_dev::IndexedCatalog::new(std::sync::Arc::new(
                catalog.to_vec(),
            )),
        )
    }

    // Live 2026-10-02: PrimaLabs added by hand listing only MiMo; picking
    // DeepSeek V4 Flash afterwards showed "6.9k/8.2k ctx" for a 1M model.
    #[test]
    fn a_model_the_provider_does_not_list_takes_its_origin_labs_window() {
        let catalog = vec![
            entry("primalabs", &["primalabs-ai/MiMo-V2.6-Pro"], &[]),
            entry(
                "deepseek",
                &["deepseek-v4-flash"],
                &[("deepseek-v4-flash", 1_000_000)],
            ),
            entry(
                "xiaomi",
                &["mimo-v2.6-pro"],
                &[("mimo-v2.6-pro", 1_048_576)],
            ),
        ];
        assert_eq!(
            window(&catalog, "primalabs", "primalabs-ai/DeepSeek-V4-Flash-0731"),
            Some(1_000_000)
        );
        assert_eq!(
            window(&catalog, "primalabs", "primalabs-ai/MiMo-V2.6-Pro"),
            Some(1_048_576)
        );
        // Nothing known anywhere: no number invented.
        assert_eq!(
            window(&catalog, "primalabs", "primalabs-ai/Unknown-1"),
            None
        );
    }

    #[test]
    fn the_providers_own_size_still_wins() {
        let catalog = vec![
            entry(
                "primalabs",
                &["primalabs-ai/DeepSeek-V4-Flash-0731"],
                &[("primalabs-ai/DeepSeek-V4-Flash-0731", 500_000)],
            ),
            entry(
                "deepseek",
                &["deepseek-v4-flash"],
                &[("deepseek-v4-flash", 1_000_000)],
            ),
        ];
        assert_eq!(
            window(&catalog, "primalabs", "primalabs-ai/DeepSeek-V4-Flash-0731"),
            Some(500_000)
        );
    }
}

#[cfg(test)]
mod entry_cache_tests {
    use super::App;
    use blazer_core::session::SessionEntry;

    fn sentinel() -> SessionEntry {
        SessionEntry::User {
            content: "centinela".to_string(),
            ts: "2026-09-13T00:00:00Z".to_string(),
            kind: None,
        }
    }

    #[test]
    fn an_unchanged_transcript_is_not_rebuilt() {
        // The defect, pinned: this runs before every draw, and it used to
        // refill the cache with a deep copy of itself each time. If the
        // sentinel survives, nothing was rebuilt.
        let mut app = App::default();
        let message_count = app.active_session().map_or(0, |s| s.messages.len());
        app.cached_session_entries = Some(vec![sentinel()]);
        app.cached_session_entries_msg_count = message_count;

        app.update_context_caches();

        let cached = app.cached_session_entries.as_ref().expect("cache dropped");
        assert_eq!(cached.len(), 1, "the cache was rebuilt behind our back");
        assert!(
            matches!(&cached[0], SessionEntry::User { content, .. } if content == "centinela"),
            "the cache was replaced rather than left alone"
        );
    }

    #[test]
    fn a_changed_transcript_does_get_rebuilt() {
        // The other half: the cheap path must not become a stale path.
        let mut app = App::default();
        app.cached_session_entries = Some(vec![sentinel()]);
        // A count that cannot match the session's real one.
        app.cached_session_entries_msg_count = 9_999;

        app.update_context_caches();

        let cached = app.cached_session_entries.as_ref().expect("cache dropped");
        assert!(
            !matches!(cached.first(), Some(SessionEntry::User { content, .. }) if content == "centinela"),
            "a changed message count must refresh the entries"
        );
    }
}

#[cfg(test)]
mod context_resolution_tests {
    use super::{resolve_context_from_map, server_context_target, server_context_window};
    use std::collections::BTreeMap;

    /// The live state of 2026-11-27: server default OpenCode/DeepSeek (1M),
    /// `local` serving inkling at 350k.
    fn deployed_server_state() -> super::ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "opencode-go",
            "activeProviderLabel": "OpenCode Go",
            "activeModel": "deepseek-v4.1-flash",
            "providers": [
                {"id": "opencode-go", "label": "OpenCode Go", "provider": "openai", "baseUrl": "u",
                 "activeModel": "deepseek-v4.1-flash", "models": ["deepseek-v4.1-flash"],
                 "contextSize": 1048576, "modelContextSizes": {"deepseek-v4.1-flash": 1048576}},
                {"id": "local", "label": "Local model", "provider": "openai", "baseUrl": "u",
                 "activeModel": "inkling-2-mini", "models": ["inkling-2-mini"],
                 "contextSize": 350000, "modelContextSizes": {"inkling-2-mini": 350000},
                 "source": "lan", "flatContextSize": 350000}
            ]
        }))
        .unwrap()
    }

    fn resolve(session_provider: Option<&str>, session_model: Option<&str>) -> Option<usize> {
        let state = deployed_server_state();
        let (provider, model) = server_context_target(&state, session_provider, session_model)?;
        server_context_window(provider, model)
    }

    #[test]
    fn a_session_on_another_provider_gets_that_providers_window() {
        assert_eq!(
            resolve(Some("local"), Some("inkling-2-mini")),
            Some(350_000)
        );
    }

    #[test]
    fn a_session_without_its_own_pair_follows_the_server_default() {
        assert_eq!(resolve(None, None), Some(1_048_576));
        assert_eq!(resolve(Some(""), Some(" ")), Some(1_048_576));
    }

    #[test]
    fn a_session_provider_without_a_model_uses_that_providers_active_model() {
        assert_eq!(resolve(Some("local"), None), Some(350_000));
    }

    /// A server older than `flatContextSize`/`source` still says whether the
    /// figure it sent is the provider-wide one (`contextIsDefault`): a cloud
    /// provider flagged that way must still let models.dev answer, or a 1M
    /// model keeps the default it was created with.
    #[test]
    fn an_older_server_with_a_generic_figure_still_lets_the_catalog_answer() {
        let state: super::ServerBackendStateView = serde_json::from_value(serde_json::json!({
            "activeProviderId": "openrouter",
            "activeProviderLabel": "OpenRouter",
            "activeModel": "fireworks/ember-1",
            "providers": [{
                "id": "openrouter", "label": "OpenRouter", "provider": "openai",
                "baseUrl": "https://openrouter.ai/api/v1",
                "activeModel": "fireworks/ember-1", "models": ["fireworks/ember-1"],
                "contextSize": 262144, "contextIsDefault": true, "modelContextSizes": {}
            }]
        }))
        .unwrap();
        let (provider, model) = server_context_target(&state, None, None).unwrap();
        assert_eq!(
            server_context_window(provider, model),
            Some(1_048_576),
            "models.dev publishes this model at 1M"
        );
    }

    /// The shape of the fix of 15-12, from the wire: a cloud provider's flat
    /// figure is a default, and the model's own window wins.
    #[test]
    fn a_cloud_providers_flat_figure_is_not_the_window_of_the_model() {
        let state: super::ServerBackendStateView = serde_json::from_value(serde_json::json!({
            "activeProviderId": "openrouter",
            "activeProviderLabel": "OpenRouter",
            "activeModel": "fireworks/ember-1",
            "providers": [{
                "id": "openrouter", "label": "OpenRouter", "provider": "openai",
                "baseUrl": "https://openrouter.ai/api/v1",
                "activeModel": "fireworks/ember-1", "models": ["fireworks/ember-1"],
                "contextSize": 262144, "flatContextSize": 262144, "source": "cloud",
                "modelContextSizes": {}
            }]
        }))
        .unwrap();
        let (provider, model) = server_context_target(&state, None, None).unwrap();
        assert_eq!(server_context_window(provider, model), Some(1_048_576));
    }

    #[test]
    fn user_value_present_wins() {
        let mut m = BTreeMap::new();
        m.insert("mimo-v2.5".to_string(), 262_144u32);
        assert_eq!(resolve_context_from_map(&m, "mimo-v2.5"), Some(262_144));
    }

    #[test]
    fn suffix_insensitive_match() {
        let mut m = BTreeMap::new();
        m.insert("vendor/mimo-v2.5".to_string(), 1_048_576u32);
        assert_eq!(resolve_context_from_map(&m, "mimo-v2.5"), Some(1_048_576));
    }

    #[test]
    fn absent_model_is_none() {
        let m = BTreeMap::new();
        assert_eq!(resolve_context_from_map(&m, "mimo-v2.5"), None);
    }

    #[test]
    fn zero_is_treated_as_absent() {
        let mut m = BTreeMap::new();
        m.insert("x".to_string(), 0u32);
        assert_eq!(resolve_context_from_map(&m, "x"), None);
    }

    // Regression anchor for the fix's data dependency: the bundled models.dev
    // catalog must carry the renamed provider's real windows so server mode can
    // fall back to them instead of the 8k floor. The old test pinned k2p5 at
    // 256k, but the 2026-09-21 refresh dropped k2p5 from the served models —
    // and it only ever passed through the local ~/.blazer/models.json cache,
    // which shadowed the snapshot. Anchored to the snapshot, on a model the
    // renamed provider actually serves.
    #[test]
    fn baked_catalog_knows_kimi_for_coding_served_windows() {
        assert_eq!(
            super::App::catalog_model_context_tokens("kimi-code-plan-global", Some("k3")),
            Some(1_048_576)
        );
        assert_eq!(
            super::App::catalog_model_context_tokens(
                "kimi-code-plan-global",
                Some("kimi-for-coding-highspeed")
            ),
            Some(262_144)
        );
        // The pre-rename id resolves to the same entry through the alias.
        assert_eq!(
            super::App::catalog_model_context_tokens("kimi-for-coding", Some("k3")),
            Some(1_048_576)
        );
    }
}

#[cfg(test)]
mod compaction_trigger_header_tests {
    use super::App;

    // 2026-10-02: the header has no room for every figure that must
    // live in the top bar (model, windows, meter, context) — «compacta a X»
    // moved to the /status modal. The header must NOT carry it anymore.
    #[test]
    fn header_no_longer_carries_the_trigger_figure() {
        let mut app = App::default();
        app.last_input_tokens = 100_000;
        app.last_output_tokens = 2_000;
        app.compaction_trigger_tokens = Some(184_000);

        let (text, _pct) = app.compute_context_usage_text_inner(0);

        assert!(
            !text.contains("compacta a"),
            "the trigger figure belongs to /status, not the header: {text:?}"
        );
        assert!(
            text.contains("100.0k") || text.contains("100k"),
            "the counts themselves must stay: {text:?}"
        );
    }

    #[test]
    fn the_trigger_figure_now_lives_in_the_status_report() {
        let mut app = App::default();
        app.last_input_tokens = 100_000;
        app.last_output_tokens = 2_000;
        app.compaction_trigger_tokens = Some(184_000);

        let r = app.build_status_report();

        assert_eq!(r.trigger_tokens, Some(184_000));
        assert!(
            r.trigger_tokens.map(|t| t == 184_000).unwrap_or(false),
            "the core's own figure, verbatim"
        );
    }

    #[test]
    fn neither_header_nor_report_promise_a_figure_that_was_never_reported() {
        let mut app = App::default();
        app.last_input_tokens = 100_000;
        app.last_output_tokens = 2_000;
        app.compaction_trigger_tokens = None;

        let (text, _pct) = app.compute_context_usage_text_inner(0);
        assert!(!text.contains("compacta a"), "{text:?}");
        assert!(app.build_status_report().trigger_tokens.is_none());
    }
}

#[cfg(test)]
mod header_fit_tests {
    use super::fit_header_context;

    // ---- the header's right-hand text at every width ---------------------

    const CTX: &str = "98.3k/1.0M · 9% · in 98.3k out 253";
    const MODEL: &str = "primalabs-ai/MiMo-V2.6-Pro";

    #[test]
    fn with_room_to_spare_everything_shows_and_the_lab_prefix_does_not() {
        let text = fit_header_context(MODEL, CTX, 80);
        assert_eq!(text, "MiMo-V2.6-Pro · 98.3k/1.0M · 9% · in 98.3k out 253");
    }

    #[test]
    fn the_in_out_tail_is_the_first_thing_to_go() {
        let text = fit_header_context(MODEL, CTX, 40);
        assert_eq!(text, "MiMo-V2.6-Pro · 98.3k/1.0M · 9%");
    }

    #[test]
    fn then_the_model_name_shrinks_and_the_figures_stay_whole() {
        // 2026-10-03: the long model name hid the exact token count.
        let text = fit_header_context("a-very-long-model-name-from-somewhere", CTX, 34);
        assert!(text.contains("98.3k/1.0M · 9%"), "{text}");
        assert!(text.contains('…'), "{text}");
        assert!(text.chars().count() <= 34, "{text}");
    }

    #[test]
    fn when_the_model_would_be_a_stub_it_leaves_entirely() {
        let text = fit_header_context(MODEL, CTX, 22);
        assert_eq!(text, "98.3k/1.0M · 9%");
    }

    #[test]
    fn at_every_width_the_figures_are_never_cut_in_half() {
        for budget in 0..90 {
            let text = fit_header_context(MODEL, CTX, budget);
            assert!(text.chars().count() <= budget, "{budget}: {text}");
            if text.contains("98.3k") {
                assert!(
                    text.contains("98.3k/1.0M"),
                    "{budget}: a figure was cut: {text}"
                );
            }
        }
    }

    #[test]
    fn without_room_for_both_figures_the_percentage_alone_survives() {
        assert_eq!(fit_header_context(MODEL, CTX, 9), "9%");
        assert_eq!(fit_header_context(MODEL, CTX, 3), "9%");
        assert_eq!(fit_header_context(MODEL, CTX, 1), "");
    }

    #[test]
    fn the_estimate_form_before_the_first_response_fits_the_same_way() {
        let text = fit_header_context("m", "169k/1M ctx est · 17%", 40);
        assert_eq!(text, "m · 169k/1M ctx est · 17%");
    }

    #[test]
    fn with_no_model_to_show_only_the_figures_appear() {
        assert_eq!(
            fit_header_context("", CTX, 80),
            "98.3k/1.0M · 9% · in 98.3k out 253"
        );
    }
}

/// One truth for "what model is this turn actually using": the header, the
/// startup badge and `/status` had drifted apart and each read a different
/// source (live, 30-11, TUI on the deploy machine: `/status` said `deepseek-v4.1-flash` /
/// `opencode-go` while the session ran `inkling-2-mini` and the window showed
/// DeepSeek's 1M).
#[cfg(test)]
mod server_mode_truth_tests {
    use super::*;

    const DIRECT_MODEL: &str = "deepseek-v4.1-flash";

    /// A TUI whose `[connection]` still holds the direct provider it used
    /// before it was pointed at the server — the state a real install was in.
    fn app() -> App {
        let mut app = App::default();
        app.connection_snapshot = crate::tui::models::BlazerClientTomlConnection {
            mode: Some("server".into()),
            provider: Some("opencode-go".into()),
            model: Some(DIRECT_MODEL.into()),
            server_url: Some("http://server:8181".into()),
            server_model: Some("inkling-2-mini".into()),
            model_context_sizes: [(DIRECT_MODEL.to_string(), 1_048_576u32)]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        app
    }

    fn deployed_server_state(per_model_window: bool, context_is_default: bool) -> ServerBackendStateView {
        let mut sizes = serde_json::Map::new();
        if per_model_window {
            sizes.insert("inkling-2-mini".into(), serde_json::json!(350_000));
        }
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local model",
            "activeModel": "inkling-2-mini",
            "providers": [{
                "id": "local",
                "label": "Local model",
                "provider": "custom",
                "baseUrl": "http://server:8181",
                "activeModel": "inkling-2-mini",
                "models": ["inkling-2-mini"],
                "contextSize": 350_000,
                "contextIsDefault": context_is_default,
                "modelContextSizes": sizes,
            }],
        }))
        .expect("the server's answer parses")
    }

    fn connected(app: &mut App, model: &str, provider: &str) {
        app.update_server_backend_cache(deployed_server_state(true, false));
        app.active_session_mut().unwrap().model = Some(model.into());
        app.active_session_mut().unwrap().provider_id = Some(provider.into());
    }

    // `/status` read the DIRECT `[connection]` for its model row while the
    // session ran another model on the server: "Modelo deepseek-v4.1-flash ·
    // Proveedor opencode-go · Modo server", next to a header that said
    // inkling-2-mini.
    #[test]
    fn the_status_portrait_names_the_pair_the_relay_request_carries() {
        let mut app = app();
        connected(&mut app, "inkling-2-mini", "local");
        let relay = app
            .llm_for_server_relay()
            .expect("the relay target resolves");

        let report = app.build_status_report_in(&std::env::temp_dir());
        assert_eq!(report.model, relay.model, "one truth for model and request");
        assert_eq!(report.model, "inkling-2-mini");
        assert_eq!(report.provider, "local");
        assert_eq!(report.mode, "server");
        assert_eq!(
            app.active_model_provider_label(),
            "inkling-2-mini",
            "the header and the report must not disagree"
        );
    }

    // The session kept `opencode-go` — the provider of the direct connection
    // it was born on — as its provider, so the server state had no such
    // provider and the window fell all the way back to the direct config's
    // 1M. That is the "the header changes to inkling but the window stays at
    // 1.0M" report.
    #[test]
    fn a_session_naming_a_provider_the_server_lacks_does_not_borrow_the_direct_window() {
        let mut app = app();
        connected(&mut app, "inkling-2-mini", "opencode-go");
        assert_eq!(
            app.resolved_max_context_tokens(),
            350_000,
            "the window is the server's, never the direct connection's"
        );
        assert!(
            !app.context_usage_text().contains("1.0M"),
            "{}",
            app.context_usage_text()
        );
    }

    // The server declaring one window for its own provider (a local
    // llama.cpp configured at 350k) is the answer for every model it serves.
    // Ignoring it because it is the "default" dropped the header to the 8.2k
    // undeclared floor.
    #[test]
    fn a_server_declaring_one_window_for_its_provider_is_believed() {
        let mut app = app();
        app.update_server_backend_cache(deployed_server_state(false, true));
        app.active_session_mut().unwrap().model = Some("inkling-2-mini".into());
        app.active_session_mut().unwrap().provider_id = Some("local".into());
        assert_eq!(app.resolved_max_context_tokens(), 350_000);
    }

    // The startup badge read `llm_from_env_snapshot`, i.e. the local direct
    // config, while the header read the server: "Blazer listo.
    // [deepseek-v4.1-flash https://opencode.ai/...]" two lines above
    // "Conectado a http://server:8181 · Modelo: inkling-2-mini".
    #[test]
    fn the_startup_badge_names_the_model_the_server_will_serve() {
        let mut app = app();
        app.update_server_backend_cache(deployed_server_state(true, false));
        app.active_session_mut().unwrap().model = Some("inkling-2-mini".into());
        app.active_session_mut().unwrap().provider_id = Some("local".into());
        // No `backend_refresh_tx`: the background refresh has nowhere to go,
        // exactly like a TUI whose first frame comes before the server answers.
        app.add_welcome_message();
        let message = app
            .active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default();
        assert!(
            message.contains("inkling-2-mini"),
            "the badge must name the served model: {message:?}"
        );
        assert!(
            !message.contains(DIRECT_MODEL),
            "the badge must not name the direct connection: {message:?}"
        );
    }

    // Before the server's first answer there is no state to read; the badge
    // still knows what this install last chose on the server, and that is what
    // it shows — never the direct config's model.
    #[test]
    fn the_badge_before_the_first_server_answer_still_avoids_the_direct_model() {
        let mut app = app();
        app.clear_server_backend_cache();
        app.add_welcome_message();
        let message = app
            .active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default();
        assert!(
            message.contains("inkling-2-mini"),
            "the remembered server model is the truth until the server answers: {message:?}"
        );
        assert!(!message.contains(DIRECT_MODEL), "{message:?}");
    }
}

#[cfg(test)]
mod undeclared_window_tests {
    use super::App;
    use blazer_common::llm::DEFAULT_CONTEXT_WINDOW_TOKENS;

    /// A model nobody declares (newer than the catalogue, on a provider that
    /// reports no window) is not a model with 8,192 tokens. The server and the
    /// web both run on `DEFAULT_CONTEXT_WINDOW_TOKENS`, and the TUI compacting
    /// at 90% of 8,192 made a 200k model compact after ~7k tokens — while the
    /// header said the window was 8.2k. One default for all three surfaces:
    /// 32k, and the undeclared state still shows as undeclared everywhere it
    /// is reported (`/context`, the model notice).
    #[test]
    fn an_undeclared_window_uses_the_same_32k_default_as_the_server() {
        let app = App::default();
        assert!(
            !app.context_is_declared(),
            "nothing declares this model's window"
        );
        assert_eq!(
            app.resolved_max_context_tokens(),
            DEFAULT_CONTEXT_WINDOW_TOKENS as usize
        );
    }

    /// "32k by default and warn, do not block": the model the person picks is
    /// the model the session runs on even when nothing declares its window.
    /// The notice then says the window is unknown and how to declare it — a
    /// notice, not a refusal.
    #[test]
    fn an_undeclared_model_is_selected_and_the_notice_only_warns() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        let message = app.set_model_for_current_connection("modelo-sin-ventana");

        assert_eq!(
            app.session_model_pair().0.as_deref(),
            Some("modelo-sin-ventana"),
            "the switch must not be refused: {message:?}"
        );
        assert!(
            message.contains("modelo-sin-ventana"),
            "the notice names the model it is about: {message:?}"
        );
        assert!(
            message.contains("/context"),
            "and says how to declare the window: {message:?}"
        );
    }
}

/// The bar must describe the model the person just picked, before any request
/// leaves — and the number it paints must be the one the agent is built with.
///
/// Live, 15-12: switching from a local Qwen (450k) to `muse-ember-1.1:free`
/// kept «200.9k/450.0k» under the new model's name until the first request
/// went out, and then jumped to 1M. Two causes, both pinned here: the window
/// was read from the provider's own active model, and the switch kept a
/// provider that does not serve the model.
#[cfg(test)]
mod model_switch_window_tests {
    use super::*;

    /// The server of that day: Qwen local (a llama.cpp with `-c 450000`) as
    /// the active provider, and a cloud aggregator re-serving a 1M model under
    /// the 262k default it was created with.
    fn state() -> ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local",
            "activeModel": "qwen4-35b-a3b",
            "providers": [
                {"id": "local", "label": "Local", "provider": "openai",
                 "baseUrl": "http://192.168.1.9:8080/v1",
                 "activeModel": "qwen4-35b-a3b", "models": ["qwen4-35b-a3b"],
                 "contextSize": 450000, "flatContextSize": 450000, "source": "lan",
                 "modelContextSizes": {}},
                {"id": "openrouter", "label": "OpenRouter", "provider": "openai",
                 "baseUrl": "https://openrouter.ai/api/v1",
                 "activeModel": "fireworks/ember-1", "models": ["fireworks/ember-1"],
                 "contextSize": 262144, "flatContextSize": 262144, "source": "cloud",
                 "modelContextSizes": {}}
            ]
        }))
        .expect("the state the server publishes parses")
    }

    fn app_on_local_qwen() -> App {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.update_server_backend_cache(state());
        app.set_focused_session_pair(
            Some("local".into()),
            Some("qwen4-35b-a3b".into()),
        )
        .expect("the session takes the pair");
        app
    }

    #[test]
    fn a_new_model_shows_its_own_window_before_any_request() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = app_on_local_qwen();
        assert_eq!(
            app.resolved_max_context_tokens(),
            450_000,
            "the local llama.cpp's configured ceiling"
        );

        app.set_focused_session_pair(
            Some("openrouter".into()),
            Some("fireworks/ember-1".into()),
        )
        .expect("the session takes the new pair");

        assert_eq!(
            app.resolved_max_context_tokens(),
            1_048_576,
            "the new model's own window, with no request sent"
        );
        assert!(
            app.context_usage_text().contains("1.0M"),
            "the bar paints it: {}",
            app.context_usage_text()
        );
    }

    /// 27-12: a DeepSeek conversation was reopened after a frame had cached the
    /// window of the server's default model. Nothing dropped that figure, so
    /// its whole first turn ran with 450k and compacted at 405k out of 1M.
    #[test]
    fn a_reopened_session_does_not_keep_the_window_of_the_one_before() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = app_on_local_qwen();
        app.update_context_caches();
        assert_eq!(app.resolved_max_context_tokens(), 450_000);

        // What loading a session does: its own pair arrives with it.
        let session = app.active_session_mut().unwrap();
        session.provider_id = Some("openrouter".into());
        session.model = Some("fireworks/ember-1".into());

        assert_eq!(app.resolved_max_context_tokens(), 1_048_576);
        app.update_context_caches();
        assert!(
            app.context_usage_text().contains("1.0M"),
            "{}",
            app.context_usage_text()
        );
    }

    /// `/model <id>` in server mode used to keep the session's provider even
    /// when that provider does not serve the model, so the window belonged to
    /// an endpoint the turn was never going to reach.
    #[test]
    fn asking_for_a_model_another_provider_serves_moves_the_session_there() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = app_on_local_qwen();

        let message = app.set_model_for_current_connection("fireworks/ember-1");

        assert_eq!(
            app.session_model_pair().1.as_deref(),
            Some("openrouter"),
            "the model's own provider: {message}"
        );
        assert_eq!(
            app.resolved_max_context_tokens(),
            1_048_576,
            "and not the 450k of the provider it left: {message}"
        );
    }

    /// The other direction of the same chain: a local provider's window is not
    /// overridden by what models.dev says the weights could hold.
    #[test]
    fn a_local_window_survives_a_model_the_catalog_lists() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = app_on_local_qwen();
        app.set_focused_session_pair(Some("local".into()), Some("fireworks/ember-1".into()))
            .expect("the session takes the pair");
        assert_eq!(app.resolved_max_context_tokens(), 450_000);
    }
}

#[cfg(test)]
mod encargo_278_est_tests {
    use super::*;

    /// Encargo 278 B — when the prompt being measured is the one a built agent
    /// sends, the est figure adds the native tool schemas that agent carries
    /// beside the prompt (the real request pays for both); with a prompt from
    /// another session state, nothing is added.
    #[test]
    fn the_est_figure_adds_the_sent_agents_native_tool_schemas() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = App::default();
        assert_eq!(
            app.displayed_token_counts().0,
            0,
            "no real count yet: the header is on the est path"
        );

        // The baseline: what the est path computes with no sent prompt.
        let entries = app.session_entries_for_current_context();
        let prompt = app
            .current_system_prompt_for_metrics()
            .expect("a prompt to measure");
        let max_ctx = app.resolved_max_context_tokens();
        let base = compute_context_window_metrics(
            &entries,
            max_ctx,
            None,
            Some(&prompt),
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            None,
        )
        .estimated_context_tokens;

        // The agent that just built reports its prompt and its schemas' cost.
        app.note_sent_system_prompt(prompt.clone(), 20_000);
        let text = app.context_usage_text();
        let expected = compact_token_count((base + 20_000) as u64);
        assert!(
            text.starts_with(&format!("{expected}/")),
            "the est figure includes the agent's native schemas: got «{text}», \
             expected it to start with «{expected}/» (base {base})"
        );

        // A prompt captured under another session state is not published: the
        // figure goes back to the prompt-and-history estimate, schemas out.
        app.sent_system_prompt.as_mut().unwrap().key = "another-state".into();
        let text = app.context_usage_text();
        let expected = compact_token_count(base as u64);
        assert!(
            text.starts_with(&format!("{expected}/")),
            "a stale sent prompt adds nothing: got «{text}», expected «{expected}/…» (base {base})"
        );
    }
}
