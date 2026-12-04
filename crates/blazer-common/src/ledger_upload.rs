//! Handing this machine's spending over to the server's book.
//!
//! A process that books its own calls — the TUI in direct mode, the headless
//! host — writes `~/.blazer/ledger/AAAA-MM.jsonl` on the machine it runs on. The
//! server is the one book that is supposed to hold everything, so what was
//! booked here has to get there. This module is that trip, and it is careful
//! about two things:
//!
//! * **Nothing counts twice.** The server unions by id, so a batch that is sent
//!   again — because the answer was lost, or because the process died mid-trip
//!   — is harmless. Retrying is always safe, which is the property that makes a
//!   simple cursor enough.
//! * **Bounded work.** Only calls newer than the last one handed over are sent,
//!   in batches, so a machine with months of history does not send it all on
//!   every start: it sends what is new, once.
//!
//! The cursor is a timestamp (`2026-11-28T10:03:22.123+00:00`) in
//! `~/.blazer/ledger/.uploaded`. It is written only after the server has
//! confirmed the batch, and always to the newest entry in it — so a crash
//! between "the server has it" and "the cursor says so" means one batch is sent
//! again, and the union absorbs it.
//!
//! Spec: `design-notes/diseno/2026-09-27-control-de-gasto.md`, «Ampliación:
//! libro de gastos sincronizado».

use crate::ledger::{self, LedgerEntry};
use std::path::{Path, PathBuf};

/// How many entries one request carries. The server refuses more than 20 000,
/// and a smaller batch keeps a single request short enough to finish.
pub const BATCH: usize = 500;

/// Name of the file that remembers how far this machine got.
pub const CURSOR_FILE: &str = ".uploaded";

/// Where the cursor lives for a ledger directory.
pub fn cursor_path(ledger_dir: &Path) -> PathBuf {
    ledger_dir.join(CURSOR_FILE)
}

/// The timestamp up to which this machine has already handed its calls over.
/// `None` on a machine that never uploaded (the normal case for a new install
/// and for one that has been in direct mode all along).
pub fn read_cursor(ledger_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(cursor_path(ledger_dir)).ok()?;
    let value = raw.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// Remember that everything up to `ts` is in the server's book.
pub fn write_cursor(ledger_dir: &Path, ts: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(ledger_dir)?;
    // Written to a temporary file and renamed: a half-written cursor would say
    // "uploaded" for calls that never left.
    let path = cursor_path(ledger_dir);
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, format!("{ts}\n"))?;
    std::fs::rename(&temp, &path)
}

/// The entries of `ledger` that are newer than `cursor`, oldest first, at most
/// `limit` of them.
///
/// The comparison is on the timestamp string, which the ledger writes as RFC
/// 3339 in UTC — so a plain string comparison is a time comparison as long as
/// the format is uniform, which it is (`Utc::now().to_rfc3339()`).
pub fn pending(ledger: &ledger::Ledger, cursor: Option<&str>, limit: usize) -> Vec<LedgerEntry> {
    let mut entries = ledger.read_all();
    if let Some(cursor) = cursor.map(str::trim).filter(|c| !c.is_empty()) {
        entries.retain(|entry| entry.ts.as_str() > cursor);
    }
    entries.truncate(limit);
    entries
}

/// One step of the trip: the batch to send next, and the timestamp the cursor
/// moves to once the server has taken it.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub entries: Vec<LedgerEntry>,
    /// The newest timestamp in the batch. Written only after the server
    /// answered that it took them.
    pub up_to: String,
}

impl Batch {
    /// `None` when there is nothing left to hand over.
    pub fn next(ledger: &ledger::Ledger, cursor: Option<&str>, limit: usize) -> Option<Batch> {
        let entries = pending(ledger, cursor, limit);
        let up_to = entries.last()?.ts.clone();
        Some(Batch { entries, up_to })
    }
}

/// How the trip ended for one session. Every variant is something the screen
/// can say in one line.
#[derive(Clone, Debug, PartialEq)]
pub enum UploadOutcome {
    /// No server configured: the local book is all there is, as before.
    NoServer,
    /// Nothing newer than the cursor. The normal answer after the first trip.
    NothingPending,
    /// Everything pending was taken, in `batches` requests.
    Uploaded { entries: usize, batches: usize },
    /// The server has the ledger switched off: it answered `enabled: false`.
    ServerLedgerOff,
    /// Something went wrong. `cursor_moved` says whether any batch landed
    /// before it did, so the screen does not promise more than happened.
    Failed {
        why: String,
        entries_uploaded: usize,
    },
}

impl UploadOutcome {
    pub fn is_failure(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }
}

/// Hand this machine's new calls to `server_url`, batch by batch, and move the
/// cursor as the server confirms each one.
///
/// `token` is the credential this installation logs in with; the endpoint sits
/// behind the same bearer as the rest of the API. `access` headers are added
/// from the process configuration, exactly as every other call to the server
/// does, so a deployment behind Cloudflare Access keeps working.
pub async fn upload_pending(
    server_url: &str,
    token: Option<&str>,
    ledger_dir: &Path,
    limit: usize,
) -> UploadOutcome {
    let base = crate::normalize_http_base_url(server_url);
    if base.trim().is_empty() {
        return UploadOutcome::NoServer;
    }
    let dir = ledger_dir.to_path_buf();
    let mut headers = crate::access::header_map();
    if let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) {
        if let Ok(value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}")) {
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
    }
    let client = match reqwest::Client::builder().default_headers(headers).build() {
        Ok(client) => client,
        Err(error) => {
            return UploadOutcome::Failed {
                why: error.to_string(),
                entries_uploaded: 0,
            }
        }
    };

    let ledger = ledger::Ledger::new(dir.clone());
    let mut cursor = read_cursor(&dir);
    let mut uploaded = 0usize;
    let mut batches = 0usize;

    loop {
        let Some(batch) = Batch::next(&ledger, cursor.as_deref(), limit) else {
            break;
        };
        let response = client
            .post(format!("{base}/api/ledger/entries"))
            .json(&batch.entries)
            .send()
            .await;
        let answer = match response {
            Ok(response) if response.status().is_success() => {
                response.json::<serde_json::Value>().await.ok()
            }
            Ok(response) => {
                return UploadOutcome::Failed {
                    why: format!("the server answered {}", response.status()),
                    entries_uploaded: uploaded,
                }
            }
            Err(error) => {
                return UploadOutcome::Failed {
                    why: error.to_string(),
                    entries_uploaded: uploaded,
                }
            }
        };
        let Some(answer) = answer else {
            return UploadOutcome::Failed {
                why: "unreadable answer".to_string(),
                entries_uploaded: uploaded,
            };
        };
        if answer.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
            return if uploaded > 0 {
                UploadOutcome::Uploaded {
                    entries: uploaded,
                    batches,
                }
            } else {
                UploadOutcome::ServerLedgerOff
            };
        }
        if let Some(error) = answer.get("error").and_then(|v| v.as_str()) {
            return UploadOutcome::Failed {
                why: error.to_string(),
                entries_uploaded: uploaded,
            };
        }
        let accepted = answer.get("accepted").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        // The server took the batch (accepted plus duplicates is the whole
        // batch, and duplicates are calls it already had). Either way the
        // cursor may move: what it lists is in the book.
        uploaded += accepted;
        batches += 1;
        if let Err(error) = write_cursor(&dir, &batch.up_to) {
            return UploadOutcome::Failed {
                why: format!("could not remember how far it got: {error}"),
                entries_uploaded: uploaded,
            };
        }
        cursor = Some(batch.up_to);
    }

    if batches == 0 {
        UploadOutcome::NothingPending
    } else {
        UploadOutcome::Uploaded {
            entries: uploaded,
            batches,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{CostSource, Modality};

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn entry(id: &str, ts: &str) -> LedgerEntry {
        LedgerEntry {
            user: None,
            id: id.into(),
            ts: ts.into(),
            surface: "tui".into(),
            session_id: "s1".into(),
            subagent: false,
            parent_session: None,
            provider: "p".into(),
            model: "m".into(),
            modality: Modality::Llm,
            units: None,
            unit: None,
            endpoint: None,
            input_tokens: 10,
            cached_input_tokens: None,
            cache_write_tokens: None,
            output_tokens: 1,
            latency_ms: None,
            cost_usd: Some(0.01),
            cost_source: CostSource::Computed,
            cache: None,
            cache_diagnostics: None,
        }
    }

    /// A machine that never uploaded sends everything, oldest first, and the
    /// cursor it would write is the newest call in the batch.
    #[test]
    fn a_machine_that_never_uploaded_sends_its_whole_book() {
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        ledger
            .append(&entry("a", "2026-10-01T10:00:00+00:00"))
            .unwrap();
        ledger
            .append(&entry("b", "2026-10-02T10:00:00+00:00"))
            .unwrap();

        let batch = Batch::next(&ledger, read_cursor(dir.path()).as_deref(), BATCH)
            .expect("two calls to hand over");
        let ids: Vec<&str> = batch.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"], "oldest first");
        assert_eq!(batch.up_to, "2026-10-02T10:00:00+00:00");
    }

    /// After the cursor moves, the calls already handed over are not sent
    /// again — only what came after.
    #[test]
    fn the_cursor_keeps_what_was_already_handed_over_out() {
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        for (id, ts) in [
            ("a", "2026-10-01T10:00:00+00:00"),
            ("b", "2026-10-02T10:00:00+00:00"),
        ] {
            ledger.append(&entry(id, ts)).unwrap();
        }
        let first = Batch::next(&ledger, None, BATCH).unwrap();
        write_cursor(dir.path(), &first.up_to).unwrap();
        assert!(Batch::next(&ledger, read_cursor(dir.path()).as_deref(), BATCH).is_none());

        ledger
            .append(&entry("c", "2026-10-03T10:00:00+00:00"))
            .unwrap();
        let next =
            Batch::next(&ledger, read_cursor(dir.path()).as_deref(), BATCH).expect("one new call");
        assert_eq!(next.entries.len(), 1);
        assert_eq!(next.entries[0].id, "c");
    }

    /// Batches come in order and the cursor moves forward each time, so a walk
    /// in steps covers the book exactly once.
    #[test]
    fn walking_in_batches_covers_every_call_once() {
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        for i in 0..7 {
            ledger
                .append(&entry(
                    &format!("e{i}"),
                    &format!("2026-10-{:02}T10:00:00+00:00", i + 1),
                ))
                .unwrap();
        }
        let mut cursor = read_cursor(dir.path());
        let mut seen = Vec::new();
        while let Some(batch) = Batch::next(&ledger, cursor.as_deref(), 3) {
            seen.extend(batch.entries.iter().map(|e| e.id.clone()));
            write_cursor(dir.path(), &batch.up_to).unwrap();
            cursor = read_cursor(dir.path());
        }
        assert_eq!(
            seen,
            vec!["e0", "e1", "e2", "e3", "e4", "e5", "e6"],
            "every call, once, in order"
        );
    }

    /// A cursor file that cannot be read, or is blank, means "nothing handed
    /// over yet" — the safe direction, because the union absorbs a repeat.
    #[test]
    fn a_missing_or_blank_cursor_means_nothing_was_handed_over() {
        let dir = tmp();
        assert_eq!(read_cursor(dir.path()), None, "no file");
        std::fs::write(cursor_path(dir.path()), "\n  \n").unwrap();
        assert_eq!(read_cursor(dir.path()), None, "blank");
        // And the batch it produces is the whole book.
        let ledger = ledger::Ledger::new(dir.path());
        ledger
            .append(&entry("a", "2026-10-01T10:00:00+00:00"))
            .unwrap();
        assert_eq!(
            Batch::next(&ledger, read_cursor(dir.path()).as_deref(), BATCH)
                .unwrap()
                .entries
                .len(),
            1
        );
    }

    #[test]
    fn an_empty_book_has_no_batch_to_send() {
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        assert!(Batch::next(&ledger, None, BATCH).is_none());
    }

    /// A stand-in for `POST /api/ledger/entries`: records what it was sent,
    /// unions by id the way the real handler does, and answers the same shape.
    /// It is a fake — no real server is touched by these tests.
    fn spawn_ledger_server(
        answer: &'static str,
        expect: usize,
    ) -> (String, tokio::task::JoinHandle<Vec<serde_json::Value>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut bodies: Vec<serde_json::Value> = Vec::new();
            // Exactly the requests the test expects: a fake that waits for a
            // connection nobody will make hangs the test that awaits it.
            for _ in 0..expect {
                let accepted =
                    tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
                        .await;
                let Ok(Ok((mut socket, _))) = accepted else {
                    break;
                };
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 8192];
                let head_end = loop {
                    match socket.read(&mut chunk).await {
                        Ok(0) => break buf.len(),
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                        }
                        Err(_) => break buf.len(),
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
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) {
                    bodies.push(value);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
            bodies
        });
        (format!("http://{addr}"), handle)
    }

    /// The whole trip over the wire: what is pending is sent once, the cursor
    /// moves, and a second trip has nothing to do. The events are real HTTP.
    #[tokio::test]
    async fn a_pending_batch_is_sent_and_the_cursor_moves() {
        let (base, server) =
            spawn_ledger_server(r#"{"enabled":true,"accepted":2,"duplicates":0}"#, 1);
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        ledger
            .append(&entry("a", "2026-10-01T10:00:00+00:00"))
            .unwrap();
        ledger
            .append(&entry("b", "2026-10-02T10:00:00+00:00"))
            .unwrap();

        let outcome = upload_pending(&base, Some("tok"), dir.path(), BATCH).await;
        assert_eq!(
            outcome,
            UploadOutcome::Uploaded {
                entries: 2,
                batches: 1
            }
        );
        assert_eq!(
            read_cursor(dir.path()).as_deref(),
            Some("2026-10-02T10:00:00+00:00"),
            "the cursor is where the server says it got to"
        );

        let sent = server.await.unwrap();
        assert_eq!(sent.len(), 1, "one request for the whole book");
        let ids: Vec<&str> = sent[0]
            .as_array()
            .expect("a batch is a JSON array")
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["a", "b"]);

        // A second trip has nothing pending, and says so without asking again.
        let (base2, server2) =
            spawn_ledger_server(r#"{"enabled":true,"accepted":0,"duplicates":0}"#, 0);
        let again = upload_pending(&base2, Some("tok"), dir.path(), BATCH).await;
        assert_eq!(again, UploadOutcome::NothingPending);
        drop(base2);
        let sent_again = server2.await.unwrap();
        assert!(
            sent_again.is_empty(),
            "nothing left to send: {sent_again:?}"
        );
    }

    /// Sending the same batch again (a lost answer, a crash after the server
    /// wrote it) is harmless: the answer says every call was already there and
    /// the cursor still moves, because the calls are in the book.
    #[tokio::test]
    async fn a_repeated_trip_is_absorbed_by_the_union() {
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        ledger
            .append(&entry("a", "2026-10-01T10:00:00+00:00"))
            .unwrap();

        let (base, _server) =
            spawn_ledger_server(r#"{"enabled":true,"accepted":0,"duplicates":1}"#, 1);
        let outcome = upload_pending(&base, Some("tok"), dir.path(), BATCH).await;
        assert_eq!(
            outcome,
            UploadOutcome::Uploaded {
                entries: 0,
                batches: 1
            },
            "the server already had it, so nothing new was added"
        );
        assert_eq!(
            read_cursor(dir.path()).as_deref(),
            Some("2026-10-01T10:00:00+00:00"),
            "the cursor moves anyway: the call is in the book"
        );
    }

    /// A server whose ledger is off says so; the cursor does not move, so the
    /// calls are still pending when it is turned on.
    #[tokio::test]
    async fn a_server_with_the_ledger_off_leaves_the_calls_pending() {
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        ledger
            .append(&entry("a", "2026-10-01T10:00:00+00:00"))
            .unwrap();

        let (base, _server) = spawn_ledger_server(r#"{"enabled":false}"#, 1);
        let outcome = upload_pending(&base, Some("tok"), dir.path(), BATCH).await;
        assert_eq!(outcome, UploadOutcome::ServerLedgerOff);
        assert_eq!(read_cursor(dir.path()), None, "nothing was handed over");
    }

    /// A server that is not there is a failure the caller can show, not a
    /// panic, and it leaves the cursor alone.
    #[tokio::test]
    async fn an_unreachable_server_is_a_failure_and_changes_nothing() {
        let dir = tmp();
        let ledger = ledger::Ledger::new(dir.path());
        ledger
            .append(&entry("a", "2026-10-01T10:00:00+00:00"))
            .unwrap();

        let outcome = upload_pending("http://127.0.0.1:1", Some("tok"), dir.path(), BATCH).await;
        match outcome {
            UploadOutcome::Failed {
                entries_uploaded, ..
            } => assert_eq!(entries_uploaded, 0),
            other => panic!("expected a failure, got {other:?}"),
        }
        assert_eq!(read_cursor(dir.path()), None);
    }

    #[tokio::test]
    async fn no_server_configured_means_the_local_book_is_all_there_is() {
        let dir = tmp();
        assert_eq!(
            upload_pending("   ", None, dir.path(), BATCH).await,
            UploadOutcome::NoServer
        );
    }
}
