use crate::swarm_event::{AgentEventEnvelope, AgentEventId};
use anyhow::Result;
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use blazer_common::{
    ChatAttachment as ProtocolChatAttachment, ChatMessage as ProtocolChatMessage, MessageRole,
    Session as ProtocolSession, ToolExecution, ToolExecutionResult, ToolMetadata, ToolStatus,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SESSION_METADATA_REFRESH_EVERY_MESSAGES: usize = 6;

/// `kind` of the hydrated message that carries a failed turn's sentence.
///
/// A card, not something the model said, so the surfaces that draw bubbles
/// fold it into the message the turn belongs to instead of printing it as an
/// answer. The string travels on the wire as `ChatMessage::kind`.
pub const TURN_FAILED_KIND: &str = "turn_failed";

/// `kind` of the assistant turn the provider cut mid-answer, and of the one
/// whose output ran out before it said anything.
///
/// The stored text is English because one of its two readers is the model, and
/// the model's language is the conversation's own. The other reader is the
/// screen, which has no business showing English to somebody reading Spanish:
/// it words the mark itself from these two `kind`s, the same way a failed turn
/// is worded from [`TURN_FAILED_KIND`].
pub const TURN_CUT_PROVIDER_KIND: &str = "turn_cut_provider";
pub const TURN_CUT_OUTPUT_LIMIT_KIND: &str = "turn_cut_output_limit";

/// The two marks as they are stored, in English.
///
/// Public because a surface takes the stored mark out and puts the same
/// sentence in the language of the screen. One definition, so the text a
/// surface strips can never drift from the text the core writes.
pub const TURN_CUT_PROVIDER_MARK: &str = "_[Turn cut: the provider failed.]_";
pub const TURN_CUT_OUTPUT_LIMIT_MARK: &str = "_[Turn cut: it ran out of output.]_";

/// The session belongs to another process, and this one will not write it.
///
/// The facts travel here — which session, which process, since when — because
/// the surface is the only thing that knows the language the person reads:
/// the TUI words it from `blazer-client.ftl`, the web from `i18n.ts`. This
/// error's own sentence is English because it also reaches a log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHeldElsewhere {
    pub session_id: String,
    /// The process holding the owner lock, when the lock file named one.
    pub pid: Option<u32>,
    /// `HH:MM` of the holder's start stamp, when it carried one.
    pub since: Option<String>,
}

impl std::fmt::Display for SessionHeldElsewhere {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "session {} is open in another window",
            self.session_id
        )?;
        match (&self.pid, &self.since) {
            (Some(pid), Some(since)) => write!(f, " (pid {pid}, since {since})"),
            (Some(pid), None) => write!(f, " (pid {pid})"),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for SessionHeldElsewhere {}

#[cfg(test)]
mod held_elsewhere_tests {
    use super::*;
    use std::fs::OpenOptions;

    /// Review lote 35, point 2.9. When another window holds a session, the
    /// store refuses — and the error carries the facts (which session, which
    /// process, since when) instead of one sentence printed in both languages.
    ///
    /// The process and the start time are Unix's to read: a Windows lock is a
    /// lock on the bytes, and another handle cannot read the region it locked,
    /// so there the refusal names the session and nothing else
    /// (`session_owner`'s `read_owner_info`).
    #[test]
    fn ensure_open_carries_who_holds_the_session_and_since_when() {
        let dir = tempfile::tempdir().unwrap();
        let id = "sesion-ajena";
        let sess_dir = session_dir(dir.path(), id);
        std::fs::create_dir_all(&sess_dir).unwrap();
        let lock_path = sess_dir.join(crate::session_owner::OWNER_LOCK_FILE);
        std::fs::write(&lock_path, "pid=4242\nstarted_at=2026-12-02T09:12:00+00:00\n").unwrap();

        // A second handle on the same lock file, the way another process has it.
        let holder = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        holder.try_lock().expect("the test holds the lock");

        let error = SessionStore::new_in_dir(dir.path(), id)
            .unwrap()
            .ensure_open()
            .expect_err("a session another window holds is not one this one writes");

        let held = error
            .downcast_ref::<SessionHeldElsewhere>()
            .expect("the error carries the facts the surface needs to word it");
        assert_eq!(held.session_id, id);
        #[cfg(unix)]
        {
            assert_eq!(held.pid, Some(4242));
            assert_eq!(held.since.as_deref(), Some("09:12"));
        }
        #[cfg(not(unix))]
        {
            assert_eq!(held.pid, None, "a locked region cannot be read");
            assert_eq!(held.since, None);
        }

        let said = error.to_string();
        assert!(
            !said.contains("está abierta"),
            "the core speaks one language, not both: {said}"
        );
        assert!(said.contains(id), "the refusal names the session: {said}");
        assert!(
            said.contains("another window"),
            "and says where it is: {said}"
        );
        #[cfg(unix)]
        assert!(said.contains("4242") && said.contains("09:12"), "{said}");

        drop(holder);
    }
}

// =============================================================================
// Session entries — JSONL format
// =============================================================================

/// Why a compaction rung ran. Distinct from `agent::CompactionReason`
/// (Auto/Manual), which only decides whether the turn continues afterward —
/// this is the richer, persisted, three-way reason from the redesign
/// (design point 6, 2026-09-28: "umbral, desbordamiento o manual").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    /// Crossed one of the ladder's own thresholds (Auto/Micro/Emergency).
    Threshold,
    /// The provider said the request did not fit — the window was already
    /// effectively full when this ran.
    Overflow,
    /// The user ran `/compact`.
    Manual,
}

/// Before/after report for one compaction rung — design point 6: "mensajes y
/// tokens antes y después, qué se quitó ... y si el resumen falló y por qué".
/// Emitted via `tracing` (target `blazer::compaction`) and stored here so it
/// survives a reload, instead of living only in a log line nobody kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionReport {
    pub rung: crate::context_metrics::CompactionLevel,
    pub trigger: CompactionTrigger,
    pub messages_before: usize,
    pub messages_after: usize,
    pub tokens_before: usize,
    pub tokens_after: usize,
    /// Free-form: what was dropped — how many messages (Emergency), which
    /// tool results were trimmed and how many chars (Micro), or a note that
    /// the summary replaced everything (Auto).
    pub dropped: String,
    /// Set when the rung was attempted and failed (Auto's summary call or
    /// parse). The rung then produced no change — `messages_after` /
    /// `tokens_after` equal the "before" values.
    #[serde(default)]
    pub error: Option<String>,
}

/// A single entry in the session JSONL file.
/// Tagged union serialized as `{"type": "user", ...}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEntry {
    /// First line of every session file — metadata for indexing and sync.
    SessionStart {
        session_id: String,
        project_dir: Option<String>,
        ts: String,
    },
    User {
        content: String,
        ts: String,
        /// `"injected"` marks a user-role message the runtime wrote, not the
        /// human — reviewer feedback, steering, a tool reminder. It rides the
        /// user role because that is the shape the model accepts, but a client
        /// that renders it as something the human said is lying about who
        /// spoke. `None` for anything a person actually typed.
        #[serde(default)]
        kind: Option<String>,
    },
    /// A versioned contract this session has read. Persisted because the
    /// `Agent` object is rebuilt for every turn, and a coordinator that had to
    /// re-read the swarm contract on each one would be paying for it forever.
    SkillLoaded {
        name: String,
        version: u32,
        ts: String,
    },
    /// A skill whose text a compaction did NOT carry: it was too long to repeat
    /// whole, or it was loaded without a `skill_read` of its own (the swarm
    /// contract arrives in a tool answer). The mark has to go with the text, or
    /// a gate that reads the mark — the swarm one does — would take for read a
    /// contract nobody has any more (2026-11-29).
    SkillUnloaded {
        name: String,
        ts: String,
    },
    /// Records an append-only, versioned compatibility migration. Migration
    /// code uses this marker to make a historical rewrite idempotent without
    /// mutating or deleting the original JSONL entries.
    Migration {
        name: String,
        version: u32,
        ts: String,
    },
    /// Canonical persisted representation of swarm/runtime activity. This is
    /// intentionally distinct from a user message even when model transport
    /// later projects it through a user-role message.
    AgentEvent {
        event: AgentEventEnvelope,
        ts: String,
    },
    Assistant {
        content: String,
        #[serde(default)]
        thinking: Option<String>,
        ts: String,
        #[serde(default)]
        input_tokens: Option<u64>,
        #[serde(default)]
        output_tokens: Option<u64>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        provider: Option<String>,
        /// What kind of message this is, when it is not just prose.
        /// `"research_report"` lets the client render the report as a card
        /// that opens the canvas instead of dumping the whole thing into the
        /// chat — and it has to survive a refresh, which is why it lives on
        /// disk and not only on the live research card.
        #[serde(default)]
        kind: Option<String>,
    },
    /// The turn that asked this question ended in a failure the person has to
    /// see: a provider that refused the request, a context that no longer
    /// fits, a loop that died after starting.
    ///
    /// The card used to exist only in the tab that ran the turn — it was the
    /// `Error` frame and nothing else. A reload, or the same session opened on
    /// another device, painted a question nobody had answered and no reason at
    /// all (09-12). The sentence is a session entry now, so the transcript
    /// carries it the way it carries every other thing the person saw.
    TurnFailed {
        message: String,
        ts: String,
    },
    /// Provider-reported usage for one completed LLM call. Kept separate from
    /// Assistant because older builds stored turn-cumulative values there;
    /// this explicit entry is safe to restore as the latest real context after
    /// a process restart.
    LlmCallUsage {
        input_tokens: u64,
        output_tokens: u64,
        /// Of `input_tokens`, how many the provider served from cache. `None`
        /// means the provider said nothing, which is not the same as zero —
        /// a session written before this field existed still reads back, and
        /// its cost stays an upper bound rather than a fabricated exactness.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cached_input_tokens: Option<u64>,
        /// Of `input_tokens`, how many were written into the cache this call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_write_input_tokens: Option<u64>,
        ts: String,
    },
    ToolCall {
        name: String,
        args: Value,
        result: String,
        ts: String,
    },
    /// One decision by the `auto`-mode reviewer (P4): the action it judged,
    /// the per-question probabilities and the verdict. Bookkeeping, not a
    /// conversation turn — clients and the history loader skip it, and it is
    /// kept so reviewer behaviour can be measured after the fact.
    ReviewDecision {
        tool_name: String,
        args: Value,
        #[serde(default)]
        allowed: bool,
        /// (question id, P("yes")), in the order the model answered.
        #[serde(default)]
        scores: Vec<(String, f64)>,
        #[serde(default)]
        reason: Option<String>,
        ts: String,
    },
    /// Where a turn's messages begin, for [`SessionEntry::WireTurn`].
    ///
    /// `turn` names it, and so does each `WireTurn` of it: a turn that was told
    /// to stop can write its end after the next one has begun, and the order of
    /// the lines alone would give that end to the wrong turn.
    TurnStart {
        ts: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<String>,
    },
    /// The turn exactly as the model received it, from its first message to
    /// its answer — native tool calls and results included. A reload replaces
    /// the turn rebuilt from the entries above with this, so the next request
    /// starts with the same bytes the provider already cached. Rebuilt from
    /// the entries instead, the user message lost what only the model saw
    /// (attachment notes), results batched in one message came back one per
    /// tool, and native calls came back as `<tool_call>` text: every new turn
    /// re-billed the previous one without cache (2026-10-22).
    ///
    /// `appended` is the copy of a turn still in flight: the steps that have
    /// already closed are written as they happen, so a process that dies
    /// mid-turn keeps its native form instead of being rebuilt as calls written
    /// in text (Codex writes every item into its rollout the same way). Such an
    /// entry extends the turn's wire copy where the last one left it; the turn's
    /// own end writes the whole thing again with `appended: false`, which
    /// replaces the turn as it always did. Kept as one variant on purpose: the
    /// turn's wire is one thing, whole or partial.
    WireTurn {
        messages: Vec<blazer_common::llm::ChatMessage>,
        ts: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        appended: bool,
        /// The `TurnStart` it belongs to. Absent in older files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<String>,
    },
    Attachment {
        file_id: String,
        original_name: String,
        stored_path: String,
        mime_type: String,
        kind: String,
        size_bytes: u64,
        #[serde(default)]
        preview: Option<String>,
        ts: String,
    },
    Artifact {
        artifact_id: String,
        original_name: String,
        stored_path: String,
        mime_type: String,
        kind: String,
        size_bytes: u64,
        #[serde(default)]
        preview: Option<String>,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        publication_mode: Option<String>,
        ts: String,
    },
    SessionMeta {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        preview: Option<String>,
        #[serde(default)]
        mode: Option<String>,
        #[serde(default)]
        ephemeral: Option<bool>,
        #[serde(default)]
        title_locked: Option<bool>,
        /// The model this session was left on. Last entry that names one wins;
        /// a later title/mode line carries neither and does not erase it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// The provider the session's `model` belongs to. A bare model id is
        /// ambiguous when two providers advertise it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_id: Option<String>,
        ts: String,
    },
    /// Whether commits made with the `git` tool in this session carry the
    /// Blazer co-author line. Written by the TUI's `/tools` switch; a session
    /// that never said anything keeps the runtime's default (on).
    Coauthor {
        enabled: bool,
        ts: String,
    },
    Compaction {
        summary: String,
        part: u32,
        ts: String,
        /// Which rung of the ladder produced this entry. `None` on every
        /// entry written before this field existed — those are all Auto,
        /// the only rung that used to persist anything at all.
        #[serde(default)]
        rung: Option<crate::context_metrics::CompactionLevel>,
        /// Why the ladder ran: crossed a threshold, the provider said the
        /// request did not fit, or the user ran `/compact`.
        #[serde(default)]
        trigger: Option<CompactionTrigger>,
        /// Before/after counts and what was dropped — see [`CompactionReport`].
        #[serde(default)]
        report: Option<CompactionReport>,
        /// Micro and Emergency do not produce a natural-language `summary`:
        /// they mutate the model-facing history directly. This is that exact
        /// post-rung history, so the loader can reconstruct precisely what
        /// the model saw instead of replaying the raw messages this rung
        /// discarded or trimmed. `None` for Auto entries, which are
        /// reconstructed from `summary` as before.
        #[serde(default)]
        replay_history: Option<Vec<blazer_common::llm::ChatMessage>>,
    },
    /// Links this session to a parent session created before compaction.
    /// Used to load the full conversation chain across compaction boundaries.
    CompactionLink {
        parent_session_id: String,
        ts: String,
    },
    /// Marks one or more persisted compactions as undone, without deleting
    /// anything from the JSONL (the file is append-only by design).
    ///
    /// Written by `/compact undo` after an emergency emptied a session by
    /// mistake. The reload skips the named parts, so the conversation starts
    /// above the undone marker again and the original text comes back whole.
    CompactionUndo { parts: Vec<u32>, ts: String },
    /// Where the conversation was cut: what `/rewind` writes.
    ///
    /// The JSONL is the only copy of what the person was shown, so a rewind
    /// appends this marker instead of deleting the lines it hides — the same
    /// bargain `CompactionUndo` makes above. `anchor` is the 1-based line of
    /// the entry the cut starts at; the file is append-only, so a line number
    /// never moves. Every conversation entry from that line up to this marker
    /// is out of the conversation, and every reader rebuilds it through
    /// [`apply_rewinds`] — the one place that decides what a rewind hides.
    /// What was written *after* the marker is the conversation that went on
    /// from the cut, and a later rewind further back simply adds a span of its
    /// own.
    ///
    /// Bookkeeping (titles, the model pair, the token counters of calls that
    /// were paid for, the markers themselves) is left alone: a cut is about
    /// the conversation, not about forgetting that the session happened.
    Rewind { anchor: u64, ts: String },
}

// =============================================================================
// Session store — append-only JSONL at ~/.blazer/sessions/{id}.jsonl
// =============================================================================

/// Append-only JSONL session store.
/// Each session is one file: `~/.blazer/sessions/{session_id}.jsonl`
/// The first line is always a `SessionStart` entry (written only when creating).
/// Directories are NOT created until the first write — prevents empty dirs.
pub struct SessionStore {
    path: PathBuf,
    base_dir: PathBuf,
    session_id: String,
    writer: Option<BufWriter<File>>,
    project_dir_hint: Option<String>,
    recorded_event_ids: Mutex<HashSet<AgentEventId>>,
    /// The one session this store may write is the one this process owns. The
    /// lock is taken on the first write and held for as long as the store
    /// lives: dropping it (or the process) releases it.
    owner: Option<crate::session_owner::SessionOwnerLock>,
}

impl SessionStore {
    /// Opens (or creates) the session file for a project directory.
    /// If the file is new, writes a `SessionStart` entry as the first line.
    pub fn new_for_project(project_dir: &Path, session_id: &str) -> anyhow::Result<Self> {
        Self::new_in_dir_with_project(
            blazer_sessions_dir_for_project(project_dir),
            session_id,
            Some(project_dir),
        )
    }

    /// Opens (or creates) the session file inside the provided base directory.
    /// Layout: `base_dir/<session_id>/conversation.jsonl`
    /// NOTE: Does NOT touch the filesystem until the first `append` or `append_metadata`.
    pub fn new_in_dir(base_dir: impl AsRef<Path>, session_id: &str) -> anyhow::Result<Self> {
        Self::new_in_dir_with_project(base_dir, session_id, None)
    }

    pub fn new_in_dir_with_project(
        base_dir: impl AsRef<Path>,
        session_id: &str,
        project_dir: Option<&Path>,
    ) -> anyhow::Result<Self> {
        // Root guard: session_dir/session_file_path do no sanitization, and ids
        // can reach here from client input (WS messages, HTTP path params). A
        // `../`-laden id would write a transcript outside the sessions dir.
        if !is_safe_session_id(session_id) {
            anyhow::bail!("invalid session id: {session_id}");
        }
        let base_dir = base_dir.as_ref().to_path_buf();
        let path = session_file_path(&base_dir, session_id);
        Ok(Self {
            path,
            base_dir,
            session_id: session_id.to_string(),
            writer: None,
            project_dir_hint: project_dir.map(|p| p.to_string_lossy().to_string()),
            recorded_event_ids: Mutex::new(HashSet::new()),
            owner: None,
        })
    }

    /// The base directory this session was created in.
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// Lazily create the session directory tree and open the file for appending.
    /// On first creation also writes a `SessionStart` entry and updates the index.
    pub fn ensure_open(&mut self) -> anyhow::Result<()> {
        if self.writer.is_some() {
            return Ok(());
        }

        let sess_dir = session_dir(&self.base_dir, &self.session_id);
        std::fs::create_dir_all(&sess_dir)?;
        // D1 — the owner lock lives here, under every way a session is opened
        // (the picker, `/session`, `--resume`, a sub-agent). A second process
        // reads the session and cannot write it: its appends are refused
        // instead of interleaving two transcripts in one file.
        if self.owner.is_none() {
            match crate::session_owner::claim_session_owner(&sess_dir) {
                Ok(crate::session_owner::SessionOwnerClaim::Owned(lock)) => {
                    self.owner = Some(lock);
                }
                Ok(crate::session_owner::SessionOwnerClaim::HeldElsewhere(holder)) => {
                    // Who and since when, as data: the words belong to the
                    // surface (`.ftl` / `i18n.ts`), and one bilingual sentence
                    // in the core reached neither reader in their own language.
                    let (pid, since) = match holder {
                        Some(info) => (
                            Some(info.pid),
                            Some(
                                info.started_at
                                    .get(11..16)
                                    .unwrap_or(&info.started_at)
                                    .to_string(),
                            ),
                        ),
                        None => (None, None),
                    };
                    return Err(anyhow::Error::new(SessionHeldElsewhere {
                        session_id: self.session_id.clone(),
                        pid,
                        since,
                    }));
                }
                Err(error) => return Err(error.into()),
            }
        }
        let assets = session_assets_dir(&self.base_dir, &self.session_id);
        if let Err(e) = std::fs::create_dir_all(&assets) {
            eprintln!(
                "[blazer] Warning: failed to create assets dir {:?}: {}",
                assets, e
            );
        }
        for kind in &[
            AssetKind::User,
            AssetKind::ComputerUse,
            AssetKind::Browser,
            AssetKind::Adb,
            AssetKind::System,
        ] {
            let subdir = assets.join(kind.dir_name());
            if let Err(e) = std::fs::create_dir_all(&subdir) {
                eprintln!(
                    "[blazer] Warning: failed to create asset subdir {:?}: {}",
                    subdir, e
                );
            }
        }
        let memory_dir = session_memory_dir(&self.base_dir, &self.session_id);
        if let Err(e) = std::fs::create_dir_all(&memory_dir) {
            eprintln!(
                "[blazer] Warning: failed to create memory dir {:?}: {}",
                memory_dir, e
            );
        }
        let state_dir = session_state_dir(&self.base_dir, &self.session_id);
        if let Err(e) = std::fs::create_dir_all(&state_dir) {
            eprintln!(
                "[blazer] Warning: failed to create state dir {:?}: {}",
                state_dir, e
            );
        }
        let plans_dir = session_plans_dir(&self.base_dir, &self.session_id);
        if let Err(e) = std::fs::create_dir_all(&plans_dir) {
            eprintln!(
                "[blazer] Warning: failed to create plans dir {:?}: {}",
                plans_dir, e
            );
        }

        let path_exists = self.path.exists();
        let is_new = !path_exists
            || std::fs::metadata(&self.path)
                .map(|m| m.len() == 0)
                .unwrap_or(true);

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let mut writer = BufWriter::new(file);

        if is_new {
            let project_dir = self.project_dir_hint.clone().or_else(|| {
                find_project_root(std::env::current_dir().ok().as_deref())
                    .map(|p| p.to_string_lossy().to_string())
            });

            let line = serde_json::to_string(&SessionEntry::SessionStart {
                session_id: self.session_id.clone(),
                project_dir: project_dir.clone(),
                ts: now_ts(),
            })?;
            writeln!(writer, "{}", line)?;
            writer.flush()?;

            update_session_index_in_dir(
                &self.base_dir,
                &self.session_id,
                project_dir.as_deref(),
                None,
                None,
                None,
            )?;
        }

        self.writer = Some(writer);
        Ok(())
    }

    /// Append one entry to the session file (flushed immediately).
    /// Creates directories and session file on first call.
    pub fn append(&mut self, entry: &SessionEntry) -> anyhow::Result<()> {
        let event_id = match entry {
            SessionEntry::AgentEvent { event, .. } => Some(event.event_id.clone()),
            _ => None,
        };
        self.ensure_open()?;
        let w = self.writer.as_mut().unwrap();
        let line = serde_json::to_string(entry)?;
        writeln!(w, "{}", line)?;
        w.flush()?;
        if let Some(event_id) = event_id {
            self.recorded_event_ids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(event_id);
        }
        // The picker sorts by the index's `last_updated`, so a message has to move
        // it. Once per message (a turn has a few), never per token; and a failed
        // index write must not fail the message that was already saved.
        if matches!(
            entry,
            SessionEntry::User { .. } | SessionEntry::Assistant { .. }
        ) {
            let _ = update_session_index_in_dir(
                &self.base_dir,
                &self.session_id,
                None,
                None,
                None,
                None,
            );
        }
        Ok(())
    }

    /// Returns the assets directory for this session (for storing images etc.).
    pub fn assets_dir(&self) -> std::path::PathBuf {
        session_assets_dir(&self.base_dir, &self.session_id)
    }

    /// Load all entries from the session file (for resuming a session).
    ///
    /// What comes back is the conversation as the last `/rewind` left it: the
    /// spans a marker hides are gone, and the file keeps every line.
    pub fn load(&self) -> anyhow::Result<Vec<SessionEntry>> {
        if !self.path.exists() {
            self.replace_recorded_event_ids(&[]);
            return Ok(Vec::new());
        }
        let entries = load_entries_from_path(&self.path)?;
        self.replace_recorded_event_ids(&entries);
        Ok(entries)
    }

    /// Convert pre-redesign textual swarm injections into typed events once.
    ///
    /// The original entries remain in the append-only log but are hidden from
    /// prompt/UI projection. Invalid legacy sender IDs are kept as display
    /// metadata instead of being turned into invented session identities.
    pub fn migrate_legacy_swarm_injections(&mut self) -> anyhow::Result<usize> {
        const NAME: &str = "legacy_swarm_injections";
        const VERSION: u32 = 1;

        let target: crate::swarm_event::AgentSessionId = match self.session_id.parse() {
            Ok(session_id) => session_id,
            Err(_) => return Ok(0),
        };
        // The whole file, cuts included: this rewrites history and keys the
        // injected events by their position in it, so a span a `/rewind`
        // hides must not make an injection look unmigrated. A session whose
        // file does not exist yet has nothing to migrate.
        let lines = if self.path.exists() {
            read_session_lines(&self.path)?
        } else {
            Vec::new()
        };
        let cut = rewound_spans(&lines);
        let entries: Vec<SessionEntry> = lines.into_iter().map(|line| line.entry).collect();
        if entries.iter().any(|entry| {
            matches!(
                entry,
                SessionEntry::Migration { name, version, .. }
                    if name == NAME && *version >= VERSION
            )
        }) {
            return Ok(0);
        }

        let already_migrated: HashSet<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                SessionEntry::AgentEvent { event, .. }
                    if event.description.as_deref()
                        == Some("migrated from a legacy textual swarm injection") =>
                {
                    event.correlation_id.as_deref()
                }
                _ => None,
            })
            .collect();
        let mut migrated = Vec::new();
        let mut legacy_candidates = 0usize;
        for (sequence, entry) in entries.iter().enumerate() {
            let SessionEntry::User { content, ts, .. } = entry else {
                continue;
            };
            let Some(legacy) = parse_legacy_swarm_injection(content) else {
                continue;
            };
            legacy_candidates += 1;
            // An injection the person rewound away stays away: migrating it
            // would write its words back into the conversation as a new entry,
            // after the marker that hides them.
            if line_is_cut(sequence as u64 + 1, &cut) {
                continue;
            }
            let correlation_id = format!("legacy-jsonl:{sequence}");
            if already_migrated.contains(correlation_id.as_str()) {
                continue;
            }
            let sender_id = legacy.sender.parse().ok();
            let created_at = chrono::DateTime::parse_from_rfc3339(ts)
                .map(|value| value.with_timezone(&chrono::Utc))
                .unwrap_or_else(|_| chrono::Utc::now());
            migrated.push(SessionEntry::AgentEvent {
                event: crate::swarm_event::AgentEventEnvelope {
                    version: 1,
                    event_id: crate::swarm_event::AgentEventId::new(),
                    swarm_id: None,
                    from: crate::swarm_event::AgentEndpoint {
                        kind: crate::swarm_event::EndpointKind::Agent,
                        session_id: sender_id,
                        display_name: Some(format!("legacy {}", legacy.sender)),
                        role: Some("legacy_unknown".into()),
                    },
                    to_session_id: target.clone(),
                    kind: legacy.kind,
                    body: legacy.body,
                    description: Some("migrated from a legacy textual swarm injection".into()),
                    correlation_id: Some(correlation_id),
                    reason: None,
                    wake_policy: crate::swarm_event::WakePolicy::NeverWake,
                    created_at,
                    sequence: sequence as u64,
                },
                ts: ts.clone(),
            });
        }
        if legacy_candidates == 0 {
            return Ok(0);
        }

        let count = migrated.len();
        for entry in migrated {
            self.append(&entry)?;
        }
        self.append(&SessionEntry::Migration {
            name: NAME.into(),
            version: VERSION,
            ts: now_ts(),
        })?;
        Ok(count)
    }

    /// Returns whether the session has already incorporated this event. The
    /// live index is rebuilt once at load and updated after durable append,
    /// making replay checks O(1) without rescanning JSONL history.
    pub fn contains_event_id(&self, event_id: &AgentEventId) -> bool {
        self.recorded_event_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(event_id)
    }

    /// Snapshot the live event index for diagnostics and recovery code.
    pub fn recorded_event_ids(&self) -> HashSet<AgentEventId> {
        self.recorded_event_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn replace_recorded_event_ids(&self, entries: &[SessionEntry]) {
        let ids = entries
            .iter()
            .filter_map(|entry| match entry {
                SessionEntry::AgentEvent { event, .. } => Some(event.event_id.clone()),
                _ => None,
            })
            .collect();
        *self
            .recorded_event_ids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = ids;
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Truncate the session log so that only the first `keep` user/assistant
    /// messages remain (other entry kinds such as `SessionStart`, metadata,
    /// tool calls and attachments are preserved up to the same logical
    /// cut-off). Used by `/revert` to keep the chat log in sync with the
    /// shadow git rollback.
    ///
    /// Returns the number of entries that were dropped.
    pub fn truncate_user_assistant(&mut self, keep: usize) -> anyhow::Result<usize> {
        let entries = self.load()?;
        if entries.is_empty() {
            return Ok(0);
        }

        // Close any open writer so we can rewrite the file atomically.
        self.writer.take();

        let mut kept = Vec::with_capacity(entries.len());
        let mut seen = 0usize;
        let mut dropped = 0usize;
        for entry in entries.iter() {
            match entry {
                SessionEntry::User { .. } | SessionEntry::Assistant { .. } => {
                    if seen < keep {
                        kept.push(entry.clone());
                        seen += 1;
                    } else {
                        dropped += 1;
                    }
                }
                _ => {
                    if seen < keep {
                        kept.push(entry.clone());
                    } else {
                        // Drop trailing tool calls / attachments tied to the
                        // truncated messages too.
                        dropped += 1;
                    }
                }
            }
        }

        // Rewrite the file with only the kept entries.
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("jsonl.tmp");
        {
            let f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp)?;
            let mut w = BufWriter::new(f);
            for entry in &kept {
                let line = serde_json::to_string(entry)?;
                writeln!(w, "{}", line)?;
            }
            w.flush()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        self.replace_recorded_event_ids(&kept);
        Ok(dropped)
    }

    pub fn append_metadata(
        &mut self,
        title: Option<&str>,
        preview: Option<&str>,
        mode: Option<&str>,
    ) -> anyhow::Result<()> {
        let title = title
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let preview = preview
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);
        let mode = mode
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned);

        if title.is_none() && preview.is_none() && mode.is_none() {
            return Ok(());
        }

        // The JSONL append first: `append` opens the file and takes the owner
        // lock, and a store that does not own the session must not land its
        // title in the shared index either. The index update used to run before
        // the lock was taken, so a second process wrote its title into
        // index.json and only then failed the append — the picker showed a
        // title the transcript never got (encargo 278).
        self.append(&SessionEntry::SessionMeta {
            title: title.clone(),
            preview: preview.clone(),
            mode: mode.clone(),
            ephemeral: None,
            title_locked: None,
            model: None,
            provider_id: None,
            ts: now_ts(),
        })?;

        // Keep index in sync with title/preview changes.
        if title.is_some() || preview.is_some() {
            let session_id = self
                .path
                .parent()
                .and_then(|dir| dir.file_name())
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let base_dir = self
                .path
                .parent()
                .and_then(|dir| dir.parent())
                .unwrap_or_else(|| Path::new("."));
            let _ = update_session_index_in_dir(
                base_dir,
                session_id,
                None,
                title.as_deref(),
                preview.as_deref(),
                None,
            );
        }
        Ok(())
    }

    /// Record the commit co-author switch for this session.
    pub fn append_coauthor(&mut self, enabled: bool) -> anyhow::Result<()> {
        self.append(&SessionEntry::Coauthor {
            enabled,
            ts: now_ts(),
        })
    }

    /// Record the pair the user left this session on. Written the moment the
    /// model/provider is picked, so reopening the session before its first
    /// turn already knows what it is.
    pub fn append_model_pair(&mut self, provider_id: &str, model: &str) -> anyhow::Result<()> {
        let provider_id = non_empty_owned(Some(provider_id));
        let model = non_empty_owned(Some(model));
        if provider_id.is_none() && model.is_none() {
            return Ok(());
        }

        let session_id = self
            .path
            .parent()
            .and_then(|dir| dir.file_name())
            .and_then(|value| value.to_str())
            .unwrap_or("");
        let base_dir = self
            .path
            .parent()
            .and_then(|dir| dir.parent())
            .unwrap_or_else(|| Path::new("."));
        let _ = update_session_index_pair_in_dir(
            base_dir,
            session_id,
            provider_id.as_deref(),
            model.as_deref(),
        );

        self.append(&SessionEntry::SessionMeta {
            title: None,
            preview: None,
            mode: None,
            ephemeral: None,
            title_locked: None,
            model,
            provider_id,
            ts: now_ts(),
        })
    }

    /// Record how this conversation is held — the pair its turns run on and the
    /// mode they ask in — and write only what is news.
    ///
    /// Returns whether anything was written. The file is append-only and a line
    /// per turn is noise, so a turn that carries the pair and the mode the
    /// conversation already had costs nothing (lote 192).
    pub fn append_prefs(&mut self, prefs: &SessionPrefs) -> anyhow::Result<bool> {
        let current = session_prefs_from_entries(&self.load()?);
        let model = non_empty_owned(prefs.model.as_deref());
        let provider = non_empty_owned(prefs.provider_id.as_deref());
        let mut wrote = false;
        // The pair is one thing: the same model reached through another
        // provider is another pair. A model with nothing said about its
        // provider is rewritten only when the model itself changed — the line
        // would otherwise drop the provider it used to carry.
        let pair_changed = model != current.model
            || (provider.is_some() && provider != current.provider_id);
        if model.is_some() && pair_changed {
            self.append_model_pair(
                provider.as_deref().unwrap_or_default(),
                model.as_deref().unwrap_or_default(),
            )?;
            wrote = true;
        }
        let mode = non_empty_owned(prefs.mode.as_deref());
        if mode.is_some() && mode != current.mode {
            self.append_metadata(None, None, mode.as_deref())?;
            wrote = true;
        }
        Ok(wrote)
    }

    pub fn append_ephemeral_metadata(&mut self, ephemeral: bool) -> anyhow::Result<()> {
        self.append(&SessionEntry::SessionMeta {
            title: None,
            preview: None,
            mode: None,
            ephemeral: Some(ephemeral),
            title_locked: None,
            model: None,
            provider_id: None,
            ts: now_ts(),
        })
    }

    /// Append a locked title set by the user. Once set, `ensure_session_metadata`
    /// will never auto-regenerate the title for this session.
    pub fn append_locked_title(&mut self, title: &str) -> anyhow::Result<()> {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let title = Some(trimmed.to_owned());

        // Keep index in sync.
        let session_id = self
            .path
            .parent()
            .and_then(|dir| dir.file_name())
            .and_then(|value| value.to_str())
            .unwrap_or("");
        let base_dir = self
            .path
            .parent()
            .and_then(|dir| dir.parent())
            .unwrap_or_else(|| Path::new("."));
        let _ =
            update_session_index_in_dir(base_dir, session_id, None, title.as_deref(), None, None);

        self.append(&SessionEntry::SessionMeta {
            title,
            preview: None,
            mode: None,
            ephemeral: None,
            title_locked: Some(true),
            model: None,
            provider_id: None,
            ts: now_ts(),
        })
    }

    /// Cut the conversation at `anchor` — the 1-based line of the entry the
    /// person aimed at — and write nothing else.
    ///
    /// The marker is the cut: [`apply_rewinds`] is what every reader rebuilds
    /// the conversation with, so this one line is enough for the screen, the
    /// next turn of the model and a session reopened tomorrow.
    pub fn append_rewind(&mut self, anchor: u64) -> anyhow::Result<()> {
        self.append(&SessionEntry::Rewind {
            anchor,
            ts: now_ts(),
        })
    }
}

/// Mark a session on disk as cut at `anchor`; see [`SessionStore::append_rewind`].
pub fn mark_rewind_in_dir(base_dir: &Path, session_id: &str, anchor: u64) -> anyhow::Result<()> {
    SessionStore::new_in_dir(base_dir, session_id)?.append_rewind(anchor)
}

struct LegacySwarmInjection {
    sender: String,
    kind: crate::swarm_event::AgentEventKind,
    body: String,
}

fn parse_legacy_swarm_injection(content: &str) -> Option<LegacySwarmInjection> {
    let content = content.trim_start();
    let (header, body) = content.split_once('\n').unwrap_or((content, ""));
    let completion_sender = ["[Injected] [subagent ", "[Injected] [swarm member "]
        .into_iter()
        .find_map(|prefix| {
            header
                .strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(" completed]"))
        });
    if let Some(sender) = completion_sender {
        let kind = if body.trim_start().starts_with("sub_agent error:") {
            crate::swarm_event::AgentEventKind::Failure
        } else {
            crate::swarm_event::AgentEventKind::Completion
        };
        return Some(LegacySwarmInjection {
            sender: sender.trim().to_string(),
            kind,
            body: body.to_string(),
        });
    }

    let route = header
        .strip_prefix("[Injected] [swarm_message: ")?
        .strip_suffix(']')?;
    let sender = route
        .split_once('→')
        .or_else(|| route.split_once("->"))?
        .0
        .trim();
    Some(LegacySwarmInjection {
        sender: sender.to_string(),
        kind: crate::swarm_event::AgentEventKind::Message,
        body: body.to_string(),
    })
}

// =============================================================================
// Session index — ~/.blazer/sessions/index.json
// =============================================================================

/// One record in the session index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionIndexEntry {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
    pub project_dir: Option<String>,
    #[serde(default)]
    pub agent_slug: Option<String>,
    #[serde(default)]
    pub parent_session_id: Option<String>,
    /// Model and provider the session was last left on, mirrored from the
    /// JSONL so the picker can show the pair without opening the transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    /// Which surface owns this session when it did not start in the TUI:
    /// `cli` for `blazer run`, `mcp` for an agent started through the MCP.
    /// `None` is an ordinary TUI session: old index files parse untouched and
    /// the picker shows no badge for them.
    #[serde(default)]
    pub origin: Option<String>,
    pub created_at: String,
    pub last_updated: String,
}

/// The origin `blazer mcp` files its agents under (`agent_start`).
///
/// Those agents are the person's tools, not their conversations: they are
/// throwaway (07-12), they are never offered for remote control, they are not
/// in the web, and they are read where they belong, with the MCP's own
/// `agent_list` and `agent_read`.
pub const MCP_ORIGIN: &str = "mcp";

/// Whether the entry is an agent the MCP started, rather than a conversation
/// of the person's own.
pub fn is_mcp_agent_session(entry: &SessionIndexEntry) -> bool {
    entry.origin.as_deref() == Some(MCP_ORIGIN)
}

/// Model/provider pair a session was left on. Both halves are optional: an
/// old session has neither, and a caller may know only one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionModelPair {
    pub model: Option<String>,
    pub provider_id: Option<String>,
}

impl SessionModelPair {
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.provider_id.is_none()
    }
}

fn non_empty_owned(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

/// The pair the session's own metadata records. Each field takes its last
/// non-empty value: a title or mode line written after the pair carries
/// neither and must not erase it.
///
/// Only `SessionMeta` lines: this is what `/model` (and the first turn, see
/// `AgentBuilder`) writes, as opposed to what an answer happens to say.
pub fn session_meta_pair_from_entries(entries: &[SessionEntry]) -> SessionModelPair {
    // Both halves from the SAME line. Taking each field's last non-empty value
    // let a `/model` line that carried only the model keep a provider from a
    // line written before it, and the pair nobody chose is the pair that got
    // used. A line that names neither (a title, a mode) still erases nothing.
    let mut pair = SessionModelPair::default();
    for entry in entries {
        if let SessionEntry::SessionMeta {
            model,
            provider_id,
            ..
        } = entry
        {
            let model = non_empty_owned(model.as_deref());
            let provider_id = non_empty_owned(provider_id.as_deref());
            if model.is_some() || provider_id.is_some() {
                // Both halves, or the half that was said and nothing for the
                // other: a line that names only a model has not inherited the
                // provider of the model it replaced.
                pair.model = model;
                pair.provider_id = provider_id;
            }
        }
    }
    pair
}

/// Replay an append-only transcript into the session's current pair.
///
/// The metadata wins (`/model` is a decision). What it does not say is filled
/// from the **last answer**, newest first, one half at a time: a session made
/// before the pair was written to `session_meta` still says in every row which
/// model wrote it, and reopening it on the installation default instead
/// (03-12: two ChatGPT sessions came back on inkling-2-mini) is the one answer
/// that is certainly wrong.
pub fn session_model_pair_from_entries(entries: &[SessionEntry]) -> SessionModelPair {
    let mut pair = session_meta_pair_from_entries(entries);
    if pair.model.is_some() && pair.provider_id.is_some() {
        return repaired_pair(entries, pair);
    }
    // The newest answer that names BOTH halves completes the pair whole: a
    // model from one row and a provider from another is a pair nobody ran.
    for entry in entries.iter().rev() {
        let SessionEntry::Assistant {
            model, provider, ..
        } = entry
        else {
            continue;
        };
        let (Some(model), Some(provider)) = (
            non_empty_owned(model.as_deref()),
            non_empty_owned(provider.as_deref()),
        ) else {
            continue;
        };
        if pair.model.is_none() {
            pair.model = Some(model);
        }
        if pair.provider_id.is_none() {
            pair.provider_id = Some(provider);
        }
        if pair.model.is_some() && pair.provider_id.is_some() {
            break;
        }
    }
    // Only an incomplete pair is left to fill half by half, and only from an
    // answer that carried that half.
    if pair.model.is_none() || pair.provider_id.is_none() {
        for entry in entries.iter().rev() {
            let SessionEntry::Assistant { model, provider, .. } = entry else {
                continue;
            };
            if pair.model.is_none() {
                pair.model = non_empty_owned(model.as_deref());
            }
            if pair.provider_id.is_none() {
                pair.provider_id = non_empty_owned(provider.as_deref());
            }
            if pair.model.is_some() && pair.provider_id.is_some() {
                break;
            }
        }
    }
    repaired_pair(entries, pair)
}

/// The provider that answers to ANY model name, so a pair naming it says
/// nothing about who ran.
///
/// llama-server accepts whatever name a request carries, which is why the pair
/// (`gpt-6.2-sol`, `local`) was accepted and answered by Inkling (03-12). The id
/// is the one this installation gives that kind of provider; a transcript that
/// names another one keeps what it says.
pub const MODEL_AGNOSTIC_PROVIDER_ID: &str = "local";

/// The other names this installation has given the provider above.
///
/// The box this repository was born on used to write its own name here, and a
/// transcript, a `client.toml` or a `providers.json` from before lote 96 still
/// says it. Those are the person's files and nobody is rewriting them, so the
/// name keeps meaning what it meant: the provider that answers to any model,
/// and therefore a pair naming it says nothing about who ran.
pub const LEGACY_PROVIDER_IDS: &[&str] = &["aura"]; // blazer-lint: private-name: an old id

/// Whether `provider_id` is a name the model-agnostic provider answers to —
/// today's, or one an older installation wrote.
pub fn is_model_agnostic_provider(provider_id: &str) -> bool {
    provider_id == MODEL_AGNOSTIC_PROVIDER_ID
        || LEGACY_PROVIDER_IDS.contains(&provider_id.trim())
}

/// Repair a pair whose provider provably did not run that model.
///
/// The row of an answer carries both halves of the pair that PRODUCED it, so a
/// transcript that says `(gpt-6.2-sol, chatgpt)` somewhere says who really ran
/// it — and that is worth more than the pair a broken writer left in the
/// metadata. Only the model-agnostic provider — `local`, under the name this
/// installation gives it and the one it used to write
/// (`is_model_agnostic_provider`) — is treated as broken, and only when the
/// transcript names another provider for the same model: anything else keeps
/// what was recorded, because a pair nobody can check is still the pair that
/// was chosen.
fn repaired_pair(entries: &[SessionEntry], mut pair: SessionModelPair) -> SessionModelPair {
    let Some(model) = pair.model.clone() else {
        return pair;
    };
    if !pair
        .provider_id
        .as_deref()
        .is_some_and(is_model_agnostic_provider)
    {
        return pair;
    }
    let repaired = entries.iter().rev().find_map(|entry| {
        let SessionEntry::Assistant {
            model: row_model,
            provider,
            ..
        } = entry
        else {
            return None;
        };
        if non_empty_owned(row_model.as_deref()).as_deref() != Some(model.as_str()) {
            return None;
        }
        non_empty_owned(provider.as_deref())
            .filter(|provider| !is_model_agnostic_provider(provider))
    });
    if let Some(provider) = repaired {
        pair.provider_id = Some(provider);
    }
    pair
}

/// How a conversation is held: the pair its next turn goes with and the
/// permission mode its turns ask in.
///
/// Both used to live on one browser — the pair in its `localStorage`, the mode
/// in memory — so the same conversation opened on a phone came up with another
/// model and another mode. They belong to the conversation, and the
/// conversation is the transcript: this is what the server reads and writes
/// (lote 192).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// What a transcript says about [`SessionPrefs`]. The pair comes from
/// [`session_model_pair_from_entries`] — the person's own pick first, the last
/// answer that named both halves when they never picked — and the mode from the
/// last metadata line that named one, so a later title or preview line erases
/// neither.
pub fn session_prefs_from_entries(entries: &[SessionEntry]) -> SessionPrefs {
    let pair = session_model_pair_from_entries(entries);
    let mode = entries.iter().rev().find_map(|entry| match entry {
        SessionEntry::SessionMeta { mode, .. } => non_empty_owned(mode.as_deref()),
        _ => None,
    });
    SessionPrefs {
        provider_id: pair.provider_id,
        model: pair.model,
        mode,
    }
}

/// Read how a session is held. A missing or unsafe session yields the empty
/// prefs, the same way an old transcript does.
pub fn load_session_prefs_in_dir(base_dir: &Path, session_id: &str) -> SessionPrefs {
    if !is_safe_session_id(session_id) {
        return SessionPrefs::default();
    }
    let path = session_file_path(base_dir, session_id);
    load_entries_from_path(&path)
        .map(|entries| session_prefs_from_entries(&entries))
        .unwrap_or_default()
}

/// Read the pair a session was left on. A missing or unsafe session yields the
/// empty pair, the same way an old transcript does.
pub fn load_session_model_pair_in_dir(base_dir: &Path, session_id: &str) -> SessionModelPair {
    if !is_safe_session_id(session_id) {
        return SessionModelPair::default();
    }
    let path = session_file_path(base_dir, session_id);
    load_entries_from_path(&path)
        .map(|entries| session_model_pair_from_entries(&entries))
        .unwrap_or_default()
}

/// The commit co-author switch this session was left on. `None` when it never
/// said — an old transcript, or one that never touched the switch — so the
/// caller can tell "no opinion" from "off".
pub fn load_session_coauthor_in_dir(base_dir: &Path, session_id: &str) -> Option<bool> {
    if !is_safe_session_id(session_id) {
        return None;
    }
    let path = session_file_path(base_dir, session_id);
    let entries = load_entries_from_path(&path).ok()?;
    entries.iter().rev().find_map(|entry| match entry {
        SessionEntry::Coauthor { enabled, .. } => Some(*enabled),
        _ => None,
    })
}

/// Mirror the pair into the index. Separate from `update_session_index_in_dir`
/// so a pair write never has to restate title/preview (and cannot clobber a
/// value another writer just set).
pub fn update_session_index_pair_in_dir(
    base_dir: impl AsRef<Path>,
    session_id: &str,
    provider_id: Option<&str>,
    model: Option<&str>,
) -> anyhow::Result<()> {
    let provider_id = non_empty_owned(provider_id);
    let model = non_empty_owned(model);
    if provider_id.is_none() && model.is_none() {
        return Ok(());
    }

    let base_dir = base_dir.as_ref();
    let index_path = base_dir.join("index.json");

    with_index_lock(base_dir, || {
        let mut entries = read_index_for_write(&index_path)?;
        let ts = now_ts();

        if let Some(existing) = entries.iter_mut().find(|entry| entry.id == session_id) {
            existing.last_updated = ts;
            if provider_id.is_some() {
                existing.provider_id = provider_id.clone();
            }
            if model.is_some() {
                existing.model = model.clone();
            }
        } else {
            entries.push(SessionIndexEntry {
                id: session_id.to_string(),
                title: None,
                preview: None,
                project_dir: None,
                agent_slug: None,
                parent_session_id: None,
                model,
                provider_id,
                origin: None,
                created_at: ts.clone(),
                last_updated: ts,
            });
        }

        write_index_atomic(&index_path, &entries)
    })
}

/// Append or update the local session index.
/// Index is at `~/.blazer/sessions/index.json`.
pub fn update_session_index(session_id: &str, project_dir: Option<&str>) -> anyhow::Result<()> {
    let sessions_dir =
        blazer_sessions_dir_for_project(Path::new(project_dir.as_deref().unwrap_or(".")));
    update_session_index_in_dir(sessions_dir, session_id, project_dir, None, None, None)
}

/// Serialize the session index and write it atomically (temp file + rename), so a
/// crash or a full disk mid-write can never leave a truncated `index.json` — which
/// would lose the listing of *every* session. The per-session `.jsonl` logs use the
/// same tmp+rename discipline (see `Session::rewrite_all`).
fn write_index_atomic(index_path: &Path, entries: &[SessionIndexEntry]) -> anyhow::Result<()> {
    let json = serde_json::to_string_pretty(entries)?;
    // Unique per writer: a fixed name let two processes write the same tmp file
    // and rename an interleaved result into place.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = index_path.with_file_name(format!(
        "index.json.{}.{nanos}.tmp",
        std::process::id()
    ));
    if let Err(error) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, index_path))
    {
        let _ = std::fs::remove_file(&tmp);
        return Err(error.into());
    }
    Ok(())
}

/// Read the index for a WRITER. A missing file is an empty index; a file that
/// exists but does not parse is an error, and the writer must leave it alone.
/// Treating it as empty (what the readers do) would make the next write erase
/// every other session from the index.
fn read_index_for_write(index_path: &Path) -> anyhow::Result<Vec<SessionIndexEntry>> {
    if !index_path.exists() {
        return Ok(Vec::new());
    }
    let data = std::fs::read_to_string(index_path)
        .map_err(|e| anyhow::anyhow!("reading {}: {e}", index_path.display()))?;
    serde_json::from_str(&data).map_err(|e| {
        anyhow::anyhow!(
            "{} does not parse, left untouched: {e}",
            index_path.display()
        )
    })
}

/// Run one read-modify-write of the index while holding an exclusive lock on a
/// sidecar file. Several TUI processes share one `index.json`; without the lock
/// two of them read the same version and the later write drops the other's entry.
fn with_index_lock<T>(
    base_dir: &Path,
    body: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    std::fs::create_dir_all(base_dir)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(base_dir.join("index.json.lock"))?;
    lock.lock()?;
    let result = body();
    let _ = lock.unlock();
    result
}

/// Delete one session: its directory and its index entry.
///
/// Both halves matter and neither is enough alone. Removing only the directory
/// leaves a ghost in the picker that fails to load; removing only the index
/// entry hides a session that still occupies disk and reappears the moment the
/// index is rebuilt. Returns whether anything was actually removed, so a caller
/// can tell "deleted" from "was not there" instead of reporting success either
/// way.
///
/// The id is validated before it is joined onto a path: it reaches here from a
/// picker whose entries come off disk, and `../..` must never let a delete walk
/// out of the sessions directory.
pub fn delete_session_in_dir(base_dir: impl AsRef<Path>, session_id: &str) -> anyhow::Result<bool> {
    if !is_safe_session_id(session_id) {
        anyhow::bail!("unsafe session id: {session_id}");
    }
    let base_dir = base_dir.as_ref();
    let dir = session_dir(base_dir, session_id);

    let mut removed = false;
    if dir.exists() {
        std::fs::remove_dir_all(&dir)
            .map_err(|e| anyhow::anyhow!("removing session dir {}: {e}", dir.display()))?;
        removed = true;
    }

    let index_path = base_dir.join("index.json");
    if index_path.exists() {
        let index_removed = with_index_lock(base_dir, || {
            let mut entries = read_index_for_write(&index_path)?;
            let before = entries.len();
            entries.retain(|entry| entry.id != session_id);
            if entries.len() == before {
                return Ok(false);
            }
            write_index_atomic(&index_path, &entries)?;
            Ok(true)
        })?;
        removed |= index_removed;
    }

    // A deleted conversation is not a coordinator this process has to keep a
    // place for: its swarm entry goes with it, unless a member is still alive.
    crate::swarm_registry::forget_session(session_id);

    Ok(removed)
}

pub fn update_session_index_in_dir(
    base_dir: impl AsRef<Path>,
    session_id: &str,
    project_dir: Option<&str>,
    title: Option<&str>,
    preview: Option<&str>,
    agent_slug: Option<&str>,
) -> anyhow::Result<()> {
    // `project_dir` in the index is ALWAYS a bare project slug ("film-making"),
    // never a filesystem path — that's how the sidebar groups sessions. But the
    // ephemeral→permanent promotion path passes the session's own workspace
    // PATH here for an unrelated purpose; once updates started applying
    // project_dir (the 2026-07-01 fix so newly-created-in-project sessions
    // stick), that path-write began CLOBBERING a real slug on the next update,
    // silently ejecting the session into "Recientes" (live 2026-07-13). Drop
    // anything that isn't slug-shaped: a path becomes None, so it can neither
    // poison a fresh entry nor overwrite a good slug (the `is_some()` guard
    // below then preserves the existing value).
    let project_dir = project_dir.filter(|&s| is_safe_session_id(s));

    let base_dir = base_dir.as_ref();
    let index_path = base_dir.join("index.json");

    with_index_lock(base_dir, || {
        let mut entries = read_index_for_write(&index_path)?;

        let ts = now_ts();
        let title = title.map(|s| s.to_string());
        let preview = preview.map(|s| s.to_string());

        if let Some(existing) = entries.iter_mut().find(|e| e.id == session_id) {
            existing.last_updated = ts;
            if title.is_some() {
                existing.title = title;
            }
            if preview.is_some() {
                existing.preview = preview;
            }
            if project_dir.is_some() {
                existing.project_dir = project_dir.map(|s| s.to_string());
            }
            if agent_slug.is_some() {
                existing.agent_slug = agent_slug.map(|s| s.to_string());
            }
        } else {
            entries.push(SessionIndexEntry {
                id: session_id.to_string(),
                title,
                preview,
                project_dir: project_dir.map(|s| s.to_string()),
                agent_slug: agent_slug.map(|s| s.to_string()),
                parent_session_id: None,
                model: None,
                provider_id: None,
                origin: None,
                created_at: ts.clone(),
                last_updated: ts,
            });
        }

        write_index_atomic(&index_path, &entries)
    })
}

/// Mark one session as belonging to a headless surface (`cli` or `mcp`).
///
/// A dedicated writer rather than another parameter on
/// `update_session_index_in_dir`: that function is called from a dozen places
/// that know nothing about origins, and widening it would force every one of
/// them to carry a `None` for a value only the agent host sets.
pub fn set_session_origin_in_dir(
    base_dir: impl AsRef<Path>,
    session_id: &str,
    origin: &str,
) -> anyhow::Result<()> {
    let base_dir = base_dir.as_ref();
    let index_path = base_dir.join("index.json");
    with_index_lock(base_dir, || {
        let mut entries = read_index_for_write(&index_path)?;
        let ts = now_ts();
        if let Some(existing) = entries.iter_mut().find(|e| e.id == session_id) {
            existing.origin = Some(origin.to_string());
            existing.last_updated = ts;
        } else {
            entries.push(SessionIndexEntry {
                id: session_id.to_string(),
                title: None,
                preview: None,
                project_dir: None,
                agent_slug: None,
                parent_session_id: None,
                model: None,
                provider_id: None,
                origin: Some(origin.to_string()),
                created_at: ts.clone(),
                last_updated: ts,
            });
        }
        write_index_atomic(&index_path, &entries)
    })
}

/// Remove a session from the index (call on deletion).
pub fn remove_from_session_index_in_dir(
    base_dir: impl AsRef<Path>,
    session_id: &str,
) -> anyhow::Result<()> {
    let base_dir = base_dir.as_ref();
    let index_path = base_dir.join("index.json");
    if !index_path.exists() {
        return Ok(());
    }
    with_index_lock(base_dir, || {
        let mut entries = read_index_for_write(&index_path)?;
        let before = entries.len();
        entries.retain(|e| e.id != session_id);
        if entries.len() != before {
            write_index_atomic(&index_path, &entries)?;
        }
        Ok(())
    })
}

/// Load the session index for the current working directory.
/// Returns empty vec if index doesn't exist yet.
/// Prefer `load_session_index_in_dir` with an explicit path for non-CWD contexts.
pub fn load_session_index() -> anyhow::Result<Vec<SessionIndexEntry>> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    load_session_index_in_dir(blazer_sessions_dir_for_project(&cwd))
}

pub fn load_session_index_in_dir(
    base_dir: impl AsRef<Path>,
) -> anyhow::Result<Vec<SessionIndexEntry>> {
    let index_path = base_dir.as_ref().join("index.json");
    if !index_path.exists() {
        return Ok(Vec::new());
    }
    let data = std::fs::read_to_string(&index_path)?;
    Ok(serde_json::from_str(&data).unwrap_or_default())
}

/// Walk the parent_session_id chain from `leaf_id` back to the root.
/// Returns entries in **oldest → newest** order (the root session first).
/// Stops when parent is `None`, the id is not in the index, or a cycle is
/// detected (the same id appears twice).
pub fn session_chain_in_dir(
    base_dir: impl AsRef<Path>,
    leaf_id: &str,
) -> anyhow::Result<Vec<SessionIndexEntry>> {
    let index = load_session_index_in_dir(&base_dir)?;
    let by_id: std::collections::HashMap<String, &SessionIndexEntry> =
        index.iter().map(|e| (e.id.clone(), e)).collect();

    let mut chain = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut current_id = Some(leaf_id.to_string());

    while let Some(id) = current_id {
        if !seen.insert(id.clone()) {
            break; // cycle
        }
        match by_id.get(&id) {
            Some(entry) => {
                current_id = entry.parent_session_id.clone();
                chain.push((*entry).clone());
            }
            None => break, // missing parent — stop
        }
    }

    chain.reverse(); // oldest → newest
    Ok(chain)
}

/// Concatenate session entries from multiple sheets (oldest → newest),
/// inserting a compact-divider boundary marker between each sheet.
pub fn chain_transcript(sheets: &[Vec<SessionEntry>]) -> Vec<SessionEntry> {
    let mut result = Vec::new();
    for (i, sheet) in sheets.iter().enumerate() {
        if i > 0 {
            result.push(SessionEntry::User {
                content: "--- compactado ---".into(),
                ts: now_ts(),
                kind: None,
            });
        }
        result.extend(sheet.iter().cloned());
    }
    result
}

/// One-shot repair for sessions whose auto-generated title never reached the
/// index (the broken-apply era, pre 2026-07-02): the .jsonl carries a real
/// `SessionMeta` title, but the index entry still shows a default/empty one —
/// and `session_has_generated_meta()` makes the auto-namer skip those sessions
/// forever, so they can never heal on their own. Adopts the newest sanitizable
/// jsonl title (and preview, if the index has none) into every index entry
/// lacking a real title. Returns the number of repaired entries. Cheap when
/// healthy (only default-titled entries read their jsonl).
pub fn reconcile_index_titles_from_meta(base_dir: impl AsRef<Path>) -> anyhow::Result<usize> {
    let base_dir = base_dir.as_ref();
    let index_path = base_dir.join("index.json");
    if !index_path.exists() {
        return Ok(0);
    }
    with_index_lock(base_dir, || {
        let mut entries = read_index_for_write(&index_path)?;
        let mut repaired = 0usize;
        for entry in entries.iter_mut() {
            let has_real_title = entry
                .title
                .as_deref()
                .and_then(sanitize_session_title)
                .is_some();
            if has_real_title {
                continue;
            }
            let path = session_file_path(base_dir, &entry.id);
            if !path.exists() {
                continue;
            }
            let Ok(jsonl_entries) = load_entries_from_path(&path) else {
                continue;
            };
            let mut title = None;
            let mut preview = None;
            for e in &jsonl_entries {
                if let SessionEntry::SessionMeta {
                    title: t,
                    preview: p,
                    ..
                } = e
                {
                    if let Some(t) = t.as_deref().and_then(sanitize_session_title) {
                        title = Some(t);
                    }
                    if let Some(p) = p.as_deref().and_then(sanitize_session_preview) {
                        preview = Some(p);
                    }
                }
            }
            if let Some(title) = title {
                entry.title = Some(title);
                if entry.preview.is_none() {
                    entry.preview = preview;
                }
                repaired += 1;
            }
        }
        if repaired > 0 {
            write_index_atomic(&index_path, &entries)?;
        }
        Ok(repaired)
    })
}

/// Returns sessions for the given project directory (exact match).
pub fn sessions_for_project(project_dir: &str) -> anyhow::Result<Vec<SessionIndexEntry>> {
    Ok(load_session_index()?
        .into_iter()
        .filter(|e| e.project_dir.as_deref() == Some(project_dir))
        .collect())
}

// =============================================================================
// Session retention / pruning
// =============================================================================

#[derive(Debug, Clone)]
pub struct SessionRetentionPolicy {
    /// Delete sessions older than this many days (0 = no limit).
    pub retention_days: u32,
    /// Keep only the N most-recently-updated sessions (0 = no limit).
    pub max_count: u32,
    /// Delete oldest sessions once the combined size exceeds this MiB (0 = no limit).
    pub max_total_mb: u32,
}

/// Returns the total size in bytes of a directory tree (best-effort).
fn dir_size(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(path) else {
        return 0;
    };
    rd.flatten()
        .map(|e| {
            let meta = e.metadata().ok();
            if meta.as_ref().map_or(false, |m| m.is_dir()) {
                dir_size(&e.path())
            } else {
                meta.map_or(0, |m| m.len())
            }
        })
        .sum()
}

/// Prune sessions according to policy. Returns the number of sessions deleted.
/// This is an async fn because deleting worktree directories can be large;
/// `worktrees_dir` is the server's `data/worktrees` root (optional).
pub async fn prune_sessions(
    sessions_dir: &Path,
    worktrees_dir: Option<&Path>,
    policy: &SessionRetentionPolicy,
) -> anyhow::Result<usize> {
    if policy.retention_days == 0 && policy.max_count == 0 && policy.max_total_mb == 0 {
        return Ok(0);
    }

    let mut entries = load_session_index_in_dir(sessions_dir)?;
    if entries.is_empty() {
        return Ok(0);
    }

    // Always work newest-first.
    entries.sort_by(|a, b| b.last_updated.cmp(&a.last_updated));

    let mut to_delete: std::collections::HashSet<String> = std::collections::HashSet::new();
    let now = Utc::now();

    // 1. Age-based retention.
    if policy.retention_days > 0 {
        let cutoff = now - chrono::Duration::days(policy.retention_days as i64);
        for entry in &entries {
            if let Ok(dt) = DateTime::parse_from_rfc3339(&entry.last_updated) {
                if dt.with_timezone(&Utc) < cutoff {
                    to_delete.insert(entry.id.clone());
                }
            }
        }
    }

    // 2. Count-based FIFO.
    if policy.max_count > 0 {
        for entry in entries.iter().skip(policy.max_count as usize) {
            to_delete.insert(entry.id.clone());
        }
    }

    // 3. Size-based (skip already-condemned sessions).
    if policy.max_total_mb > 0 {
        let max_bytes = (policy.max_total_mb as u64) * 1024 * 1024;
        let mut total: u64 = 0;
        for entry in &entries {
            if to_delete.contains(&entry.id) {
                continue;
            }
            let session_dir_bytes = dir_size(&session_dir(sessions_dir, &entry.id));
            let wt_bytes = worktrees_dir
                .map(|d| dir_size(&d.join("sessions").join(&entry.id)))
                .unwrap_or(0);
            let session_bytes = session_dir_bytes + wt_bytes;

            if total + session_bytes > max_bytes {
                to_delete.insert(entry.id.clone());
            } else {
                total += session_bytes;
            }
        }
    }

    let count = to_delete.len();
    for id in &to_delete {
        // Delete the entire session directory (contains jsonl + assets + memory)
        let sdir = session_dir(sessions_dir, id);
        if sdir.exists() {
            let _ = tokio::fs::remove_dir_all(&sdir).await;
        }
        // Also clean up any leftover separate worktree (legacy path, in case it exists)
        if let Some(wdir) = worktrees_dir {
            let wt = wdir.join("sessions").join(id);
            if wt.exists() {
                let _ = tokio::fs::remove_dir_all(wt).await;
            }
        }
        let _ = remove_from_session_index_in_dir(sessions_dir, id);
        // Drop the persistent tool-output log for the pruned session.
        let _ = crate::tool_output_log::cleanup_session(id);
    }

    Ok(count)
}

pub fn load_protocol_sessions(base_dir: &Path) -> Result<Vec<ProtocolSession>> {
    if !base_dir.exists() {
        return Ok(Vec::new());
    }

    let mut sessions = Vec::new();
    for entry in std::fs::read_dir(base_dir)? {
        let entry = entry?;
        let path = entry.path();
        // New layout: each session is a subdirectory containing conversation.jsonl
        if !path.is_dir() {
            continue;
        }
        let Some(session_id) = path.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        // Skip non-UUID-looking names (e.g. stray dirs)
        if session_id == "index.json" {
            continue;
        }
        let jsonl = session_file_path(base_dir, session_id);
        if !jsonl.exists() {
            continue;
        }
        if let Some((session, _messages)) = load_protocol_session(base_dir, session_id)? {
            if session.ephemeral {
                continue;
            }
            sessions.push(session);
        }
    }

    sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    Ok(sessions)
}

pub fn load_protocol_session(
    base_dir: &Path,
    session_id: &str,
) -> Result<Option<(ProtocolSession, Vec<ProtocolChatMessage>)>> {
    Ok(load_protocol_session_with_lines(base_dir, session_id)?
        .map(|(session, messages)| {
            (
                session,
                messages.into_iter().map(|(message, _)| message).collect(),
            )
        }))
}

/// The same conversation, each message with the 1-based line of the entry it
/// came from.
///
/// That line is what a `/rewind` needs: the screen and the file do not hold the
/// same things — one message of the screen can come from several entries, and
/// two messages that say the same words are still two different lines — so the
/// picker carries the line of the message it shows instead of guessing which
/// entry a text belongs to.
pub fn load_protocol_session_with_lines(
    base_dir: &Path,
    session_id: &str,
) -> Result<Option<(ProtocolSession, Vec<(ProtocolChatMessage, u64)>)>> {
    // Root guard against path traversal from client-supplied ids (WS LoadSession,
    // HTTP path params). An unsafe id is simply "not found".
    if !is_safe_session_id(session_id) {
        return Ok(None);
    }
    let path = session_file_path(base_dir, session_id);
    if !path.exists() {
        return Ok(None);
    }

    let lines = load_entries_with_lines_from_path(&path)?;
    let (session, messages) = protocol_session_from_lines(session_id, lines);
    Ok(Some((session, messages)))
}

/// Returns true if the JSONL already contains a `SessionMeta` entry with a non-empty title.
/// Used to skip redundant AI title generation for sessions that already have one.
pub fn session_has_generated_meta(base_dir: &Path, session_id: &str) -> bool {
    let path = session_file_path(base_dir, session_id);
    if !path.exists() {
        return false;
    }
    load_entries_from_path(&path).ok().is_some_and(|entries| {
        entries.iter().any(|entry| {
            matches!(
                entry,
                SessionEntry::SessionMeta { title: Some(t), .. }
                    if sanitize_session_title(t).is_some()
            )
        })
    })
}

/// Returns true if the JSONL contains a `SessionMeta` entry with `title_locked: true`.
/// Locked titles (set by the user via /rename) are never auto-regenerated.
pub fn session_has_locked_title(base_dir: &Path, session_id: &str) -> bool {
    let path = session_file_path(base_dir, session_id);
    if !path.exists() {
        return false;
    }
    load_entries_from_path(&path).ok().is_some_and(|entries| {
        entries.iter().any(|entry| {
            matches!(
                entry,
                SessionEntry::SessionMeta {
                    title_locked: Some(true),
                    ..
                }
            )
        })
    })
}

pub fn session_metadata_refresh_due(base_dir: &Path, session_id: &str) -> bool {
    let path = session_file_path(base_dir, session_id);
    if !path.exists() {
        return false;
    }
    load_entries_from_path(&path)
        .ok()
        .is_some_and(|entries| session_metadata_refresh_due_for_entries(&entries))
}

pub fn session_metadata_refresh_due_for_entries(entries: &[SessionEntry]) -> bool {
    let mut message_count = 0usize;
    let mut last_valid_meta_message_count: Option<usize> = None;
    let mut has_valid_title = false;
    let mut has_valid_preview = false;

    for entry in entries {
        match entry {
            SessionEntry::User { .. } | SessionEntry::Assistant { .. } => {
                message_count += 1;
            }
            SessionEntry::SessionMeta { title, preview, .. } => {
                let valid_title = title.as_deref().and_then(sanitize_session_title).is_some();
                let valid_preview = preview
                    .as_deref()
                    .and_then(sanitize_session_preview)
                    .is_some();
                if valid_title || valid_preview {
                    last_valid_meta_message_count = Some(message_count);
                }
                has_valid_title |= valid_title;
                has_valid_preview |= valid_preview;
            }
            _ => {}
        }
    }

    session_metadata_refresh_due_for_counts(
        message_count,
        last_valid_meta_message_count,
        has_valid_title,
        has_valid_preview,
    )
}

pub fn session_metadata_refresh_due_for_counts(
    message_count: usize,
    last_valid_meta_message_count: Option<usize>,
    has_valid_title: bool,
    has_valid_preview: bool,
) -> bool {
    if message_count < 2 {
        return false;
    }
    if !has_valid_title || !has_valid_preview {
        return true;
    }
    last_valid_meta_message_count.is_some_and(|last| {
        message_count.saturating_sub(last) >= SESSION_METADATA_REFRESH_EVERY_MESSAGES
    })
}

// =============================================================================
// Project root detection — walks up from `from` looking for .blazer/config.toml
// or .git/ as fallback. Used for Ring 3 config and session metadata.
// =============================================================================

/// Walk up the directory tree from `from` to find the project root.
///
/// A directory is considered a project root if it contains:
///   1. `.blazer/config.toml`  — explicit Blazer project marker (preferred)
///   2. `.git/`                — git repo root (fallback)
///
/// Returns `None` if neither is found (e.g. in a temp dir or home).
pub fn find_project_root(from: Option<&Path>) -> Option<PathBuf> {
    let start = from?;
    for ancestor in start.ancestors() {
        if ancestor.join(".blazer").join("config.toml").exists() {
            return Some(ancestor.to_path_buf());
        }
        if ancestor.join(".git").exists() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

// =============================================================================
// Helpers
// =============================================================================

/// Generates a sanitized workspace ID string from a path.
/// E.g. `/home/user/my_app` -> `home-user-my_app`
pub fn workspace_id_from_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    let slug: String = s
        .chars()
        .map(|c| match c {
            'A'..='Z' => c.to_ascii_lowercase(),
            'a'..='z' | '0'..='9' => c,
            _ => '-',
        })
        .collect();
    // Reduce multiple dashes
    slug.split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// `~/.blazer/` root. `BLAZER_HOME` overrides the location entirely (tests and
/// side-by-side isolated installs); when unset it is `<home>/.blazer`.
///
/// A build under test never returns the real `~/.blazer`: it gets a temp
/// directory of its own, because the suite used to leave sub-agent files,
/// session folders and the odd `client.toml` in the real one (15-11, 01-12).
/// A test that wants a directory it controls still points `BLAZER_HOME` at
/// one, which wins over the barrier. See
/// [`blazer_common::machine_guard`].
pub fn blazer_dir() -> PathBuf {
    blazer_common::machine_guard::blazer_dir()
}

/// The session a sub-agent was launched from, read from
/// `<blazer_dir>/sessions/subagent/<id>/agent.json`. `None` when the sidecar is
/// missing, unreadable or names no parent: the caller must then treat the
/// sub-agent as parentless, never guess one.
pub fn subagent_parent_on_disk(id: &str) -> Option<String> {
    subagent_parent_in(&blazer_dir().join("sessions").join("subagent"), id)
}

/// [`subagent_parent_on_disk`] over an explicit `sessions/subagent` directory.
pub fn subagent_parent_in(subagent_dir: &std::path::Path, id: &str) -> Option<String> {
    if id.is_empty() || id.contains(['/', '\\', '.']) {
        return None;
    }
    let raw = std::fs::read_to_string(subagent_dir.join(id).join("agent.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value
        .pointer("/launch/parent_session_id")
        .or_else(|| value.get("parent_session_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// `~/.blazer/workspaces/`
pub fn blazer_workspaces_dir() -> PathBuf {
    blazer_dir().join("workspaces")
}

/// Helper that computes the sessions_dir for a given project.
/// `~/.blazer/workspaces/<workspace_id>/sessions/`
pub fn blazer_sessions_dir_for_project(project_dir: &Path) -> PathBuf {
    let ws_id = workspace_id_from_path(project_dir);
    blazer_workspaces_dir().join(ws_id).join("sessions")
}

/// Current UTC timestamp in RFC 3339 format.
pub fn now_ts() -> String {
    Utc::now().to_rfc3339()
}

/// True when `session_id` is a single safe path segment (UUID-shaped). Session ids
/// flow from untrusted inputs (HTTP path params, uploaded archive names) into
/// `session_dir` — a bare `base.join(id)` — and then into `remove_dir_all` /
/// file writes. A value with a path separator or `..` would escape the sessions
/// root (path traversal). Callers handling external ids MUST gate on this before
/// building paths. Allows only `[A-Za-z0-9._-]`, forbids `..`. Pure — unit-tested.
pub fn is_safe_session_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains("..")
        && !id.contains('/')
        && !id.contains('\\')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Returns the directory path for a single session.
/// Layout: `base_dir/<session_id>/`
pub fn session_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    base_dir.join(session_id)
}

/// Returns the full path to a session's JSONL transcript file.
/// Layout: `base_dir/<session_id>/conversation.jsonl`
pub fn session_file_path(base_dir: &Path, session_id: &str) -> PathBuf {
    session_dir(base_dir, session_id).join("conversation.jsonl")
}

/// Returns the assets directory for a session.
/// Layout: `base_dir/<session_id>/assets/`
pub fn session_assets_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_dir(base_dir, session_id).join("assets")
}

/// Asset source kind — used to place images in the correct subdirectory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    /// Images pasted or attached by the user (Ctrl+V, /attach).
    User,
    /// Screenshots captured by the computer_use tool.
    ComputerUse,
    /// Screenshots captured by the browser CDP tool.
    Browser,
    /// Screenshots captured via ADB (Android Debug Bridge).
    Adb,
    /// System-generated images (not fitting other categories).
    System,
}

impl AssetKind {
    pub fn dir_name(&self) -> &str {
        match self {
            Self::User => "user",
            Self::ComputerUse => "computer_use",
            Self::Browser => "browser",
            Self::Adb => "adb",
            Self::System => "system",
        }
    }
}

/// Returns the asset subdirectory for a given source kind.
/// Layout: `base_dir/<session_id>/assets/<kind>/`
pub fn session_asset_dir(base_dir: &Path, session_id: &str, kind: AssetKind) -> PathBuf {
    session_assets_dir(base_dir, session_id).join(kind.dir_name())
}

/// Returns the memory directory for a session.
/// Layout: `base_dir/<session_id>/memory/`
pub fn session_memory_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_dir(base_dir, session_id).join("memory")
}

/// Returns the state directory for a session.
/// Layout: `base_dir/<session_id>/state/`
pub fn session_state_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_dir(base_dir, session_id).join("state")
}

/// Returns the todo persistence path for a session (legacy, per-session).
/// Layout: `base_dir/<session_id>/state/todos.json`
pub fn session_todos_path(base_dir: &Path, session_id: &str) -> PathBuf {
    session_state_dir(base_dir, session_id).join("todos.json")
}

/// Returns the plans directory for a session (legacy, per-session).
/// Layout: `base_dir/<session_id>/state/plans/`
pub fn session_plans_dir(base_dir: &Path, session_id: &str) -> PathBuf {
    session_state_dir(base_dir, session_id).join("plans")
}

/// Returns the workspace-level todo persistence path (shared across all sessions).
/// Layout: `workspace_root/todos.json`
pub fn workspace_todos_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join("todos.json")
}

/// Returns the workspace-level plans directory (shared across all sessions).
/// Layout: `workspace_root/plans/`
pub fn workspace_plans_dir(workspace_root: &Path) -> PathBuf {
    workspace_root.join("plans")
}

/// One-time migration: moves any flat `<uuid>.jsonl` files in `base_dir`
/// to the new `<uuid>/conversation.jsonl` layout.
/// Safe to call on every startup — already-migrated sessions are skipped.
pub fn migrate_flat_sessions(base_dir: &Path) -> anyhow::Result<usize> {
    if !base_dir.exists() {
        return Ok(0);
    }
    let mut migrated = 0usize;
    for entry in std::fs::read_dir(base_dir)?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        // Skip if already migrated (target dir already exists).
        let target_dir = session_dir(base_dir, stem);
        let target_file = session_file_path(base_dir, stem);
        if target_file.exists() {
            continue;
        }
        if let Err(e) =
            std::fs::create_dir_all(&target_dir).and_then(|_| std::fs::rename(&path, &target_file))
        {
            eprintln!(
                "[blazer] migrate_flat_sessions: failed to migrate {} → {}: {}",
                path.display(),
                target_file.display(),
                e
            );
        } else {
            migrated += 1;
        }
    }
    Ok(migrated)
}

/// One line of a session file, as it was read.
///
/// The number travels with the entry because a `/rewind` marker points at a
/// line: it is what makes a cut exact, in a file that only ever grows.
#[derive(Debug, Clone)]
pub struct SessionLine {
    /// 1-based, counted over every line of the file — blank and unreadable
    /// ones included — so a line that fails to parse never shifts the rest.
    pub line: u64,
    pub entry: SessionEntry,
}

/// Every readable line of a session file, with its number and nothing applied.
///
/// The raw file is what copying, syncing and exporting need, and they read it
/// as bytes; this is for the readers that rebuild a conversation.
pub fn read_session_lines(path: &Path) -> Result<Vec<SessionLine>> {
    let reader = BufReader::new(File::open(path)?);
    let mut lines = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<SessionEntry>(&line) {
            lines.push(SessionLine {
                line: index as u64 + 1,
                entry,
            });
        }
    }
    Ok(lines)
}

/// What a `/rewind` leaves alone: the session's own bookkeeping.
///
/// A title, the model it was left on, a migration mark, the contracts the
/// session read, the counters of calls that were really paid for — a cut is
/// about the conversation, and forgetting these would make the session look
/// like it had never happened. The markers themselves stay too: the spans are
/// computed from the whole file, so hiding an earlier rewind would silently
/// bring its span back.
fn survives_a_rewind(entry: &SessionEntry) -> bool {
    matches!(
        entry,
        SessionEntry::SessionStart { .. }
            | SessionEntry::SessionMeta { .. }
            | SessionEntry::Migration { .. }
            | SessionEntry::SkillLoaded { .. }
            | SessionEntry::SkillUnloaded { .. }
            | SessionEntry::Coauthor { .. }
            | SessionEntry::LlmCallUsage { .. }
            | SessionEntry::ReviewDecision { .. }
            | SessionEntry::CompactionLink { .. }
            | SessionEntry::CompactionUndo { .. }
            | SessionEntry::Rewind { .. }
    )
}

/// Apply every `/rewind` the file carries: the one place that decides what a
/// cut hides.
///
/// A marker hides the span `[anchor, the marker's own line)`: the entry the
/// person aimed at, everything after it, and nothing written after the marker
/// — that is the conversation which carried on. Spans compose by union, so two
/// rewinds in a row (or a second one further back than the first) need no
/// order and no bookkeeping: cutting before a compaction hides the compaction
/// itself, and the summary stops standing in for the turns it replaced; cutting
/// after it leaves it in place.
pub fn apply_rewinds(lines: Vec<SessionLine>) -> Vec<SessionLine> {
    let spans = rewound_spans(&lines);
    if spans.is_empty() {
        return lines;
    }
    lines
        .into_iter()
        .filter(|line| {
            survives_a_rewind(&line.entry) || !line_is_cut(line.line, &spans)
        })
        .collect()
}

/// The spans the file's `/rewind` markers hide, as `[anchor, marker line)`.
fn rewound_spans(lines: &[SessionLine]) -> Vec<(u64, u64)> {
    lines
        .iter()
        .filter_map(|line| match &line.entry {
            SessionEntry::Rewind { anchor, .. } => Some((*anchor, line.line)),
            _ => None,
        })
        .collect()
}

fn line_is_cut(line: u64, spans: &[(u64, u64)]) -> bool {
    spans
        .iter()
        .any(|(anchor, end)| line >= *anchor && line < *end)
}

/// The conversation as the cut left it, each entry still carrying its line.
pub fn load_entries_with_lines_from_path(path: &Path) -> Result<Vec<SessionLine>> {
    Ok(apply_rewinds(read_session_lines(path)?))
}

pub fn load_entries_from_path(path: &Path) -> Result<Vec<SessionEntry>> {
    Ok(load_entries_with_lines_from_path(path)?
        .into_iter()
        .map(|line| line.entry)
        .collect())
}

const MAX_CHAIN_DEPTH: usize = 50;

/// Load all entries from a session and its parent chain recursively.
/// Returns parent entries first, then child entries, with `CompactionLink`
/// entries removed (they are structural, not content).
/// Stops after MAX_CHAIN_DEPTH to prevent infinite loops on corrupt data.
pub fn load_session_chain(base_dir: &Path, session_id: &str) -> anyhow::Result<Vec<SessionEntry>> {
    load_chain_recursive(base_dir, session_id, 0)
}

fn load_chain_recursive(
    base_dir: &Path,
    session_id: &str,
    depth: usize,
) -> anyhow::Result<Vec<SessionEntry>> {
    if depth >= MAX_CHAIN_DEPTH {
        return Ok(Vec::new());
    }
    let path = session_file_path(base_dir, session_id);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let entries = load_entries_from_path(&path)?;

    let parent_id = entries.iter().find_map(|e| {
        if let SessionEntry::CompactionLink {
            parent_session_id, ..
        } = e
        {
            Some(parent_session_id.clone())
        } else {
            None
        }
    });

    let own_entries: Vec<SessionEntry> = entries
        .into_iter()
        .filter(|e| !matches!(e, SessionEntry::CompactionLink { .. }))
        .collect();

    if let Some(pid) = parent_id {
        let mut parent_entries = load_chain_recursive(base_dir, &pid, depth + 1)?;
        parent_entries.extend(own_entries);
        Ok(parent_entries)
    } else {
        Ok(own_entries)
    }
}

#[derive(Debug, Clone, Default)]
pub struct SessionTokenTotals {
    pub total_input: u64,
    pub total_output: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SessionLatestTokenUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
}

/// Where the live part of a session begins: the index of its last compaction
/// marker, or `None` when it has never been compacted.
///
/// A compaction marker means "everything above this was replaced by this
/// summary". Anything that rebuilds what the model sees, or counts what the
/// session has spent, has to start here — the token counters always did, and
/// the history loader did not, which is why compaction freed nothing that
/// outlived the turn.
pub fn last_compaction_index(entries: &[SessionEntry]) -> Option<usize> {
    let undone = undone_compaction_parts(entries);
    entries.iter().rposition(|e| match e {
        SessionEntry::Compaction { part, .. } => !undone.contains(part),
        _ => false,
    })
}

/// Which compaction `part`s the session has explicitly undone.
///
/// Undo is an appended marker, never a deletion: the JSONL is the only copy of
/// what the emergency threw away, so the original entries must stay intact.
pub fn undone_compaction_parts(entries: &[SessionEntry]) -> std::collections::HashSet<u32> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            SessionEntry::CompactionUndo { parts, .. } => Some(parts.iter().copied()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// What `/compact undo` did, for the message shown to the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionUndoReport {
    /// The compaction `part`s now marked as undone.
    pub parts: Vec<u32>,
}

/// Mark the last emergency compaction — and the useless emergency rungs that
/// immediately preceded it — as undone.
///
/// The 2026-11-11 session got three emergencies in a row (267 → 11, then
/// 609 → 509, then another). Undoing only the last one would leave the reload
/// starting from the previous truncated replay, so the whole consecutive run
/// is undone together: that is the unit a person means by "put my session
/// back". Nothing is deleted; a `CompactionUndo` entry is appended and the
/// next load skips the named parts.
pub fn undo_last_emergency_compaction(
    base_dir: &Path,
    session_id: &str,
) -> anyhow::Result<Option<CompactionUndoReport>> {
    let mut store = SessionStore::new_in_dir(base_dir, session_id)?;
    let entries = store.load()?;
    let already_undone = undone_compaction_parts(&entries);
    let Some(last) = entries.iter().rposition(|entry| {
        matches!(
            entry,
            SessionEntry::Compaction {
                rung: Some(crate::context_metrics::CompactionLevel::Emergency),
                part,
                ..
            } if !already_undone.contains(part)
        )
    }) else {
        return Ok(None);
    };

    let mut parts = Vec::new();
    for entry in entries[..=last].iter().rev() {
        match entry {
            SessionEntry::Compaction {
                rung: Some(crate::context_metrics::CompactionLevel::Emergency),
                part,
                ..
            } if !already_undone.contains(part) => parts.push(*part),
            // Bookkeeping does not break the run of emergencies.
            SessionEntry::SkillLoaded { .. }
            | SessionEntry::Migration { .. }
            | SessionEntry::LlmCallUsage { .. }
            | SessionEntry::SessionMeta { .. }
            | SessionEntry::SessionStart { .. }
            | SessionEntry::CompactionUndo { .. }
            | SessionEntry::CompactionLink { .. }
            | SessionEntry::Artifact { .. }
            | SessionEntry::TurnFailed { .. }
            | SessionEntry::Rewind { .. }
            | SessionEntry::Attachment { .. } => {}
            // Anything that actually took part in the conversation means the
            // run is over; do not undo a mixed Auto/Emergency climb blindly.
            _ => break,
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    parts.sort_unstable();
    store.append(&SessionEntry::CompactionUndo {
        parts: parts.clone(),
        ts: now_ts(),
    })?;
    Ok(Some(CompactionUndoReport { parts }))
}

/// Sum all token counts from `SessionEntry::Assistant` entries.
/// Only sums the CURRENT session's entries (after the last Compaction).
pub fn session_token_totals(entries: &[SessionEntry]) -> SessionTokenTotals {
    let start = last_compaction_index(entries).map(|i| i + 1).unwrap_or(0);

    let mut totals = SessionTokenTotals::default();
    for entry in &entries[start..] {
        if let SessionEntry::Assistant {
            input_tokens,
            output_tokens,
            ..
        } = entry
        {
            totals.total_input += input_tokens.unwrap_or(0);
            totals.total_output += output_tokens.unwrap_or(0);
        }
    }
    totals
}

/// Return token usage for the latest assistant turn in the current session
/// segment (after the last compaction marker).
pub fn latest_assistant_token_usage(entries: &[SessionEntry]) -> SessionLatestTokenUsage {
    let start = last_compaction_index(entries).map(|i| i + 1).unwrap_or(0);

    for entry in entries[start..].iter().rev() {
        if let SessionEntry::Assistant {
            input_tokens,
            output_tokens,
            ..
        } = entry
        {
            return SessionLatestTokenUsage {
                input: *input_tokens,
                output: *output_tokens,
            };
        }
    }

    SessionLatestTokenUsage::default()
}

/// Load the latest provider-reported usage for a persisted session.
/// Surfaces use this on resume so a known real count does not regress to a
/// fresh local estimate merely because the process restarted.
pub fn load_session_latest_token_usage(
    base_dir: &Path,
    session_id: &str,
) -> Result<SessionLatestTokenUsage> {
    if !is_safe_session_id(session_id) {
        return Ok(SessionLatestTokenUsage::default());
    }
    let path = session_file_path(base_dir, session_id);
    if !path.exists() {
        return Ok(SessionLatestTokenUsage::default());
    }
    let entries = load_entries_from_path(&path)?;
    for entry in entries.iter().rev() {
        if let SessionEntry::LlmCallUsage {
            input_tokens,
            output_tokens,
            ..
        } = entry
        {
            return Ok(SessionLatestTokenUsage {
                input: Some(*input_tokens),
                output: Some(*output_tokens),
            });
        }
    }
    Ok(SessionLatestTokenUsage::default())
}

#[cfg(test)]
mod token_usage_tests {
    use super::*;

    #[test]
    fn latest_assistant_token_usage_reads_latest_segment() {
        let entries = vec![
            SessionEntry::Assistant {
                content: "older".into(),
                thinking: None,
                ts: "2026-05-13T00:00:00Z".into(),
                input_tokens: Some(123),
                output_tokens: Some(45),
                model: None,
                provider: None,
                kind: None,
            },
            SessionEntry::Compaction {
                summary: "summary".into(),
                part: 1,
                ts: "2026-05-13T00:01:00Z".into(),
                rung: None,
                trigger: None,
                report: None,
                replay_history: None,
            },
            SessionEntry::Assistant {
                content: "latest".into(),
                thinking: None,
                ts: "2026-05-13T00:02:00Z".into(),
                input_tokens: Some(999),
                output_tokens: Some(111),
                model: None,
                provider: None,
                kind: None,
            },
        ];

        let usage = latest_assistant_token_usage(&entries);
        assert_eq!(usage.input, Some(999));
        assert_eq!(usage.output, Some(111));
    }

    #[test]
    fn persisted_latest_usage_can_be_restored_on_resume() {
        let dir = tempfile::tempdir().unwrap();
        let session_id = "resume-usage";
        let mut store = SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        store
            .append(&SessionEntry::LlmCallUsage {
                ts: "2026-09-17T00:00:00Z".into(),
                input_tokens: 38_336,
                output_tokens: 114,
                // What this entry looked like before the split existed: nothing
                // known about the cache, which the loader must keep reading as
                // `None`.
                cached_input_tokens: None,
                cache_write_input_tokens: None,
            })
            .unwrap();

        let usage = load_session_latest_token_usage(dir.path(), session_id).unwrap();
        assert_eq!(usage.input, Some(38_336));
        assert_eq!(usage.output, Some(114));
    }

    /// The split is the whole point of the ledger: a call priced with it costs
    /// a fifth of one priced without. It has to come back off disk intact, or
    /// `/usage` reverts to its upper bound the moment a session is reopened.
    #[test]
    fn the_cache_split_survives_the_round_trip_to_disk() {
        let dir = tempfile::tempdir().unwrap();
        let session_id = "cache-split-round-trip";
        let mut store = SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        store
            .append(&SessionEntry::LlmCallUsage {
                ts: "2026-10-02T19:51:27Z".into(),
                input_tokens: 27_391,
                output_tokens: 200,
                cached_input_tokens: Some(26_816),
                cache_write_input_tokens: Some(512),
            })
            .unwrap();

        let entries = SessionStore::new_in_dir(dir.path(), session_id)
            .unwrap()
            .load()
            .unwrap();
        let Some(SessionEntry::LlmCallUsage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            cache_write_input_tokens,
            ..
        }) = entries.last()
        else {
            panic!("the usage entry must read back: {entries:?}");
        };
        assert_eq!(*input_tokens, 27_391);
        assert_eq!(*output_tokens, 200);
        assert_eq!(*cached_input_tokens, Some(26_816));
        assert_eq!(*cache_write_input_tokens, Some(512));
    }

    /// Sessions written before this field existed must keep loading. `None` is
    /// what an old entry means, and `cost.rs` prices `None` at the full rate
    /// and says so — a missing field must never become an invented zero.
    #[test]
    fn an_entry_written_before_the_cache_split_still_reads_back() {
        // Verbatim from a real session written on 2026-10-02, before this
        // field existed.
        let old = r#"{"type":"llm_call_usage","input_tokens":13727,"output_tokens":206,"ts":"2026-10-02T19:12:11.078321161+00:00"}"#;
        let entry: SessionEntry =
            serde_json::from_str(old).expect("old sessions must keep loading");
        let SessionEntry::LlmCallUsage {
            input_tokens,
            output_tokens,
            cached_input_tokens,
            cache_write_input_tokens,
            ..
        } = entry
        else {
            panic!("expected a usage entry");
        };
        assert_eq!(input_tokens, 13_727);
        assert_eq!(output_tokens, 206);
        assert_eq!(cached_input_tokens, None);
        assert_eq!(cache_write_input_tokens, None);
    }
}

#[cfg(test)]
mod truncate_tests {
    use super::*;

    fn ts(s: &str) -> String {
        s.into()
    }

    #[test]
    fn truncate_user_assistant_keeps_first_n_user_assistant_pairs() {
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-truncate");
        std::fs::create_dir_all(&dir).unwrap();
        let session_id = "sess-truncate";

        let mut store = SessionStore::new_in_dir(&dir, session_id).unwrap();

        store
            .append(&SessionEntry::User {
                content: "u1".into(),
                ts: ts("2026-05-13T00:00:00Z"),
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::Assistant {
                content: "a1".into(),
                thinking: None,
                ts: ts("2026-05-13T00:00:01Z"),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::User {
                content: "u2".into(),
                ts: ts("2026-05-13T00:00:02Z"),
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::Assistant {
                content: "a2".into(),
                thinking: None,
                ts: ts("2026-05-13T00:00:03Z"),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::User {
                content: "u3".into(),
                ts: ts("2026-05-13T00:00:04Z"),
                kind: None,
            })
            .unwrap();

        // Keep only the first 2 user/assistant messages.
        let dropped = store.truncate_user_assistant(2).unwrap();
        assert!(dropped >= 3, "expected at least 3 dropped, got {}", dropped);

        let after = store.load().unwrap();
        // SessionStart is always kept. After that we should see u1, a1 and
        // nothing else (no u2 / a2 / u3).
        let user_assistant: Vec<_> = after
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    SessionEntry::User { .. } | SessionEntry::Assistant { .. }
                )
            })
            .collect();
        assert_eq!(user_assistant.len(), 2);
        match user_assistant[0] {
            SessionEntry::User { content, .. } => assert_eq!(content, "u1"),
            _ => panic!("expected user u1"),
        }
        match user_assistant[1] {
            SessionEntry::Assistant { content, .. } => assert_eq!(content, "a1"),
            _ => panic!("expected assistant a1"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncate_user_assistant_with_keep_zero_drops_all_chat_messages() {
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-truncate2");
        std::fs::create_dir_all(&dir).unwrap();
        let session_id = "sess-truncate2";
        let mut store = SessionStore::new_in_dir(&dir, session_id).unwrap();
        store
            .append(&SessionEntry::User {
                content: "u1".into(),
                ts: ts("2026-05-13T00:00:00Z"),
                kind: None,
            })
            .unwrap();
        let _ = store.truncate_user_assistant(0).unwrap();
        let after = store.load().unwrap();
        let user_assistant: Vec<_> = after
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    SessionEntry::User { .. } | SessionEntry::Assistant { .. }
                )
            })
            .collect();
        assert_eq!(user_assistant.len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod swarm_event_session_tests {
    use super::*;
    use crate::swarm_event::{AgentEndpoint, AgentEventKind, EndpointKind, WakePolicy};

    fn event() -> AgentEventEnvelope {
        AgentEventEnvelope {
            version: 1,
            event_id: AgentEventId::new(),
            swarm_id: None,
            from: AgentEndpoint {
                kind: EndpointKind::Agent,
                session_id: Some(crate::AgentSessionId::new()),
                display_name: Some("member".into()),
                role: Some("worker".into()),
            },
            to_session_id: crate::AgentSessionId::new(),
            kind: AgentEventKind::Completion,
            body: "finished".into(),
            description: None,
            correlation_id: None,
            reason: None,
            wake_policy: WakePolicy::IfIdleStartTurn,
            created_at: chrono::Utc::now(),
            sequence: 1,
        }
    }

    #[test]
    fn agent_event_is_a_distinct_jsonl_entry_and_old_entries_still_load() {
        let event = event();
        let entry = SessionEntry::AgentEvent {
            event: event.clone(),
            ts: "2026-08-02T00:00:00Z".into(),
        };
        let encoded = serde_json::to_value(&entry).unwrap();
        assert_eq!(encoded["type"], "agent_event");
        assert!(matches!(
            serde_json::from_value::<SessionEntry>(encoded).unwrap(),
            SessionEntry::AgentEvent { event: loaded, .. } if loaded == event
        ));

        let old: SessionEntry = serde_json::from_str(
            r#"{"type":"user","content":"legacy","ts":"2026-08-02T00:00:00Z"}"#,
        )
        .unwrap();
        assert!(matches!(old, SessionEntry::User { content, .. } if content == "legacy"));
    }

    #[test]
    fn legacy_swarm_text_is_migrated_once_to_typed_events() {
        let dir = tempfile::TempDir::new().unwrap();
        let coordinator = "00000000-0000-4000-8000-000000000001";
        let member = "00000000-0000-4000-8000-000000000002";
        let mut store = SessionStore::new_in_dir(dir.path(), coordinator).unwrap();
        for content in [
            format!("[Injected] [swarm member {member} completed]\nfinal report"),
            "[Injected] [subagent legacy-short-id completed]\nsub_agent error: provider failed"
                .to_string(),
            format!("[Injected] [swarm_message: {member} → peer-short]\ncheck the lock"),
        ] {
            store
                .append(&SessionEntry::User {
                    content,
                    ts: "2026-08-01T12:00:00Z".into(),
                    kind: None,
                })
                .unwrap();
        }

        assert_eq!(store.migrate_legacy_swarm_injections().unwrap(), 3);
        assert_eq!(store.migrate_legacy_swarm_injections().unwrap(), 0);

        let entries = store.load().unwrap();
        let migrated: Vec<_> = entries
            .iter()
            .filter_map(|entry| match entry {
                SessionEntry::AgentEvent { event, .. } => Some(event),
                _ => None,
            })
            .collect();
        assert_eq!(migrated.len(), 3);
        assert_eq!(migrated[0].kind, AgentEventKind::Completion);
        assert_eq!(
            migrated[0]
                .from
                .session_id
                .as_ref()
                .map(ToString::to_string),
            Some(member.to_string())
        );
        assert_eq!(migrated[1].kind, AgentEventKind::Failure);
        assert!(migrated[1].from.session_id.is_none());
        assert_eq!(migrated[2].kind, AgentEventKind::Message);
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(
                    entry,
                    SessionEntry::Migration { name, version: 1, .. }
                        if name == "legacy_swarm_injections"
                ))
                .count(),
            1
        );
    }

    #[test]
    fn interrupted_legacy_migration_resumes_without_duplicate_events() {
        let dir = tempfile::TempDir::new().unwrap();
        let coordinator = "00000000-0000-4000-8000-000000000001";
        let member = "00000000-0000-4000-8000-000000000002";
        let mut store = SessionStore::new_in_dir(dir.path(), coordinator).unwrap();
        store
            .append(&SessionEntry::User {
                content: format!("[Injected] [swarm member {member} completed]\nfinal report"),
                ts: "2026-08-01T12:00:00Z".into(),
                kind: None,
            })
            .unwrap();
        let source_sequence = store
            .load()
            .unwrap()
            .iter()
            .position(|entry| matches!(entry, SessionEntry::User { .. }))
            .unwrap();
        let mut recovered = event();
        recovered.to_session_id = coordinator.parse().unwrap();
        recovered.description = Some("migrated from a legacy textual swarm injection".into());
        recovered.correlation_id = Some(format!("legacy-jsonl:{source_sequence}"));
        store
            .append(&SessionEntry::AgentEvent {
                event: recovered,
                ts: "2026-08-01T12:00:00Z".into(),
            })
            .unwrap();

        assert_eq!(store.migrate_legacy_swarm_injections().unwrap(), 0);
        let entries = store.load().unwrap();
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(entry, SessionEntry::AgentEvent { .. }))
                .count(),
            1
        );
        assert!(entries.iter().any(|entry| matches!(
            entry,
            SessionEntry::Migration { name, version: 1, .. }
                if name == "legacy_swarm_injections"
        )));
    }

    #[test]
    fn loading_a_session_builds_an_o1_agent_event_index() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "typed-event-index";
        let event = event();
        let event_id = event.event_id.clone();

        let mut writer = SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        writer
            .append(&SessionEntry::AgentEvent {
                event,
                ts: "2026-08-02T00:00:00Z".into(),
            })
            .unwrap();
        assert!(writer.contains_event_id(&event_id));

        let loaded = SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        let entries = loaded.load().unwrap();
        assert!(entries
            .iter()
            .any(|entry| matches!(entry, SessionEntry::AgentEvent { .. })));
        assert!(loaded.contains_event_id(&event_id));
        assert_eq!(loaded.recorded_event_ids().len(), 1);
    }

    #[test]
    fn completion_event_cannot_deserialize_as_a_generic_user_message() {
        let entry = SessionEntry::AgentEvent {
            event: event(),
            ts: "2026-08-02T00:00:00Z".into(),
        };
        let json = serde_json::to_string(&entry).unwrap();
        let parsed: SessionEntry = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            SessionEntry::AgentEvent {
                event: AgentEventEnvelope {
                    kind: AgentEventKind::Completion,
                    ..
                },
                ..
            }
        ));
    }

    #[test]
    fn protocol_projection_preserves_stable_event_ids() {
        let first_event = event();
        let second_event = event();
        let first_id = first_event.event_id.to_string();
        let second_id = second_event.event_id.to_string();
        let entries = vec![
            SessionEntry::AgentEvent {
                event: first_event,
                ts: "2026-08-02T00:00:00Z".into(),
            },
            SessionEntry::AgentEvent {
                event: second_event,
                ts: "2026-08-02T00:00:01Z".into(),
            },
        ];

        let (_, first_messages) = protocol_session_from_entries("s1", entries.clone());
        let (_, second_messages) = protocol_session_from_entries("s1", entries);

        assert_eq!(first_messages[0].id, first_id);
        assert_eq!(second_messages[0].id, first_id);
        assert_eq!(first_messages[1].id, second_id);
        assert_eq!(second_messages[1].id, second_id);
        assert_ne!(first_id, second_id);
    }
}

/// Build the reload-time content for a compaction marker, mirroring the
/// shape the live `Compacted` event's marker uses
/// (`App::compaction_marker_content` in blazer-client) so both paths render
/// identically and the TUI's `parse_compaction_marker` (which keys off the
/// `"[Compactado"` prefix) recognizes either one.
///
/// This has no access to a viewer's chosen language (a session on disk is
/// read by whichever surface reloads it, TUI or web, in whatever locale that
/// surface is in) — Spanish is the shared default here, same as the
/// LLM-produced summary text itself is never translated. The web parses this
/// same `"[Compactado:{tag}]\n{collapsed}\n{expanded}"` shape (design point
/// D) rather than getting the numbers back structured a second way.
fn compaction_reload_marker_content(
    summary: &str,
    rung: Option<crate::context_metrics::CompactionLevel>,
    report: Option<&CompactionReport>,
) -> String {
    use crate::context_metrics::CompactionLevel;

    let Some(report) = report else {
        return format!("[Compactado]\n{}", summary);
    };
    let rung = rung.unwrap_or(report.rung);

    let (tag, label) = match rung {
        CompactionLevel::Auto => ("auto", "resumen"),
        CompactionLevel::Micro => ("micro", "poda de herramientas"),
        CompactionLevel::Emergency => ("emergency", "emergencia"),
    };
    let collapsed = format!(
        "Sesión compactada · {} · {} → {} tokens",
        label,
        compact_token_count(report.tokens_before as u64),
        compact_token_count(report.tokens_after as u64)
    );

    let mut expanded = String::new();
    if !summary.trim().is_empty() {
        expanded.push_str(summary.trim());
        expanded.push_str("\n\n");
    }
    expanded.push_str(&format!(
        "Mensajes: {} → {} · Tokens: {} → {}\n{}",
        report.messages_before,
        report.messages_after,
        report.tokens_before,
        report.tokens_after,
        report.dropped
    ));
    if let Some(error) = &report.error {
        expanded.push('\n');
        expanded.push_str(&format!("Fallo: {}", error));
    }

    format!("[Compactado:{}]\n{}\n{}", tag, collapsed, expanded)
}

/// Short human-readable token count ("41.0k", "182.0k") — mirrors
/// `blazer_client::tui::text_utils::compact_token_count`, duplicated here
/// because that crate depends on this one, not the reverse.
fn compact_token_count(value: u64) -> String {
    match value {
        0..=999 => value.to_string(),
        1_000..=999_949 => format!("{:.1}k", value as f64 / 1_000.0),
        999_950..=999_949_999 => format!("{:.1}M", value as f64 / 1_000_000.0),
        _ => format!("{:.1}B", value as f64 / 1_000_000_000.0),
    }
}

/// The same conversation from entries alone, for the tests that build a file's
/// content in memory. The line is the position, which is what the file would
/// say.
#[cfg(test)]
fn protocol_session_from_entries(
    session_id: &str,
    entries: Vec<SessionEntry>,
) -> (ProtocolSession, Vec<ProtocolChatMessage>) {
    // Entries with no file behind them (a test, a rebuilt transcript): the
    // line is the position, which is what the file would say.
    let lines: Vec<SessionLine> = entries
        .into_iter()
        .enumerate()
        .map(|(index, entry)| SessionLine {
            line: index as u64 + 1,
            entry,
        })
        .collect();
    let (session, messages) = protocol_session_from_lines(session_id, lines);
    (
        session,
        messages.into_iter().map(|(message, _)| message).collect(),
    )
}

fn protocol_session_from_lines(
    session_id: &str,
    entries: Vec<SessionLine>,
) -> (ProtocolSession, Vec<(ProtocolChatMessage, u64)>) {
    let mut project_dir: Option<String> = None;
    let mut title: Option<String> = None;
    let mut preview: Option<String> = None;
    let mut mode: Option<String> = None;
    let mut ephemeral = false;
    let mut created_at = Utc::now();
    let mut updated_at = created_at;
    let mut messages: Vec<(ProtocolChatMessage, u64)> = Vec::new();
    let mut pending_attachments: Vec<ProtocolChatAttachment> = Vec::new();

    for SessionLine { line, entry } in entries {
        match entry {
            // Bookkeeping, not a message: nothing to show a client. The wire
            // copy of a turn is for the model; the client reads the entries.
            SessionEntry::SkillLoaded { .. }
            | SessionEntry::SkillUnloaded { .. }
            | SessionEntry::Migration { .. }
            | SessionEntry::TurnStart { .. }
            | SessionEntry::Coauthor { .. }
            | SessionEntry::WireTurn { .. } => {}
            SessionEntry::SessionStart {
                project_dir: session_project_dir,
                ts,
                ..
            } => {
                project_dir = session_project_dir;
                let parsed = parse_rfc3339_ts(&ts);
                created_at = parsed;
                updated_at = parsed;
            }
            SessionEntry::SessionMeta {
                title: meta_title,
                preview: meta_preview,
                mode: meta_mode,
                ephemeral: meta_ephemeral,
                title_locked: _,
                model: _,
                provider_id: _,
                ts,
            } => {
                if let Some(value) = meta_ephemeral {
                    ephemeral = value;
                }
                if let Some(shown_title) = meta_title.as_deref().and_then(shown_session_title) {
                    title = Some(shown_title);
                }
                if let Some(clean_preview) =
                    meta_preview.as_deref().and_then(sanitize_session_preview)
                {
                    preview = Some(clean_preview);
                }
                if meta_mode
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                {
                    mode = meta_mode;
                }
                updated_at = parse_rfc3339_ts(&ts);
            }
            SessionEntry::User { content, ts, kind } => {
                if is_hidden_injected_user_content(&content) {
                    continue;
                }
                updated_at = parse_rfc3339_ts(&ts);
                let sanitized_content =
                    sanitize_user_content(&person_mid_turn_text(&content, &kind));
                messages.push((
                    ProtocolChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::User,
                        content: sanitized_content,
                        thinking: None,
                        tools: Vec::new(),
                        attachments: std::mem::take(&mut pending_attachments),
                        // Carried, not dropped: this is the only place a reloaded
                        // session learns what kind of message it is reading.
                        kind,
                        timestamp: updated_at,
                    },
                    line,
                ));
            }
            SessionEntry::Assistant {
                content,
                thinking,
                ts,
                kind,
                ..
            } => {
                updated_at = parse_rfc3339_ts(&ts);
                messages.push((
                    ProtocolChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::Assistant,
                        content: sanitize_assistant_content(&content),
                        thinking,
                        tools: Vec::new(),
                        attachments: Vec::new(),
                        // Carried, not dropped: without this the research report
                        // renders as a wall of markdown again after a refresh.
                        kind,
                        timestamp: updated_at,
                    },
                    line,
                ));
            }
            SessionEntry::TurnFailed { message, ts } => {
                updated_at = parse_rfc3339_ts(&ts);
                // A card, not a bubble: role Assistant because that is the row
                // it belongs to when it has to stand alone, and `kind` is what
                // tells a surface not to print it as an answer. The web folds
                // it onto the message the turn belongs to (`mapWireMessages`),
                // which is where the retry lives.
                messages.push((
                    ProtocolChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::Assistant,
                        content: message,
                        thinking: None,
                        tools: Vec::new(),
                        attachments: Vec::new(),
                        kind: Some(TURN_FAILED_KIND.to_string()),
                        timestamp: updated_at,
                    },
                    line,
                ));
            }
            SessionEntry::ToolCall {
                name,
                args,
                result,
                ts,
            } => {
                updated_at = parse_rfc3339_ts(&ts);
                let is_agent_result_tool =
                    matches!(name.as_str(), "sub_agent_result" | "swarm_member_result");
                let sub_agent_failed = is_agent_result_tool
                    && (args.get("status").and_then(|value| value.as_str()) == Some("error")
                        || result.trim_start().starts_with("sub_agent error:"));
                // The same rule the live turn uses, so a row does not turn
                // from «error» into «done» when the conversation is reloaded.
                let tool_failed = crate::agent::tool_result_failed(false, &result);
                let tool_success = !sub_agent_failed && !tool_failed;
                let failure = if sub_agent_failed {
                    "sub-agent failed".to_string()
                } else {
                    result.clone()
                };
                let tool = ToolExecution {
                    id: uuid::Uuid::new_v4().to_string(),
                    tool_name: name.clone(),
                    args: args.clone(),
                    status: if tool_success {
                        ToolStatus::Success { duration_ms: 0 }
                    } else {
                        ToolStatus::Error {
                            message: failure.clone(),
                        }
                    },
                    result: Some(ToolExecutionResult {
                        success: tool_success,
                        output: result.clone(),
                        error: if tool_success { None } else { Some(failure) },
                        metadata: ToolMetadata {
                            duration_ms: 0,
                            bytes_read: None,
                            bytes_written: None,
                            files_affected: Vec::new(),
                        },
                    }),
                };
                if matches!(
                    name.as_str(),
                    "sub_agent_result" | "swarm_member_result" | "swarm_message"
                ) {
                    messages.push((
                        ProtocolChatMessage {
                            id: uuid::Uuid::new_v4().to_string(),
                            role: MessageRole::Assistant,
                            content: String::new(),
                            thinking: None,
                            tools: vec![tool],
                            attachments: Vec::new(),
                            kind: None,
                            timestamp: updated_at,
                        },
                        line,
                    ));
                    continue;
                }
                if let Some(last_assistant) = messages
                    .iter_mut()
                    .rev()
                    .map(|(message, _)| message)
                    .find(|message| matches!(message.role, MessageRole::Assistant))
                {
                    last_assistant.tools.push(tool);
                }
            }
            SessionEntry::Attachment {
                file_id,
                original_name,
                stored_path,
                mime_type,
                kind,
                size_bytes,
                ts,
                ..
            } => {
                updated_at = parse_rfc3339_ts(&ts);
                pending_attachments.push(ProtocolChatAttachment {
                    id: file_id,
                    name: original_name,
                    mime_type: Some(mime_type),
                    kind: Some(kind),
                    relative_path: Some(stored_path),
                    size_bytes: Some(size_bytes),
                });
            }
            SessionEntry::Artifact {
                artifact_id,
                original_name,
                stored_path,
                mime_type,
                kind,
                size_bytes,
                label,
                ts,
                ..
            } => {
                updated_at = parse_rfc3339_ts(&ts);
                if let Some(last_assistant) = messages
                    .iter_mut()
                    .rev()
                    .map(|(message, _)| message)
                    .find(|message| matches!(message.role, MessageRole::Assistant))
                {
                    last_assistant.attachments.push(ProtocolChatAttachment {
                        id: artifact_id,
                        // The human label the agent chose, not the
                        // uuid-prefixed stored filename — but always carrying
                        // the stored file's real extension. The web client
                        // feeds this straight into `a.download`, so a label
                        // without an extension (e.g. "PowerToys Components
                        // Overview") otherwise downloaded extension-less on
                        // Windows/macOS (bug 2026-07-12). Shared with the
                        // download Content-Disposition path so they can't
                        // diverge.
                        name: blazer_common::artifact_download_name(
                            label.as_deref(),
                            &original_name,
                        ),
                        mime_type: Some(mime_type),
                        kind: Some(kind),
                        // Must be present: the web client tells artifacts from
                        // plain attachments by "/artifacts/" in this path and
                        // routes downloads to /api/artifacts accordingly —
                        // None sent every artifact to /api/files, which 404s
                        // ("Attachment metadata not found").
                        relative_path: Some(stored_path),
                        size_bytes: Some(size_bytes),
                    });
                }
            }
            SessionEntry::AgentEvent { event, ts } => {
                updated_at = parse_rfc3339_ts(&ts);
                let role = match &event.from.kind {
                    crate::swarm_event::EndpointKind::User => MessageRole::User,
                    crate::swarm_event::EndpointKind::Runtime => MessageRole::System,
                    crate::swarm_event::EndpointKind::Agent
                    | crate::swarm_event::EndpointKind::Unknown(_) => MessageRole::Assistant,
                };
                messages.push((
                    ProtocolChatMessage {
                        id: event.event_id.to_string(),
                        role,
                        content: event.project_for_model(),
                        thinking: None,
                        tools: Vec::new(),
                        attachments: std::mem::take(&mut pending_attachments),
                        kind: None,
                        timestamp: updated_at,
                    },
                    line,
                ));
            }
            SessionEntry::Compaction {
                summary,
                part: _,
                ts,
                rung,
                trigger: _,
                report,
                replay_history: _,
            } => {
                updated_at = parse_rfc3339_ts(&ts);
                messages.push((
                    ProtocolChatMessage {
                        id: uuid::Uuid::new_v4().to_string(),
                        role: MessageRole::System,
                        content: compaction_reload_marker_content(&summary, rung, report.as_ref()),
                        thinking: None,
                        tools: Vec::new(),
                        attachments: std::mem::take(&mut pending_attachments),
                        // The rung tag and full before/after report already live
                        // in `content` (`"[Compactado:{tag}]\n{collapsed}\n{expanded}"`,
                        // legacy entries as `"[Compactado]\n{summary}"`) — the only
                        // shape both the TUI's `parse_compaction_marker` and the
                        // web's `parseCompactionMarker` need (design point B/D).
                        kind: Some("compaction".to_string()),
                        timestamp: updated_at,
                    },
                    line,
                ));
            }
            SessionEntry::CompactionLink { .. }
            | SessionEntry::LlmCallUsage { .. }
            | SessionEntry::ReviewDecision { .. }
            | SessionEntry::CompactionUndo { .. }
            | SessionEntry::Rewind { .. } => {}
        }
    }

    // Attachments still pending here were uploaded but not sent yet (every
    // writer puts them right before the user entry they belong to). They are
    // not a message: shown as one, the web re-read them on a reconnect as an
    // empty bubble that also named the chat, and the real message then came
    // as a second bubble. The file itself stays in the session's assets.
    drop(pending_attachments);

    let derived_title = title.unwrap_or_else(|| {
        messages
            .iter()
            .map(|(message, _)| message)
            .find(|message| matches!(message.role, MessageRole::User))
            .map(|message| truncate(&message.content, 60))
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "New conversation".to_string())
    });

    let derived_preview = preview.or_else(|| {
        messages.iter().rev().map(|(message, _)| message).find_map(|message| {
            let snippet = truncate(&message.content, 120);
            if snippet.is_empty() {
                None
            } else {
                Some(snippet)
            }
        })
    });

    (
        ProtocolSession {
            id: session_id.to_string(),
            name: derived_title,
            preview: derived_preview,
            // A transcript that never recorded a mode is a conversation with
            // nothing to bring back: it reads as the factory one (decided
            // 11-12-2026).
            mode: mode.unwrap_or_else(|| crate::agent_profile::DEFAULT_SESSION_MODE.to_string()),
            workspace: project_dir.unwrap_or_else(|| "server".to_string()),
            agent_slug: None,
            created_at,
            updated_at,
            message_count: messages.len(),
            ephemeral,
            origin: None,
            machine: None,
            connected: None,
            state: None,
            model: None,
        },
        messages,
    )
}

fn parse_rfc3339_ts(value: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(value)
        .map(|ts| ts.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn sanitize_assistant_content(content: &str) -> String {
    let without_think = strip_tag_blocks(content, "think");
    let without_tools = strip_tag_blocks(&without_think, "tool_call");
    without_tools.trim().to_string()
}

pub fn sanitize_user_content(content: &str) -> String {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let marker = "\n\nAttached files are available inside the current session workspace.";
    let mut visible = if let Some(idx) = content.find(marker) {
        content[..idx].trim().to_string()
    } else if trimmed.starts_with("Please inspect the uploaded attachment(s) for this turn.")
        && trimmed.contains("Attached files are available inside the current session workspace.")
    {
        String::new()
    } else {
        trimmed.to_string()
    };

    if visible == "Please inspect the uploaded attachment(s) for this turn." {
        visible.clear();
    }

    visible
}

/// A reminder is human-authored content delivered at a safe boundary rather
/// than as a new interrupting turn. It remains visible as the user's message
/// in the transcript while the model-history loader reapplies the reminder
/// wrapper.
pub const REMINDER_KIND: &str = "reminder";

/// `SessionEntry::User::kind` for a turn the runtime wrote into the user slot
/// rather than the human typing it: the research reviewer's critique, the
/// automated goal check, a background task reporting back.
///
/// It rides the user role because that is the shape the model accepts. The
/// kind is what lets a client tell the two apart — without it the reviewer's
/// English critique is indistinguishable from the user's Spanish question,
/// which is how a session got titled "Coverage evaluation for Moles Mega Fit
/// connector" and how the web painted the reviewer with the user's avatar.
pub const INJECTED_KIND: &str = "injected";

/// A much narrower question than [`INJECTED_KIND`]: not "who wrote this" but
/// "is this swarm plumbing nobody should ever read". Subagent and swarm-member
/// completions are injected AND hidden; the reviewer's critique is injected and
/// shown. Keyed on the content markers because that is the distinction it is
/// actually making — the kind cannot answer it.
/// A message the person sent while the agent worked was stored, until
/// 2026-11-03, as `[Injected] <text>` with no kind, and the web showed that
/// label in their own bubble. With no kind and no `[…]` marker behind the
/// label it is theirs: shown without it. A runtime note from before kinds
/// existed always carries its marker (`[Injected] [feedback del revisor] …`)
/// and stays as it was.
fn person_mid_turn_text(content: &str, kind: &Option<String>) -> String {
    if kind.is_none() {
        if let Some(rest) = content.trim_start().strip_prefix("[Injected] ") {
            if !rest.trim_start().starts_with('[') {
                return rest.to_string();
            }
        }
    }
    content.to_string()
}

pub fn is_hidden_injected_user_content(content: &str) -> bool {
    let content = content.trim_start();
    content.starts_with("[Injected] [subagent ")
        || content.starts_with("[Injected] [swarm member ")
        || content.starts_with("[Injected] [swarm_message:")
}

/// Reduce a candidate title to plain text: drop bracketed groups (which usually
/// wrap model self-commentary like "(5 words)") and any character that is not a
/// Unicode letter, a digit, or whitespace. Accents and ñ are preserved; dashes,
/// underscores, asterisks, colons, punctuation and symbols become spaces. The
/// rule is universal — every agent's session title is plain text only.
fn to_plain_title(value: &str) -> String {
    let mut without_brackets = String::with_capacity(value.len());
    let mut depth: i32 = 0;
    for c in value.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => without_brackets.push(c),
            _ => {}
        }
    }
    let cleaned: String = without_brackets
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The title a reopened session shows: the stored text as written, whitespace
/// collapsed. `sanitize_session_title` is the gate (placeholders and generic
/// titles are still refused), but its output also turns `:` and `-` into
/// spaces, so a stored `E:fenixspikesrune-deck` came back as
/// `E fenixspikesrune deck`.
fn shown_session_title(value: &str) -> Option<String> {
    sanitize_session_title(value)?;
    Some(value.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub fn sanitize_session_title(value: &str) -> Option<String> {
    let trimmed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return None;
    }

    let lowercase = trimmed.to_lowercase();
    let looks_like_placeholder = lowercase == "..."
        || lowercase == "…"
        || lowercase.contains("2-6 word")
        || lowercase.contains("2 to 6 word")
        || lowercase.contains("2-6 palabra")
        || lowercase.contains("2 a 6 palabra")
        || lowercase.contains("title goes here")
        || lowercase.contains("summary goes here")
        || lowercase.contains("one-line summary")
        || lowercase.contains("replace the placeholders")
        || lowercase.contains("<meta>")
        || lowercase.contains("<title>")
        || lowercase.contains("{{")
        || lowercase.contains("analyze the content")
        || trimmed.len() > 90;

    if looks_like_placeholder {
        return None;
    }

    // Titles are always plain text (letters/digits/spaces). Strip special
    // characters and bracketed meta; reject if nothing legible remains.
    let plain = to_plain_title(&trimmed);
    if plain.is_empty() || is_generic_session_title(&plain) {
        None
    } else {
        Some(plain)
    }
}

fn is_generic_session_title(value: &str) -> bool {
    let plain = to_plain_title(value);
    let normalized = plain
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "sin título"
            | "sin titulo"
            | "new conversation"
            | "nueva conversación"
            | "nueva conversacion"
            | "nuevo chat"
    ) || normalized.starts_with("blazer session")
}

pub fn sanitize_session_preview(value: &str) -> Option<String> {
    let trimmed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return None;
    }

    let lowercase = trimmed.to_lowercase();
    let looks_like_placeholder = lowercase.contains("one-line summary")
        || lowercase.contains("summary goes here")
        || lowercase.contains("assistant replied")
        || lowercase.contains("assistant respondió")
        || lowercase.contains("analyze the content")
        || lowercase.contains("output only this xml")
        || lowercase.contains("<meta>")
        || lowercase.contains("<summary>")
        || lowercase.contains("{{")
        || trimmed.len() > 180;

    if looks_like_placeholder {
        None
    } else {
        Some(trimmed)
    }
}

fn strip_tag_blocks(content: &str, tag: &str) -> String {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let mut output = content.to_string();

    loop {
        let Some(start) = output.find(&open) else {
            break;
        };
        let search_from = start + open.len();
        let Some(end_rel) = output[search_from..].find(&close) else {
            output.truncate(start);
            break;
        };
        let end = search_from + end_rel + close.len();
        output.replace_range(start..end, "");
    }

    output
}

fn truncate(content: &str, max_chars: usize) -> String {
    let normalized = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        return normalized;
    }
    format!(
        "{}…",
        normalized
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim()
    )
}

#[cfg(test)]
mod factory_mode_tests {
    use super::*;

    /// 11-12-2026 (10.1): a transcript that never recorded a mode — one from
    /// before modes were saved, or one whose first turn wrote no metadata —
    /// reads back as `auto`, the factory mode of the whole product.
    #[test]
    fn a_transcript_with_no_mode_reads_back_as_auto() {
        let entries = vec![SessionEntry::User {
            content: "hola".into(),
            ts: "2026-12-11T23:00:00Z".into(),
            kind: None,
        }];
        let (session, _) = protocol_session_from_entries("s1", entries);
        assert_eq!(
            session.mode,
            crate::agent_profile::DEFAULT_SESSION_MODE
        );
        assert_eq!(session.mode, "auto");
    }

    #[test]
    fn a_transcript_that_recorded_a_mode_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), "con-plan").unwrap();
        store
            .append(&SessionEntry::User {
                content: "haz el plan".into(),
                ts: "2026-12-11T23:00:00Z".into(),
                kind: None,
            })
            .unwrap();
        store.append_metadata(None, None, Some("plan")).unwrap();

        let (session, _) = load_protocol_session(dir.path(), "con-plan")
            .unwrap()
            .expect("the session is on disk");
        assert_eq!(session.mode, "plan", "reopening keeps the mode it had");
    }
}

#[cfg(test)]
mod artifact_attachment_tests {
    use super::*;

    // Live bug (2026-07-08, web): artifact chips misrouted to
    // /api/files/download and errored "Attachment metadata not found" —
    // reconstructed sessions emitted artifact attachments with
    // relative_path: None, so the client couldn't tell artifacts from
    // attachments (its discriminator is relativePath containing
    // "/artifacts/"). Also: the visible name should be the human label the
    // agent chose, not the uuid-prefixed stored filename.
    #[test]
    fn a_message_the_person_sent_mid_turn_shows_without_the_injected_label() {
        // 02-11, web: a message sent while the agent worked came back after a
        // reload as "[Injected] clona y luego…" in the person's own bubble.
        let user = |content: &str, kind: Option<&str>| SessionEntry::User {
            content: content.into(),
            ts: "2026-11-02T23:00:00Z".into(),
            kind: kind.map(str::to_string),
        };
        let entries = vec![
            user("[Injected] clona y luego cambia de rama, no?", None),
            // An old session's runtime note, written before `kind` existed.
            user("[Injected] [feedback del revisor] falta una fuente", None),
            user("[Injected] el revisor dice algo", Some(INJECTED_KIND)),
        ];
        let (_, messages) = protocol_session_from_entries("s1", entries);
        let texts: Vec<&str> = messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(texts[0], "clona y luego cambia de rama, no?");
        assert_eq!(
            texts[1],
            "[Injected] [feedback del revisor] falta una fuente"
        );
        assert_eq!(texts[2], "[Injected] el revisor dice algo");
    }

    /// 29-11, web: a failed `artifact_publish` showed «✕ error» while it ran
    /// and «✓ done» once the conversation was reloaded, because the rebuild
    /// only knew how to fail a sub-agent. A stored result that starts with
    /// "Error: " failed, the same rule the live turn uses.
    #[test]
    fn a_failed_tool_stays_failed_after_a_reload() {
        let tool = |name: &str, result: &str| SessionEntry::ToolCall {
            name: name.into(),
            args: serde_json::json!({}),
            result: result.into(),
            ts: "2026-11-29T12:01:14Z".into(),
        };
        let entries = vec![
            SessionEntry::Assistant {
                content: "Lo publico.".into(),
                thinking: None,
                ts: "2026-11-29T12:01:14Z".into(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
            tool(
                "artifact_publish",
                "Error: artifact_publish failed: runner get-file 404 Not Found",
            ),
            tool("workspace_exec", "{\"exitCode\": 0}"),
        ];
        let (_, messages) = protocol_session_from_entries("s1", entries);
        let tools: Vec<_> = messages.iter().flat_map(|m| m.tools.iter()).collect();
        assert_eq!(tools.len(), 2);
        assert!(
            matches!(tools[0].status, ToolStatus::Error { .. }),
            "the failed publish came back as {:?}",
            tools[0].status
        );
        assert!(!tools[0].result.as_ref().unwrap().success);
        assert!(matches!(tools[1].status, ToolStatus::Success { .. }));
    }

    #[test]
    fn artifact_entries_carry_stored_path_and_prefer_the_label() {
        let entries = vec![
            SessionEntry::User {
                content: "hazme un pdf".into(),
                ts: "2026-07-08T10:00:00Z".into(),
                kind: None,
            },
            SessionEntry::Assistant {
                content: "hecho".into(),
                ts: "2026-07-08T10:00:01Z".into(),
                thinking: None,
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
            SessionEntry::Artifact {
                artifact_id: "bf99a283".into(),
                original_name: "bf99a283-ec13-prueba-docs.pdf".into(),
                stored_path:
                    "workspaces/opt-blazer/sessions/s1/artifacts/bf99a283-ec13-prueba-docs.pdf"
                        .into(),
                mime_type: "application/pdf".into(),
                kind: "pdf".into(),
                size_bytes: 1234,
                preview: None,
                label: Some("prueba-docs.pdf".into()),
                publication_mode: Some("copy".into()),
                ts: "2026-07-08T10:00:02Z".into(),
            },
        ];
        let (_, messages) = protocol_session_from_entries("s1", entries);
        let attachment = messages
            .iter()
            .rev()
            .find_map(|m| m.attachments.first())
            .expect("artifact attachment present");
        assert!(
            attachment
                .relative_path
                .as_deref()
                .is_some_and(|p| p.contains("/artifacts/")),
            "artifact attachments must carry their stored path so the client routes to /api/artifacts, got {:?}",
            attachment.relative_path
        );
        assert_eq!(
            attachment.name, "prueba-docs.pdf",
            "display name must be the label, not the uuid-prefixed filename"
        );
    }

    #[test]
    fn artifact_without_label_falls_back_to_original_name() {
        let entries = vec![
            SessionEntry::Assistant {
                content: "hecho".into(),
                ts: "2026-07-08T10:00:01Z".into(),
                thinking: None,
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
            SessionEntry::Artifact {
                artifact_id: "a1".into(),
                original_name: "salida.txt".into(),
                stored_path: "workspaces/w/sessions/s1/artifacts/salida.txt".into(),
                mime_type: "text/plain".into(),
                kind: "doc".into(),
                size_bytes: 10,
                preview: None,
                label: None,
                publication_mode: None,
                ts: "2026-07-08T10:00:02Z".into(),
            },
        ];
        let (_, messages) = protocol_session_from_entries("s1", entries);
        let attachment = messages
            .iter()
            .rev()
            .find_map(|m| m.attachments.first())
            .expect("artifact attachment present");
        assert_eq!(attachment.name, "salida.txt");
    }

    // Live bug (06-12, web chat): the notebook was saved as
    // `M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en
    // simulación).ipynb__Opci_n_B__validado_en_simulaci_n_`. The label carried
    // the extension mid-name, and the stored name's tail (the sanitised rest of
    // the label) was read as the extension and glued on behind it.
    #[test]
    fn an_artifact_whose_label_holds_the_extension_mid_name_downloads_with_one() {
        let entries = vec![
            SessionEntry::Assistant {
                content: "te dejo el cuaderno".into(),
                ts: "2026-12-06T10:00:01Z".into(),
                thinking: None,
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
            SessionEntry::Artifact {
                artifact_id: "3f1c2a90".into(),
                original_name:
                    "3f1c2a90-M11_EC_ejercicio_LLM_alumno.ipynb__Opci_n_B__validado_en_simulaci_n_"
                        .into(),
                stored_path: "workspaces/ws/sessions/s1/artifacts/3f1c2a90-M11_EC_ejercicio_LLM_alumno.ipynb__Opci_n_B__validado_en_simulaci_n_".into(),
                mime_type: "application/octet-stream".into(),
                kind: "code".into(),
                size_bytes: 4096,
                preview: None,
                label: Some(
                    "M11_EC_ejercicio_LLM_alumno.ipynb (Opción B, validado en simulación)".into(),
                ),
                publication_mode: Some("copy".into()),
                ts: "2026-12-06T10:00:02Z".into(),
            },
        ];
        let (_, messages) = protocol_session_from_entries("s1", entries);
        let attachment = messages
            .iter()
            .rev()
            .find_map(|m| m.attachments.first())
            .expect("artifact attachment present");
        assert_eq!(
            attachment.name,
            "M11_EC_ejercicio_LLM_alumno (Opción B, validado en simulación).ipynb",
            "the wire name drives a.download: one extension, at the end"
        );
    }

    fn uploaded_image(ts: &str) -> SessionEntry {
        SessionEntry::Attachment {
            file_id: "f1".into(),
            original_name: "image.png".into(),
            stored_path: "workspaces/w/assets/f1-image.png".into(),
            mime_type: "image/png".into(),
            kind: "image".into(),
            size_bytes: 10,
            preview: None,
            ts: ts.into(),
        }
    }

    // Live bug (2026-09-29, web): pasting an image uploads it at once, and
    // the upload lands in the transcript before any message. A reload in
    // that window (the web reloads the open chat on every reconnect) showed
    // the upload as an empty message of its own, named the chat "New
    // conversation", and the real message then arrived as a second bubble.
    #[test]
    fn an_upload_not_yet_sent_is_not_a_message() {
        let (_, messages) =
            protocol_session_from_entries("s1", vec![uploaded_image("2026-09-29T00:08:18Z")]);
        assert!(messages.is_empty(), "{messages:?}");
    }

    #[test]
    fn a_sent_upload_rides_on_its_message_and_names_the_chat() {
        let (session, messages) = protocol_session_from_entries(
            "s1",
            vec![
                uploaded_image("2026-09-29T00:08:18Z"),
                SessionEntry::User {
                    content: "investiga subtítulos".into(),
                    ts: "2026-09-29T00:08:27Z".into(),
                    kind: None,
                },
            ],
        );
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert_eq!(messages[0].attachments.len(), 1);
        assert_eq!(session.name, "investiga subtítulos");
    }
}

/// Design point 5 (2026-09-28): a reload must keep the compaction markers.
/// `protocol_session_from_entries` used to drop `SessionEntry::Compaction`
/// entirely (matched into `=> {}`), so a session reloaded from disk (the
/// path used whenever the history cache is missing or stale) showed no
/// marker at all — the model's history had shrunk but the user's transcript
/// looked untouched by anything.
#[cfg(test)]
mod compaction_reload_marker_tests {
    use super::*;
    use crate::context_metrics::CompactionLevel;

    fn report(rung: CompactionLevel) -> CompactionReport {
        CompactionReport {
            rung,
            trigger: CompactionTrigger::Threshold,
            messages_before: 40,
            messages_after: 10,
            tokens_before: 182_000,
            tokens_after: 41_000,
            dropped: "30 mensajes reemplazados por un resumen".to_string(),
            error: None,
        }
    }

    #[test]
    fn compaction_entry_with_report_becomes_a_tagged_marker_message() {
        for rung in [
            CompactionLevel::Auto,
            CompactionLevel::Micro,
            CompactionLevel::Emergency,
        ] {
            let entries = vec![SessionEntry::Compaction {
                summary: "resumen de la sesión".to_string(),
                part: 1,
                ts: "2026-09-28T10:00:00Z".into(),
                rung: Some(rung),
                trigger: Some(CompactionTrigger::Threshold),
                report: Some(report(rung)),
                replay_history: None,
            }];
            let (_, messages) = protocol_session_from_entries("s1", entries);
            assert_eq!(
                messages.len(),
                1,
                "rung {:?}: a Compaction entry must produce exactly one marker message",
                rung
            );
            let marker = &messages[0];
            assert!(
                matches!(marker.role, MessageRole::System),
                "rung {:?}: marker must be a System-role message, like the live one",
                rung
            );
            assert_eq!(marker.kind.as_deref(), Some("compaction"));
            let tag = match rung {
                CompactionLevel::Auto => "auto",
                CompactionLevel::Micro => "micro",
                CompactionLevel::Emergency => "emergency",
            };
            assert!(
                marker.content.starts_with(&format!("[Compactado:{tag}]")),
                "rung {:?}: content must carry the rung-tagged marker, got {:?}",
                rung,
                marker.content
            );
            assert!(marker.content.contains("182") && marker.content.contains("41"));
            assert!(
                marker
                    .content
                    .contains("30 mensajes reemplazados por un resumen"),
                "rung {:?}: expanded body must show what the report says was dropped, got {:?}",
                rung,
                marker.content
            );
        }
    }

    /// Entries written before the redesign have no `rung`/`report` — the
    /// reload path must still surface something instead of silently eating
    /// them, using the pre-redesign shape so older sessions render unchanged.
    #[test]
    fn legacy_compaction_entry_without_report_keeps_old_marker_shape() {
        let entries = vec![SessionEntry::Compaction {
            summary: "resumen antiguo".to_string(),
            part: 1,
            ts: "2026-01-01T00:00:00Z".into(),
            rung: None,
            trigger: None,
            report: None,
            replay_history: None,
        }];
        let (_, messages) = protocol_session_from_entries("s1", entries);
        assert_eq!(messages.len(), 1);
        let marker = &messages[0];
        assert!(matches!(marker.role, MessageRole::System));
        assert_eq!(marker.kind.as_deref(), Some("compaction"));
        assert_eq!(marker.content, "[Compactado]\nresumen antiguo");
    }

    /// Micro/Emergency rungs never produce prose (`summary` is empty on
    /// disk) — the marker must still be non-empty and carry the report.
    #[test]
    fn prune_rung_with_empty_summary_still_renders_from_the_report() {
        let entries = vec![SessionEntry::Compaction {
            summary: String::new(),
            part: 2,
            ts: "2026-09-28T10:05:00Z".into(),
            rung: Some(CompactionLevel::Emergency),
            trigger: Some(CompactionTrigger::Overflow),
            report: Some(report(CompactionLevel::Emergency)),
            replay_history: None,
        }];
        let (_, messages) = protocol_session_from_entries("s1", entries);
        let marker = &messages[0];
        assert!(marker.content.starts_with("[Compactado:emergency]"));
        assert!(!marker.content.trim().is_empty());
    }
}

#[cfg(test)]
mod index_title_reconcile_tests {
    use super::*;

    fn tmp_dir() -> PathBuf {
        let dir = blazer_common::machine_guard::unique_temp_dir("blazer-reconcile");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_session_with_meta(dir: &Path, id: &str, title: &str) {
        let path = session_file_path(dir, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let meta = serde_json::to_string(&SessionEntry::SessionMeta {
            title: Some(title.to_string()),
            preview: Some("un preview real".into()),
            mode: None,
            ephemeral: None,
            title_locked: None,
            model: None,
            provider_id: None,
            ts: "2026-07-01T00:00:00Z".into(),
        })
        .unwrap();
        std::fs::write(&path, format!("{meta}\n")).unwrap();
    }

    fn index_entry(id: &str, title: Option<&str>) -> SessionIndexEntry {
        SessionIndexEntry {
            id: id.to_string(),
            title: title.map(str::to_string),
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "2026-07-01T00:00:00Z".into(),
            last_updated: "2026-07-01T00:00:00Z".into(),
        }
    }

    // A failed title attempt in the TUI writes a preview with no title. Only a
    // SessionMeta title may count as "generated", or the auto-namer would stop
    // for good after one failure.
    #[test]
    fn a_preview_without_a_title_does_not_mark_the_session_generated() {
        let dir = tmp_dir();
        let id = "preview-only";
        let path = session_file_path(&dir, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let meta = serde_json::to_string(&SessionEntry::SessionMeta {
            title: None,
            preview: Some("un resumen".into()),
            mode: None,
            ephemeral: None,
            title_locked: None,
            model: None,
            provider_id: None,
            ts: "2026-07-01T00:00:00Z".into(),
        })
        .unwrap();
        std::fs::write(&path, format!("{meta}\n")).unwrap();
        assert!(!session_has_generated_meta(&dir, id));
        std::fs::remove_dir_all(&dir).ok();
    }

    // Sessions named during the broken-apply era have a real SessionMeta title
    // in the .jsonl but a default title in the index — and because
    // session_has_generated_meta() sees the jsonl meta, the auto-namer skips
    // them FOREVER. The reconcile adopts the jsonl title into the index.
    #[test]
    fn adopts_jsonl_meta_title_into_default_titled_index_entries() {
        let dir = tmp_dir();
        write_session_with_meta(&dir, "poisoned", "Diseño del hypercar");
        write_session_with_meta(&dir, "healthy", "Título que no debe usarse");
        let index = vec![
            index_entry("poisoned", Some("Blazer Session")),
            index_entry("healthy", Some("Título correcto existente")),
        ];
        std::fs::write(
            dir.join("index.json"),
            serde_json::to_string(&index).unwrap(),
        )
        .unwrap();

        let repaired = reconcile_index_titles_from_meta(&dir).unwrap();

        assert_eq!(repaired, 1, "only the poisoned entry needs repair");
        let after = load_session_index_in_dir(&dir).unwrap();
        let poisoned = after.iter().find(|e| e.id == "poisoned").unwrap();
        assert_eq!(poisoned.title.as_deref(), Some("Diseño del hypercar"));
        assert_eq!(poisoned.preview.as_deref(), Some("un preview real"));
        let healthy = after.iter().find(|e| e.id == "healthy").unwrap();
        assert_eq!(
            healthy.title.as_deref(),
            Some("Título correcto existente"),
            "entries with a real title must not be touched"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn noop_when_nothing_to_repair_or_index_missing() {
        let dir = tmp_dir();
        assert_eq!(reconcile_index_titles_from_meta(&dir).unwrap(), 0);
        // Entry with default title but no jsonl meta either: left alone.
        let index = vec![index_entry("no-meta", Some("Blazer Session"))];
        std::fs::write(
            dir.join("index.json"),
            serde_json::to_string(&index).unwrap(),
        )
        .unwrap();
        assert_eq!(reconcile_index_titles_from_meta(&dir).unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod asset_dir_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn asset_subdirs_correct_paths() {
        let base = Path::new("/tmp/test_sessions");
        let id = "sess-123";
        assert_eq!(
            session_asset_dir(base, id, AssetKind::User),
            base.join("sess-123/assets/user")
        );
        assert_eq!(
            session_asset_dir(base, id, AssetKind::ComputerUse),
            base.join("sess-123/assets/computer_use")
        );
        assert_eq!(
            session_asset_dir(base, id, AssetKind::Browser),
            base.join("sess-123/assets/browser")
        );
        assert_eq!(
            session_asset_dir(base, id, AssetKind::Adb),
            base.join("sess-123/assets/adb")
        );
        assert_eq!(
            session_asset_dir(base, id, AssetKind::System),
            base.join("sess-123/assets/system")
        );
    }

    #[test]
    fn is_safe_session_id_accepts_uuids_rejects_traversal() {
        assert!(is_safe_session_id("550e8400-e29b-41d4-a716-446655440000"));
        assert!(is_safe_session_id("sess_abc-123.v2"));
        assert!(!is_safe_session_id(""));
        assert!(!is_safe_session_id("."));
        assert!(!is_safe_session_id(".."));
        assert!(!is_safe_session_id("../../etc"));
        assert!(!is_safe_session_id("a/b"));
        assert!(!is_safe_session_id("a\\b"));
        assert!(!is_safe_session_id("bad id"));
    }

    #[test]
    fn session_index_writes_are_atomic_and_parseable() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();
        let index_path = base.join("index.json");

        // Two upserts + one removal exercise both write paths.
        update_session_index_in_dir(base, "sess-a", Some("/proj"), Some("A"), None, None).unwrap();
        update_session_index_in_dir(base, "sess-b", Some("/proj"), Some("B"), None, None).unwrap();
        remove_from_session_index_in_dir(base, "sess-a").unwrap();

        // The file is complete, valid JSON — never a truncated half-write.
        let entries = load_session_index_in_dir(base).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "sess-b");

        // No leftover temp file from the atomic rename.
        assert!(
            !index_path.with_extension("json.tmp").exists(),
            "atomic write must not leave a .tmp file behind"
        );
    }

    #[test]
    fn appending_a_message_moves_the_index_last_updated() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();
        let mut store = SessionStore::new_in_dir(base, "sess-msg").unwrap();
        store
            .append(&SessionEntry::User {
                content: "hola".into(),
                ts: now_ts(),
                kind: None,
            })
            .unwrap();
        // Pin the stamp to a past moment so the next message has to move it.
        let index_path = base.join("index.json");
        let mut entries = load_session_index_in_dir(base).unwrap();
        entries[0].last_updated = "2000-01-01T00:00:00+00:00".into();
        write_index_atomic(&index_path, &entries).unwrap();

        store
            .append(&SessionEntry::Assistant {
                content: "buenas".into(),
                thinking: None,
                ts: now_ts(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();

        let entries = load_session_index_in_dir(base).unwrap();
        assert_ne!(entries[0].last_updated, "2000-01-01T00:00:00+00:00");
    }

    #[test]
    fn a_corrupt_index_is_not_overwritten_by_a_writer() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();
        let index_path = base.join("index.json");
        let broken = "[{\"id\": \"sess-a\", trunc";
        std::fs::write(&index_path, broken).unwrap();

        assert!(update_session_index_in_dir(base, "sess-b", None, Some("B"), None, None).is_err());
        assert!(remove_from_session_index_in_dir(base, "sess-a").is_err());
        assert!(delete_session_in_dir(base, "sess-a").is_err());

        // The file is exactly as it was: no writer replaced it with an empty list.
        assert_eq!(std::fs::read_to_string(&index_path).unwrap(), broken);
    }

    #[test]
    fn concurrent_index_writers_keep_every_entry() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path().to_path_buf();
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let base = base.clone();
                std::thread::spawn(move || {
                    update_session_index_in_dir(
                        &base,
                        &format!("sess-{i:02}"),
                        None,
                        Some(&format!("Titulo {i}")),
                        None,
                        None,
                    )
                    .unwrap();
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }

        let entries = load_session_index_in_dir(&base).unwrap();
        assert_eq!(entries.len(), 16, "a racing writer dropped entries");
    }

    #[test]
    fn a_stored_title_is_shown_as_written_not_sanitized() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();
        let mut store = SessionStore::new_in_dir(base, "sess-title").unwrap();
        store.append_locked_title("E:fenixspikesrune-deck").unwrap();

        let (session, _) = load_protocol_session(base, "sess-title")
            .unwrap()
            .unwrap();
        assert_eq!(session.name, "E:fenixspikesrune-deck");
    }

    // Reported live 2026-07-01: a web chat session created inside project
    // "zorro" never showed up under that project's session list — it stayed
    // in the flat top-level list forever, even after main.rs's own
    // "encapsulate under project" call explicitly passed project_dir=Some("zorro").
    // Root cause: this function only set project_dir when CREATING a fresh
    // entry — an update to an EXISTING entry silently dropped whatever
    // project_dir was passed, unlike title/preview which do update. Any
    // earlier write (e.g. the ephemeral→permanent promotion path, which uses
    // project_dir for an unrelated purpose — the session's own workspace
    // path) created the entry first, permanently locking out the real slug.
    #[test]
    fn updating_an_existing_entry_still_applies_a_new_project_dir() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();

        // First write (e.g. ephemeral→permanent promotion) creates the entry
        // with an unrelated project_dir value.
        update_session_index_in_dir(
            base,
            "sess-zorro",
            Some("/some/workspace/path"),
            None,
            None,
            None,
        )
        .unwrap();

        // Later write (e.g. "encapsulate under project") tries to set the
        // real project slug on the SAME, already-existing entry.
        update_session_index_in_dir(base, "sess-zorro", Some("zorro"), None, None, None).unwrap();

        let entries = load_session_index_in_dir(base).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].project_dir.as_deref(),
            Some("zorro"),
            "project_dir must be updatable on an existing entry, not just set at creation"
        );
    }

    // Live 2026-07-13: a session correctly filed under "film-making" jumped out
    // into "Recientes". Root cause is the REVERSE order of the test above — the
    // real slug is written first (session created inside the project), then the
    // promotion/metadata path writes the session's WORKSPACE PATH, which used
    // to clobber the slug. A path is not a slug, so it must never overwrite one.
    #[test]
    fn a_path_shaped_project_dir_never_clobbers_a_real_slug() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();

        // Correctly filed under the project.
        update_session_index_in_dir(base, "s1", Some("film-making"), Some("Saludo"), None, None)
            .unwrap();

        // A later update carries the session's workspace path + a new title.
        let workspace_path = "/opt/blazer/data/worktrees/workspaces/opt-blazer/sessions/79872313";
        update_session_index_in_dir(
            base,
            "s1",
            Some(workspace_path),
            Some("Saludo v2"),
            None,
            None,
        )
        .unwrap();

        let entries = load_session_index_in_dir(base).unwrap();
        let s1 = entries.iter().find(|e| e.id == "s1").unwrap();
        assert_eq!(
            s1.project_dir.as_deref(),
            Some("film-making"),
            "a path-shaped project_dir must not clobber the real slug"
        );
        assert_eq!(
            s1.title.as_deref(),
            Some("Saludo v2"),
            "the title still updates"
        );

        // And a brand-new entry whose only project_dir is a path starts with no
        // project (None), never with the garbage path.
        update_session_index_in_dir(base, "s2", Some(workspace_path), Some("otra"), None, None)
            .unwrap();
        let s2 = entries_after(base, "s2");
        assert_eq!(s2.project_dir, None);
    }

    fn entries_after(base: &Path, id: &str) -> SessionIndexEntry {
        load_session_index_in_dir(base)
            .unwrap()
            .into_iter()
            .find(|e| e.id == id)
            .unwrap()
    }
}

#[cfg(test)]
mod title_sanitizer_tests {
    use super::*;

    #[test]
    fn strips_special_chars_and_bracketed_meta_to_plain_text() {
        // Observed in the field: the naming model leaked its own self-commentary
        // ("(5 words) - Good.") into the TITLE. Titles must be plain text only.
        assert_eq!(
            sanitize_session_title("Download Error Explanation (5 words) - Good.").as_deref(),
            Some("Download Error Explanation Good")
        );
        // dashes, underscores, asterisks, colons → gone (replaced by spaces)
        assert_eq!(
            sanitize_session_title("Fix bug_in *core* module: done").as_deref(),
            Some("Fix bug in core module done")
        );
    }

    #[test]
    fn preserves_unicode_letters_digits_and_spaces() {
        assert_eq!(
            sanitize_session_title("Configuración del Módulo 3").as_deref(),
            Some("Configuración del Módulo 3")
        );
    }

    #[test]
    fn rejects_when_nothing_plain_remains() {
        assert_eq!(sanitize_session_title("*** --- ___"), None);
    }

    #[test]
    fn still_rejects_template_placeholders() {
        assert!(sanitize_session_title("<TITLE>2-6 word title</TITLE>").is_none());
    }

    #[test]
    fn rejects_generic_session_titles() {
        assert!(sanitize_session_title("Blazer Session").is_none());
        assert!(sanitize_session_title("Blazer Session 23:03").is_none());
        assert!(sanitize_session_title("Sin título").is_none());
    }
}

#[cfg(test)]
mod locked_title_tests {
    use super::*;

    #[test]
    fn append_locked_title_persists_lock() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "550e8400-e29b-41d4-a716-446655440000";
        let mut store = SessionStore::new_in_dir(dir.path(), session_id).unwrap();

        // First, create a session start entry
        store
            .append(&SessionEntry::SessionStart {
                session_id: session_id.to_string(),
                project_dir: None,
                ts: now_ts(),
            })
            .unwrap();

        // Now append a locked title
        store.append_locked_title("My Custom Title").unwrap();

        // Verify the locked title is detected
        assert!(session_has_locked_title(dir.path(), session_id));
    }

    #[test]
    fn session_without_lock_is_not_locked() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "550e8400-e29b-41d4-a716-446655440001";
        let mut store = SessionStore::new_in_dir(dir.path(), session_id).unwrap();

        store
            .append(&SessionEntry::SessionStart {
                session_id: session_id.to_string(),
                project_dir: None,
                ts: now_ts(),
            })
            .unwrap();

        // Append a regular (non-locked) title
        store
            .append_metadata(Some("Regular Title"), Some("preview"), None)
            .unwrap();

        // Should NOT be locked
        assert!(!session_has_locked_title(dir.path(), session_id));
    }

    #[test]
    fn append_locked_title_rejects_empty() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "550e8400-e29b-41d4-a716-446655440002";
        let mut store = SessionStore::new_in_dir(dir.path(), session_id).unwrap();

        store
            .append(&SessionEntry::SessionStart {
                session_id: session_id.to_string(),
                project_dir: None,
                ts: now_ts(),
            })
            .unwrap();

        // Empty title should be a no-op
        store.append_locked_title("  ").unwrap();
        assert!(!session_has_locked_title(dir.path(), session_id));
    }
}

#[cfg(test)]
mod blazer_dir_tests {
    use super::blazer_dir;
    use crate::test_support::{blazer_home_guard, with_blazer_home_pinned, without_blazer_home};
    use std::path::PathBuf;

    /// The suite wrote the real `~/.blazer` for months (sub-agent files, a
    /// `client.toml` at 01:07). In a build under test, the root has to be a
    /// temp directory, and the same one every time so a write is found again.
    #[test]
    fn a_test_build_never_points_the_blazer_dir_at_the_real_home() {
        let (dir, again) = without_blazer_home(|| (blazer_dir(), blazer_dir()));
        let real = dirs::home_dir()
            .expect("a home directory")
            .join(".blazer");
        assert_ne!(dir, real, "the suite must not write the real ~/.blazer");
        assert!(
            dir.starts_with(std::env::temp_dir()),
            "{dir:?} lives under the system temp directory"
        );
        assert_eq!(dir, again, "one root for the whole process");
    }

    /// A test that pins its own root still wins: the barrier is a default, not
    /// a cage.
    #[test]
    fn a_pinned_blazer_home_still_wins_over_the_barrier() {
        let guard = blazer_home_guard();
        assert_eq!(blazer_dir(), guard.path());
    }

    /// One reading of what the barrier promises.
    struct BarrierPicture {
        /// The folder `blazer_dir()` answers: the barrier's under test.
        here: PathBuf,
        /// The person's own `~/.blazer`, which nothing of ours may touch.
        real: PathBuf,
        /// Every path of ours under `here`, with the name the guard reports.
        paths: Vec<(&'static str, PathBuf)>,
        /// The log folder a running command keeps, which under test does not
        /// follow `here` (see `machine_guard::scratch_dir`).
        scratch: PathBuf,
    }

    /// What the barrier promises, read in one go: where a build under test says
    /// `~/.blazer` is, and every path this crate keeps under it.
    ///
    /// These are several reads of `BLAZER_HOME` and `HOME`, two globals a
    /// sibling test moves while it runs: one for `here`, one inside
    /// `tool_output_log::output_dir`, one inside `memory::resolve_scope_dir` and
    /// one in `dirs::home_dir`. A pin landing between them is a picture that
    /// contradicts itself, which is the flake the client's guard had on 02-12
    /// (`informe-vibe-lote-50.md`, §1):
    ///
    /// ```text
    /// tool_outputs: "/tmp/blazer-tests-3213909/sessions/…" is not under "/tmp/.tmpYCBYw2"
    /// ```
    ///
    /// So the whole picture is taken inside `without_blazer_home`, which holds
    /// the crate-wide lock every test that pins the home takes: while it is held
    /// `BLAZER_HOME` cannot move, and the picture names one folder. `here` and
    /// `real` used to be read after that lock was dropped.
    fn barrier_picture() -> BarrierPicture {
        without_blazer_home(|| BarrierPicture {
            here: blazer_dir(),
            real: dirs::home_dir()
                .expect("a home directory")
                .join(".blazer"),
            paths: {
                let mut paths = vec![("blazer_dir", blazer_dir())];
                paths.push(("tool_outputs", crate::tool_output_log::output_dir("guard")));
                if let Ok(memory) = crate::tools::memory::resolve_scope_dir("user", None) {
                    paths.push(("memory", memory));
                }
                paths
            },
            scratch: blazer_common::machine_guard::scratch_dir("tmp"),
        })
    }

    /// Every file of Blazer's own that this crate keeps under the person's home
    /// answers inside `blazer_dir()`, which in a build under test is the
    /// barrier's. The list is the guard: a path built with
    /// `home_dir().join(".blazer")` instead lands in the real `~/.blazer`, and
    /// the person's own files are what the suite then reads and writes.
    #[test]
    fn a_test_build_keeps_every_personal_file_out_of_the_real_blazer_dir() {
        let picture = barrier_picture();
        let here = picture.here;
        // The barrier's own place is under the system temp directory, so this
        // is not the person's folder whatever `HOME` says right now.
        assert!(
            here.starts_with(std::env::temp_dir()),
            "the suite must not write the real ~/.blazer: {here:?}"
        );
        for (name, path) in picture.paths {
            assert!(
                path.starts_with(&here),
                "{name}: {path:?} is not under {here:?}"
            );
        }

        // The scratch folder a running command keeps its log in is the one
        // that does not follow `blazer_dir()` under test, and it is the
        // barrier's all the same.
        assert!(
            picture.scratch.starts_with(std::env::temp_dir()),
            "the scratch folder is the barrier's: {:?}",
            picture.scratch
        );
        assert!(
            !picture.scratch.starts_with(&picture.real),
            "the scratch folder is never the person's: {:?}",
            picture.scratch
        );
    }

    /// The picture above has to be taken while no other test can move the home:
    /// a pin that lands between its halves — the folder first, the paths next —
    /// leaves it naming two folders, which is the shape the client's guard had
    /// before lote 50 (`informe-vibe-lote-50.md`, §1):
    ///
    /// ```text
    /// tool_outputs: "/tmp/blazer-tests-3213909/sessions/…" is not under "/tmp/.tmpYCBYw2"
    /// ```
    ///
    /// Siblings pin `BLAZER_HOME` at a folder of their own and let go, over and
    /// over, the way the 151 tests of this crate do while the suite runs in
    /// parallel, and the picture is asked for in the middle of that. A pin that
    /// *ends* cannot hurt a reader that takes the lock — it waits it out — so
    /// what the picture has to survive is the pins that *start*: it takes the
    /// lock once and reads everything inside it, and no picture can then name
    /// the pinned folder.
    ///
    /// With the whole picture inside the lock this is 2.000 cheap readings;
    /// with `here` read after it, the same loop saw the sibling's folder 20
    /// times out of 20 (`informe-vibe-lote-51.md`).
    #[test]
    fn the_barrier_picture_is_never_taken_while_another_test_pins_the_home() {
        use std::sync::atomic::{AtomicBool, Ordering};

        /// Pins that come and go at once: three is what makes the race certain
        /// without turning the test into a scheduling benchmark.
        const SIBLINGS: usize = 3;
        /// Readings asked for while they pin. Cheap: the whole test is a few
        /// hundredths of a second when the picture takes the lock.
        const PICTURES: usize = 2_000;

        let pinned = blazer_common::machine_guard::unique_temp_path("blazer-barrier-pinned");
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let siblings: Vec<_> = (0..SIBLINGS)
                .map(|_| {
                    scope.spawn(|| {
                        while !stop.load(Ordering::Relaxed) {
                            // The pin *is* the lock and the variable: a sibling
                            // test holds them between two of its own readings,
                            // and that is the moment a picture without the lock
                            // is caught in.
                            with_blazer_home_pinned(&pinned, || {});
                        }
                    })
                })
                .collect();
            let mut wrong = Vec::new();
            for _ in 0..PICTURES {
                let picture = barrier_picture();
                if picture.here == pinned {
                    wrong.push(format!(
                        "the picture was taken while another test had BLAZER_HOME pinned: {pinned:?}"
                    ));
                }
                for (name, path) in &picture.paths {
                    if !path.starts_with(&picture.here) {
                        wrong.push(format!("{name}: {path:?} is not under {:?}", picture.here));
                    }
                }
                if !wrong.is_empty() {
                    break;
                }
            }
            stop.store(true, Ordering::Relaxed);
            for sibling in siblings {
                sibling.join().expect("the sibling lets go");
            }
            assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        });
    }
}

#[cfg(test)]
mod subagent_parent_tests {
    use super::subagent_parent_in;

    #[test]
    fn the_parent_comes_from_the_launch_record_in_the_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("child-1");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(
            child.join("agent.json"),
            r#"{"agent_type":"execute","launch":{"parent_session_id":"parent-1"}}"#,
        )
        .unwrap();
        assert_eq!(
            subagent_parent_in(dir.path(), "child-1").as_deref(),
            Some("parent-1")
        );
    }

    #[test]
    fn no_sidecar_no_parent_and_no_path_tricks() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(subagent_parent_in(dir.path(), "missing"), None);
        assert_eq!(subagent_parent_in(dir.path(), "../x"), None);
        assert_eq!(subagent_parent_in(dir.path(), ""), None);
    }
}

#[cfg(test)]
mod parent_session_id_tests {
    use super::*;

    #[test]
    fn session_index_entry_defaults_parent_to_none_and_roundtrips() {
        // Legacy JSON without the field must still deserialize (parent = None).
        let legacy = r#"{"id":"a","project_dir":null,"created_at":"t","last_updated":"t"}"#;
        let e: SessionIndexEntry = serde_json::from_str(legacy).unwrap();
        assert_eq!(e.parent_session_id, None);
        // And a set parent round-trips.
        let mut e2 = e.clone();
        e2.parent_session_id = Some("parent-1".into());
        let s = serde_json::to_string(&e2).unwrap();
        let back: SessionIndexEntry = serde_json::from_str(&s).unwrap();
        assert_eq!(back.parent_session_id.as_deref(), Some("parent-1"));
    }

    #[test]
    fn session_chain_walks_parent_ids_oldest_to_newest() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();
        // Build a chain: a(parent=None) → b(parent=a) → c(parent=b)
        let a = SessionIndexEntry {
            id: "a".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: None,
            origin: None,
            created_at: "t1".into(),
            last_updated: "t1".into(),
        };
        let b = SessionIndexEntry {
            id: "b".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: Some("a".into()),
            origin: None,
            created_at: "t2".into(),
            last_updated: "t2".into(),
        };
        let c = SessionIndexEntry {
            id: "c".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: Some("b".into()),
            origin: None,
            created_at: "t3".into(),
            last_updated: "t3".into(),
        };
        let index = vec![c.clone(), a.clone(), b.clone()]; // intentionally shuffled
        std::fs::write(
            base.join("index.json"),
            serde_json::to_string(&index).unwrap(),
        )
        .unwrap();

        let chain = session_chain_in_dir(base, "c").unwrap();
        let ids: Vec<&str> = chain.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c"], "oldest first");
    }

    #[test]
    fn session_chain_stops_on_cycle() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();
        // Malicious: b → a → b (cycle)
        let a = SessionIndexEntry {
            id: "a".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: Some("b".into()),
            origin: None,
            created_at: "t1".into(),
            last_updated: "t1".into(),
        };
        let b = SessionIndexEntry {
            id: "b".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: Some("a".into()),
            origin: None,
            created_at: "t2".into(),
            last_updated: "t2".into(),
        };
        let index = vec![a, b];
        std::fs::write(
            base.join("index.json"),
            serde_json::to_string(&index).unwrap(),
        )
        .unwrap();

        let chain = session_chain_in_dir(base, "b").unwrap();
        // Should stop, not loop forever — at most 2 entries
        assert!(chain.len() <= 2, "cycle guard must stop traversal");
    }

    #[test]
    fn session_chain_handles_missing_parent_gracefully() {
        let dir = tempfile::TempDir::new().unwrap();
        let base = dir.path();
        let orphan = SessionIndexEntry {
            id: "orphan".into(),
            title: None,
            preview: None,
            project_dir: None,
            agent_slug: None,
            model: None,
            provider_id: None,
            parent_session_id: Some("nonexistent".into()),
            origin: None,
            created_at: "t1".into(),
            last_updated: "t1".into(),
        };
        let index = vec![orphan];
        std::fs::write(
            base.join("index.json"),
            serde_json::to_string(&index).unwrap(),
        )
        .unwrap();

        let chain = session_chain_in_dir(base, "orphan").unwrap();
        assert_eq!(
            chain.len(),
            1,
            "orphan itself is returned even if parent missing"
        );
        assert_eq!(chain[0].id, "orphan");
    }

    #[test]
    fn chain_transcript_concatenates_oldest_to_newest_with_boundary_markers() {
        // Simulate three sheets: grandparent → parent → child.
        // Each sheet has entries; boundaries get a compact-divider marker.
        let gp = vec![
            SessionEntry::User {
                content: "gp1".into(),
                ts: "t1".into(),
                kind: None,
            },
            SessionEntry::Assistant {
                content: "gp2".into(),
                ts: "t2".into(),
                thinking: None,
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
        ];
        let parent = vec![
            SessionEntry::Compaction {
                summary: "summary1".into(),
                part: 1,
                ts: "t3".into(),
                rung: None,
                trigger: None,
                report: None,
                replay_history: None,
            },
            SessionEntry::User {
                content: "p1".into(),
                ts: "t4".into(),
                kind: None,
            },
        ];
        let child = vec![
            SessionEntry::Compaction {
                summary: "summary2".into(),
                part: 2,
                ts: "t5".into(),
                rung: None,
                trigger: None,
                report: None,
                replay_history: None,
            },
            SessionEntry::User {
                content: "c1".into(),
                ts: "t6".into(),
                kind: None,
            },
        ];

        let result = chain_transcript(&[gp, parent, child]);
        // Should be: gp entries, boundary, parent entries, boundary, child entries
        let non_boundary: Vec<&str> = result
            .iter()
            .filter_map(|e| match e {
                SessionEntry::User { content, .. } if !content.starts_with("---") => {
                    Some(content.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(non_boundary, vec!["gp1", "p1", "c1"]);
        // Two boundaries between three sheets
        let dividers: usize = result
            .iter()
            .filter(|e| {
                matches!(e,
                    SessionEntry::User { content, .. } if content.starts_with("---")
                )
            })
            .count();
        assert_eq!(dividers, 2, "two boundaries between three sheets");
    }
}

#[cfg(test)]
mod message_kind_tests {
    use super::*;

    #[test]
    fn an_assistant_entry_written_before_kind_existed_still_loads() {
        let line =
            r#"{"type":"assistant","content":"hola","thinking":null,"ts":"2026-08-01T00:00:00Z"}"#;
        let entry: SessionEntry = serde_json::from_str(line).expect("old sessions must still load");
        match entry {
            SessionEntry::Assistant { kind, content, .. } => {
                assert_eq!(content, "hola");
                assert!(kind.is_none());
            }
            other => panic!("expected an assistant entry, got {other:?}"),
        }
    }

    #[test]
    fn a_user_entry_written_before_kind_existed_still_loads() {
        let line = r#"{"type":"user","content":"hola","ts":"2026-08-01T00:00:00Z"}"#;
        let entry: SessionEntry = serde_json::from_str(line).expect("old sessions must still load");
        match entry {
            SessionEntry::User { kind, .. } => assert!(kind.is_none()),
            other => panic!("expected a user entry, got {other:?}"),
        }
    }

    #[test]
    fn an_injected_message_is_not_something_the_human_said() {
        let entry = SessionEntry::User {
            content: "[Injected] [feedback del revisor] SEARCHABLE — …".to_string(),
            ts: "2026-08-26T15:37:00Z".to_string(),
            kind: Some("injected".to_string()),
        };
        let json = serde_json::to_string(&entry).unwrap();
        let back: SessionEntry = serde_json::from_str(&json).unwrap();
        match back {
            SessionEntry::User { kind, .. } => assert_eq!(kind.as_deref(), Some("injected")),
            other => panic!("expected a user entry, got {other:?}"),
        }
    }

    #[test]
    fn the_kind_survives_a_round_trip() {
        let entry = SessionEntry::Assistant {
            content: "# Informe".to_string(),
            thinking: None,
            ts: "2026-08-26T00:00:00Z".to_string(),
            input_tokens: None,
            output_tokens: None,
            model: None,
            provider: None,
            kind: Some("research_report".to_string()),
        };
        let json = serde_json::to_string(&entry).unwrap();
        let back: SessionEntry = serde_json::from_str(&json).unwrap();
        match back {
            SessionEntry::Assistant { kind, .. } => {
                assert_eq!(kind.as_deref(), Some("research_report"))
            }
            other => panic!("expected an assistant entry, got {other:?}"),
        }
    }

    /// The whole point of persisting the kind: a client that reloads a session
    /// from disk must still be told what kind of message it is reading.
    #[test]
    fn loading_a_session_carries_the_kind_through_to_the_chat_message() {
        let entries = vec![
            SessionEntry::SessionStart {
                session_id: "sess-kind".to_string(),
                project_dir: None,
                ts: "2026-08-26T00:00:00Z".to_string(),
            },
            SessionEntry::User {
                content: "¿alternativas al Mega-Fit?".to_string(),
                ts: "2026-08-26T00:00:01Z".to_string(),
                kind: None,
            },
            SessionEntry::Assistant {
                content: "# Informe".to_string(),
                thinking: None,
                ts: "2026-08-26T00:00:02Z".to_string(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: Some("research_report".to_string()),
            },
        ];

        let (_session, messages) = protocol_session_from_entries("sess-kind", entries);
        let assistant = messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::Assistant))
            .expect("the assistant message must survive the load");
        assert_eq!(assistant.kind.as_deref(), Some("research_report"));
        let user = messages
            .iter()
            .find(|message| matches!(message.role, MessageRole::User))
            .expect("the user message must survive the load");
        assert!(user.kind.is_none());
    }
}

#[cfg(test)]
mod turn_failed_tests {
    use super::*;

    fn user(text: &str, ts: &str) -> SessionEntry {
        SessionEntry::User {
            content: text.to_string(),
            ts: ts.to_string(),
            kind: None,
        }
    }

    fn failed(message: &str, ts: &str) -> SessionEntry {
        SessionEntry::TurnFailed {
            message: message.to_string(),
            ts: ts.to_string(),
        }
    }

    /// 09-12: the red card was the `Error` frame and nothing else, so it died
    /// with the tab that saw it. A reloaded session has to paint the same
    /// card — and it can only do that if the sentence is on disk.
    #[test]
    fn a_failed_turn_keeps_its_sentence_for_whoever_loads_the_session() {
        let entries = vec![
            SessionEntry::SessionStart {
                session_id: "sess-failed".to_string(),
                project_dir: None,
                ts: "2026-12-09T10:00:00Z".to_string(),
            },
            user("mira el fichero", "2026-12-09T10:00:01Z"),
            failed(
                "HTTP 400 Bad Request: messages: roles must alternate",
                "2026-12-09T10:00:20Z",
            ),
        ];

        let (_session, messages) = protocol_session_from_entries("sess-failed", entries);

        assert_eq!(
            messages.len(),
            2,
            "the person's message and the card that explains it: {messages:?}"
        );
        assert_eq!(
            messages[1].kind.as_deref(),
            Some(TURN_FAILED_KIND),
            "the card travels as its own kind, not as an answer"
        );
        assert_eq!(
            messages[1].content,
            "HTTP 400 Bad Request: messages: roles must alternate"
        );
        assert!(
            matches!(messages[0].role, MessageRole::User),
            "the words stay the person's"
        );
    }

    /// A turn that died after writing half an answer keeps that answer: the
    /// card follows it, so the transcript reads answer-then-failure.
    #[test]
    fn a_failure_after_half_an_answer_follows_the_answer() {
        let entries = vec![
            user("y el segundo?", "2026-12-09T10:00:01Z"),
            SessionEntry::Assistant {
                content: "El segundo es".to_string(),
                thinking: None,
                ts: "2026-12-09T10:00:05Z".to_string(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            },
            failed("the provider closed", "2026-12-09T10:00:06Z"),
        ];

        let (_session, messages) = protocol_session_from_entries("sess-half", entries);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[2].kind.as_deref(), Some(TURN_FAILED_KIND));
        assert_eq!(messages[1].content, "El segundo es");
    }

    /// The failure entry is the newest thing in the file, so it is the one an
    /// older build would have skipped — and the one this build must read back.
    #[test]
    fn a_failure_entry_survives_a_round_trip_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), "sess-rt").unwrap();
        store
            .append(&user("hola", "2026-12-09T10:00:01Z"))
            .unwrap();
        store
            .append(&failed("no cabía", "2026-12-09T10:00:02Z"))
            .unwrap();
        drop(store);

        let path = session_file_path(dir.path(), "sess-rt");
        let entries = load_entries_from_path(&path).unwrap();
        assert!(matches!(
            entries.last(),
            Some(SessionEntry::TurnFailed { message, .. }) if message == "no cabía"
        ));
    }
}

#[cfg(test)]
mod delete_session_tests {
    use super::*;

    fn make_session(base: &Path, id: &str) {
        let dir = session_dir(base, id);
        std::fs::create_dir_all(dir.join("state")).unwrap();
        std::fs::write(dir.join("conversation.jsonl"), "{}\n").unwrap();
    }

    fn index_ids(base: &Path) -> Vec<String> {
        load_session_index_in_dir(base)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    }

    #[test]
    fn removes_both_the_directory_and_the_index_entry() {
        // Either half alone leaves the user worse off: a directory with no
        // index entry is invisible but still on disk, and an index entry with
        // no directory is a picker row that fails to open.
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        make_session(base, "aaaaaaaa-0000-0000-0000-000000000001");
        make_session(base, "bbbbbbbb-0000-0000-0000-000000000002");
        update_session_index_in_dir(
            base,
            "aaaaaaaa-0000-0000-0000-000000000001",
            None,
            Some("uno"),
            None,
            None,
        )
        .unwrap();
        update_session_index_in_dir(
            base,
            "bbbbbbbb-0000-0000-0000-000000000002",
            None,
            Some("dos"),
            None,
            None,
        )
        .unwrap();

        let removed = delete_session_in_dir(base, "aaaaaaaa-0000-0000-0000-000000000001").unwrap();

        assert!(removed);
        assert!(!session_dir(base, "aaaaaaaa-0000-0000-0000-000000000001").exists());
        assert_eq!(
            index_ids(base),
            vec!["bbbbbbbb-0000-0000-0000-000000000002".to_string()],
            "the sibling must survive untouched"
        );
        assert!(
            session_dir(base, "bbbbbbbb-0000-0000-0000-000000000002").exists(),
            "deleting one session must not touch another"
        );
    }

    #[test]
    fn deleting_an_unknown_session_reports_that_nothing_happened() {
        // "false" rather than an error: nothing is wrong, there was simply
        // nothing there — and the caller must not claim it deleted something.
        let tmp = tempfile::tempdir().unwrap();
        assert!(
            !delete_session_in_dir(tmp.path(), "cccccccc-0000-0000-0000-000000000003").unwrap()
        );
    }

    #[test]
    fn an_orphaned_index_entry_can_still_be_cleared() {
        // The picker lists the index, so an entry whose directory is already
        // gone is exactly the row a user most wants to delete.
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        update_session_index_in_dir(
            base,
            "dddddddd-0000-0000-0000-000000000004",
            None,
            Some("huerfana"),
            None,
            None,
        )
        .unwrap();
        assert!(delete_session_in_dir(base, "dddddddd-0000-0000-0000-000000000004").unwrap());
        assert!(index_ids(base).is_empty());
    }

    #[test]
    fn a_traversing_id_is_refused_before_it_touches_the_filesystem() {
        let tmp = tempfile::tempdir().unwrap();
        let victim = tmp.path().join("keepme");
        std::fs::create_dir_all(&victim).unwrap();
        for id in ["../keepme", "..", "a/b", ""] {
            assert!(
                delete_session_in_dir(tmp.path(), id).is_err(),
                "{id:?} must be refused"
            );
        }
        assert!(
            victim.exists(),
            "nothing outside the sessions dir may be removed"
        );
    }
}

#[cfg(test)]
mod session_model_pair_tests {
    use super::*;

    fn write_raw_entries(dir: &Path, id: &str, lines: &[&str]) {
        let path = session_file_path(dir, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    }

    /// The commit co-author switch belongs to the session: switched off, it
    /// stays off when the session is reopened, and the last answer wins.
    #[test]
    fn the_coauthor_switch_is_read_back_from_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let session = "con-coautor";
        assert_eq!(
            load_session_coauthor_in_dir(dir.path(), session),
            None,
            "a session that never said keeps the runtime default"
        );

        let mut store = SessionStore::new_in_dir(dir.path(), session).unwrap();
        store.append_coauthor(true).unwrap();
        assert_eq!(load_session_coauthor_in_dir(dir.path(), session), Some(true));
        store.append_coauthor(false).unwrap();
        assert_eq!(
            load_session_coauthor_in_dir(dir.path(), session),
            Some(false),
            "the last answer is the one that counts"
        );
    }

    // A file written before sessions carried a model has no `model` or
    // `provider_id`; it must load with `None`, not fail to deserialize.
    #[test]
    fn a_session_without_a_model_loads_with_none() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "old-session",
            &[r#"{"type":"session_meta","title":"Vieja","ts":"2026-07-01T00:00:00Z"}"#],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "old-session");
        assert_eq!(pair.model, None);
        assert_eq!(pair.provider_id, None);
    }

    // A ChatGPT conversation written by a build that never recorded the pair
    // in its `session_meta` still names the model on every answer. 03-12 it
    // came back as the server's default («Esta sesión no guardaba modelo; se
    // usará inkling-2-mini»), so the last answer is the only witness left and
    // it is worth more than the install's default.
    #[test]
    fn a_transcript_without_a_pair_in_its_meta_is_read_from_its_answers() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "sin-pareja",
            &[
                r#"{"type":"session_meta","title":"Vieja","ts":"2026-09-22T16:29:19Z"}"#,
                r#"{"type":"user","content":"hola","ts":"2026-09-22T16:29:20Z"}"#,
                r#"{"type":"assistant","content":"buenas","ts":"2026-09-22T16:29:26Z","model":"gpt-6.2-sol","provider":"chatgpt"}"#,
            ],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "sin-pareja");
        assert_eq!(
            pair.model.as_deref(),
            Some("gpt-6.2-sol"),
            "the last answer names the model the session was on"
        );
        assert_eq!(pair.provider_id.as_deref(), Some("chatgpt"));
    }

    /// The real session 937993ab, trimmed: the metadata says `local`, and the
    /// answers say `chatgpt` until a broken build started stamping the server's
    /// active provider on every row.
    ///
    /// Reopening it sent (`gpt-6.2-sol`, `local`) back, the relay respected the
    /// pair, and llama-server — which answers to any model name — replied as if
    /// it were sol. `local` cannot have run `gpt-6.2-sol`, and the transcript
    /// says who did.
    #[test]
    fn a_broken_local_pair_is_repaired_from_the_transcript() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "937993ab",
            &[
                r#"{"type":"session_meta","title":"Plan de inferencia en servidor","ts":"2026-12-03T10:02:00Z"}"#,
                r#"{"type":"session_meta","model":"gpt-6.2-sol","provider_id":"local","ts":"2026-12-03T10:02:01Z"}"#,
                r#"{"type":"user","content":"sigues?","ts":"2026-12-03T11:07:32Z"}"#,
                r#"{"type":"assistant","content":"claro","ts":"2026-12-03T11:07:40Z","model":"gpt-6.2-sol","provider":"chatgpt"}"#,
                r#"{"type":"assistant","content":"claro, sigo","ts":"2026-12-03T11:08:10Z","model":"gpt-6.2-sol","provider":"chatgpt"}"#,
                r#"{"type":"assistant","content":"como sol","ts":"2026-12-03T11:09:01Z","model":"gpt-6.2-sol","provider":"local"}"#,
            ],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "937993ab");
        assert_eq!(pair.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(
            pair.provider_id.as_deref(),
            Some("chatgpt"),
            "the last provider that really answered with that model, not the one \
             a broken writer stamped"
        );
    }

    /// The same repair for a transcript written before the box had a neutral
    /// name: the metadata carries the id an older installation wrote, and the
    /// transcript still says who really answered with that model.
    #[test]
    fn a_pair_naming_the_old_provider_id_is_repaired_like_the_local_one() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "de-antes",
            &[
                // blazer-lint: private-name: the id an older install wrote
                r#"{"type":"session_meta","model":"gpt-6.2-sol","provider_id":"aura","ts":"2026-11-20T10:02:01Z"}"#,
                r#"{"type":"user","content":"sigues?","ts":"2026-11-20T11:07:32Z"}"#,
                r#"{"type":"assistant","content":"claro","ts":"2026-11-20T11:07:40Z","model":"gpt-6.2-sol","provider":"chatgpt"}"#,
            ],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "de-antes");
        assert_eq!(pair.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(
            pair.provider_id.as_deref(),
            Some("chatgpt"),
            "a pair naming the box says as little about who ran as one naming `local`"
        );
    }

    /// The old name is a whole id, not a prefix: `localhost` is a provider
    /// somewhere, and treating it as this one would rewrite a pair nobody
    /// asked about.
    #[test]
    fn only_the_whole_old_id_is_the_model_agnostic_provider() {
        assert!(is_model_agnostic_provider(MODEL_AGNOSTIC_PROVIDER_ID));
        assert!(is_model_agnostic_provider("aura")); // blazer-lint: private-name: the old id
        assert!(!is_model_agnostic_provider("localhost"));
        assert!(!is_model_agnostic_provider("chatgpt"));
        assert!(!is_model_agnostic_provider(""));
    }

    /// Nothing in the transcript says who ran it: the pair stays as recorded.
    /// Guessing here is what the person's selector is for.
    #[test]
    fn a_local_pair_with_no_witness_is_left_as_recorded() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "sin-testigo",
            &[
                r#"{"type":"session_meta","model":"gpt-6.2-sol","provider_id":"local","ts":"2026-12-03T10:02:01Z"}"#,
                r#"{"type":"assistant","content":"hola","ts":"2026-12-03T10:03:00Z","model":"gpt-6.2-sol","provider":"local"}"#,
            ],
        );
        let pair = load_session_model_pair_in_dir(dir.path(), "sin-testigo");
        assert_eq!(pair.provider_id.as_deref(), Some("local"));
    }

    /// A pair is recovered whole: a line that names only the model must not be
    /// completed with a provider from a line written before it.
    #[test]
    fn a_pair_is_never_mixed_from_two_lines() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "mitades",
            &[
                r#"{"type":"session_meta","model":"inkling-2-mini","provider_id":"local","ts":"2026-12-01T10:00:00Z"}"#,
                r#"{"type":"session_meta","model":"gpt-6.2-sol","ts":"2026-12-02T10:00:00Z"}"#,
            ],
        );
        let pair = load_session_model_pair_in_dir(dir.path(), "mitades");
        assert_eq!(
            pair.model.as_deref(),
            Some("gpt-6.2-sol"),
            "the last model named wins"
        );
        assert_eq!(
            pair.provider_id, None,
            "and it does not inherit the provider of a different model: {pair:?}"
        );
    }

    #[test]
    fn a_session_keeps_the_last_model_and_provider() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "subject",
            &[
                r#"{"type":"session_meta","model":"first-model","provider_id":"first-provider","ts":"2026-07-01T00:00:00Z"}"#,
                r#"{"type":"session_meta","model":"last-model","provider_id":"last-provider","ts":"2026-07-01T00:01:00Z"}"#,
            ],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "subject");
        assert_eq!(pair.model.as_deref(), Some("last-model"));
        assert_eq!(pair.provider_id.as_deref(), Some("last-provider"));
    }

    // Title/mode lines are written long after the pair. They carry neither
    // field, and must not wipe what the pair entry recorded.
    #[test]
    fn changing_the_model_does_not_touch_title_preview_or_mode() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let mut store = SessionStore::new_in_dir(base, "subject").unwrap();

        store.append_model_pair("openai", "first-model").unwrap();
        store
            .append_metadata(Some("Título"), Some("un preview"), Some("plan"))
            .unwrap();
        store.append_model_pair("anthropic", "second-model").unwrap();

        let pair = load_session_model_pair_in_dir(base, "subject");
        assert_eq!(pair.model.as_deref(), Some("second-model"));
        assert_eq!(pair.provider_id.as_deref(), Some("anthropic"));

        let (session, _) = load_protocol_session(base, "subject").unwrap().unwrap();
        assert_eq!(session.name, "Título");
        assert_eq!(session.preview.as_deref(), Some("un preview"));
        assert_eq!(session.mode, "plan");
    }

    /// 03-12: dos sesiones hechas con ChatGPT se reabrieron con Inkling («Esta
    /// sesión no guardaba modelo; se usará inkling-2-mini»). Su `session_meta`
    /// no llevaba la pareja, pero cada respuesta dice con qué modelo se
    /// escribió: la última manda antes que el modelo por defecto.
    #[test]
    fn a_session_without_a_pair_keeps_the_model_of_its_last_answer() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "chatgpt-session",
            &[
                r#"{"type":"session_meta","title":"Plan de inferencia","ts":"2026-12-02T17:07:50Z"}"#,
                r#"{"type":"assistant","content":"hola","model":"gpt-6.1-terra","provider":"chatgpt","ts":"2026-12-02T17:08:00Z"}"#,
                r#"{"type":"assistant","content":"y esto","model":"gpt-6.2-sol","provider":"chatgpt","ts":"2026-12-02T17:09:00Z"}"#,
            ],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "chatgpt-session");
        assert_eq!(pair.model.as_deref(), Some("gpt-6.2-sol"), "the last answer");
        assert_eq!(pair.provider_id.as_deref(), Some("chatgpt"));
    }

    /// La pareja que la persona eligió con `/model` manda: es una decisión, y
    /// una respuesta posterior no la reescribe.
    #[test]
    fn the_pair_the_person_picked_outranks_the_answers() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "chosen",
            &[
                r#"{"type":"session_meta","model":"gpt-6.2-sol","provider_id":"chatgpt","ts":"2026-12-02T17:07:50Z"}"#,
                r#"{"type":"assistant","content":"hola","model":"gpt-6.2-sol","provider":"local","ts":"2026-12-02T17:08:00Z"}"#,
            ],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "chosen");
        assert_eq!(pair.provider_id.as_deref(), Some("chatgpt"), "the person's choice");
    }

    /// Media pareja se completa con la respuesta, y solo con la mitad que falta.
    #[test]
    fn a_half_pair_is_completed_by_the_answer_that_named_both() {
        let dir = tempfile::tempdir().unwrap();
        write_raw_entries(
            dir.path(),
            "half",
            &[
                r#"{"type":"session_meta","model":"gpt-6.2-sol","ts":"2026-12-02T17:07:50Z"}"#,
                r#"{"type":"assistant","content":"hola","model":"otro-modelo","provider":"chatgpt","ts":"2026-12-02T17:08:00Z"}"#,
            ],
        );

        let pair = load_session_model_pair_in_dir(dir.path(), "half");
        assert_eq!(pair.model.as_deref(), Some("gpt-6.2-sol"), "the model was recorded");
        assert_eq!(
            pair.provider_id.as_deref(),
            Some("chatgpt"),
            "the provider comes from the answer"
        );
    }

    #[test]
    fn the_index_carries_the_pair() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();

        update_session_index_pair_in_dir(base, "subject", Some("openai"), Some("gpt-x")).unwrap();

        let entries = load_session_index_in_dir(base).unwrap();
        let entry = entries.iter().find(|e| e.id == "subject").unwrap();
        assert_eq!(entry.model.as_deref(), Some("gpt-x"));
        assert_eq!(entry.provider_id.as_deref(), Some("openai"));
    }

    #[test]
    fn the_index_keeps_the_last_pair() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();

        update_session_index_pair_in_dir(base, "subject", Some("openai"), Some("first")).unwrap();
        update_session_index_pair_in_dir(base, "subject", Some("anthropic"), Some("last")).unwrap();

        let entries = load_session_index_in_dir(base).unwrap();
        let entry = entries.iter().find(|e| e.id == "subject").unwrap();
        assert_eq!(entry.model.as_deref(), Some("last"));
        assert_eq!(entry.provider_id.as_deref(), Some("anthropic"));
    }
}

/// D1 — the store is where the session lock belongs: every way of opening a
/// session goes through it (the picker, `/sessions`, `--resume`).
///
/// The other window is a real second process here: an OS lock is only
/// meaningful across processes, and the same process may legitimately hold one
/// session through two handles (the panel and the agent's store). See
/// `session_owner`'s own tests for that rule.
#[cfg(all(test, unix))]
mod owner_lock_tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    /// A process that holds the session's OS lock the way another window
    /// would: `flock` takes exactly the same lock the claim takes. The shell
    /// hands its descriptor to `sleep` and execs it, so this is ONE process —
    /// killing it releases the lock, which is what the design's «muere el
    /// primero» needs (a `flock … sleep` pair would leave the sleep holding
    /// the descriptor).
    fn holder(session_dir: &Path) -> Child {
        std::fs::create_dir_all(session_dir).unwrap();
        let path = session_dir.join(crate::session_owner::OWNER_LOCK_FILE);
        Command::new("sh")
            .arg("-c")
            .arg(format!(
                "exec 9>'{}'; flock -x 9; exec sleep 60",
                path.display()
            ))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("flock is available")
    }

    fn wait_until_held(session_dir: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if crate::session_owner::session_owner_is_held(session_dir).unwrap() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the other process never took the lock");
    }

    fn entry(text: &str) -> SessionEntry {
        SessionEntry::User {
            content: text.to_string(),
            ts: now_ts(),
            kind: None,
        }
    }

    /// The design's «dos SessionStore sobre la misma carpeta: el segundo no
    /// escribe», with the second owner being the process that owns the other
    /// window.
    #[test]
    fn the_store_does_not_write_while_another_process_owns_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let session = "owned-elsewhere";
        let session_dir = session_dir(base, session);

        let mut other = holder(&session_dir);
        wait_until_held(&session_dir);

        let mut store = SessionStore::new_in_dir(base, session).unwrap();
        let refused = store.append(&entry("must not land"));
        assert!(
            refused.is_err(),
            "a store must not write a session another window owns"
        );
        assert!(
            !store.path().exists() || std::fs::read_to_string(store.path()).unwrap().is_empty(),
            "nothing may have reached the transcript"
        );

        // The owner releases it (a closed window), and the same store is now
        // the owner: it took no lock of its own while it could not, and it
        // does not wait for one now.
        other.kill().unwrap();
        other.wait().unwrap();
        let _ = std::fs::remove_file(session_dir.join(crate::session_owner::OWNER_LOCK_FILE));

        store.append(&entry("now it lands")).expect("the store writes once free");
        let written = std::fs::read_to_string(store.path()).unwrap();
        assert!(written.contains("now it lands"), "got: {written}");
    }

    /// The design's «muere el primero»: the holder is killed, not dropped, and
    /// the next store takes the lock at once. The OS releases a dead process's
    /// lock, so no heartbeat or timeout is needed.
    #[test]
    fn the_next_store_takes_the_lock_after_the_holder_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let session = "killed-owner";
        let session_dir = session_dir(base, session);

        let mut other = holder(&session_dir);
        wait_until_held(&session_dir);

        let mut first = SessionStore::new_in_dir(base, session).unwrap();
        assert!(first.append(&entry("while held")).is_err());

        other.kill().unwrap();
        other.wait().unwrap();

        let started = Instant::now();
        let mut next = SessionStore::new_in_dir(base, session).unwrap();
        next.append(&entry("after the kill")).expect("the store owns it now");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "taking a dead process's lock must not wait"
        );
        let written = std::fs::read_to_string(next.path()).unwrap();
        assert!(written.contains("after the kill"), "got: {written}");
    }
}

/// D1 on Windows: the lock is a Windows file lock, and the holder is a
/// PowerShell process that keeps the file open with no sharing. Marked for
/// Windows because this machine runs Linux; run it there with
/// `cargo test -p blazer-core --lib -- --ignored windows`.
#[cfg(all(test, windows))]
mod owner_lock_windows_tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    fn holder(session_dir: &Path) -> Child {
        std::fs::create_dir_all(session_dir).unwrap();
        let path = session_dir.join(crate::session_owner::OWNER_LOCK_FILE);
        Command::new("powershell")
            .arg("-NoProfile")
            .arg("-Command")
            .arg(format!(
                "$f=[System.IO.File]::Open('{}','OpenOrCreate','ReadWrite','None'); Start-Sleep -Seconds 60",
                path.display()
            ))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("powershell is available")
    }

    #[test]
    #[ignore = "needs a Windows host; see the lote-20 report"]
    fn the_next_store_takes_the_lock_after_the_holder_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let session = "killed-owner";
        let session_dir = session_dir(base, session);
        let mut other = holder(&session_dir);

        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if crate::session_owner::session_owner_is_held(&session_dir).unwrap_or(false) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let mut first = SessionStore::new_in_dir(base, session).unwrap();
        assert!(
            first
                .append(&SessionEntry::User {
                    content: "while held".into(),
                    ts: now_ts(),
                    kind: None,
                })
                .is_err(),
            "a store must not write a session another window owns"
        );

        other.kill().unwrap();
        other.wait().unwrap();

        let mut next = SessionStore::new_in_dir(base, session).unwrap();
        next.append(&SessionEntry::User {
            content: "after the kill".into(),
            ts: now_ts(),
            kind: None,
        })
        .expect("the store owns it now on Windows too");
    }
}

/// Lote 192: how a conversation is held — the pair it runs on and the mode it
/// asks in — is remembered by the server, with the conversation, so a chat
/// opened from another device shows the same model and the same mode.
#[cfg(test)]
mod session_prefs_tests {
    use super::*;

    fn lines_of(dir: &Path, id: &str) -> usize {
        std::fs::read_to_string(session_file_path(dir, id))
            .map(|raw| raw.lines().count())
            .unwrap_or(0)
    }

    #[test]
    fn the_pair_and_the_mode_are_saved_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), "web-chat").unwrap();
        assert_eq!(
            load_session_prefs_in_dir(dir.path(), "web-chat"),
            SessionPrefs::default(),
            "a conversation nobody held yet has no opinion"
        );

        let prefs = SessionPrefs {
            provider_id: Some("chatgpt".into()),
            model: Some("gpt-6.2-sol".into()),
            mode: Some("plan".into()),
        };
        assert!(store.append_prefs(&prefs).unwrap(), "the first write is news");
        assert_eq!(load_session_prefs_in_dir(dir.path(), "web-chat"), prefs);
    }

    // The file is append-only and grows one line per turn: a turn that carries
    // the pair and the mode the conversation already had must not add one.
    #[test]
    fn writing_what_is_already_there_adds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), "quiet").unwrap();
        let prefs = SessionPrefs {
            provider_id: Some("chatgpt".into()),
            model: Some("gpt-6.2-sol".into()),
            mode: Some("auto".into()),
        };
        assert!(store.append_prefs(&prefs).unwrap());
        let written = lines_of(dir.path(), "quiet");

        assert!(!store.append_prefs(&prefs).unwrap(), "nothing new to say");
        assert_eq!(lines_of(dir.path(), "quiet"), written);
    }

    #[test]
    fn a_new_mode_does_not_erase_the_pair_and_a_new_model_does_not_erase_the_mode() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), "changing").unwrap();
        store
            .append_prefs(&SessionPrefs {
                provider_id: Some("local".into()),
                model: Some("ornith".into()),
                mode: Some("auto".into()),
            })
            .unwrap();

        store
            .append_prefs(&SessionPrefs {
                mode: Some("plan".into()),
                ..SessionPrefs::default()
            })
            .unwrap();
        let after_mode = load_session_prefs_in_dir(dir.path(), "changing");
        assert_eq!(after_mode.mode.as_deref(), Some("plan"));
        assert_eq!(after_mode.model.as_deref(), Some("ornith"), "the pair stays");
        assert_eq!(after_mode.provider_id.as_deref(), Some("local"));

        store
            .append_prefs(&SessionPrefs {
                provider_id: Some("chatgpt".into()),
                model: Some("gpt-6.2-sol".into()),
                ..SessionPrefs::default()
            })
            .unwrap();
        let after_model = load_session_prefs_in_dir(dir.path(), "changing");
        assert_eq!(after_model.model.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(after_model.provider_id.as_deref(), Some("chatgpt"));
        assert_eq!(after_model.mode.as_deref(), Some("plan"), "the mode stays");
    }
}

#[cfg(test)]
mod rewind_tests {
    use super::*;

    /// A session file with the turns given, as the agent writes them, and the
    /// base directory it lives in.
    fn session_with_turns(id: &str, turns: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::TempDir::new().unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), id).unwrap();
        for (index, (ask, answer)) in turns.iter().enumerate() {
            store
                .append(&SessionEntry::User {
                    content: ask.to_string(),
                    ts: format!("t{index}-ask"),
                    kind: None,
                })
                .unwrap();
            store
                .append(&SessionEntry::Assistant {
                    content: answer.to_string(),
                    thinking: None,
                    ts: format!("t{index}-answer"),
                    input_tokens: None,
                    output_tokens: None,
                    model: None,
                    provider: None,
                    kind: None,
                })
                .unwrap();
        }
        let file = session_file_path(dir.path(), id);
        (dir, file)
    }

    fn said(messages: &[ProtocolChatMessage]) -> Vec<String> {
        messages
            .iter()
            .map(|message| message.content.clone())
            .collect()
    }

    /// The cut is a line, and a line is a line: two messages that say the same
    /// words are told apart by where they are, never by what they say.
    #[test]
    fn a_cut_at_a_repeated_message_cuts_only_from_that_one() {
        let (dir, _file) = session_with_turns("dobles", &[("sí", "sí"), ("sí", "sí"), ("luego", "vale")]);
        let mut store = SessionStore::new_in_dir(dir.path(), "dobles").unwrap();
        // SessionStart is line 1, so the second turn's question is line 4.
        store.append_rewind(4).unwrap();

        let (_, messages) = load_protocol_session(dir.path(), "dobles")
            .unwrap()
            .expect("the session reads back");
        assert_eq!(said(&messages), vec!["sí", "sí"], "the first turn stays whole");
    }

    /// Nothing is deleted: the file keeps every line, and the raw read is what a
    /// copy, a sync or an export still gets.
    #[test]
    fn the_file_keeps_every_line_after_a_cut() {
        let (dir, file) = session_with_turns("intacta", &[("uno", "primera"), ("dos", "segunda")]);
        let before = std::fs::read_to_string(&file).unwrap();
        let mut store = SessionStore::new_in_dir(dir.path(), "intacta").unwrap();
        store.append_rewind(4).unwrap();

        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.starts_with(&before), "the cut only appends:\n{after}");
        assert!(after.contains("segunda"), "no line was removed:\n{after}");
        assert_eq!(
            read_session_lines(&file).unwrap().len(),
            6,
            "five entries and the marker"
        );
    }

    /// Cutting before a compaction leaves it without effect: the summary stops
    /// standing in for the turns it replaced, and they come back.
    #[test]
    fn a_cut_before_a_compaction_brings_back_what_it_had_replaced() {
        let (dir, _file) = session_with_turns("antes", &[("uno", "primera"), ("dos", "segunda")]);
        let mut store = SessionStore::new_in_dir(dir.path(), "antes").unwrap();
        store
            .append(&SessionEntry::Compaction {
                summary: "resumen de todo".into(),
                part: 1,
                ts: "t-compact".into(),
                rung: None,
                trigger: Some(CompactionTrigger::Manual),
                report: None,
                replay_history: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::User {
                content: "tres".into(),
                ts: "t2-ask".into(),
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::Assistant {
                content: "tercera".into(),
                thinking: None,
                ts: "t2-answer".into(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();

        // Aimed at the first question (line 2): the compaction was written
        // after it, so it is inside the cut.
        store.append_rewind(2).unwrap();

        let (_, messages) = load_protocol_session(dir.path(), "antes")
            .unwrap()
            .expect("the session reads back");
        assert_eq!(
            said(&messages),
            Vec::<String>::new(),
            "the summary is gone with the turns it replaced, and nothing is left above it"
        );
    }

    /// Cutting after a compaction respects it: the transcript still shows the
    /// summary that stands in for the turns above, and the cut removes only
    /// what came after it. What the *model* reads is the builder's business
    /// (`a_rewind_after_a_compaction_keeps_it_there` in `agent::builder`).
    #[test]
    fn a_cut_after_a_compaction_keeps_it_in_the_transcript() {
        let (dir, _file) = session_with_turns("despues", &[("uno", "primera"), ("dos", "segunda")]);
        let mut store = SessionStore::new_in_dir(dir.path(), "despues").unwrap();
        store
            .append(&SessionEntry::Compaction {
                summary: "resumen de todo".into(),
                part: 1,
                ts: "t-compact".into(),
                rung: None,
                trigger: Some(CompactionTrigger::Manual),
                report: None,
                replay_history: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::User {
                content: "tres".into(),
                ts: "t2-ask".into(),
                kind: None,
            })
            .unwrap();
        store
            .append(&SessionEntry::Assistant {
                content: "tercera".into(),
                thinking: None,
                ts: "t2-answer".into(),
                input_tokens: None,
                output_tokens: None,
                model: None,
                provider: None,
                kind: None,
            })
            .unwrap();

        // The compaction is line 6 and «tres» is line 7, right after it.
        store.append_rewind(7).unwrap();

        let (_, messages) = load_protocol_session(dir.path(), "despues")
            .unwrap()
            .expect("the session reads back");
        let said = said(&messages);
        assert_eq!(
            said.len(),
            5,
            "two turns, the summary card, and nothing from the cut turn: {said:?}"
        );
        assert!(
            said[4].contains("resumen de todo"),
            "the summary still stands in for the turns above it: {said:?}"
        );
        assert!(
            !said.iter().any(|line| line.contains("tercera")),
            "the turn after the compaction is the one that was cut: {said:?}"
        );
    }

    /// A second cut further back subsumes the first: the spans are a union, and
    /// nothing depends on the order they were written in.
    #[test]
    fn a_second_cut_further_back_wins_over_the_first() {
        let (dir, _file) = session_with_turns(
            "dos-veces",
            &[("uno", "primera"), ("dos", "segunda"), ("tres", "tercera")],
        );
        let mut store = SessionStore::new_in_dir(dir.path(), "dos-veces").unwrap();
        store.append_rewind(6).unwrap(); // back to «tres»
        store.append_rewind(4).unwrap(); // and then further back, to «dos»

        let (_, messages) = load_protocol_session(dir.path(), "dos-veces")
            .unwrap()
            .expect("the session reads back");
        assert_eq!(said(&messages), vec!["uno", "primera"]);
    }

    /// A build that does not know the entry skips it and reads everything, as
    /// `load()` treats any line it cannot parse — the cut is then simply not
    /// applied, and no session is lost. This is the mirror of what the release
    /// that did know it does.
    #[test]
    fn an_unknown_entry_is_skipped_and_the_rest_still_loads() {
        let (dir, file) = session_with_turns("vieja", &[("uno", "primera")]);
        let mut appended = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        use std::io::Write as _;
        writeln!(appended, "{{\"type\":\"rewind_from_the_future\",\"what\":1}}").unwrap();
        drop(appended);

        let entries = SessionStore::new_in_dir(dir.path(), "vieja")
            .unwrap()
            .load()
            .expect("the file still loads");
        assert_eq!(entries.len(), 3, "the turn and nothing else");
    }

    /// Every entry either reader touches is either part of the conversation or
    /// bookkeeping, and bookkeeping survives the cut: a title, the model pair,
    /// the counters of calls that were paid for.
    #[test]
    fn a_cut_leaves_the_sessions_own_bookkeeping_alone() {
        let (dir, file) = session_with_turns("libro", &[("uno", "primera"), ("dos", "segunda")]);
        let mut store = SessionStore::new_in_dir(dir.path(), "libro").unwrap();
        store
            .append(&SessionEntry::SessionMeta {
                title: Some("Conversación con nombre".into()),
                preview: None,
                mode: None,
                ephemeral: None,
                title_locked: Some(true),
                model: Some("inkling-2-mini".into()),
                provider_id: Some("openrouter".into()),
                ts: "t-meta".into(),
            })
            .unwrap();
        store
            .append(&SessionEntry::LlmCallUsage {
                input_tokens: 1_200,
                output_tokens: 340,
                cached_input_tokens: None,
                cache_write_input_tokens: None,
                ts: "t-usage".into(),
            })
            .unwrap();
        // Then the whole conversation goes, back to the first line of it.
        store.append_rewind(2).unwrap();

        let entries = store.load().unwrap();
        assert!(
            !entries
                .iter()
                .any(|entry| matches!(entry, SessionEntry::User { .. } | SessionEntry::Assistant { .. })),
            "the conversation is cut"
        );
        assert!(entries
            .iter()
            .any(|entry| matches!(entry, SessionEntry::SessionMeta { title: Some(title), .. } if title == "Conversación con nombre")));
        assert!(entries
            .iter()
            .any(|entry| matches!(entry, SessionEntry::LlmCallUsage { input_tokens: 1_200, .. })));
        // And what the session spent is still what it spent.
        assert_eq!(session_token_totals(&entries).total_input, 0);
        assert_eq!(load_session_latest_token_usage(dir.path(), "libro").unwrap().input, Some(1_200));
        assert!(file.exists());
    }
}

#[cfg(test)]
mod concurrent_metadata_tests {
    use super::*;

    /// Encargo 278 A — several processes save titles at the same time over one
    /// sessions folder. The index is shared and every writer reads and rewrites
    /// it whole, so without the sidecar lock two writers read the same version
    /// and the later write drops the other's entry. This test hammers the index
    /// from many threads at once and then checks every title survived.
    #[test]
    fn concurrent_title_writes_keep_every_sessions_title() {
        let dir = tempfile::TempDir::new().unwrap();
        let writers = 8;
        let rounds = 25;
        for w in 0..writers {
            let mut store =
                SessionStore::new_in_dir(dir.path(), &format!("sess-{w}")).unwrap();
            store.ensure_open().unwrap();
        }
        let barrier = std::sync::Barrier::new(writers);
        std::thread::scope(|scope| {
            for w in 0..writers {
                let barrier = &barrier;
                let dir = dir.path();
                scope.spawn(move || {
                    let mut store =
                        SessionStore::new_in_dir(dir, &format!("sess-{w}")).unwrap();
                    barrier.wait();
                    for r in 0..rounds {
                        store
                            .append_metadata(Some(&format!("Título {w}.{r}")), None, None)
                            .unwrap();
                    }
                });
            }
        });
        let index = load_session_index_in_dir(dir.path()).unwrap();
        assert_eq!(
            index.len(),
            writers,
            "no writer's session may be dropped from the index: {index:?}"
        );
        for w in 0..writers {
            let entry = index
                .iter()
                .find(|e| e.id == format!("sess-{w}"))
                .expect("every session keeps its row");
            assert_eq!(
                entry.title.as_deref(),
                Some(format!("Título {w}.{}", rounds - 1).as_str()),
                "sess-{w} keeps its own last title, not a neighbour's"
            );
        }
    }

    /// Encargo 278 A — a process that does NOT own the session must not land its
    /// title in the shared index either. `append_metadata` used to update
    /// index.json BEFORE `append` took the owner lock, so a second process wrote
    /// its title into the index and only then failed the JSONL append: the
    /// picker showed a title the transcript never got. The foreign owner here is
    /// an OS lock taken directly on `owner.lock`, not through
    /// `claim_session_owner`, so this process's own registry does not know it —
    /// the same situation a second TUI process creates.
    #[test]
    fn a_non_owner_append_metadata_leaves_the_shared_index_untouched() {
        let dir = tempfile::TempDir::new().unwrap();
        let session_id = "sess-foreign";
        {
            let mut store = SessionStore::new_in_dir(dir.path(), session_id).unwrap();
            store.ensure_open().unwrap();
            store
                .append_metadata(Some("Título del dueño"), None, None)
                .unwrap();
        }
        // The owner is gone; a foreign process takes the OS lock directly.
        let lock_path =
            session_dir(dir.path(), session_id).join(crate::session_owner::OWNER_LOCK_FILE);
        let foreign = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        foreign.try_lock().unwrap();

        let mut second = SessionStore::new_in_dir(dir.path(), session_id).unwrap();
        let result = second.append_metadata(Some("Título del intruso"), None, None);
        assert!(
            result.is_err(),
            "a non-owner cannot append to the transcript"
        );
        let index = load_session_index_in_dir(dir.path()).unwrap();
        let entry = index
            .iter()
            .find(|e| e.id == session_id)
            .expect("the session keeps its row");
        assert_eq!(
            entry.title.as_deref(),
            Some("Título del dueño"),
            "the index must keep the owner's title: a non-owner must not overwrite it either"
        );
        let entries = load_entries_from_path(&session_file_path(dir.path(), session_id)).unwrap();
        let metas = entries
            .iter()
            .filter(|e| matches!(e, SessionEntry::SessionMeta { .. }))
            .count();
        assert_eq!(metas, 1, "the transcript keeps only the owner's metadata");
    }
}
