use super::*;

use super::text_utils::compact_token_count;
use blazer_common::build_system_prompt_with_workspace;
use blazer_common::llm::load_direct_provider_catalog;
use blazer_core::{
    build_tool_definitions, compute_context_window_metrics, prompt_tools_from_host_manifest,
    Agent, PermissionMode, DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
};

/// Rendering floor used only while the active model's context is undeclared; the
/// model-select gate forces the user to declare a real value. Not a silent default.
const DEFAULT_UNDECLARED_CONTEXT_FLOOR: usize = 8192;

/// The declared context for an active model, in precedence order (excluding the
/// env escape-hatch, which the caller applies first):
///   1. user/server per-model map value (`map`)
///   2. server-provided context — only when it's a REAL per-model value, not
///      the generic fallback (`server_is_default`)
///   3. `catalog_fallback` — the baked models.dev per-model window, so a live
///      provider carrying only a flat/default context_size still resolves (e.g.
///      kimi-for-coding's k2p5 -> 262144 instead of the 8k floor).
/// Returns None when nothing declares it → the UI must prompt. Pure — unit-tested.
pub(crate) fn declared_context_for_with_default(
    server_ctx: Option<usize>,
    server_is_default: bool,
    map: &std::collections::BTreeMap<String, u32>,
    model: &str,
    catalog_fallback: Option<usize>,
) -> Option<usize> {
    // 1. Explicit user/server per-model map value.
    if let Some(v) = resolve_context_from_map(map, model) {
        return Some(v);
    }
    // 2. Server-provided context — only when it's a REAL per-model value, not the
    //    generic fallback.
    if !server_is_default {
        if let Some(v) = server_ctx.filter(|v| *v > 0) {
            return Some(v);
        }
    }
    // 3. Baked models.dev catalog (e.g. kimi-for-coding's k2p5 -> 262144), so a live
    //    provider carrying only a flat/default context_size still resolves.
    catalog_fallback
}

impl App {
    // Snapshot-backed — the header must name THIS process's model, not
    // whatever a sibling TUI most recently wrote to `client.toml`.
    pub(super) fn active_model_provider_label(&self) -> String {
        match self.resolved_connection_mode_snapshot().as_str() {
            "server" => {
                if let Some(state) = &self.server_backend_state {
                    state.active_model.clone().unwrap_or_else(|| "—".into())
                } else {
                    "sincronizando...".into()
                }
            }
            "offline" => "offline".into(),
            _ => self
                .llm_from_env_snapshot()
                .map(|cfg| cfg.model)
                .unwrap_or_else(|_| "sin modelo".into()),
        }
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

    /// Cache key for the header's context text. It folds in WHICH session is
    /// being described: without that, switching panes kept a neighbour's
    /// numbers on screen until some count happened to change.
    fn context_usage_hash(&self) -> u64 {
        let (input, output, used) = self.displayed_token_counts();
        let mut hash = input
            .wrapping_mul(31)
            .wrapping_add(output)
            .wrapping_add(used as u64);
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
            return (
                format!(
                    "{}/{} · {}% · in {} out {}",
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
        // Same denominator as the real-count path above (% of the FULL max):
        // showing percent-of-threshold under the same "%" label made
        // 169k/1M read as 21% instead of 17% (live finding 2026-07-06).
        let pct = metrics.percent_of_max.min(999);
        (
            format!(
                "{}/{} ctx est · {}%",
                compact_token_count(metrics.estimated_context_tokens as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
            ),
            pct,
        )
    }

    pub(super) fn context_meter_text(&self) -> String {
        let model = self.active_model_provider_label();
        let ctx = self.context_usage_text();
        format!("{model} · {ctx}")
    }

    /// Pre-compute and cache context metrics. Call once per frame before rendering.
    pub(super) fn update_context_caches(&mut self) {
        let max_ctx = self.resolved_max_context_tokens();
        self.cached_max_context_tokens = Some(max_ctx);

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
        if self.cached_session_entries.is_none() || msg_count != self.cached_session_entries_msg_count
        {
            self.cached_session_entries = Some(self.session_entries_for_current_context_uncached());
            self.cached_session_entries_msg_count = msg_count;
        }

        // Cache system prompt (avoids rebuilding tool defs + permission prompt per frame).
        if let Some(prompt) = self.current_system_prompt_for_metrics() {
            let conn_mode = self.resolved_connection_mode_snapshot();
            let session_mode = self
                .active_session()
                .map_or("chat".to_string(), |s| s.mode.clone());
            self.cached_system_prompt_connection_mode = Some(conn_mode);
            self.cached_system_prompt_session_mode = Some(session_mode);
            self.cached_system_prompt_for_metrics = Some(prompt);
        }

        // Cache context usage text.
        let hash = self
            .last_input_tokens
            .wrapping_mul(31)
            .wrapping_add(self.last_output_tokens)
            .wrapping_add(self.last_response_tokens_used as u64);
        self.cached_context_usage_hash = hash;
        let (text, pct) = self.compute_context_usage_text_inner(hash);
        self.cached_context_usage_text = Some(text);
        self.cached_context_usage_pct = pct;
    }

    /// Invalidate max-context cache (call when model/provider changes).
    pub(super) fn invalidate_max_context_cache(&mut self) {
        self.cached_max_context_tokens = None;
    }

    pub(super) fn resolved_max_context_tokens(&self) -> usize {
        // Return cached value if available — invalidated when model/provider changes.
        if let Some(cached) = self.cached_max_context_tokens {
            return cached;
        }
        self.resolved_max_context_tokens_uncached()
    }

    /// Look up the enriched per-model context window for `model` from the
    /// direct-provider catalog (`model_context_sizes`). Returns `None` when the
    /// provider isn't in the catalog, no model is given, or the catalog has no
    /// per-model size for it — callers then fall back to coarser sources. This
    /// is what surfaces e.g. mimo's true 1M context instead of a provider's
    /// flat/stale `context_size`.
    fn catalog_model_context_tokens(provider_id: &str, model: Option<&str>) -> Option<usize> {
        let model = model.map(str::trim).filter(|m| !m.is_empty())?;
        let cwd = std::env::current_dir().ok();
        let catalog = load_direct_provider_catalog(cwd.as_deref());
        model_context_from_catalog(&catalog, provider_id, model)
    }
}

/// The context window of `model` served by `provider_id`, from the catalog:
/// the provider's own per-model size, then (for a model it does not list,
/// or lists without a size) the size its origin lab publishes, then the
/// provider's flat window.
///
/// The origin step is what a provider outside models.dev needs for every
/// model, not only the ones in its list: PrimaLabs added by hand listed only
/// MiMo, so picking `primalabs-ai/DeepSeek-V4-Flash-0731` afterwards fell to
/// the 8k floor (2026-10-02) although DeepSeek publishes 1M for it.
pub(super) fn model_context_from_catalog(
    catalog: &[blazer_common::llm::DirectProviderCatalogEntry],
    provider_id: &str,
    model: &str,
) -> Option<usize> {
    {
        let entry = catalog.iter().find(|entry| {
            entry.id == blazer_common::models_dev::normalize_provider_id(provider_id)
        })?;
        if let Some(size) = entry
            .model_context_sizes
            .get(model)
            .copied()
            .filter(|value| *value > 0)
        {
            return Some(size as usize);
        }
        // Suffix-insensitive match (e.g. "vendor/mimo-v2.5" vs "mimo-v2.5").
        let by_suffix = entry.model_context_sizes.iter().find_map(|(known, size)| {
            let matches = known
                .rsplit_once('/')
                .map(|(_, suffix)| suffix == model)
                .unwrap_or(false)
                || model
                    .rsplit_once('/')
                    .map(|(_, suffix)| suffix == known.as_str())
                    .unwrap_or(false);
            (matches && *size > 0).then_some(*size as usize)
        });
        if by_suffix.is_some() {
            return by_suffix;
        }
        // Not in the provider's own table: where does this model come from?
        // `find_model_origin` strips the org prefix and known suffixes
        // (-rl, dates) and prefers the lab that publishes the bare id. The
        // provider itself is left out, or its own listing would match.
        let others: Vec<_> = catalog.iter().filter(|other| other.id != entry.id).cloned().collect();
        if let Some(origin) = blazer_common::models_dev::find_model_origin(model, &others) {
            let size = others
                .iter()
                .find(|other| other.id == origin.provider_id)
                .and_then(|other| other.model_context_sizes.get(&origin.model_key))
                .copied()
                .filter(|value| *value > 0);
            if let Some(size) = size {
                return Some(size as usize);
            }
        }
        // The endpoint serves models the catalog has not caught up with — Kimi
        // For Coding answers to `kimi-for-coding` and `kimi-k2.7-code` for what
        // the catalog still calls `k2p7`. Falling to the 8k floor there told the
        // user a 256k model held 10k, which silently drives compaction.
        //
        // The provider's own declared window is the right answer for any model
        // it serves: same endpoint, same ceiling. It self-heals for names that
        // do not exist yet, which is the whole problem with pinning ids.
        entry
            .context_size
            .filter(|value| *value > 0)
            .map(|v| v as usize)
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
        // 3. Undeclared: a safe floor so the UI still renders while it prompts the
        //    user. NOT a real default — `context_is_declared()` returns false here so
        //    the model-select gate fires.
        DEFAULT_UNDECLARED_CONTEXT_FLOOR
    }

    /// `[connection] tool_mode`, against `self.connection_snapshot` — see
    /// `resolved_tool_mode_snapshot`.
    fn client_toml_tool_mode_snapshot(&self) -> Option<blazer_common::llm::ToolMode> {
        use blazer_common::llm::ToolMode;
        let raw = self.connection_snapshot.tool_mode.clone()?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "native" => Some(ToolMode::Native),
            "text" => Some(ToolMode::Text),
            "auto" => Some(ToolMode::Auto),
            // An unreadable value is not a reason to pick something for them.
            _ => None,
        }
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
        use blazer_common::llm::ToolMode;

        if let Some(forced) = self.client_toml_tool_mode_snapshot() {
            return forced;
        }
        let Some(pid) = self.current_client_direct_provider_id_snapshot() else {
            return ToolMode::Text;
        };
        let cwd = std::env::current_dir().ok();
        let entry = load_direct_provider_catalog(cwd.as_deref()).into_iter().find(|entry| {
            entry.id == blazer_common::models_dev::normalize_provider_id(&pid)
        });
        let Some(entry) = entry else {
            return match self.resolved_api_format_snapshot().as_str() {
                "responses" => ToolMode::Native,
                _ => ToolMode::Text,
            };
        };
        blazer_common::llm::resolve_tool_mode(
            Some(&entry),
            Some(ToolMode::Auto),
            entry.model_tool_call.get(model).copied(),
            model,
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
        let (catalog_output, provider_max) = Self::current_client_direct_provider_id_for(connection)
            .and_then(|pid| {
                let cwd = std::env::current_dir().ok()?;
                load_direct_provider_catalog(Some(cwd.as_path()))
                    .into_iter()
                    .find(|entry| {
                        entry.id == blazer_common::models_dev::normalize_provider_id(&pid)
                    })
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
        Self::resolved_max_output_tokens_for(&self.connection_snapshot, model)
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
                load_direct_provider_catalog(Some(cwd.as_path()))
                    .into_iter()
                    .find(|entry| {
                        entry.id == blazer_common::models_dev::normalize_provider_id(&pid)
                    })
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
    fn declared_context_for_active_model(&self) -> Option<usize> {
        // Server mode: read the active provider's per-model map AND the server-resolved
        // context_size (which the server already computed per active model).
        if let Some(state) = &self.server_backend_state {
            if let Some(provider) = state
                .providers
                .iter()
                .find(|p| p.id == state.active_provider_id)
            {
                let model = provider
                    .active_model
                    .as_deref()
                    .or(state.active_model.as_deref())
                    .unwrap_or_default();
                return declared_context_for_with_default(
                    provider.context_size.map(|v| v as usize),
                    provider.context_is_default,
                    &provider.model_context_sizes,
                    model,
                    Self::catalog_model_context_tokens(&provider.id, Some(model)),
                );
            }
        }
        // Direct mode: client.toml connection.model_context_sizes + models.dev catalog.
        // Snapshot-backed: the header's context figure must describe THIS
        // process's model, not a sibling TUI's.
        let (model, map) = self.current_client_model_and_context_map_snapshot();
        let model = model.unwrap_or_default();
        if let Some(v) = resolve_context_from_map(&map, &model) {
            return Some(v);
        }
        // models.dev catalog by provider id (direct mode provider id from connection).
        if let Some(pid) = self.current_client_direct_provider_id_snapshot() {
            if let Some(v) = Self::catalog_model_context_tokens(&pid, Some(&model)) {
                return Some(v);
            }
        }
        None
    }

    pub(super) fn current_system_prompt_for_metrics(&self) -> Option<String> {
        // Return cached prompt if connection mode and session mode haven't changed.
        // Snapshot-backed: this feeds the header's token ESTIMATE, which must
        // describe THIS process's connection.
        let conn_mode = self.resolved_connection_mode_snapshot();
        let session_mode = self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone());
        if let Some(ref cached) = self.cached_system_prompt_for_metrics {
            if self.cached_system_prompt_connection_mode.as_deref() == Some(&conn_mode)
                && self.cached_system_prompt_session_mode.as_deref() == Some(&session_mode)
            {
                return Some(cached.clone());
            }
        }
        self.current_system_prompt_for_metrics_uncached()
    }

    fn current_system_prompt_for_metrics_uncached(&self) -> Option<String> {
        let connection_mode = self.resolved_connection_mode_snapshot();
        let cwd = std::env::current_dir().ok();
        let profile = Self::current_prompt_profile(connection_mode.as_str());
        let base_prompt = build_system_prompt_with_workspace(&profile, cwd.as_deref());
        let permission_mode = super::session_mode::permission_mode_for(
            self.active_session()
                .map_or("chat".to_string(), |s| s.mode.clone())
                .as_str(),
        );
        let prompt_tools = prompt_tools_from_host_manifest(None);
        Some(format!(
            "{}\n\n{}\n\n{}",
            build_tool_definitions(None, &prompt_tools),
            Agent::permission_mode_system_prompt(&permission_mode),
            base_prompt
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

#[cfg(test)]
mod origin_context_tests {
    use super::model_context_from_catalog;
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

    // Live 2026-10-02: PrimaLabs added by hand listing only MiMo; picking
    // DeepSeek V4 Flash afterwards showed "6.9k/8.2k ctx" for a 1M model.
    #[test]
    fn a_model_the_provider_does_not_list_takes_its_origin_labs_window() {
        let catalog = vec![
            entry("primalabs", &["primalabs-ai/MiMo-V2.6-Pro"], &[]),
            entry("deepseek", &["deepseek-v4-flash"], &[("deepseek-v4-flash", 1_000_000)]),
            entry("xiaomi", &["mimo-v2.6-pro"], &[("mimo-v2.6-pro", 1_048_576)]),
        ];
        assert_eq!(
            model_context_from_catalog(&catalog, "primalabs", "primalabs-ai/DeepSeek-V4-Flash-0731"),
            Some(1_000_000)
        );
        assert_eq!(
            model_context_from_catalog(&catalog, "primalabs", "primalabs-ai/MiMo-V2.6-Pro"),
            Some(1_048_576)
        );
        // Nothing known anywhere: no number invented.
        assert_eq!(model_context_from_catalog(&catalog, "primalabs", "primalabs-ai/Unknown-1"), None);
    }

    #[test]
    fn the_providers_own_size_still_wins() {
        let catalog = vec![
            entry("primalabs", &["primalabs-ai/DeepSeek-V4-Flash-0731"], &[("primalabs-ai/DeepSeek-V4-Flash-0731", 500_000)]),
            entry("deepseek", &["deepseek-v4-flash"], &[("deepseek-v4-flash", 1_000_000)]),
        ];
        assert_eq!(
            model_context_from_catalog(&catalog, "primalabs", "primalabs-ai/DeepSeek-V4-Flash-0731"),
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
    use super::{declared_context_for_with_default, resolve_context_from_map};
    use std::collections::BTreeMap;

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

    #[test]
    fn generic_default_context_is_not_declared() {
        // server reported a context but it is the generic fallback (context_is_default=true)
        // → must NOT count as declared (gate should fire).
        let m = std::collections::BTreeMap::new();
        assert_eq!(
            declared_context_for_with_default(Some(16384), true, &m, "any", None),
            None
        );
        // a real per-model server context (context_is_default=false) DOES count.
        assert_eq!(
            declared_context_for_with_default(Some(1_048_576), false, &m, "any", None),
            Some(1_048_576)
        );
        // user-declared in the map always wins regardless of the default flag.
        let mut m2 = std::collections::BTreeMap::new();
        m2.insert("any".to_string(), 262_144u32);
        assert_eq!(
            declared_context_for_with_default(Some(16384), true, &m2, "any", None),
            Some(262_144)
        );
    }

    #[test]
    fn falls_back_to_catalog_when_server_only_has_generic_default() {
        // Bug: in server mode a provider carrying only the generic default context
        // (context_is_default=true) with no per-model map rendered at the 8k floor,
        // even though the baked catalog knows the real per-model window (e.g.
        // kimi-for-coding/k2p5 -> 262144). The catalog value must be used before None.
        let m = std::collections::BTreeMap::new();
        assert_eq!(
            declared_context_for_with_default(Some(16384), true, &m, "k2p5", Some(262_144)),
            Some(262_144)
        );
        // A real per-model server value still wins over the catalog.
        assert_eq!(
            declared_context_for_with_default(Some(200_000), false, &m, "k2p5", Some(262_144)),
            Some(200_000)
        );
        // No catalog value and only the generic default -> still None (gate fires).
        assert_eq!(
            declared_context_for_with_default(Some(16384), true, &m, "k2p5", None),
            None
        );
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

    // 2026-10-02 (Javiju): the header has no room for every figure that must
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
            r.trigger_tokens
                .map(|t| t == 184_000)
                .unwrap_or(false),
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
