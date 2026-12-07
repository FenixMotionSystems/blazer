//! The ear of the server this TUI is connected to (decision b).
//!
//! In server mode the key of the transcription provider lives on the server, so
//! the audio has to go there to be heard. That is a privacy decision, not a
//! detail: the TUI says so once, before the first phrase leaves the machine, and
//! never chooses this ear on its own — `[dictation] ear = "server"` or
//! `/dictation server` does.
//!
//! The wire is the one [`blazer_common::voice::wire`] publishes, so the server
//! does not care whether it is a TUI, the web or Argos: one `POST` with the
//! phrase (the same endpoint's shortest case), and the server answers the text and
//! who heard it.
//!
//! The token is the one this TUI already uses for every server call
//! (`POST /api/tools/execute`, sync, sessions). No key of the provider ever comes
//! down to this machine.

use std::time::Duration;

use blazer_common::voice::{self, wire};

use super::{Ear, EarError, EarName};

/// A phrase is short; an answer that takes this long is a server in trouble.
const PHRASE_TIMEOUT: Duration = Duration::from_secs(60);

/// The server's ear, seen from this machine.
pub(crate) struct ServerEar {
    base_url: String,
    token: Option<String>,
    /// The conversation the server files the minutes under.
    session: String,
    client: reqwest::Client,
    runtime: tokio::runtime::Runtime,
}

impl ServerEar {
    /// `base_url` is the server this session is connected to (it comes from
    /// `[connection] server_url`); `token` is this TUI's own.
    pub(crate) fn new(
        base_url: impl Into<String>,
        token: Option<String>,
        session: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token,
            session: session.into(),
            client: reqwest::Client::new(),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a current-thread runtime"),
        }
    }

    async fn post(&self, pcm: &[i16]) -> Result<String, EarError> {
        let token = self.token.as_deref().ok_or_else(|| EarError::NoKey {
            name: "the server's token (sign in with /server login)".to_string(),
        })?;
        let url = format!("{}{}", self.base_url, wire::FILE_PATH);
        let body = serde_json::json!({
            "audio": voice::pcm_to_base64(pcm),
            "format": "pcm16",
            "session": self.session,
        });
        let answer = self
            .client
            .post(&url)
            .bearer_auth(token)
            .json(&body)
            .timeout(PHRASE_TIMEOUT)
            .send()
            .await
            .map_err(|error| EarError::Network {
                message: format!("{url}: {error}"),
            })?;
        let status = answer.status();
        let text = answer.text().await.map_err(|error| EarError::Network {
            message: format!("{url}: {error}"),
        })?;
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Err(EarError::KeyRejected);
        }
        if !status.is_success() {
            let why = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .get("error")
                        .and_then(|error| error.as_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| text.trim().chars().take(200).collect());
            return Err(EarError::Api {
                message: format!("HTTP {}: {why}", status.as_u16()),
            });
        }
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| EarError::Api {
            message: format!("the server answered something that is not JSON: {error}"),
        })?;
        value
            .get("text")
            .and_then(|text| text.as_str())
            .map(|text| text.trim().to_string())
            .ok_or_else(|| EarError::Api {
                message: "the server's answer had no text".to_string(),
            })
    }
}

impl Ear for ServerEar {
    fn name(&self) -> EarName {
        EarName::Server
    }

    fn ready(&self) -> Result<(), EarError> {
        if self.token.is_none() {
            return Err(EarError::NoKey {
                name: "the server's token (sign in with /server login)".to_string(),
            });
        }
        Ok(())
    }

    fn open(&self) -> Result<(), EarError> {
        // Nothing to start: the server keeps its own Parakeet warm for everybody.
        self.ready()
    }

    fn transcribe(
        &self,
        pcm: &[i16],
        partial: &mut (dyn FnMut(&str) + Send),
    ) -> Result<String, EarError> {
        let _ = partial; // one POST, one answer: the file mode of the wire.
        if pcm.is_empty() {
            return Ok(String::new());
        }
        self.ready()?;
        self.runtime.block_on(self.post(pcm))
    }

    fn close(&self) {
        // The server's worker is not this process's to stop.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::voice::VoiceError;

    /// A one-shot HTTP server on the loopback, bound before the thread starts so
    /// the address is known without waiting for anything. It keeps the request it
    /// saw, so a test can read the path and the bearer.
    fn listening(
        answer: &'static str,
        status: u16,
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
        let server = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("tokio listener");
                let (mut socket, _) = listener.accept().await.expect("one request");
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buffer = vec![0u8; 64 * 1024];
                let read = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                log.lock().unwrap().push(request);
                let response = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        });
        (server, format!("http://{addr}"), seen)
    }

    /// The phrase goes to `/api/audio/transcribe` with this TUI's bearer, and the
    /// text comes back.
    #[test]
    fn the_phrase_goes_to_the_servers_endpoint_with_the_tuis_token() {
        let (server, addr, seen) = listening(r#"{"text":"arregla el test","ear":"parakeet","ms":220}"#, 200);
        let ear = ServerEar::new(addr, Some("tok".into()), "s1");
        let text = ear
            .transcribe(&vec![0i16; 160], &mut |_| {})
            .expect("the server answered");
        assert_eq!(text, "arregla el test");
        server.join().expect("the fake finished");
        let request = seen.lock().unwrap().last().cloned().unwrap_or_default();
        assert!(
            request.starts_with("POST /api/audio/transcribe "),
            "{request}"
        );
        assert!(
            request.to_ascii_lowercase().contains("authorization: bearer tok"),
            "{request}"
        );
    }

    /// An error from the server keeps its words: it knows what is missing there.
    #[test]
    fn the_servers_refusal_is_said_with_its_words() {
        let (server, addr, _seen) = listening(
            r#"{"error":"not available: no Parakeet and no key in MISTRAL_API_KEY"}"#,
            503,
        );
        let ear = ServerEar::new(addr, Some("tok".into()), "s1");
        let error = ear
            .transcribe(&vec![0i16; 160], &mut |_| {})
            .expect_err("a refusal");
        server.join().expect("the fake finished");
        assert!(
            matches!(&error, EarError::Api { message } if message.contains("MISTRAL_API_KEY")),
            "got {error:?}"
        );
    }

    /// A 401 is this TUI's server token, and says so instead of "network".
    #[test]
    fn an_unauthorized_answer_is_the_token() {
        let (server, addr, _seen) = listening("{}", 401);
        let ear = ServerEar::new(addr, Some("tok".into()), "s1");
        let error = ear
            .transcribe(&vec![0i16; 160], &mut |_| {})
            .expect_err("unauthorized");
        server.join().expect("the fake finished");
        assert_eq!(error, EarError::KeyRejected);
    }

    /// No token, nothing sent.
    #[test]
    fn without_a_token_it_says_which_login_is_missing() {
        let ear = ServerEar::new("http://127.0.0.1:9", None, "s1");
        match ear.ready() {
            Err(EarError::NoKey { name }) => assert!(name.contains("server")),
            other => panic!("expected a missing token, got {other:?}"),
        }
    }

    /// The error mapping the footer depends on.
    #[test]
    fn the_shared_errors_map_to_what_the_footer_says() {
        assert!(matches!(
            EarError::from(VoiceError::MissingModel {
                path: "x".to_string()
            }),
            EarError::MissingModel { .. }
        ));
    }
}
