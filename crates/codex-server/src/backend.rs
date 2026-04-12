use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use codex_common::llm::{create_provider, fetch_openai_compat_models, LlmProvider};
use codex_common::{remove_provider_credential, resolve_provider_api_key, store_provider_api_key};

use crate::config::{Config, LlmConfig, ProviderSource};

#[derive(Clone)]
pub struct BackendProviderHandle {
    pub id: String,
    pub config: LlmConfig,
    pub client: Arc<dyn LlmProvider>,
}

#[derive(Clone)]
struct RuntimeProvider {
    config: LlmConfig,
    client: Arc<dyn LlmProvider>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendProviderView {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub source: ProviderSource,
    pub base_url: String,
    pub active_model: Option<String>,
    pub models: Vec<String>,
    pub context_size: u32,
    pub vision_supported: bool,
    pub api_key_configured: bool,
    pub api_key_env: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendStateView {
    pub active_provider_id: String,
    pub active_provider_label: String,
    pub active_model: Option<String>,
    pub allow_outbound_api: bool,
    pub providers: Vec<BackendProviderView>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectBackendRequest {
    pub provider_id: String,
    #[serde(default)]
    pub model_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshModelsRequest {
    pub provider_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateBackendRequest {
    pub provider_id: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
}

pub struct BackendManager {
    providers: RwLock<BTreeMap<String, RuntimeProvider>>,
    active_provider_id: RwLock<String>,
    allow_outbound_api: bool,
    auth_namespaces: Vec<String>,
    auth_primary_namespace: String,
}

impl BackendManager {
    pub fn new(config: &Config) -> Result<Self> {
        let mut providers = BTreeMap::new();
        let auth_namespaces = config.auth_namespaces();
        let auth_primary_namespace = config
            .backend
            .auth_namespace
            .clone()
            .unwrap_or_else(|| "server".into());
        for (id, llm_config) in config.normalized_provider_configs() {
            providers.insert(
                id.clone(),
                Self::build_runtime_provider(&id, llm_config, &auth_namespaces)?,
            );
        }

        if providers.is_empty() {
            return Err(anyhow!("no backend providers configured"));
        }

        Ok(Self {
            providers: RwLock::new(providers),
            active_provider_id: RwLock::new(config.active_provider_id()),
            allow_outbound_api: config.backend.allow_outbound_api,
            auth_namespaces,
            auth_primary_namespace,
        })
    }

    fn build_runtime_provider(
        provider_id: &str,
        mut config: LlmConfig,
        auth_namespaces: &[String],
    ) -> Result<RuntimeProvider> {
        if config.resolved_api_key().is_none() {
            if let Some(key) = resolve_provider_api_key(auth_namespaces, provider_id) {
                config.api_key = Some(key);
            }
        }
        let client = create_provider(config.to_provider_config());
        Ok(RuntimeProvider { config, client })
    }

    pub async fn active_provider_handle(&self) -> Result<BackendProviderHandle> {
        let active_id = self.active_provider_id.read().await.clone();
        let providers = self.providers.read().await;
        let provider = providers
            .get(&active_id)
            .ok_or_else(|| anyhow!("active provider '{}' not found", active_id))?;

        Ok(BackendProviderHandle {
            id: active_id,
            config: provider.config.clone(),
            client: Arc::clone(&provider.client),
        })
    }

    pub async fn snapshot(&self) -> Result<BackendStateView> {
        let active_id = self.active_provider_id.read().await.clone();
        let providers = self.providers.read().await;

        let active = providers
            .get(&active_id)
            .ok_or_else(|| anyhow!("active provider '{}' not found", active_id))?;

        let views = providers
            .iter()
            .map(|(id, runtime)| BackendProviderView {
                id: id.clone(),
                label: runtime.config.display_name(id),
                provider: runtime.config.provider.clone(),
                source: runtime.config.source.clone(),
                base_url: runtime.config.base_url.clone(),
                active_model: runtime.config.model_name.clone(),
                models: runtime.config.advertised_models(),
                context_size: runtime.config.context_size,
                vision_supported: runtime.config.vision_supported,
                api_key_configured: runtime.config.resolved_api_key().is_some(),
                api_key_env: runtime.config.api_key_env.clone(),
            })
            .collect();

        Ok(BackendStateView {
            active_provider_id: active_id.clone(),
            active_provider_label: active.config.display_name(&active_id),
            active_model: active.config.model_name.clone(),
            allow_outbound_api: self.allow_outbound_api,
            providers: views,
        })
    }

    pub async fn select_backend(&self, request: SelectBackendRequest) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        if provider_id.is_empty() {
            return Err(anyhow!("provider_id cannot be empty"));
        }

        {
            let mut providers = self.providers.write().await;
            let runtime = providers
                .get_mut(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?;

            if let Some(model_name) = request
                .model_name
                .clone()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
            {
                runtime.config.model_name = Some(model_name.clone());
                let mut models = runtime.config.models.clone();
                if !models.iter().any(|value| value == &model_name) {
                    models.insert(0, model_name);
                }
                runtime.config.models = dedupe_models(models);
                runtime.client = create_provider(runtime.config.to_provider_config());
            }
        }

        *self.active_provider_id.write().await = provider_id;
        self.snapshot().await
    }

    pub async fn refresh_models(&self, request: RefreshModelsRequest) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        if provider_id.is_empty() {
            return Err(anyhow!("provider_id cannot be empty"));
        }

        let provider_config = {
            let providers = self.providers.read().await;
            providers
                .get(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?
                .config
                .clone()
        };

        let fetched_models =
            fetch_openai_compat_models(&provider_config.to_provider_config()).await?;

        {
            let mut providers = self.providers.write().await;
            let runtime = providers
                .get_mut(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?;

            runtime.config.models = dedupe_models(fetched_models);
        }

        self.snapshot().await
    }

    pub async fn update_backend(&self, request: UpdateBackendRequest) -> Result<BackendStateView> {
        let provider_id = request.provider_id.trim().to_string();
        if provider_id.is_empty() {
            return Err(anyhow!("provider_id cannot be empty"));
        }

        {
            let mut providers = self.providers.write().await;
            let runtime = providers
                .get_mut(&provider_id)
                .ok_or_else(|| anyhow!("provider '{}' is not configured", provider_id))?;

            if let Some(provider) = request
                .provider
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                runtime.config.provider = provider.to_string();
            }

            if let Some(base_url) = request
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                runtime.config.base_url = base_url.trim_end_matches('/').to_string();
            }

            if let Some(model_name) = request.model_name.as_deref().map(str::trim) {
                if !model_name.is_empty() {
                    runtime.config.model_name = Some(model_name.to_string());
                    let mut models = runtime.config.models.clone();
                    if !models.iter().any(|value| value == model_name) {
                        models.insert(0, model_name.to_string());
                    }
                    runtime.config.models = dedupe_models(models);
                }
            }

            if let Some(api_key) = request.api_key {
                let trimmed = api_key.trim().to_string();
                if trimmed.is_empty() {
                    let _ = remove_provider_credential(&self.auth_primary_namespace, &provider_id);
                } else {
                    let _ = store_provider_api_key(
                        &self.auth_primary_namespace,
                        &provider_id,
                        &trimmed,
                    );
                }
                runtime.config.api_key = (!trimmed.is_empty()).then_some(trimmed);
                if runtime.config.api_key.is_some() {
                    runtime.config.api_key_env = None;
                }
            }

            if let Some(api_key_env) = request.api_key_env {
                let trimmed = api_key_env.trim().to_string();
                runtime.config.api_key_env = (!trimmed.is_empty()).then_some(trimmed);
                if runtime.config.api_key_env.is_some() {
                    runtime.config.api_key = None;
                } else if let Some(key) =
                    resolve_provider_api_key(&self.auth_namespaces, &provider_id)
                {
                    runtime.config.api_key = Some(key);
                }
            }

            if runtime.config.resolved_api_key().is_none() {
                if let Some(key) = resolve_provider_api_key(&self.auth_namespaces, &provider_id) {
                    runtime.config.api_key = Some(key);
                }
            }

            runtime.client = create_provider(runtime.config.to_provider_config());
        }

        *self.active_provider_id.write().await = provider_id;
        self.snapshot().await
    }

    pub fn allow_outbound_api(&self) -> bool {
        self.allow_outbound_api
    }
}

fn dedupe_models(models: Vec<String>) -> Vec<String> {
    let mut seen = BTreeMap::new();
    let mut unique = Vec::new();
    for model in models {
        let key = model.trim().to_string();
        if key.is_empty() || seen.contains_key(&key) {
            continue;
        }
        seen.insert(key.clone(), ());
        unique.push(key);
    }
    unique
}
