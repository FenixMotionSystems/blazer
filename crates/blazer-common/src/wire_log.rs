//! Optional capture of what actually went to a provider and what came back.
//!
//! Written for the failure that leaves no trace anywhere else: a model that
//! "goes quiet". By the time the run loop sees the turn, reasoning has been
//! folded into `<think>`, tool calls have been parsed or dropped, and an empty
//! answer looks the same whether the provider sent nothing, sent only
//! reasoning, or sent a tool call in a wrapper this host does not accept. The
//! only place those are distinguishable is the raw exchange.
//!
//! Off unless `BLAZER_WIRE_LOG` is set, and off costs one relaxed atomic read.
//!
//! **Redaction is not optional here.** The point of the file is to be shared
//! with someone debugging, so anything credential-shaped is replaced before it
//! reaches disk. Message content is not redacted — capturing the conversation
//! is the purpose — so the file is as sensitive as the conversation itself.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

const UNRESOLVED: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

static STATE: AtomicU8 = AtomicU8::new(UNRESOLVED);
static SINK: Mutex<Option<PathBuf>> = Mutex::new(None);

/// What part of an exchange a record holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    /// The JSON body about to be posted.
    Request,
    /// A non-success status and whatever body came with it.
    HttpError,
    /// One raw `data:` frame, exactly as the provider sent it.
    Frame,
    /// How the stream ended, and what the client made of it.
    StreamEnd,
}

impl Wire {
    fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::HttpError => "http_error",
            Self::Frame => "frame",
            Self::StreamEnd => "stream_end",
        }
    }
}

/// Whether capture is on. Cheap enough to call per frame.
pub fn enabled() -> bool {
    match STATE.load(Ordering::Relaxed) {
        OFF => false,
        ON => true,
        _ => resolve(),
    }
}

fn resolve() -> bool {
    // `BLAZER_WIRE_LOG` is either a path or a truthy flag. A flag puts the
    // file next to the other logs, so a user who turns this on without reading
    // anything still knows where to look.
    let requested = std::env::var("BLAZER_WIRE_LOG").ok();
    let path = match requested.as_deref().map(str::trim) {
        None | Some("") | Some("0") | Some("false") => {
            STATE.store(OFF, Ordering::Relaxed);
            return false;
        }
        Some("1") | Some("true") => default_path(),
        Some(explicit) => PathBuf::from(explicit),
    };
    *SINK.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(path);
    STATE.store(ON, Ordering::Relaxed);
    true
}

fn default_path() -> PathBuf {
    let dir = std::env::var("BLAZER_LOGS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    dir.join("blazer-wire.jsonl")
}

/// Record one part of an exchange. Never fails the caller: a capture that
/// cannot be written must not take down the request it was watching.
pub fn record(kind: Wire, provider: &str, model: &str, payload: &str) {
    if !enabled() {
        return;
    }
    // The provider is a URL and can carry a credential (`?api_key=…`,
    // `user:pass@host`); it is redacted before it reaches either sink.
    let provider = crate::redact::redact_url(provider);
    let line = serde_json::json!({
        "at": chrono::Utc::now().to_rfc3339(),
        "kind": kind.as_str(),
        "provider": provider,
        "model": model,
        "payload": redact(payload),
    });
    // Mirrored into the ordinary log as well as the JSONL. The JSONL is what
    // you grep; the log is where the exchange sits *in order* next to what the
    // agent did with it, which is what you actually need when the question is
    // "the turn ended here — why".
    tracing::info!(
        target: "blazer::wire",
        kind = kind.as_str(),
        provider = %provider,
        model = model,
        payload = %redact(payload),
    );
    let sink = SINK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(path) = sink.as_ref() else {
        return;
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

/// Replace anything credential-shaped with a marker.
///
/// Deliberately blunt: it matches on the key name and takes the whole value,
/// because a capture that leaks one key is worse than one that over-redacts a
/// field somebody wanted to read.
pub fn redact(payload: &str) -> String {
    const SECRET_KEYS: [&str; 8] = [
        "api_key",
        "apiKey",
        "authorization",
        "Authorization",
        "access_token",
        "refresh_token",
        "client_secret",
        "password",
    ];
    let mut out = payload.to_string();
    for key in SECRET_KEYS {
        out = redact_json_key(&out, key);
    }
    // Bearer tokens can appear in prose (an error body quoting the header).
    redact_bearer(&out)
}

fn redact_json_key(payload: &str, key: &str) -> String {
    let needle = format!("\"{key}\"");
    let mut out = String::with_capacity(payload.len());
    let mut rest = payload;
    while let Some(at) = rest.find(&needle) {
        let (head, tail) = rest.split_at(at + needle.len());
        out.push_str(head);
        // Skip `: ` then take the quoted value whole, honouring escapes.
        let mut chars = tail.char_indices();
        let mut opened = None;
        for (index, character) in chars.by_ref() {
            match character {
                ':' | ' ' => continue,
                '"' => {
                    opened = Some(index);
                    break;
                }
                _ => break,
            }
        }
        let Some(open) = opened else {
            rest = tail;
            continue;
        };
        out.push_str(&tail[..open]);
        let mut escaped = false;
        let mut close = None;
        for (index, character) in tail[open + 1..].char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            match character {
                '\\' => escaped = true,
                '"' => {
                    close = Some(open + 1 + index);
                    break;
                }
                _ => {}
            }
        }
        match close {
            Some(end) => {
                out.push_str("\"[redacted]\"");
                rest = &tail[end + 1..];
            }
            None => {
                out.push_str("\"[redacted]\"");
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn redact_bearer(payload: &str) -> String {
    let mut out = String::with_capacity(payload.len());
    let mut rest = payload;
    while let Some(at) = rest.to_lowercase().find("bearer ") {
        let (head, tail) = rest.split_at(at + "bearer ".len());
        out.push_str(head);
        let end = tail
            .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(tail.len());
        out.push_str("[redacted]");
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_replaced_whole_and_the_rest_survives() {
        let body = r#"{"model":"k2","api_key":"sk-abc123","messages":[{"role":"user"}]}"#;
        let out = redact(body);
        assert!(!out.contains("sk-abc123"));
        assert!(out.contains("\"model\":\"k2\""));
        assert!(out.contains("\"messages\""));
    }

    /// A key whose value contains an escaped quote must not end the redaction
    /// early and leak the tail.
    #[test]
    fn an_escaped_quote_inside_a_secret_does_not_end_it_early() {
        let body = r#"{"api_key":"sk-a\"b-secret","model":"k2"}"#;
        let out = redact(body);
        assert!(!out.contains("secret"), "leaked: {out}");
        assert!(out.contains("\"model\":\"k2\""));
    }

    #[test]
    fn a_bearer_token_quoted_in_an_error_body_is_replaced() {
        let out = redact(r#"{"error":"bad header: Bearer sk-live-999 rejected"}"#);
        assert!(!out.contains("sk-live-999"));
        assert!(out.contains("bad header"));
    }

    /// Message content is the reason the file exists — redacting it would make
    /// the capture useless for the failure it was written for.
    #[test]
    fn conversation_content_is_kept() {
        let body = r#"{"messages":[{"role":"user","content":"read src/main.rs"}]}"#;
        assert!(redact(body).contains("read src/main.rs"));
    }

    /// End to end: the env var turns it on, the record lands as one JSON line
    /// per exchange, and the secret never reaches the file.
    #[test]
    fn wire_log_capture_writes_a_redacted_line_per_record() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("wire.jsonl");
        // Resolution is cached in a static, so drive the writer directly with
        // the state this process would have resolved.
        STATE.store(ON, Ordering::Relaxed);
        *SINK.lock().unwrap() = Some(path.clone());

        record(
            Wire::Request,
            "https://api.moonshot.ai",
            "k2",
            r#"{"api_key":"sk-9","stream":true}"#,
        );
        record(
            Wire::StreamEnd,
            "https://api.moonshot.ai",
            "k2",
            "ok finish_reason=stop",
        );

        let written = std::fs::read_to_string(&path).unwrap();
        // The switch and the sink are process-wide, so a test elsewhere that
        // talks to a pretend provider while this one runs writes into the same
        // file. Only this test's own model counts.
        let lines: Vec<_> = written
            .lines()
            .filter(|l| l.contains("\"model\":\"k2\""))
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(!written.contains("sk-9"), "the key reached the file");
        for line in &lines {
            let value: serde_json::Value =
                serde_json::from_str(line).expect("one JSON object per line");
            assert_eq!(value["model"], "k2");
        }
        let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["kind"], "request");
        assert!(first["payload"]
            .as_str()
            .unwrap()
            .contains("\"stream\":true"));

        STATE.store(OFF, Ordering::Relaxed);
    }

    #[test]
    fn a_payload_with_no_secrets_is_untouched() {
        let body = r#"{"model":"k2","stream":true}"#;
        assert_eq!(redact(body), body);
    }
}
