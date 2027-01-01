//! Deep Research run directories, evidence store, and retention sweep.
//!
//! One run dir per research turn (`sessions/{id}/research/{run_id}/`) holding
//! the run's raw material: fetched pages, the append-only tool log, the
//! citation evidence store, and the compacted state. Disk is the memory;
//! context is the workspace. The raw material is EPHEMERAL — swept past
//! `retention_hours` — while `report.md`, `plan.md` and the finished
//! `card.json` survive so the chat message's download link and the run's
//! views outlive the sweep.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::backend::BackendManager;
use crate::config::{ResearchConfig, ToolsWebConfig};
// The tests build a whole `Config`; production only ever hands the settings a
// `ResearchConfig`.
#[cfg(test)]
use crate::config::Config;

/// Sweep cadence: hourly — retention is measured in hours.
const SWEEP_INTERVAL_SECS: u64 = 3600;

/// Citation card, registered in `evidence.json` at fetch time. Numbering is
/// fixed at first touch: the final writer can only reference existing `[n]`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceCard {
    pub n: u64,
    pub url: String,
    pub title: Option<String>,
    pub path: String,
}

/// File names inside a run dir.
const LOG_FILE: &str = "log.jsonl";
const EVIDENCE_FILE: &str = "evidence.json";
const STATE_FILE: &str = "state.md";
const PLAN_FILE: &str = "plan.md";
const REPORT_FILE: &str = "report.md";
/// The finished card, written when the run ends. It survives the sweep like
/// `report.md` — after a reload the web rebuilds the run's views from it.
const CARD_FILE: &str = "card.json";
const PAGES_DIR: &str = "pages";

/// Everything swept after the TTL. `report.md` + `plan.md` + `card.json`
/// survive.
const EPHEMERALS: [&str; 4] = [LOG_FILE, EVIDENCE_FILE, STATE_FILE, PAGES_DIR];

/// Serializes evidence mutations so concurrent web_fetch calls (batched
/// pages land in parallel) never clobber each other's appends.
static EVIDENCE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn run_root(sessions_dir: &Path, session_id: &str) -> PathBuf {
    sessions_dir.join(session_id).join("research")
}

pub fn run_dir(sessions_dir: &Path, session_id: &str, run_id: &str) -> PathBuf {
    run_root(sessions_dir, session_id).join(run_id)
}

/// The run dir for ids that came from a CLIENT, or `None` when either is unsafe
/// to put in a path.
///
/// `is_safe_session_id` documents that callers handling external ids must gate
/// on it before building paths, and the remote tool handler was joining the
/// request's `session_id` and `research_run` straight onto the sessions root
/// without doing so. Validating inside the constructor rather than at the call
/// site is the difference between a rule someone has to remember and one they
/// cannot skip.
///
/// Rejects rather than sanitises: silently rewriting `../../etc` into something
/// safe would hand back a path the caller never asked for, and a request with a
/// traversing id is not a request worth guessing at.
pub fn run_dir_for_client_ids(
    sessions_dir: &Path,
    session_id: &str,
    run_id: &str,
) -> Option<PathBuf> {
    if !blazer_core::session::is_safe_session_id(session_id)
        || !blazer_core::session::is_safe_session_id(run_id)
    {
        return None;
    }
    Some(run_dir(sessions_dir, session_id, run_id))
}

/// Web cache dir for non-research server-side fetches (Zone A).
pub fn web_cache_dir(sessions_dir: &Path, session_id: &str) -> PathBuf {
    sessions_dir.join(session_id).join("web_cache")
}

/// The most recent run of this session that is still inside `retention_hours`,
/// if any.
///
/// Picking up where a run left off is the point: "retomar con cambios" was an
/// explicit requirement, and creating a fresh directory per turn made it
/// impossible — every follow-up question started from an empty evidence store
/// and renumbered the citations from [1], so the second half of a conversation
/// could not refer to what the first half had found.
///
/// A run past its TTL is not reused: its pages have been swept, so continuing
/// into it would keep citation numbers pointing at files that no longer exist.
pub fn latest_live_run(
    sessions_dir: &Path,
    session_id: &str,
    retention_hours: u64,
) -> Option<String> {
    let root = run_root(sessions_dir, session_id);
    let cutoff = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(
        retention_hours.max(1) * 3600,
    ))?;
    let mut newest: Option<(std::time::SystemTime, String)> = None;
    for entry in std::fs::read_dir(&root).ok()?.flatten() {
        let meta = entry.metadata().ok()?;
        if !meta.is_dir() {
            continue;
        }
        // The evidence store is the honest clock here: the directory's own
        // mtime does not move when a file inside it is appended to, so a busy
        // run can look older than it is.
        let stamp = std::fs::metadata(entry.path().join(EVIDENCE_FILE))
            .and_then(|m| m.modified())
            .or_else(|_| meta.modified())
            .ok()?;
        if stamp < cutoff {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if newest.as_ref().is_none_or(|(best, _)| stamp > *best) {
            newest = Some((stamp, name));
        }
    }
    newest.map(|(_, name)| name)
}

/// Create a fresh research run dir (new turn) — `pages/` plus the two base
/// stores. Returns the run id.
pub fn create_run(sessions_dir: &Path, session_id: &str) -> anyhow::Result<String> {
    let run_id = uuid::Uuid::new_v4().to_string();
    let dir = run_dir(sessions_dir, session_id, &run_id);
    std::fs::create_dir_all(dir.join(PAGES_DIR))?;
    std::fs::write(dir.join(LOG_FILE), "")?;
    write_evidence(&dir, &[])?;
    Ok(run_id)
}

/// Load the evidence cards of a run, in citation order.
pub fn load_evidence(dir: &Path) -> Vec<EvidenceCard> {
    let raw = std::fs::read_to_string(dir.join(EVIDENCE_FILE)).unwrap_or_default();
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_evidence(dir: &Path, cards: &[EvidenceCard]) -> anyhow::Result<()> {
    let text = serde_json::to_string_pretty(cards)?;
    std::fs::write(dir.join(EVIDENCE_FILE), text)?;
    Ok(())
}

/// Register a citation at fetch time — numbering fixed at first touch.
/// Returns the card (including the assigned `n`).
///
/// Idempotent by URL: registering the same page twice returns the card it
/// already has rather than giving one source two numbers. More than one code
/// path can see the same fetch, and a citation list that counts the same page
/// twice is worse than one that misses it.
pub fn register_evidence(
    dir: &Path,
    url: &str,
    title: Option<&str>,
    path: &str,
) -> anyhow::Result<EvidenceCard> {
    let _guard = EVIDENCE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut cards = load_evidence(dir);
    if let Some(existing) = cards.iter().find(|card| card.url == url) {
        return Ok(existing.clone());
    }
    let n = cards.len() as u64 + 1;
    let card = EvidenceCard {
        n,
        url: url.to_string(),
        title: title.map(str::to_string),
        path: path.to_string(),
    };
    cards.push(card.clone());
    write_evidence(dir, &cards)?;
    Ok(card)
}

/// Next citation number (1-based), without registering.
pub fn next_evidence_index(dir: &Path) -> u64 {
    let _guard = EVIDENCE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    load_evidence(dir).len() as u64 + 1
}

/// The finished cards of a conversation's research runs, oldest first.
///
/// `card.json` is written when a run ends and survives the retention sweep
/// like `report.md`, so after a reload the web can rebuild the run's views
/// from disk instead of showing a bare report. A broken `card.json` is
/// skipped with a warning: one corrupt file must not hide the others.
pub fn saved_cards(sessions_dir: &Path, session_id: &str) -> Vec<ResearchCard> {
    let root = run_root(sessions_dir, session_id);
    let mut cards: Vec<(std::time::SystemTime, ResearchCard)> = Vec::new();
    for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        let path = entry.path().join(CARD_FILE);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        match serde_json::from_str::<ResearchCard>(&raw) {
            Ok(card) => {
                let stamp = std::fs::metadata(&path)
                    .and_then(|meta| meta.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                cards.push((stamp, card));
            }
            Err(error) => {
                tracing::warn!(error = %error, path = %path.display(), "skipping a broken research card.json");
            }
        }
    }
    cards.sort_by_key(|(stamp, _)| *stamp);
    cards.into_iter().map(|(_, card)| card).collect()
}

/// The saved cards for an id that came from a CLIENT — `None` when the id is
/// unsafe to put in a path, the same gate [`run_dir_for_client_ids`] applies.
pub fn saved_cards_for_client(sessions_dir: &Path, session_id: &str) -> Option<Vec<ResearchCard>> {
    if !blazer_core::session::is_safe_session_id(session_id) {
        return None;
    }
    Some(saved_cards(sessions_dir, session_id))
}

/// Append one raw tool I/O entry to the run's living log.
pub fn append_log(dir: &Path, entry: &serde_json::Value) {
    let line = format!("{}\n", serde_json::to_string(entry).unwrap_or_default());
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(LOG_FILE));
    if let Ok(file) = file.as_mut() {
        use std::io::Write;
        let _ = file.write_all(line.as_bytes());
    }
}

/// Build one raw-log entry for a web tool call.
///
/// The log is the run's living reference: the curator compacts from it at
/// snapshot time and the final curation writes the report from it, because by
/// then the context has been compacted several times and no longer holds the
/// findings. So it has to carry **what was found**, not a description of it.
///
/// It used to store `output_chars` — a character count — which meant the
/// curator was compacting source names and tallies rather than evidence, and
/// the report was a summary of a summary. The `goal` rides along because the
/// curator needs to know what the search was *for*, and errors are recorded in
/// full: a failed search is a finding too ("no public source for this"), and it
/// is the signal the gap check needs to tell a hole worth chasing from one that
/// more searching cannot close.
pub fn web_log_entry(
    tool: &str,
    args: Option<&serde_json::Value>,
    goal: Option<&str>,
    output: &str,
    success: bool,
) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "tool": tool,
        "success": success,
        "output": output,
    });
    if let Some(args) = args {
        entry["args"] = args.clone();
    }
    if let Some(goal) = goal.map(str::trim).filter(|g| !g.is_empty()) {
        entry["goal"] = serde_json::Value::String(goal.to_string());
    }
    entry
}

/// The pages a web tool reported, as `(url, title)`.
///
/// Evidence used to be registered only by the research-aware branch of the
/// remote tool-execute handler, which is one of the two ways a web tool can
/// run. When the agent runs in-process — which is what the web surface does —
/// nothing recorded anything, and the consequences were all silent: the card
/// counted zero sources next to twenty on screen, the reviewer opened with "no
/// sources have been gathered" after nine searches, the curator had nothing to
/// compact, and `round_added_nothing` could never fire because the count never
/// moved off zero. That last one is the run's real stopping criterion.
///
/// So the citations are read back out of the tool's own output, which every
/// path produces identically. `render_search_output` writes each hit as a
/// numbered title followed by an indented `URL:` line, and the fetch renderers
/// open with `- URL:`; both are matched here.
pub fn citations_in_output(output: &str) -> Vec<(String, Option<String>)> {
    let mut found: Vec<(String, Option<String>)> = Vec::new();
    let mut previous_title: Option<String> = None;
    for line in output.lines() {
        let trimmed = line.trim();
        let url = trimmed
            .strip_prefix("URL:")
            .or_else(|| trimmed.strip_prefix("- URL:"))
            .map(str::trim);
        match url {
            Some(url) if url.starts_with("http") => {
                if !found.iter().any(|(seen, _)| seen == url) {
                    found.push((url.to_string(), previous_title.take()));
                }
                previous_title = None;
            }
            _ => {
                // `1. Some Page Title` — the line a hit's URL hangs under.
                let title = trimmed
                    .split_once(". ")
                    .filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                    .map(|(_, title)| title.trim());
                previous_title = title.filter(|t| !t.is_empty()).map(str::to_string);
            }
        }
    }
    found
}

/// Specialist prompts — static, version-controlled (Phase 3 may surface them
/// as user-editable skills). Each helper call carries its dedicated file.
pub mod prompts {
    /// Query planning: topic/plan → batched, broad→narrow query sets.
    pub const SEARCHER: &str = include_str!("../../../prompts/research/searcher.md");
    /// Snapshot compaction + final curation: raw findings → state.md.
    pub const CURATOR: &str = include_str!("../../../prompts/research/curator.md");
    /// Coverage critique: question + plan + state digest → gaps.
    pub const REVIEWER: &str = include_str!("../../../prompts/research/reviewer.md");
}

/// Helper role identifiers for the feature-only specialists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Searcher,
    Curator,
    Reviewer,
}

/// Resolved per-run research settings (spec §B6).
#[derive(Debug, Clone)]
pub struct ResearchSettings {
    pub searcher_model: String,
    pub curator_model: String,
    pub reviewer_model: String,
    pub reviewer_enabled: bool,
    pub max_tool_calls: usize,
    pub max_searches_per_topic: usize,
    pub snapshot_context_pct: u32,
    /// Only the settings tests read it back; the sweep takes its hours from
    /// the live [`ResearchConfig`] instead.
    #[cfg(test)]
    pub retention_hours: u64,
}

impl ResearchSettings {
    /// Test-only: production builds the settings from [`ResearchConfig`] and
    /// never from a whole [`Config`].
    #[cfg(test)]
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self::from_research(&config.research)
    }

    pub fn from_research(research: &ResearchConfig) -> Self {
        Self {
            searcher_model: research.searcher_model.clone(),
            curator_model: research.curator_model.clone(),
            reviewer_model: research.reviewer_model.clone(),
            reviewer_enabled: research.reviewer_enabled,
            max_tool_calls: research.max_tool_calls,
            max_searches_per_topic: research.max_searches_per_topic,
            snapshot_context_pct: research.snapshot_context_pct,
            #[cfg(test)]
            retention_hours: research.retention_hours,
        }
    }

    /// The role's model spec: `None`/`"session"` → the session's provider and
    /// model; `"provider_id"` or `"provider_id/model"` → a dedicated route.
    pub fn role_spec(&self, role: Role) -> Option<&str> {
        let value = match role {
            Role::Searcher => &self.searcher_model,
            Role::Curator => &self.curator_model,
            Role::Reviewer => &self.reviewer_model,
        };
        let trimmed = value.trim();
        (trimmed != "session" && !trimmed.is_empty()).then_some(trimmed)
    }
}

/// Resolve a helper role's provider handle. `None` spec (session) → the
/// session's own handle, so a local-model user configures nothing and every
/// helper runs on their model. Resolution failure is the CALLER's problem —
/// helper callers degrade gracefully (filter → truncation; curator/reviewer
/// → skip with a logged warning) rather than failing the run.
pub async fn resolve_helper_handle(
    backend: &BackendManager,
    spec: Option<&str>,
    session_handle: &crate::backend::BackendProviderHandle,
) -> anyhow::Result<crate::backend::BackendProviderHandle> {
    match spec {
        None => Ok(session_handle.clone()),
        Some(spec) => {
            let (pid, model_override) = match spec.split_once('/') {
                Some((p, rest)) if !rest.is_empty() => (p, Some(rest)),
                _ => (spec, None),
            };
            backend.provider_handle_for(pid, model_override).await
        }
    }
}

/// Run one helper completion with the role's dedicated prompt file. Callers
/// substitute their placeholders before calling; this only owns transport +
/// token cap. Errors propagate — callers decide how to degrade.
pub async fn helper_completion(
    handle: crate::backend::BackendProviderHandle,
    system_prompt: &str,
    user_prompt: String,
    max_tokens: u32,
) -> anyhow::Result<String> {
    crate::complete_with_handle(
        handle,
        system_prompt.to_string(),
        user_prompt,
        max_tokens,
        0.2,
    )
    .await
}

// ---------------------------------------------------------------------------
// Live run state → ResearchCard events (spec §B5)
// ---------------------------------------------------------------------------

use blazer_common::protocol::{
    ResearchCard, ResearchPhase, ResearchSource, ResearchStats, ResearchStep,
};
use blazer_common::ServerMessage;

/// Wire name of the plan-gate tool (`ToolType::ProposePlan`). The gate is this
/// call and nothing else — see [`RunTracker::on_ask`].
const PROPOSE_PLAN: &str = "propose_plan";

/// Live state of one research run, fed by the agent-message forwarding loop.
/// All status events derive from the run's tool traffic — no extra model cost.
pub struct RunTracker {
    pub run_id: String,
    pub run_dir: PathBuf,
    pub settings: ResearchSettings,
    started: std::time::Instant,
    tool_calls: u64,
    /// The plan proposal has been seen (plan_write landed) — the gate is
    /// pending until the user answers accept/reject.
    plan_seen: bool,
    /// A plan exists and the user has not answered for it yet.
    ///
    /// While this holds, the card must stay on the gate. `plan_write` used to
    /// emit the proposal card and then, in the same call, a "running" card for
    /// its own phase — so the gate was overwritten a moment after it appeared
    /// and the run looked approved while it was in fact blocked waiting. Seen
    /// on 2026-08-24: a plan showed as accepted that nobody had accepted, and
    /// the ninety minutes the run then sat there were the only clue it was
    /// still asking.
    gate_pending: bool,
    phases: Vec<ResearchPhase>,
    /// tool_id → index of the phase this call opened. Parallel calls used to
    /// close «the last active phase with the same icon», which crossed their
    /// wires when they finished out of order; each call closes its own.
    phase_of: std::collections::HashMap<String, usize>,
    /// tool_id → name for in-flight calls.
    pending: std::collections::HashMap<String, String>,
    /// `(tool_id, name)` of the call that started most recently and has not
    /// completed — the one that is blocking, if anything is.
    ///
    /// `AskUserQuestion` carries no tool id, so this is how the tracker knows
    /// which tool is asking. It is sound because the run loop emits
    /// `ToolRequest` before it dispatches the call, and dispatch is what blocks
    /// on the user: the request for the asking tool is always the last one
    /// seen. `pending` cannot answer this — it is a map, with no order.
    last_started: Option<(String, String)>,
    /// Text of the response currently streaming.
    response_buf: String,
    /// The last COMPLETED response — the report if no newer response exists.
    last_response: String,
    /// Visible text streamed since the last phase took a note. Its OWN
    /// buffer: `response_buf`/`last_response` belong to the report and must
    /// not be touched by the note.
    note_buf: String,
    /// Reasoning streamed since the last phase took a note — the note's
    /// fallback when the model wrote nothing visible before a call.
    thinking_buf: String,
    /// The user's research question — reviewer input (spec §B9).
    question: String,
    /// The approved plan's content (last plan_write/plan_edit) — reviewer +
    /// curator input.
    plan: String,
    /// web_search calls completed since the last gap-check review.
    searches_since_review: u64,
    /// A reviewer call has been fired for the current round.
    review_in_flight: bool,
    /// A snapshot (curator compaction) has been fired for this run.
    snapshot_fired: bool,
    /// The searcher has planned this run's opening queries.
    searcher_fired: bool,
    /// How many citations existed when the last gap-check round began.
    ///
    /// The cheap half of the stopping criterion: if a whole round of searching
    /// registered no new evidence, more of the same is not going to. Final
    /// accuracy tracks the evidence gathered, not the number of searches, and
    /// useful evidence lands early while agents keep going out of inertia.
    sources_at_round_start: u64,
}

fn elapsed_s(started: &std::time::Instant) -> u64 {
    started.elapsed().as_secs()
}

/// First meaningful line of a tool output, as the phase's one-liner.
fn first_line_summary(output: &str, max: usize) -> String {
    let line = output
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with('#')
                && !line.starts_with("- ")
                && !line.starts_with("- URL:")
        })
        .next()
        .unwrap_or("");
    let mut summary: String = line.chars().take(max).collect();
    if line.chars().count() > max {
        summary.push('…');
    }
    summary
}

/// The plan's checklist, read straight out of the plan markdown.
///
/// The card, the approval gate and the progress display are all the same list,
/// which is the point: what the user approves is exactly what they then watch
/// being worked through. Only `- [ ]` / `- [x]` lines count, so prose around
/// them is free to be prose.
pub fn plan_steps(plan: &str) -> Vec<ResearchStep> {
    plan.lines()
        .filter_map(|line| {
            let rest = line
                .trim_start()
                .strip_prefix("- ")
                .or_else(|| line.trim_start().strip_prefix("* "))?;
            let (marker, text) = rest.split_at(rest.char_indices().nth(3)?.0);
            let done = match marker {
                "[ ]" => false,
                "[x]" | "[X]" => true,
                _ => return None,
            };
            let text = text.trim();
            (!text.is_empty()).then(|| ResearchStep {
                text: text.to_string(),
                done,
            })
        })
        .collect()
}

fn phase_for_tool(name: &str, output: &str) -> Option<(String, String, String)> {
    match name {
        "plan_write" => Some(("📝".into(), "Plan".into(), first_line_summary(output, 90))),
        "web_search" => Some((
            "🔎".into(),
            "Búsqueda".into(),
            first_line_summary(output, 90),
        )),
        "web_fetch" | "read_file" | "grep" => Some((
            "📖".into(),
            "Lectura".into(),
            first_line_summary(output, 90),
        )),
        "artifact_publish" => Some((
            "📦".into(),
            "Informe".into(),
            first_line_summary(output, 90),
        )),
        _ => None,
    }
}

/// The most a phase's note carries.
const NOTE_MAX_CHARS: usize = 600;

/// Cut a note to at most [`NOTE_MAX_CHARS`] characters — counted as
/// CHARACTERS, never bytes: an accent or an emoji sitting exactly on the cut
/// must not panic or come out halved. `keep_start` keeps the beginning (the
/// model's visible text) and `false` keeps the end (its reasoning). The cut
/// lands on a paragraph break or a space when one is near, and the ellipsis
/// marks that text is missing.
fn cut_note(text: &str, keep_start: bool) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= NOTE_MAX_CHARS {
        return trimmed.to_string();
    }
    if keep_start {
        let end = trimmed
            .char_indices()
            .nth(NOTE_MAX_CHARS)
            .map(|(at, _)| at)
            .unwrap_or(trimmed.len());
        let window = &trimmed[..end];
        // The latest boundary keeps the most text while landing on a clean cut.
        let cut = match (window.rfind("\n\n"), window.rfind(' ')) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => window.len(),
        };
        format!("{}…", window[..cut].trim_end())
    } else {
        let total = trimmed.chars().count();
        let start = trimmed
            .char_indices()
            .nth(total - NOTE_MAX_CHARS)
            .map(|(at, _)| at)
            .unwrap_or(0);
        let window = &trimmed[start..];
        // The earliest boundary drops the least of the tail.
        let cut = match (window.find("\n\n"), window.find(' ')) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => 0,
        };
        format!("…{}", window[cut..].trim_start())
    }
}

/// What a call looked for, captured when it goes out: the `query` and/or
/// `queries` of a `web_search` (the same arguments `parse_search_queries`
/// reads in blazer-core), the `url` of a `web_fetch`.
fn queries_for_tool(name: &str, args: &serde_json::Value) -> Vec<String> {
    match name {
        "web_search" => {
            let mut queries: Vec<String> = Vec::new();
            if let Some(query) = args
                .get("query")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                queries.push(query.to_string());
            }
            if let Some(batch) = args.get("queries").and_then(|value| value.as_array()) {
                for value in batch {
                    if let Some(query) = value
                        .as_str()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        queries.push(query.to_string());
                    }
                }
            }
            queries
        }
        "web_fetch" => args
            .get("url")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|url| vec![url.to_string()])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

impl RunTracker {
    pub fn new(run_id: String, run_dir: PathBuf, settings: ResearchSettings) -> Self {
        Self {
            run_id,
            run_dir,
            settings,
            started: std::time::Instant::now(),
            tool_calls: 0,
            plan_seen: false,
            gate_pending: false,
            phases: Vec::new(),
            phase_of: std::collections::HashMap::new(),
            pending: std::collections::HashMap::new(),
            last_started: None,
            response_buf: String::new(),
            last_response: String::new(),
            note_buf: String::new(),
            thinking_buf: String::new(),
            question: String::new(),
            plan: String::new(),
            searches_since_review: 0,
            review_in_flight: false,
            snapshot_fired: false,
            searcher_fired: false,
            sources_at_round_start: 0,
        }
    }

    /// The user's question — kept as reviewer input.
    pub fn set_question(&mut self, question: &str) {
        self.question = question.trim().to_string();
    }

    fn sources(&self) -> u64 {
        load_evidence(&self.run_dir).len() as u64
    }

    fn card(&self, state: &str, extra: impl FnOnce(&mut ResearchCard)) -> ServerMessage {
        let mut card = ResearchCard {
            session_id: String::new(),
            state: state.to_string(),
            canvas_ref: format!("research:{}", self.run_id),
            plan_summary: None,
            ask_id: None,
            report_title: None,
            takeaway: None,
            phases: self.phases.clone(),
            stats: ResearchStats {
                tool_calls: self.tool_calls,
                budget: self.settings.max_tool_calls as u64,
                sources: self.sources(),
            },
            steps: plan_steps(&self.plan),
            sources: load_evidence(&self.run_dir)
                .into_iter()
                .map(|card| ResearchSource {
                    n: card.n,
                    url: card.url,
                    title: card.title,
                })
                .collect(),
            report_markdown: None,
            plan_markdown: (!self.plan.trim().is_empty()).then(|| self.plan.clone()),
        };
        extra(&mut card);
        ServerMessage::ResearchCard(card)
    }

    /// A tool call went out. Tracks in-flight names, opens a phase for the
    /// meaningful tools, and — on the first plan_write — emits the plan card.
    pub fn on_tool_request(
        &mut self,
        tool_id: &str,
        name: &str,
        args: &serde_json::Value,
    ) -> Vec<ServerMessage> {
        let mut events = Vec::new();
        self.pending.insert(tool_id.to_string(), name.to_string());
        self.last_started = Some((tool_id.to_string(), name.to_string()));
        self.tool_calls += 1;

        // The proposal is in flight: the run is waiting on the user, not
        // working. A re-proposal after a rejection goes through here too, which
        // is what stops the second gate being painted over as "running".
        if name == PROPOSE_PLAN {
            self.gate_pending = true;
        }

        if name == "plan_write" && !self.plan_seen {
            self.plan_seen = true;
            // 1–2 line summary from the plan content (title or first lines).
            let summary = args
                .get("title")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .or_else(|| {
                    args.get("content")
                        .and_then(|value| value.as_str())
                        .map(|content| {
                            content
                                .lines()
                                .filter(|line| !line.trim().is_empty())
                                .take(2)
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                })
                .unwrap_or_else(|| "Plan de investigación propuesto".to_string());
            let mut summary: String = summary.chars().take(160).collect();
            if summary.len() > 159 {
                summary.push('…');
            }
            self.gate_pending = true;
            events.push(self.card("plan", |card| {
                card.plan_summary = Some(summary);
            }));
        }

        // Track the plan content (plan_write/plan_edit) — reviewer + curator
        // input, persisted to plan.md at run end.
        if matches!(name, "plan_write" | "plan_edit") {
            if let Some(content) = args.get("content").and_then(|value| value.as_str()) {
                self.plan = content.trim().to_string();
            } else if name == "plan_write" {
                if let Some(title) = args.get("title").and_then(|value| value.as_str()) {
                    self.plan = title.trim().to_string();
                }
            }
        }

        if let Some((icon, label, _)) = phase_for_tool(name, "") {
            // The note is what the model told JUST BEFORE this call, so it is
            // taken now, when the phase opens — not when the call finishes,
            // by which time other calls' text could have mixed in.
            let note = self.take_note();
            self.phases.push(ResearchPhase {
                icon,
                label,
                summary: String::new(),
                elapsed_s: elapsed_s(&self.started),
                status: "active".to_string(),
                queries: queries_for_tool(name, args),
                sources: Vec::new(),
                note,
            });
            self.phase_of.insert(tool_id.to_string(), self.phases.len() - 1);
            // A run awaiting approval is not running, whatever it is doing.
            if !self.gate_pending {
                events.push(self.card("running", |_| {}));
            }
        }
        events
    }

    /// A tool call finished: closes its phase with a 1-line summary and
    /// emits the running card with fresh stats.
    pub fn on_tool_completed(&mut self, tool_id: &str, output: &str) -> Vec<ServerMessage> {
        let name = self.pending.remove(tool_id);
        if self
            .last_started
            .as_ref()
            .is_some_and(|(started, _)| started == tool_id)
        {
            self.last_started = None;
        }
        if let Some(name) = name {
            // The proposal finishing IS the verdict arriving: the tool blocks
            // until the user picks, so its completion is the gate closing.
            // This used to key on `ask_user`, so a clarification answered
            // between the plan and the proposal closed a gate nobody had
            // opened.
            if name == PROPOSE_PLAN {
                self.gate_pending = false;
            }
            if name == "web_search" {
                self.searches_since_review += 1;
            }
            // The tracker sees every completed call on every execution path,
            // which is what makes it the place to record what the run found.
            let mut found: Vec<u64> = Vec::new();
            if name == "web_search" || name == "web_fetch" {
                found = self.record_findings(&name, output);
            }
            if let Some((_, _, summary)) = phase_for_tool(&name, output) {
                // Close the phase THIS call opened — with searches in
                // parallel the old «last active with the same icon» rule
                // closed whichever finished last, not the one that was asked.
                if let Some(index) = self.phase_of.remove(tool_id) {
                    if let Some(phase) = self.phases.get_mut(index) {
                        phase.summary = summary;
                        phase.elapsed_s = elapsed_s(&self.started);
                        phase.status = "done".to_string();
                        phase.sources = found;
                    }
                }
            }
        }
        if self.gate_pending {
            return Vec::new();
        }
        vec![self.card("running", |_| {})]
    }

    /// Write what a web tool found into the run's evidence list and raw log.
    ///
    /// Everything downstream reads these two files and nothing else: the
    /// sources counter on the card, the reviewer's state digest, the curator's
    /// snapshot, the citations in the report, and the stopping criterion. When
    /// they stay empty the whole run flies blind while looking perfectly
    /// healthy on screen — which is exactly what happened on 2026-08-23.
    ///
    /// Returns the citation numbers this call produced, in order and without
    /// repeats — a page the run already knew keeps its number and still
    /// counts for this call.
    fn record_findings(&self, tool: &str, output: &str) -> Vec<u64> {
        append_log(
            &self.run_dir,
            &web_log_entry(tool, None, None, output, true),
        );
        let mut found: Vec<u64> = Vec::new();
        for (url, title) in citations_in_output(output) {
            // The path is where a fetched page was saved; a search hit has no
            // local copy, so it points at the source it came from.
            match register_evidence(&self.run_dir, &url, title.as_deref(), &url) {
                Ok(card) => {
                    if !found.contains(&card.n) {
                        found.push(card.n);
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        url = %blazer_common::redact::redact_url(&url),
                        "evidence registration failed"
                    );
                }
            }
        }
        found
    }

    /// Gap-check trigger (spec §B9): a round of searches has completed since
    /// the last review. Only true when the reviewer is enabled; the caller
    /// fires the call once and then marks it via [`mark_review_fired`].
    pub fn reviewer_due(&self) -> bool {
        self.settings.reviewer_enabled
            && !self.review_in_flight
            && self.searches_since_review >= self.settings.max_searches_per_topic.max(1) as u64
    }

    /// Query planning is worth a helper call once the plan exists and before
    /// any searching has happened. Once per run: after the first round the
    /// reviewer's feedback is the better steer, since it has seen the evidence.
    pub fn searcher_due(&self) -> bool {
        !self.searcher_fired && !self.plan.trim().is_empty() && self.tool_calls == 0
    }

    pub fn mark_searcher_fired(&mut self) {
        self.searcher_fired = true;
    }

    pub fn mark_review_fired(&mut self) {
        self.review_in_flight = true;
        self.searches_since_review = 0;
        self.sources_at_round_start = self.sources();
    }

    /// A whole round of searching added no new citation, so the run has stopped
    /// learning and should finish.
    ///
    /// This is the cheap, honest half of the stopping criterion. The tool-call
    /// cap is a runaway guard, not a budget — a real question can take five
    /// searches or a hundred, and a counter says nothing about whether the work
    /// is done. What does say something is whether the last round moved the
    /// evidence at all: final accuracy tracks the evidence gathered, not the
    /// number of searches, and useful sources land early while agents keep
    /// going out of inertia.
    ///
    /// Only meaningful once a round has actually run — before the first review
    /// there is no previous round to compare against, so it never fires.
    pub fn round_added_nothing(&self) -> bool {
        self.searches_since_review > 0
            && self.sources_at_round_start > 0
            && self.sources() == self.sources_at_round_start
    }

    /// Budget exhaustion is near (spec §B8): a curator snapshot is due once.
    ///
    /// The threshold is `snapshot_context_pct`, which was a config key nobody
    /// read — the percentage was written as a literal `0.85` right here, so
    /// setting it in server.toml did precisely nothing and a test cemented the
    /// literal as if it were the intent.
    pub fn snapshot_due(&self) -> bool {
        !self.snapshot_fired && self.tool_calls >= self.snapshot_threshold()
    }

    /// How many tool calls in the snapshot fires. Clamped to at least one, so a
    /// pct of 0 cannot make every single call "due".
    fn snapshot_threshold(&self) -> u64 {
        let budget = self.settings.max_tool_calls.max(1) as f32;
        let pct = self.settings.snapshot_context_pct.min(100) as f32 / 100.0;
        ((budget * pct).round() as u64).max(1)
    }

    pub fn mark_snapshot_fired(&mut self) {
        self.snapshot_fired = true;
    }

    /// Reviewer input snapshot: (question, plan, run_dir).
    pub fn reviewer_input(&self) -> (&str, &str, &Path) {
        (&self.question, &self.plan, &self.run_dir)
    }

    /// The tool currently blocking on user input — the last call to start and
    /// not finish. Empty when nothing is in flight.
    pub fn asking_tool(&self) -> &str {
        self.last_started
            .as_ref()
            .map(|(_, name)| name.as_str())
            .unwrap_or("")
    }

    /// The agent asked for user input. `propose_plan` IS the plan gate: its
    /// options become Aceptar/Rechazar (spec §B5.2) and the card carries the
    /// ask id so the client's buttons answer it. Anything else is a
    /// clarification and passes through untouched.
    ///
    /// Keyed on the tool name rather than "the first ask after a plan_write",
    /// which is what it used to be. That guess turned a genuine clarification
    /// into the gate — Aceptar/Rechazar under a question that was not a plan —
    /// and it could only ever fire once per run, so a re-proposal after a
    /// rejection never reopened the gate.
    pub fn on_ask(
        &mut self,
        tool_name: &str,
        question: &str,
        options: &[String],
    ) -> (Vec<String>, Vec<ServerMessage>) {
        if tool_name != PROPOSE_PLAN {
            return (options.to_vec(), Vec::new());
        }
        let reshaped = vec!["Aceptar".to_string(), "Rechazar".to_string()];
        let ask_id = uuid::Uuid::new_v4().to_string();
        // The last non-empty line, not the first: the host prepends its own
        // "¿Apruebas este plan?" and the model's summary is what follows.
        let summary = question
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| "Plan propuesto — revísalo antes de continuar".to_string());
        let event = self.card("plan", |card| {
            card.plan_summary = Some(summary);
            card.ask_id = Some(ask_id);
        });
        (reshaped, vec![event])
    }

    /// Streamed response text — the buffer is what the run ends with.
    pub fn on_chunk(&mut self, content: &str) {
        self.response_buf.push_str(content);
        self.note_buf.push_str(content);
    }

    /// Streamed reasoning — the note's fallback when the model wrote no
    /// visible text before a call. The tracker never received this before;
    /// it stays out of the report's buffers on purpose.
    pub fn on_thinking(&mut self, content: &str) {
        self.thinking_buf.push_str(content);
    }

    /// A new generation started inside the turn. One that DISCARDS the
    /// previous reply throws away what it was going to say — the note
    /// buffers with it.
    pub fn on_new_generation(&mut self, discards_previous: bool) {
        if discards_previous {
            self.note_buf.clear();
            self.thinking_buf.clear();
        }
    }

    /// The note for the phase that is opening: the visible text streamed
    /// since the last phase took one, or — when the model wrote nothing
    /// visible — the tail of its reasoning. Both buffers empty once used, so
    /// of several calls in the same response only the first carries the note.
    fn take_note(&mut self) -> Option<String> {
        let note = if !self.note_buf.trim().is_empty() {
            Some(cut_note(&self.note_buf, true))
        } else if !self.thinking_buf.trim().is_empty() {
            Some(cut_note(&self.thinking_buf, false))
        } else {
            None
        };
        self.note_buf.clear();
        self.thinking_buf.clear();
        note
    }

    /// One model response finished (more turns may follow) — snapshot it as
    /// the latest completed response and reset the stream buffer.
    pub fn on_response_complete(&mut self) {
        self.last_response = std::mem::take(&mut self.response_buf);
    }

    /// The run ended: persist the report to `report.md` (survives the sweep),
    /// derive title + takeaway, and emit the done card. The report is the
    /// final response — the stream buffer if anything arrived after the last
    /// ResponseComplete, else the last completed one.
    pub fn on_done(&mut self, session_id: &str) -> Vec<ServerMessage> {
        let report = if self.response_buf.trim().is_empty() {
            self.last_response.trim()
        } else {
            self.response_buf.trim()
        }
        .to_string();
        if !report.is_empty() {
            if let Err(error) = std::fs::write(self.run_dir.join(REPORT_FILE), &report) {
                tracing::warn!(error = %error, "research report.md write failed");
            }
        }
        let title = report
            .lines()
            .find(|line| line.starts_with('#') || !line.trim().is_empty())
            .map(|line| line.trim_start_matches('#').trim().to_string())
            .filter(|line| !line.is_empty());
        let takeaway = report
            .lines()
            .skip(1)
            .find(|line| !line.trim().is_empty() && !line.starts_with('#'))
            .map(|line| {
                // Cut by characters, not bytes: `String::truncate` panics on an
                // index inside a multi-byte character, and the guard above
                // counts characters — so a Spanish line with an accent near
                // position 120 took the whole run down instead of shortening.
                let line = line.trim();
                match line.char_indices().nth(120) {
                    Some((at, _)) => format!("{}…", &line[..at]),
                    None => line.to_string(),
                }
            });
        // Ensure no phase is left "active".
        for phase in &mut self.phases {
            phase.status = "done".to_string();
        }
        // The approved plan survives the sweep (spec §B3).
        if !self.plan.is_empty() {
            if let Err(error) = std::fs::write(self.run_dir.join(PLAN_FILE), &self.plan) {
                tracing::warn!(error = %error, "research plan.md write failed");
            }
        }
        let events = vec![self.card("done", |card| {
            card.session_id = session_id.to_string();
            card.report_title = title;
            card.takeaway = takeaway;
            // The canvas reads the report from here rather than scraping it
            // back out of the chat transcript, which made the report's home
            // depend on a message still being on screen.
            card.report_markdown = (!report.is_empty()).then(|| report.clone());
        })];
        // The finished card is persisted next to report.md — NOT in
        // EPHEMERALS — so the run's journey (plan, phases with their notes,
        // queries and citations) survives a reload like the report does.
        if let Some(ServerMessage::ResearchCard(card)) = events.first() {
            match serde_json::to_string_pretty(card) {
                Ok(json) => {
                    if let Err(error) = std::fs::write(self.run_dir.join(CARD_FILE), json) {
                        tracing::warn!(error = %error, "research card.json write failed");
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %error, "research card.json serialization failed");
                }
            }
        }
        events
    }
}

// ---------------------------------------------------------------------------
// Reviewer (gap-check) + curator (snapshot) helper calls — spec §B8/§B9
// ---------------------------------------------------------------------------

/// A digest of the run's evidence cards, for helper prompts.
fn evidence_digest(run_dir: &Path) -> String {
    let cards = load_evidence(run_dir);
    if cards.is_empty() {
        return "(ninguna fuente todavía)".to_string();
    }
    cards
        .iter()
        .map(|card| {
            format!(
                "[{}] {} — {}{}",
                card.n,
                card.title.as_deref().unwrap_or("(sin título)"),
                card.url,
                card.path
                    .as_str()
                    .strip_prefix("pages/")
                    .map(|p| format!(" ({p})"))
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The tail of the raw log — the "living reference" the helpers read.
fn log_tail(run_dir: &Path) -> String {
    let raw = std::fs::read_to_string(run_dir.join(LOG_FILE)).unwrap_or_default();
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(40);
    lines[start..].join("\n")
}

/// The reviewer's user prompt: question + plan + state digest (pure — the
/// spec's `{question, plan, state}` triple).
pub fn reviewer_prompt(question: &str, plan: &str, run_dir: &Path) -> String {
    let state = format!(
        "Fuentes registradas:\n{}\n\nÚltimas entradas del log:\n{}",
        evidence_digest(run_dir),
        log_tail(run_dir)
    );
    prompts::REVIEWER
        .replace("{question}", question)
        .replace("{plan}", plan)
        .replace("{state}", &state)
}

/// The searcher's user prompt: the topic to cover plus the approved plan.
pub fn searcher_prompt(topic: &str, plan: &str, max_searches_per_topic: usize) -> String {
    prompts::SEARCHER
        .replace("{topic}", topic)
        .replace("{plan}", plan)
        .replace(
            "{max_searches_per_topic}",
            &max_searches_per_topic.to_string(),
        )
}

/// Plan the next batch of queries for one sub-question.
///
/// The specialist exists because the design is deliberately multi-expert: short
/// single-job prompts beat one long instruction that does everything passably,
/// and a small job can point at a small model. This prompt shipped with no call
/// site — `rustc` said so out loud, with `constant SEARCHER is never used`.
///
/// `None` on any failure, and the caller then plans its own queries: a helper
/// that cannot be reached must slow the research down, never stop it.
pub async fn run_searcher(
    backend: &BackendManager,
    settings: &ResearchSettings,
    session_handle: &crate::backend::BackendProviderHandle,
    topic: &str,
    plan: &str,
) -> Option<Vec<Vec<String>>> {
    let handle = resolve_helper_handle(backend, settings.role_spec(Role::Searcher), session_handle)
        .await
        .ok()?;
    let text = match helper_completion(
        handle,
        "You are a research query planner.",
        searcher_prompt(topic, plan, settings.max_searches_per_topic),
        1024,
    )
    .await
    {
        Ok(text) => text,
        Err(error) => {
            tracing::warn!(error = %error, "searcher helper call failed; the orchestrator plans its own queries");
            return None;
        }
    };
    parse_searcher_batches(&text)
}

/// Pull the query batches out of the searcher's reply.
///
/// Tolerant of a fenced block, because a small model asked for "STRICT JSON
/// only" will still wrap it in ```json about a third of the time, and throwing
/// the round away over punctuation is worse than unwrapping it.
pub fn parse_searcher_batches(text: &str) -> Option<Vec<Vec<String>>> {
    let trimmed = text.trim();
    let body = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|rest| rest.trim_start_matches('\n').trim_end_matches('`').trim())
        .unwrap_or(trimmed);
    let parsed: serde_json::Value = serde_json::from_str(body).ok()?;
    let batches: Vec<Vec<String>> = parsed
        .get("batches")?
        .as_array()?
        .iter()
        .filter_map(|batch| {
            let queries: Vec<String> = batch
                .as_array()?
                .iter()
                .filter_map(|q| q.as_str())
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(str::to_string)
                .collect();
            (!queries.is_empty()).then_some(queries)
        })
        .collect();
    (!batches.is_empty()).then_some(batches)
}

/// The curator's user prompt: raw findings + evidence + plan progress.
pub fn curator_prompt(plan: &str, run_dir: &Path) -> String {
    prompts::CURATOR
        .replace("{findings}", &log_tail(run_dir))
        .replace("{evidence}", &evidence_digest(run_dir))
        .replace("{plan_progress}", plan)
}

/// Coverage critique at a gap-check (spec §B9). `None` when the reviewer is
/// disabled, no helper model is resolvable, or the call fails — the run
/// continues either way (never a hard failure).
pub async fn run_reviewer(
    backend: &BackendManager,
    settings: &ResearchSettings,
    session_handle: &crate::backend::BackendProviderHandle,
    question: &str,
    plan: &str,
    run_dir: &Path,
) -> Option<String> {
    if !settings.reviewer_enabled {
        return None;
    }
    let handle = resolve_helper_handle(backend, settings.role_spec(Role::Reviewer), session_handle)
        .await
        .ok()?;
    match helper_completion(
        handle,
        "You are a research coverage reviewer.",
        reviewer_prompt(question, plan, run_dir),
        1024,
    )
    .await
    {
        Ok(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(error = %error, "reviewer helper call failed; run continues");
            None
        }
    }
}

/// Snapshot compaction (spec §B8): the curator writes `state.md` from the raw
/// findings + evidence + plan progress. `None` on any failure — the loop keeps
/// its own context; the snapshot only organizes disk state.
pub async fn run_curator_snapshot(
    backend: &BackendManager,
    settings: &ResearchSettings,
    session_handle: &crate::backend::BackendProviderHandle,
    plan: &str,
    run_dir: &Path,
) -> Option<String> {
    let handle = resolve_helper_handle(backend, settings.role_spec(Role::Curator), session_handle)
        .await
        .ok()?;
    match helper_completion(
        handle,
        "You are a research curator.",
        curator_prompt(plan, run_dir),
        2048,
    )
    .await
    {
        Ok(text) if !text.trim().is_empty() => {
            let state = text.trim().to_string();
            if let Err(error) = std::fs::write(run_dir.join(STATE_FILE), &state) {
                tracing::warn!(error = %error, "state.md write failed");
                return None;
            }
            Some(state)
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(error = %error, "curator helper call failed; run continues");
            None
        }
    }
}

/// Sweep one run dir: past the TTL, delete the ephemerals
/// (pages/, log, evidence, state) and spare report.md/plan.md.
/// A run inside its TTL is untouched — the resume-with-changes window.
fn sweep_run(dir: &Path, retention_hours: u64) {
    let Ok(meta) = std::fs::metadata(dir) else {
        return;
    };
    let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    // `modified` is not the same as age-since-creation, but it is what the
    // existing 7-day tmp sweep keys on and it matches "no activity = stale".
    let age = std::time::SystemTime::now()
        .duration_since(modified)
        .unwrap_or_default();
    if age.as_secs() < retention_hours * 3600 {
        return;
    }

    for name in EPHEMERALS {
        let path = dir.join(name);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&path);
    }
}

/// Sweep research run dirs and `web_cache/` dirs across every session.
/// Returns the number of run dirs visited.
pub fn sweep(sessions_dir: &Path, retention_hours: u64) -> u64 {
    let Ok(entries) = std::fs::read_dir(sessions_dir) else {
        return 0;
    };
    let mut visited = 0u64;
    for entry in entries.flatten() {
        let session_dir = entry.path();
        for run in std::fs::read_dir(session_dir.join("research"))
            .into_iter()
            .flatten()
            .flatten()
        {
            sweep_run(&run.path(), retention_hours);
            visited += 1;
        }
        // Zone A server fetches outside research runs land in web_cache/ and
        // share the same TTL (spec §A2 retention column).
        sweep_cache(&session_dir.join("web_cache"), retention_hours);
    }
    visited
}

/// Delete what is older than `retention_hours` in a `web_cache/`, folders
/// included: video frames and Figma exports go into one of their own, and a
/// sweep of the files alone kept them for good.
fn sweep_cache(dir: &Path, retention_hours: u64) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        // Of the entry itself, so a link is deleted and never followed.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            sweep_cache(&path, retention_hours);
            // Only goes if nothing is left in it.
            let _ = std::fs::remove_dir(&path);
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| std::time::SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age.as_secs() >= retention_hours * 3600);
        if stale {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Startup + periodic sweep task. Runs once immediately, then hourly.
/// Reads `retention_hours` from the live settings each pass so runtime edits
/// (the Deep Research settings tab) take effect without a restart.
pub(crate) fn spawn_sweep_task(
    sessions_dir: PathBuf,
    research_config: Arc<tokio::sync::RwLock<ResearchConfig>>,
) {
    tokio::spawn(async move {
        let mut first = true;
        loop {
            if !first {
                tokio::time::sleep(std::time::Duration::from_secs(SWEEP_INTERVAL_SECS)).await;
            }
            first = false;
            let retention_hours = research_config.read().await.retention_hours;
            let dir = sessions_dir.clone();
            let visited = tokio::task::spawn_blocking(move || sweep(&dir, retention_hours))
                .await
                .unwrap_or(0);
            if visited > 0 {
                tracing::info!(visited, "research retention sweep");
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Writable settings store ([research] + [tools.web] runtime overrides)
// ---------------------------------------------------------------------------

/// Persisted runtime overrides for `[research]` + `[tools.web]` — full
/// snapshots (defaults filled), written beside routes.json in the writable
/// config dir, the same backend-config update path every other setting uses.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResearchSettingsStoreFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research: Option<ResearchConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools_web: Option<ToolsWebConfig>,
    /// Which tier to buy from each search provider, by provider id. Lives here
    /// rather than in server.toml so it can be changed from the UI without
    /// editing a file on the box.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub search_tiers: std::collections::BTreeMap<String, String>,
}

pub fn load_settings_store() -> ResearchSettingsStoreFile {
    let Some(path) = blazer_common::llm::writable_research_settings_path() else {
        return ResearchSettingsStoreFile::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return ResearchSettingsStoreFile::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

pub fn save_settings_store(store: &ResearchSettingsStoreFile) -> std::io::Result<()> {
    let Some(path) = blazer_common::llm::writable_research_settings_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(store).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plan_checklist_is_the_cards_checklist() {
        let plan = "# Research plan — conectores\n\n\
                    Enfoque: fichas oficiales primero.\n\n\
                    - [x] ¿Cuánta corriente lleva el Mega-Fit por pin?\n\
                    - [ ] ¿Qué familias equivalentes existen?\n\
                    * [ ] ¿Cuáles llegan a 10 A en 6 posiciones?\n\n\
                    - una nota que no es una tarea\n";
        let steps = plan_steps(plan);
        assert_eq!(steps.len(), 3, "only checklist lines are steps: {steps:?}");
        assert!(steps[0].done);
        assert_eq!(
            steps[0].text,
            "¿Cuánta corriente lleva el Mega-Fit por pin?"
        );
        assert!(!steps[1].done);
        assert!(!steps[2].done, "`*` bullets count too");
    }

    #[test]
    fn a_plan_without_checkboxes_yields_no_false_progress() {
        assert!(plan_steps("# Plan\n\nJust prose, no list at all.\n").is_empty());
        assert!(plan_steps("- a plain bullet\n- another").is_empty());
    }

    #[test]
    fn the_done_card_carries_the_report_itself() {
        // The canvas used to read the report back out of the chat transcript,
        // which tied where the report lives to what is still on screen.
        let root = tempfile::tempdir().unwrap();
        let mut tracker = RunTracker::new(
            "run-done".to_string(),
            root.path().to_path_buf(),
            ResearchSettings::from_research(&crate::config::ResearchConfig::default()),
        );
        tracker.on_chunk("# Alternativas al Mega-Fit\n\nLa respuesta corta es Micro-Fit+.");
        let events = tracker.on_done("session-1");
        let card = card_of(&events).expect("a done card is emitted");
        assert_eq!(card.state, "done");
        let report = card.report_markdown.expect("the report rides the card");
        assert!(report.contains("Micro-Fit+"));
        assert_eq!(
            card.report_title.as_deref(),
            Some("Alternativas al Mega-Fit")
        );
    }

    #[test]
    fn citations_are_read_out_of_a_real_search_output() {
        // Verbatim shape of `render_search_output`.
        let output = "# WebSearch\n- Provider: exa\n- Query: mega-fit alternatives\n\n\
                      1. Mega-Fit Power Connectors\n   URL: https://molex.com/mega-fit\n   \
                      Published: 2024-01-01\n   > Rated to 23 A per circuit.\n\n\
                      2. XHP-5 - JST Connector\n   URL: https://jst-connector.com/xhp5\n\n";
        let found = citations_in_output(output);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, "https://molex.com/mega-fit");
        assert_eq!(found[0].1.as_deref(), Some("Mega-Fit Power Connectors"));
        assert_eq!(found[1].0, "https://jst-connector.com/xhp5");
        assert_eq!(found[1].1.as_deref(), Some("XHP-5 - JST Connector"));
    }

    #[test]
    fn citations_are_read_out_of_a_fetch_output() {
        let output = "# WebFetch\n- URL: https://te.com/power-key.pdf\n- Chars: 8000\n";
        let found = citations_in_output(output);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "https://te.com/power-key.pdf");
    }

    #[test]
    fn prose_that_merely_mentions_a_url_is_not_a_citation() {
        let output = "No search results found. Try broader queries.\nSee also http://example.com";
        assert!(citations_in_output(output).is_empty());
    }

    #[test]
    fn the_same_page_found_twice_keeps_one_number() {
        // Two paths can see the same fetch; one source, one citation number.
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let first = register_evidence(dir, "https://a.example", Some("A"), "pages/1.md").unwrap();
        let again = register_evidence(dir, "https://a.example", Some("A"), "pages/1.md").unwrap();
        assert_eq!(first.n, again.n);
        assert_eq!(load_evidence(dir).len(), 1);
        assert_eq!(next_evidence_index(dir), 2);
    }

    #[test]
    fn a_finished_search_lands_in_the_evidence_and_the_log() {
        // The whole run reads these two files: the sources counter, the
        // reviewer, the curator, the report's citations, and the criterion
        // that decides when to stop. Empty files mean a run flying blind.
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_path_buf();
        let mut tracker = RunTracker::new(
            "run-1".to_string(),
            dir.clone(),
            ResearchSettings::from_research(&crate::config::ResearchConfig::default()),
        );
        tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "x"}));
        tracker.on_tool_completed(
            "t1",
            "# WebSearch\n- Provider: exa\n\n1. A Page\n   URL: https://a.example\n\n",
        );

        let cards = load_evidence(&dir);
        assert_eq!(cards.len(), 1, "the search found a source; record it");
        assert_eq!(cards[0].url, "https://a.example");
        let log = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        assert!(log.contains("a.example"), "the raw log must carry the find");
    }

    #[test]
    fn a_traversing_client_id_gets_no_path_at_all() {
        // These two ids arrive in the remote-tool request body, and were being
        // joined onto the sessions root unvalidated. `..` escapes it.
        let root = Path::new("/tmp/blazer-sessions");
        assert!(run_dir_for_client_ids(root, "../../etc", "run-1").is_none());
        assert!(run_dir_for_client_ids(root, "s1", "../../../etc/passwd").is_none());
        assert!(run_dir_for_client_ids(root, "s1/nested", "run-1").is_none());
        assert!(run_dir_for_client_ids(root, "", "run-1").is_none());
    }

    #[test]
    fn ordinary_ids_still_resolve() {
        let root = Path::new("/tmp/blazer-sessions");
        assert_eq!(
            run_dir_for_client_ids(root, "s1", "run-20260816-01"),
            Some(run_dir(root, "s1", "run-20260816-01"))
        );
    }

    #[test]
    fn the_raw_log_keeps_what_was_found_not_how_much_of_it() {
        // The curator and the final curation both read this file rather than the
        // context, which by then has been compacted several times. A character
        // count tells them nothing, and that is what was stored: `output_chars`.
        let entry = web_log_entry(
            "web_search",
            Some(&serde_json::json!({"query": "clase D bridge"})),
            Some("find the bridge topology"),
            "Result 1: half-bridge vs full-bridge, efficiency at 400W…",
            true,
        );
        let output = entry["output"].as_str().expect("the output is text");
        assert!(
            output.contains("half-bridge"),
            "the finding itself must be in the log: {output}"
        );
        assert_eq!(entry["goal"], "find the bridge topology");
        assert_eq!(entry["args"]["query"], "clase D bridge");
        assert!(
            entry.get("output_chars").is_none(),
            "a count is not evidence"
        );
    }

    #[test]
    fn a_failed_search_records_the_error_because_that_is_a_finding_too() {
        // "No public source for this" is exactly what the gap check needs to
        // tell a hole worth chasing from one more searching cannot close.
        let entry = web_log_entry(
            "web_fetch",
            None,
            None,
            "HTTP 403 from example.com — paywalled",
            false,
        );
        assert_eq!(entry["success"], false);
        assert!(entry["output"].as_str().unwrap().contains("403"));
    }

    #[test]
    fn an_absent_goal_is_omitted_rather_than_written_empty() {
        let entry = web_log_entry("web_search", None, Some("   "), "out", true);
        assert!(entry.get("goal").is_none());
    }

    fn temp_root() -> PathBuf {
        blazer_common::machine_guard::unique_temp_path("blazer-research-test")
    }

    #[test]
    fn citation_ids_are_fixed_in_first_touch_order() {
        let root = temp_root();
        let run = create_run(&root, "sess-1").unwrap();
        let dir = run_dir(&root, "sess-1", &run);

        let a = register_evidence(&dir, "https://a", Some("A"), "pages/001-a.md").unwrap();
        let b = register_evidence(&dir, "https://b", None, "pages/002-b.md").unwrap();
        assert_eq!(a.n, 1);
        assert_eq!(b.n, 2);
        assert_eq!(next_evidence_index(&dir), 3);

        let loaded = load_evidence(&dir);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].url, "https://a");
        assert_eq!(loaded[1].n, 2);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn evidence_survives_reload_and_keeps_order() {
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        register_evidence(&dir, "https://x", None, "pages/001-x.md").unwrap();
        // Reload from disk (drop caches — load_evidence always reads disk).
        let loaded = load_evidence(&dir);
        assert_eq!(loaded[0].n, 1);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn run_dir_layout_has_pages_log_and_evidence() {
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        assert!(dir.join(PAGES_DIR).is_dir());
        assert!(dir.join(LOG_FILE).is_file());
        assert!(dir.join(EVIDENCE_FILE).is_file());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sweep_deletes_ephemerals_but_spares_report_and_plan() {
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        std::fs::write(dir.join("pages/001-x.md"), "page").unwrap();
        std::fs::write(dir.join(REPORT_FILE), "final").unwrap();
        std::fs::write(dir.join(PLAN_FILE), "plan").unwrap();
        std::fs::write(dir.join(STATE_FILE), "state").unwrap();

        // Force the run to look old: 0 retention means everything is stale.
        sweep(&root, 0);

        assert!(dir.join(REPORT_FILE).is_file(), "report.md survives");
        assert!(dir.join(PLAN_FILE).is_file(), "plan.md survives");
        assert!(!dir.join(STATE_FILE).exists());
        assert!(!dir.join(EVIDENCE_FILE).exists());
        assert!(!dir.join(LOG_FILE).exists());
        assert!(!dir.join(PAGES_DIR).exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sweep_never_touches_a_run_inside_its_ttl() {
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        std::fs::write(dir.join("pages/001-x.md"), "page").unwrap();
        std::fs::write(dir.join(STATE_FILE), "state").unwrap();

        // Huge TTL → nothing stale.
        sweep(&root, 24 * 365);

        assert!(dir.join("pages/001-x.md").is_file());
        assert!(dir.join(STATE_FILE).is_file());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sweep_cleans_stale_web_cache_files() {
        let root = temp_root();
        let cache = web_cache_dir(&root, "s");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("old.md"), "x").unwrap();
        std::fs::create_dir_all(cache.join("youtube_frames")).unwrap();
        std::fs::write(cache.join("youtube_frames").join("1.png"), "x").unwrap();

        sweep(&root, 1);
        assert!(cache.join("youtube_frames").join("1.png").exists(), "still fresh");

        sweep(&root, 0);
        assert!(!cache.join("old.md").exists());
        assert!(!cache.join("youtube_frames").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn append_log_writes_jsonl_lines() {
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        append_log(&dir, &serde_json::json!({"tool": "web_search", "ok": true}));
        append_log(&dir, &serde_json::json!({"tool": "web_fetch", "ok": false}));
        let raw = std::fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(lines[0]).unwrap()["tool"],
            "web_search"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    // ---- [research] settings + helper-role resolution ----

    #[test]
    fn research_settings_default_everything_to_session() {
        let settings = ResearchSettings::from_config(&Config::default());
        assert_eq!(settings.searcher_model, "session");
        assert_eq!(settings.curator_model, "session");
        assert_eq!(settings.reviewer_model, "session");
        assert!(settings.reviewer_enabled);
        assert_eq!(settings.max_tool_calls, 40);
        assert_eq!(settings.max_searches_per_topic, 5);
        assert_eq!(settings.snapshot_context_pct, 85);
        assert_eq!(settings.retention_hours, 24);

        assert_eq!(settings.role_spec(Role::Searcher), None);
        assert_eq!(settings.role_spec(Role::Curator), None);
        assert_eq!(settings.role_spec(Role::Reviewer), None);
    }

    #[test]
    fn research_settings_resolve_role_specs_and_toggles() {
        let config: Config = toml::from_str(
            r#"
[research]
searcher_model = "cheap/qwen3-4b"
curator_model = "session"
reviewer_model = "curator"
reviewer_enabled = false
max_tool_calls = 12
max_searches_per_topic = 3
snapshot_context_pct = 70
retention_hours = 6
"#,
        )
        .unwrap();
        let settings = ResearchSettings::from_config(&config);
        assert_eq!(settings.role_spec(Role::Searcher), Some("cheap/qwen3-4b"));
        assert_eq!(settings.role_spec(Role::Curator), None);
        assert_eq!(settings.role_spec(Role::Reviewer), Some("curator"));
        assert!(!settings.reviewer_enabled);
        assert_eq!(settings.max_tool_calls, 12);
        assert_eq!(settings.max_searches_per_topic, 3);
        assert_eq!(settings.snapshot_context_pct, 70);
        assert_eq!(settings.retention_hours, 6);
    }

    #[test]
    fn research_settings_partial_section_merges_with_defaults() {
        let config: Config = toml::from_str(
            r#"
[research]
max_tool_calls = 7
"#,
        )
        .unwrap();
        let settings = ResearchSettings::from_config(&config);
        assert_eq!(settings.max_tool_calls, 7);
        assert_eq!(settings.max_searches_per_topic, 5);
        assert_eq!(settings.retention_hours, 24);
        assert!(settings.reviewer_enabled);
    }

    /// Every helper call carries its dedicated prompt file (spec §B4): the
    /// role prompts are embedded, non-empty, and named for their role.
    #[test]
    fn specialist_prompts_are_embedded_and_distinct() {
        assert!(prompts::SEARCHER.contains("Query Planner"));
        assert!(prompts::CURATOR.contains("Research Curator"));
        assert!(prompts::REVIEWER.contains("Research Reviewer"));
        assert!(prompts::SEARCHER.contains("{topic}"));
        assert!(prompts::CURATOR.contains("{findings}"));
        assert!(prompts::CURATOR.contains("{evidence}"));
        assert!(prompts::REVIEWER.contains("{question}"));
    }

    // ---- RunTracker: the card lifecycle (spec §B5) ----

    fn tracker_with_run() -> (RunTracker, PathBuf, PathBuf) {
        let root = temp_root();
        let run = create_run(&root, "sess-1").unwrap();
        let dir = run_dir(&root, "sess-1", &run);
        let tracker = RunTracker::new(
            run,
            dir.clone(),
            ResearchSettings::from_config(&Config::default()),
        );
        (tracker, dir, root)
    }

    fn card_of(events: &[ServerMessage]) -> Option<ResearchCard> {
        for event in events {
            if let ServerMessage::ResearchCard(card) = event {
                return Some(card.clone());
            }
        }
        None
    }

    #[test]
    fn plan_write_emits_plan_card_with_summary() {
        let (mut tracker, _dir, root) = tracker_with_run();
        let events = tracker.on_tool_request(
            "t1",
            "plan_write",
            &serde_json::json!({"title": "Plan: fuentes de energía", "content": "1. hidro\n2. solar"}),
        );
        let card = card_of(&events).expect("plan card");
        assert_eq!(card.state, "plan");
        assert_eq!(card.canvas_ref, format!("research:{}", tracker.run_id));
        assert!(card
            .plan_summary
            .as_deref()
            .unwrap_or_default()
            .contains("Plan: fuentes"));
        assert!(card.ask_id.is_none(), "the gate ask comes later");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn proposing_the_plan_is_the_gate() {
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_tool_request(
            "t1",
            "plan_write",
            &serde_json::json!({"title": "Alternativas", "content": "- [ ] ¿Cuál es el rango real?"}),
        );
        tracker.on_tool_request(
            "t2",
            "propose_plan",
            &serde_json::json!({"summary": "Alternativas"}),
        );
        let (options, events) =
            tracker.on_ask("propose_plan", "¿Apruebas este plan?\n\nAlternativas", &[]);
        assert_eq!(options, vec!["Aceptar".to_string(), "Rechazar".to_string()]);
        let card = card_of(&events).expect("plan card with ask id");
        assert_eq!(card.state, "plan");
        assert!(
            card.ask_id.is_some(),
            "the buttons need an ask id to answer"
        );
        assert_eq!(
            card.plan_summary.as_deref(),
            Some("Alternativas"),
            "the summary is the line behind the host's question, not the question"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_clarification_is_not_the_gate() {
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_tool_request(
            "t1",
            "plan_write",
            &serde_json::json!({"title": "Alternativas", "content": "- [ ] ¿Cuál es el rango real?"}),
        );
        // A genuine clarification, asked with ask_user AFTER the plan exists.
        // The old rule — "the first ask after a plan_write" — made this the
        // gate and put Aceptar/Rechazar under a question that is not a plan.
        let (options, events) = tracker.on_ask(
            "ask_user",
            "¿En español o en inglés?",
            &["es".into(), "en".into()],
        );
        assert_eq!(
            options,
            vec!["es".to_string(), "en".to_string()],
            "a clarification keeps its own options"
        );
        assert!(
            events.is_empty(),
            "a clarification must not emit a plan-gate card"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_second_proposal_reopens_the_gate() {
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_tool_request(
            "t1",
            "plan_write",
            &serde_json::json!({"title": "Alternativas"}),
        );
        tracker.on_tool_request("t2", "propose_plan", &serde_json::json!({"summary": "v1"}));
        let (_, events) = tracker.on_ask("propose_plan", "¿Apruebas este plan?\n\nv1", &[]);
        let first = card_of(&events).expect("first gate card");
        tracker.on_tool_completed("t2", "Verdict: changes requested");

        // Rejected, revised, proposed again — the gate must open a second time.
        tracker.on_tool_request("t3", "plan_edit", &serde_json::json!({"content": "mejor"}));
        tracker.on_tool_completed("t3", "ok");
        tracker.on_tool_request("t4", "propose_plan", &serde_json::json!({"summary": "v2"}));
        let (options, events) = tracker.on_ask("propose_plan", "¿Apruebas este plan?\n\nv2", &[]);
        assert_eq!(options, vec!["Aceptar".to_string(), "Rechazar".to_string()]);
        let second = card_of(&events).expect("a re-proposal gets its own gate card");
        assert_eq!(second.state, "plan");
        assert_eq!(second.plan_summary.as_deref(), Some("v2"));
        assert_ne!(
            second.ask_id, first.ask_id,
            "the second gate needs its own ask id, or the buttons answer a dead ask"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_asking_tool_is_the_one_that_just_started() {
        let (mut tracker, _dir, root) = tracker_with_run();
        // AskUserQuestion carries no tool id, so the tracker infers the asker
        // from the call still in flight — the last one to start.
        assert_eq!(tracker.asking_tool(), "");
        tracker.on_tool_request("t1", "plan_write", &serde_json::json!({}));
        tracker.on_tool_completed("t1", "ok");
        assert_eq!(
            tracker.asking_tool(),
            "",
            "a finished tool is not the one asking"
        );
        tracker.on_tool_request("t2", "propose_plan", &serde_json::json!({"summary": "x"}));
        assert_eq!(tracker.asking_tool(), "propose_plan");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn tool_traffic_builds_phases_and_stats() {
        let (mut tracker, dir, root) = tracker_with_run();
        tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "x"}));
        let events = tracker.on_tool_completed(
            "t1",
            "# WebSearch\n- Provider: exa\n- Query: x\n\n1. T\n   URL: https://u\n",
        );
        let card = card_of(&events).unwrap();
        assert_eq!(card.state, "running");
        assert_eq!(card.stats.tool_calls, 1);
        assert_eq!(card.stats.budget, 40);
        let phase = card.phases.iter().find(|p| p.label == "Búsqueda").unwrap();
        assert_eq!(phase.status, "done");
        assert!(phase.summary.contains("T"));

        // Sources count comes from the evidence store.
        register_evidence(&dir, "https://u", None, "pages/001-u.md").unwrap();
        let events = tracker.on_tool_completed(
            "t9",
            "# WebFetch\n- URL: https://u\n- Saved: pages/001-u.md (3 chars)\n",
        );
        let card = card_of(&events).unwrap();
        assert_eq!(card.stats.sources, 1);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn done_writes_report_md_and_emits_done_card() {
        let (mut tracker, dir, root) = tracker_with_run();
        tracker.on_chunk("# Energía renovable en 2030\n\nLa eólica lidera. [1]\n\n### Sources\n[1] T — https://u\n");
        let events = tracker.on_done("sess-1");
        let card = card_of(&events).expect("done card");
        assert_eq!(card.state, "done");
        assert!(card
            .report_title
            .as_deref()
            .unwrap_or_default()
            .contains("Energía renovable"));
        assert!(card
            .takeaway
            .as_deref()
            .unwrap_or_default()
            .contains("eólica"));

        let saved = std::fs::read_to_string(dir.join(REPORT_FILE)).unwrap();
        assert!(saved.contains("### Sources"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn intermediate_responses_do_not_become_the_report() {
        let (mut tracker, dir, root) = tracker_with_run();
        tracker.on_chunk("planning…");
        tracker.on_response_complete(); // intermediate answer ends
        tracker.on_chunk("# Informe final\n\nContenido.\n");
        tracker.on_done("sess-1");
        let saved = std::fs::read_to_string(dir.join(REPORT_FILE)).unwrap();
        assert!(saved.contains("Informe final"));
        assert!(!saved.contains("planning…"));
        std::fs::remove_dir_all(&root).ok();
    }

    // ---- Reviewer at gap-check + curator snapshot (spec §B8/§B9) ----

    #[test]
    fn reviewer_is_due_only_after_a_full_search_round_and_when_enabled() {
        let (mut tracker, _dir, root) = tracker_with_run();
        assert!(!tracker.reviewer_due(), "no searches yet");

        for i in 0..4 {
            tracker.on_tool_request(&format!("t{i}"), "web_search", &serde_json::json!({}));
            tracker.on_tool_completed(&format!("t{i}"), "# WebSearch\n");
        }
        assert!(!tracker.reviewer_due(), "4 searches < round of 5");

        tracker.on_tool_request("t5", "web_search", &serde_json::json!({}));
        tracker.on_tool_completed("t5", "# WebSearch\n");
        assert!(tracker.reviewer_due(), "5 searches complete the round");

        tracker.mark_review_fired();
        assert!(!tracker.reviewer_due(), "one review per round");
        assert_eq!(tracker.searches_since_review, 0);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn disabled_reviewer_is_never_due() {
        let mut config = Config::default();
        config.research.reviewer_enabled = false;
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        let mut tracker = RunTracker::new(run, dir, ResearchSettings::from_config(&config));
        for i in 0..10 {
            tracker.on_tool_request(&format!("t{i}"), "web_search", &serde_json::json!({}));
            tracker.on_tool_completed(&format!("t{i}"), "# WebSearch\n");
        }
        assert!(!tracker.reviewer_due());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn snapshot_fires_once_near_budget_exhaustion() {
        let mut config = Config::default();
        config.research.max_tool_calls = 10;
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        let mut tracker = RunTracker::new(run, dir, ResearchSettings::from_config(&config));

        assert!(!tracker.snapshot_due());
        for i in 0..6 {
            tracker.on_tool_request(&format!("t{i}"), "web_search", &serde_json::json!({}));
            tracker.on_tool_completed(&format!("t{i}"), "# WebSearch\n");
        }
        assert!(!tracker.snapshot_due(), "6/10 is under the 85% line");

        for i in 6..9 {
            tracker.on_tool_request(&format!("t{i}"), "web_search", &serde_json::json!({}));
            tracker.on_tool_completed(&format!("t{i}"), "# WebSearch\n");
        }
        assert!(tracker.snapshot_due(), "9/10 trips the snapshot threshold");
        tracker.mark_snapshot_fired();
        assert!(!tracker.snapshot_due(), "one snapshot per run");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_follow_up_turn_resumes_the_session_s_live_run() {
        // "Retomar con cambios" was the explicit ask, and a fresh directory per
        // turn made it impossible: the second question started from an empty
        // evidence store and renumbered citations from [1], so it could not
        // refer to anything the first had found.
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        register_evidence(
            &run_dir(&root, "s", &run),
            "https://a.example",
            None,
            "pages/1.md",
        )
        .unwrap();

        assert_eq!(
            latest_live_run(&root, "s", 24).as_deref(),
            Some(run.as_str()),
            "a run inside the retention window is picked up again"
        );
        // And the citations it already fixed are still there to continue from.
        assert_eq!(next_evidence_index(&run_dir(&root, "s", &run)), 2);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_session_with_no_runs_starts_a_new_one() {
        let root = temp_root();
        std::fs::create_dir_all(run_root(&root, "s")).unwrap();
        assert!(latest_live_run(&root, "s", 24).is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_run_past_its_ttl_is_not_resumed() {
        // Its pages have been swept, so continuing into it would leave citation
        // numbers pointing at files that no longer exist.
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let stale = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
        let evidence = run_dir(&root, "s", &run).join(EVIDENCE_FILE);
        std::fs::File::options()
            .write(true)
            .open(&evidence)
            .unwrap()
            .set_modified(stale)
            .unwrap();

        assert!(
            latest_live_run(&root, "s", 24).is_none(),
            "a 48h-old run is past a 24h retention window"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_searcher_prompt_is_its_own_and_carries_the_batch_budget() {
        // Multi-expert on purpose: this call must not arrive wearing the
        // orchestrator's instructions.
        let filled = searcher_prompt("bridge topologies", "1. survey\n2. compare", 3);
        assert!(
            filled.contains("Query Planner"),
            "the searcher's own prompt"
        );
        assert!(filled.contains("bridge topologies"));
        assert!(filled.contains("1. survey"));
        assert!(filled.contains("3 batches") || filled.contains("≤3"));
        assert!(!filled.contains("{topic}"), "placeholders are filled");
        assert!(!filled.contains("{max_searches_per_topic}"));
    }

    #[test]
    fn searcher_batches_survive_a_fenced_reply() {
        // "STRICT JSON only" still comes back fenced from a small model often
        // enough that throwing the round away over punctuation is the wrong
        // trade.
        let fenced = "```json\n{\"batches\": [[\"class d bridge\", \"half vs full bridge\"], [\"gan half bridge 400w\"]]}\n```";
        let batches = parse_searcher_batches(fenced).expect("a fenced reply still parses");
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0][0], "class d bridge");
        assert_eq!(batches[1], vec!["gan half bridge 400w".to_string()]);
    }

    #[test]
    fn an_unusable_searcher_reply_yields_nothing_rather_than_empty_queries() {
        // The caller then plans its own: a helper that cannot be understood
        // slows the research, it does not stop it. Empty strings would become
        // empty searches, which is worse than no help at all.
        assert!(parse_searcher_batches("I couldn't do that").is_none());
        assert!(parse_searcher_batches("{\"batches\": []}").is_none());
        assert!(parse_searcher_batches("{\"batches\": [[\"\", \"  \"]]}").is_none());
    }

    #[test]
    fn a_round_that_found_nothing_new_is_a_reason_to_stop() {
        // The half of the stopping criterion that costs nothing: the citations
        // are already registered at fetch time, so comparing them across a round
        // is free. A cap on tool calls cannot tell "done" from "still going" —
        // this can.
        let config = Config::default();
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        let mut tracker = RunTracker::new(run, dir.clone(), ResearchSettings::from_config(&config));

        // Nothing has happened yet: no round to compare against.
        assert!(!tracker.round_added_nothing());

        register_evidence(&dir, "https://a.example", None, "pages/1.md").unwrap();
        tracker.mark_review_fired();

        // A round that searches and finds a new source keeps going.
        tracker.on_tool_request("t1", "web_search", &serde_json::json!({}));
        tracker.on_tool_completed("t1", "# WebSearch\n");
        register_evidence(&dir, "https://b.example", None, "pages/2.md").unwrap();
        assert!(
            !tracker.round_added_nothing(),
            "a new source means progress"
        );

        // A round that searches and finds nothing new does not.
        tracker.mark_review_fired();
        tracker.on_tool_request("t2", "web_search", &serde_json::json!({}));
        tracker.on_tool_completed("t2", "# WebSearch\n");
        assert!(
            tracker.round_added_nothing(),
            "searched and learned nothing — more of the same will not help"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_snapshot_threshold_follows_the_configured_percentage() {
        // It did not: the percentage was a literal `0.85` in the comparison, so
        // `snapshot_context_pct` was a key you could set in server.toml that
        // changed nothing. The old test asserted the literal's behaviour, which
        // made the dead config look deliberate.
        let mut config = Config::default();
        config.research.max_tool_calls = 10;
        config.research.snapshot_context_pct = 50;
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        let mut tracker = RunTracker::new(run, dir, ResearchSettings::from_config(&config));

        for i in 0..4 {
            tracker.on_tool_request(&format!("t{i}"), "web_search", &serde_json::json!({}));
            tracker.on_tool_completed(&format!("t{i}"), "# WebSearch\n");
        }
        assert!(!tracker.snapshot_due(), "4/10 is under a 50% line");

        tracker.on_tool_request("t4", "web_search", &serde_json::json!({}));
        tracker.on_tool_completed("t4", "# WebSearch\n");
        assert!(
            tracker.snapshot_due(),
            "5/10 trips a 50% line — and would not have tripped the hardcoded 85%"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_zero_percentage_does_not_make_every_call_due() {
        // Clamped to at least one call, so a misconfiguration degrades to
        // "snapshot early" rather than "snapshot on every single tool call".
        let mut config = Config::default();
        config.research.max_tool_calls = 10;
        config.research.snapshot_context_pct = 0;
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        let tracker = RunTracker::new(run, dir, ResearchSettings::from_config(&config));
        assert!(!tracker.snapshot_due(), "no calls yet, nothing to snapshot");
        std::fs::remove_dir_all(&root).ok();
    }

    /// Snapshot compaction rebuilds the helper's input from disk: question +
    /// plan + evidence + raw log — the spec's "question + approved plan +
    /// state.md" reconstruction sources.
    #[test]
    fn reviewer_and_curator_prompts_carry_question_plan_and_evidence() {
        let root = temp_root();
        let run = create_run(&root, "s").unwrap();
        let dir = run_dir(&root, "s", &run);
        register_evidence(&dir, "https://u", Some("T"), "pages/001-u.md").unwrap();
        append_log(&dir, &serde_json::json!({"tool": "web_search", "ok": true}));

        let question = "¿Cuánta energía renovable habrá en 2030?";
        let plan = "1. Capacidad eólica\n2. Solar fotovoltaica";

        let reviewer = reviewer_prompt(question, plan, &dir);
        assert!(reviewer.contains(question), "{reviewer}");
        assert!(reviewer.contains("Capacidad eólica"), "{reviewer}");
        assert!(reviewer.contains("[1] T — https://u"), "{reviewer}");
        assert!(!reviewer.contains("{question}"));
        assert!(!reviewer.contains("{state}"));

        let curator = curator_prompt(plan, &dir);
        assert!(curator.contains("Capacidad eólica"), "{curator}");
        assert!(curator.contains("[1] T — https://u"), "{curator}");
        assert!(curator.contains("\"tool\":\"web_search\""), "{curator}");
        assert!(!curator.contains("{findings}"));
        assert!(!curator.contains("{evidence}"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_long_takeaway_with_an_accent_does_not_bring_the_server_down() {
        // `String::truncate` cuts by BYTES. The guard counted characters, so
        // the index was in range but could land inside a multi-byte one — and
        // that is a panic, not a short string. Spanish reports hit it by
        // accident; this is the shape that does.
        let (mut tracker, _dir, root) = tracker_with_run();
        let filler = "a".repeat(119);
        tracker.on_chunk(&format!(
            "# Informe\n\n{filler}ó y bastante más texto detrás\n"
        ));
        let events = tracker.on_done("s1");
        let card = card_of(&events).expect("done card");
        let takeaway = card.takeaway.clone().expect("hay conclusión");
        assert_eq!(
            takeaway.chars().count(),
            121,
            "120 characters plus the ellipsis, counted as characters"
        );
        assert!(takeaway.ends_with('…'));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn done_persists_plan_md_when_a_plan_was_written() {
        let (mut tracker, dir, root) = tracker_with_run();
        tracker.on_tool_request(
            "t1",
            "plan_write",
            &serde_json::json!({"title": "Plan", "content": "1. Ángulo A\n2. Ángulo B"}),
        );
        tracker.on_chunk("# Informe\n\nListo.\n");
        tracker.on_done("sess-1");
        let plan = std::fs::read_to_string(dir.join(PLAN_FILE)).unwrap();
        assert!(plan.contains("Ángulo A"));
        std::fs::remove_dir_all(&root).ok();
    }

    // ---- The journey fields: queries, sources, note (lote 241) ----

    #[test]
    fn parallel_searches_close_their_own_phase_not_the_last_one() {
        // Two searches in flight at once used to close «the last active phase
        // with the same icon»: the first to finish closed the OTHER one's
        // phase, and the timeline crossed its wires.
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "alfa"}));
        tracker.on_tool_request("t2", "web_search", &serde_json::json!({"query": "beta"}));

        // t1 finishes FIRST — out of request order.
        let events = tracker.on_tool_completed("t1", "# WebSearch\n\n1. A\n   URL: https://a.example\n");
        let card = card_of(&events).expect("a running card");
        assert_eq!(card.phases[0].status, "done", "t1 closed its own phase");
        assert!(
            card.phases[0].summary.contains('A'),
            "t1's summary landed on t1's phase: {:?}",
            card.phases[0]
        );
        assert_eq!(
            card.phases[1].status, "active",
            "t2's phase is still open — it did not get closed by t1 finishing"
        );

        let events = tracker.on_tool_completed("t2", "# WebSearch\n\n1. B\n   URL: https://b.example\n");
        let card = card_of(&events).expect("a running card");
        assert_eq!(card.phases[1].status, "done");
        assert!(card.phases[1].summary.contains('B'));
        assert_eq!(card.phases[0].queries, vec!["alfa".to_string()]);
        assert_eq!(card.phases[1].queries, vec!["beta".to_string()]);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_phase_carries_its_queries_and_the_citations_it_produced() {
        let (mut tracker, dir, root) = tracker_with_run();
        // The page is already known from an earlier call: its number still
        // counts for THIS call.
        register_evidence(&dir, "https://known.example", Some("Known"), "pages/1.md").unwrap();
        tracker.on_tool_request(
            "t1",
            "web_search",
            &serde_json::json!({"query": "una", "queries": ["dos", "tres"]}),
        );
        let events = tracker.on_tool_completed(
            "t1",
            "# WebSearch\n\n1. Known\n   URL: https://known.example\n\n2. New\n   URL: https://new.example\n\n3. Dup\n   URL: https://new.example\n",
        );
        let card = card_of(&events).expect("a running card");
        let phase = &card.phases[0];
        assert_eq!(
            phase.queries,
            vec!["una".to_string(), "dos".to_string(), "tres".to_string()]
        );
        assert_eq!(
            phase.sources,
            vec![1, 2],
            "in order, without repeats, and the already-known page counts too: {:?}",
            phase.sources
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_fetch_phase_carries_its_url() {
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_tool_request(
            "t1",
            "web_fetch",
            &serde_json::json!({"url": "https://te.com/power-key.pdf"}),
        );
        let events = tracker.on_tool_completed("t1", "# WebFetch\n- URL: https://te.com/power-key.pdf\n");
        let card = card_of(&events).expect("a running card");
        assert_eq!(
            card.phases[0].queries,
            vec!["https://te.com/power-key.pdf".to_string()]
        );
        assert_eq!(card.phases[0].sources, vec![1]);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_note_is_the_visible_text_and_only_the_first_call_keeps_it() {
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_chunk("Voy a buscar las familias equivalentes. ");
        tracker.on_thinking("razonamiento que no debe ganar");
        tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "a"}));
        // The second request's own card already carries both phases.
        let events = tracker.on_tool_request("t2", "web_search", &serde_json::json!({"query": "b"}));
        let card = card_of(&events).expect("a running card");
        assert_eq!(
            card.phases[0].note.as_deref(),
            Some("Voy a buscar las familias equivalentes."),
            "the visible text wins over the reasoning"
        );
        assert_eq!(
            card.phases[1].note, None,
            "several calls in the same response: only the first carries the note"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_note_falls_back_to_the_reasoning_when_nothing_visible_was_said() {
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_thinking("primero miro las fichas oficiales");
        let events = tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "a"}));
        let card = card_of(&events).expect("a running card");
        assert_eq!(
            card.phases[0].note.as_deref(),
            Some("primero miro las fichas oficiales")
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_discarded_generation_throws_the_accumulated_note_away() {
        let (mut tracker, _dir, root) = tracker_with_run();
        tracker.on_chunk("borrador que se descarta");
        tracker.on_thinking("razonamiento descartado");
        tracker.on_new_generation(true);
        let events = tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "a"}));
        let card = card_of(&events).expect("a running card");
        assert_eq!(card.phases[0].note, None);

        // A generation that does NOT discard keeps what was accumulated.
        tracker.on_chunk("texto que sí cuenta");
        tracker.on_new_generation(false);
        let events = tracker.on_tool_request("t2", "web_search", &serde_json::json!({"query": "b"}));
        let card = card_of(&events).expect("a running card");
        assert_eq!(card.phases[1].note.as_deref(), Some("texto que sí cuenta"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_note_cut_counts_characters_and_never_splits_one() {
        // 599 plain letters, then an accented one and an emoji sitting exactly
        // on the 600-character cut. A byte-based cut panics or halves a
        // character here; the note must stay whole characters.
        let (mut tracker, _dir, root) = tracker_with_run();
        let text = format!("{}é🙂{}", "a".repeat(599), "b".repeat(40));
        tracker.on_chunk(&text);
        let events = tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "a"}));
        let card = card_of(&events).expect("a running card");
        let note = card.phases[0].note.clone().expect("a note");
        assert!(
            note.chars().count() <= 601,
            "600 characters plus the ellipsis, counted as characters: {}",
            note.chars().count()
        );
        assert!(note.ends_with('…'), "the cut is marked: {note:?}");
        assert!(note.contains('é'), "the accent survived the cut");

        // The reasoning note keeps the END, and also cuts on characters.
        let (mut tracker2, _dir2, root2) = tracker_with_run();
        let reasoning = format!("{} final con tildes y 🙂 emojis", "x".repeat(700));
        tracker2.on_thinking(&reasoning);
        let events = tracker2.on_tool_request("t1", "web_search", &serde_json::json!({"query": "a"}));
        let card = card_of(&events).expect("a running card");
        let note = card.phases[0].note.clone().expect("a note");
        assert!(note.starts_with('…'), "the reasoning keeps its tail: {note:?}");
        assert!(note.contains("final con tildes"));
        assert!(note.chars().count() <= 601);
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&root2).ok();
    }

    #[test]
    fn a_note_cut_lands_on_a_paragraph_break_or_a_space_when_it_can() {
        let (mut tracker, _dir, root) = tracker_with_run();
        // A paragraph break at character 580 of a 700-character text.
        let text = format!("{}\n\n{}", "a".repeat(580), "b".repeat(120));
        tracker.on_chunk(&text);
        let events = tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "a"}));
        let card = card_of(&events).expect("a running card");
        let note = card.phases[0].note.clone().expect("a note");
        assert!(
            note.ends_with('…') && !note.contains("bbb"),
            "the cut landed on the paragraph break: {note:?}"
        );
        assert_eq!(note.chars().count(), 581, "580 letters plus the ellipsis");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_note_buffers_never_leak_into_the_report() {
        // `response_buf`/`last_response` belong to the report; the note keeps
        // its own buffers. Reasoning must never end up in report.md.
        let (mut tracker, dir, root) = tracker_with_run();
        tracker.on_thinking("razonamiento secreto");
        tracker.on_chunk("Voy a buscar. ");
        tracker.on_tool_request("t1", "web_search", &serde_json::json!({"query": "a"}));
        tracker.on_tool_completed("t1", "# WebSearch\n\n1. A\n   URL: https://a.example\n");
        tracker.on_response_complete();
        tracker.on_chunk("# Informe final\n\nContenido.\n");
        tracker.on_done("sess-1");
        let saved = std::fs::read_to_string(dir.join(REPORT_FILE)).unwrap();
        assert!(saved.contains("Informe final"));
        assert!(!saved.contains("razonamiento secreto"));
        assert!(!saved.contains("Voy a buscar"));
        std::fs::remove_dir_all(&root).ok();
    }

    // ---- card.json: the journey survives a reload (lote 241) ----

    #[test]
    fn done_writes_card_json_and_it_survives_the_sweep() {
        let (mut tracker, dir, root) = tracker_with_run();
        tracker.on_chunk("Voy a mirar las fichas. ");
        tracker.on_tool_request(
            "t1",
            "web_search",
            &serde_json::json!({"query": "corriente por pin"}),
        );
        tracker.on_tool_completed("t1", "# WebSearch\n\n1. A\n   URL: https://a.example\n");
        tracker.on_chunk("# Informe\n\nListo. [1]\n");
        tracker.on_done("sess-1");

        let card_path = dir.join(CARD_FILE);
        assert!(card_path.is_file(), "the finished card is persisted");
        // card.json is NOT ephemeral: the sweep spares it like report.md.
        sweep(&root, 0);
        assert!(card_path.is_file(), "card.json survives the sweep");
        assert!(dir.join(REPORT_FILE).is_file());

        let cards = saved_cards(&root, "sess-1");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].state, "done");
        assert_eq!(cards[0].session_id, "sess-1");
        assert!(cards[0]
            .report_markdown
            .as_deref()
            .unwrap_or_default()
            .contains("Informe"));
        assert_eq!(cards[0].phases[0].queries, vec!["corriente por pin".to_string()]);
        assert_eq!(
            cards[0].phases[0].note.as_deref(),
            Some("Voy a mirar las fichas.")
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn saved_cards_are_oldest_first_and_skip_a_broken_file() {
        let root = temp_root();
        let run_a = create_run(&root, "s").unwrap();
        let run_b = create_run(&root, "s").unwrap();
        let dir_a = run_dir(&root, "s", &run_a);
        let dir_b = run_dir(&root, "s", &run_b);
        let card = |title: &str| {
            serde_json::json!({
                "session_id": "s",
                "state": "done",
                "canvasRef": format!("research:{title}"),
                "phases": [],
                "stats": {"toolCalls": 1, "budget": 40, "sources": 0},
                "reportTitle": title,
            })
        };
        std::fs::write(dir_a.join(CARD_FILE), card("viejo").to_string()).unwrap();
        std::fs::write(dir_b.join(CARD_FILE), card("nuevo").to_string()).unwrap();
        // A broken card.json is skipped with a warning, not fatal.
        let run_c = create_run(&root, "s").unwrap();
        std::fs::write(run_dir(&root, "s", &run_c).join(CARD_FILE), "{not json").unwrap();

        // Oldest first: make run_a's card unambiguously the older one.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(dir_a.join(CARD_FILE))
            .unwrap()
            .set_modified(old)
            .unwrap();

        let cards = saved_cards(&root, "s");
        assert_eq!(cards.len(), 2, "the broken file is skipped: {cards:?}");
        assert_eq!(cards[0].report_title.as_deref(), Some("viejo"));
        assert_eq!(cards[1].report_title.as_deref(), Some("nuevo"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_session_without_cards_lists_none() {
        let root = temp_root();
        assert!(saved_cards(&root, "nobody").is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_traversing_session_id_gets_no_cards_at_all() {
        // The route's id comes from a client; it never becomes a path without
        // the same gate `run_dir_for_client_ids` applies.
        let root = Path::new("/tmp/blazer-sessions");
        assert!(saved_cards_for_client(root, "../../etc").is_none());
        assert!(saved_cards_for_client(root, "s1/nested").is_none());
        assert!(saved_cards_for_client(root, "").is_none());
        assert!(saved_cards_for_client(root, "s1").is_some());
    }
}
