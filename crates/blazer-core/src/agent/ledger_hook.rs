//! Feeds the spending ledger and the cache diagnosis from the agent loop.
//!
//! This is the one place every surface passes through when a model call
//! finishes (TUI, web, coder, sub-agents), so one implementation serves them
//! all. Spec: `design-notes/diseno/2026-10-03-libro-de-gastos-v1.md`.

use super::*;
use blazer_common::cache_diag::{self, CacheNote, PromptFingerprint, Verdict};
use blazer_common::cost::TokenUsage;
use blazer_common::ledger::{self, LedgerEntry};
use blazer_common::llm::ChatInput;

/// What the loop remembers between two calls to compare their prefixes.
#[derive(Default)]
pub(super) struct CacheTrace {
    /// The last call that finished: its request and when it started.
    previous: Option<(PromptFingerprint, std::time::Instant)>,
    /// How much of that call's prompt came from cache, when it said.
    previous_hit: Option<f64>,
    /// The call in flight.
    pending: Option<(PromptFingerprint, std::time::Instant, Option<CacheNote>)>,
}

/// The last finished call of each session in this process, so the agent built
/// for the next turn can compare with it. The web builds a fresh agent per
/// turn: without this the first call of every turn had nothing to compare with,
/// which is exactly where a cache lost between turns would show. Bounded: the
/// oldest session is dropped past `LAST_CALLS_KEPT`.
type LastCall = (PromptFingerprint, std::time::Instant, Option<f64>);
const LAST_CALLS_KEPT: usize = 256;
static LAST_CALL_BY_SESSION: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, LastCall>>,
> = std::sync::LazyLock::new(Default::default);

fn remember_last_call(session_id: &str, call: LastCall) {
    let Ok(mut map) = LAST_CALL_BY_SESSION.lock() else {
        return;
    };
    if map.len() >= LAST_CALLS_KEPT && !map.contains_key(session_id) {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (_, at, _))| *at)
            .map(|(id, _)| id.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(session_id.to_string(), call);
}

fn last_call_of(session_id: &str) -> Option<LastCall> {
    LAST_CALL_BY_SESSION.lock().ok()?.get(session_id).cloned()
}

/// A request reduced to hashes in cache order: tools, system, messages.
///
/// The comparison itself is shared with the server's relay
/// (`cache_diag::PromptFingerprint::of_input`): a TUI in server mode is
/// fingerprinted twice, once here (its own book, and the `blazer::cache` line)
/// and once on the server that actually talks to the provider.
pub(super) fn fingerprint_of(input: &ChatInput) -> PromptFingerprint {
    PromptFingerprint::of_input(input)
}

impl Agent {
    /// Called right before a request goes out.
    pub(super) fn trace_request(&mut self, input: &ChatInput) {
        let now = std::time::Instant::now();
        let fingerprint = fingerprint_of(input);
        // A fresh agent for the next turn: pick up where the session's last
        // call in this process left off.
        if self.cache_trace.previous.is_none() {
            if let Some((fp, at, hit)) = last_call_of(self.session.session_id()) {
                self.cache_trace.previous = Some((fp, at));
                self.cache_trace.previous_hit = hit;
            }
        }
        let mut note = cache_diag::compare(
            self.cache_trace.previous.as_ref().map(|(fp, _)| fp),
            &fingerprint,
        );
        if let (Some(note), Some((_, at))) = (note.as_mut(), self.cache_trace.previous.as_ref()) {
            note.gap_ms = Some(now.duration_since(*at).as_millis() as u64);
        }
        self.cache_trace.pending = Some((fingerprint, now, note));
    }

    /// Called when a call finishes and its token counts are known: logs the
    /// cache story, and writes the ledger entry if a ledger is on.
    pub(super) fn record_call(
        &mut self,
        input_tokens: u64,
        output_tokens: u64,
        cached: Option<u64>,
        written: Option<u64>,
        diagnostics: Option<cache_diag::ProviderCacheDiagnostics>,
    ) {
        let Some((fingerprint, started, note)) = self.cache_trace.pending.take() else {
            return;
        };
        let latency_ms = started.elapsed().as_millis() as u64;
        let hit = cached
            .filter(|_| input_tokens > 0)
            .map(|c| c.min(input_tokens) as f64 / input_tokens as f64);

        // The head hashes ride on every line: the comparison above already
        // names a changed `tools`/`system`, but only against the previous call
        // of THIS agent, and a line that says "prefix intact" next to two
        // different `tools=` values across a run is how a head that moves
        // between turns (a fresh agent per turn, a reopened session) is seen.
        let story = format!(
            "{} [{}]",
            note.as_ref()
                .map(cache_diag::describe)
                .unwrap_or_else(|| "first call of the session".to_string()),
            fingerprint.head_label()
        );
        let hit_text = hit
            .map(|h| format!("{:.0}%", h * 100.0))
            .unwrap_or_else(|| "not reported".to_string());
        match cache_diag::verdict(hit, self.cache_trace.previous_hit, note.as_ref(), None) {
            Verdict::Fine => tracing::info!(
                target: "blazer::cache",
                input = input_tokens, cached = ?cached, hit = %hit_text, "{story}"
            ),
            Verdict::LostAfterOurChange(why) => tracing::warn!(
                target: "blazer::cache",
                input = input_tokens, cached = ?cached, hit = %hit_text,
                "cache lost after OUR change ({why:?}): {story}"
            ),
            // Within one run a missing note means a missing previous call too,
            // so this cannot happen here; the screens that read the ledger back
            // are where a reopened session shows it.
            Verdict::LostAfterReopen { gap_ms } => tracing::info!(
                target: "blazer::cache",
                input = input_tokens, cached = ?cached, hit = %hit_text, gap_ms = ?gap_ms,
                "cache low on the first call after a reopen: {story}"
            ),
            Verdict::LostWithSamePrefix { gap_ms } => tracing::warn!(
                target: "blazer::cache",
                input = input_tokens, cached = ?cached, hit = %hit_text, gap_ms = ?gap_ms,
                "cache lost with an identical prefix: the provider dropped it; {story}"
            ),
        }

        // A call that went through a Blazer relay is already in the server's
        // book. Writing it here too is the double count this whole design
        // exists to avoid: one call, one line, and the line lives where the
        // call was made.
        // The book this call goes to: the one this agent was given — a test
        // brings its own, so no other agent's line can land in what it reads —
        // or else the process-wide one. With neither there is nobody keeping a
        // book and nothing is written.
        let own_book = self.ledger.clone();
        let keeping_a_book = own_book.is_some() || ledger::active().is_some();
        if keeping_a_book && !self.billed_by_relay {
            let provider = self.provider_id.clone().unwrap_or_else(|| "unknown".into());
            let model = self.model_name.clone().unwrap_or_else(|| "unknown".into());
            let usage = TokenUsage {
                input: input_tokens,
                output: output_tokens,
                cached_input: cached,
                cache_write_input: written,
            };
            let (cost_usd, cost_source) =
                ledger::price_call_in(self.workspace_dir.as_deref(), &provider, &model, &usage);
            let entry = LedgerEntry {
                // Whose money it was. The server's own work (and a direct-mode
                // TUI with no accounts) leaves it empty, which the book reads
                // as the administrator's.
                user: self.tool_executor.ledger_user(),
                id: uuid::Uuid::new_v4().to_string(),
                ts: chrono::Utc::now().to_rfc3339(),
                surface: self.tool_executor.surface_label(),
                session_id: self.session.session_id().to_string(),
                subagent: self.is_subagent,
                // A sub-agent's calls are stamped with the sub-agent's own
                // session, so the conversation that launched it has to travel
                // too: the server that ends up holding this line has none of
                // this machine's session files, and «what did this task cost»
                // is answered by following this up to the top.
                parent_session: self.is_subagent.then(|| {
                    self.coordinator_session_id
                        .clone()
                        .unwrap_or_else(|| self.session.session_id().to_string())
                }),
                provider,
                model,
                modality: ledger::Modality::Llm,
                units: None,
                unit: None,
                endpoint: None,
                input_tokens,
                cached_input_tokens: cached,
                cache_write_tokens: written,
                output_tokens,
                latency_ms: Some(latency_ms),
                cost_usd,
                cost_source,
                cache: note,
                // The provider's own account of the same call, when it gave
                // one: `cache` is our side of the wire, this is theirs.
                cache_diagnostics: diagnostics,
            };
            match &own_book {
                Some(book) => {
                    if let Err(error) = book.append(&entry) {
                        tracing::warn!(target: "blazer::ledger", %error, "could not write a ledger entry");
                    }
                }
                None => ledger::record(&entry),
            }
        }

        remember_last_call(
            self.session.session_id(),
            (fingerprint.clone(), started, hit),
        );
        self.cache_trace.previous = Some((fingerprint, started));
        self.cache_trace.previous_hit = hit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::run_loop::native_loop_tests::ScriptedProvider;
    use blazer_common::ledger::Ledger;


    fn input(system: &str, messages: &[(&str, &str)]) -> ChatInput {
        ChatInput {
            system: system.into(),
            messages: messages
                .iter()
                .map(|(role, text)| blazer_common::llm::ChatMessage::text(*role, *text))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_same_request_has_the_same_fingerprint_and_an_edit_changes_it() {
        let a = fingerprint_of(&input("sys", &[("user", "hi")]));
        let b = fingerprint_of(&input("sys", &[("user", "hi")]));
        assert_eq!(a, b);
        assert_ne!(a, fingerprint_of(&input("sys", &[("user", "hello")])));
        assert_ne!(a, fingerprint_of(&input("sys2", &[("user", "hi")])));
    }

    /// The whole chain on a real turn: the loop hands the call to the ledger
    /// with the provider's own numbers, a cost stamped at that moment, and the
    /// time it took.
    #[tokio::test]
    async fn a_finished_call_becomes_a_ledger_entry() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "done".into(),
            },
            StreamEvent::CacheUsage {
                read: Some(26_816),
                written: Some(512),
            },
            StreamEvent::Done {
                tokens_predicted: 200,
                tokens_evaluated: 27_391,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("ledger-hook-test".into())
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("turn completes");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|e| e.session_id == "ledger-hook-test")
            .collect();
        assert_eq!(entries.len(), 1, "one model call, one entry: {entries:?}");
        let e = &entries[0];
        assert_eq!((e.input_tokens, e.output_tokens), (27_391, 200));
        assert_eq!(
            (e.cached_input_tokens, e.cache_write_tokens),
            (Some(26_816), Some(512))
        );
        assert!(e.latency_ms.is_some());
        assert!(!e.subagent);
        assert_eq!(e.surface, "tui", "no host manifest means an embedded run");
        assert!(
            e.cache.is_none(),
            "the first call of a session has nothing to compare with"
        );
    }

    /// A job's ceiling ends the turn before the call that would pass it, and
    /// says why.
    #[tokio::test]
    async fn a_spent_ceiling_ends_the_turn_and_no_call_leaves() {
        use blazer_common::spend::{SpendLimits, SpendMeter, Spent};
        let dir = tempfile::TempDir::new().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![vec![StreamEvent::Token {
            content: "no debería oírse".into(),
        }]]));
        let limits = SpendLimits { max_cost_usd: None, max_calls: Some(2) };
        let meter = SpendMeter::new(limits, Spent { calls: 2, ..Default::default() });
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(meter.wrap(provider.clone(), "local", "m"))
            .spend_meter(Some(meter))
            .session_store_dir(dir.path().to_path_buf())
            .session_id("ceiling-test".into())
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move {
            let mut errors = Vec::new();
            while let Some(message) = event_rx.recv().await {
                if let AgentMessage::Error { message } = message {
                    errors.push(message);
                }
            }
            errors
        });
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("it ends, it does not fail");
        drop(agent);
        let errors = collector.await.unwrap();
        assert!(
            errors.len() == 1 && errors[0].contains("limit of 2 model calls"),
            "{errors:?}"
        );
        assert!(provider.inputs.lock().unwrap().is_empty(), "nothing was asked");
    }

    /// The provider's own diagnosis reaches the book as fields, not only as a
    /// line in the log.
    ///
    /// Lote 88 could say `prefix intact; 25/27 messages shared` and nothing
    /// else: the why was the provider's to give, and there was nowhere to put
    /// it. A `jq` over the ledger is how a live session is read afterwards, so
    /// the answer has to be a field per call, next to the note.
    #[tokio::test]
    async fn a_finished_call_books_the_providers_own_diagnosis() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let diagnosis = blazer_common::cache_diag::ProviderCacheDiagnostics {
            kind: "cache_miss".into(),
            reason: Some("input_changed".into()),
            cache_missed_tokens: Some(9_600),
            comparison_reusable_tokens: Some(9_600),
            cache_write_tokens: Some(4_096),
        };
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "done".into(),
            },
            StreamEvent::CacheUsage {
                read: Some(0),
                written: None,
            },
            StreamEvent::CacheDiagnostics(diagnosis.clone()),
            StreamEvent::Done {
                tokens_predicted: 200,
                tokens_evaluated: 29_734,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("ledger-diagnosis-test".into())
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("turn completes");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|e| e.session_id == "ledger-diagnosis-test")
            .collect();
        assert_eq!(entries.len(), 1, "one call, one line: {entries:?}");
        assert_eq!(
            entries[0].cache_diagnostics.as_ref(),
            Some(&diagnosis),
            "the why of the miss goes in the book, field by field"
        );
    }

    /// The host (`blazer mcp`, `blazer agents`) runs agents that never draw on
    /// the TUI, and they all filed as `tui`: 9534 entries in November, every one
    /// of them «tui». The surface that launched the agent is what the book has
    /// to say, so `/cost` can show those zones apart.
    #[tokio::test]
    async fn a_host_agent_files_its_line_under_the_surface_that_launched_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "listo".into(),
            },
            StreamEvent::Done {
                tokens_predicted: 10,
                tokens_evaluated: 100,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("host-surface-test".into())
            .permission_mode(PermissionMode::BypassPermissions)
            .ledger_surface(Some("mcp".into()))
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("turn completes");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|entry| entry.session_id == "host-surface-test")
            .collect();
        assert_eq!(entries.len(), 1, "one call, one line: {entries:?}");
        assert_eq!(entries[0].surface, "mcp", "the zone is the host's, not the TUI's");
    }

    /// What the diagnosis is FOR: the second call of a session must say how its
    /// request relates to the first, and that gap in time.
    #[tokio::test]
    async fn the_second_call_reports_its_prefix_against_the_first() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let call = |text: &str| {
            vec![
                StreamEvent::Token {
                    content: text.into(),
                },
                StreamEvent::CacheUsage {
                    read: Some(100),
                    written: None,
                },
                StreamEvent::Done {
                    tokens_predicted: 5,
                    tokens_evaluated: 200,
                    duration_ms: 1,
                    finish_reason: None,
                },
            ]
        };
        let provider = Arc::new(ScriptedProvider::new(vec![call("one"), call("two")]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("ledger-two-calls".into())
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        agent
            .run_with_images("first".into(), vec![])
            .await
            .expect("turn one");
        agent
            .run_with_images("second".into(), vec![])
            .await
            .expect("turn two");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|e| e.session_id == "ledger-two-calls")
            .collect();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert!(entries[0].cache.is_none());
        let note = entries[1]
            .cache
            .as_ref()
            .expect("the second call compares with the first");
        assert_eq!(
            note.divergence, None,
            "a conversation that only grows keeps its prefix: {note:?}"
        );
        // The first request held one message; the second holds that one, the reply
        // and the new question.
        assert_eq!(
            (note.shared_messages, note.total_messages),
            (1, 3),
            "{note:?}"
        );
        assert!(note.gap_ms.is_some());
    }

    /// The web builds a fresh agent for every turn. The first call of turn two
    /// must still compare with the last call of turn one, or a cache lost
    /// between turns (the case seen on 2026-11-29: 0 of 21k tokens on the
    /// third message) can never say which message changed.
    #[tokio::test]
    async fn a_new_agent_for_the_next_turn_compares_with_the_last_call_of_the_session() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let session = format!("ledger-across-turns-{}", uuid::Uuid::new_v4());
        let call = |text: &str| {
            vec![
                StreamEvent::Token {
                    content: text.into(),
                },
                StreamEvent::Done {
                    tokens_predicted: 5,
                    tokens_evaluated: 200,
                    duration_ms: 1,
                    finish_reason: None,
                },
            ]
        };
        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        for (turn, reply) in [("first", "one"), ("second", "two")] {
            let provider = Arc::new(ScriptedProvider::new(vec![call(reply)]));
            let (event_tx, mut event_rx) = mpsc::channel(64);
            let mut agent = AgentBuilder::new()
                .main_provider(provider)
                .session_store_dir(dir.path().to_path_buf())
                .session_id(session.clone())
                .permission_mode(PermissionMode::BypassPermissions)
                .build(event_tx)
                .expect("agent builds");
            let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });
            agent
                .run_with_images(turn.into(), vec![])
                .await
                .expect("turn completes");
            drop(agent);
            let _ = collector.await;
        }
        ledger::deactivate();

        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|e| e.session_id == session)
            .collect();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert!(
            entries[1].cache.is_some(),
            "the second turn's agent compares with the first turn's last call: {entries:?}"
        );
    }

    /// The line names the account that paid for the call: on a server with
    /// several accounts, a book without it could only be shown to everybody or
    /// to nobody.
    #[tokio::test]
    async fn a_call_carries_the_account_that_pays_for_it() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "done".into(),
            },
            StreamEvent::Done {
                tokens_predicted: 10,
                tokens_evaluated: 1000,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("paid-by-ana".into())
            .account(Some("ana".into()))
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("turn completes");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|e| e.session_id == "paid-by-ana")
            .collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert_eq!(entries[0].user.as_deref(), Some("ana"));
    }

    /// A sub-agent's calls belong to the conversation that launched it, and the
    /// line says so by itself: the server that ends up with these lines has none
    /// of this machine's session files, so a parent read from disk after the
    /// fact would not be there.
    #[tokio::test]
    async fn a_subagents_calls_carry_the_conversation_that_launched_them() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "done".into(),
            },
            StreamEvent::Done {
                tokens_predicted: 10,
                tokens_evaluated: 1000,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("sub-child".into())
            .is_subagent(true)
            .coordinator_session_id("parent-conversation".into())
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("turn completes");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|e| e.session_id == "sub-child")
            .collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(entries[0].subagent);
        assert_eq!(
            entries[0].parent_session.as_deref(),
            Some("parent-conversation"),
            "the parent travels on the line"
        );
    }

    /// A call that went through a Blazer relay is booked by the relay, and this
    /// process must not book it again: one call, one line. This is the rule the
    /// whole single-book design rests on, so it is checked on a real turn.
    #[tokio::test]
    async fn a_relayed_call_is_not_booked_again_by_the_caller() {
        let dir = tempfile::TempDir::new().unwrap();
        let ledger_dir = tempfile::TempDir::new().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "done".into(),
            },
            StreamEvent::Done {
                tokens_predicted: 10,
                tokens_evaluated: 1000,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("relayed-session".into())
            // This is the relay's own bookkeeping: it already wrote the line.
            .billed_by_relay(true)
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(ledger_dir.path());
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("turn completes");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        // Only this session's lines: the ledger switch is process-wide, and a
        // test elsewhere that runs a turn without taking the activation lock
        // can land its own line here while this one is active.
        let entries: Vec<_> = Ledger::new(ledger_dir.path())
            .read_all()
            .into_iter()
            .filter(|entry| entry.session_id == "relayed-session")
            .collect();
        assert!(
            entries.is_empty(),
            "the relay's line is the only one: {entries:?}"
        );
    }

    /// A book of its own, so the process-wide one cannot decide what a test
    /// reads.
    ///
    /// The book is one per process: while a test has its own activated, every
    /// other test whose agent finishes a call writes its line there (lote 180,
    /// punto 3 — `left: 2 right: 1`). An agent that is given a book bills into
    /// that one and leaves the process-wide one alone, which is what lets a
    /// test keep its own book without switching the global off.
    #[tokio::test]
    async fn an_agent_with_its_own_book_leaves_the_process_wide_one_clean() {
        let dir = tempfile::TempDir::new().unwrap();
        let own_dir = tempfile::TempDir::new().unwrap();
        let global_dir = tempfile::TempDir::new().unwrap();
        let provider = Arc::new(ScriptedProvider::new(vec![vec![
            StreamEvent::Token {
                content: "done".into(),
            },
            StreamEvent::Done {
                tokens_predicted: 10,
                tokens_evaluated: 1000,
                duration_ms: 1,
                finish_reason: None,
            },
        ]]));
        let (event_tx, mut event_rx) = mpsc::channel(64);
        let mut agent = AgentBuilder::new()
            .main_provider(provider)
            .session_store_dir(dir.path().to_path_buf())
            .session_id("own-book".into())
            .ledger(Some(Ledger::new(own_dir.path())))
            .permission_mode(PermissionMode::BypassPermissions)
            .build(event_tx)
            .expect("agent builds");
        let collector = tokio::spawn(async move { while event_rx.recv().await.is_some() {} });

        let _switch = ledger::activation_lock().lock().await;
        ledger::activate(global_dir.path());
        agent
            .run_with_images("go".into(), vec![])
            .await
            .expect("turn completes");
        ledger::deactivate();
        drop(agent);
        let _ = collector.await;

        let own = Ledger::new(own_dir.path()).read_all();
        assert_eq!(own.len(), 1, "the agent's own book takes its call: {own:?}");
        assert_eq!(own[0].session_id, "own-book");

        let global: Vec<_> = Ledger::new(global_dir.path())
            .read_all()
            .into_iter()
            .filter(|entry| entry.session_id == "own-book")
            .collect();
        assert!(
            global.is_empty(),
            "the process-wide book must not take a call that was given its own: {global:?}"
        );
    }
}
