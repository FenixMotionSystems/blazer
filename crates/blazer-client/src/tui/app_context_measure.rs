use super::*;

/// Who counted the system prompt: the provider's own `/tokenize`, or the
/// model's vocabulary from a file. Both are counts, not estimates, and the
/// surface says which one it was — a figure in a measured font must name its
/// authority (lote 116).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptCountSource {
    /// llama.cpp's `/tokenize`: the model itself answering.
    Provider,
    /// The `tokenizer.json` the person pointed at for this model.
    ModelTokenizer,
}

/// Where a figure in `/status` came from, in the order the ladder trusts them:
/// the provider's own report, the model's vocabulary, a correction learned
/// from the times the provider did report, and the plain estimate. The screen
/// prints one of these beside every row: a guess and a count must never look
/// the same (lote 116).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenSource {
    /// The provider reported what was spent (`usage`, or its `/tokenize`).
    Provider,
    /// The model's own vocabulary, from the file the person configured.
    ModelTokenizer,
    /// The estimate, corrected by what this model taught about itself.
    Corrected,
    /// Nobody counted: the estimator, as every install did before this lot.
    Estimated,
}

/// What `spawn_prompt_measure` should ask, decided before any work starts so
/// the decision itself can be tested without a network or a runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PromptCounter {
    /// POST to the provider's `/tokenize`, with its base URL.
    Provider(String),
    /// Count in this process with the model's own vocabulary.
    Vocabulary(std::path::PathBuf),
}

/// What somebody counted for the system prompt — the provider's `/tokenize`,
/// or the model's vocabulary — and which prompt it was counted over.
///
/// On the App and behind an `Arc<Mutex<_>>` because the answer arrives on a
/// task of its own: `/status` opens with whatever is known at that instant and
/// never waits on the network to paint. `corpus_len` is the fingerprint of the
/// prompt the figure belongs to — tools and mode change it, and a figure that
/// outlived its prompt would be a lie printed in the same font as a measured
/// one. `refused` is set when neither the provider nor a file can count, so
/// this session stops asking and the breakdown keeps saying "estimated".
#[derive(Default)]
pub(crate) struct PromptMeasure {
    tokens: Option<u64>,
    source: Option<PromptCountSource>,
    corpus_len: Option<usize>,
    refused: bool,
}

/// The system prompt the last built agent is sending, and the session state it
/// was built under.
///
/// `/status` publishes THIS: the string the model pays for, taken from
/// `Agent::combined_system_prompt()` the instant the agent exists — not the
/// reconstruction `app_context_metrics` assembles, which used to run the pieces
/// in another order, always in text mode and without memory or skills (P8, lote
/// 115). `key` is what makes the prompt a different prompt: language, session
/// mode, connection and the two tool doors. When it no longer matches, the
/// figure goes back to being an estimate rather than describing a prompt nobody
/// is sending.
///
/// `native_tool_tokens` is what the agent's tool schemas cost on the wire when
/// its mode carries them natively (zero in text mode, where they ride inside
/// the prompt above): the header's estimate adds them to the prompt figure,
/// because the real request pays for both and the prompt string alone never
/// showed the schemas (encargo 278).
#[derive(Clone, Debug)]
pub(crate) struct SentSystemPrompt {
    pub text: String,
    pub key: String,
    pub native_tool_tokens: usize,
}

impl App {
    /// Remember the prompt the agent that just finished building will send, and
    /// what its native tool schemas cost beside it.
    pub(super) fn note_sent_system_prompt(&mut self, text: String, native_tool_tokens: usize) {
        let key = self.system_prompt_key();
        self.sent_system_prompt = Some(SentSystemPrompt {
            text,
            key,
            native_tool_tokens,
        });
    }
}

impl App {
    /// The system prompt figure somebody counted, and who, when it was counted
    /// over this exact prompt. `None` = estimate it, as before.
    pub(super) fn measured_prompt_tokens(&self) -> Option<(u64, PromptCountSource)> {
        let Ok(cell) = self.prompt_measure.lock() else {
            return None;
        };
        if cell.corpus_len? == self.current_system_prompt_for_metrics()?.len() {
            Some((cell.tokens?, cell.source?))
        } else {
            None
        }
    }

    /// The counters this session has, in the order the ladder puts them: the
    /// provider's own `/tokenize` when it is on this machine or the local
    /// network (the body is this process's whole prompt, and it must not
    /// travel anywhere it would not have travelled anyway), then the
    /// vocabulary the person pointed at for this model. An empty list is the
    /// estimate.
    ///
    /// Both can be present, and that is the point: a local endpoint that
    /// answers 404 (vLLM, ollama, anything that is not llama.cpp) must fall
    /// through to the file instead of leaving the session estimating.
    pub(super) fn prompt_counters(&self) -> Vec<PromptCounter> {
        let mut counters = Vec::new();
        if let Some(base_url) = self.measure_endpoint() {
            if blazer_common::stream_guard::endpoint_is_local(&base_url) {
                counters.push(PromptCounter::Provider(base_url));
            }
        }
        if let Some(path) = self.model_tokenizer_path_for_active_model() {
            counters.push(PromptCounter::Vocabulary(path));
        }
        counters
    }

    /// The vocabulary configured for the model the turn is sent with, in either
    /// mode: the map is keyed by model id, and the file lives on this machine
    /// whichever side makes the call.
    pub(super) fn model_tokenizer_path_for_active_model(
        &self,
    ) -> Option<std::path::PathBuf> {
        let model = self.active_turn_model_pair().0?;
        self.connection_snapshot.tokenizer_path(&model)
    }

    /// The correction this model taught about itself, from the turns where the
    /// provider did report. `None` is "nobody taught anything": the estimate
    /// stays exactly what it always was.
    pub(super) fn token_factor_for_active_model(&self) -> Option<f64> {
        let model = self.active_turn_model_pair().0?;
        token_factor::factor(&self.token_factor_book_path(), &model)
    }

    /// The book of learned corrections this process reads and writes.
    pub(super) fn token_factor_book_path(&self) -> std::path::PathBuf {
        self.token_factor_book
            .clone()
            .unwrap_or_else(token_factor::path)
    }

    /// Learn from one turn whose real prompt count the provider reported: the
    /// estimate it had for that same request is the other side of the ratio.
    ///
    /// Silent, and called on the turn path: a figure only this process keeps
    /// must never be a reason a turn fails.
    pub(super) fn learn_token_factor(&self, real: u64, estimate: u64) {
        let Some(model) = self.active_turn_model_pair().0 else {
            return;
        };
        token_factor::record(&self.token_factor_book_path(), &model, estimate, real);
    }

    /// Ask for the system prompt's count, off the UI thread.
    ///
    /// `/tokenize` is a llama.cpp extension, so a provider without it answers
    /// 404 and that is remembered, not retried on every `/status`. The
    /// vocabulary is read once per process and then answered from memory.
    pub(super) fn spawn_prompt_measure(&self) {
        let Some(prompt) = self.current_system_prompt_for_metrics() else {
            return;
        };
        let len = prompt.len();
        // Nothing to do and no reason to resolve an endpoint (which reads the
        // config) when this prompt has already been counted, or when this
        // session has nothing to count it with.
        {
            let Ok(cell) = self.prompt_measure.lock() else {
                return;
            };
            if cell.refused || (cell.corpus_len == Some(len) && cell.tokens.is_some()) {
                return;
            }
        }
        let counters = self.prompt_counters();
        if counters.is_empty() {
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
            // Down the ladder until somebody counts: the provider first, the
            // file when the provider cannot.
            for counter in counters {
                let (counted, source) = match counter {
                    PromptCounter::Provider(base_url) => (
                        blazer_common::context_tokens::count_prompt_tokens(&base_url, &prompt)
                            .await,
                        PromptCountSource::Provider,
                    ),
                    PromptCounter::Vocabulary(path) => {
                        let text = prompt.clone();
                        // Parsing a 7-20 MB vocabulary is a second of CPU: off
                        // the async workers, on the blocking pool.
                        let counted =
                            tokio::task::spawn_blocking(move || model_tokenizer::count(&path, &text))
                                .await
                                .map_err(|error| error.to_string())
                                .and_then(|counted| counted);
                        (counted, PromptCountSource::ModelTokenizer)
                    }
                };
                let Ok(tokens) = counted else {
                    continue;
                };
                if tokens == 0 {
                    continue;
                }
                let Ok(mut cell) = cell.lock() else {
                    return;
                };
                cell.tokens = Some(tokens);
                cell.source = Some(source);
                cell.corpus_len = Some(len);
                return;
            }
            // Nobody counted: remember it, so `/status` does not ask again for
            // the life of the process.
            if let Ok(mut cell) = cell.lock() {
                cell.refused = true;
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

    fn publish(app: &App, tokens: u64, corpus_len: usize, source: PromptCountSource) {
        let mut cell = app.prompt_measure.lock().unwrap();
        cell.tokens = Some(tokens);
        cell.source = Some(source);
        cell.corpus_len = Some(corpus_len);
    }

    // P8: `/status` published a reconstruction — the tool block, then the mode,
    // then the base, always in text mode — so the "system" figure belonged to a
    // prompt nobody sent. The row is the prompt the last built agent hands the
    // model, and that is what this pins.
    #[test]
    fn the_system_row_is_the_prompt_the_last_agent_sent() {
        let mut app = app_in_server_mode("http://192.168.1.20:8081");
        let reconstruction = app
            .current_system_prompt_for_metrics()
            .expect("a prompt to rebuild");

        // What an agent really sends: the base first, memory and skills before
        // the tools, and native calls carry no tool list at all.
        let sent = format!(
            "{} — la memoria del proyecto viaja antes de las herramientas",
            reconstruction
        );
        app.note_sent_system_prompt(sent.clone(), 0);

        assert_eq!(
            app.current_system_prompt_for_metrics().as_deref(),
            Some(sent.as_str()),
            "the row must be the prompt the agent sends, not a rebuild of it"
        );
        assert_eq!(
            app.build_status_report().system_tokens,
            blazer_core::estimate_tokens(&sent) as u64
        );
    }

    // The captured prompt is saved with the state it was built under: after a
    // `/lang`, a mode change or a flip of the session's tool doors, it
    // describes a prompt nobody is sending and the row goes back to the
    // estimate.
    #[test]
    fn a_prompt_from_another_session_state_is_not_published() {
        let mut app = app_in_server_mode("http://192.168.1.20:8081");
        // A prompt of its own, so "the same one came back" cannot be an
        // accident of two reconstructions looking alike.
        let sent = format!(
            "{} — enviado por el agente",
            app.current_system_prompt_for_metrics()
                .expect("a prompt to rebuild")
        );
        app.note_sent_system_prompt(sent.clone(), 0);
        assert_eq!(
            app.current_system_prompt_for_metrics().as_deref(),
            Some(sent.as_str())
        );

        app.lang = "en-US".parse().expect("a language");

        assert_ne!(
            app.current_system_prompt_for_metrics().as_deref(),
            Some(sent.as_str()),
            "a prompt built in the other language is not the one being sent"
        );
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

        assert!(app.build_status_report().system_source == TokenSource::Estimated);
        let estimate = app.build_status_report().system_tokens;

        publish(&app, 29_412, len, PromptCountSource::Provider);
        let report = app.build_status_report();
        assert_eq!(
            report.system_source,
            TokenSource::Provider,
            "the row names who counted it"
        );
        assert_eq!(report.system_tokens, 29_412);
        assert_ne!(estimate, 29_412, "the estimate was the wrong figure");
        // The parts still add up to the total they are printed next to.
        assert_eq!(
            report.system_tokens + report.tool_tokens + report.conversation_tokens,
            report.used
        );
    }

    // The model's own vocabulary answers where the provider does not: same
    // authority as a count, and a different name on the row.
    #[test]
    fn the_models_vocabulary_names_itself_as_the_source() {
        let app = app_in_server_mode("https://api.example.com/v1");
        let len = app
            .current_system_prompt_for_metrics()
            .expect("a prompt to count")
            .len();

        publish(&app, 11_800, len, PromptCountSource::ModelTokenizer);
        let report = app.build_status_report();
        assert_eq!(
            report.system_source,
            TokenSource::ModelTokenizer
        );
        assert_eq!(report.system_tokens, 11_800);
    }

    // Tools and the permission mode change the prompt. A count that outlived
    // its prompt is not published: the row goes back to saying "estimated"
    // until somebody counts the new one.
    #[test]
    fn a_count_from_a_prompt_that_changed_is_not_published() {
        let app = app_in_server_mode("http://192.168.1.20:8081");
        let len = app
            .current_system_prompt_for_metrics()
            .expect("a prompt to count")
            .len();

        publish(&app, 29_412, len + 1, PromptCountSource::Provider);

        let report = app.build_status_report();
        assert_eq!(report.system_source, TokenSource::Estimated);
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

    // The ladder: a provider on this machine answers first because it is the
    // model itself; a provider across the internet is not asked at all (the
    // prompt is this process's whole text), and then the configured vocabulary
    // counts instead.
    #[test]
    fn the_provider_answers_first_and_the_file_answers_when_it_is_far_away() {
        let local = app_in_server_mode("http://127.0.0.1:8081");
        assert!(matches!(
            local.prompt_counters().as_slice(),
            [PromptCounter::Provider(_)]
        ));

        let far = app_in_server_mode("https://api.example.com/v1");
        assert!(
            far.prompt_counters().is_empty(),
            "nothing local and no file configured: the estimate"
        );

        let mut with_file = app_in_server_mode("https://api.example.com/v1");
        with_file.connection_snapshot.model_tokenizers.insert(
            "inkling-2-mini".into(),
            "/models/inkling/tokenizer.json".into(),
        );
        assert_eq!(
            with_file.prompt_counters(),
            vec![PromptCounter::Vocabulary(std::path::PathBuf::from(
                "/models/inkling/tokenizer.json"
            ))]
        );

        // Both: the provider answers first, the file is there when it cannot.
        let mut both = app_in_server_mode("http://127.0.0.1:8081");
        both.connection_snapshot.model_tokenizers.insert(
            "inkling-2-mini".into(),
            "/models/inkling/tokenizer.json".into(),
        );
        assert!(matches!(
            both.prompt_counters().as_slice(),
            [PromptCounter::Provider(_), PromptCounter::Vocabulary(_)]
        ));
    }

    // A vocabulary belongs to the model it was written for. Configuring one
    // for another model must not make this one count with it.
    #[test]
    fn a_vocabulary_for_another_model_is_not_used() {
        let mut app = app_in_server_mode("https://api.example.com/v1");
        app.connection_snapshot.model_tokenizers.insert(
            "some-other-model".into(),
            "/models/other/tokenizer.json".into(),
        );
        assert_eq!(app.model_tokenizer_path_for_active_model(), None);
        assert!(app.prompt_counters().is_empty());
    }
}
