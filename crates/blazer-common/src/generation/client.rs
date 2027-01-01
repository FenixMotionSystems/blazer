//! HTTP clients for the generation providers: fal's queue and OpenRouter's
//! image and video APIs.
//!
//! Both end in the same place: a list of files (a URL to fetch, or bytes
//! already in hand) and the cost the provider reported, if it did. The caller
//! downloads, names and stores the files; nothing here touches the disk.

use crate::lang::pick;
use crate::tx;
use base64::Engine as _;
use serde_json::Value;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// One produced file.
#[derive(Debug, Clone, PartialEq)]
pub enum GeneratedFile {
    /// Fetch it from here. `needs_auth` when the provider wants its key on the
    /// download too (OpenRouter's video content URL).
    Url {
        url: String,
        media_type: Option<String>,
        needs_auth: bool,
    },
    /// Already downloaded (OpenRouter returns images inline as base64).
    Bytes {
        bytes: Vec<u8>,
        media_type: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct GenerationOutcome {
    pub files: Vec<GeneratedFile>,
    /// What the provider said it cost, in USD.
    pub cost_usd: Option<f64>,
    /// The provider's id for the job, for the spend ledger and for support.
    pub job_id: Option<String>,
    /// How many billing units fal says the job used (`x-fal-billable-units`).
    /// Times the endpoint's rate this is what was charged.
    pub billable_units: Option<f64>,
}

/// Progress while a queued job runs, for the interface's animation.
#[derive(Debug, Clone, PartialEq)]
pub enum GenerationProgress {
    Queued { position: Option<u64> },
    Running,
}

pub struct FalClient {
    http: reqwest::Client,
    key: String,
    queue_base: String,
    poll_every: Duration,
}

pub struct OpenRouterClient {
    http: reqwest::Client,
    key: String,
    base: String,
    poll_every: Duration,
}

fn http_client() -> reqwest::Client {
    crate::llm::provider_client_builder()
        .connect_timeout(Duration::from_secs(30))
        // An image generated synchronously can take a minute or two; status
        // polls are quick. Long enough for the first, bounded for both.
        .timeout(Duration::from_secs(300))
        .build()
        .unwrap_or_default()
}

/// The provider's own words for a failure, short enough for a tool result.
fn provider_error(provider: &str, status: reqwest::StatusCode, body: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let d = v
                .get("detail")
                .or_else(|| v.get("error"))
                .or_else(|| v.get("message"))?;
            Some(match d {
                Value::String(s) => s.clone(),
                Value::Array(items) => items
                    .iter()
                    .map(|item| {
                        let msg = item.get("msg").and_then(Value::as_str).unwrap_or("");
                        let field = item
                            .get("loc")
                            .and_then(Value::as_array)
                            .and_then(|loc| loc.last())
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if field.is_empty() {
                            msg.to_string()
                        } else {
                            format!("{field}: {msg}")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; "),
                Value::Object(o) => o
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| d.to_string()),
                other => other.to_string(),
            })
        })
        .unwrap_or_else(|| body.chars().take(300).collect());
    let mut message = tx!(
        "{provider} answered {}: {detail}",
        "{provider} respondió {}: {detail}",
        status.as_u16()
    );
    // A rejected key is not a missing one (lote 247, live 2026-12-18): the
    // person was told the key was «absent» when fal had already answered that
    // the one Blazer sent does not work. Say which it is, and where each
    // surface files a new one — the TUI has `/gen key`, the web chat does not:
    // there it is the server's own key that must be replaced.
    if matches!(
        status,
        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
    ) {
        message.push_str(
            " — the key Blazer sent was REJECTED as invalid: it is not missing, it does not \
             work. On the TUI, `/gen key` files a new one; on the web chat there is no such \
             order — replace the key where the server runs (its environment, or the `server` \
             namespace of its credential store) and restart it.",
        );
    }
    message
}

/// fal reports what a job billed in a response header.
fn billable_units(headers: &reqwest::header::HeaderMap) -> Option<f64> {
    headers
        .get("x-fal-billable-units")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|units| *units > 0.0)
}

async fn json_or_error(provider: &str, response: reqwest::Response) -> Result<Value, String> {
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|e| format!("{provider}: {e}"))?;
    if !status.is_success() {
        return Err(provider_error(provider, status, &body));
    }
    serde_json::from_str(&body).map_err(|e| {
        tx!(
            "{provider} returned something that is not JSON: {e}",
            "{provider} devolvió algo que no es JSON: {e}"
        )
    })
}

/// Wait `every`, or return early with an error if the job is cancelled.
async fn pause(every: Duration, cancel: &CancellationToken) -> Result<(), ()> {
    tokio::select! {
        _ = cancel.cancelled() => Err(()),
        _ = tokio::time::sleep(every) => Ok(()),
    }
}

/// Files in a fal result. Image endpoints answer `images: [{url,
/// content_type}]` (or a single `image`), video ones `video: {url,
/// content_type}`; audio the same way.
fn fal_files(result: &Value) -> Vec<GeneratedFile> {
    let mut files = Vec::new();
    let mut push = |item: &Value| {
        if let Some(url) = item.get("url").and_then(Value::as_str) {
            files.push(GeneratedFile::Url {
                url: url.to_string(),
                media_type: item
                    .get("content_type")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                needs_auth: false,
            });
        }
    };
    for key in ["images", "image", "videos", "video", "audios", "audio"] {
        match result.get(key) {
            Some(Value::Array(items)) => items.iter().for_each(&mut push),
            Some(item @ Value::Object(_)) => push(item),
            _ => {}
        }
    }
    files
}

impl FalClient {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            http: http_client(),
            key: key.into(),
            queue_base: "https://queue.fal.run".into(),
            poll_every: Duration::from_secs(2),
        }
    }

    pub fn with_queue_base(mut self, base: &str) -> Self {
        self.queue_base = base.trim_end_matches('/').to_string();
        self
    }

    pub fn with_poll_every(mut self, every: Duration) -> Self {
        self.poll_every = every;
        self
    }

    fn auth(&self) -> String {
        format!("Key {}", self.key)
    }

    /// Queue `body` on `endpoint`, wait for it, and return its files.
    ///
    /// Status and result are read from the URLs fal returns on submit, never
    /// rebuilt from the endpoint id: for an endpoint with a sub-path they live
    /// under the app's root, not under the full path.
    pub async fn run(
        &self,
        endpoint: &str,
        body: &Value,
        cancel: &CancellationToken,
        mut on_progress: impl FnMut(GenerationProgress),
    ) -> Result<GenerationOutcome, String> {
        let url = format!("{}/{}", self.queue_base, endpoint.trim_matches('/'));
        let submit_response = self
            .http
            .post(&url)
            .header("Authorization", self.auth())
            .json(body)
            .send()
            .await
            .map_err(|e| tx!("fal: could not send: {e}", "fal: no se pudo enviar: {e}"))?;
        // The figure can ride any of the three answers; keep the first seen.
        let mut units_seen = billable_units(submit_response.headers());
        let submitted = json_or_error("fal", submit_response).await?;
        let field = |name: &str| {
            submitted
                .get(name)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let request_id = field("request_id");
        let (Some(status_url), Some(response_url)) = (field("status_url"), field("response_url"))
        else {
            return Err(tx!(
                "fal did not say where to check the job: {submitted}",
                "fal no devolvió dónde consultar el trabajo: {submitted}"
            ));
        };
        let cancel_url = field("cancel_url");

        loop {
            if cancel.is_cancelled() {
                if let Some(cancel_url) = &cancel_url {
                    let _ = self
                        .http
                        .put(cancel_url)
                        .header("Authorization", self.auth())
                        .send()
                        .await;
                }
                return Err(pick(
                    "cancelled: the generation has stopped",
                    "cancelado: la generación se ha detenido",
                )
                .to_string());
            }
            let status_response = self
                .http
                .get(&status_url)
                .header("Authorization", self.auth())
                .send()
                .await
                .map_err(|e| tx!("fal: could not check the status: {e}", "fal: no se pudo consultar el estado: {e}"))?;
            units_seen = billable_units(status_response.headers()).or(units_seen);
            let status = json_or_error("fal", status_response).await?;
            match status.get("status").and_then(Value::as_str).unwrap_or("") {
                "COMPLETED" => break,
                "IN_QUEUE" => on_progress(GenerationProgress::Queued {
                    position: status.get("queue_position").and_then(Value::as_u64),
                }),
                "IN_PROGRESS" => on_progress(GenerationProgress::Running),
                other => {
                    return Err(tx!(
                        "fal: unexpected status \"{other}\": {status}",
                        "fal: estado inesperado «{other}»: {status}"
                    ))
                }
            }
            if pause(self.poll_every, cancel).await.is_err() {
                continue; // the top of the loop cancels at fal and returns
            }
        }

        let response = self
            .http
            .get(&response_url)
            .header("Authorization", self.auth())
            .send()
            .await
            .map_err(|e| tx!("fal: could not read the result: {e}", "fal: no se pudo leer el resultado: {e}"))?;
        // Read the header before the body consumes the response.
        let units = billable_units(response.headers()).or(units_seen);
        let result = json_or_error("fal", response).await?;
        let files = fal_files(&result);
        if files.is_empty() {
            return Err(tx!(
                "fal finished with no files in the result: {result}",
                "fal terminó sin archivos en el resultado: {result}"
            ));
        }
        Ok(GenerationOutcome {
            files,
            cost_usd: None,
            job_id: request_id,
            billable_units: units,
        })
    }
}

impl OpenRouterClient {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            http: http_client(),
            key: key.into(),
            base: "https://openrouter.ai/api/v1".into(),
            poll_every: Duration::from_secs(5),
        }
    }

    pub fn with_base(mut self, base: &str) -> Self {
        self.base = base.trim_end_matches('/').to_string();
        self
    }

    pub fn with_poll_every(mut self, every: Duration) -> Self {
        self.poll_every = every;
        self
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.key)
    }

    fn cost_of(value: &Value) -> Option<f64> {
        value
            .get("usage")
            .and_then(|u| u.get("cost"))
            .and_then(Value::as_f64)
    }

    /// `POST /images`: synchronous, images come back inline.
    pub async fn generate_image(&self, body: &Value) -> Result<GenerationOutcome, String> {
        let result = json_or_error(
            "OpenRouter",
            self.http
                .post(format!("{}/images", self.base))
                .header("Authorization", self.auth())
                .json(body)
                .send()
                .await
                .map_err(|e| tx!("OpenRouter: could not send: {e}", "OpenRouter: no se pudo enviar: {e}"))?,
        )
        .await?;
        let mut files = Vec::new();
        for item in result
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let media_type = item
                .get("media_type")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(b64) = item.get("b64_json").and_then(Value::as_str) {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| tx!("OpenRouter returned an image that cannot be read: {e}", "OpenRouter devolvió una imagen ilegible: {e}"))?;
                files.push(GeneratedFile::Bytes { bytes, media_type });
            } else if let Some(url) = item.get("url").and_then(Value::as_str) {
                files.push(GeneratedFile::Url {
                    url: url.to_string(),
                    media_type,
                    needs_auth: false,
                });
            }
        }
        if files.is_empty() {
            return Err(tx!(
                "OpenRouter finished with no images: {result}",
                "OpenRouter terminó sin imágenes: {result}"
            ));
        }
        Ok(GenerationOutcome {
            files,
            cost_usd: Self::cost_of(&result),
            job_id: None,
            billable_units: None,
        })
    }

    /// `POST /videos`, then poll until done. The content URLs need the key.
    pub async fn run_video(
        &self,
        body: &Value,
        cancel: &CancellationToken,
        mut on_progress: impl FnMut(GenerationProgress),
    ) -> Result<GenerationOutcome, String> {
        let submitted = json_or_error(
            "OpenRouter",
            self.http
                .post(format!("{}/videos", self.base))
                .header("Authorization", self.auth())
                .json(body)
                .send()
                .await
                .map_err(|e| tx!("OpenRouter: could not send: {e}", "OpenRouter: no se pudo enviar: {e}"))?,
        )
        .await?;
        let id = submitted
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let polling_url = submitted
            .get("polling_url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| id.as_ref().map(|id| format!("{}/videos/{id}", self.base)))
            .ok_or_else(|| tx!("OpenRouter did not say where the job is: {submitted}", "OpenRouter no devolvió el trabajo: {submitted}"))?;

        loop {
            if cancel.is_cancelled() {
                return Err(pick(
                    "cancelled: we stop waiting for the video",
                    "cancelado: se deja de esperar el vídeo",
                )
                .to_string());
            }
            let status = json_or_error(
                "OpenRouter",
                self.http
                    .get(&polling_url)
                    .header("Authorization", self.auth())
                    .send()
                    .await
                    .map_err(|e| tx!("OpenRouter: could not check the status: {e}", "OpenRouter: no se pudo consultar el estado: {e}"))?,
            )
            .await?;
            match status.get("status").and_then(Value::as_str).unwrap_or("") {
                "completed" => {
                    let files: Vec<GeneratedFile> = status
                        .get("unsigned_urls")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|url| GeneratedFile::Url {
                            url: url.to_string(),
                            media_type: Some("video/mp4".into()),
                            needs_auth: true,
                        })
                        .collect();
                    if files.is_empty() {
                        return Err(tx!(
                            "OpenRouter finished with no video: {status}",
                            "OpenRouter terminó sin vídeo: {status}"
                        ));
                    }
                    return Ok(GenerationOutcome {
                        files,
                        cost_usd: Self::cost_of(&status),
                        job_id: id,
                        billable_units: None,
                    });
                }
                "pending" => on_progress(GenerationProgress::Queued { position: None }),
                "in_progress" => on_progress(GenerationProgress::Running),
                other => {
                    let why = status
                        .get("error")
                        .map(|e| {
                            e.as_str()
                                .map(str::to_string)
                                .unwrap_or_else(|| e.to_string())
                        })
                        .unwrap_or_else(|| other.to_string());
                    return Err(tx!(
                        "OpenRouter: the video was not generated ({other}): {why}",
                        "OpenRouter: el vídeo no se generó ({other}): {why}"
                    ));
                }
            }
            let _ = pause(self.poll_every, cancel).await;
        }
    }

    /// `GET /videos/models`: what each video model accepts.
    pub async fn video_models(
        &self,
    ) -> Result<Vec<super::openrouter_input::OpenRouterVideoModel>, String> {
        let listing = json_or_error(
            "OpenRouter",
            self.http
                .get(format!("{}/videos/models", self.base))
                .header("Authorization", self.auth())
                .send()
                .await
                .map_err(|e| format!("OpenRouter: {e}"))?,
        )
        .await?;
        let items = listing.get("data").cloned().unwrap_or(listing);
        serde_json::from_value(items)
            .map_err(|e| tx!("OpenRouter: model listing cannot be read: {e}", "OpenRouter: listado de modelos ilegible: {e}"))
    }

    pub fn key_header(&self) -> String {
        self.auth()
    }
}

/// Download a produced file. `auth` is the provider's header value when the
/// file needs it (OpenRouter's video content), `None` for public CDN URLs.
pub async fn download(url: &str, auth: Option<&str>) -> Result<Vec<u8>, String> {
    let mut request = http_client().get(url);
    if let Some(auth) = auth {
        request = request.header("Authorization", auth);
    }
    let response = request
        .send()
        .await
        .map_err(|e| tx!("could not download {url}: {e}", "no se pudo descargar {url}: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(provider_error(
            pick("the download", "la descarga"),
            status,
            &body,
        ));
    }
    response
        .bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| tx!("the download of {url} was cut short: {e}", "la descarga de {url} se cortó: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn a_rejected_key_is_said_to_be_invalid_not_missing() {
        let message = provider_error(
            "fal",
            reqwest::StatusCode::UNAUTHORIZED,
            r#"{"detail":"invalid key credentials"}"#,
        );
        assert!(message.contains("fal respondió 401"), "{message}");
        assert!(message.contains("invalid key credentials"), "{message}");
        assert!(
            message.contains("REJECTED as invalid"),
            "a 401 says the key does not work, not that it is missing: {message}"
        );
        assert!(message.contains("`server`"), "{message}");
    }

    #[test]
    fn another_error_keeps_the_providers_own_words_alone() {
        let message = provider_error(
            "fal",
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"detail":"queue full"}"#,
        );
        assert_eq!(message, "fal respondió 500: queue full");
    }

    #[test]
    fn the_answer_of_a_provider_is_said_in_the_persons_language() {
        let english = crate::lang::with_spanish(false, || {
            provider_error(
                "fal",
                reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"detail":"queue full"}"#,
            )
        });
        assert_eq!(english, "fal answered 500: queue full");
        let rejected =
            crate::lang::with_spanish(false, || provider_error("fal", reqwest::StatusCode::UNAUTHORIZED, ""));
        assert!(rejected.starts_with("fal answered 401: "), "{rejected}");
    }

    /// A tiny HTTP server: answers each request with the next canned reply
    /// registered for its method and path, and records what it received.
    #[derive(Clone, Default)]
    struct Mock {
        routes: Arc<Mutex<Vec<(String, String, VecDeque<(u16, String)>)>>>,
        seen: Arc<Mutex<Vec<(String, String, String, String)>>>,
    }

    impl Mock {
        fn on(&self, method: &str, path: &str, status: u16, body: &str) -> &Self {
            let mut routes = self.routes.lock().unwrap();
            match routes.iter_mut().find(|(m, p, _)| m == method && p == path) {
                Some((_, _, replies)) => replies.push_back((status, body.to_string())),
                None => routes.push((
                    method.to_string(),
                    path.to_string(),
                    VecDeque::from([(status, body.to_string())]),
                )),
            }
            self
        }

        /// (method, path, authorization header, body) of each request.
        fn seen(&self) -> Vec<(String, String, String, String)> {
            self.seen.lock().unwrap().clone()
        }

        async fn start(&self) -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let mock = self.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else {
                        break;
                    };
                    let mock = mock.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 8192];
                        let (head, body) = loop {
                            let n = socket.read(&mut chunk).await.unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                                let length = head
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        k.eq_ignore_ascii_case("content-length")
                                            .then(|| v.trim().parse::<usize>().ok())?
                                    })
                                    .unwrap_or(0);
                                while buf.len() < end + 4 + length {
                                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                                    if n == 0 {
                                        break;
                                    }
                                    buf.extend_from_slice(&chunk[..n]);
                                }
                                let body = String::from_utf8_lossy(&buf[end + 4..]).to_string();
                                break (head, body);
                            }
                        };
                        let mut first = head.lines().next().unwrap_or("").split_whitespace();
                        let method = first.next().unwrap_or("").to_string();
                        let path = first.next().unwrap_or("").to_string();
                        let auth = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("authorization")
                                    .then(|| v.trim().to_string())
                            })
                            .unwrap_or_default();
                        mock.seen
                            .lock()
                            .unwrap()
                            .push((method.clone(), path.clone(), auth, body));
                        let (status, reply) = {
                            let mut routes = mock.routes.lock().unwrap();
                            routes
                                .iter_mut()
                                .find(|(m, p, _)| *m == method && *p == path)
                                .and_then(|(_, _, replies)| {
                                    if replies.len() > 1 {
                                        replies.pop_front()
                                    } else {
                                        replies.front().cloned()
                                    }
                                })
                                .unwrap_or((404, "{\"detail\":\"no route\"}".into()))
                        };
                        let response = format!(
                            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                            reply.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    });
                }
            });
            format!("http://{addr}")
        }
    }

    #[tokio::test]
    async fn fal_queues_polls_and_returns_the_image_urls() {
        let mock = Mock::default();
        let base = mock.start().await;
        mock.on(
            "POST",
            "/meta/muse-image/edit",
            200,
            &format!(
                r#"{{"request_id":"r1","status_url":"{base}/meta/muse-image/requests/r1/status","response_url":"{base}/meta/muse-image/requests/r1","cancel_url":"{base}/meta/muse-image/requests/r1/cancel"}}"#
            ),
        );
        mock.on(
            "GET",
            "/meta/muse-image/requests/r1/status",
            200,
            r#"{"status":"IN_QUEUE","queue_position":2}"#,
        )
        .on(
            "GET",
            "/meta/muse-image/requests/r1/status",
            200,
            r#"{"status":"IN_PROGRESS"}"#,
        )
        .on(
            "GET",
            "/meta/muse-image/requests/r1/status",
            200,
            r#"{"status":"COMPLETED"}"#,
        );
        mock.on(
            "GET",
            "/meta/muse-image/requests/r1",
            200,
            r#"{"images":[{"url":"https://cdn.fal/a.webp","content_type":"image/webp"},{"url":"https://cdn.fal/b.webp","content_type":"image/webp"}]}"#,
        );

        let client = FalClient::new("secret")
            .with_queue_base(&base)
            .with_poll_every(Duration::from_millis(5));
        let mut progress = Vec::new();
        let outcome = client
            .run(
                "meta/muse-image/edit",
                &serde_json::json!({"prompt":"p","image_urls":["https://x/a.png"]}),
                &CancellationToken::new(),
                |p| progress.push(p),
            )
            .await
            .unwrap();

        assert_eq!(outcome.job_id.as_deref(), Some("r1"));
        assert_eq!(
            outcome.files,
            vec![
                GeneratedFile::Url {
                    url: "https://cdn.fal/a.webp".into(),
                    media_type: Some("image/webp".into()),
                    needs_auth: false
                },
                GeneratedFile::Url {
                    url: "https://cdn.fal/b.webp".into(),
                    media_type: Some("image/webp".into()),
                    needs_auth: false
                },
            ]
        );
        assert!(progress.contains(&GenerationProgress::Queued { position: Some(2) }));
        assert!(progress.contains(&GenerationProgress::Running));
        let seen = mock.seen();
        assert_eq!(seen[0].2, "Key secret");
        assert!(seen[0].3.contains("image_urls"));
    }

    #[tokio::test]
    async fn fal_reads_a_video_result_and_a_provider_error_is_readable() {
        let mock = Mock::default();
        let base = mock.start().await;
        mock.on(
            "POST",
            "/bytedance/seedance-2.0/text-to-video",
            200,
            &format!(
                r#"{{"request_id":"v1","status_url":"{base}/s/v1","response_url":"{base}/r/v1"}}"#
            ),
        );
        mock.on("GET", "/s/v1", 200, r#"{"status":"COMPLETED"}"#);
        mock.on(
            "GET",
            "/r/v1",
            200,
            r#"{"video":{"url":"https://cdn.fal/v.mp4","content_type":"video/mp4"}}"#,
        );
        let client = FalClient::new("k")
            .with_queue_base(&base)
            .with_poll_every(Duration::from_millis(5));
        let outcome = client
            .run(
                "bytedance/seedance-2.0/text-to-video",
                &serde_json::json!({"prompt":"p"}),
                &CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(
            outcome.files,
            vec![GeneratedFile::Url {
                url: "https://cdn.fal/v.mp4".into(),
                media_type: Some("video/mp4".into()),
                needs_auth: false
            }]
        );

        mock.on(
            "POST",
            "/bad/endpoint",
            422,
            r#"{"detail":[{"msg":"field required","loc":["body","image_url"]}]}"#,
        );
        let error = client
            .run(
                "bad/endpoint",
                &serde_json::json!({}),
                &CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap_err();
        assert!(
            error.contains("422") && error.contains("field required"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn openrouter_image_comes_back_as_bytes_with_its_cost() {
        let mock = Mock::default();
        let base = mock.start().await;
        let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG fake");
        mock.on(
            "POST",
            "/images",
            200,
            &format!(r#"{{"data":[{{"b64_json":"{png}","media_type":"image/png"}}],"usage":{{"cost":0.04}}}}"#),
        );
        let client = OpenRouterClient::new("or-key").with_base(&base);
        let outcome = client
            .generate_image(&serde_json::json!({"model":"m","prompt":"p"}))
            .await
            .unwrap();
        assert_eq!(
            outcome.files,
            vec![GeneratedFile::Bytes {
                bytes: b"\x89PNG fake".to_vec(),
                media_type: Some("image/png".into())
            }]
        );
        assert_eq!(outcome.cost_usd, Some(0.04));
        assert_eq!(mock.seen()[0].2, "Bearer or-key");
    }

    #[tokio::test]
    async fn openrouter_video_is_submitted_polled_and_fetched_with_the_key() {
        let mock = Mock::default();
        let base = mock.start().await;
        mock.on(
            "POST",
            "/videos",
            202,
            &format!(r#"{{"id":"j1","polling_url":"{base}/videos/j1","status":"pending"}}"#),
        );
        mock.on("GET", "/videos/j1", 200, r#"{"id":"j1","status":"in_progress"}"#).on(
            "GET",
            "/videos/j1",
            200,
            &format!(r#"{{"id":"j1","status":"completed","unsigned_urls":["{base}/videos/j1/content?index=0"],"usage":{{"cost":0.25}}}}"#),
        );
        let client = OpenRouterClient::new("or-key")
            .with_base(&base)
            .with_poll_every(Duration::from_millis(5));
        let mut progress = Vec::new();
        let outcome = client
            .run_video(
                &serde_json::json!({"model":"google/veo-3.1","prompt":"p"}),
                &CancellationToken::new(),
                |p| progress.push(p),
            )
            .await
            .unwrap();
        assert_eq!(outcome.cost_usd, Some(0.25));
        assert_eq!(outcome.job_id.as_deref(), Some("j1"));
        assert_eq!(
            outcome.files,
            vec![GeneratedFile::Url {
                url: format!("{base}/videos/j1/content?index=0"),
                media_type: Some("video/mp4".into()),
                needs_auth: true
            }]
        );
        assert!(progress.contains(&GenerationProgress::Running));

        // A fresh server: the mock keeps serving a route's last reply, so the
        // failing job needs its own.
        let mock = Mock::default();
        let base = mock.start().await;
        let client = OpenRouterClient::new("or-key")
            .with_base(&base)
            .with_poll_every(Duration::from_millis(5));
        mock.on(
            "POST",
            "/videos",
            202,
            &format!(r#"{{"id":"j2","polling_url":"{base}/videos/j2"}}"#),
        );
        mock.on(
            "GET",
            "/videos/j2",
            200,
            r#"{"id":"j2","status":"failed","error":"content policy"}"#,
        );
        let error = client
            .run_video(
                &serde_json::json!({"model":"m","prompt":"p"}),
                &CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap_err();
        assert!(error.contains("content policy"), "{error}");
    }

    #[tokio::test]
    async fn a_cancelled_job_stops_waiting() {
        let mock = Mock::default();
        let base = mock.start().await;
        mock.on("POST", "/x/y", 200, &format!(r#"{{"request_id":"c1","status_url":"{base}/s/c1","response_url":"{base}/r/c1","cancel_url":"{base}/c/c1"}}"#));
        mock.on(
            "GET",
            "/s/c1",
            200,
            r#"{"status":"IN_QUEUE","queue_position":9}"#,
        );
        mock.on("PUT", "/c/c1", 202, r#"{}"#);
        let client = FalClient::new("k")
            .with_queue_base(&base)
            .with_poll_every(Duration::from_millis(5));
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            trigger.cancel();
        });
        let error = client
            .run("x/y", &serde_json::json!({}), &cancel, |_| {})
            .await
            .unwrap_err();
        assert!(error.contains("cancel"), "{error}");
        assert!(
            mock.seen()
                .iter()
                .any(|(m, p, ..)| m == "PUT" && p == "/c/c1"),
            "the queued job is cancelled at fal too"
        );
    }
}
