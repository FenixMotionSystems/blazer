//! Where a generation provider's key comes from.
//!
//! The environment first (`FAL_KEY`, `OPENROUTER_API_KEY`), then the credential
//! store, where an OpenRouter chat provider's key is reused as is. One answer
//! for the tool that runs a generation and the screen that asks for prices
//! before it.

use super::types::GenerationProvider;

pub fn provider_key(provider: &GenerationProvider) -> Result<String, String> {
    let (env_names, store_id): (&[&str], &str) = match provider {
        GenerationProvider::Fal => (&["FAL_KEY", "FAL_API_KEY"], "fal"),
        GenerationProvider::OpenRouter => (&["OPENROUTER_API_KEY"], "openrouter"),
        other => return Err(format!("no client for provider «{}»", other.as_str())),
    };
    for name in env_names {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                return Ok(value.trim().to_string());
            }
        }
    }
    let namespaces: Vec<String> = ["tui", "server", "shared"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    crate::auth::resolve_provider_api_key(&namespaces, store_id).ok_or_else(|| {
        format!(
            "no {} key configured. Tell the person to run `/gen key {store_id}` in Blazer (a private \
             field: the key is never shown and never reaches the chat), or to set the {} \
             environment variable before starting Blazer. Do not open ~/.blazer/auth.json \
             yourself (it holds every key) and do not ask them to paste a key into the chat.",
            provider.as_str(),
            env_names[0]
        )
    })
}
