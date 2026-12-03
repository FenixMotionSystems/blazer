//! Silence limits and empty-stream diagnosis for LLM streams.
//!
//! Until this existed the only bound on a provider call was a 30 s
//! `connect_timeout`. A provider that accepted the connection and then stalled
//! hung the turn forever, and a stream that ended with only reasoning, or with
//! an error object inside an HTTP 200, ended as an EMPTY answer with nothing
//! said about why.
//!
//! Two deadlines, deliberately separate, and NO total timeout:
//!
//! * **first byte** — from sending the request to the first thing that
//!   arrives on the stream. A local llama.cpp sends nothing while it prefills
//!   a big prompt, which on a Tesla P100 or an MI50 takes minutes, so this one
//!   is the most generous.
//! * **silence** — the longest gap between two consecutive arrivals once the
//!   stream has started. ANY bytes count as activity: reasoning chunks,
//!   tool-call deltas and SSE keep-alive comments all reset it, because they
//!   all prove the provider is alive.
//!
//! A slow model that keeps producing is never cut, however long the answer.

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::llm::StreamEvent;

/// The two deadlines of one provider. See the module docs for what each one
/// measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamLimits {
    pub first_byte: Duration,
    pub silence: Duration,
}

impl StreamLimits {
    /// Local and LAN endpoints (llama.cpp, vLLM, LM Studio on this machine or
    /// on the GPU box next door): 15 minutes to the first byte, 5 of silence.
    ///
    /// The first-byte figure has to cover prefill. llama.cpp on a P100 reads
    /// roughly 300-500 prompt tokens per second, so a 150k-token context is
    /// 5-8 minutes of pure silence before the first token; 15 minutes leaves
    /// headroom for a bigger prompt or a busy card. The silence figure covers
    /// a context shift or a long grammar-constrained tool call between two
    /// tokens on a slow card.
    pub const LOCAL: StreamLimits = StreamLimits {
        first_byte: Duration::from_secs(900),
        silence: Duration::from_secs(300),
    };

    /// Cloud endpoints: 5 minutes to the first byte, 3 of silence.
    ///
    /// Not tighter because hidden reasoning is silent: a high-effort model on
    /// chat completions returns nothing until it has finished thinking, and
    /// the Responses API sends no frames between the start of a hidden
    /// reasoning item and its end. Codex uses 5 minutes of idle for the same
    /// reason. Anything that still stalls past that is a dead connection, not
    /// a slow model.
    pub const CLOUD: StreamLimits = StreamLimits {
        first_byte: Duration::from_secs(300),
        silence: Duration::from_secs(180),
    };

    /// What a local client waits on when the endpoint is a blazer-server
    /// relay. The relay enforces the real provider's limits itself (and says
    /// which one tripped), so the client must not cut first: it only exists to
    /// bound a relay that is itself dead. Deliberately above every default and
    /// every sensible override.
    pub const BEHIND_RELAY: StreamLimits = StreamLimits {
        first_byte: Duration::from_secs(3600),
        silence: Duration::from_secs(1200),
    };

    /// Defaults by the provider's declared `source` ("local" | "lan" |
    /// "cloud"). Anything else, or nothing, is treated as local: the generous
    /// side is the safe one, because cutting a slow model that was working is
    /// worse than waiting for a dead one.
    pub fn for_source(source: Option<&str>) -> Self {
        match source.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("cloud") => Self::CLOUD,
            _ => Self::LOCAL,
        }
    }

    /// Like [`for_source`](Self::for_source), but when the provider declared
    /// no `source` it is inferred from the address: loopback, private and
    /// link-local IPs, `localhost`, `.local` and single-label host names are
    /// local; everything else is cloud.
    pub fn for_endpoint(source: Option<&str>, base_url: &str) -> Self {
        if source.is_some_and(|s| !s.trim().is_empty()) {
            return Self::for_source(source);
        }
        if endpoint_is_local(base_url) {
            Self::LOCAL
        } else {
            Self::CLOUD
        }
    }

    /// Apply the per-provider overrides, in seconds. `None` or `0` keeps the
    /// default (zero would mean "cut immediately", which nobody wants).
    pub fn with_overrides(
        mut self,
        first_byte_secs: Option<u64>,
        silence_secs: Option<u64>,
    ) -> Self {
        if let Some(secs) = first_byte_secs.filter(|s| *s > 0) {
            self.first_byte = Duration::from_secs(secs);
        }
        if let Some(secs) = silence_secs.filter(|s| *s > 0) {
            self.silence = Duration::from_secs(secs);
        }
        self
    }
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self::LOCAL
    }
}

pub fn endpoint_is_local(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return true;
    };
    let Some(host) = url.host_str() else {
        return true;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => {
            let name = host.to_ascii_lowercase();
            name == "localhost" || name.ends_with(".local") || !name.contains('.')
        }
    }
}

/// Human duration for a message: "250 ms", "45 s", "12 min".
pub fn describe_duration(duration: Duration) -> String {
    let ms = duration.as_millis();
    if ms < 1000 {
        format!("{ms} ms")
    } else if duration.as_secs() < 120 {
        format!("{} s", duration.as_secs())
    } else {
        format!("{} min", duration.as_secs() / 60)
    }
}

/// The running deadline of one stream. Built when the request is about to be
/// sent, so the first-byte allowance covers the wait for the response head as
/// well as for the first body chunk (llama.cpp may send its headers only when
/// the first token is ready).
///
/// Wrap every wait in `tokio::time::timeout_at(clock.deadline(), ...)` and call
/// [`touch`](Self::touch) whenever something arrives. On expiry,
/// [`stall_message`](Self::stall_message) says which limit tripped.
#[derive(Debug, Clone, Copy)]
pub struct StreamClock {
    limits: StreamLimits,
    deadline: Instant,
    started: bool,
}

impl StreamClock {
    pub fn start(limits: StreamLimits) -> Self {
        Self {
            limits,
            deadline: Instant::now() + limits.first_byte,
            started: false,
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Something arrived: from now on the silence limit applies.
    pub fn touch(&mut self) {
        self.started = true;
        self.deadline = Instant::now() + self.limits.silence;
    }

    pub fn started(&self) -> bool {
        self.started
    }

    /// What to tell the user when the deadline passes. Worded to avoid the
    /// phrases the send-retry and error classifiers key on ("timed out",
    /// "rate limit", "context window"), so the prose alone never triggers a
    /// retry. Each case carries a mark of Blazer's own instead
    /// ([`FIRST_BYTE_STALL_MARK`], [`MID_STREAM_SILENCE_MARK`]): the agent loop
    /// must not have to guess either of them from words.
    pub fn stall_message(&self) -> String {
        if self.started {
            format!(
                "{MID_STREAM_SILENCE_MARK}the provider went silent: nothing arrived for {} in \
                 the middle of the answer (silence limit). The connection is probably dead; try \
                 again, or raise `silence_timeout_secs` for this provider if the model is just \
                 slow",
                describe_duration(self.limits.silence)
            )
        } else {
            format!(
                "{FIRST_BYTE_STALL_MARK}no response from the provider within {} (first-byte \
                 limit). A local model may still be reading a very large prompt: raise \
                 `first_byte_timeout_secs` for this provider if so; otherwise the provider is \
                 stuck, try again",
                describe_duration(self.limits.first_byte)
            )
        }
    }
}

/// The mark a first-byte stall carries at the head of its message.
///
/// The message string is the only channel between the provider clients and the
/// agent loop, and the loop retries this case on a budget of its own. The words
/// of a stall are deliberately unlike any provider's, so the loop needs a mark
/// no provider prose could ever produce — not another phrase to guess from.
pub const FIRST_BYTE_STALL_MARK: &str = "[blazer:first-byte-stall] ";

/// The mark a silence in the middle of an answer carries.
///
/// Same reason as [`FIRST_BYTE_STALL_MARK`], and a different case: the stream
/// had started answering and stopped. Codex asks again when a stream goes idle
/// (`model-provider-info/src/lib.rs:74-75`, five retries of 300 s), and a turn
/// that died mid-sentence on a dead connection deserves the same. Its own mark
/// because the guarantee below still holds — no provider prose can trigger a
/// retry of this case, only the guard that wrote it.
pub const MID_STREAM_SILENCE_MARK: &str = "[blazer:mid-stream-silence] ";

/// Whether this error is a first-byte stall: the provider accepted the request
/// and never began answering.
pub fn is_first_byte_stall(message: &str) -> bool {
    message.starts_with(FIRST_BYTE_STALL_MARK)
}

/// Whether this error is a stream that started answering and then went quiet.
pub fn is_mid_stream_silence(message: &str) -> bool {
    message.starts_with(MID_STREAM_SILENCE_MARK)
}

/// The message without Blazer's own marks, for anyone who reads it.
pub fn without_stall_mark(message: &str) -> &str {
    message
        .strip_prefix(FIRST_BYTE_STALL_MARK)
        .or_else(|| message.strip_prefix(MID_STREAM_SILENCE_MARK))
        .unwrap_or(message)
}

// ── Errors delivered inside the stream ──────────────────────────────────────

/// If this SSE frame carries an error, the text to show for it.
///
/// Covers the OpenAI shapes (`{"error":{"message":..,"type":..,"code":..}}`,
/// `{"error":"text"}`), Anthropic's `event: error` frame
/// (`{"type":"error","error":{"type":"overloaded_error","message":".."}}`) and
/// any frame that follows an `event: error` line, whatever its body looks
/// like. A provider that fails mid-answer often does it inside a 200, so the
/// status line cannot be trusted to say so.
pub fn stream_error_in_frame(event_name: Option<&str>, data: &Value) -> Option<String> {
    let announced = event_name.is_some_and(|name| name.trim().eq_ignore_ascii_case("error"));
    let typed = data.get("type").and_then(Value::as_str) == Some("error");
    let error = data.get("error").filter(|e| !e.is_null());
    if !announced && !typed && error.is_none() {
        return None;
    }
    let body = error.unwrap_or(data);
    let text = match body {
        Value::String(text) => text.clone(),
        Value::Object(map) => {
            let message = map
                .get("message")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty());
            let kind = map
                // `code` before `type`: `type` is often only the category of
                // the object (`upstream_error`), while `code` is the word the
                // provider decides with (`server_is_overloaded`,
                // `context_length_exceeded`) and the one Codex reads
                // (`codex-api/src/error.rs:97-208`). A `response.failed` puts
                // both on the wire, and keeping `type` lost the code.
                .get("code")
                .or_else(|| map.get("type"))
                .and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .filter(|k| !k.is_empty() && k != "error");
            match (message, kind) {
                (Some(message), Some(kind)) => format!("{message} ({kind})"),
                (Some(message), None) => message.to_string(),
                (None, Some(kind)) => kind,
                (None, None) => body.to_string(),
            }
        }
        other => other.to_string(),
    };
    // What a spent subscription's window is, when the wire says it as fields.
    //
    // The relay forwards the provider's 429 as an error object carrying
    // `type: "usage_limit_reached"` and the hour (`resets_at`,
    // `resets_in_seconds`, `window_minutes`), because the prose beside them is
    // a provider's JSON body with no shape of its own. Read those first: the
    // text markers below are only what a provider that says it in words — or a
    // client with no relay in front of it — leaves behind. Appended after the
    // truncation so a long body cannot cut the hour off.
    let mut text: String = text.chars().take(500).collect();
    if let Some(window) = crate::provider_error::subscription_window_from_object(body) {
        text.push_str(&crate::provider_error::subscription_marker(&window));
    }
    Some(text)
}

/// The message for an error frame found inside the stream.
pub fn stream_error_message(detail: &str) -> String {
    format!("the provider sent an error inside the stream: {detail}")
}

// ── Empty-stream diagnosis ──────────────────────────────────────────────────

/// What a stream that ended with no text and no tool calls did produce.
#[derive(Debug, Clone, Default)]
pub struct EmptyStream<'a> {
    /// Characters of reasoning / thinking text received.
    pub reasoning_chars: usize,
    /// Reasoning happened but the provider does not expose its text (an
    /// encrypted Responses item, a redacted thinking block).
    pub reasoning_hidden: bool,
    /// Why the provider says it stopped, when it said.
    pub finish_reason: Option<&'a str>,
    /// The last thing seen on the wire, for the "nothing" case.
    pub detail: Option<&'a str>,
}

/// Whether a stream with no text and no tool calls is a failure.
///
/// Visible reasoning that ended on a natural stop is not: the agent sees the
/// thinking, nudges the model to continue and the turn goes on (MiMo does
/// this between tool rounds). Everything else could not have answered — cut
/// by the output limit, no ending at all, hidden reasoning, or nothing.
pub fn is_empty_stream_failure(stream: &EmptyStream<'_>) -> bool {
    let natural_stop = stream.finish_reason.map(str::trim).is_some_and(|reason| {
        !reason.is_empty() && !matches!(reason, "length" | "max_tokens" | "max_output_tokens")
    });
    !(stream.reasoning_chars > 0 && natural_stop)
}

/// Say WHY a stream produced no answer, instead of handing back an empty one.
///
/// Error frames are diagnosed where they are found (see
/// [`stream_error_message`]); this covers the two silent endings.
pub fn diagnose_empty_stream(stream: &EmptyStream<'_>) -> String {
    let finish = stream
        .finish_reason
        .map(str::trim)
        .filter(|r| !r.is_empty())
        // Anthropic's `max_tokens` would read as a context overflow to the
        // error classifier, and the agent would compact and retry a turn that
        // simply spent its output allowance thinking.
        .map(|r| {
            format!(
                " (finish reason: {})",
                r.replace("max_tokens", "max tokens")
            )
        })
        .unwrap_or_default();
    if stream.reasoning_chars > 0 || stream.reasoning_hidden {
        let amount = if stream.reasoning_chars > 0 {
            format!("{} characters", stream.reasoning_chars)
        } else {
            "hidden by the provider, no text available".to_string()
        };
        return format!(
            "the model only produced reasoning ({amount}) and no answer{finish}. It may have \
             spent its whole output allowance thinking: try again, raise the output limit or \
             lower the reasoning effort"
        );
    }
    let mut message =
        format!("the stream closed with nothing: no text, no reasoning, no tool calls{finish}");
    if let Some(detail) = stream.detail.map(str::trim).filter(|d| !d.is_empty()) {
        message.push_str(": ");
        message.push_str(&detail.chars().take(500).collect::<String>());
    }
    message
}

// ── Guarding a whole event channel ──────────────────────────────────────────

/// Put the two deadlines on an already-built event channel.
///
/// The provider clients guard their own HTTP streams, and that is where the
/// precise deadline lives (only there are keep-alive comments visible). This is
/// the backstop for anything that hands back a channel and then never writes
/// to it — used by the relay, which must not wait forever for a first event
/// whatever is behind it.
///
/// Every event counts as activity. On expiry a single `Error` is delivered, the
/// inner receiver is dropped, and the channel closes.
pub fn guard_events(
    mut inner: mpsc::Receiver<StreamEvent>,
    limits: StreamLimits,
) -> mpsc::Receiver<StreamEvent> {
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        let mut clock = StreamClock::start(limits);
        loop {
            match tokio::time::timeout_at(clock.deadline(), inner.recv()).await {
                Ok(Some(event)) => {
                    clock.touch();
                    let terminal =
                        matches!(event, StreamEvent::Done { .. } | StreamEvent::Error { .. });
                    if tx.send(event).await.is_err() || terminal {
                        break;
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    let _ = tx
                        .send(StreamEvent::Error {
                            message: clock.stall_message(),
                        })
                        .await;
                    break;
                }
            }
        }
    });
    rx
}

// ── Test support: a scripted SSE server ─────────────────────────────────────

#[cfg(test)]
pub(crate) mod test_server {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One step of what the server does on the first POST it receives.
    pub enum Step {
        /// Write the 200 response head (`text/event-stream`).
        Head,
        /// Write raw bytes (SSE lines).
        Write(&'static str),
        /// Wait this long.
        Sleep(Duration),
        /// Never do anything again (the client must give up on its own).
        Hang,
        /// Close the connection.
        Close,
    }

    /// Serve `steps` on the first POST; answer any other request (the OpenAI
    /// client probes `GET /props`) with a 404. Returns the base URL.
    pub async fn spawn(steps: Vec<Step>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut steps = Some(steps);
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let head = read_head(&mut socket).await;
                if !head.starts_with("POST") {
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .await;
                    let _ = socket.shutdown().await;
                    continue;
                }
                let Some(steps) = steps.take() else {
                    return;
                };
                tokio::spawn(async move {
                    for step in steps {
                        match step {
                            Step::Head => {
                                let _ = socket
                                    .write_all(
                                        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n",
                                    )
                                    .await;
                            }
                            Step::Write(text) => {
                                let _ = socket.write_all(text.as_bytes()).await;
                                let _ = socket.flush().await;
                            }
                            Step::Sleep(duration) => tokio::time::sleep(duration).await,
                            Step::Hang => tokio::time::sleep(Duration::from_secs(3600)).await,
                            Step::Close => {
                                let _ = socket.shutdown().await;
                                return;
                            }
                        }
                    }
                    let _ = socket.shutdown().await;
                });
                return;
            }
        });
        format!("http://{addr}")
    }

    async fn read_head(socket: &mut tokio::net::TcpStream) -> String {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 8192];
        let mut head_end = None;
        while head_end.is_none() {
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    head_end = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                }
            }
        }
        let head_end = head_end.unwrap_or(buf.len());
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let content_length: usize = head
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .and_then(|v| v.trim().parse().ok())
            })
            .unwrap_or(0);
        while buf.len() < head_end + content_length {
            match socket.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The relay names the class and the hour as fields, because the prose
    /// beside them is a provider's JSON body with no shape of its own. This is
    /// the client's half: what the frame says has to reach the classifier and
    /// the notice without any of it being read out of the text.
    #[test]
    fn a_relay_that_names_the_window_is_read_before_its_prose() {
        use crate::provider_error::{classify, subscription_limit_notice, ProviderErrorKind};

        // No hour anywhere in the prose — the marker can only come from the
        // fields. `resets_at` is an epoch in 2026.
        let frame = json!({
            "error": {
                "message": "HTTP 429 (rate limit / quota): slow down",
                "type": "usage_limit_reached",
                "resets_at": 1_764_000_000i64,
                "window_minutes": 300,
            }
        });
        let detail = stream_error_in_frame(None, &frame).expect("an error frame");
        let kind = classify(None, &detail);
        assert_eq!(
            kind,
            ProviderErrorKind::SubscriptionLimit,
            "the wire named the class: {detail}"
        );
        assert!(!crate::provider_error::is_retryable(kind), "{detail}");
        let notice = subscription_limit_notice(kind, &detail).expect("a notice");
        assert!(
            notice.contains("5 h") && notice.contains("5-hour"),
            "the window travels too: {notice}"
        );
        assert!(
            !notice.contains("cuando se renueve la ventana"),
            "the hour cannot be missing when the frame gave it: {notice}"
        );
    }

    #[test]
    fn defaults_are_generous_and_cloud_is_the_tighter_one() {
        let local = StreamLimits::for_source(Some("local"));
        let lan = StreamLimits::for_source(Some("lan"));
        let cloud = StreamLimits::for_source(Some("cloud"));
        assert_eq!(local, lan);
        assert!(
            local.first_byte >= Duration::from_secs(600),
            "prefill of a big prompt takes minutes"
        );
        assert!(cloud.first_byte < local.first_byte);
        assert!(cloud.silence < local.silence);
        assert!(cloud.first_byte >= Duration::from_secs(120));
        // Unknown falls on the generous side.
        assert_eq!(StreamLimits::for_source(None), local);
        assert_eq!(StreamLimits::for_source(Some("mars")), local);
    }

    #[test]
    fn overrides_replace_only_what_they_set_and_ignore_zero() {
        let base = StreamLimits::CLOUD;
        let tuned = base.with_overrides(Some(1200), None);
        assert_eq!(tuned.first_byte, Duration::from_secs(1200));
        assert_eq!(tuned.silence, base.silence);
        assert_eq!(base.with_overrides(Some(0), Some(0)), base);
    }

    #[test]
    fn a_missing_source_is_inferred_from_the_address() {
        for local in [
            "http://localhost:8081",
            "http://127.0.0.1:8080/v1",
            "http://192.168.1.50:8080",
            "http://10.0.0.7",
            "http://server:8080",
            "http://gpu.local:8080",
        ] {
            assert_eq!(
                StreamLimits::for_endpoint(None, local),
                StreamLimits::LOCAL,
                "{local}"
            );
        }
        assert_eq!(
            StreamLimits::for_endpoint(None, "https://api.openai.com/v1"),
            StreamLimits::CLOUD
        );
        // A declared source always wins over the address.
        assert_eq!(
            StreamLimits::for_endpoint(Some("cloud"), "http://localhost:1"),
            StreamLimits::CLOUD
        );
        assert_eq!(
            StreamLimits::for_endpoint(Some("local"), "https://api.openai.com/v1"),
            StreamLimits::LOCAL
        );
    }

    #[test]
    fn the_stall_message_names_the_limit_that_tripped_and_avoids_retry_words() {
        let mut clock = StreamClock::start(StreamLimits {
            first_byte: Duration::from_secs(600),
            silence: Duration::from_secs(90),
        });
        let first = clock.stall_message();
        assert!(
            first.contains("first-byte") && first.contains("10 min"),
            "{first}"
        );
        clock.touch();
        let mid = clock.stall_message();
        assert!(mid.contains("silent") && mid.contains("90 s"), "{mid}");
        for message in [&first, &mid] {
            let lowered = message.to_ascii_lowercase();
            assert!(
                !lowered.contains("timed out"),
                "would be retried by the send loop"
            );
        }
        // The first byte has its own class and its own budget (see
        // `a_first_byte_stall_is_marked_and_the_mark_is_not_shown`); a silence
        // after the stream started is the other case, and it is retryable
        // (see `a_silence_after_the_first_event_is_retryable`).
        assert_eq!(
            crate::provider_error::classify(None, &first),
            crate::provider_error::ProviderErrorKind::FirstByteStall
        );
        assert_eq!(
            crate::provider_error::classify(None, &mid),
            crate::provider_error::ProviderErrorKind::ServerError
        );
    }

    /// 03-12: ChatGPT stopped sending in the middle of an answer and the turn
    /// died on it, while Codex asks again (`model-provider-info/src/lib.rs:74-75`:
    /// five stream retries, 300 s of idle). The wording of the cut is
    /// deliberately unlike any provider's, so the case carries Blazer's own
    /// mark instead of relying on prose the classifier could guess from.
    #[test]
    fn a_silence_after_the_first_event_is_retryable() {
        use crate::provider_error::{classify, is_retryable, ProviderErrorKind};

        let limits = StreamLimits {
            first_byte: Duration::from_secs(300),
            silence: Duration::from_secs(180),
        };
        let mut clock = StreamClock::start(limits);
        clock.touch();
        let message = clock.stall_message();
        let kind = classify(None, &message);
        assert_eq!(kind, ProviderErrorKind::ServerError, "{message}");
        assert!(
            is_retryable(kind),
            "a stream that went silent is asked again: {kind:?} — {message}"
        );
        assert!(
            !without_stall_mark(&message).contains("[blazer:"),
            "the mark must not reach the person: {message}"
        );
        // Not the first-byte case: that one never began answering and has a
        // budget of its own, so the two must not be confused.
        assert!(!is_first_byte_stall(&message), "{message}");
    }

    /// 18-11: OpenCode Go now and then takes more than the 5-minute
    /// first-byte limit, and the cut ended the turn because the wording had
    /// been made deliberately unclassifiable. The case now carries a mark no
    /// provider prose could produce, so the agent loop can retry it on its own
    /// budget; the mark is stripped before anyone reads the message.
    #[test]
    fn a_first_byte_stall_is_marked_and_the_mark_is_not_shown() {
        let limits = StreamLimits {
            first_byte: Duration::from_secs(300),
            silence: Duration::from_secs(90),
        };
        let mut clock = StreamClock::start(limits);
        let first = clock.stall_message();
        assert!(is_first_byte_stall(&first), "{first}");
        assert!(without_stall_mark(&first).contains("first-byte limit"));
        assert!(
            !without_stall_mark(&first).contains("["),
            "no mark survives in the text a person reads: {first}"
        );

        // Silence in the middle of an answer is NOT this case: the stream had
        // started, so it carries its own mark and its own retry (see
        // `a_silence_after_the_first_event_is_retryable`).
        clock.touch();
        let mid = clock.stall_message();
        assert!(!is_first_byte_stall(&mid), "{mid}");
        assert!(
            !without_stall_mark(&mid).contains("[blazer:"),
            "its own mark is stripped too: {mid}"
        );

        // Anything a provider writes is left alone.
        assert_eq!(without_stall_mark("HTTP 429: slow down"), "HTTP 429: slow down");
        assert!(!is_first_byte_stall("HTTP 429: slow down"));
    }

    #[test]
    fn error_frames_are_read_in_every_shape() {
        let openai =
            json!({"error": {"message": "The server had an error", "type": "server_error"}});
        assert_eq!(
            stream_error_in_frame(None, &openai).as_deref(),
            Some("The server had an error (server_error)")
        );
        let plain = json!({"error": "upstream exploded"});
        assert_eq!(
            stream_error_in_frame(None, &plain).as_deref(),
            Some("upstream exploded")
        );
        let anthropic = json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}});
        assert_eq!(
            stream_error_in_frame(Some("error"), &anthropic).as_deref(),
            Some("Overloaded (overloaded_error)")
        );
        // `event: error` with a body that has no `error` key at all.
        let bare = json!({"message": "boom"});
        assert_eq!(
            stream_error_in_frame(Some("error"), &bare).as_deref(),
            Some("boom")
        );
        // Ordinary frames are not errors, and neither is a null `error`.
        assert!(
            stream_error_in_frame(None, &json!({"choices": [{"delta": {"content": "hi"}}]}))
                .is_none()
        );
        assert!(stream_error_in_frame(None, &json!({"choices": [], "error": null})).is_none());
        assert!(
            stream_error_in_frame(Some("message_start"), &json!({"type": "message_start"}))
                .is_none()
        );
        // The code is the machine word that says whether asking again can
        // help, so it decides the parenthetical when a generic `type` rides
        // beside it — the shape a `response.failed` carries.
        let both = json!({
            "error": {
                "message": "An error occurred while processing your request",
                "type": "upstream_error",
                "code": "server_is_overloaded",
            }
        });
        assert_eq!(
            stream_error_in_frame(None, &both).as_deref(),
            Some("An error occurred while processing your request (server_is_overloaded)")
        );
    }

    #[test]
    fn empty_stream_diagnosis_says_why() {
        let reasoning = diagnose_empty_stream(&EmptyStream {
            reasoning_chars: 1234,
            finish_reason: Some("length"),
            ..Default::default()
        });
        assert!(reasoning.contains("only produced reasoning"), "{reasoning}");
        assert!(reasoning.contains("1234"), "{reasoning}");
        assert!(reasoning.contains("length"), "{reasoning}");

        let hidden = diagnose_empty_stream(&EmptyStream {
            reasoning_hidden: true,
            ..Default::default()
        });
        assert!(
            hidden.contains("only produced reasoning") && hidden.contains("hidden"),
            "{hidden}"
        );

        let nothing = diagnose_empty_stream(&EmptyStream {
            detail: Some(": keep-alive"),
            ..Default::default()
        });
        assert!(nothing.contains("closed with nothing"), "{nothing}");
        assert!(nothing.contains("keep-alive"), "{nothing}");
    }

    #[test]
    fn reasoning_that_ended_naturally_is_left_to_the_agent() {
        // The agent nudges a thinking-only turn to continue; only a stream
        // that could not have answered (cut by the limit, or with no ending
        // at all) is a failure.
        for reason in ["stop", "end_turn", "completed"] {
            let stream = EmptyStream {
                reasoning_chars: 10,
                finish_reason: Some(reason),
                ..Default::default()
            };
            assert!(!is_empty_stream_failure(&stream), "{reason}");
        }
        for reason in [
            Some("length"),
            Some("max_tokens"),
            Some("max_output_tokens"),
            None,
        ] {
            let stream = EmptyStream {
                reasoning_chars: 10,
                finish_reason: reason,
                ..Default::default()
            };
            assert!(is_empty_stream_failure(&stream), "{reason:?}");
        }
        // Nothing at all, or reasoning the agent cannot see, stays a failure.
        assert!(is_empty_stream_failure(&EmptyStream {
            finish_reason: Some("stop"),
            ..Default::default()
        }));
        assert!(is_empty_stream_failure(&EmptyStream {
            reasoning_hidden: true,
            finish_reason: Some("stop"),
            ..Default::default()
        }));
    }

    #[test]
    fn a_diagnosis_never_reads_as_a_context_overflow_to_the_agent() {
        // The agent compacts and retries on ContextOverflow; a turn that spent
        // its output allowance thinking must not trigger that.
        for reason in ["max_tokens", "length", "max_output_tokens"] {
            let message = diagnose_empty_stream(&EmptyStream {
                reasoning_chars: 10,
                finish_reason: Some(reason),
                ..Default::default()
            });
            assert_eq!(
                crate::provider_error::classify(None, &message),
                crate::provider_error::ProviderErrorKind::Other,
                "{message}"
            );
        }
    }

    #[tokio::test]
    async fn guard_events_fails_a_channel_that_never_speaks() {
        let (_keep_open, inner) = mpsc::channel::<StreamEvent>(1);
        let mut guarded = guard_events(
            inner,
            StreamLimits {
                first_byte: Duration::from_millis(60),
                silence: Duration::from_millis(40),
            },
        );
        match guarded.recv().await {
            Some(StreamEvent::Error { message }) => {
                assert!(message.contains("first-byte"), "{message}")
            }
            other => panic!("expected the first-byte error, got {other:?}"),
        }
        assert!(
            guarded.recv().await.is_none(),
            "the channel closes after the error"
        );
    }

    #[tokio::test]
    async fn guard_events_treats_every_event_as_activity_then_enforces_silence() {
        let (tx, inner) = mpsc::channel::<StreamEvent>(8);
        let mut guarded = guard_events(
            inner,
            StreamLimits {
                first_byte: Duration::from_millis(400),
                silence: Duration::from_millis(250),
            },
        );
        // Longer in total than any single limit, but every gap is shorter
        // than the silence limit.
        for _ in 0..3 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.send(StreamEvent::Token {
                content: "x".into(),
            })
            .await
            .unwrap();
            assert!(matches!(
                guarded.recv().await,
                Some(StreamEvent::Token { .. })
            ));
        }
        match guarded.recv().await {
            Some(StreamEvent::Error { message }) => {
                assert!(message.contains("silent"), "{message}")
            }
            other => panic!("expected the silence error, got {other:?}"),
        }
    }
}
