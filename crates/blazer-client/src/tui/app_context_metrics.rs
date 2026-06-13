use super::*;

use super::config_paths::find_server_config_path;
use super::text_utils::compact_token_count;
use blazer_common::{
    build_system_prompt_with_workspace, expand_env_placeholders, load_dotenv_for_path,
};
use blazer_common::llm::load_direct_provider_catalog;
use blazer_core::{
    build_tool_definitions, compute_context_window_metrics, estimate_context_window_tokens,
    latest_assistant_token_usage, prompt_tools_from_host_manifest, Agent, PermissionMode,
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
};

impl App {
    pub(super) fn active_model_provider_label(&self) -> String {
        match Self::resolved_connection_mode().as_str() {
            "server" => {
                if let Some(state) = &self.server_backend_state {
                    state.active_model.clone().unwrap_or_else(|| "—".into())
                } else {
                    "sincronizando...".into()
                }
            }
            "offline" => "offline".into(),
            _ => Self::llm_from_env()
                .map(|cfg| cfg.model)
                .unwrap_or_else(|_| "sin modelo".into()),
        }
    }

    pub(super) fn context_usage_text(&self) -> String {
        // Invalidate cache when token counts change (new LLM response arrived).
        let hash = self.last_input_tokens
            .wrapping_mul(31)
            .wrapping_add(self.last_output_tokens)
            .wrapping_add(self.last_response_tokens_used as u64);
        if let Some(ref cached) = self.cached_context_usage_text {
            if self.cached_context_usage_hash == hash {
                return cached.clone();
            }
        }
        // Caller needs &mut self to store cache — but context_usage_text takes &self.
        // We'll compute and return; the mutable caller (render_top_bar path) stores it.
        self.compute_context_usage_text_inner(hash)
    }

    fn compute_context_usage_text_inner(&self, hash: u64) -> String {
        let max_ctx = self.resolved_max_context_tokens();

        // Use real API token counts when available (like OpenCode).
        // last_input_tokens = prompt tokens of the last LLM call = real context in use.
        if self.last_input_tokens > 0 {
            let pct = ((self.last_input_tokens as f64 / max_ctx as f64) * 100.0).round() as usize;
            let pct = pct.min(999);
            return format!(
                "{}/{} · {}% · in {} out {}",
                compact_token_count(self.last_input_tokens),
                compact_token_count(max_ctx as u64),
                pct,
                compact_token_count(self.last_input_tokens),
                compact_token_count(self.last_output_tokens),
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
            Some(self.last_response_tokens_used),
        );
        let pct = metrics.auto_compact_percent_of_threshold.min(999);
        format!(
            "{}/{} ctx est · {}%",
            compact_token_count(metrics.estimated_context_tokens as u64),
            compact_token_count(metrics.max_context_tokens as u64),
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
        let max_ctx = self.resolved_max_context_tokens_uncached();
        self.cached_max_context_tokens = Some(max_ctx);

        // Cache session entries (avoids disk I/O + message conversion per frame).
        let entries = self.session_entries_for_current_context_uncached();
        let msg_count = self.active_session().map_or(0, |s| s.messages.len());
        self.cached_session_entries_msg_count = msg_count;
        self.cached_session_entries = Some(entries);

        // Cache system prompt (avoids rebuilding tool defs + permission prompt per frame).
        let conn_mode = Self::resolved_connection_mode();
        let session_mode = self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone());
        if let Some(prompt) = self.current_system_prompt_for_metrics_uncached() {
            self.cached_system_prompt_connection_mode = Some(conn_mode);
            self.cached_system_prompt_session_mode = Some(session_mode);
            self.cached_system_prompt_for_metrics = Some(prompt);
        }

        // Cache context usage text.
        let hash = self.last_input_tokens
            .wrapping_mul(31)
            .wrapping_add(self.last_output_tokens)
            .wrapping_add(self.last_response_tokens_used as u64);
        self.cached_context_usage_hash = hash;
        self.cached_context_usage_text = Some(self.compute_context_usage_text_inner(hash));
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
        let entry = load_direct_provider_catalog(cwd.as_deref())
            .into_iter()
            .find(|entry| entry.id == provider_id)?;
        if let Some(size) = entry
            .model_context_sizes
            .get(model)
            .copied()
            .filter(|value| *value > 0)
        {
            return Some(size as usize);
        }
        // Suffix-insensitive match (e.g. "vendor/mimo-v2.5" vs "mimo-v2.5").
        entry.model_context_sizes.iter().find_map(|(known, size)| {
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

    fn resolved_max_context_tokens_uncached(&self) -> usize {
        if let Ok(value) = std::env::var("CODEX_MAX_CONTEXT_TOKENS") {
            if let Ok(parsed) = value.trim().parse::<usize>() {
                if parsed > 0 {
                    return parsed;
                }
            }
        }

        if let Some(configured) = Self::current_client_workspace_max_context_tokens() {
            return configured;
        }

        if let Some(state) = &self.server_backend_state {
            if let Some(provider) = state
                .providers
                .iter()
                .find(|provider| provider.id == state.active_provider_id)
            {
                // Prefer the enriched per-model catalog context (e.g. mimo's 1M)
                // over the provider's coarse flat context_size (which can be a
                // stale/rounded 262k). Env and workspace overrides above still win.
                let active_model = provider
                    .active_model
                    .as_deref()
                    .or(state.active_model.as_deref());
                if let Some(size) =
                    Self::catalog_model_context_tokens(&provider.id, active_model)
                {
                    return size;
                }
                if let Some(size) = provider.context_size.filter(|value| *value > 0) {
                    return size as usize;
                }
            }
        }

        if let Some(path) = find_server_config_path() {
            load_dotenv_for_path(path.parent());
            if let Ok(content) = std::fs::read_to_string(path) {
                if let Ok(config) = toml::from_str::<CodexServerToml>(&content) {
                    let requested_active = config
                        .backend
                        .as_ref()
                        .and_then(|backend| backend.active_provider.as_deref())
                        .map(expand_env_placeholders);
                    if let Some(providers) = config.providers {
                        if let Some(active_id) = requested_active
                            .filter(|id| providers.contains_key(id))
                            .or_else(|| providers.get("default").map(|_| "default".to_string()))
                            .or_else(|| providers.keys().next().cloned())
                        {
                            if let Some(provider) = providers.get(&active_id) {
                                let active_model = provider
                                    .model_name
                                    .as_ref()
                                    .or(provider.model.as_ref())
                                    .map(|value| expand_env_placeholders(value))
                                    .map(|value| value.trim().to_string())
                                    .filter(|value| !value.is_empty());
                                if let Some(size) = active_model
                                    .as_deref()
                                    .and_then(|model| {
                                        provider.model_context_sizes.get(model).copied().or_else(
                                            || {
                                                provider.model_context_sizes.iter().find_map(
                                                    |(known_model, size)| {
                                                        known_model
                                                            .rsplit_once('/')
                                                            .map(|(_, suffix)| suffix == model)
                                                            .or_else(|| {
                                                                model.rsplit_once('/').map(
                                                                    |(_, suffix)| {
                                                                        suffix
                                                                            == known_model.as_str()
                                                                    },
                                                                )
                                                            })
                                                            .filter(|matches| *matches)
                                                            .map(|_| *size)
                                                    },
                                                )
                                            },
                                        )
                                    })
                                    .filter(|value| *value > 0)
                                {
                                    return size as usize;
                                }
                                if let Some(size) = provider.context_size.filter(|value| *value > 0)
                                {
                                    return size as usize;
                                }

                                let url = provider.base_url.as_deref().unwrap_or("").to_lowercase();
                                let provider_kind =
                                    provider.provider.as_deref().unwrap_or("").to_lowercase();
                                if url.contains("anthropic")
                                    || url.contains("minimax")
                                    || provider_kind.contains("anthropic")
                                    || provider_kind.contains("minimax")
                                {
                                    return 200_000;
                                }
                            }
                        }
                    } else if let Some(llm) = config.llm {
                        let active_model = llm
                            .model_name
                            .as_ref()
                            .or(llm.model.as_ref())
                            .map(|value| expand_env_placeholders(value))
                            .map(|value| value.trim().to_string())
                            .filter(|value| !value.is_empty());
                        if let Some(size) = active_model
                            .as_deref()
                            .and_then(|model| {
                                llm.model_context_sizes.get(model).copied().or_else(|| {
                                    llm.model_context_sizes.iter().find_map(
                                        |(known_model, size)| {
                                            known_model
                                                .rsplit_once('/')
                                                .map(|(_, suffix)| suffix == model)
                                                .or_else(|| {
                                                    model.rsplit_once('/').map(|(_, suffix)| {
                                                        suffix == known_model.as_str()
                                                    })
                                                })
                                                .filter(|matches| *matches)
                                                .map(|_| *size)
                                        },
                                    )
                                })
                            })
                            .filter(|value| *value > 0)
                        {
                            return size as usize;
                        }
                        if let Some(size) = llm.context_size.filter(|value| *value > 0) {
                            return size as usize;
                        }
                    }
                }
            }
        }

        DEFAULT_MAX_CONTEXT_TOKENS
    }

    pub(super) fn estimated_context_tokens(&self, next_user_input: Option<&str>) -> usize {
        let system_prompt = self.current_system_prompt_for_metrics();
        estimate_context_window_tokens(
            &self.session_entries_for_current_context(),
            next_user_input,
            system_prompt.as_deref(),
        )
    }

    pub(super) fn current_system_prompt_for_metrics(&self) -> Option<String> {
        // Return cached prompt if connection mode and session mode haven't changed.
        let conn_mode = Self::resolved_connection_mode();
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
        let connection_mode = Self::resolved_connection_mode();
        let cwd = std::env::current_dir().ok();
        let profile = Self::current_prompt_profile(connection_mode.as_str());
        let base_prompt = build_system_prompt_with_workspace(&profile, cwd.as_deref());
        let permission_mode = match self
            .active_session()
            .map_or("chat".to_string(), |s| s.mode.clone())
            .as_str()
        {
            "auto" => PermissionMode::BypassPermissions,
            "plan" => PermissionMode::Plan,
            "edit" => PermissionMode::AcceptEdits,
            "ask" => PermissionMode::Ask,
            "chat" | "question" => PermissionMode::Default,
            _ => PermissionMode::Default,
        };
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
mod context_resolution_tests {
    use std::collections::BTreeMap;
    use super::resolve_context_from_map;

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
}
