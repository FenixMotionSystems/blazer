//! A fake llama.cpp-style provider that counts the answer streams it is
//! writing into, and records when one of them closes.
//!
//! Why this exists, and why the token fakes were not enough: a cancelled turn
//! used to be proved by watching a `CancellationToken` fire inside a fake
//! `LlmProvider`. That says the client stopped *reading*. It does not say the
//! connection closed, and on llama.cpp a slot is only freed by the disconnect
//! (`docs/superpowers/specs/2026-07-17-provider-cancel-design.md`: a
//! "cancelled" steer left two tasks running to full completion on two slots).
//! These counters are the provider's own view of the socket: what it sees when
//! the surface above stops waiting.
//!
//! The server speaks HTTP/1.1 with a chunked `text/event-stream` body and no
//! `connection: close`, which is what llama.cpp does. That matters: a head that
//! says `connection: close` lets a client drop the body for free, so closing
//! would prove nothing. Without it, a stream that is dropped before its final
//! chunk can only end one way — the socket closes — and the read side of this
//! fake is where that shows up.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// What the fake does with a POST to the answer endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Send the head and then a token every `TOKEN_EVERY`, forever: a model
    /// filling its slot. The stream only ends when the client goes away.
    Tokens,
    /// Send nothing at all after reading the request: llama.cpp still working
    /// through a long prompt, which can take minutes before the first byte.
    /// The client is expected to give up on its own.
    Prefill,
}

const TOKEN_EVERY: Duration = Duration::from_millis(20);

#[derive(Default)]
struct Seen {
    /// Answer streams opened, ever.
    opened: AtomicUsize,
    /// Answer streams still open right now.
    open: AtomicUsize,
    /// Answer streams whose socket the client closed.
    closed: AtomicUsize,
    /// The JSON body of every answer request, in arrival order.
    bodies: Mutex<Vec<serde_json::Value>>,
}

/// One fake llama.cpp server. Dropping it leaves the listener task alive until
/// the process ends, which is what every other fake in this tree does too.
pub struct FakeLlama {
    seen: Arc<Seen>,
    base_url: String,
}

impl FakeLlama {
    /// Start answering with an endless token stream.
    pub async fn start() -> Self {
        Self::start_answering(Answer::Tokens).await
    }

    pub async fn start_answering(answer: Answer) -> Self {
        Self::start_with(answer, Vec::new()).await
    }

    /// The same server, with JSON answers for the other endpoints a surface
    /// asks before its turn: `(path prefix, body)`. Anything else that is not
    /// an answer request gets `{}`, which is what a server with nothing to say
    /// about it answers.
    pub async fn start_with(answer: Answer, json: Vec<(String, String)>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a loopback port");
        let addr = listener.local_addr().expect("the bound address");
        let seen = Arc::new(Seen::default());
        let accepting = Arc::clone(&seen);
        let routes = Arc::new(json);
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                let seen = Arc::clone(&accepting);
                let routes = Arc::clone(&routes);
                tokio::spawn(async move {
                    serve(socket, seen, answer, routes).await;
                });
            }
        });
        Self {
            seen,
            base_url: format!("http://{addr}/v1"),
        }
    }

    /// What to put in `ProviderConfig::base_url`: the chat-completions URL is
    /// built from it, `{base}/chat/completions`.
    pub fn base_url(&self) -> String {
        self.base_url.clone()
    }

    /// Answer streams opened since the server started.
    pub fn opened(&self) -> usize {
        self.seen.opened.load(Ordering::SeqCst)
    }

    /// Answer streams the client is still (or already) holding open.
    pub fn open_streams(&self) -> usize {
        self.seen.open.load(Ordering::SeqCst)
    }

    /// Answer streams whose connection the client closed. This is the number
    /// that says the provider saw the disconnect, and so that its slot is free.
    pub fn closed(&self) -> usize {
        self.seen.closed.load(Ordering::SeqCst)
    }

    /// The JSON body of each answer request, in arrival order. The second turn
    /// of a conversation is the last one.
    pub fn bodies(&self) -> Vec<serde_json::Value> {
        self.seen
            .bodies
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Wait until `open_streams() == expected`, up to `within`.
    pub async fn wait_for_open(&self, expected: usize, within: Duration) -> bool {
        wait_until(within, || self.open_streams() == expected).await
    }

    /// Wait until at least one answer stream is open, up to `within`. What a
    /// surface's test needs before it cancels: that the request arrived at all.
    pub async fn wait_for_a_stream(&self, within: Duration) -> bool {
        wait_until(within, || self.open_streams() >= 1).await
    }

    /// Wait until `closed() >= expected`, up to `within`. The timeout is the
    /// assertion's own clock: a returned `false` is "the provider never saw the
    /// disconnect", which is exactly the failure this fake exists to catch.
    pub async fn wait_for_closed(&self, expected: usize, within: Duration) -> bool {
        wait_until(within, || self.closed() >= expected).await
    }
}

async fn wait_until(within: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return done();
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn serve(
    mut socket: TcpStream,
    seen: Arc<Seen>,
    answer: Answer,
    json: Arc<Vec<(String, String)>>,
) {
    let Some((head, body)) = read_request(&mut socket).await else {
        return;
    };
    // The request line is all this needs of the head: which endpoint, and
    // whether it is the answer request at all.
    let request_line = head.lines().next().unwrap_or_default().to_string();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    if !path.ends_with("/chat/completions") {
        // Everything a surface asks before or beside its turn: the server's
        // catalogue, a model's metadata, the MCP list, and the OpenAI client's
        // `GET /props` probe for llama.cpp's reasoning caps. The registered
        // prefix wins; `{}` ends the ones nobody cares about.
        let body = json
            .iter()
            .find(|(prefix, _)| path.starts_with(prefix.as_str()))
            .map(|(_, body)| body.clone())
            .unwrap_or_else(|| "{}".to_string());
        let reply = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = socket.write_all(reply.as_bytes()).await;
        let _ = socket.shutdown().await;
        return;
    }
    if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&body) {
        seen.bodies
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(parsed);
    }
    seen.opened.fetch_add(1, Ordering::SeqCst);
    seen.open.fetch_add(1, Ordering::SeqCst);

    if answer == Answer::Tokens {
        // Chunked and keep-alive on purpose: see the module doc.
        let head = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                     transfer-encoding: chunked\r\n\r\n";
        if socket.write_all(head).await.is_err() {
            record_close(&seen);
            return;
        }
        let first = token_frame("hola ");
        if socket.write_all(&first).await.is_err() {
            record_close(&seen);
            return;
        }
        let _ = socket.flush().await;
    }

    // Two halves of one socket: one keeps generating, the other watches for
    // the client leaving. A llama.cpp server frees its slot on the second.
    let (mut reader, mut writer) = socket.into_split();
    let writing = tokio::spawn(async move {
        if answer != Answer::Tokens {
            // Nothing to write: the prefill. Hold the socket so the reader
            // below is the only thing that can notice the disconnect.
            tokio::time::sleep(Duration::from_secs(600)).await;
            return;
        }
        loop {
            tokio::time::sleep(TOKEN_EVERY).await;
            let frame = token_frame("sigo ");
            if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
                return;
            }
        }
    });

    // A client that stops reading without closing would keep this read
    // waiting; a client that aborts its request closes the socket and the read
    // returns 0 here. That difference is the whole point of the fake.
    let mut scratch = [0u8; 256];
    loop {
        match reader.read(&mut scratch).await {
            Ok(0) | Err(_) => break,
            // Nothing arrives after the body of a chat request; a stray byte is
            // not a reason to stop watching.
            Ok(_) => continue,
        }
    }
    writing.abort();
    record_close(&seen);
}

fn record_close(seen: &Seen) {
    seen.open.fetch_sub(1, Ordering::SeqCst);
    seen.closed.fetch_add(1, Ordering::SeqCst);
}

fn sse_frame(payload: &str) -> Vec<u8> {
    let mut frame = format!("{:x}\r\n", payload.len()).into_bytes();
    frame.extend_from_slice(payload.as_bytes());
    frame.extend_from_slice(b"\r\n");
    frame
}

/// One OpenAI-compatible `delta` frame, framed the way an SSE body is: the
/// payload carries real newlines, which is the only shape a reader splits on.
fn token_frame(text: &str) -> Vec<u8> {
    let payload = serde_json::json!({
        "choices": [{ "index": 0, "delta": { "content": text } }]
    });
    sse_frame(&format!("data: {payload}\n\n"))
}

async fn read_request(socket: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos + 4;
        }
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let length: usize = head
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .and_then(|value| value.trim().parse().ok())
        })
        .unwrap_or(0);
    while buf.len() < head_end + length {
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let body = buf[head_end..(head_end + length).min(buf.len())].to_vec();
    Some((head, body))
}

/// An `OpenAiCompatClient` pointed at `fake`, with the model name the tests
/// expect and — when given — a first-byte budget short enough to test with.
pub fn client_for(
    fake: &FakeLlama,
    stream_limits: Option<crate::stream_guard::StreamLimits>,
) -> crate::llm::OpenAiCompatClient {
    let mut config = crate::llm::ProviderConfig {
        base_url: fake.base_url(),
        model_name: Some("fake-llama".into()),
        ..Default::default()
    };
    if let Some(limits) = stream_limits {
        config.stream_limits = limits;
    }
    crate::llm::OpenAiCompatClient::new(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ChatInput, LlmProvider};
    use tokio_util::sync::CancellationToken;

    /// The observation this fake was built for: firing the provider's cancel
    /// token makes the client drop the response, and the *socket* closes — the
    /// server's read comes back 0 and the slot would be free.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancelled_stream_closes_the_connection_the_server_is_writing_into() {
        let fake = FakeLlama::start().await;
        let provider = client_for(&fake, None);
        let cancel = CancellationToken::new();
        let mut rx = provider.stream_completion(ChatInput::default(), cancel.clone());

        assert!(
            fake.wait_for_open(1, Duration::from_secs(5)).await,
            "the request must reach the server"
        );
        // One token, so the turn is really mid-answer and not just queued.
        let _ = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await;
        assert_eq!(fake.closed(), 0, "nothing closed while it streams");

        cancel.cancel();
        assert!(
            fake.wait_for_closed(1, Duration::from_secs(5)).await,
            "the server must see the disconnect: open={}, closed={}",
            fake.open_streams(),
            fake.closed()
        );
        assert_eq!(fake.open_streams(), 0);
        drop(rx);
    }

    /// The prefill case: the server has read the request and has not sent a
    /// byte yet. Cancelling must abort the request in flight, not wait for a
    /// head that a long prompt may not produce for minutes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancel_during_the_prefill_also_closes_the_connection() {
        let fake = FakeLlama::start_answering(Answer::Prefill).await;
        let provider = client_for(
            &fake,
            Some(crate::stream_guard::StreamLimits {
                first_byte: Duration::from_secs(60),
                silence: Duration::from_secs(60),
            }),
        );
        let cancel = CancellationToken::new();
        let mut rx = provider.stream_completion(ChatInput::default(), cancel.clone());

        assert!(
            fake.wait_for_open(1, Duration::from_secs(5)).await,
            "the request must reach the server"
        );
        cancel.cancel();
        assert!(
            fake.wait_for_closed(1, Duration::from_secs(5)).await,
            "the request in flight must be aborted: open={}, closed={}",
            fake.open_streams(),
            fake.closed()
        );
        // The provider answers the cancel with a closed channel and no error.
        match tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
            Ok(None) | Ok(Some(_)) => {}
            Err(_) => panic!("the cancelled call must end, not hang"),
        }
    }

    /// The client's half of the same thing: dropping the receiver (what a
    /// surface does when it stops reading) must not leave the server writing
    /// into a socket nobody holds.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_receiver_alone_ends_the_connection() {
        let fake = FakeLlama::start().await;
        let provider = client_for(&fake, None);
        let mut rx = provider.stream_completion(ChatInput::default(), CancellationToken::new());
        assert!(
            fake.wait_for_open(1, Duration::from_secs(5)).await,
            "the request must reach the server"
        );
        let _ = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await;
        drop(rx);
        assert!(
            fake.wait_for_closed(1, Duration::from_secs(5)).await,
            "a dropped receiver must close the socket too: open={}, closed={}",
            fake.open_streams(),
            fake.closed()
        );
    }
}
