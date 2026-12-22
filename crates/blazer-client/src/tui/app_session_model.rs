use super::*;

impl App {
    /// The model/provider pair recorded on the focused session. `(None, None)`
    /// means the session predates the pair (or never had one picked).
    pub(super) fn session_model_pair(&self) -> (Option<String>, Option<String>) {
        match self.active_session_id.as_deref() {
            Some(key) => self.session_model_pair_for(key),
            None => (None, None),
        }
    }

    /// The pair recorded on ONE session, focused or not: a naming attempt can
    /// now fire for a session whose turn ended in the background, and it must
    /// name that session's pair, not whichever session is in front (lote 261).
    pub(super) fn session_model_pair_for(&self, key: &str) -> (Option<String>, Option<String>) {
        let Some(session) = self.sessions.get(key) else {
            return (None, None);
        };
        (
            session
                .model
                .clone()
                .filter(|value| !value.trim().is_empty()),
            session
                .provider_id
                .clone()
                .filter(|value| !value.trim().is_empty()),
        )
    }

    /// The server provider this session talks to: its own when it picked one,
    /// else the server's default. Per-model settings (`/context`,
    /// `/maxoutput`) belong to that provider; writing them under the server's
    /// default put a `local` model's window on OpenCode (live, 2026-11-27).
    pub(super) fn session_server_provider_id(&self) -> String {
        let (_, provider) = self.session_model_pair();
        provider
            .or_else(|| {
                self.server_backend_state
                    .as_ref()
                    .map(|state| state.active_provider_id.clone())
            })
            .unwrap_or_default()
    }

    /// The provider the turn's agent is told it is on: the ledger line it
    /// would write and the `provider` of every assistant row in the transcript.
    ///
    /// In server mode it is the session's own, because that is the pair the
    /// turn actually sends. Reading the server's active provider here is how
    /// every answer of a ChatGPT session ended up saved as
    /// `"provider":"local"` (03-12), which then told the next resume that the
    /// session belonged to a model that does not serve it.
    ///
    /// Direct mode answers the same way for the same reason: `/provider` there
    /// is a property of the conversation (`set_direct_session_provider`), so a
    /// session on ChatGPT with `[connection]` on DeepSeek signed its rows and
    /// its ledger line with `deepseek`. The global provider is only what a
    /// session with none of its own inherits.
    pub(super) fn turn_provider_id(&self) -> Option<String> {
        // The session's own provider, and only that. The server's active
        // provider (or `[connection]` in direct mode) says where the app would
        // go, not where this conversation's turns are sent: writing it here is
        // how ChatGPT answers ended up saved as `local`. A pair with no
        // provider has none to name, and the TUI asks for one at the first
        // send instead of borrowing it.
        self.session_model_pair()
            .1
            .filter(|id| !id.trim().is_empty())
    }

    /// The pair a session born without one inherits: this installation's
    /// default. `client.toml` in direct mode, the server's current state in
    /// server mode.
    pub(super) fn default_session_pair(&self) -> (Option<String>, Option<String>) {
        if self.resolved_connection_mode_snapshot() == "server" {
            return server_default_pair(
                self.server_backend_state.as_ref(),
                self.connection_snapshot.server_provider.as_deref(),
                self.connection_snapshot.server_model.as_deref(),
            );
        }
        (
            self.connection_snapshot
                .model_name
                .clone()
                .or_else(|| self.connection_snapshot.model.clone())
                .filter(|value| !value.trim().is_empty()),
            self.connection_snapshot
                .provider
                .clone()
                .filter(|value| !value.trim().is_empty()),
        )
    }

    /// `[connection]` as this session needs it: same process snapshot, but
    /// with the session's provider and model on top. Provider-scoped fields
    /// (endpoint, key, api format) are dropped when the session is on another
    /// provider, because keeping the previous provider's endpoint is exactly
    /// how a session's model ends up sent to the wrong upstream.
    pub(super) fn session_connection_snapshot(&self) -> BlazerClientTomlConnection {
        let (model, provider) = self.session_model_pair();
        Self::connection_for_pair(
            &self.connection_snapshot,
            provider.as_deref(),
            model.as_deref(),
        )
    }

    /// Pure core of [`session_connection_snapshot`], so tests and detached
    /// callers can build the same connection without an `App`.
    ///
    /// The flat `[connection].reasoning_effort` comes out of here already
    /// scoped to the pair it was written for: this is the function that decides
    /// WHICH pair the next request carries, so it is the one that can tell
    /// whether that effort is still about it. A session that moved to another
    /// provider's model does not inherit it (audit finding 5, 2026-12-03); the
    /// model's own configuration answers instead.
    pub(super) fn connection_for_pair(
        connection: &BlazerClientTomlConnection,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> BlazerClientTomlConnection {
        let mut effective = Self::pair_endpoint_for(connection, provider_id, model);
        let turn_model = effective
            .model
            .as_deref()
            .or(effective.model_name.as_deref())
            .unwrap_or_default();
        effective.reasoning_effort = Self::connection_effort_for_pair(
            connection,
            effective.provider.as_deref(),
            turn_model,
        );
        effective
    }

    /// The endpoint, provider and model `connection` resolves to for a session
    /// on `(provider_id, model)` — everything except the effort, which
    /// [`Self::connection_for_pair`] settles once the pair is final.
    fn pair_endpoint_for(
        connection: &BlazerClientTomlConnection,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> BlazerClientTomlConnection {
        let mut effective = connection.clone();
        if let Some(model) = model.map(str::trim).filter(|value| !value.is_empty()) {
            effective.model = Some(model.to_string());
            effective.model_name = None;
        }
        let Some(provider) = provider_id.map(str::trim).filter(|value| !value.is_empty()) else {
            return effective;
        };
        let same_provider = effective
            .provider
            .as_deref()
            .map(str::trim)
            .is_some_and(|current| current.eq_ignore_ascii_case(provider));
        if same_provider {
            return effective;
        }

        effective.provider = Some(provider.to_string());
        // `custom` is a process-level endpoint, not a catalog provider: it has
        // no base URL of its own, so the `[connection]` one is what it means.
        if provider.eq_ignore_ascii_case("custom") {
            return effective;
        }
        // Whatever the previous provider pointed at must not survive.
        effective.base_url = None;
        effective.api_format = None;
        effective.api_key = None;
        effective.api_key_env = None;

        if provider.eq_ignore_ascii_case("chatgpt") {
            effective.base_url =
                Some(blazer_common::chatgpt_oauth::SUBSCRIPTION_ENDPOINT.to_string());
            effective.api_format = Some("responses".into());
        } else if let Some(cwd) = std::env::current_dir().ok() {
            if let Some(entry) = resolve_direct_provider(Some(&cwd), provider) {
                effective.base_url = Some(entry.base_url);
            }
        }
        effective
    }

    /// The provider on this server that serves `model`, when the session's own
    /// does not.
    ///
    /// A model id means nothing on the wrong endpoint, and a window belongs to
    /// the endpoint that serves it: `/model muse-ember-1.1:free` typed on a
    /// session running the local Qwen kept `local` — a provider that does not
    /// serve that model — so the bar painted the local 450k under the new
    /// model's name until the first request (live, 15-12). The rule is the one
    /// a reopened session already follows (`complete_session_pair`): the model
    /// belongs to the provider that announces it, and only when exactly one
    /// does. A provider that has not said what it serves is never corrected.
    pub(super) fn serving_provider_for_model(&self, model: &str) -> Option<String> {
        let model = model.trim();
        if model.is_empty() {
            return None;
        }
        let state = self.server_backend_state.as_ref()?;
        let lists = |provider: &ServerBackendProviderView| {
            provider.models.iter().any(|known| known.trim() == model)
                || provider.active_model.as_deref().map(str::trim) == Some(model)
        };
        if let Some(current) = self
            .session_model_pair()
            .1
            .and_then(|id| state.providers.iter().find(|provider| provider.id == id))
        {
            if current.models.is_empty() || lists(current) {
                return None;
            }
        }
        let candidates: Vec<&str> = state
            .providers
            .iter()
            .filter(|provider| provider.is_enabled() && lists(provider))
            .map(|provider| provider.id.as_str())
            .collect();
        (candidates.len() == 1).then(|| candidates[0].to_string())
    }

    /// Put a pair on the focused session. Refuses a read-only session and
    /// returns the same notice a refused send uses.
    pub(super) fn set_focused_session_pair(
        &mut self,
        provider_id: Option<String>,
        model: Option<String>,
    ) -> std::result::Result<(), String> {
        let Some(key) = self.active_session_id.clone() else {
            return Err("no focused session".to_string());
        };
        self.set_session_pair_in(&key, provider_id, model)
    }

    /// Put a pair on one session by key. The Deck's `set_model` names the
    /// session it is for, which is not always the one on screen.
    pub(super) fn set_session_pair_in(
        &mut self,
        key: &str,
        provider_id: Option<String>,
        model: Option<String>,
    ) -> std::result::Result<(), String> {
        let read_only = self
            .sessions
            .get(key)
            .map(|session| session.read_only)
            .ok_or_else(|| "no such session".to_string())?;
        if read_only {
            return Err(i18n::t_simple(&self.lang, "session-read-only-send").to_string());
        }
        let provider_id = provider_id.filter(|value| !value.trim().is_empty());
        let model = model.filter(|value| !value.trim().is_empty());
        let Some(session) = self.sessions.get_mut(key) else {
            return Err("no such session".to_string());
        };
        if let Some(provider) = provider_id.clone() {
            // A model id means nothing on another endpoint. Moving to a
            // provider with no model picked yet (a custom one added empty)
            // used to keep the previous provider's model here, and the next
            // turn asked the new endpoint for a model it had never heard of.
            let changed = session.provider_id.as_deref() != Some(provider.as_str());
            session.provider_id = Some(provider);
            if changed && model.is_none() {
                session.model = None;
            }
        }
        if let Some(model) = model.clone() {
            session.model = Some(model);
        }
        session.model_pair_pending = true;
        self.reset_session_model_caches();
        Ok(())
    }

    /// Persist the focused session's pair now when it already has a transcript.
    /// A session that has not been created yet keeps `model_pair_pending` and
    /// records it at its first turn.
    pub(super) fn persist_focused_session_pair(&mut self) {
        // In the session's own folder: under the launch folder this made a
        // second transcript for another project's conversation, and the real
        // one kept the model it was created with.
        let sessions_dir = self.session_store_dir();
        self.persist_focused_session_pair_in_dir(&sessions_dir);
    }

    pub(super) fn persist_focused_session_pair_in_dir(&mut self, sessions_dir: &Path) {
        let Some(session) = self.active_session() else {
            return;
        };
        // A server-mode session is still written here, on this machine: its
        // transcript is the one it reopens from, so a `/model` mid-session has
        // to land in it, or the reopen goes back to the first turn's pair (the
        // ChatGPT session that came back on Inkling, 03-12). What must not
        // happen is a ghost transcript for a session that has none yet: the
        // first-turn flush writes that one.
        if self.resolved_connection_mode_snapshot() == "server" {
            let Some(entry) = session.session.as_ref() else {
                return;
            };
            if !blazer_core::session_file_path(sessions_dir, &entry.id).exists() {
                return;
            }
        }
        if session.read_only || !session.model_pair_pending {
            return;
        }
        let Some(entry) = session.session.as_ref() else {
            return;
        };
        let (Some(model), Some(provider)) = (session.model.clone(), session.provider_id.clone())
        else {
            return;
        };
        let session_id = entry.id.clone();

        if let Ok(mut store) = SessionStore::new_in_dir(sessions_dir, &session_id) {
            if store.append_model_pair(&provider, &model).is_err() {
                return;
            }
        } else {
            return;
        }

        if let Some(session) = self.active_session_mut() {
            session.model_pair_pending = false;
            if let Some(entry) = session.session.as_mut() {
                entry.model = Some(model);
                entry.provider_id = Some(provider);
            }
        }
    }

    /// First-turn flush for a pair inherited from the default or picked
    /// before the session file existed.
    pub(super) fn flush_pending_session_pair(&mut self) {
        self.persist_focused_session_pair();
    }

    pub(super) fn reset_session_model_caches(&mut self) {
        self.cached_model_label.borrow_mut().take();
        self.invalidate_max_context_cache();
    }

    /// `/provider <id>` in direct mode: the provider belongs to this session,
    /// not to `client.toml`. When the catalogue knows a default model for it,
    /// that is what the session starts on. `Ok` is the notice to say, `Err`
    /// the refusal — the picker flow tells them apart to hold back only the
    /// success (encargo 270, 4).
    pub(super) fn set_direct_session_provider(
        &mut self,
        provider: &str,
    ) -> Result<String, String> {
        let provider = provider.trim();
        let model = if provider.eq_ignore_ascii_case("chatgpt") {
            Some(blazer_common::chatgpt_oauth::DEFAULT_SUBSCRIPTION_MODEL.to_string())
        } else {
            std::env::current_dir()
                .ok()
                .and_then(|cwd| resolve_direct_provider(Some(&cwd), provider))
                .and_then(|entry| entry.default_model)
        };

        match self.set_focused_session_pair(Some(provider.to_string()), model) {
            Ok(()) => {
                self.persist_focused_session_pair();
                let (model, _) = self.session_model_pair();
                let model = model.unwrap_or_else(|| "—".into());
                Ok(i18n::t(
                    &self.lang,
                    "provider-active-session",
                    &[("provider", &provider), ("model", &model)],
                )
                .to_string())
            }
            Err(error) => Err(error),
        }
    }
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// The model a server provider is on: its own active model, else the server's
/// active model when that provider is the server's default.
fn server_provider_model(state: &ServerBackendStateView, provider_id: &str) -> Option<String> {
    let provider = state.providers.iter().find(|p| p.id == provider_id)?;
    non_empty(provider.active_model.as_deref()).or_else(|| {
        (provider.id == state.active_provider_id)
            .then(|| non_empty(state.active_model.as_deref()))
            .flatten()
    })
}

/// The server-mode pair a session with none of its own inherits — always one
/// provider and a model of THAT provider.
///
/// With the server's state in hand, both halves come from it. Without it, both
/// come from client.toml (`server_provider` + `server_model`, which the TUI
/// writes together). Mixing the two sources is how a new session got
/// client.toml's `inkling-2-mini` with the server's OpenCode: the header said
/// inkling and the turn went to DeepSeek (live, 2026-11-27).
///
/// The server reports this pair under its own names since 2026-12-01
/// (`defaultProviderId`/`defaultModel`), with `active*` as their mirror. The
/// model is READ from `defaultModel`, not derived from the default provider:
/// a restart brings the pair back from `routes.json` while the provider's own
/// config keeps the model it was written with, and deriving it showed — and
/// then wrote back — the provider's model as if it were the default. A server
/// older than those names sends only the aliases, and there they are the pair.
pub(super) fn server_default_pair(
    state: Option<&ServerBackendStateView>,
    client_provider: Option<&str>,
    client_model: Option<&str>,
) -> (Option<String>, Option<String>) {
    match state {
        Some(state) => {
            let named_default = non_empty(state.default_provider_id.as_deref());
            let provider = named_default
                .clone()
                .or_else(|| non_empty(Some(state.active_provider_id.as_str())));
            let model = match provider.as_deref() {
                Some(_) if named_default.is_some() => non_empty(state.default_model.as_deref()),
                Some(id) => server_provider_model(state, id),
                None => None,
            };
            (model, provider)
        }
        None => (non_empty(client_model), non_empty(client_provider)),
    }
}

/// Fill a half-recorded session pair without crossing providers.
///
/// A session stored with only its model gets the provider that serves that
/// model; one stored with only its provider gets that provider's model. Only
/// when the server's state cannot answer does a half fall back to the
/// installation default — and then only if the default is the same provider
/// (for a lone provider) or the same model (for a lone model).
pub(super) fn complete_session_pair(
    model: Option<&str>,
    provider: Option<&str>,
    state: Option<&ServerBackendStateView>,
    default: (Option<String>, Option<String>),
) -> (Option<String>, Option<String>) {
    let (model, provider) = (non_empty(model), non_empty(provider));
    let (default_model, default_provider) = default;
    match (model, provider) {
        (Some(model), Some(provider)) => {
            // The stored half can be wrong: the pair used to be written with
            // the server's active provider instead of the session's, so a
            // ChatGPT session said `local` (03-12). When the named provider
            // does not advertise the model and exactly ONE other does, that is
            // the provider the model belongs to. Anything less certain (a
            // provider with no list, a model nobody announces) keeps what was
            // recorded.
            let candidates: Vec<String> = state
                .and_then(|state| {
                    let stored = state.providers.iter().find(|p| p.id == provider)?;
                    // A provider that has not said what it serves cannot be
                    // corrected on the strength of a list it does not have
                    // (lote 67, 03-12).
                    if stored.models.is_empty()
                        || stored.models.iter().any(|m| m.trim() == model)
                    {
                        return None;
                    }
                    Some(
                        state
                            .providers
                            .iter()
                            .filter(|p| p.models.iter().any(|m| m.trim() == model))
                            .map(|p| p.id.clone())
                            .collect(),
                    )
                })
                .unwrap_or_default();
            let provider = match candidates.len() {
                1 => candidates.into_iter().next(),
                // Eleven providers announce `gpt-6.2-sol` and the pair says
                // `local`, which answers to any name: keeping it is how the
                // local model answered a ChatGPT conversation. No provider is
                // invented — the pair goes to the person's selector instead.
                2.. => {
                    if blazer_core::session::is_model_agnostic_provider(&provider) {
                        None
                    } else {
                        Some(provider)
                    }
                }
                _ => Some(provider),
            };
            (Some(model), provider)
        }
        (None, None) => (default_model, default_provider),
        (Some(model), None) => {
            let serving = state.and_then(|state| {
                state
                    .providers
                    .iter()
                    .find(|p| {
                        p.models.iter().any(|m| m.trim() == model)
                            || p.active_model.as_deref().map(str::trim) == Some(model.as_str())
                    })
                    .map(|p| p.id.clone())
            });
            let provider = serving.or_else(|| {
                (default_model.as_deref() == Some(model.as_str()))
                    .then_some(default_provider)
                    .flatten()
            });
            (Some(model), provider)
        }
        (None, Some(provider)) => {
            let model = state
                .and_then(|state| server_provider_model(state, &provider))
                .or_else(|| {
                    (default_provider.as_deref() == Some(provider.as_str()))
                        .then_some(default_model)
                        .flatten()
                });
            (model, Some(provider))
        }
    }
}

#[cfg(test)]
mod pair_tests {
    use super::{complete_session_pair, server_default_pair};
    use crate::tui::models::ServerBackendStateView;

    /// Live on 2026-11-27: server default `local`/inkling; OpenCode also there.
    fn deployed(active: &str, active_model: &str) -> ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": active,
            "activeProviderLabel": active,
            "activeModel": active_model,
            "providers": [
                {"id": "opencode-go", "label": "OpenCode Go", "provider": "openai", "baseUrl": "u",
                 "activeModel": "deepseek-v4.1-flash", "models": ["deepseek-v4.1-flash", "glm-5.2"],
                 "contextSize": 1048576},
                {"id": "local", "label": "Local model", "provider": "openai", "baseUrl": "u",
                 "activeModel": "inkling-2-mini", "models": ["inkling-2-mini"],
                 "contextSize": 350000}
            ]
        }))
        .unwrap()
    }

    /// 03-12: cada respuesta de la sesión de ChatGPT se guardó con
    /// `"provider":"local"` — el proveedor activo del servidor — porque el
    /// agente se construía con él. La sesión iba por `chatgpt`, y es eso lo que
    /// el turno manda y lo que la respuesta tiene que dejar escrito.
    #[test]
    fn a_server_session_tells_the_agent_its_own_provider() {
        use crate::tui::App;
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:1".into());
        app.server_backend_state = Some(deployed("local", "inkling-2-mini"));
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .expect("the session takes the pair");

        assert_eq!(
            app.turn_provider_id().as_deref(),
            Some("chatgpt"),
            "the session's provider, not the server's"
        );
    }

    /// Una sesión sin proveedor no hereda el del servidor al firmar: `local` es
    /// donde el servidor está, no el proveedor al que esta conversación manda
    /// sus turnos. Escribirlo era lo que hacía que el siguiente resume creyera
    /// que el modelo era de otro proveedor.
    #[test]
    fn a_session_without_a_provider_does_not_borrow_the_servers() {
        use crate::tui::App;
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:1".into());
        app.server_backend_state = Some(deployed("local", "inkling-2-mini"));
        app.set_focused_session_pair(None, None)
            .expect("the session takes the empty pair");

        assert_eq!(
            app.turn_provider_id(),
            None,
            "the server's active provider is not this session's"
        );
    }

    /// En modo directo `/provider` también es de la sesión: una conversación en
    /// ChatGPT con `[connection]` en DeepSeek firmaba sus filas del transcript y
    /// su asiento del libro con `deepseek`.
    #[test]
    fn a_direct_session_signs_with_its_own_provider() {
        use crate::tui::App;
        let mut app = App::default();
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("deepseek".into());
        app.connection_snapshot.model = Some("deepseek-v4.1-flash".into());
        app.set_focused_session_pair(Some("chatgpt".into()), Some("gpt-6.2-sol".into()))
            .expect("the session takes the pair");

        assert_eq!(
            app.turn_provider_id().as_deref(),
            Some("chatgpt"),
            "the session's provider, not the installation's"
        );

        // Y una sesión sin proveedor propio no hereda el global: el agente no
        // puede firmar un proveedor que la conversación no eligió.
        let mut inherited = App::default();
        inherited.connection_snapshot.mode = Some("direct".into());
        inherited.connection_snapshot.provider = Some("deepseek".into());
        assert_eq!(inherited.turn_provider_id(), None);
    }

    /// La cabecera nombra lo que el turno va a mandar. Un modelo sin proveedor
    /// no es una pareja: decir «gpt-6.2-sol» a secas esconde que nadie ha
    /// elegido dónde va.
    #[test]
    fn the_header_says_no_provider_in_both_languages() {
        use crate::tui::App;
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:1".into());
        app.server_backend_state = Some(deployed("local", "inkling-2-mini"));
        app.set_focused_session_pair(None, Some("gpt-6.2-sol".into()))
            .expect("the session takes the pair");

        assert_eq!(
            app.resolve_model_provider_label(),
            "gpt-6.2-sol (sin proveedor)"
        );
        app.lang = crate::tui::i18n::lang_en();
        assert_eq!(
            app.resolve_model_provider_label(),
            "gpt-6.2-sol (no provider)"
        );
    }

    /// Con un modelo y sin proveedor, el primer envío pide la pareja en vez de
    /// mandar el turno al proveedor activo: el relay rechaza una petición sin
    /// pareja, y rellenarla aquí es lo que firmó respuestas de ChatGPT como
    /// `local`.
    #[tokio::test]
    async fn the_first_send_asks_for_the_missing_provider() {
        use crate::tui::modals::AppModal;
        use crate::tui::{App, SubmitKind};
        let mut app = App::default();
        app.connection_snapshot.mode = Some("server".into());
        // Unreachable on purpose: the question must come before any request.
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(deployed("local", "inkling-2-mini"));
        app.set_focused_session_pair(None, Some("gpt-6.2-sol".into()))
            .expect("the session takes the pair");
        app.active_session_mut().unwrap().input = "hola".into();
        app.active_session_mut().unwrap().input_cursor = 4;

        app.handle_submit_kind(SubmitKind::Typed).await;

        assert!(
            matches!(app.modal, Some(AppModal::ProviderPicker(_))),
            "the first send must ask for the provider the pair is missing"
        );
        assert!(
            app.active_session().unwrap().messages.is_empty(),
            "nothing may be sent on a pair nobody chose"
        );
        assert_eq!(
            app.active_session().unwrap().input,
            "hola",
            "the typed message stays in the box"
        );
    }

    /// El servidor de la 03-12: local con inkling, ChatGPT con gpt-6.2-sol.
    fn with_chatgpt() -> ServerBackendStateView {
        serde_json::from_value(serde_json::json!({
            "activeProviderId": "local",
            "activeProviderLabel": "Local",
            "activeModel": "inkling-2-mini",
            "providers": [
                {"id": "local", "label": "Local", "provider": "openai", "baseUrl": "u",
                 "activeModel": "inkling-2-mini", "models": ["inkling-2-mini"]},
                {"id": "chatgpt", "label": "ChatGPT (suscripción)", "provider": "openai",
                 "baseUrl": "https://chatgpt.com/backend-api/codex",
                 "activeModel": "gpt-6.2-sol", "models": ["gpt-6.2-sol", "gpt-6.1-terra"]}
            ]
        }))
        .unwrap()
    }

    /// 03-12: las dos sesiones de ChatGPT guardaron «local» como proveedor de
    /// gpt-6.2-sol — el del servidor, no el suyo. `local` no sirve ese modelo y
    /// `chatgpt` sí: al reabrir, la pareja se repara en vez de mandar el modelo
    /// al endpoint equivocado.
    #[test]
    fn a_stored_pair_whose_provider_does_not_serve_the_model_is_repaired() {
        let state = with_chatgpt();
        let default = pair("inkling-2-mini", "local");
        assert_eq!(
            complete_session_pair(
                Some("gpt-6.2-sol"),
                Some("local"),
                Some(&state),
                default.clone()
            ),
            pair("gpt-6.2-sol", "chatgpt")
        );
        // Lo que el proveedor sí sirve no se toca.
        assert_eq!(
            complete_session_pair(
                Some("inkling-2-mini"),
                Some("local"),
                Some(&state),
                default.clone()
            ),
            pair("inkling-2-mini", "local")
        );
        // Y un modelo que nadie anuncia se queda como está: el proveedor puede
        // tener una lista vieja, y adivinar sería peor que no saber.
        assert_eq!(
            complete_session_pair(
                Some("modelo-nuevo"),
                Some("local"),
                Some(&state),
                default.clone()
            ),
            pair("modelo-nuevo", "local")
        );
    }

    /// Con varios candidatos y `local` guardado, no se inventa proveedor: la
    /// pareja va al selector. El modelo que nadie anuncia se queda como está.
    #[test]
    fn an_ambiguous_broken_pair_goes_to_the_selector_instead_of_the_active_provider() {
        let mut state = with_chatgpt();
        state.providers.push(
            serde_json::from_value(serde_json::json!({
                "id": "openai", "label": "OpenAI", "provider": "openai", "baseUrl": "u",
                "activeModel": "gpt-6.2-sol", "models": ["gpt-6.2-sol"]
            }))
            .unwrap(),
        );
        assert_eq!(
            complete_session_pair(
                Some("gpt-6.2-sol"),
                Some("local"),
                Some(&state),
                pair("inkling-2-mini", "local")
            ),
            (Some("gpt-6.2-sol".to_string()), None),
            "once : the provider is dropped, never replaced by the server's active one"
        );
        // Un modelo que nadie anuncia conserva su proveedor: la lista puede
        // ser vieja y adivinar sería peor que no saber.
        assert_eq!(
            complete_session_pair(
                Some("modelo-nuevo"),
                Some("local"),
                Some(&state),
                pair("inkling-2-mini", "local")
            ),
            pair("modelo-nuevo", "local")
        );
    }

    /// A session written before the rename names the box where these say
    /// `local`: the server of an older install gave its own provider that id.
    /// It is the same provider under another spelling, so the same rule
    /// applies: two providers answer to the model, and keeping a name that says
    /// nothing about who ran is how the local model answered a ChatGPT
    /// conversation. The pair goes to the selector.
    #[test]
    fn an_ambiguous_pair_naming_the_old_provider_id_goes_to_the_selector_too() {
        let mut state = with_chatgpt();
        let server_provider = state
            .providers
            .iter_mut()
            .find(|provider| provider.id == "local")
            .expect("the server's own provider");
        // blazer-lint: private-name: the id an older install wrote
        server_provider.id = "aura".into();
        state.active_provider_id = server_provider.id.clone();
        state.providers.push(
            serde_json::from_value(serde_json::json!({
                "id": "openai", "label": "OpenAI", "provider": "openai", "baseUrl": "u",
                "activeModel": "gpt-6.2-sol", "models": ["gpt-6.2-sol"]
            }))
            .unwrap(),
        );
        assert_eq!(
            complete_session_pair(
                Some("gpt-6.2-sol"),
                // blazer-lint: private-name: the id an older session carries
                Some("aura"),
                Some(&state),
                pair("inkling-2-mini", "local")
            ),
            (Some("gpt-6.2-sol".to_string()), None),
            "the old name is the model-agnostic provider, not a provider of its own"
        );
    }

    fn pair(model: &str, provider: &str) -> (Option<String>, Option<String>) {
        (Some(model.to_string()), Some(provider.to_string()))
    }

    /// The comment promised that «a provider with no list keeps what was
    /// recorded», and the code did not check it: an empty list fell through to
    /// «does not serve the model», so a session stored correctly moved to the
    /// one other provider that advertised the model (03-12).
    #[test]
    fn a_provider_with_no_model_list_keeps_what_was_recorded() {
        let state: ServerBackendStateView = serde_json::from_value(serde_json::json!({
            "activeProviderId": "agregador",
            "activeProviderLabel": "Agregador",
            "activeModel": "modelo-x",
            "providers": [
                {"id": "agregador", "label": "Agregador", "provider": "openai", "baseUrl": "u",
                 "activeModel": "modelo-x", "models": ["modelo-x"]},
                {"id": "local", "label": "Local", "provider": "openai", "baseUrl": "u",
                 "activeModel": null, "models": []}
            ]
        }))
        .unwrap();

        assert_eq!(
            complete_session_pair(
                Some("modelo-x"),
                Some("local"),
                Some(&state),
                pair("modelo-x", "agregador")
            ),
            pair("modelo-x", "local"),
            "a provider that has not refreshed its list is not a wrong provider"
        );
    }

    /// 2026-12-01: the pair a request that names nothing inherits is reported
    /// under its own names, `defaultProviderId`/`defaultModel`; `active*` is a
    /// mirror kept for clients that only know those. Reading the mirror is not
    /// the same value: a restart brings the pair back from `routes.json` and
    /// leaves the provider's own config on the model it was written with, so
    /// `/models` opened its «Por defecto» row on the provider's model and then
    /// wrote that back as the default.
    #[test]
    fn the_default_pair_is_read_from_the_default_names() {
        let state: ServerBackendStateView = serde_json::from_value(serde_json::json!({
            "defaultProviderId": "cloud",
            "defaultModel": "mimo-v2-300b",
            "activeProviderId": "cloud",
            "activeProviderLabel": "Cloud",
            "activeModel": "the-providers-own-model",
            "providers": [
                {"id": "cloud", "label": "Cloud", "provider": "openai", "baseUrl": "u",
                 "activeModel": "the-providers-own-model",
                 "models": ["the-providers-own-model", "mimo-v2-300b"]}
            ]
        }))
        .expect("the newest server view parses");
        assert_eq!(
            server_default_pair(Some(&state), None, None),
            pair("mimo-v2-300b", "cloud")
        );
    }

    /// A server older than those names sends only the aliases, and they ARE
    /// the default there: nothing changes for it.
    #[test]
    fn an_older_server_reports_its_default_in_the_active_aliases() {
        let state = deployed("local", "inkling-2-mini");
        assert_eq!(
            server_default_pair(Some(&state), None, None),
            pair("inkling-2-mini", "local")
        );
    }

    #[test]
    fn the_default_pair_never_mixes_client_toml_with_the_server_state() {
        // client.toml remembers inkling, the server says OpenCode: the pair is
        // OpenCode's own model, not inkling on OpenCode.
        let state = deployed("opencode-go", "deepseek-v4.1-flash");
        assert_eq!(
            server_default_pair(Some(&state), Some("opencode-go"), Some("inkling-2-mini")),
            pair("deepseek-v4.1-flash", "opencode-go")
        );
    }

    #[test]
    fn without_server_state_the_default_pair_is_client_toml_whole() {
        assert_eq!(
            server_default_pair(None, Some("local"), Some("inkling-2-mini")),
            pair("inkling-2-mini", "local")
        );
    }

    #[test]
    fn a_stored_model_without_provider_gets_the_provider_that_serves_it() {
        let state = deployed("opencode-go", "deepseek-v4.1-flash");
        let default = pair("deepseek-v4.1-flash", "opencode-go");
        assert_eq!(
            complete_session_pair(Some("inkling-2-mini"), None, Some(&state), default),
            pair("inkling-2-mini", "local")
        );
    }

    #[test]
    fn a_stored_provider_without_model_gets_that_providers_model() {
        let state = deployed("opencode-go", "deepseek-v4.1-flash");
        let default = pair("deepseek-v4.1-flash", "opencode-go");
        assert_eq!(
            complete_session_pair(None, Some("local"), Some(&state), default),
            pair("inkling-2-mini", "local")
        );
    }

    #[test]
    fn an_unknown_half_is_not_filled_from_another_provider() {
        let default = pair("deepseek-v4.1-flash", "opencode-go");
        assert_eq!(
            complete_session_pair(Some("inkling-2-mini"), None, None, default.clone()),
            (Some("inkling-2-mini".to_string()), None)
        );
        assert_eq!(
            complete_session_pair(None, Some("local"), None, default),
            (None, Some("local".to_string()))
        );
    }

    #[test]
    fn whole_and_empty_pairs_behave_as_before() {
        let state = deployed("local", "inkling-2-mini");
        let default = pair("inkling-2-mini", "local");
        assert_eq!(
            complete_session_pair(
                Some("glm-5.2"),
                Some("opencode-go"),
                Some(&state),
                default.clone()
            ),
            pair("glm-5.2", "opencode-go")
        );
        assert_eq!(
            complete_session_pair(None, Some(" "), Some(&state), default.clone()),
            default
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::lang_es;
    use blazer_core::SessionIndexEntry;

    fn direct_app_with_connection() -> App {
        let mut app = App::default();
        app.lang = lang_es();
        app.connection_snapshot.mode = Some("direct".into());
        app.connection_snapshot.provider = Some("custom".into());
        app.connection_snapshot.base_url = Some("http://localhost:1234/v1".into());
        app.connection_snapshot.model = Some("process-model".into());
        app.connection_snapshot.model_name = None;
        app
    }

    fn picker_entry(id: &str) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: Some("Sesión".into()),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-07-01T00:00:00Z".into(),
            last_updated: "2026-07-01T00:00:00Z".into(),
        }
    }

    /// El esfuerzo llano de `[connection]` es de la pareja junto a la que se
    /// escribió, y solo de ella.
    ///
    /// En modo directo la conexión ES una pareja (`provider`/`model`), así que
    /// su `reasoning_effort` no dice nada de otro modelo. Esto no cambiaba
    /// nada mientras la única pareja posible fuera esa; cambia en cuanto una
    /// sesión se mueve a otro proveedor, porque `connection_for_pair` reescribe
    /// la pareja y el valor la seguía (hallazgo 5 de la auditoría, 03-12).
    #[test]
    fn a_session_on_another_pair_does_not_inherit_the_connections_effort() {
        let connection = BlazerClientTomlConnection {
            mode: Some("direct".into()),
            provider: Some("opencode-go".into()),
            base_url: Some("http://localhost:1234/v1".into()),
            model: Some("deepseek-v4.1-flash".into()),
            reasoning_effort: Some("high".into()),
            ..BlazerClientTomlConnection::default()
        };

        let same = App::connection_for_pair(
            &connection,
            Some("opencode-go"),
            Some("deepseek-v4.1-flash"),
        );
        assert_eq!(
            same.reasoning_effort.as_deref(),
            Some("high"),
            "la pareja para la que se escribió lo conserva"
        );

        let other =
            App::connection_for_pair(&connection, Some("chatgpt"), Some("gpt-6.2-sol"));
        assert_eq!(
            other.reasoning_effort, None,
            "otro proveedor no hereda el esfuerzo de deepseek"
        );
        assert_eq!(
            connection.reasoning_effort.as_deref(),
            Some("high"),
            "y la conexión guardada no se toca"
        );
    }

    #[test]
    fn two_sessions_keep_two_models() {
        let mut app = direct_app_with_connection();
        let first = app.active_session_id.clone().unwrap();
        app.active_session_mut().unwrap().model = Some("modelo-a".into());
        app.active_session_mut().unwrap().provider_id = Some("custom".into());

        app.new_session();
        let second = app.active_session_id.clone().unwrap();
        app.active_session_mut().unwrap().model = Some("modelo-b".into());
        app.active_session_mut().unwrap().provider_id = Some("custom".into());

        assert_eq!(
            app.session_connection_snapshot().model.as_deref(),
            Some("modelo-b")
        );
        app.active_session_id = Some(first);
        assert_eq!(
            app.session_connection_snapshot().model.as_deref(),
            Some("modelo-a")
        );
        app.active_session_id = Some(second);
        assert_eq!(
            app.session_connection_snapshot().model.as_deref(),
            Some("modelo-b")
        );
    }

    #[test]
    fn a_new_session_inherits_the_focused_sessions_pair() {
        let mut app = direct_app_with_connection();
        app.active_session_mut().unwrap().provider_id = Some("anthropic".into());
        app.active_session_mut().unwrap().model = Some("claude-de-la-sesion".into());

        app.new_session();

        let (model, provider) = app.session_model_pair();
        assert_eq!(model.as_deref(), Some("claude-de-la-sesion"));
        assert_eq!(provider.as_deref(), Some("anthropic"));
    }

    #[test]
    fn switching_back_restores_each_sessions_pair() {
        let mut app = direct_app_with_connection();
        let first = app.active_session_id.clone().unwrap();
        app.set_focused_session_pair(Some("openai".into()), Some("gpt-uno".into()))
            .unwrap();

        app.new_session();
        let second = app.active_session_id.clone().unwrap();
        app.set_focused_session_pair(Some("anthropic".into()), Some("claude-dos".into()))
            .unwrap();

        app.active_session_id = Some(first.clone());
        assert_eq!(app.session_model_pair().0.as_deref(), Some("gpt-uno"));
        app.active_session_id = Some(second);
        assert_eq!(app.session_model_pair().0.as_deref(), Some("claude-dos"));
    }

    #[test]
    fn model_and_provider_do_not_write_client_toml() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let mut app = direct_app_with_connection();
        let connection_before = app.connection_snapshot.clone();

        app.set_model_for_current_connection("modelo-de-sesion");
        assert_eq!(
            app.session_model_pair().0.as_deref(),
            Some("modelo-de-sesion")
        );
        assert_eq!(
            app.connection_snapshot.model, connection_before.model,
            "the process default must not move with the session"
        );

        app.set_focused_session_pair(Some("anthropic".into()), Some("claude-x".into()))
            .unwrap();
        assert_eq!(
            app.connection_snapshot.provider, connection_before.provider,
            "the process provider must not move with the session"
        );
    }

    #[test]
    fn the_turn_uses_the_sessions_provider_and_model() {
        let mut app = direct_app_with_connection();
        app.set_focused_session_pair(Some("custom".into()), Some("modelo-de-sesion".into()))
            .unwrap();

        // Resolve the profile the turn will dial WITHOUT the process-wide
        // CODEX_LLM_* overlay: another test setting those env vars in parallel
        // must not turn this assertion into a lottery.
        let connection = app.session_connection_snapshot();
        let llm = App::llm_config_from_connection(&connection, None).unwrap();
        assert_eq!(llm.model, "modelo-de-sesion");
        assert_eq!(llm.endpoint, "http://localhost:1234/v1");
    }

    #[test]
    fn a_session_on_another_configured_provider_builds_its_own_config() {
        let app = {
            let mut app = direct_app_with_connection();
            app.set_focused_session_pair(Some("anthropic".into()), Some("claude-x".into()))
                .unwrap();
            app
        };

        let connection = app.session_connection_snapshot();
        assert_eq!(connection.provider.as_deref(), Some("anthropic"));
        assert_ne!(
            connection.base_url.as_deref(),
            Some("http://localhost:1234/v1"),
            "the previous provider's endpoint must not carry over"
        );
        assert!(
            connection.api_format.is_none(),
            "the api format is resolved for the session provider, not inherited"
        );
    }

    #[tokio::test]
    async fn an_old_session_without_a_pair_uses_the_default_and_says_so() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let sessions_dir = tempfile::tempdir().unwrap();
        let id = "old-session";
        let mut store = SessionStore::new_in_dir(sessions_dir.path(), id).unwrap();
        store.ensure_open().unwrap();
        store
            .append_metadata(Some("Vieja"), None, Some("chat"))
            .unwrap();
        drop(store);

        let mut app = direct_app_with_connection();
        app.sessions.clear();
        app.active_session_id = None;
        let message = app
            .load_session_from_picker_entry_in_dir(&picker_entry(id), sessions_dir.path())
            .unwrap();

        let (model, provider) = app.session_model_pair();
        assert_eq!(model.as_deref(), Some("process-model"));
        assert_eq!(provider.as_deref(), Some("custom"));
        assert!(app.active_session().unwrap().model_pair_pending);
        assert!(
            message.contains("no guardaba modelo"),
            "the default must be announced once: {message}"
        );
    }

    /// Reopening a ChatGPT session in server mode: the pair in the transcript
    /// is the one that answers, so it is the one the bar names. Not the
    /// server's active route and not `client.toml` (03-12: the bar said
    /// `gpt-6.2-sol` while the session was saved on `gpt-6-astra`).
    #[tokio::test]
    async fn a_session_reopened_in_server_mode_keeps_the_pair_it_was_saved_with() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let sessions_dir = tempfile::tempdir().unwrap();
        let id = "chatgpt-astra";
        let mut store = SessionStore::new_in_dir(sessions_dir.path(), id).unwrap();
        store.ensure_open().unwrap();
        store
            .append_metadata(Some("Sesión de ChatGPT"), None, Some("chat"))
            .unwrap();
        store.append_model_pair("chatgpt", "gpt-6-astra").unwrap();
        drop(store);

        let mut app = App::default();
        app.lang = lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        // What `client.toml` says in this process: another model entirely.
        app.connection_snapshot.model = Some("modelo-de-client-toml".into());
        app.connection_snapshot.provider = Some("local".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "inkling-2-mini",
                "providers": [{
                    "id": "local", "label": "Local", "provider": "openai",
                    "baseUrl": "http://server:8181", "activeModel": "inkling-2-mini",
                    "models": ["inkling-2-mini"]
                }]
            }))
            .unwrap(),
        );
        app.sessions.clear();
        app.active_session_id = None;
        app.load_session_from_picker_entry_in_dir(&picker_entry(id), sessions_dir.path())
            .unwrap();

        assert_eq!(
            app.active_turn_model_pair(),
            (
                Some("gpt-6-astra".to_string()),
                Some("chatgpt".to_string())
            ),
            "the pair the session was saved with is the one that answers"
        );
        assert_eq!(
            app.active_provider_and_model(),
            ("chatgpt".to_string(), "gpt-6-astra".to_string()),
            "and the one the bar names: one source, not two"
        );
    }

    #[test]
    fn the_tui_does_not_call_select_on_model_or_provider() {
        let mut app = App::default();
        app.lang = lang_es();
        app.connection_snapshot.mode = Some("server".into());
        app.connection_snapshot.server_url = Some("http://127.0.0.1:9".into());
        app.server_backend_state = Some(
            serde_json::from_value(serde_json::json!({
                "activeProviderId": "local",
                "activeProviderLabel": "Local",
                "activeModel": "base-model",
                "providers": [
                    {
                        "id": "local",
                        "label": "Local",
                        "provider": "openai",
                        "baseUrl": "http://local",
                        "activeModel": "base-model",
                        "models": ["base-model", "otro"]
                    },
                    {
                        "id": "cloud",
                        "label": "Cloud",
                        "provider": "openai",
                        "baseUrl": "http://cloud",
                        "activeModel": "cloud-model",
                        "models": ["cloud-model"]
                    }
                ]
            }))
            .unwrap(),
        );

        let message = app.set_model_for_current_connection("otro");
        assert!(message.contains("otro"), "{message}");
        assert_eq!(app.session_model_pair().0.as_deref(), Some("otro"));
        assert_eq!(
            app.server_backend_state
                .as_ref()
                .unwrap()
                .active_model
                .as_deref(),
            Some("base-model"),
            "changing a session must not move the server's active model"
        );

        app.handle_command("/provider cloud");
        assert_eq!(app.session_model_pair().1.as_deref(), Some("cloud"));
        assert_eq!(app.session_model_pair().0.as_deref(), Some("cloud-model"));
        assert_eq!(
            app.server_backend_state
                .as_ref()
                .unwrap()
                .active_provider_id,
            "local",
            "changing a session must not move the server's active provider"
        );
    }

    #[test]
    fn a_pending_pair_is_written_on_the_first_turn() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let sessions_dir = tempfile::tempdir().unwrap();
        let id = "pending-session";
        let mut store = SessionStore::new_in_dir(sessions_dir.path(), id).unwrap();
        store.ensure_open().unwrap();
        drop(store);

        let mut app = direct_app_with_connection();
        app.sessions.clear();
        app.active_session_id = None;
        app.load_session_from_picker_entry_in_dir(&picker_entry(id), sessions_dir.path())
            .unwrap();
        assert!(app.active_session().unwrap().model_pair_pending);

        app.persist_focused_session_pair_in_dir(sessions_dir.path());

        let pair = blazer_core::load_session_model_pair_in_dir(sessions_dir.path(), id);
        assert_eq!(pair.model.as_deref(), Some("process-model"));
        assert_eq!(pair.provider_id.as_deref(), Some("custom"));
        assert!(!app.active_session().unwrap().model_pair_pending);
    }

    #[test]
    fn the_direct_tool_mode_uses_the_sessions_provider() {
        let mut app = direct_app_with_connection();
        app.active_session_mut().unwrap().provider_id = Some("openai".into());
        app.active_session_mut().unwrap().model = Some("gpt-x".into());
        assert_eq!(
            app.current_client_direct_provider_id_snapshot().as_deref(),
            Some("openai")
        );

        app.new_session();
        app.active_session_mut().unwrap().provider_id = Some("anthropic".into());
        app.active_session_mut().unwrap().model = Some("claude-x".into());
        assert_eq!(
            app.current_client_direct_provider_id_snapshot().as_deref(),
            Some("anthropic"),
            "the tool-mode lookup must follow the session, not the process"
        );
    }

    #[test]
    fn changing_a_sessions_model_or_provider_leaves_the_users_client_config_untouched() {
        // Protect the REAL file: the old `/model` path wrote
        // `~/.blazer/client.toml` and a test changed the real model. The
        // path is overridden per-thread so a parallel test cannot create the
        // file in this tempdir either.
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join(".blazer/client.toml");
        std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        let original =
            "[connection]\nmode = \"direct\"\nprovider = \"custom\"\nmodel = \"modelo-real\"\n";
        std::fs::write(&config_path, original).unwrap();
        let before = std::fs::read_to_string(&config_path).unwrap();
        let _config_path = crate::tui::config_paths::test_override::override_client_config_path(
            config_path.clone(),
        );

        let mut app = direct_app_with_connection();
        app.set_model_for_current_connection("modelo-de-sesion");
        app.handle_command("/provider anthropic");

        assert_eq!(
            std::fs::read_to_string(&config_path).unwrap(),
            before,
            "a session change must not rewrite the user's client.toml"
        );

        // And when there is no file at all, it must not be created.
        std::fs::remove_file(&config_path).unwrap();
        app.set_model_for_current_connection("otro-modelo");
        app.handle_command("/provider openai");
        assert!(
            !config_path.exists(),
            "a session change must not create a client.toml under HOME"
        );
    }

    /// A model id means nothing on another endpoint, and a provider added with
    /// no model has none to offer. `/provider fresh` used to keep the previous
    /// provider's model on the session, so the next turn asked the new
    /// endpoint for a model it had never heard of.
    #[test]
    fn switching_to_a_provider_with_no_model_drops_the_previous_model() {
        let mut app = direct_app_with_connection();
        app.active_session_mut().unwrap().provider_id = Some("custom".into());
        app.active_session_mut().unwrap().model = Some("process-model".into());

        app.set_session_pair_in(
            &app.active_session_id.clone().unwrap(),
            Some("fresh".into()),
            None,
        )
        .expect("the session takes the new provider");

        assert_eq!(app.session_model_pair().1.as_deref(), Some("fresh"));
        assert_eq!(
            app.session_model_pair().0,
            None,
            "the old provider's model must not travel to the new endpoint"
        );
    }

    /// The same call when nothing changed keeps the model: `/provider` on the
    /// provider already in use must not wipe the session's model.
    #[test]
    fn picking_the_same_provider_again_keeps_its_model() {
        let mut app = direct_app_with_connection();
        app.active_session_mut().unwrap().provider_id = Some("custom".into());
        app.active_session_mut().unwrap().model = Some("process-model".into());

        app.set_session_pair_in(
            &app.active_session_id.clone().unwrap(),
            Some("custom".into()),
            None,
        )
        .expect("same provider");

        assert_eq!(app.session_model_pair().0.as_deref(), Some("process-model"));
    }

    #[test]
    fn a_read_only_session_refuses_a_model_change() {
        let mut app = direct_app_with_connection();
        app.active_session_mut().unwrap().model = Some("modelo-fijo".into());
        app.active_session_mut().unwrap().read_only = true;

        let message = app.set_model_for_current_connection("modelo-nuevo");

        assert_eq!(app.session_model_pair().0.as_deref(), Some("modelo-fijo"));
        assert_eq!(
            message,
            i18n::t_simple(&app.lang, "session-read-only-send").to_string()
        );
    }
}
