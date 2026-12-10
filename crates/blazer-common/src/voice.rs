//! The ear: audio in, text out, whoever does the listening.
//!
//! Three ways to hear a phrase, and this module holds the two that are not a
//! process on the same machine:
//!
//! - [`wire`] is the protocol a client speaks to a server's ear, by JSON frame
//!   and not by crate: the web's dictation (lote 138), voice-to-voice (lote 141)
//!   and Argos all use this, and none of them has to link Blazer's TUI to do it.
//!   A phrase sent whole is the same endpoint with one `chunk` and one `end`:
//!   the file mode is the streaming mode's shortest case.
//! - [`mistral`] talks to Voxtral: realtime by WebSocket (partial text while the
//!   phrase is in flight) and Mini Transcribe by file (`POST
//!   /audio/transcriptions`). Both are priced here, by the minute, because that
//!   is what the ledger has to bill.
//! - [`parakeet`] is speech.cpp's worker protocol, the same one the TUI's local
//!   ear uses (`crates/blazer-client/src/dictation/local_ear.rs`, lote 143). It
//!   lives here so the server can keep **one** Parakeet loaded for every client
//!   without a second copy of the wire shape.
//!
//! Nothing in this module decides where the audio goes: the caller chooses the
//! ear, and [`crate::ledger`] keeps the minutes it cost.

use std::fmt;

/// Everything the ear hears is this, mono, 16 bits, little endian.
pub const SAMPLE_RATE: u32 = 16_000;

/// A transcription that could not be made. The variants name what a person has
/// to fix (a file, a key, a provider that said no), never "error".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceError {
    /// speech.cpp's binary is not where the configuration says.
    MissingBinary { path: String },
    /// The Parakeet GGUF is not there.
    MissingModel { path: String },
    /// No GPU, and the local ear was asked for one: never silently slow.
    NoGpu,
    /// speech.cpp refused the request, in its own words.
    Refused { message: String },
    /// The worker died in the middle.
    Died { message: String },
    /// It answered something the protocol does not have.
    Protocol { message: String },
    /// It did not answer in time.
    Timeout { secs: u64 },
    /// The request was cancelled.
    Cancelled,
    /// There is no key to call the provider with; `name` is the variable.
    NoKey { name: String },
    /// The provider answered with a status that is not 2xx.
    Http { status: u16, message: String },
    /// The socket, the name lookup or the TLS failed: no HTTP status involved.
    Network { message: String },
    /// The path is not available here (no Parakeet and no key).
    Unavailable { message: String },
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBinary { path } => write!(f, "missing speech binary: {path}"),
            Self::MissingModel { path } => write!(f, "missing model: {path}"),
            Self::NoGpu => write!(f, "speech.cpp sees no GPU"),
            Self::Refused { message } => write!(f, "refused: {message}"),
            Self::Died { message } => write!(f, "it stopped: {message}"),
            Self::Protocol { message } => write!(f, "unexpected answer: {message}"),
            Self::Timeout { secs } => write!(f, "no answer in {secs} s"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::NoKey { name } => write!(f, "no key in {name}"),
            Self::Http { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::Network { message } => write!(f, "the network said no: {message}"),
            Self::Unavailable { message } => write!(f, "not available: {message}"),
        }
    }
}

impl std::error::Error for VoiceError {}

/// 16-bit PCM as base64, which is how the wire and the provider both carry it.
pub fn pcm_to_base64(pcm: &[i16]) -> String {
    use base64::Engine as _;
    let mut bytes = Vec::with_capacity(pcm.len() * 2);
    for sample in pcm {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The inverse, for a server that receives a client's phrase.
pub fn pcm_from_base64(text: &str) -> Result<Vec<i16>, VoiceError> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(|error| VoiceError::Protocol {
            message: format!("the audio is not base64: {error}"),
        })?;
    if bytes.len() % 2 != 0 {
        return Err(VoiceError::Protocol {
            message: "the audio has half a sample".to_string(),
        });
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect())
}

/// A WAV file of one phrase, so a provider that wants a container gets one.
///
/// 44 bytes of header, which is what a WAV is for our purposes: PCM 16 bits,
/// one channel, [`SAMPLE_RATE`]. Nothing here writes a RIFF chunk anyone would
/// have to parse with a library.
pub mod wav {
    use super::SAMPLE_RATE;

    /// The bytes of a `.wav` with this audio inside.
    pub fn encode(pcm: &[i16]) -> Vec<u8> {
        encode_with(pcm, SAMPLE_RATE)
    }

    /// [`encode`] at another rate, for the tests that read it back.
    pub fn encode_with(pcm: &[i16], sample_rate: u32) -> Vec<u8> {
        let data_len = (pcm.len() * 2) as u32;
        let byte_rate = sample_rate * 2;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes()); // block align
        out.extend_from_slice(&16u16.to_le_bytes()); // bits
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for sample in pcm {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    /// The audio back, when the bytes are a WAV this module wrote (or any
    /// others of the same shape). `None` is "not a WAV this understands".
    pub fn decode(bytes: &[u8]) -> Option<Vec<i16>> {
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return None;
        }
        let data = bytes.windows(4).position(|w| w == b"data")? + 4;
        let len = u32::from_le_bytes(bytes.get(data..data + 4)?.try_into().ok()?) as usize;
        let pcm = bytes.get(data + 4..data + 4 + len)?;
        Some(
            pcm.chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect(),
        )
    }
}

/// The protocol between a client and a server's ear.
///
/// One JSON object per frame, in both directions, and the same one for a
/// WebSocket and for the file endpoint: a client that wants to send a whole
/// phrase sends `chunk` then `end`, and one that sends it while speaking sends
/// many `chunk`s. The server answers `partial` when its ear can (Voxtral
/// realtime) and always `done` or `error` at the end.
pub mod wire {
    use serde::{Deserialize, Serialize};

    /// Where a phrase goes as a file (or as one body of PCM).
    pub const FILE_PATH: &str = "/api/audio/transcribe";
    /// Where the chunks go while the person is speaking (WebSocket).
    pub const STREAM_PATH: &str = "/api/audio/transcribe/stream";

    /// What the client sends.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum Request {
        /// Once, before the audio: what to hear, and in which language.
        Open {
            /// `es`, `en`… `None` lets the provider decide.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            language: Option<String>,
            /// The session this dictation belongs to, so the minutes land in
            /// the ledger under the conversation that spent them.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            session: Option<String>,
            /// Whether the client wants `partial` frames. A batch ear (Parakeet)
            /// ignores it; a streaming one (Voxtral realtime) obeys.
            #[serde(default)]
            partials: bool,
        },
        /// 16-bit little endian PCM, base64. Any length.
        Chunk { pcm: String },
        /// The phrase is over: answer with `done`.
        End,
    }

    impl Request {
        /// A chunk carrying this audio.
        pub fn chunk(pcm: &[i16]) -> Self {
            Self::Chunk {
                pcm: super::pcm_to_base64(pcm),
            }
        }
    }

    /// What the server answers.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    pub enum Event {
        /// The text so far. Replaces the previous partial; the person sees it
        /// greyed until the phrase closes.
        Partial { text: String },
        /// The phrase, done. `ear` names who heard it (`parakeet`, `api`).
        Done {
            text: String,
            ear: String,
            #[serde(default)]
            ms: u64,
        },
        /// It could not be done, in words a person reads.
        Error { message: String },
    }
}

/// Voxtral, by the minute.
pub mod mistral {
    use super::{pcm_to_base64, wav, VoiceError, SAMPLE_RATE};
    use std::time::Duration;

    /// Mini Transcribe by file: the cheapest, no partials.
    pub const FILE_MODEL: &str = "voxtral-mini-transcribe-3";
    /// Realtime: partials while the phrase is in flight, twice the price.
    pub const REALTIME_MODEL: &str = "voxtral-mini-transcribe-realtime-3";
    /// Where a key is looked for when nobody says otherwise.
    pub const KEY_ENV: &str = "MISTRAL_API_KEY";
    /// The provider's own name in the ledger.
    pub const PROVIDER: &str = "mistral";

    /// USD per minute of audio, from the lot-2 report (measured 03-12-2026).
    pub fn price_per_minute(model: &str) -> Option<f64> {
        match model {
            FILE_MODEL | "voxtral-small-transcribe-3" => Some(0.0035),
            REALTIME_MODEL => Some(0.008),
            _ => None,
        }
    }

    /// What `seconds` of audio cost on `model`, or `None` when unpriced.
    pub fn cost_usd(model: &str, seconds: f64) -> Option<f64> {
        price_per_minute(model).map(|price| price * (seconds / 60.0))
    }

    /// One provider, two ways to hear.
    pub struct MistralEar {
        pub base_url: String,
        pub api_key: String,
        pub model: String,
        pub language: Option<String>,
        pub timeout: Duration,
        http: reqwest::Client,
    }

    impl MistralEar {
        /// An ear with the panel's defaults: realtime, Spanish, 60 s.
        pub fn new(api_key: impl Into<String>) -> Self {
            Self {
                base_url: "https://api.mistral.ai/v1".to_string(),
                api_key: api_key.into(),
                model: REALTIME_MODEL.to_string(),
                language: Some("es".to_string()),
                timeout: Duration::from_secs(60),
                http: crate::llm::provider_client_builder()
                    .build()
                    .unwrap_or_default(),
            }
        }

        /// The file model instead of the realtime one.
        pub fn with_model(mut self, model: impl Into<String>) -> Self {
            self.model = model.into();
            self
        }

        /// Another host — a proxy, or the fake of a test.
        pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
            self.base_url = base_url.into();
            self
        }

        /// A client of the caller's, so a server that hears a phrase every few
        /// seconds keeps one connection pool instead of one per phrase.
        pub fn with_http(mut self, http: reqwest::Client) -> Self {
            self.http = http;
            self
        }

        /// The language the provider should expect.
        pub fn with_language(mut self, language: Option<String>) -> Self {
            self.language = language;
            self
        }

        /// How long a phrase may take on the wire.
        pub fn with_timeout(mut self, timeout: Duration) -> Self {
            self.timeout = timeout;
            self
        }

        /// Whether this model streams partials. Realtime does; file does not.
        pub fn streams(&self) -> bool {
            self.model.contains("realtime")
        }

        /// One phrase of 16 kHz mono PCM. A streaming model calls `partial` with
        /// the text so far; the return value is the whole phrase.
        pub async fn transcribe_pcm(
            &self,
            pcm: &[i16],
            partial: &mut (dyn FnMut(&str) + Send),
        ) -> Result<String, VoiceError> {
            if self.streams() {
                self.realtime(pcm, partial).await
            } else {
                let text = self.file(&wav::encode(pcm)).await?;
                Ok(text)
            }
        }

        /// One WAV, through `POST /audio/transcriptions`.
        pub async fn file(&self, wav_bytes: &[u8]) -> Result<String, VoiceError> {
            let url = format!("{}/audio/transcriptions", self.base_url.trim_end_matches('/'));
            let part = reqwest::multipart::Part::bytes(wav_bytes.to_vec())
                .file_name("phrase.wav")
                .mime_str("audio/wav")
                .map_err(|error| VoiceError::Protocol {
                    message: error.to_string(),
                })?;
            let mut form = reqwest::multipart::Form::new()
                .part("file", part)
                .text("model", self.model.clone())
                .text("response_format", "json");
            if let Some(language) = &self.language {
                form = form.text("language", language.clone());
            }
            let answer = self
                .http
                .post(&url)
                .bearer_auth(&self.api_key)
                .multipart(form)
                .timeout(self.timeout)
                .send()
                .await
                .map_err(network)?;
            let status = answer.status();
            let body = answer.text().await.map_err(network)?;
            if !status.is_success() {
                return Err(if status.as_u16() == 401 || status.as_u16() == 403 {
                    VoiceError::NoKey {
                        name: super::mistral::KEY_ENV.to_string(),
                    }
                } else {
                    VoiceError::Http {
                        status: status.as_u16(),
                        message: trim(&body),
                    }
                });
            }
            let value: serde_json::Value =
                serde_json::from_str(&body).map_err(|error| VoiceError::Protocol {
                    message: format!("{error}: {}", trim(&body)),
                })?;
            text_of(&value).ok_or_else(|| VoiceError::Protocol {
                message: format!("no text in {}", trim(&body)),
            })
        }

        /// One phrase through the realtime WebSocket, partials included.
        async fn realtime(
            &self,
            pcm: &[i16],
            partial: &mut (dyn FnMut(&str) + Send),
        ) -> Result<String, VoiceError> {
            let mut session = self.open_realtime().await?;
            session.push(pcm).await?;
            session.end_input().await?;
            let text = loop {
                match session.next().await? {
                    Some(Delta::Text(text)) => partial(&text),
                    Some(Delta::Done(text)) => break text,
                    None => {
                        return Err(VoiceError::Network {
                            message: "the provider closed without a transcription".to_string(),
                        })
                    }
                }
            };
            Ok(text.trim().to_string())
        }

        /// Opens a realtime session and leaves it open: chunks go in as they are
        /// said, [`Delta`]s come out as they are heard.
        ///
        /// This is what a server endpoint wants, because the phrase is not over
        /// when the socket opens: the caller pumps both sides and the person
        /// reads the text while speaking. [`MistralEar::transcribe_pcm`] is this
        /// same session with all the audio pushed at once.
        pub async fn open_realtime(&self) -> Result<RealtimeSession, VoiceError> {
            use tokio_tungstenite::tungstenite::client::IntoClientRequest;

            let url = format!(
                "{}/audio/transcriptions/realtime?model={}",
                self.ws_base(),
                self.model
            );
            let mut request = url.into_client_request().map_err(|error| VoiceError::Protocol {
                message: error.to_string(),
            })?;
            request.headers_mut().insert(
                "Authorization",
                format!("Bearer {}", self.api_key)
                    .parse()
                    .map_err(|_| VoiceError::Protocol {
                        message: "the key is not a header value".to_string(),
                    })?,
            );
            let (mut socket, _) =
                tokio::time::timeout(self.timeout, tokio_tungstenite::connect_async(request))
                    .await
                    .map_err(|_| VoiceError::Timeout {
                        secs: self.timeout.as_secs(),
                    })?
                    .map_err(network)?;

            // The handshake, then the session's shape.
            let _ = read_json(&mut socket, self.timeout).await?;
            let update = serde_json::json!({
                "type": "session.update",
                "session": {
                    "audio_format": {"encoding": "pcm_s16le", "sample_rate": SAMPLE_RATE},
                    "language": self.language.clone(),
                },
            });
            send_json(&mut socket, &update).await?;
            Ok(RealtimeSession {
                socket,
                timeout: self.timeout,
                text: String::new(),
            })
        }

        /// `wss://` for an https base, `ws://` for an http one (the fake of a
        /// test, or a proxy on the LAN).
        fn ws_base(&self) -> String {
            let base = self.base_url.trim_end_matches('/');
            match base.strip_prefix("https://") {
                Some(rest) => format!("wss://{rest}"),
                None => match base.strip_prefix("http://") {
                    Some(rest) => format!("ws://{rest}"),
                    None => base.to_string(),
                },
            }
        }

    }

    /// What a live session says as it goes: the text so far, or the phrase.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Delta {
        /// The text so far, replacing the previous one.
        Text(String),
        /// The phrase, done.
        Done(String),
    }

    /// A realtime session left open, so a server can feed it while the person
    /// speaks and forward the text as it is heard.
    pub struct RealtimeSession {
        socket: tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        timeout: Duration,
        /// The text this session has heard so far.
        text: String,
    }

    impl RealtimeSession {
        /// 16-bit PCM, 16 kHz, as much as the caller has. The provider takes it
        /// in frames; this splits it.
        pub async fn push(&mut self, pcm: &[i16]) -> Result<(), VoiceError> {
            // 200 ms a frame: the provider's own example cadence, and small
            // enough that a phrase is heard while it is still being said.
            for block in pcm.chunks((SAMPLE_RATE as usize / 5).max(1)) {
                let frame = serde_json::json!({
                    "type": "input_audio.append",
                    "audio": pcm_to_base64(block),
                });
                send_json(&mut self.socket, &frame).await?;
            }
            Ok(())
        }

        /// The phrase is over: ask for the final text.
        pub async fn end_input(&mut self) -> Result<(), VoiceError> {
            send_json(
                &mut self.socket,
                &serde_json::json!({"type": "input_audio.end"}),
            )
            .await
        }

        /// The next thing the provider says, with `Text` already accumulated.
        /// `Ok(None)` is a socket that closed without a transcription.
        pub async fn next(&mut self) -> Result<Option<Delta>, VoiceError> {
            loop {
                let Some(value) = next_json(&mut self.socket, self.timeout).await? else {
                    return Ok(None);
                };
                match value.get("type").and_then(|t| t.as_str()) {
                    Some("transcription.text.delta") => {
                        if let Some(delta) = value.get("text").and_then(|t| t.as_str()) {
                            self.text.push_str(delta);
                            return Ok(Some(Delta::Text(self.text.trim().to_string())));
                        }
                    }
                    Some("transcription.done") => {
                        if let Some(whole) = value.get("text").and_then(|t| t.as_str()) {
                            if !whole.is_empty() {
                                self.text = whole.to_string();
                            }
                        }
                        let _ = self.socket.close(None).await;
                        return Ok(Some(Delta::Done(self.text.trim().to_string())));
                    }
                    Some("error") => {
                        let message = value
                            .get("error")
                            .map(|error| error.to_string())
                            .unwrap_or_else(|| value.to_string());
                        let _ = self.socket.close(None).await;
                        return Err(VoiceError::Http {
                            status: 0,
                            message: trim(&message),
                        });
                    }
                    _ => continue,
                }
            }
        }
    }

    /// The text of a transcription answer, whichever of the shapes it has:
    /// `{text}`, `{transcription:{text}}`, or a list of segments.
    pub fn text_of(value: &serde_json::Value) -> Option<String> {
        if let Some(text) = value.as_str() {
            return Some(text.to_string()).filter(|text| !text.trim().is_empty());
        }
        for key in ["text", "transcription", "transcript", "result"] {
            match value.get(key) {
                Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                    return Some(text.clone())
                }
                Some(inner @ serde_json::Value::Object(_)) => {
                    if let Some(text) = inner.get("text").and_then(|t| t.as_str()) {
                        if !text.trim().is_empty() {
                            return Some(text.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        for key in ["results", "segments"] {
            if let Some(list) = value.get(key).and_then(|v| v.as_array()) {
                let joined = list
                    .iter()
                    .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !joined.trim().is_empty() {
                    return Some(joined);
                }
            }
        }
        None
    }

    async fn send_json<S>(socket: &mut S, value: &serde_json::Value) -> Result<(), VoiceError>
    where
        S: futures::Sink<
                tokio_tungstenite::tungstenite::Message,
                Error = tokio_tungstenite::tungstenite::Error,
            > + Unpin,
    {
        use futures::SinkExt;
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                value.to_string().into(),
            ))
            .await
            .map_err(network)
    }

    async fn read_json<S>(
        socket: &mut S,
        timeout: Duration,
    ) -> Result<serde_json::Value, VoiceError>
    where
        S: futures::Stream<
                Item = Result<
                    tokio_tungstenite::tungstenite::Message,
                    tokio_tungstenite::tungstenite::Error,
                >,
            > + Unpin,
    {
        next_json(socket, timeout)
            .await?
            .ok_or_else(|| VoiceError::Network {
                message: "the socket closed".to_string(),
            })
    }

    /// The next JSON frame, or `None` when the socket closed cleanly.
    async fn next_json<S>(
        socket: &mut S,
        timeout: Duration,
    ) -> Result<Option<serde_json::Value>, VoiceError>
    where
        S: futures::Stream<
                Item = Result<
                    tokio_tungstenite::tungstenite::Message,
                    tokio_tungstenite::tungstenite::Error,
                >,
            > + Unpin,
    {
        use futures::StreamExt;
        loop {
            let message = tokio::time::timeout(timeout, socket.next())
                .await
                .map_err(|_| VoiceError::Timeout {
                    secs: timeout.as_secs(),
                })?;
            let Some(message) = message else {
                return Ok(None);
            };
            let message = message.map_err(network)?;
            let text = match message {
                tokio_tungstenite::tungstenite::Message::Text(text) => text.to_string(),
                tokio_tungstenite::tungstenite::Message::Binary(bytes) => {
                    String::from_utf8_lossy(&bytes).to_string()
                }
                tokio_tungstenite::tungstenite::Message::Close(_) => return Ok(None),
                _ => continue,
            };
            return serde_json::from_str(&text)
                .map(Some)
                .map_err(|error| VoiceError::Protocol {
                    message: format!("{error}: {}", trim(&text)),
                });
        }
    }

    fn trim(text: &str) -> String {
        let text = text.trim();
        text.chars().take(200).collect()
    }

    fn network<E: std::fmt::Display>(error: E) -> VoiceError {
        VoiceError::Network {
            message: error.to_string(),
        }
    }
}

/// speech.cpp's worker: the protocol lot 143 wrote for the TUI's local ear, and
/// the one the server runs to keep a single Parakeet for every client.
pub mod parakeet {
    use super::VoiceError;
    use crate::machine_guard::blazer_dir;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// How long the first `ready` may take: a 500 MB model is loaded and warmed
    /// up before the worker answers. The measured first start is 1.0–1.3 s on an
    /// iGPU; ten times that is a machine that will not do this today.
    pub const READY_TIMEOUT: Duration = Duration::from_secs(120);

    /// `$BLAZER_HOME/dictation`, where the binary and the model go unless the
    /// configuration says otherwise. The TUI and the server share it: one
    /// installation, one Parakeet, whoever is listening.
    pub fn dictation_dir() -> PathBuf {
        blazer_dir().join("dictation")
    }

    /// The lines of a worker, one request at a time. A pipe pair, in the tests;
    /// a child process, at home.
    pub trait WorkerIo: Send {
        /// Writes one JSON line.
        fn write_line(&mut self, line: &str) -> Result<(), VoiceError>;
        /// The next line, or an error when it does not arrive in time.
        fn read_line(&mut self, timeout: Duration) -> Result<String, VoiceError>;
        /// The last thing the process wrote to its error stream.
        fn diagnostics(&self) -> String {
            String::new()
        }
        /// Ends whatever is running.
        fn kill(&mut self);
    }

    /// A real `speech worker` child process.
    pub struct ChildWorker {
        child: Child,
        stdin: ChildStdin,
        lines: Receiver<String>,
        stderr: Arc<Mutex<Vec<String>>>,
    }

    impl ChildWorker {
        /// Starts `speech worker <model> --device <device>`.
        pub fn spawn(binary: &Path, model: &Path, device: &str) -> Result<Self, VoiceError> {
            let mut command = Command::new(binary);
            command
                .arg("worker")
                .arg(model)
                .arg("--device")
                .arg(device)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = command.spawn().map_err(|error| VoiceError::Refused {
                message: format!("{}: {error}", binary.display()),
            })?;
            let stdin = child.stdin.take().ok_or_else(|| VoiceError::Refused {
                message: "no stdin on the worker".to_string(),
            })?;
            let stdout = child.stdout.take().ok_or_else(|| VoiceError::Refused {
                message: "no stdout on the worker".to_string(),
            })?;

            // A pipe read cannot time out with std, and a worker that hangs must
            // not hang the ear: the lines go to a channel.
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("speech-worker-stdout".to_string())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        match line {
                            Ok(line) => {
                                if tx.send(line).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                })
                .ok();

            // Every log goes to stderr, and a full pipe blocks the process:
            // keep the last lines and drop the rest.
            let stderr = Arc::new(Mutex::new(Vec::new()));
            if let Some(mut error_pipe) = child.stderr.take() {
                let seen = Arc::clone(&stderr);
                std::thread::Builder::new()
                    .name("speech-worker-stderr".to_string())
                    .spawn(move || {
                        let mut buffer = String::new();
                        if error_pipe.read_to_string(&mut buffer).is_ok() {
                            let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
                            for line in buffer.lines().rev().take(3) {
                                seen.insert(0, line.to_string());
                            }
                        }
                    })
                    .ok();
            }

            Ok(Self {
                child,
                stdin,
                lines: rx,
                stderr,
            })
        }
    }

    impl WorkerIo for ChildWorker {
        fn write_line(&mut self, line: &str) -> Result<(), VoiceError> {
            self.stdin
                .write_all(line.as_bytes())
                .and_then(|()| self.stdin.write_all(b"\n"))
                .and_then(|()| self.stdin.flush())
                .map_err(|error| VoiceError::Died {
                    message: error.to_string(),
                })
        }

        fn read_line(&mut self, timeout: Duration) -> Result<String, VoiceError> {
            match self.lines.recv_timeout(timeout) {
                Ok(line) => Ok(line),
                Err(RecvTimeoutError::Timeout) => Err(VoiceError::Timeout {
                    secs: timeout.as_secs(),
                }),
                Err(RecvTimeoutError::Disconnected) => {
                    let why = self.diagnostics();
                    Err(VoiceError::Died {
                        message: if why.is_empty() {
                            "the worker closed its output".to_string()
                        } else {
                            why
                        },
                    })
                }
            }
        }

        fn diagnostics(&self) -> String {
            self.stderr
                .lock()
                .map(|lines| lines.join(" · "))
                .unwrap_or_default()
        }

        fn kill(&mut self) {
            let _ = self.stdin.flush();
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// One live worker: the handshake and the request/answer of the protocol.
    ///
    /// `speech.cpp`'s `worker` speaks JSON Lines (protocol 4):
    ///
    /// ```text
    /// out {"type":"ready","protocol":4,"version":"0.11.4",...}
    /// in  {"type":"chunk","id":"p1","seq":0,"pcm":"<base64 of 16-bit LE mono>"}
    /// in  {"type":"transcribe","id":"p1","sample_rate":16000}
    /// out {"type":"end","id":"p1","text":"...","stop":"complete"}
    /// ```
    pub struct SpeechWorker {
        io: Box<dyn WorkerIo>,
        /// Request ids, unique for the life of the process: an answer to a
        /// phrase that timed out cannot be taken for the next one.
        next_id: u64,
    }

    impl SpeechWorker {
        /// Starts the process and waits for its `ready`.
        pub fn spawn(
            binary: &Path,
            model: &Path,
            device: &str,
            ready_timeout: Duration,
        ) -> Result<Self, VoiceError> {
            let io = ChildWorker::spawn(binary, model, device)?;
            let mut worker = Self::with_io(Box::new(io));
            worker.handshake(ready_timeout)?;
            Ok(worker)
        }

        /// A worker over someone else's transport (the tests' fake).
        pub fn with_io(io: Box<dyn WorkerIo>) -> Self {
            Self { io, next_id: 0 }
        }

        /// Reads the `ready`, or says what the worker said instead.
        pub fn handshake(&mut self, timeout: Duration) -> Result<(), VoiceError> {
            let line = self.io.read_line(timeout)?;
            let message = parse(&line)?;
            match message.get("type").and_then(|t| t.as_str()) {
                Some("ready") => Ok(()),
                Some("fatal") => Err(fatal(&message)),
                _ => Err(VoiceError::Protocol {
                    message: format!("expected ready, got {line}"),
                }),
            }
        }

        /// One phrase of 16 kHz mono PCM. speech.cpp answers it whole: the
        /// partial callback is never called here.
        pub fn transcribe(
            &mut self,
            pcm: &[i16],
            sample_rate: u32,
            timeout: Duration,
        ) -> Result<String, VoiceError> {
            if pcm.is_empty() {
                return Ok(String::new());
            }
            let id = format!("p{}", self.next_id);
            self.next_id += 1;
            let chunk = serde_json::json!({
                "type": "chunk",
                "id": id,
                "seq": 0,
                "pcm": super::pcm_to_base64(pcm),
            });
            self.io.write_line(&chunk.to_string())?;
            let request = serde_json::json!({
                "type": "transcribe",
                "id": id,
                "sample_rate": sample_rate,
            });
            self.io.write_line(&request.to_string())?;

            loop {
                let line = self.io.read_line(timeout)?;
                let message = parse(&line)?;
                match message.get("type").and_then(|t| t.as_str()) {
                    Some("fatal") => return Err(fatal(&message)),
                    Some("progress") => continue,
                    Some("end")
                        if message.get("id").and_then(|v| v.as_str()) == Some(id.as_str()) =>
                    {
                        return Ok(message
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .trim()
                            .to_string());
                    }
                    Some("error")
                        if message.get("id").and_then(|v| v.as_str()) == Some(id.as_str()) =>
                    {
                        return Err(fatal(&message));
                    }
                    Some("cancelled") => return Err(VoiceError::Cancelled),
                    // A line of another request, a `ready` echo: keep reading.
                    _ => continue,
                }
            }
        }

        /// Ends the process (or the fake's transport).
        pub fn kill(&mut self) {
            self.io.kill();
        }
    }

    fn parse(line: &str) -> Result<serde_json::Value, VoiceError> {
        serde_json::from_str::<serde_json::Value>(line).map_err(|_| VoiceError::Protocol {
            message: format!("not JSON: {line}"),
        })
    }

    /// speech.cpp's own words for a refusal, with its code, so the message says
    /// something a person can act on.
    pub fn fatal(message: &serde_json::Value) -> VoiceError {
        let error = message
            .get("error")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let code = error
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("error");
        let detail = error
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("no message");
        VoiceError::Refused {
            message: format!("{code}: {detail}"),
        }
    }
}

/// Bill a transcription in the spending ledger: minutes of audio, not tokens.
///
/// The ledger's unit for voice is the minute (the design of 07-12, §3.2), and
/// the price is the model's per-minute rate, stamped at write time. A model with
/// no known price is written with no cost and `CostSource::Unknown`, never as
/// zero: the total is then a floor and says so.
pub struct Transcription<'a> {
    /// `tui`, `web`, `server`, `mcp`…
    pub surface: &'a str,
    pub session_id: &'a str,
    /// `mistral`; the ear that heard it.
    pub provider: &'a str,
    pub model: &'a str,
    pub seconds: f64,
    /// The account that pays, when the caller knows it.
    pub user: Option<String>,
}

impl Transcription<'_> {
    /// What this transcription cost, if the model is priced.
    pub fn cost_usd(&self) -> Option<f64> {
        mistral::cost_usd(self.model, self.seconds)
    }

    /// The line this transcription writes.
    pub fn entry(&self) -> crate::ledger::LedgerEntry {
        use crate::ledger::{CostSource, LedgerEntry, Modality};
        let cost = self.cost_usd();
        LedgerEntry {
            id: uuid::Uuid::new_v4().to_string(),
            ts: chrono::Utc::now().to_rfc3339(),
            surface: self.surface.to_string(),
            session_id: self.session_id.to_string(),
            subagent: false,
            parent_session: None,
            user: self.user.clone(),
            provider: self.provider.to_string(),
            model: self.model.to_string(),
            modality: Modality::Audio,
            units: Some(self.seconds / 60.0),
            unit: Some("minute".to_string()),
            endpoint: None,
            input_tokens: 0,
            cached_input_tokens: None,
            cache_write_tokens: None,
            output_tokens: 0,
            latency_ms: None,
            cost_usd: cost,
            cost_source: if cost.is_some() {
                CostSource::Computed
            } else {
                CostSource::Unknown
            },
            cache: None,
            cache_diagnostics: None,
        }
    }

    /// Writes it to the active ledger, if there is one, and answers with the
    /// cost so a caller can show it.
    pub fn record(&self) -> Option<f64> {
        let entry = self.entry();
        crate::ledger::record(&entry);
        entry.cost_usd
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two prices the design quotes, by the minute, and the arithmetic a
    /// phrase costs: 20 s of realtime is under three mills.
    #[test]
    fn a_minute_costs_what_the_provider_charges_and_a_phrase_is_cheap() {
        assert_eq!(mistral::price_per_minute(mistral::FILE_MODEL), Some(0.0035));
        assert_eq!(
            mistral::price_per_minute(mistral::REALTIME_MODEL),
            Some(0.008)
        );
        assert_eq!(mistral::price_per_minute("whisper-1"), None);

        let twenty = mistral::cost_usd(mistral::REALTIME_MODEL, 20.0).unwrap();
        assert!((twenty - 0.0026666).abs() < 1e-6, "got {twenty}");
        assert_eq!(
            mistral::cost_usd("whisper-1", 20.0),
            None,
            "an unpriced model is not free"
        );
    }

    /// A WAV a provider will take: RIFF/WAVE, mono, 16 bits, and the audio back.
    #[test]
    fn the_wav_of_a_phrase_carries_the_audio_and_its_header() {
        let pcm = [0i16, 1, -1, 32767, -32768];
        let bytes = wav::encode(&pcm);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(bytes.len(), 44 + pcm.len() * 2);
        assert_eq!(u32::from_le_bytes(bytes[24..28].try_into().unwrap()), 16_000);
        assert_eq!(wav::decode(&bytes), Some(pcm.to_vec()));
        assert_eq!(wav::decode(b"not a wav"), None);
    }

    /// 16-bit little endian in base64, both ways, including the negative side.
    #[test]
    fn the_pcm_goes_base64_and_comes_back_the_same() {
        let pcm = [1000i16, -2, 32767, -32768];
        let encoded = pcm_to_base64(&pcm);
        assert_eq!(pcm_from_base64(&encoded).unwrap(), pcm.to_vec());
        assert!(pcm_from_base64("no es base64!!").is_err());
    }

    /// A provider that answers while the person is still speaking: the first
    /// chunk in, a delta out, and the phrase only exists once `end` arrives.
    /// This is why the session stays open instead of sending a whole WAV.
    #[tokio::test]
    async fn the_realtime_session_hears_a_phrase_before_it_ends() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let provider = tokio::spawn(async move {
            use futures::{SinkExt, StreamExt};
            use tokio_tungstenite::tungstenite::Message;
            let socket = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let (mut out, mut input) = socket.split::<Message>();
            out.send(Message::Text(
                r#"{"type":"session.created"}"#.to_string().into(),
            ))
            .await
            .unwrap();

            let mut chunks = 0;
            let mut text = String::new();
            while let Some(Ok(message)) = input.next().await {
                let Message::Text(raw) = message else {
                    continue;
                };
                let frame: serde_json::Value = serde_json::from_str(&raw).unwrap();
                match frame["type"].as_str() {
                    Some("input_audio.append") => {
                        chunks += 1;
                        if chunks == 1 {
                            // The first chunk is enough to say something.
                            text.push_str("ho");
                            out.send(Message::Text(
                                serde_json::json!({
                                    "type": "transcription.text.delta",
                                    "text": "ho",
                                })
                                .to_string()
                                .into(),
                            ))
                            .await
                            .unwrap();
                        }
                    }
                    Some("input_audio.end") => break,
                    _ => {}
                }
            }
            text.push_str("la");
            out.send(Message::Text(
                serde_json::json!({
                    "type": "transcription.text.delta",
                    "text": "la",
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            out.send(Message::Text(
                serde_json::json!({"type": "transcription.done", "text": text})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            chunks
        });

        let ear = mistral::MistralEar::new("test-key")
            .with_base_url(format!("http://127.0.0.1:{port}"))
            .with_model(mistral::REALTIME_MODEL)
            .with_language(Some("es".to_string()))
            .with_timeout(std::time::Duration::from_secs(5));
        let mut session = ear.open_realtime().await.expect("handshake");

        let pcm = vec![7i16; 8000];
        let (first, rest) = pcm.split_at(4000);
        session.push(first).await.unwrap();
        // The delta comes back while the rest is still unsent: this is the
        // property the server's WebSocket needs, and a file upload cannot give.
        assert_eq!(
            session.next().await.unwrap(),
            Some(mistral::Delta::Text("ho".to_string()))
        );
        session.push(rest).await.unwrap();
        session.end_input().await.unwrap();
        assert_eq!(
            session.next().await.unwrap(),
            Some(mistral::Delta::Text("hola".to_string()))
        );
        assert_eq!(
            session.next().await.unwrap(),
            Some(mistral::Delta::Done("hola".to_string()))
        );
        assert!(
            provider.await.unwrap() > 1,
            "the phrase went in as frames, not as one blob"
        );
    }

    /// The wire, as a person debugging it will see it: one `type` per frame.
    #[test]
    fn the_server_ear_wire_is_one_json_frame_per_thing() {
        let open = serde_json::to_value(wire::Request::Open {
            language: Some("es".to_string()),
            session: Some("s1".to_string()),
            partials: true,
        })
        .unwrap();
        assert_eq!(open["type"], "open");
        assert_eq!(open["language"], "es");
        assert_eq!(open["session"], "s1");
        assert_eq!(open["partials"], true);

        let chunk = serde_json::to_value(wire::Request::chunk(&[1i16, -1])).unwrap();
        assert_eq!(chunk["type"], "chunk");
        assert_eq!(chunk["pcm"], "AQD//w==", "1 then -1, little endian");

        assert_eq!(
            serde_json::to_value(wire::Request::End).unwrap()["type"],
            "end"
        );

        let done: wire::Event = serde_json::from_str(
            r#"{"type":"done","text":"hola","ear":"parakeet","ms":240}"#,
        )
        .unwrap();
        assert_eq!(
            done,
            wire::Event::Done {
                text: "hola".to_string(),
                ear: "parakeet".to_string(),
                ms: 240
            }
        );
        let partial: wire::Event =
            serde_json::from_str(r#"{"type":"partial","text":"hol"}"#).unwrap();
        assert_eq!(
            partial,
            wire::Event::Partial {
                text: "hol".to_string()
            }
        );
    }

    /// The text of a transcription answer is found whichever shape it has.
    #[test]
    fn a_transcription_answer_gives_its_text_in_any_of_its_shapes() {
        let one: serde_json::Value = serde_json::json!({"text": "hola"});
        assert_eq!(mistral::text_of(&one).as_deref(), Some("hola"));
        let nested: serde_json::Value = serde_json::json!({"transcription": {"text": "dos"}});
        assert_eq!(mistral::text_of(&nested).as_deref(), Some("dos"));
        let segments: serde_json::Value =
            serde_json::json!({"segments": [{"text": "tres"}, {"text": "cuatro"}]});
        assert_eq!(mistral::text_of(&segments).as_deref(), Some("tres cuatro"));
        assert_eq!(mistral::text_of(&serde_json::json!({})), None);
    }

    /// A worker that answers from a script and remembers what it was told.
    struct FakeWorker {
        answers: std::collections::VecDeque<String>,
        written: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        killed: std::sync::Arc<std::sync::Mutex<bool>>,
    }

    impl FakeWorker {
        fn with(answers: &[&str]) -> Self {
            Self {
                answers: answers.iter().map(|line| line.to_string()).collect(),
                written: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
                killed: std::sync::Arc::new(std::sync::Mutex::new(false)),
            }
        }

        /// A worker and the log of what it was told, so a test can read both.
        fn shared(answers: &[&str]) -> (Box<dyn parakeet::WorkerIo>, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
            let worker = Self::with(answers);
            let written = std::sync::Arc::clone(&worker.written);
            (Box::new(worker), written)
        }
    }

    impl parakeet::WorkerIo for FakeWorker {
        fn write_line(&mut self, line: &str) -> Result<(), VoiceError> {
            self.written.lock().unwrap().push(line.to_string());
            Ok(())
        }

        fn read_line(&mut self, _timeout: std::time::Duration) -> Result<String, VoiceError> {
            self.answers.pop_front().ok_or(VoiceError::Timeout { secs: 1 })
        }

        fn kill(&mut self) {
            *self.killed.lock().unwrap() = true;
        }
    }

    const READY: &str = r#"{"type":"ready","protocol":4,"version":"0.11.4"}"#;

    /// The protocol, as speech.cpp documents it: a chunk, the transcribe line,
    /// and the text in `end`, trimmed. The server runs this same worker.
    #[test]
    fn the_parakeet_protocol_is_a_chunk_then_a_transcribe_and_the_text_in_end() {
        let (io, written) = FakeWorker::shared(&[
            READY,
            r#"{"type":"end","id":"p0","text":" hola mundo ","stop":"complete"}"#,
        ]);
        let mut worker = parakeet::SpeechWorker::with_io(io);
        worker
            .handshake(std::time::Duration::from_secs(1))
            .expect("ready");

        let text = worker
            .transcribe(&vec![0i16; 320], SAMPLE_RATE, std::time::Duration::from_secs(1))
            .expect("text");
        assert_eq!(text, "hola mundo", "trimmed");

        let lines = written.lock().unwrap().clone();
        let chunk: serde_json::Value = serde_json::from_str(&lines[0]).expect("a JSON chunk");
        assert_eq!(chunk["type"], "chunk");
        assert_eq!(chunk["id"], "p0");
        assert_eq!(chunk["seq"], 0);
        assert_eq!(chunk["pcm"], pcm_to_base64(&vec![0i16; 320]));
        let request: serde_json::Value = serde_json::from_str(&lines[1]).expect("a JSON request");
        assert_eq!(request["type"], "transcribe");
        assert_eq!(request["id"], "p0");
        assert_eq!(request["sample_rate"], 16_000);
    }

    /// speech.cpp's refusal is the message, with its code.
    #[test]
    fn a_parakeet_refusal_says_what_speech_cpp_said() {
        let mut worker = parakeet::SpeechWorker::with_io(Box::new(FakeWorker::with(&[
            r#"{"type":"error","id":"p0","error":{"code":"out_of_range","option":"sample_rate","message":"too high"}}"#,
        ])));
        let error = worker
            .transcribe(&vec![0i16; 160], SAMPLE_RATE, std::time::Duration::from_secs(1))
            .expect_err("a refusal");
        assert_eq!(
            error,
            VoiceError::Refused {
                message: "out_of_range: too high".to_string()
            }
        );
    }

    /// A worker that does not answer says so instead of hanging.
    #[test]
    fn a_parakeet_that_does_not_answer_times_out() {
        let mut worker = parakeet::SpeechWorker::with_io(Box::new(FakeWorker::with(&[])));
        let error = worker
            .transcribe(&vec![0i16; 160], SAMPLE_RATE, std::time::Duration::from_secs(1))
            .expect_err("no answer");
        assert!(matches!(error, VoiceError::Timeout { .. }), "got {error:?}");
    }

    /// A line that is not JSON is a defect of the worker, not something to skip.
    #[test]
    fn a_parakeet_line_that_is_not_json_is_a_protocol_error() {
        let mut worker = parakeet::SpeechWorker::with_io(Box::new(FakeWorker::with(&[
            "speech worker: parakeet on Vulkan0, ready",
        ])));
        let error = worker
            .transcribe(&vec![0i16; 160], SAMPLE_RATE, std::time::Duration::from_secs(1))
            .expect_err("not JSON");
        assert!(matches!(error, VoiceError::Protocol { .. }), "got {error:?}");
    }

    /// An empty phrase asks nothing and answers nothing.
    #[test]
    fn an_empty_phrase_does_not_talk_to_the_worker() {
        let mut worker = parakeet::SpeechWorker::with_io(Box::new(FakeWorker::with(&[])));
        assert_eq!(
            worker.transcribe(&[], SAMPLE_RATE, std::time::Duration::from_secs(1)),
            Ok(String::new())
        );
    }

    /// The dictation folder is under `$BLAZER_HOME`, never a path of this
    /// machine written in the code.
    #[test]
    fn the_dictation_folder_follows_blazer_home() {
        assert!(parakeet::dictation_dir().ends_with("dictation"));
    }

    /// The ledger line for 90 s of Mini Transcribe: 1.5 minutes at 0.0035, and
    /// the unit is named so a reader can tell it from a token count.
    #[test]
    fn a_transcription_is_billed_in_minutes_and_says_so() {
        use crate::ledger::Modality;
        let entry = Transcription {
            surface: "tui",
            session_id: "s1",
            provider: mistral::PROVIDER,
            model: mistral::FILE_MODEL,
            seconds: 90.0,
            user: None,
        }
        .entry();
        assert_eq!(entry.modality, Modality::Audio);
        assert_eq!(entry.unit.as_deref(), Some("minute"));
        assert!((entry.units.unwrap() - 1.5).abs() < 1e-9);
        assert!((entry.cost_usd.unwrap() - 0.00525).abs() < 1e-9);
        assert_eq!(entry.cost_source, crate::ledger::CostSource::Computed);
        assert_eq!(entry.input_tokens, 0, "voice is not tokens");
    }
}
