//! The server's ear: one Parakeet for every client, or the provider's own.
//!
//! The design of 07-12 (row 137, decision b) put the audio of server-mode
//! dictation on the wire, and asked for the piece to be shareable: the web's
//! dictation (138), voice-to-voice (141) and Argos hear through this same
//! endpoint, by protocol and not by crate ([`blazer_common::voice::wire`]).
//!
//! Two ways to hear, chosen here and never by the client:
//!
//! - **Parakeet**, one `speech worker` process kept alive for the whole server
//!   ([`blazer_common::voice::parakeet`]). Requests are serialised on the worker
//!   because speech.cpp answers one at a time; the process is what makes the
//!   second client as fast as the first.
//! - **The provider** (Voxtral), when there is no Parakeet here: realtime by
//!   WebSocket when the model streams, Mini Transcribe by file otherwise.
//!
//! What the server pays for lands in its own book, in minutes
//! ([`blazer_common::voice::Transcription`], `surface = "server"`). What the
//! Parakeet hears costs nothing and writes nothing.
//!
//! Configuration is the environment, because that is what a deployment can set
//! without a new file: `BLAZER_AUDIO_EAR` (`auto`, `parakeet`, `api`), `BLAZER_AUDIO_SPEECH`,
//! `BLAZER_AUDIO_MODEL`, `BLAZER_AUDIO_DEVICE`, `BLAZER_AUDIO_API_MODEL`,
//! `BLAZER_AUDIO_API_BASE`, `BLAZER_AUDIO_API_KEY` and `MISTRAL_API_KEY`. Paths
//! default under `$BLAZER_HOME/dictation/`, the same folder the TUI's local ear
//! uses.
//!
//! The key is the one value a deployment does not have to repeat. With none in
//! the environment, the ear hears with the key of a Mistral provider the server
//! already has configured ([`mistral_provider`]), read again for every phrase so
//! a key edited on the web lands without a restart.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use blazer_common::voice::{self, mistral, parakeet, wire, VoiceError};

use crate::config::LlmConfig;
use crate::AppState;

/// What the ledger calls this surface.
pub const SURFACE: &str = "server";
/// The session a transcription is filed under when the client names none.
pub const UNNAMED_SESSION: &str = "voice";

/// Which ear the server runs. `Auto` is Parakeet when the files are here and the
/// provider when they are not — never a silent CPU decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarChoice {
    Parakeet,
    Api,
    Auto,
}

impl EarChoice {
    /// The word `BLAZER_AUDIO_EAR` takes.
    pub fn from_word(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Self::Auto),
            "parakeet" | "local" => Some(Self::Parakeet),
            "api" | "provider" | "mistral" => Some(Self::Api),
            _ => None,
        }
    }
}

/// Who heard a phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Parakeet,
    Api,
}

impl Engine {
    /// The word the wire and the footer use.
    pub fn word(self) -> &'static str {
        match self {
            Self::Parakeet => "parakeet",
            Self::Api => "api",
        }
    }
}

/// A Mistral provider the server already has configured: where it is and the key
/// it is dialed with.
///
/// The key never leaves this struct through `Debug`, so a log line that names
/// the provider cannot print the credential.
#[derive(Clone, PartialEq)]
pub struct MistralProvider {
    pub id: String,
    pub base_url: String,
    pub key: String,
}

impl std::fmt::Debug for MistralProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MistralProvider")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

/// Where the ear asks for that provider: the server's own configured providers,
/// which the web can edit while the server runs.
#[async_trait::async_trait]
pub trait ProviderKeys: Send + Sync {
    /// The first Mistral provider, read now: an edited key is the ear's on the
    /// next phrase, not on the next start.
    async fn mistral(&self) -> Option<MistralProvider>;
}

/// The first Mistral provider, in the order the server keeps them, that carries
/// a key.
///
/// Mistral is judged the way the rest of the configuration judges a provider
/// (`blazer_common::balance::kind_for` does the same for balances): the dialect
/// id, the id a person gave it, the variable its key was read from, or the
/// address it points at. Nothing here names one installation's providers.
pub fn mistral_provider<'a>(
    providers: impl IntoIterator<Item = (&'a str, &'a LlmConfig)>,
) -> Option<MistralProvider> {
    providers
        .into_iter()
        .filter(|(_, config)| config.is_enabled())
        .find_map(|(id, config)| {
            if !is_mistral(id, config) {
                return None;
            }
            Some(MistralProvider {
                id: id.to_string(),
                base_url: config.base_url.clone(),
                // A provider whose key is nowhere is not one the ear can use;
                // the next one may be.
                key: config.resolved_api_key()?,
            })
        })
}

/// Whether a configured provider is Mistral's, by its own name or its address.
fn is_mistral(id: &str, config: &LlmConfig) -> bool {
    let says_mistral = |text: &str| text.to_ascii_lowercase().contains("mistral");
    says_mistral(id)
        || says_mistral(&config.provider)
        || config
            .api_key_env
            .as_deref()
            .is_some_and(|name| name == mistral::KEY_ENV)
        || config
            .base_url
            .to_ascii_lowercase()
            .contains("api.mistral.ai")
}

/// A deployment's ear asks the backend it is already built with, so a key the
/// web edits is the key of the next phrase.
///
/// The snapshot is taken only when the environment names no key, and it is the
/// server's own map: one clone per dictated phrase, against the seconds that
/// phrase spends on the wire.
#[async_trait::async_trait]
impl ProviderKeys for blazer_server::backend::BackendManager {
    async fn mistral(&self) -> Option<MistralProvider> {
        let providers = self.providers_snapshot().await;
        mistral_provider(providers.iter().map(|(id, config)| (id.as_str(), config)))
    }
}

/// Where one phrase goes: the key, the address it is dialed at, and whose key it
/// is.
///
/// Resolved per phrase and not kept in [`AudioSettings`]: a key the person edits
/// on the web is the ear's on the next phrase. `Debug` says whether there is a
/// key and never what it is.
#[derive(Clone, PartialEq)]
pub struct Route {
    pub key: Option<String>,
    pub base: String,
    /// The configured provider the key came from; `None` when it came from the
    /// environment.
    pub provider: Option<String>,
}

impl std::fmt::Debug for Route {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Route")
            .field("keyed", &self.key.is_some())
            .field("base", &self.base)
            .field("provider", &self.provider)
            .finish()
    }
}

/// Everything the ear needs, read once at startup from the environment.
#[derive(Clone, Debug)]
pub struct AudioSettings {
    pub ear: EarChoice,
    /// The `speech` binary; `None` means "look on `PATH`, then in the dictation
    /// folder".
    pub speech: Option<PathBuf>,
    pub model: PathBuf,
    pub device: String,
    pub api_model: String,
    pub api_base: String,
    /// The key the environment names, if any. `None` is not "no ear": the ear
    /// then hears with the key of a configured Mistral provider
    /// ([`AudioEar::route`]), and only when there is neither is there no ear.
    pub api_key: Option<String>,
    pub language: Option<String>,
    pub phrase_timeout: Duration,
}

impl AudioSettings {
    /// The environment, as a deployment sets it.
    pub fn from_env() -> Self {
        Self::from_lookup(&|name| std::env::var(name).ok())
    }

    /// The same, with the environment handed in: a test does not read the
    /// process's own variables.
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> Self {
        let get = |name: &str| lookup(name).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        Self {
            ear: get("BLAZER_AUDIO_EAR")
                .as_deref()
                .and_then(EarChoice::from_word)
                .unwrap_or(EarChoice::Auto),
            speech: get("BLAZER_AUDIO_SPEECH").map(PathBuf::from),
            model: get("BLAZER_AUDIO_MODEL")
                .map(PathBuf::from)
                .unwrap_or_else(|| parakeet::dictation_dir().join("parakeet.gguf")),
            device: get("BLAZER_AUDIO_DEVICE").unwrap_or_else(|| "gpu".to_string()),
            api_model: get("BLAZER_AUDIO_API_MODEL").unwrap_or_else(|| mistral::REALTIME_MODEL.to_string()),
            api_base: get("BLAZER_AUDIO_API_BASE")
                .unwrap_or_else(|| "https://api.mistral.ai/v1".to_string()),
            api_key: get("BLAZER_AUDIO_API_KEY").or_else(|| get(mistral::KEY_ENV)),
            language: get("BLAZER_AUDIO_LANGUAGE").or_else(|| Some("es".to_string())),
            phrase_timeout: Duration::from_secs(60),
        }
    }

    /// Where the binary would be run from.
    pub fn speech_path(&self) -> Option<PathBuf> {
        if let Some(path) = &self.speech {
            return Some(path.clone());
        }
        for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            let candidate = dir.join("speech");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let bundled = parakeet::dictation_dir().join("speech");
        bundled.is_file().then_some(bundled)
    }
}

/// How one phrase was heard.
#[derive(Clone, Debug, PartialEq)]
pub struct Hearing {
    pub text: String,
    pub ear: Engine,
    pub ms: u64,
    /// How much audio was in the phrase: what the ledger bills.
    pub seconds: f64,
}

impl Hearing {
    /// The wire's answer for it.
    pub fn event(&self) -> wire::Event {
        wire::Event::Done {
            text: self.text.clone(),
            ear: self.ear.word().to_string(),
            ms: self.ms,
        }
    }
}

/// Starts a worker for the settings: the real process, or the fake of a test.
pub type WorkerFactory =
    Arc<dyn Fn(&AudioSettings) -> Result<parakeet::SpeechWorker, VoiceError> + Send + Sync>;

/// The server's ear: one live Parakeet, shared, and the provider beside it.
pub struct AudioEar {
    settings: AudioSettings,
    /// The one worker, serialised: speech.cpp takes one phrase at a time.
    worker: Arc<std::sync::Mutex<Option<parakeet::SpeechWorker>>>,
    spawn: WorkerFactory,
    /// Set when a test handed a worker in: the files are not on this disk.
    warm: bool,
    http: reqwest::Client,
    /// Where a key comes from when the environment has none: the providers the
    /// server already has. `None` in a test, which never reads a real config.
    providers: Option<Arc<dyn ProviderKeys>>,
}

impl AudioEar {
    /// The ear a deployment gets: speech.cpp on demand.
    pub fn new(settings: AudioSettings) -> Self {
        let spawn: WorkerFactory = Arc::new(|settings: &AudioSettings| {
            let binary = settings.speech_path().ok_or_else(|| {
                VoiceError::MissingBinary {
                    path: format!(
                        "`speech` on PATH, or {}",
                        parakeet::dictation_dir().join("speech").display()
                    ),
                }
            })?;
            if !binary.is_file() {
                return Err(VoiceError::MissingBinary {
                    path: binary.display().to_string(),
                });
            }
            if !settings.model.is_file() {
                return Err(VoiceError::MissingModel {
                    path: settings.model.display().to_string(),
                });
            }
            parakeet::SpeechWorker::spawn(
                &binary,
                &settings.model,
                &settings.device,
                parakeet::READY_TIMEOUT,
            )
        });
        Self::build(settings, spawn, false)
    }

    /// An ear over a worker someone else made (the tests' fake).
    pub fn with_worker(settings: AudioSettings, worker: parakeet::SpeechWorker) -> Self {
        let ear = Self::build(settings, Arc::new(|_| Err(VoiceError::Unavailable {
            message: "this ear was handed a worker".to_string(),
        })), true);
        *ear.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker);
        ear
    }

    /// An ear whose worker comes from `spawn`, called at most once per phrase
    /// burst: the tests count the calls to prove one process serves them all.
    pub fn with_spawn(settings: AudioSettings, spawn: WorkerFactory) -> Self {
        let ear = Self::build(settings, spawn, true);
        ear
    }

    fn build(settings: AudioSettings, spawn: WorkerFactory, warm: bool) -> Self {
        Self {
            settings,
            worker: Arc::new(std::sync::Mutex::new(None)),
            spawn,
            warm,
            // A phrase gets its own timeout on the wire; the pool is shared.
            // Named like every other provider client: this one is handed to the
            // provider ear, so what it sends is provider traffic too.
            http: blazer_common::llm::provider_client_builder()
                .build()
                .unwrap_or_default(),
            providers: None,
        }
    }

    /// The same ear, asking `providers` for a key when the environment has
    /// none. A deployment hands in the backend it already has; a test hands in
    /// its own, and never reads a real configuration.
    pub fn with_providers(mut self, providers: Arc<dyn ProviderKeys>) -> Self {
        self.providers = Some(providers);
        self
    }

    pub fn settings(&self) -> &AudioSettings {
        &self.settings
    }

    /// Where the next phrase goes: the key and the address it is dialed at.
    ///
    /// The environment first, so an operator keeps the last word. With no key
    /// there, the first Mistral provider the server already has configured —
    /// the key and the address travel together, and the provider's id comes
    /// back so the log can name it. Resolved per phrase on purpose: a key the
    /// person edits on the web is this ear's key on the next one, with no
    /// restart.
    pub async fn route(&self) -> Route {
        if let Some(key) = self.settings.api_key.clone() {
            return Route {
                key: Some(key),
                base: self.settings.api_base.clone(),
                provider: None,
            };
        }
        let provider = match &self.providers {
            Some(source) => source.mistral().await,
            // A test's ear has no configuration to read.
            None => None,
        };
        match provider {
            Some(provider) => Route {
                key: Some(provider.key),
                base: provider.base_url,
                provider: Some(provider.id),
            },
            None => Route {
                key: None,
                base: self.settings.api_base.clone(),
                provider: None,
            },
        }
    }

    /// The provider client a route describes.
    fn api_ear(&self, route: &Route) -> Result<mistral::MistralEar, VoiceError> {
        let key = route.key.clone().ok_or_else(|| VoiceError::NoKey {
            name: mistral::KEY_ENV.to_string(),
        })?;
        Ok(mistral::MistralEar::new(key)
            .with_base_url(route.base.clone())
            .with_model(self.settings.api_model.clone())
            .with_language(self.settings.language.clone())
            .with_timeout(self.settings.phrase_timeout))
    }

    /// Whether Parakeet is installed here (or was handed in by a test).
    pub fn parakeet_ready(&self) -> bool {
        self.warm
            || (self
                .settings
                .speech_path()
                .map(|path| path.is_file())
                .unwrap_or(false)
                && self.settings.model.is_file())
    }

    /// Which ear this server would use right now.
    pub async fn engine(&self) -> Result<Engine, VoiceError> {
        let route = self.route().await;
        self.engine_on(&route)
    }

    /// The same, on a route already resolved: one provider read per phrase.
    fn engine_on(&self, route: &Route) -> Result<Engine, VoiceError> {
        match self.settings.ear {
            EarChoice::Parakeet => {
                if self.parakeet_ready() {
                    Ok(Engine::Parakeet)
                } else {
                    Err(self.parakeet_missing())
                }
            }
            EarChoice::Api => {
                if route.key.is_some() {
                    Ok(Engine::Api)
                } else {
                    Err(VoiceError::NoKey {
                        name: mistral::KEY_ENV.to_string(),
                    })
                }
            }
            EarChoice::Auto => {
                if self.parakeet_ready() {
                    Ok(Engine::Parakeet)
                } else if route.key.is_some() {
                    Ok(Engine::Api)
                } else {
                    Err(VoiceError::Unavailable {
                        message: format!(
                            "no Parakeet ({} is not here) and no key in {}",
                            self.settings.model.display(),
                            mistral::KEY_ENV
                        ),
                    })
                }
            }
        }
    }

    fn parakeet_missing(&self) -> VoiceError {
        match self.settings.speech_path() {
            Some(path) if !path.is_file() => VoiceError::MissingBinary {
                path: path.display().to_string(),
            },
            None => VoiceError::MissingBinary {
                path: format!(
                    "`speech` on PATH, or {}",
                    parakeet::dictation_dir().join("speech").display()
                ),
            },
            Some(_) => VoiceError::MissingModel {
                path: self.settings.model.display().to_string(),
            },
        }
    }

    /// One phrase. `session` is where the minutes go in the book; `partials`
    /// asks for `partial` calls while it is in flight (only a streaming model
    /// answers them).
    pub async fn transcribe(
        &self,
        pcm: &[i16],
        session: &str,
        partials: bool,
        partial: &mut (dyn FnMut(&str) + Send),
    ) -> Result<Hearing, VoiceError> {
        if pcm.is_empty() {
            return Ok(Hearing {
                text: String::new(),
                ear: self.engine().await.unwrap_or(Engine::Parakeet),
                ms: 0,
                seconds: 0.0,
            });
        }
        let started = Instant::now();
        let seconds = pcm.len() as f64 / f64::from(voice::SAMPLE_RATE);
        let route = self.route().await;
        let engine = self.engine_on(&route)?;
        let text = match engine {
            Engine::Parakeet => {
                let slot = Arc::clone(&self.worker);
                let spawn = Arc::clone(&self.spawn);
                let settings = self.settings.clone();
                let audio = pcm.to_vec();
                tokio::task::spawn_blocking(move || {
                    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.is_none() {
                        *guard = Some(spawn(&settings)?);
                    }
                    guard
                        .as_mut()
                        .expect("a worker was just placed here")
                        .transcribe(&audio, voice::SAMPLE_RATE, settings.phrase_timeout)
                })
                .await
                .map_err(|error| VoiceError::Died {
                    message: format!("the transcription task: {error}"),
                })??
            }
            Engine::Api => {
                let ear = self
                    .api_ear(&route)
                    .map(|ear| ear.with_http(self.http.clone()))?;
                let text = if partials {
                    ear.transcribe_pcm(pcm, partial).await?
                } else {
                    ear.transcribe_pcm(pcm, &mut |_| {}).await?
                };
                // What the provider charged, in the book, at this model's rate.
                voice::Transcription {
                    surface: SURFACE,
                    session_id: session,
                    provider: mistral::PROVIDER,
                    model: &self.settings.api_model,
                    seconds,
                    user: None,
                }
                .record();
                text
            }
        };
        Ok(Hearing {
            text: text.trim().to_string(),
            ear: engine,
            ms: started.elapsed().as_millis() as u64,
            seconds,
        })
    }

    /// Whether this server can hear a phrase **while** it is said. The
    /// provider's realtime model can; Parakeet needs the whole phrase.
    pub async fn hears_live(&self) -> bool {
        matches!(self.engine().await, Ok(Engine::Api))
            && self.settings.api_model.contains("realtime")
    }

    /// Opens the provider's live session for one phrase. `session` is where the
    /// minutes will be filed.
    pub async fn listen(&self, session: &str) -> Result<Live, VoiceError> {
        let route = self.route().await;
        let ear = self
            .api_ear(&route)
            .map(|ear| ear.with_http(self.http.clone()))?;
        Ok(Live {
            session: session.to_string(),
            model: self.settings.api_model.clone(),
            started: Instant::now(),
            seconds: 0.0,
            realtime: ear.open_realtime().await?,
        })
    }

    /// Ends the worker, if any: a restart or a stop of the server.
    pub fn close(&self) {
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut worker) = guard.take() {
            worker.kill();
        }
    }
}

/// A phrase the provider is hearing right now. Audio goes in as it is said and
/// [`Live::next`] answers the text so far, so a caller can send a partial before
/// the phrase exists.
pub struct Live {
    session: String,
    model: String,
    realtime: mistral::RealtimeSession,
    started: Instant,
    /// Seconds of audio sent: what the provider bills.
    seconds: f64,
}

impl Live {
    /// More of the phrase. Unpaced: the session splits it into frames.
    pub async fn push(&mut self, pcm: &[i16]) -> Result<(), VoiceError> {
        self.seconds += pcm.len() as f64 / f64::from(voice::SAMPLE_RATE);
        self.realtime.push(pcm).await
    }

    /// The person stopped talking: ask for the final text.
    pub async fn end_input(&mut self) -> Result<(), VoiceError> {
        self.realtime.end_input().await
    }

    /// The next thing the provider heard, or `None` if it went away.
    pub async fn next(&mut self) -> Result<Option<mistral::Delta>, VoiceError> {
        self.realtime.next().await
    }

    /// Files the minutes in the book and answers the phrase.
    pub fn finish(self, text: &str) -> Hearing {
        voice::Transcription {
            surface: SURFACE,
            session_id: &self.session,
            provider: mistral::PROVIDER,
            model: &self.model,
            seconds: self.seconds,
            user: None,
        }
        .record();
        Hearing {
            text: text.trim().to_string(),
            ear: Engine::Api,
            ms: self.started.elapsed().as_millis() as u64,
            seconds: self.seconds,
        }
    }
}

// ── the wire ────────────────────────────────────────────────────────────────

/// What a client posts a whole phrase in.
#[derive(Debug, Deserialize)]
pub struct TranscribeRequest {
    /// The audio: base64 of 16-bit PCM or of a WAV, as `format` says.
    pub audio: String,
    /// `pcm16` (the default) or `wav`.
    #[serde(default)]
    pub format: Option<String>,
    /// The conversation the minutes belong to.
    #[serde(default)]
    pub session: Option<String>,
}

/// What it answers.
#[derive(Debug, Serialize)]
pub struct TranscribeAnswer {
    pub text: String,
    pub ear: String,
    pub ms: u64,
}

#[derive(Debug, Serialize)]
pub struct TranscribeError {
    pub error: String,
}

fn status_of(error: &VoiceError) -> StatusCode {
    match error {
        VoiceError::MissingBinary { .. }
        | VoiceError::MissingModel { .. }
        | VoiceError::NoGpu
        | VoiceError::NoKey { .. }
        | VoiceError::Unavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
        VoiceError::Http { status, .. } if (400..500).contains(status) => {
            StatusCode::BAD_GATEWAY
        }
        VoiceError::Protocol { .. } => StatusCode::BAD_REQUEST,
        _ => StatusCode::BAD_GATEWAY,
    }
}

/// `POST /api/audio/transcribe`: one phrase, in and out. Bad audio is a 400 with
/// the reason; a missing ear is a 503 that names what to install.
pub async fn transcribe_handler(
    State(state): State<Arc<AppState>>,
    Json(request): Json<TranscribeRequest>,
) -> impl IntoResponse {
    let pcm = match decode_audio(&request.audio, request.format.as_deref()) {
        Ok(pcm) => pcm,
        Err(error) => {
            return (StatusCode::BAD_REQUEST, Json(TranscribeError { error: error.to_string() }))
                .into_response()
        }
    };
    let session = request
        .session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(UNNAMED_SESSION);
    match state
        .audio
        .transcribe(&pcm, session, false, &mut |_| {})
        .await
    {
        Ok(hearing) => (
            StatusCode::OK,
            Json(TranscribeAnswer {
                text: hearing.text,
                ear: hearing.ear.word().to_string(),
                ms: hearing.ms,
            }),
        )
            .into_response(),
        Err(error) => (
            status_of(&error),
            Json(TranscribeError {
                error: error.to_string(),
            }),
        )
            .into_response(),
    }
}

fn decode_audio(audio: &str, format: Option<&str>) -> Result<Vec<i16>, VoiceError> {
    let wav = matches!(format.unwrap_or("pcm16").trim(), "wav" | "wav16");
    if wav {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(audio.trim())
            .map_err(|error| VoiceError::Protocol {
                message: format!("the audio is not base64: {error}"),
            })?;
        voice::wav::decode(&bytes).ok_or_else(|| VoiceError::Protocol {
            message: "the audio is not a 16-bit PCM WAV".to_string(),
        })
    } else {
        voice::pcm_from_base64(audio.trim())
    }
}

/// `GET /api/audio/transcribe/stream`: the same phrase, chunk by chunk, with
/// `partial` frames while it is in flight when the engine can produce them.
pub async fn stream_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    let ear = Arc::clone(&state.audio);
    ws.on_upgrade(move |socket| handle_socket(socket, ear))
}

async fn handle_socket(mut socket: WebSocket, ear: Arc<AudioEar>) {
    let mut audio: Vec<i16> = Vec::new();
    let mut session = UNNAMED_SESSION.to_string();
    let mut partials = false;
    // The phrase the provider is hearing right now. Present only while the
    // client is still speaking and asked for partials: this is what makes the
    // stream a stream instead of a slow file upload.
    let mut live: Option<Live> = None;

    loop {
        // Two things can happen at once while a phrase is open: the microphone
        // sends more, or the provider hears something. Both are awaited
        // together so a partial leaves the moment it exists.
        enum Signal {
            Frame(Message),
            Shut,
            Heard(Result<Option<mistral::Delta>, VoiceError>),
        }
        let signal = {
            let heard = async {
                match live.as_mut() {
                    Some(live) => live.next().await,
                    None => std::future::pending::<Result<Option<mistral::Delta>, VoiceError>>().await,
                }
            };
            tokio::select! {
                frame = socket.recv() => match frame {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => Signal::Shut,
                    Some(Ok(frame)) => Signal::Frame(frame),
                },
                delta = heard => Signal::Heard(delta),
            }
        };

        let message = match signal {
            Signal::Shut => break,
            // A partial the provider made while the person was still talking.
            Signal::Heard(delta) => {
                match delta {
                    Ok(Some(mistral::Delta::Text(text))) => {
                        if send(&mut socket, wire::Event::Partial { text }).await.is_err() {
                            break;
                        }
                    }
                    Ok(Some(mistral::Delta::Done(_))) => {
                        // The phrase is over; the answer follows `end`, where
                        // the whole text is known.
                        live = None;
                    }
                    Ok(None) => live = None,
                    Err(error) => {
                        live = None;
                        let gone = wire::Event::Error {
                            message: error.to_string(),
                        };
                        if send(&mut socket, gone).await.is_err() {
                            break;
                        }
                    }
                }
                continue;
            }
            Signal::Frame(frame) => frame,
        };

        let text = match message {
            Message::Text(text) => text.to_string(),
            _ => continue,
        };
        let request = match serde_json::from_str::<wire::Request>(&text) {
            Ok(request) => request,
            Err(error) => {
                let error = VoiceError::Protocol {
                    message: format!("{error}: {text}"),
                };
                let _ = send(
                    &mut socket,
                    wire::Event::Error {
                        message: error.to_string(),
                    },
                )
                .await;
                continue;
            }
        };
        match request {
            wire::Request::Open {
                language: _,
                session: named,
                partials: wants,
            } => {
                partials = wants;
                if let Some(named) = named.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
                    session = named;
                }
                audio.clear();
                live = None;
                // Ask the provider to listen now, if there is one to ask: the
                // person starts talking in milliseconds.
                if partials && ear.hears_live().await {
                    match ear.listen(&session).await {
                        Ok(open) => live = Some(open),
                        // No provider, no key, no network: fall back to the
                        // buffer, and `end` will say what is missing.
                        Err(_) => live = None,
                    }
                }
            }
            wire::Request::Chunk { pcm } => match voice::pcm_from_base64(&pcm) {
                Ok(mut samples) => match live.as_mut() {
                    Some(open) => {
                        // Straight through, as it is said.
                        if let Err(error) = open.push(&samples).await {
                            let gone = wire::Event::Error {
                                message: error.to_string(),
                            };
                            live = None;
                            if send(&mut socket, gone).await.is_err() {
                                break;
                            }
                        }
                    }
                    None => audio.append(&mut samples),
                },
                Err(error) => {
                    let _ = send(
                        &mut socket,
                        wire::Event::Error {
                            message: error.to_string(),
                        },
                    )
                    .await;
                }
            },
            wire::Request::End => {
                let hearing = match live.take() {
                    // The provider heard it live: close the phrase and read the
                    // final text. Deltas are already gone to the client.
                    Some(mut open) => {
                        let outcome = match open.end_input().await {
                            Ok(()) => {
                                let mut text = String::new();
                                loop {
                                    match open.next().await {
                                        Ok(Some(mistral::Delta::Text(so_far))) => {
                                            text = so_far.clone();
                                            let partial = wire::Event::Partial { text: so_far };
                                            if send(&mut socket, partial).await.is_err() {
                                                return;
                                            }
                                        }
                                        Ok(Some(mistral::Delta::Done(whole))) => {
                                            text = whole;
                                            break;
                                        }
                                        Ok(None) | Err(_) => break,
                                    }
                                }
                                Ok(open.finish(&text))
                            }
                            Err(error) => Err(error),
                        };
                        outcome
                    }
                    None => {
                        let phrase = std::mem::take(&mut audio);
                        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<wire::Event>();
                        let hearing = {
                            let ear = Arc::clone(&ear);
                            let session = session.clone();
                            // The task owns the only sender: when it ends the
                            // channel closes and this loop ends with it.
                            let mut partial = move |text: &str| {
                                let _ = tx.send(wire::Event::Partial {
                                    text: text.to_string(),
                                });
                            };
                            let task = tokio::spawn(async move {
                                ear.transcribe(&phrase, &session, partials, &mut partial)
                                    .await
                            });
                            // Frames go out as they are made, not all at the end.
                            while let Some(event) = rx.recv().await {
                                let _ = send(&mut socket, event).await;
                            }
                            task.await.unwrap_or_else(|error| {
                                Err(VoiceError::Died {
                                    message: error.to_string(),
                                })
                            })
                        };
                        hearing
                    }
                };
                let event = match hearing {
                    Ok(hearing) => hearing.event(),
                    Err(error) => wire::Event::Error {
                        message: error.to_string(),
                    },
                };
                if send(&mut socket, event).await.is_err() {
                    break;
                }
            }
        }
    }
    // The microphone closed: nothing of this server's stays alive for nobody.
    // The worker is shared and stays; a phrase half-heard is dropped.
}

async fn send(socket: &mut WebSocket, event: wire::Event) -> Result<(), ()> {
    let text = serde_json::to_string(&event).map_err(|_| ())?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| ())
}

/// The routes, kept in a function of their own so a test can mount them without
/// the whole server. They go inside the account check in `main`.
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route(wire::FILE_PATH, post(transcribe_handler))
        .route(wire::STREAM_PATH, get(stream_handler))
        // A phrase is 32 kB a second; ten minutes of it (the retry buffer, the
        // design's own window) is 19 MB before base64. The default 2 MB would
        // answer 413 on the one path the feature is built for.
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::voice::parakeet::WorkerIo;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;
    use tower::ServiceExt;

    /// speech.cpp, answering from a script.
    struct FakeWorker {
        answers: VecDeque<String>,
        written: Arc<StdMutex<Vec<String>>>,
    }

    impl WorkerIo for FakeWorker {
        fn write_line(&mut self, line: &str) -> Result<(), VoiceError> {
            self.written.lock().unwrap().push(line.to_string());
            Ok(())
        }

        fn read_line(&mut self, _timeout: Duration) -> Result<String, VoiceError> {
            self.answers.pop_front().ok_or(VoiceError::Timeout { secs: 1 })
        }

        fn kill(&mut self) {}
    }

    fn settings(ear: EarChoice) -> AudioSettings {
        AudioSettings {
            ear,
            speech: None,
            model: parakeet::dictation_dir().join("nope.gguf"),
            device: "gpu".to_string(),
            api_model: mistral::FILE_MODEL.to_string(),
            api_base: "http://127.0.0.1:1/v1".to_string(),
            api_key: None,
            language: Some("es".to_string()),
            phrase_timeout: Duration::from_secs(2),
        }
    }

    /// An ear with a scripted worker and a phrase of 1 s of silence.
    fn ear_saying(lines: &[&str]) -> (Arc<AudioEar>, Arc<StdMutex<Vec<String>>>) {
        let written = Arc::new(StdMutex::new(Vec::new()));
        let worker = parakeet::SpeechWorker::with_io(Box::new(FakeWorker {
            answers: lines.iter().map(|line| line.to_string()).collect(),
            written: Arc::clone(&written),
        }));
        (Arc::new(AudioEar::with_worker(settings(EarChoice::Parakeet), worker)), written)
    }

    fn phrase() -> Vec<i16> {
        vec![0i16; voice::SAMPLE_RATE as usize]
    }

    /// The routes and the folder the state reads: the `TempDir` comes back so
    /// the caller keeps it alive for the whole test.
    fn app(ear: Arc<AudioEar>) -> (Router, tempfile::TempDir) {
        let worktrees = tempfile::tempdir().expect("temp");
        let mut state = crate::project_root_tests::test_state_with_worktrees_dir(worktrees.path());
        state.audio = ear;
        (router().with_state(Arc::new(state)), worktrees)
    }

    /// A whole phrase posted as PCM comes back as text, and the ear says who
    /// heard it. No socket, no WAV: the shortest case of the same protocol.
    #[tokio::test]
    async fn a_whole_phrase_posted_as_pcm_comes_back_as_text() {
        let (ear, written) = ear_saying(&[r#"{"type":"end","id":"p0","text":"arregla el test","stop":"complete"}"#]);
        let body = serde_json::json!({
            "audio": voice::pcm_to_base64(&phrase()),
            "session": "s1",
        });
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(wire::FILE_PATH)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let (router, _dir) = app(ear);
        let answer = router.oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(answer["text"], "arregla el test");
        assert_eq!(answer["ear"], "parakeet");
        assert!(
            written.lock().unwrap().iter().any(|line| line.contains("\"transcribe\"")),
            "the phrase went to the worker"
        );
    }

    /// A WAV is the same phrase in a container: the file mode of the design.
    #[tokio::test]
    async fn a_wav_is_the_same_phrase_in_a_container() {
        use base64::Engine as _;
        let (ear, _written) = ear_saying(&[r#"{"type":"end","id":"p0","text":"con wav"}"#]);
        let wav = base64::engine::general_purpose::STANDARD.encode(voice::wav::encode(&phrase()));
        let body = serde_json::json!({"audio": wav, "format": "wav"});
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(wire::FILE_PATH)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let (router, _dir) = app(ear);
        let answer = router.oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(answer["text"], "con wav");
    }

    /// Audio that is not base64 is the client's mistake, and the answer says so
    /// with a 400 instead of a 500.
    #[tokio::test]
    async fn audio_that_is_not_audio_is_a_four_hundred_with_the_reason() {
        let (ear, _written) = ear_saying(&[]);
        let body = serde_json::json!({"audio": "!!!"});
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(wire::FILE_PATH)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let (router, _dir) = app(ear);
        let answer = router.oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
    }

    /// No Parakeet here and no key: a 503 that names both, never a silent CPU
    /// decode and never a 500.
    #[tokio::test]
    async fn with_no_ear_at_all_the_answer_names_what_is_missing() {
        let ear = Arc::new(AudioEar::new(settings(EarChoice::Auto)));
        assert!(matches!(
            ear.engine().await,
            Err(VoiceError::Unavailable { .. })
        ));
        let body = serde_json::json!({"audio": voice::pcm_to_base64(&phrase())});
        let request = axum::http::Request::builder()
            .method("POST")
            .uri(wire::FILE_PATH)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let (router, _dir) = app(ear);
        let answer = router.oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let message = answer["error"].as_str().unwrap();
        assert!(message.contains("MISTRAL_API_KEY"), "names the key: {message}");
        assert!(
            message.contains("nope.gguf"),
            "and the model it looked for: {message}"
        );
    }

    /// What the provider saw on a phrase: whose key went out, and how the
    /// client introduced itself.
    #[derive(Default)]
    struct Heard {
        keys: Vec<String>,
        agents: Vec<String>,
    }

    /// A provider that answers a phrase and keeps the `Authorization` and the
    /// `User-Agent` of every call, so a test can see whose key went out and
    /// whether the client named itself.
    async fn fake_transcriber(seen: Arc<StdMutex<Heard>>) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/audio/transcriptions",
            post(move |headers: axum::http::HeaderMap| {
                let seen = Arc::clone(&seen);
                async move {
                    let key = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let agent = headers
                        .get(axum::http::header::USER_AGENT)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    {
                        let mut heard = seen.lock().unwrap();
                        heard.keys.push(key);
                        heard.agents.push(agent);
                    }
                    axum::Json(serde_json::json!({ "text": "por el proveedor" }))
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        addr
    }

    /// A server whose providers never change.
    struct FixedProviders(Option<MistralProvider>);

    #[async_trait::async_trait]
    impl ProviderKeys for FixedProviders {
        async fn mistral(&self) -> Option<MistralProvider> {
            self.0.clone()
        }
    }

    /// A server whose provider carries the key it has right now: the web edits
    /// that key while the server runs.
    struct LiveProviders {
        key: StdMutex<String>,
        base: String,
    }

    #[async_trait::async_trait]
    impl ProviderKeys for LiveProviders {
        async fn mistral(&self) -> Option<MistralProvider> {
            Some(MistralProvider {
                id: "mistral-1".to_string(),
                base_url: self.base.clone(),
                key: self.key.lock().unwrap().clone(),
            })
        }
    }

    /// No variable anywhere and a Mistral provider already configured: the
    /// phrase goes out with THAT key, to THAT address. Repeating in a variable
    /// what the person already typed is what kept the ear off.
    #[tokio::test]
    async fn a_configured_mistral_provider_is_the_key_the_ear_hears_with() {
        // The provider's minutes go to the active ledger, which is one per
        // process: this holds it while a phrase is billed.
        let _guard = blazer_common::ledger::activation_lock().lock().await;
        let seen = Arc::new(StdMutex::new(Heard::default()));
        let addr = fake_transcriber(Arc::clone(&seen)).await;
        let provider = MistralProvider {
            id: "mistral-1".to_string(),
            base_url: format!("http://{addr}/v1"),
            key: "the-providers-key".to_string(),
        };
        let ear = AudioEar::new(settings(EarChoice::Auto))
            .with_providers(Arc::new(FixedProviders(Some(provider))));

        assert_eq!(
            ear.engine().await.expect("the provider's key is a key"),
            Engine::Api
        );
        let hearing = ear
            .transcribe(&phrase(), "s1", false, &mut |_| {})
            .await
            .expect("the phrase goes out");
        assert_eq!(hearing.text, "por el proveedor");
        assert_eq!(hearing.ear, Engine::Api);
        assert_eq!(
            seen.lock().unwrap().keys.as_slice(),
            ["Bearer the-providers-key".to_string()],
            "the provider's own key went out"
        );
        assert_eq!(
            seen.lock().unwrap().agents.as_slice(),
            [blazer_common::llm::LLM_USER_AGENT.to_string()],
            "and the client named itself, like every other provider client"
        );
        assert_eq!(
            ear.route().await.provider.as_deref(),
            Some("mistral-1"),
            "and the provider it used can be named in the log"
        );
    }

    /// The variable, when it is there, is still the key, and the address it
    /// names travels with it.
    #[tokio::test]
    async fn the_variable_still_wins_over_the_provider() {
        // One more billed phrase: the ledger is the process's own.
        let _guard = blazer_common::ledger::activation_lock().lock().await;
        let seen = Arc::new(StdMutex::new(Heard::default()));
        let addr = fake_transcriber(Arc::clone(&seen)).await;
        let mut settings = settings(EarChoice::Api);
        settings.api_key = Some("the-environments-key".to_string());
        settings.api_base = format!("http://{addr}/v1");
        let provider = MistralProvider {
            id: "mistral-2".to_string(),
            // Nothing listens here: a key or an address from the provider would
            // send the phrase nowhere.
            base_url: "http://127.0.0.1:1/v1".to_string(),
            key: "the-providers-key".to_string(),
        };
        let ear = AudioEar::new(settings).with_providers(Arc::new(FixedProviders(Some(provider))));

        let hearing = ear
            .transcribe(&phrase(), "s1", false, &mut |_| {})
            .await
            .expect("the phrase goes out");
        assert_eq!(hearing.text, "por el proveedor");
        assert_eq!(
            seen.lock().unwrap().keys.as_slice(),
            ["Bearer the-environments-key".to_string()],
            "the variable won"
        );
        assert_eq!(
            ear.route().await.provider,
            None,
            "the log does not name a provider it did not use"
        );
    }

    /// A key edited on the web is the ear's on the next phrase: the environment
    /// is read once, the provider every time.
    #[tokio::test]
    async fn a_key_edited_while_the_server_runs_reaches_the_next_phrase() {
        // Two phrases, two lines in the active ledger: same reason as above.
        let _guard = blazer_common::ledger::activation_lock().lock().await;
        let seen = Arc::new(StdMutex::new(Heard::default()));
        let addr = fake_transcriber(Arc::clone(&seen)).await;
        let providers = Arc::new(LiveProviders {
            key: StdMutex::new("before-the-edit".to_string()),
            base: format!("http://{addr}/v1"),
        });
        let ear = AudioEar::new(settings(EarChoice::Api))
            .with_providers(Arc::clone(&providers) as Arc<dyn ProviderKeys>);

        ear.transcribe(&phrase(), "s1", false, &mut |_| {})
            .await
            .expect("the first phrase");
        *providers.key.lock().unwrap() = "after-the-edit".to_string();
        ear.transcribe(&phrase(), "s2", false, &mut |_| {})
            .await
            .expect("the second phrase");

        assert_eq!(
            seen.lock().unwrap().keys.as_slice(),
            [
                "Bearer before-the-edit".to_string(),
                "Bearer after-the-edit".to_string()
            ],
            "no restart between the two"
        );
    }

    /// Which configured provider is Mistral's, and which one wins when there are
    /// several: the first of the server's own order, and only the ones that can
    /// be dialed.
    #[test]
    fn the_first_mistral_provider_with_a_key_is_the_one() {
        let at = |base_url: &str, key: Option<&str>| LlmConfig {
            base_url: base_url.to_string(),
            api_key: key.map(str::to_string),
            ..LlmConfig::default()
        };
        let mut providers = std::collections::BTreeMap::new();
        // Someone's local llama.cpp: nothing to do with Mistral's audio.
        providers.insert(
            "local".to_string(),
            at("http://localhost:8081", Some("nope")),
        );
        // Named after the vendor, pointed at its address.
        providers.insert(
            "mistral-1".to_string(),
            at("https://api.mistral.ai/v1", Some("the-first-key")),
        );
        providers.insert(
            "mistral-2".to_string(),
            at("https://api.mistral.ai/v1", Some("the-second-key")),
        );

        let chosen = mistral_provider(providers.iter().map(|(id, config)| (id.as_str(), config)));
        assert_eq!(
            chosen,
            Some(MistralProvider {
                id: "mistral-1".to_string(),
                base_url: "https://api.mistral.ai/v1".to_string(),
                key: "the-first-key".to_string(),
            }),
            "the first in the server's order, not the second and never the local one"
        );

        // A provider named after nothing but pointing at Mistral's address is
        // Mistral's: the address is what says so.
        let mut anywhere = std::collections::BTreeMap::new();
        anywhere.insert(
            "voxtral-proxy".to_string(),
            at("https://api.mistral.ai/v1", Some("proxy-key")),
        );
        let chosen = mistral_provider(anywhere.iter().map(|(id, config)| (id.as_str(), config)));
        assert_eq!(
            chosen.map(|provider| provider.id),
            Some("voxtral-proxy".to_string())
        );

        // One that says Mistral and has no key is not one the ear can use, and
        // does not hide the next one.
        let mut keyless = std::collections::BTreeMap::new();
        keyless.insert(
            "mistral-a".to_string(),
            at("https://api.mistral.ai/v1", None),
        );

        keyless.insert(
            "mistral-b".to_string(),
            at("https://api.mistral.ai/v1", Some("the-b-key")),
        );
        let chosen = mistral_provider(keyless.iter().map(|(id, config)| (id.as_str(), config)));
        assert_eq!(
            chosen.map(|provider| provider.id),
            Some("mistral-b".to_string())
        );

        // Switched off is not chosen: the key stays and nothing dials it.
        let mut off = std::collections::BTreeMap::new();
        off.insert(
            "mistral-1".to_string(),
            LlmConfig {
                enabled: Some(false),
                ..at("https://api.mistral.ai/v1", Some("the-key"))
            },
        );
        assert_eq!(
            mistral_provider(off.iter().map(|(id, config)| (id.as_str(), config))),
            None
        );
    }

    /// A line that names the provider a phrase heard with never carries the key:
    /// the startup log is the one place a deployment reads this back.
    #[test]
    fn naming_the_provider_never_prints_its_key() {
        let provider = MistralProvider {
            id: "mistral-1".to_string(),
            base_url: "https://api.mistral.ai/v1".to_string(),
            key: "sk-live-0123456789abcdef".to_string(),
        };
        let line = format!("{provider:?}");
        assert!(line.contains("mistral-1"), "it names the provider: {line}");
        assert!(!line.contains("sk-live"), "and not the key: {line}");

        let route = Route {
            key: Some("sk-live-0123456789abcdef".to_string()),
            base: "https://api.mistral.ai/v1".to_string(),
            provider: Some("mistral-1".to_string()),
        };
        let line = format!("{route:?}");
        assert!(line.contains("keyed: true"), "it says there is a key: {line}");
        assert!(!line.contains("sk-live"), "and not which one: {line}");
    }

    /// One Parakeet for every client: the factory is asked once, and the second
    /// phrase rides the same worker.
    #[tokio::test]
    async fn one_worker_serves_every_phrase_and_every_client() {
        let calls = Arc::new(AtomicUsize::new(0));
        let spawn: WorkerFactory = {
            let calls = Arc::clone(&calls);
            Arc::new(move |_settings: &AudioSettings| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(parakeet::SpeechWorker::with_io(Box::new(FakeWorker {
                    answers: VecDeque::from(vec![
                        r#"{"type":"end","id":"p0","text":"uno"}"#.to_string(),
                        r#"{"type":"end","id":"p1","text":"dos"}"#.to_string(),
                    ]),
                    written: Arc::new(StdMutex::new(Vec::new())),
                })))
            })
        };
        let ear = AudioEar::with_spawn(settings(EarChoice::Parakeet), spawn);
        let first = ear
            .transcribe(&phrase(), "s1", false, &mut |_| {})
            .await
            .expect("first");
        let second = ear
            .transcribe(&phrase(), "s2", false, &mut |_| {})
            .await
            .expect("second");
        assert_eq!(first.text, "uno");
        assert_eq!(second.text, "dos");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one process, both clients");
        ear.close();
    }

    /// The minutes of a provider transcription land in the server's book, with
    /// the model's rate; the Parakeet's own cost nothing and write nothing.
    #[tokio::test]
    async fn the_providers_minutes_land_in_the_servers_ledger() {
        let _guard = blazer_common::ledger::activation_lock().lock().await;
        let dir = tempfile::tempdir().expect("temp");
        blazer_common::ledger::activate(dir.path());
        // A fake provider on the loopback: a WAV in, `{text}` out.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let app = Router::new().route(
                "/v1/audio/transcriptions",
                post(|| async {
                    axum::Json(serde_json::json!({"text": "por la api"}))
                }),
            );
            let _ = axum::serve(listener, app).await;
        });

        let mut settings = settings(EarChoice::Api);
        settings.api_key = Some("test-key".to_string());
        settings.api_base = format!("http://{addr}/v1");
        settings.api_model = mistral::FILE_MODEL.to_string();
        let ear = AudioEar::new(settings);
        let hearing = ear
            .transcribe(&phrase(), "sess-1", false, &mut |_| {})
            .await
            .expect("the provider answers");
        assert_eq!(hearing.text, "por la api");
        assert_eq!(hearing.ear, Engine::Api);

        let entries = blazer_common::ledger::Ledger::new(dir.path()).read_all();
        blazer_common::ledger::deactivate();
        assert_eq!(entries.len(), 1, "one line for one phrase");
        let entry = &entries[0];
        assert_eq!(entry.modality, blazer_common::ledger::Modality::Audio);
        assert_eq!(entry.surface, SURFACE);
        assert_eq!(entry.session_id, "sess-1");
        assert_eq!(entry.unit.as_deref(), Some("minute"));
        assert!(
            (entry.units.unwrap() - 1.0 / 60.0).abs() < 1e-9,
            "one second of audio is a sixtieth of a minute"
        );
        assert!(entry.cost_usd.unwrap() > 0.0);
    }

    /// A Voxtral realtime that answers the documented frames, and answers the
    /// **first** chunk straight away: a provider that hears while you speak.
    async fn fake_voxtral(mut socket: WebSocket) {
        let _ = socket
            .send(Message::Text(
                r#"{"type":"session.created"}"#.into(),
            ))
            .await;
        let mut frames = 0;
        while let Some(Ok(message)) = socket.recv().await {
            let Message::Text(text) = message else {
                continue;
            };
            let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
            match value["type"].as_str() {
                Some("input_audio.append") => {
                    frames += 1;
                    if frames == 1 {
                        // Nothing has ended and the text is already here.
                        let _ = socket
                            .send(Message::Text(
                                r#"{"type":"transcription.text.delta","text":"hola "}"#
                                    .into(),
                            ))
                            .await;
                    }
                }
                Some("input_audio.end") => {
                    for frame in [
                        r#"{"type":"transcription.text.delta","text":"mundo"}"#,
                        r#"{"type":"transcription.done","text":"hola mundo"}"#,
                    ] {
                        let _ = socket.send(Message::Text(frame.into())).await;
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    /// Chunks go in while the person speaks and **partial text comes back
    /// before the phrase is over** — the reason the endpoint is a stream and not
    /// only an upload. The provider here is a fake that speaks Voxtral's frames,
    /// so the whole path is exercised: socket in, socket out, partials between.
    #[tokio::test]
    async fn the_stream_answers_partial_text_before_the_phrase_ends() {
        use futures::{SinkExt, StreamExt};

        // The provider, on the loopback.
        let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider_addr = provider.local_addr().unwrap();
        let provider_app = Router::new().route(
            "/v1/audio/transcriptions/realtime",
            get(|ws: WebSocketUpgrade| async move { ws.on_upgrade(fake_voxtral) }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(provider, provider_app).await;
        });

        let mut settings = settings(EarChoice::Api);
        settings.api_key = Some("test-key".to_string());
        settings.api_base = format!("http://{provider_addr}/v1");
        settings.api_model = mistral::REALTIME_MODEL.to_string();
        let ear = Arc::new(AudioEar::new(settings));

        // The server's own socket.
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server.local_addr().unwrap();
        let (router, _dir) = app(Arc::clone(&ear));
        tokio::spawn(async move {
            let _ = axum::serve(server, router).await;
        });

        let url = format!("ws://{server_addr}{}", wire::STREAM_PATH);
        let (mut socket, _) = tokio_tungstenite::connect_async(url).await.expect("the ear's socket");
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::json!({
                    "type": "open",
                    "language": "es",
                    "session": "s9",
                    "partials": true,
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();

        let pcm = phrase();
        let (first, rest) = pcm.split_at(pcm.len() / 2);
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::to_string(&wire::Request::chunk(first))
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();

        // The microphone has not stopped and `end` has not been sent: the text
        // is already coming back. A file upload cannot do this.
        let early = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .expect("a partial before the phrase ends")
            .expect("a frame")
            .expect("a good frame");
        let tokio_tungstenite::tungstenite::Message::Text(early) = early else {
            panic!("expected text, got {early:?}");
        };
        let early: wire::Event = serde_json::from_str(&early).unwrap();
        assert_eq!(
            early,
            wire::Event::Partial {
                // Each partial is the phrase so far, trimmed: it replaces the
                // previous one on screen instead of being appended to it.
                text: "hola".to_string()
            }
        );

        // Now stop talking.
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::to_string(&wire::Request::chunk(rest))
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                serde_json::json!({"type": "end"}).to_string().into(),
            ))
            .await
            .unwrap();

        let mut events = Vec::new();
        while let Some(Ok(message)) = socket.next().await {
            let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
                continue;
            };
            let event: wire::Event = serde_json::from_str(&text).expect("a wire event");
            let done = matches!(event, wire::Event::Done { .. } | wire::Event::Error { .. });
            events.push(event);
            if done {
                break;
            }
        }
        let partials: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                wire::Event::Partial { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            partials,
            vec!["hola mundo"],
            "the delta after `end` still reaches the client: {events:?}"
        );
        match events.last() {
            Some(wire::Event::Done { text, ear, .. }) => {
                assert_eq!(text, "hola mundo");
                assert_eq!(ear, "api");
            }
            other => panic!("expected a done, got {other:?}"),
        }
        ear.close();
    }

    /// The settings come from the environment a deployment sets, and a blank
    /// value does not take a default away.
    #[test]
    fn the_environment_says_which_ear_and_where() {
        let env = |name: &str| match name {
            "BLAZER_AUDIO_EAR" => Some("api".to_string()),
            "BLAZER_AUDIO_MODEL" => Some("/models/parakeet.gguf".to_string()),
            "BLAZER_AUDIO_API_KEY" => Some("   ".to_string()),
            "MISTRAL_API_KEY" => Some("from-the-env".to_string()),
            _ => None,
        };
        let settings = AudioSettings::from_lookup(&env);
        assert_eq!(settings.ear, EarChoice::Api);
        assert_eq!(settings.model, PathBuf::from("/models/parakeet.gguf"));
        assert_eq!(settings.api_key.as_deref(), Some("from-the-env"), "blank is unset");
        assert_eq!(settings.language.as_deref(), Some("es"));
    }
}
