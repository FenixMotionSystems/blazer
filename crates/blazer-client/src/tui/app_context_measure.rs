use super::*;

/// What the provider's own tokenizer said about the system prompt, and which
/// prompt it said it about.
///
/// On the App and behind an `Arc<Mutex<_>>` because the answer arrives on a
/// task of its own: `/status` opens with whatever is known at that instant and
/// never waits on the network to paint. `corpus_len` is the fingerprint of the
/// prompt the figure belongs to — tools and mode change it, and a figure that
/// outlived its prompt would be a lie printed in the same font as a measured
/// one. `refused` is set when the provider has no tokenizer endpoint, so this
/// session stops asking and the breakdown keeps saying "estimated".
#[derive(Default)]
pub(crate) struct PromptMeasure {
    tokens: Option<u64>,
    corpus_len: Option<usize>,
    refused: bool,
}

impl App {
    /// The system prompt figure the provider itself counted, when it counted
    /// this exact prompt. `None` = estimate it, as before.
    pub(super) fn measured_prompt_tokens(&self) -> Option<u64> {
        let Ok(cell) = self.prompt_measure.lock() else {
            return None;
        };
        if cell.corpus_len? == self.current_system_prompt_for_metrics()?.len() {
            cell.tokens
        } else {
            None
        }
    }

    /// Ask the provider to count the system prompt, off the UI thread.
    ///
    /// Only for an endpoint on this machine or the local network: the body is
    /// this process's whole prompt, and it must not travel anywhere it would
    /// not have travelled anyway. `/tokenize` is a llama.cpp extension, so a
    /// provider without it answers 404 and that is remembered, not retried on
    /// every `/status`.
    pub(super) fn spawn_prompt_measure(&self) {
        let Some(prompt) = self.current_system_prompt_for_metrics() else {
            return;
        };
        let len = prompt.len();
        // Nothing to do and no reason to resolve an endpoint (which reads the
        // config) when this prompt has already been counted, or when this
        // session's provider has no tokenizer to count it with.
        {
            let Ok(cell) = self.prompt_measure.lock() else {
                return;
            };
            if cell.refused || (cell.corpus_len == Some(len) && cell.tokens.is_some()) {
                return;
            }
        }
        let Some(base_url) = self.measure_endpoint() else {
            return;
        };
        if !blazer_common::stream_guard::endpoint_is_local(&base_url) {
            return;
        }
        // `Handle::current()` PANICS outside a runtime, and `/status` is also
        // opened from sync tests and from the title pass. No runtime, no
        // measurement: the breakdown keeps estimating, which is the old
        // behaviour and never a wrong figure.
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cell = self.prompt_measure.clone();
        handle.spawn(async move {
            let counted = blazer_common::context_tokens::count_prompt_tokens(&base_url, &prompt).await;
            let Ok(mut cell) = cell.lock() else {
                return;
            };
            match counted {
                Ok(tokens) if tokens > 0 => {
                    cell.tokens = Some(tokens);
                    cell.corpus_len = Some(len);
                }
                _ => cell.refused = true,
            }
        });
    }

    /// The base URL of the provider the session is talking to, in either mode:
    /// `client.toml`'s `[connection]` in direct, the server's own provider in
    /// server mode (the same one `session_server_provider_id` resolves).
    fn measure_endpoint(&self) -> Option<String> {
        if self.resolved_connection_mode_snapshot() == "server" {
            let id = self.session_server_provider_id();
            let state = self.server_backend_state.as_ref()?;
            return state
                .providers
                .iter()
                .find(|provider| provider.id == id)
                .map(|provider| provider.base_url.clone())
                .filter(|base_url| !base_url.trim().is_empty());
        }
        self.active_provider_config_snapshot()
            .ok()
            .map(|config| config.base_url)
            .filter(|base_url| !base_url.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_in_server_mode(base_url: &str) -> App {
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local model",
                "activeModel": "inkling-2-mini",
                "providers": [{
                    "id": "local",
                    "label": "Local model",
                    "provider": "openai_compat",
                    "baseUrl": base_url,
                    "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"],
                }]
            }))
            .unwrap(),
        );
        app
    }

    fn publish(app: &App, tokens: u64, corpus_len: usize) {
        let mut cell = app.prompt_measure.lock().unwrap();
        cell.tokens = Some(tokens);
        cell.corpus_len = Some(corpus_len);
    }

    // Live, 2026-11-30: a fresh session read `29.4k` from the provider and
    // `17.2k` from the estimate of the same system prompt. When the provider
    // itself counted the prompt, that is the figure the row must publish —
    // and the row must say it was counted.
    #[test]
    fn the_counted_prompt_replaces_the_estimate_and_says_so() {
        let app = app_in_server_mode("http://192.168.1.20:8081");
        let len = app
            .current_system_prompt_for_metrics()
            .expect("a prompt to count")
            .len();

        assert!(!app.build_status_report().system_measured);
        let estimate = app.build_status_report().system_tokens;

        publish(&app, 29_412, len);
        let report = app.build_status_report();
        assert!(report.system_measured);
        assert_eq!(report.system_tokens, 29_412);
        assert_ne!(estimate, 29_412, "the estimate was the wrong figure");
        // The parts still add up to the total they are printed next to.
        assert_eq!(
            report.system_tokens + report.tool_tokens + report.conversation_tokens,
            report.used
        );
    }

    // Tools and the permission mode change the prompt. A count that outlived
    // its prompt is not published: the row goes back to saying "estimated"
    // until the provider counts the new one.
    #[test]
    fn a_count_from_a_prompt_that_changed_is_not_published() {
        let app = app_in_server_mode("http://192.168.1.20:8081");
        let len = app
            .current_system_prompt_for_metrics()
            .expect("a prompt to count")
            .len();

        publish(&app, 29_412, len + 1);

        let report = app.build_status_report();
        assert!(!report.system_measured);
        assert_ne!(report.system_tokens, 29_412);
    }

    // The provider in server mode belongs to the server: the endpoint to ask
    // is that provider's, not whatever `[connection]` holds for direct mode.
    #[test]
    fn the_endpoint_asked_is_the_sessions_provider() {
        let app = app_in_server_mode("http://192.168.1.20:8081");
        assert_eq!(
            app.measure_endpoint().as_deref(),
            Some("http://192.168.1.20:8081")
        );
    }
}
