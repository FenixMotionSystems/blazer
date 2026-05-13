use super::*;

use super::text_utils::compact_token_count;
use super::config_paths::find_server_config_path;
use codex_common::{build_system_prompt_with_workspace, expand_env_placeholders, load_dotenv_for_path};
use codex_core::{
    compute_context_window_metrics, estimate_context_window_tokens,
    latest_assistant_token_usage, prompt_tools_from_host_manifest,
    build_tool_definitions, Agent, PermissionMode,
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
        let entries = self.session_entries_for_current_context();
        let system_prompt = self.current_system_prompt_for_metrics();
        let metrics = compute_context_window_metrics(
            &entries,
            self.resolved_max_context_tokens(),
            None,
            system_prompt.as_deref(),
            DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            Some(self.last_response_tokens_used),
        );
        let latest_usage = latest_assistant_token_usage(&entries);
        let pct = metrics.auto_compact_percent_of_threshold.min(999);
        if let (Some(last_in), Some(last_out)) = (latest_usage.input, latest_usage.output) {
            format!(
                "{}/{} ctx est · {}% · in {} · out {}",
                compact_token_count(metrics.estimated_context_tokens as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
                compact_token_count(last_in),
                compact_token_count(last_out),
            )
        } else if let Some(last_tok) = metrics.last_response_tokens_used.filter(|&t| t > 0) {
            format!(
                "{}/{} ctx est · {}% · +{}",
                compact_token_count(metrics.estimated_context_tokens as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
                compact_token_count(last_tok as u64),
            )
        } else {
            format!(
                "{}/{} ctx est · {}%",
                compact_token_count(metrics.estimated_context_tokens as u64),
                compact_token_count(metrics.max_context_tokens as u64),
                pct,
            )
        }
    }

    pub(super) fn context_meter_text(&self) -> String {
        let model = self.active_model_provider_label();
        let ctx = self.context_usage_text();
        format!("{model} · {ctx}")
    }

    pub(super) fn resolved_max_context_tokens(&self) -> usize {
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
