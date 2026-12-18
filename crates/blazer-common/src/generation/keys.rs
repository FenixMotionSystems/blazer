//! Where a generation provider's key comes from.
//!
//! The environment first (`FAL_KEY`, `OPENROUTER_API_KEY`), then the credential
//! store, where an OpenRouter chat provider's key is reused as is. One answer
//! for the tool that runs a generation and the screen that asks for prices
//! before it.

use super::types::GenerationProvider;

/// Where the call that needs the key runs, for the words the missing-key
/// error uses. The TUI has the `/gen key` order; the web chat does not — there
/// it is the server's own environment (or its `server` credential namespace)
/// that must carry the key. `Unknown` names both, for a caller that cannot say
/// (the shared tool code serves the TUI, the web chat and headless runs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySurface {
    Tui,
    Server,
    Unknown,
}

pub fn provider_key(provider: &GenerationProvider) -> Result<String, String> {
    provider_key_on(provider, KeySurface::Unknown)
}

pub fn provider_key_on(
    provider: &GenerationProvider,
    surface: KeySurface,
) -> Result<String, String> {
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
    crate::auth::resolve_provider_api_key(&namespaces, store_id)
        .ok_or_else(|| missing_key_message(provider, env_names[0], store_id, surface))
}

/// The words a missing key earns, for the surface that asked. Pure, so the
/// wording each surface gets is testable without a credential store.
fn missing_key_message(
    provider: &GenerationProvider,
    env_name: &str,
    store_id: &str,
    surface: KeySurface,
) -> String {
    let fix = match surface {
        KeySurface::Tui => format!(
            "run `/gen key {store_id}` in Blazer (a private field: the key is never shown \
             and never reaches the chat), or set the {env_name} environment variable before \
             starting Blazer"
        ),
        KeySurface::Server => format!(
            "set the {env_name} environment variable where the server runs and restart it, or \
             file the key under the `server` namespace of its credential store — the web chat \
             has no `/gen key` order"
        ),
        KeySurface::Unknown => format!(
            "on the TUI, run `/gen key {store_id}` in Blazer (a private field: the key is \
             never shown and never reaches the chat); on the web chat there is no such order — \
             set the {env_name} environment variable where the server runs, or file the key \
             under its `server` namespace"
        ),
    };
    format!(
        "no {} key configured. Tell the person to {fix}. Do not open ~/.blazer/auth.json \
         yourself (it holds every key) and do not ask them to paste a key into the chat.",
        provider.as_str()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tui_is_told_the_order_it_has() {
        let message = missing_key_message(&GenerationProvider::Fal, "FAL_KEY", "fal", KeySurface::Tui);
        assert!(message.contains("`/gen key fal`"), "{message}");
        assert!(!message.contains("web chat"), "{message}");
    }

    #[test]
    fn the_server_is_told_the_order_it_does_not_have() {
        let message = missing_key_message(
            &GenerationProvider::Fal,
            "FAL_KEY",
            "fal",
            KeySurface::Server,
        );
        assert!(message.contains("FAL_KEY"), "{message}");
        assert!(message.contains("server"), "{message}");
        assert!(
            message.contains("no `/gen key` order"),
            "the web chat must not be sent to an order it does not have: {message}"
        );
    }

    #[test]
    fn the_surface_nobody_named_gets_both_words() {
        let message = missing_key_message(
            &GenerationProvider::Fal,
            "FAL_KEY",
            "fal",
            KeySurface::Unknown,
        );
        assert!(message.contains("`/gen key fal`"), "{message}");
        assert!(message.contains("web chat"), "{message}");
        assert!(message.contains("FAL_KEY"), "{message}");
    }
}
