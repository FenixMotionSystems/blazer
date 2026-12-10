//! The ear that is not on this machine: Voxtral, with this machine's key.
//!
//! The design (row 137) made it optional on purpose: for the machines where
//! Parakeet does not fit or nobody wants it loaded. Two ways, one model name:
//!
//! - **realtime** (`voxtral-mini-transcribe-realtime-3`, a WebSocket per phrase)
//!   answers partial text while the phrase is still being said;
//! - **file** (`voxtral-mini-transcribe-3`, `POST /audio/transcriptions`) is
//!   cheaper and answers the phrase whole. It is also what `/dictation retry`
//!   uses after a socket died.
//!
//! The key is **this machine's**: the file's, the variable the file names, or the
//! one a `mistral` provider already carries in `providers.json`. Without a key
//! nothing is sent and [`Ear::ready`] names the variable — the footer says what
//! to set, not "error".
//!
//! What it costs goes to the ledger in minutes, with the surface that made the
//! call and the conversation it belongs to: voice in tokens would be invisible
//! (design §3.2).

use std::sync::Mutex;
use std::time::Duration;

use blazer_common::voice::mistral;

use super::config::DictationSettings;
use super::{Ear, EarError, EarName};

/// How long one phrase may take on the wire.
const PHRASE_TIMEOUT: Duration = Duration::from_secs(60);

/// Voxtral, with the key of this machine.
pub(crate) struct ApiEar {
    model: String,
    base_url: String,
    language: String,
    key: Option<String>,
    /// The conversation the minutes belong to.
    session: String,
    /// The surface the minutes are billed to: `tui` here.
    surface: String,
    /// Where the minutes go. `None` is the process-wide book the TUI switches
    /// on at startup; a test brings its own with `billing_into`.
    ledger: Option<blazer_common::ledger::Ledger>,
    ear: Mutex<Option<mistral::MistralEar>>,
    runtime: tokio::runtime::Runtime,
}

impl ApiEar {
    /// The ear [`DictationSettings`] describe. `session` is where the ledger
    /// files the minutes.
    pub(crate) fn new(settings: &DictationSettings, session: impl Into<String>) -> Self {
        Self::with_key(settings, session, settings.resolved_api_key())
    }

    /// The same, with the key already found (a test, or a caller that looked it
    /// up itself).
    pub(crate) fn with_key(
        settings: &DictationSettings,
        session: impl Into<String>,
        key: Option<String>,
    ) -> Self {
        Self {
            model: settings.api_model.clone(),
            base_url: settings.api_base.clone(),
            language: "es".to_string(),
            key,
            session: session.into(),
            surface: "tui".to_string(),
            ledger: None,
            ear: Mutex::new(None),
            // The dictation runs in its own thread: a current-thread runtime per
            // ear keeps the sockets of this ear's phrases together, and costs
            // nothing when the ear is idle.
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a current-thread runtime"),
        }
    }

    /// The file model instead of the realtime one: what `/dictation retry`
    /// wants, because the socket is what failed.
    pub(crate) fn file_mode(mut self) -> Self {
        if self.model.contains("realtime") {
            self.model = mistral::FILE_MODEL.to_string();
        }
        self.ear = Mutex::new(None);
        self
    }

    /// With another name on the ledger's surface line (`tui` by default).
    pub(crate) fn billed_to(mut self, surface: impl Into<String>) -> Self {
        self.surface = surface.into();
        self
    }

    /// Bill into this book instead of the process-wide one. A test brings its
    /// own, so a line another test's agent writes at that moment — the book is
    /// one per process — cannot land in the minutes this ear says it spent.
    #[cfg(test)]
    pub(crate) fn billing_into(mut self, ledger: blazer_common::ledger::Ledger) -> Self {
        self.ledger = Some(ledger);
        self
    }

    /// The provider client, made once and reused.
    fn ear(&self) -> Result<std::sync::MutexGuard<'_, Option<mistral::MistralEar>>, EarError> {
        let key = self.key.clone().ok_or_else(|| EarError::NoKey {
            name: mistral::KEY_ENV.to_string(),
        })?;
        let mut guard = self.ear.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(
                mistral::MistralEar::new(key)
                    .with_base_url(self.base_url.clone())
                    .with_model(self.model.clone())
                    .with_language(Some(self.language.clone()))
                    .with_timeout(PHRASE_TIMEOUT),
            );
        }
        Ok(guard)
    }

    /// What these seconds cost, in the ledger, when they were actually heard.
    fn bill(&self, seconds: f64) {
        let transcription = blazer_common::voice::Transcription {
            surface: &self.surface,
            session_id: &self.session,
            provider: mistral::PROVIDER,
            model: &self.model,
            seconds,
            user: None,
        };
        let Some(ledger) = &self.ledger else {
            transcription.record();
            return;
        };
        if let Err(error) = ledger.append(&transcription.entry()) {
            tracing::warn!(target: "blazer::ledger", %error, "could not write a ledger entry");
        }
    }
}

impl Ear for ApiEar {
    fn name(&self) -> EarName {
        EarName::Api
    }

    fn ready(&self) -> Result<(), EarError> {
        if self.key.is_none() {
            return Err(EarError::NoKey {
                name: mistral::KEY_ENV.to_string(),
            });
        }
        Ok(())
    }

    fn open(&self) -> Result<(), EarError> {
        // Nothing to start: the socket is per phrase, and opening one before the
        // person speaks would pay for silence.
        self.ready()
    }

    fn transcribe(
        &self,
        pcm: &[i16],
        partial: &mut (dyn FnMut(&str) + Send),
    ) -> Result<String, EarError> {
        if pcm.is_empty() {
            return Ok(String::new());
        }
        self.ready()?;
        let seconds = pcm.len() as f64 / f64::from(blazer_common::voice::SAMPLE_RATE);
        let text = {
            let guard = self.ear()?;
            let ear = guard.as_ref().ok_or(EarError::KeyRejected)?;
            self.runtime
                .block_on(ear.transcribe_pcm(pcm, partial))
                .map_err(EarError::from)?
        };
        self.bill(seconds);
        Ok(text)
    }

    fn close(&self) {
        // Nothing held open between phrases.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::config::{DictationBase, DictationSettings};
    use blazer_common::voice::VoiceError;

    fn settings(model: &str) -> DictationSettings {
        let mut settings = DictationSettings::resolve_with_for_tests(&DictationBase::default());
        settings.api_model = model.to_string();
        settings
    }

    /// No key, nothing sent, and the footer names the variable to set.
    #[test]
    fn without_a_key_the_ear_says_which_variable_names_it() {
        let ear = ApiEar::with_key(&settings(mistral::REALTIME_MODEL), "s1", None);
        assert_eq!(
            ear.ready(),
            Err(EarError::NoKey {
                name: "MISTRAL_API_KEY".to_string()
            })
        );
        let error = ear
            .transcribe(&vec![0i16; 160], &mut |_| {})
            .expect_err("no key");
        assert!(matches!(error, EarError::NoKey { .. }), "got {error:?}");
    }

    /// A key present is a ready ear: nothing else is needed before opening the
    /// microphone.
    #[test]
    fn with_a_key_it_is_ready_and_opens_nothing() {
        let ear = ApiEar::with_key(&settings(mistral::REALTIME_MODEL), "s1", Some("k".into()));
        assert_eq!(ear.ready(), Ok(()));
        assert_eq!(ear.open(), Ok(()));
        assert_eq!(ear.name(), EarName::Api);
    }

    /// The retry model is the file one: the socket is what failed, so paying its
    /// price twice makes no sense.
    #[test]
    fn the_file_mode_swaps_the_realtime_model_for_the_cheaper_one() {
        let ear = ApiEar::with_key(&settings(mistral::REALTIME_MODEL), "s1", Some("k".into()))
            .file_mode();
        assert_eq!(ear.model, mistral::FILE_MODEL);
        let already = ApiEar::with_key(&settings(mistral::FILE_MODEL), "s1", Some("k".into()));
        assert_eq!(already.ready(), Ok(()));
    }

    /// A one-shot provider on the loopback: it keeps the body it was posted and
    /// answers `{"text": …}`.
    fn provider(
        answer: &'static str,
        status: u16,
        path: &'static str,
    ) -> (
        std::thread::JoinHandle<()>,
        String,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    ) {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&seen);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("the address");
        let handle = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("tokio");
                let (mut socket, _) = listener.accept().await.expect("one request");
                use tokio::io::AsyncWriteExt;
                let request = read_request(&mut socket).await;
                if !request.starts_with(&format!("POST {path} ")) {
                    let _ = socket
                        .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        .await;
                    return;
                }
                log.lock().unwrap().push(request);
                let response = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        });
        (handle, format!("http://{addr}"), seen)
    }

    /// The whole request: the headers and the body their `content-length`
    /// announces.
    ///
    /// One `read` is not enough. The body is a 32 kB WAV, so the first read can
    /// bring the headers alone; answering there closes the socket while the
    /// client is still writing its body, and the client reports `error sending
    /// request` instead of the answer (seen 10-12 under load: one run in 120).
    async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut raw: Vec<u8> = Vec::new();
        let mut buffer = [0u8; 16 * 1024];
        loop {
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&buffer[..read]);
            let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&raw[..end + 4]).to_ascii_lowercase();
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if raw.len() >= end + 4 + length {
                break;
            }
        }
        String::from_utf8_lossy(&raw).to_string()
    }

    /// The file mode, whole: the WAV that leaves is a WAV, the text comes back,
    /// and the minute is billed in the book with the surface that paid it.
    ///
    /// The book is the ear's own, not the process-wide one: the book is one per
    /// process, so a line from an agent test that finishes a call at that
    /// moment lands here too — the cross-talk the host's test has on record
    /// (02-12, a `cli` line nobody there made).
    #[test]
    fn the_file_mode_sends_a_wav_and_bills_the_minutes() {
        let dir = tempfile::tempdir().expect("temp");
        let (provider, url, seen) = provider(r#"{"text":"por la api"}"#, 200, "/v1/audio/transcriptions");
        let mut settings = settings(mistral::FILE_MODEL);
        settings.api_base = format!("{url}/v1");
        let ear = ApiEar::with_key(&settings, "sess-7", Some("k".into()))
            .billing_into(blazer_common::ledger::Ledger::new(dir.path()));
        let text = ear
            .transcribe(&vec![0i16; 16_000], &mut |_| {})
            .expect("the provider answers");
        assert_eq!(text, "por la api");
        provider.join().expect("the fake finished");
        let request = seen.lock().unwrap().first().cloned().unwrap_or_default();
        assert!(
            request.contains("POST /v1/audio/transcriptions"),
            "{request}"
        );
        assert!(
            request.contains("RIFF"),
            "the body is a WAV a provider can read"
        );

        let entries = blazer_common::ledger::Ledger::new(dir.path()).read_all();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].surface, "tui");
        assert_eq!(entries[0].session_id, "sess-7");
        assert_eq!(
            entries[0].modality,
            blazer_common::ledger::Modality::Audio
        );
        assert!((entries[0].units.unwrap() - 1.0 / 60.0).abs() < 1e-9);
    }

    /// A 401 is the key, not the network: the design asks for the two to be said
    /// differently.
    #[test]
    fn a_refused_key_is_its_own_reason_and_not_a_network_failure() {
        assert_eq!(
            EarError::from(VoiceError::Http {
                status: 401,
                message: "unauthorized".to_string()
            }),
            EarError::KeyRejected
        );
        assert!(matches!(
            EarError::from(VoiceError::Network {
                message: "connection refused".to_string()
            }),
            EarError::Network { .. }
        ));
    }
}
